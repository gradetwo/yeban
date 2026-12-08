//! 静音排查清单（T-FIX-2005133）。
//!
//! 本模块只做**纯判定**：输入是宿主从真实运行状态取到的快照（音频输出状态行、
//! 工程采样率、轨道静音/独奏位、主总线静音、走带是否在播放、主总线电平），
//! 输出是四项检查的逐项结果。⛔ 不读盘、不碰界面、不补默认值：
//!
//! * 有状态且正常 ⇒ `通过`；
//! * 有状态且指向"会静音"的原因 ⇒ `异常`，并给出下一步动作；
//! * 状态取不到（工程未开、输出未接线但状态行没刷新、当前未播放）⇒ `未检测`。
//!
//! **不静默显示通过**：空状态行或未播放时的零电平不会被判成"通过"。

/// 单项检查结论。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckState {
    /// 状态已读到，判定正常。
    Pass,
    /// 状态已读到，存在会导致/解释静音的原因。
    Abnormal,
    /// 状态取不到，不能判定。
    Undetected,
}

impl CheckState {
    /// 给 `.slint` 的 `state` 整数（0 通过 / 1 异常 / 2 未检测）。
    #[must_use]
    pub const fn code(self) -> i32 {
        match self {
            Self::Pass => 0,
            Self::Abnormal => 1,
            Self::Undetected => 2,
        }
    }

    /// 状态文字。⛔ 不留空：通过也必须显式写出来。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pass => "通过",
            Self::Abnormal => "异常",
            Self::Undetected => "未检测",
        }
    }
}

/// 一项检查的完整结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckRow {
    /// 检查项名（输出设备 / 采样率 / 轨道静音 / 总线电平）。
    pub item: &'static str,
    /// 结论。
    pub state: CheckState,
    /// 读数或原因。
    pub detail: String,
    /// 异常项的下一步动作；通过/未检测项可以为空。
    pub action: String,
}

/// 宿主采集的真实运行状态快照。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// 「设置 → 音频」面板的状态行原样（引擎宿主写出的活读数）。
    pub output_status: String,
    /// 工程采样率（Hz）。工程未开 ⇒ `None`。
    pub project_rate_hz: Option<u32>,
    /// 非主总线轨道的静音位。工程未开 ⇒ `None`。
    pub track_mutes: Option<Vec<bool>>,
    /// 非主总线轨道的独奏位。工程未开 ⇒ `None`。
    pub track_solos: Option<Vec<bool>>,
    /// 主总线静音位。工程/主总线取不到 ⇒ `None`。
    pub master_mute: Option<bool>,
    /// 当前是否在播放（宿主读走带状态）。
    pub is_playing: Option<bool>,
    /// 主总线电平（0..=1 的界面读数）。
    pub master_level: Option<f32>,
}

/// 四项检查的汇总文字。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// 通过项数。
    pub passed: usize,
    /// 异常项数。
    pub abnormal: usize,
    /// 未检测项数。
    pub undetected: usize,
}

impl Summary {
    /// 从逐项结果计数。
    #[must_use]
    pub fn of(rows: &[CheckRow]) -> Self {
        let mut summary = Self::default();
        for row in rows {
            match row.state {
                CheckState::Pass => summary.passed += 1,
                CheckState::Abnormal => summary.abnormal += 1,
                CheckState::Undetected => summary.undetected += 1,
            }
        }
        summary
    }

    /// 面向界面的一句话：`4 项：2 通过 / 1 异常 / 1 未检测`。
    #[must_use]
    pub fn text(self) -> String {
        format!(
            "{} 项：{} 通过 / {} 异常 / {} 未检测",
            self.passed + self.abnormal + self.undetected,
            self.passed,
            self.abnormal,
            self.undetected
        )
    }
}

/// 从快照生成四项检查。
#[must_use]
pub fn evaluate(snapshot: &Snapshot) -> Vec<CheckRow> {
    vec![
        output_device(snapshot),
        sample_rate(snapshot),
        track_mute(snapshot),
        bus_level(snapshot),
    ]
}

fn output_device(snapshot: &Snapshot) -> CheckRow {
    let status = snapshot.output_status.trim();
    if status.is_empty() {
        return CheckRow {
            item: "输出设备",
            state: CheckState::Undetected,
            detail: "状态行尚未刷新，读不到输出设备".to_owned(),
            action: "打开「设置 → 音频」并刷新设备，再回到这里重新检测".to_owned(),
        };
    }
    // 状态行本身已按语言翻译（T-FIX-2012711）：不再认旧的中文前缀，
    // 而是与同一条词表项比较，并把带 “N Hz” 设备率的非空状态行判为已接线。
    let not_connected = crate::tr!("音频输出未接线（控制面驱动：编辑与导出照常，播放无声）");
    if status == not_connected || status.contains("未接线") {
        return CheckRow {
            item: "输出设备",
            state: CheckState::Abnormal,
            detail: status.to_owned(),
            action: "在「设置 → 音频」选择输出设备；若仍失败，检查系统输出与驱动".to_owned(),
        };
    }
    if device_rate_hz(status).is_some() {
        return CheckRow {
            item: "输出设备",
            state: CheckState::Pass,
            detail: status.to_owned(),
            action: String::new(),
        };
    }
    CheckRow {
        item: "输出设备",
        state: CheckState::Undetected,
        detail: status.to_owned(),
        action: "在「设置 → 音频」刷新设备后重新检测".to_owned(),
    }
}

fn sample_rate(snapshot: &Snapshot) -> CheckRow {
    let Some(project_hz) = snapshot.project_rate_hz else {
        return CheckRow {
            item: "采样率",
            state: CheckState::Undetected,
            detail: "工程采样率未取到（工程可能尚未打开）".to_owned(),
            action: "打开工程后重新检测".to_owned(),
        };
    };
    let Some(device_hz) = device_rate_hz(&snapshot.output_status) else {
        return CheckRow {
            item: "采样率",
            state: CheckState::Undetected,
            detail: format!("设备采样率未取到；工程为 {project_hz} Hz"),
            action: "先在「设置 → 音频」连接输出设备，再重新检测".to_owned(),
        };
    };
    if device_hz == project_hz {
        return CheckRow {
            item: "采样率",
            state: CheckState::Pass,
            detail: format!("设备 {device_hz} Hz，工程 {project_hz} Hz，一致"),
            action: String::new(),
        };
    }
    if status_has_rate(&snapshot.output_status, project_hz) {
        return CheckRow {
            item: "采样率",
            state: CheckState::Pass,
            detail: format!("设备 {device_hz} Hz，工程 {project_hz} Hz，实时转换中"),
            action: String::new(),
        };
    }
    CheckRow {
        item: "采样率",
        state: CheckState::Abnormal,
        detail: format!("设备 {device_hz} Hz 与工程 {project_hz} Hz 不一致，且未见转换标记"),
        action: "在「设置 → 音频」选择与工程一致的采样率，或重新打开设备".to_owned(),
    }
}

fn track_mute(snapshot: &Snapshot) -> CheckRow {
    let (Some(mutes), Some(solos)) = (&snapshot.track_mutes, &snapshot.track_solos) else {
        return CheckRow {
            item: "轨道静音",
            state: CheckState::Undetected,
            detail: "工程轨道状态未取到".to_owned(),
            action: "打开工程后重新检测".to_owned(),
        };
    };
    if snapshot.master_mute == Some(true) {
        return CheckRow {
            item: "轨道静音",
            state: CheckState::Abnormal,
            detail: "主总线处于静音（Master M）".to_owned(),
            action: "在混音台取消主总线 M".to_owned(),
        };
    }
    let muted: Vec<usize> = mutes
        .iter()
        .enumerate()
        .filter_map(|(index, muted)| muted.then_some(index + 1))
        .collect();
    if !muted.is_empty() {
        return CheckRow {
            item: "轨道静音",
            state: CheckState::Abnormal,
            detail: format!(
                "{} 条轨道处于静音（序号 {}）",
                muted.len(),
                join_indices(&muted)
            ),
            action: "在轨道头或混音台取消对应 M；当前轨被静音时不会出声".to_owned(),
        };
    }
    let soloed: Vec<usize> = solos
        .iter()
        .enumerate()
        .filter_map(|(index, solo)| solo.then_some(index + 1))
        .collect();
    if !soloed.is_empty() {
        return CheckRow {
            item: "轨道静音",
            state: CheckState::Abnormal,
            detail: format!(
                "{} 条轨道独奏（序号 {}），其他轨不会出声",
                soloed.len(),
                join_indices(&soloed)
            ),
            action: "取消 S，或独奏你真正想听的那条轨".to_owned(),
        };
    }
    CheckRow {
        item: "轨道静音",
        state: CheckState::Pass,
        detail: format!("{} 条轨道均未静音/独奏", mutes.len()),
        action: String::new(),
    }
}

fn bus_level(snapshot: &Snapshot) -> CheckRow {
    let Some(is_playing) = snapshot.is_playing else {
        return CheckRow {
            item: "总线电平",
            state: CheckState::Undetected,
            detail: "走带状态未取到，不能判断总线电平".to_owned(),
            action: "播放工程后重新检测".to_owned(),
        };
    };
    if !is_playing {
        return CheckRow {
            item: "总线电平",
            state: CheckState::Undetected,
            detail: "当前未播放；静止时的零电平不能算通过".to_owned(),
            action: "按空格播放工程，再重新检测".to_owned(),
        };
    }
    let Some(level) = snapshot.master_level else {
        return CheckRow {
            item: "总线电平",
            state: CheckState::Undetected,
            detail: "播放中，但主总线电平读数未取到".to_owned(),
            action: "稍后重新检测；若持续无读数，检查主总线电平表".to_owned(),
        };
    };
    if level > 1e-4 {
        return CheckRow {
            item: "总线电平",
            state: CheckState::Pass,
            detail: format!("播放中，主总线电平 {level:.3}"),
            action: String::new(),
        };
    }
    CheckRow {
        item: "总线电平",
        state: CheckState::Abnormal,
        detail: "播放中，但主总线电平为 0".to_owned(),
        action: "检查主推子、主总线 M/S、设备链旁通与监听控制室；再检查轨道是否被裁成静音区"
            .to_owned(),
    }
}

fn device_rate_hz(status: &str) -> Option<u32> {
    status.split('·').find_map(rate_before_hz)
}

/// 从一段文本里取紧挨在 `Hz` 前的整数（允许前缀词，如“工程 44100 Hz”或
/// “project 44100 Hz”）。状态行的八语译文都保留 `N Hz` 数字，故本判据与语言无关。
fn rate_before_hz(part: &str) -> Option<u32> {
    let hz = part.rfind(" Hz")?;
    let prefix = &part[..hz];
    prefix
        .rsplit(|ch: char| !ch.is_ascii_digit())
        .next()?
        .trim()
        .parse()
        .ok()
}

/// 状态行里是否点名了某个采样率（分母转换提示在八语里都保留 `N Hz` 数字，
/// 因此不再依赖“实时转换中”这一句中文）。
fn status_has_rate(status: &str, target: u32) -> bool {
    status
        .split('·')
        .any(|part| rate_before_hz(part) == Some(target))
}

fn join_indices(indices: &[usize]) -> String {
    const MAX: usize = 4;
    let mut text = indices
        .iter()
        .take(MAX)
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join("、");
    if indices.len() > MAX {
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passing_snapshot() -> Snapshot {
        Snapshot {
            output_status: "当前输出：内置音频 · 48000 Hz · 2 声道 · 缓冲 512".to_owned(),
            project_rate_hz: Some(48000),
            track_mutes: Some(vec![false, false]),
            track_solos: Some(vec![false, false]),
            master_mute: Some(false),
            is_playing: Some(true),
            master_level: Some(0.42),
        }
    }

    fn row<'a>(rows: &'a [CheckRow], item: &str) -> &'a CheckRow {
        rows.iter()
            .find(|row| row.item == item)
            .unwrap_or_else(|| panic!("missing row: {item}"))
    }

    #[test]
    fn all_four_checks_pass_with_real_state() {
        let rows = evaluate(&passing_snapshot());
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|row| row.state == CheckState::Pass));
        assert_eq!(Summary::of(&rows).passed, 4);
        assert_eq!(
            Summary::of(&rows).text(),
            "4 项：4 通过 / 0 异常 / 0 未检测"
        );
        assert!(rows.iter().all(|row| row.action.is_empty()));
    }

    #[test]
    fn empty_output_status_is_undetected_not_pass() {
        let mut snapshot = passing_snapshot();
        snapshot.output_status.clear();
        let rows = evaluate(&snapshot);
        let output = row(&rows, "输出设备");
        assert_eq!(output.state, CheckState::Undetected);
        assert!(output.action.contains("刷新"));
    }

    #[test]
    fn playing_with_zero_bus_level_is_abnormal() {
        let mut snapshot = passing_snapshot();
        snapshot.master_level = Some(0.0);
        let rows = evaluate(&snapshot);
        let bus = row(&rows, "总线电平");
        assert_eq!(bus.state, CheckState::Abnormal);
        assert!(bus.action.contains("主推子"));
    }

    #[test]
    fn disconnected_output_is_abnormal_with_next_action() {
        let mut snapshot = passing_snapshot();
        snapshot.output_status =
            "音频输出未接线（控制面驱动：编辑与导出照常，播放无声）".to_owned();
        let rows = evaluate(&snapshot);
        let output = row(&rows, "输出设备");
        assert_eq!(output.state, CheckState::Abnormal);
        assert!(output.action.contains("设置 → 音频"));
        assert_eq!(row(&rows, "采样率").state, CheckState::Undetected);
    }

    #[test]
    fn stopped_transport_marks_bus_level_undetected_not_pass() {
        let mut snapshot = passing_snapshot();
        snapshot.is_playing = Some(false);
        snapshot.master_level = Some(0.0);
        let rows = evaluate(&snapshot);
        let bus = row(&rows, "总线电平");
        assert_eq!(bus.state, CheckState::Undetected);
        assert!(bus.detail.contains("不能算通过"));
    }

    #[test]
    fn muted_track_is_abnormal_and_names_the_index() {
        let mut snapshot = passing_snapshot();
        snapshot.track_mutes = Some(vec![false, true, false]);
        let rows = evaluate(&snapshot);
        let mute = row(&rows, "轨道静音");
        assert_eq!(mute.state, CheckState::Abnormal);
        assert!(mute.detail.contains("序号 2"));
        assert!(mute.action.contains("取消"));
    }

    #[test]
    fn missing_project_marks_track_check_undetected() {
        let mut snapshot = passing_snapshot();
        snapshot.project_rate_hz = None;
        snapshot.track_mutes = None;
        snapshot.track_solos = None;
        snapshot.master_mute = None;
        let rows = evaluate(&snapshot);
        assert_eq!(row(&rows, "采样率").state, CheckState::Undetected);
        assert_eq!(row(&rows, "轨道静音").state, CheckState::Undetected);
    }

    #[test]
    fn sample_rate_mismatch_without_resampling_is_abnormal() {
        let mut snapshot = passing_snapshot();
        snapshot.project_rate_hz = Some(44100);
        snapshot.output_status = "当前输出：内置音频 · 48000 Hz · 2 声道".to_owned();
        let rows = evaluate(&snapshot);
        assert_eq!(row(&rows, "采样率").state, CheckState::Abnormal);
    }

    #[test]
    fn sample_rate_mismatch_with_live_resampling_passes() {
        let mut snapshot = passing_snapshot();
        snapshot.project_rate_hz = Some(44100);
        snapshot.output_status =
            "当前输出：内置音频 · 48000 Hz · 2 声道 · 工程 44100 Hz 实时转换中".to_owned();
        let rows = evaluate(&snapshot);
        assert_eq!(row(&rows, "采样率").state, CheckState::Pass);
    }

    /// T-FIX-2012711：状态行已经按语言翻译，排查清单不能再靠中文前缀判断。
    #[test]
    fn localized_connected_status_is_still_parsed() {
        let mut snapshot = passing_snapshot();
        snapshot.project_rate_hz = Some(44100);
        snapshot.output_status = "Current output: Built-in · 48000 Hz · 2 channels · buffer 512 · project 44100 Hz real-time conversion".to_owned();
        let rows = evaluate(&snapshot);
        assert_eq!(row(&rows, "输出设备").state, CheckState::Pass);
        assert_eq!(row(&rows, "采样率").state, CheckState::Pass);
    }
}
