//! 电平的**消费侧**：`MeterCollector` → `MeterBoard` → `.slint` 电平条

use yeban_engine::level::{SILENCE_FLOOR_DBFS, dbfs_clamped};
use yeban_engine::meter::{MeterBoard, MeterCollector, MeterFrame};

use crate::bridge::ViewState;

static UI_RESET_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Notify `MeterRuntime` that UI meter models were externally reset (e.g. silent
/// snapshot written during `apply_view`), forcing the next `pump_meters` pass
/// to push live readings even if `ui_gen`/`tracks_len`/`stale` match.
pub fn notify_ui_meters_reset() {
    UI_RESET_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Release);
}

fn ui_reset_epoch() -> u64 {
    UI_RESET_EPOCH.load(std::sync::atomic::Ordering::Acquire)
}

/// UI 侧显示下限（dBFS）—— **就是**引擎的 `SILENCE_FLOOR_DBFS`。
pub const METER_FLOOR_DBFS: f32 = SILENCE_FLOOR_DBFS;

/// 连续多少跳没有新量子就把电平判为 **stale**（界面柱置灰、文本 `"--"`）。
pub const METER_STALE_AFTER_TICKS: u32 = 12;
/// 非有限**上界**（dBFS）：只有 `+∞` 会落到这里。
pub const METER_CEIL_DBFS: f32 = 12.0;

/// 一个通道条的电平读数（UI 线程上的**值对象**，不是引擎状态）。
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelMeter {
    /// 视图轨道序号（0 起，**已排除**主总线）—— 与 `ViewState::tracks[i].index` 同一个数。
    pub index: usize,
    /// 轨道身份（`EntityId` 的 26 字符规范文本；与 `ViewState::tracks[i].id` 同一串）。
    pub node_id: String,
    /// 显示名（工程里的 `TrackV3::name`）。
    pub name: String,
    /// 峰值 dBFS，**只按下限钳位**，恒有限；`> 0.0` 表示过载（原值保留，⛔ 不截成 `0.0`）。
    pub peak_dbfs: f32,
    /// 平滑 RMS dBFS，**已按下限钳位**，恒有限。
    pub rms_dbfs: f32,
    /// 瞬时响度 momentary（LUFS，BS.1770-4 真实读数，来自引擎帧）。
    pub lufs: f32,
    /// 短时响度 short-term（3 s 窗口，LUFS，来自引擎帧的 `short_term_lufs`；T-FIX-2003941）。
    pub short_term_lufs: f32,
    /// 真峰值 dBTP（来自引擎帧的 `true_peak_dbtp()`，静音/无读数为 `-∞`；T-FIX-2003941）。
    pub true_peak_dbtp: f32,
    /// 峰值柱高（0.0–1.0，过载只能顶格），由 [`peak_fraction`] 从 `peak_dbfs` 得到。
    pub level: f32,
    /// Per-track peak-hold bar fraction (0.0–1.0, 1.5s hold + smooth decay).
    pub peak_hold_level: f32,
    /// 本帧是否过载（`peak_dbfs > 0.0`）。`MeterRuntime::snapshot` 会把它**锁存**
    pub over: bool,
    /// 左声道柱高（0.0–1.0），来自帧的 `peak_l`。
    pub level_l: f32,
    /// 右声道柱高（0.0–1.0），来自帧的 `peak_r`。
    pub level_r: f32,
    /// 峰值的显示文本（`{:.1}`，例如 `"-6.0"` / `"-120.0"`）。
    pub peak_label: String,
    /// 平滑 RMS 的显示文本。
    pub rms_label: String,
    /// 这一读数的量子序号（`None` = 该节点还没有任何帧）。
    pub quantum: Option<u64>,
    /// 多频段压缩 3 段实时增益衰减（dB，`[low, mid, high]`，`<= 0.0`）。
    pub multiband_gr_db: [f32; 3],
}

impl ChannelMeter {
    /// 没有电平读数时的通道条（全静态：下限 + 0 柱高）。
    #[must_use]
    pub fn silent(index: usize, node_id: String, name: String) -> Self {
        Self {
            index,
            node_id,
            name,
            peak_dbfs: METER_FLOOR_DBFS,
            rms_dbfs: METER_FLOOR_DBFS,
            lufs: METER_FLOOR_DBFS,
            short_term_lufs: f32::NEG_INFINITY,
            true_peak_dbtp: f32::NEG_INFINITY,
            level: 0.0,
            peak_hold_level: 0.0,
            level_l: 0.0,
            level_r: 0.0,
            over: false,
            peak_label: display_dbfs(METER_FLOOR_DBFS),
            rms_label: display_dbfs(METER_FLOOR_DBFS),
            quantum: None,
            multiband_gr_db: [0.0; 3],
        }
    }

    /// 由一帧真实电平构造。
    #[must_use]
    pub fn from_frame(index: usize, name: String, frame: &MeterFrame) -> Self {
        let peak_dbfs = sanitize_dbfs(frame.peak_dbfs_clamped(METER_FLOOR_DBFS));
        let rms_dbfs = sanitize_dbfs(frame.rms_dbfs());
        Self {
            index,
            node_id: frame.node.to_canonical_string(),
            name,
            peak_dbfs,
            rms_dbfs,
            lufs: frame.momentary_lufs,
            short_term_lufs: frame.short_term_lufs,
            true_peak_dbtp: if frame.true_peak > 0.0 {
                frame.true_peak_dbtp()
            } else {
                frame.peak_dbfs()
            },
            level: peak_fraction(peak_dbfs),
            peak_hold_level: peak_fraction(peak_dbfs),
            level_l: amplitude_fraction(frame.peak_l),
            level_r: amplitude_fraction(frame.peak_r),
            over: peak_dbfs > 0.0,
            peak_label: display_dbfs(peak_dbfs),
            rms_label: display_dbfs(rms_dbfs),
            quantum: Some(frame.quantum),
            multiband_gr_db: frame.multiband_gr_db,
        }
    }
}

/// 一次 UI 定时器抽帧的**完整结果**：界面侧电平的唯一数据来源。
#[derive(Debug, Clone, PartialEq)]
pub struct MeterSnapshot {
    /// 非主总线轨道（顺序 = 投影顺序）。
    pub tracks: Vec<ChannelMeter>,
    /// 主总线通道条（`ViewState::master` 存在时才有）。
    pub master: Option<ChannelMeter>,
    /// 面板里最大的量子序号（`None` = 一条帧都没有）。
    pub quantum: Option<u64>,
    /// 面板里已知的节点数（诊断用：与 `tracks + 1` 比较就知道"引擎报的轨道集"跟不跟得上工程）。
    pub nodes_seen: usize,
    /// 电平是否已过期（有读数、但连续 [`METER_STALE_AFTER_TICKS`] 跳以上没有新量子）。
    pub stale: bool,
    /// 主控门限积分响度（EBU R128 / BS.1770-4，LUFS；未有超过 -70 LUFS 门限的块时为 `None`）。
    pub master_integrated_lufs: Option<f32>,
    /// 主控真峰值保持读数（dBTP；尚未测到有效峰值时为 `None`）。
    pub master_true_peak_dbtp: Option<f32>,
}

impl MeterSnapshot {
    /// 每一轨的峰值显示文本（`track-meter-peaks` 的注入源）。
    #[must_use]
    pub fn peak_labels(&self) -> Vec<String> {
        if self.stale {
            return vec!["--".to_owned(); self.tracks.len()];
        }
        self.tracks
            .iter()
            .map(|track| track.peak_label.clone())
            .collect()
    }

    /// 每一轨的平滑 RMS 显示文本（`track-meter-rmss` 的注入源）。
    #[must_use]
    pub fn rms_labels(&self) -> Vec<String> {
        if self.stale {
            return vec!["--".to_owned(); self.tracks.len()];
        }
        self.tracks
            .iter()
            .map(|track| track.rms_label.clone())
            .collect()
    }

    /// 每一轨的柱高（0.0–1.0）。
    #[must_use]
    pub fn levels(&self) -> Vec<f32> {
        self.tracks.iter().map(|track| track.level).collect()
    }

    /// Per-track peak-hold bar fractions (0.0–1.0).
    #[must_use]
    pub fn peak_hold_levels(&self) -> Vec<f32> {
        self.tracks
            .iter()
            .map(|track| track.peak_hold_level)
            .collect()
    }

    /// 主控峰值文本（无主总线时为下限文本；stale 时为 `"--"`）。
    #[must_use]
    pub fn master_peak_label(&self) -> String {
        if self.stale {
            return "--".to_owned();
        }
        self.master.as_ref().map_or_else(
            || display_dbfs(METER_FLOOR_DBFS),
            |master| master.peak_label.clone(),
        )
    }

    /// 主控 RMS 文本（stale 时为 `"--"`）。
    #[must_use]
    pub fn master_rms_label(&self) -> String {
        if self.stale {
            return "--".to_owned();
        }
        self.master.as_ref().map_or_else(
            || display_dbfs(METER_FLOOR_DBFS),
            |master| master.rms_label.clone(),
        )
    }

    /// 每一轨的过载锁存（`track-meter-overs` 的注入源）。
    #[must_use]
    pub fn overs(&self) -> Vec<bool> {
        self.tracks.iter().map(|track| track.over).collect()
    }

    /// 主控过载锁存（无主总线时为 `false`）。
    #[must_use]
    pub fn master_over(&self) -> bool {
        self.master.as_ref().is_some_and(|master| master.over)
    }

    /// 主控柱高。
    #[must_use]
    pub fn master_level(&self) -> f32 {
        self.master.as_ref().map_or(0.0, |master| master.level)
    }

    /// 主控**左**声道柱高（0.0–1.0）。
    #[must_use]
    pub fn master_level_l(&self) -> f32 {
        self.master.as_ref().map_or(0.0, |master| master.level_l)
    }

    /// 主控**右**声道柱高（0.0–1.0）。语义同 [`master_level_l`](Self::master_level_l)。
    #[must_use]
    pub fn master_level_r(&self) -> f32 {
        self.master.as_ref().map_or(0.0, |master| master.level_r)
    }

    /// 主控 LUFS 读数（LKFS / LUFS）—— **引擎帧里的 BS.1770 瞬时响度**。
    #[must_use]
    pub fn master_lufs(&self) -> f32 {
        self.master
            .as_ref()
            .map_or(METER_FLOOR_DBFS, |master| sanitize_dbfs(master.lufs))
    }

    /// 主控 LUFS 显示文本。**未测出**时不许把显示下限冒充真实读数：
    #[must_use]
    pub fn master_lufs_label(&self) -> String {
        if self.stale {
            return "--".to_owned();
        }
        let measured = self
            .master
            .as_ref()
            .is_some_and(|master| master.quantum.is_some() && master.lufs.is_finite());
        if !measured {
            return "--".to_owned();
        }
        display_dbfs(self.master_lufs())
    }

    /// 控制室「短期」响度显示文本（3 s 窗口，`frame.short_term_lufs`，T-FIX-2003941）。
    #[must_use]
    pub fn master_short_term_lufs_label(&self) -> String {
        if self.stale {
            return "--".to_owned();
        }
        let Some(value) = self.master.as_ref().and_then(|master| {
            (master.quantum.is_some() && master.short_term_lufs.is_finite())
                .then_some(master.short_term_lufs)
        }) else {
            return "--".to_owned();
        };
        format!("{} LUFS", display_dbfs(value))
    }

    /// 控制室「积分」响度显示文本（BS.1770-4 门限累积，T-FIX-2003941）。
    #[must_use]
    pub fn master_integrated_lufs_label(&self) -> String {
        if self.stale {
            return "--".to_owned();
        }
        let Some(value) = self.master_integrated_lufs.filter(|v| v.is_finite()) else {
            return "--".to_owned();
        };
        format!("{} LUFS", display_dbfs(value))
    }

    /// 控制室「真峰值」显示文本（4x 样本间真峰值保持，T-FIX-2003941）。
    #[must_use]
    pub fn master_true_peak_label(&self) -> String {
        if self.stale {
            return "--".to_owned();
        }
        let Some(value) = self.master_true_peak_dbtp.filter(|v| v.is_finite()) else {
            return "--".to_owned();
        };
        format!("{} dBTP", display_dbfs(value))
    }
}

/// 一个**没有引擎**的静音快照：每轨都是 [`ChannelMeter::silent`]。
#[must_use]
pub fn silent_snapshot(view: &ViewState) -> MeterSnapshot {
    let tracks = view
        .tracks
        .iter()
        .map(|track| ChannelMeter::silent(track.index, track.id.clone(), track.name.clone()))
        .collect();
    let master = view
        .master
        .as_ref()
        .map(|master| ChannelMeter::silent(master.index, master.id.clone(), master.name.clone()));
    MeterSnapshot {
        tracks,
        master,
        quantum: None,
        nodes_seen: 0,
        stale: false,
        master_integrated_lufs: None,
        master_true_peak_dbtp: None,
    }
}

/// 把面板上的最新电平对齐到投影出来的轨道上。
#[must_use]
pub fn snapshot(view: &ViewState, board: &MeterBoard, stale: bool) -> MeterSnapshot {
    let find = |id: &str| {
        (!board.is_empty())
            .then(|| id.parse::<yeban_model::EntityId>().ok())
            .flatten()
            .and_then(|node| board.latest(&node))
    };

    let tracks = view
        .tracks
        .iter()
        .map(|track| match find(&track.id) {
            Some(frame) => ChannelMeter::from_frame(track.index, track.name.clone(), frame),
            None => ChannelMeter::silent(track.index, track.id.clone(), track.name.clone()),
        })
        .collect();
    let master = view.master.as_ref().map(|master| match find(&master.id) {
        Some(frame) => ChannelMeter::from_frame(master.index, master.name.clone(), frame),
        None => ChannelMeter::silent(master.index, master.id.clone(), master.name.clone()),
    });
    let master_true_peak_dbtp = master.as_ref().and_then(|m| {
        (m.quantum.is_some() && m.true_peak_dbtp.is_finite() && m.true_peak_dbtp > METER_FLOOR_DBFS)
            .then_some(m.true_peak_dbtp)
    });
    MeterSnapshot {
        tracks,
        master,
        quantum: board.latest_quantum(),
        nodes_seen: board.len(),
        stale,
        master_integrated_lufs: None,
        master_true_peak_dbtp,
    }
}

/// `NaN`/`±∞` 安全的 dBFS 钳位（**显示路径的最后一道防线**）。
#[must_use]
pub fn sanitize_dbfs(value: f32) -> f32 {
    if value.is_nan() {
        return METER_FLOOR_DBFS;
    }
    if value == f32::INFINITY {
        return METER_CEIL_DBFS;
    }
    if value == f32::NEG_INFINITY {
        return METER_FLOOR_DBFS;
    }
    value.max(METER_FLOOR_DBFS)
}

/// dBFS → 显示文本（`{:.1}`，过载带 `+` 号）。非有限输入先经 [`sanitize_dbfs`]。
#[must_use]
pub fn display_dbfs(value: f32) -> String {
    let value = sanitize_dbfs(value);
    if value == METER_FLOOR_DBFS {
        return "-120.0".to_owned();
    }
    if value > 0.0 {
        format!("+{value:.1}")
    } else {
        format!("{value:.1}")
    }
}

/// 峰值 dBFS → 柱高（0.0–1.0，纯线性映射到 [`METER_FLOOR_DBFS`]..`0.0`）。
#[must_use]
pub fn peak_fraction(peak_dbfs: f32) -> f32 {
    let clamped = sanitize_dbfs(peak_dbfs);
    let span = 0.0 - METER_FLOOR_DBFS;
    ((clamped - METER_FLOOR_DBFS) / span).clamp(0.0, 1.0)
}

/// 线性峰值幅度 → 柱高（判据与接线方常用的便捷形态）。
#[must_use]
pub fn amplitude_fraction(amplitude: f32) -> f32 {
    peak_fraction(dbfs_clamped(amplitude, METER_FLOOR_DBFS))
}

/// UI 线程持有的电平消费端（**60Hz 定时器腿**）。
#[derive(Debug, Clone)]
struct IntegratedLoudnessAccumulator {
    counts: Vec<u64>,
    power_sums: Vec<f64>,
    min_bin: usize,
    max_bin: usize,
    dirty: bool,
    cached_lufs: Option<f32>,
}

impl IntegratedLoudnessAccumulator {
    const MIN_LUFS: f64 = -70.0;
    const BIN_WIDTH: f64 = 0.1;
    const BINS: usize = 1000;

    fn new() -> Self {
        Self {
            counts: vec![0; Self::BINS],
            power_sums: vec![0.0; Self::BINS],
            min_bin: Self::BINS,
            max_bin: 0,
            dirty: false,
            cached_lufs: None,
        }
    }

    const fn has_blocks(&self) -> bool {
        self.min_bin <= self.max_bin && self.max_bin < Self::BINS
    }

    fn reset(&mut self) {
        if self.min_bin <= self.max_bin && self.max_bin < Self::BINS {
            self.counts[self.min_bin..=self.max_bin].fill(0);
            self.power_sums[self.min_bin..=self.max_bin].fill(0.0);
        }
        self.min_bin = Self::BINS;
        self.max_bin = 0;
        self.dirty = false;
        self.cached_lufs = None;
    }

    fn push_block(&mut self, momentary_lufs: f32) {
        if !momentary_lufs.is_finite() {
            return;
        }
        let lufs = f64::from(momentary_lufs);
        if lufs < Self::MIN_LUFS {
            return;
        }
        let raw_bin = ((lufs - Self::MIN_LUFS) / Self::BIN_WIDTH).floor();
        let bin = (raw_bin.max(0.0) as usize).min(Self::BINS - 1);
        let power = 10.0_f64.powf((lufs + 0.691) / 10.0);
        self.counts[bin] = self.counts[bin].saturating_add(1);
        self.power_sums[bin] += power;
        if bin < self.min_bin {
            self.min_bin = bin;
        }
        if bin > self.max_bin {
            self.max_bin = bin;
        }
        self.dirty = true;
    }

    fn integrated_lufs(&mut self) -> Option<f32> {
        if !self.dirty {
            return self.cached_lufs;
        }
        self.dirty = false;
        if self.min_bin > self.max_bin || self.max_bin >= Self::BINS {
            self.cached_lufs = None;
            return None;
        }
        let range = self.min_bin..=self.max_bin;
        let mut abs_count = 0_u64;
        let mut abs_power = 0.0_f64;
        for i in range.clone() {
            abs_count = abs_count.saturating_add(self.counts[i]);
            abs_power += self.power_sums[i];
        }
        if abs_count == 0 || abs_power <= 0.0 {
            self.cached_lufs = None;
            return None;
        }
        let mean_abs = abs_power / (abs_count as f64);
        let gamma_r = -0.691 + 10.0 * mean_abs.log10() - 10.0;

        let mut rel_count = 0_u64;
        let mut rel_power = 0.0_f64;
        for i in range {
            if self.counts[i] == 0 {
                continue;
            }
            let bin_lufs = Self::MIN_LUFS + (i as f64 + 0.5) * Self::BIN_WIDTH;
            if bin_lufs >= gamma_r {
                rel_count = rel_count.saturating_add(self.counts[i]);
                rel_power += self.power_sums[i];
            }
        }
        if rel_count == 0 || rel_power <= 0.0 {
            self.cached_lufs = None;
            return None;
        }
        let mean_rel = rel_power / (rel_count as f64);
        let lufs = (-0.691 + 10.0 * mean_rel.log10()) as f32;
        self.cached_lufs = lufs.is_finite().then_some(lufs);
        self.cached_lufs
    }
}

/// UI 线程持有的电平消费端（**60Hz 定时器腿**）。
#[derive(Debug)]
pub struct MeterRuntime {
    collector: Option<MeterCollector>,
    board: MeterBoard,
    scratch: Vec<MeterFrame>,
    /// 连续"有读数但最大量子没有前进"的 UI 跳数。
    stale_ticks: u32,
    /// 本轮长度不一致是否已经发过可见回执（一次失配只响一次，恢复后重新武装）。
    length_mismatch_reported: bool,
    /// 过载**锁存**集合（仅记录实际过载过的节点，静音/空闲期保持为空以免 60Hz 无谓递增 `ui_gen`）。
    over_latched: std::collections::BTreeSet<String>,
    /// Per-track peak-hold `(level, peak_instant)` (1.5s hold then smooth decay).
    track_peak_holds: std::collections::BTreeMap<String, (f32, std::time::Instant)>,
    /// 已解析的轨道 ULID 缓存，避免 60Hz `snapshot` 每帧对每条轨重复解析 Crockford Base32。
    parsed_ids: std::collections::BTreeMap<String, yeban_model::EntityId>,
    /// 主总线门限积分响度累积器（T-FIX-2003941）。
    master_integrated: IntegratedLoudnessAccumulator,
    /// 最近一次已喂入积分/真峰值保持的主总线量子号（防同一量子重复记账）。
    master_last_quantum: Option<u64>,
    /// 主总线真峰值保持（dBTP，随 `adopt` / `clear_over_latches` 清零）。
    master_true_peak_hold_dbtp: Option<f32>,
    /// 每次有新电平帧或过期态翻转时递增，供 `pump_meters` 跳过无变化帧的 UI 重写。
    ui_gen: u64,
    /// 上一次已写进界面的 `(ui_gen, tracks.len(), stale)` 签名。
    last_applied_sig: Option<(u64, usize, bool)>,
    last_applied_reset_epoch: u64,
    last_ui_apply_at: Option<std::time::Instant>,
}

impl Default for MeterRuntime {
    fn default() -> Self {
        Self::empty()
    }
}

impl MeterRuntime {
    /// 还没有引擎的消费端。
    #[must_use]
    pub fn empty() -> Self {
        Self {
            collector: None,
            board: MeterBoard::new(),
            scratch: Vec::new(),
            stale_ticks: 0,
            length_mismatch_reported: false,
            over_latched: std::collections::BTreeSet::new(),
            track_peak_holds: std::collections::BTreeMap::new(),
            parsed_ids: std::collections::BTreeMap::new(),
            master_integrated: IntegratedLoudnessAccumulator::new(),
            master_last_quantum: None,
            master_true_peak_hold_dbtp: None,
            ui_gen: 1,
            last_applied_sig: None,
            last_applied_reset_epoch: ui_reset_epoch(),
            last_ui_apply_at: None,
        }
    }

    /// 有引擎的消费端。
    #[must_use]
    pub fn with_collector(collector: MeterCollector) -> Self {
        let mut runtime = Self::empty();
        runtime.adopt(collector);
        runtime
    }

    /// **采纳**一条新的电平队列（引擎首次就绪 / 引擎重建）。
    pub fn adopt(&mut self, collector: MeterCollector) {
        self.collector = Some(collector);
        self.board = MeterBoard::new();
        self.scratch.clear();
        self.stale_ticks = 0;
        self.length_mismatch_reported = false;
        self.parsed_ids.clear();
        self.master_integrated.reset();
        self.master_last_quantum = None;
        self.master_true_peak_hold_dbtp = None;
        self.track_peak_holds.clear();
        self.ui_gen = self.ui_gen.wrapping_add(1);
        self.last_applied_sig = None;
        self.last_ui_apply_at = None;
    }

    /// 是否有引擎在供电平。
    #[must_use]
    pub const fn has_collector(&self) -> bool {
        self.collector.is_some()
    }

    /// 当前面板（每节点最新值）。
    #[must_use]
    pub const fn board(&self) -> &MeterBoard {
        &self.board
    }

    /// 一轮 60Hz 抽帧：**抽干积压**、每节点只留最新、喂进面板。
    pub fn poll(&mut self, expected_nodes: usize) -> usize {
        let was_stale = self.is_stale();
        let Some(collector) = self.collector.as_mut() else {
            return 0;
        };
        let before = self.board.latest_quantum();
        let want = expected_nodes.max(1);
        if self.scratch.len() < want {
            self.scratch.resize(want, MeterFrame::default());
        }
        let filled = collector.drain_latest(&mut self.scratch);
        let updated = self.board.ingest(&self.scratch[..filled]);
        let after = self.board.latest_quantum();
        if after.is_some() && after == before {
            self.stale_ticks = self.stale_ticks.saturating_add(1);
        } else {
            self.stale_ticks = 0;
        }
        if updated > 0 || self.is_stale() != was_stale {
            self.ui_gen = self.ui_gen.wrapping_add(1);
        }
        self.board.len()
    }

    /// 当前读数是否 stale（语义见 [`MeterSnapshot::stale`]）。
    #[must_use]
    pub fn is_stale(&self) -> bool {
        self.board.latest_quantum().is_some() && self.stale_ticks > METER_STALE_AFTER_TICKS
    }

    /// 记录一次"界面行数 ≠ 投影轨道数"；返回 `true` 表示**本次失配第一次**出现，
    pub(crate) fn note_length_mismatch(&mut self) -> bool {
        if self.length_mismatch_reported {
            false
        } else {
            self.length_mismatch_reported = true;
            true
        }
    }

    /// 长度契约恢复 ⇒ 下一次再失配时允许重新发声。
    pub(crate) fn clear_length_mismatch(&mut self) {
        self.length_mismatch_reported = false;
    }

    /// 当前面板对齐到工程后的读数（界面要的形态）。
    #[must_use]
    /// ⭐ T-FIX-521：这里顺带**锁存过载** —— 任一阵发过 `peak_dbfs > 0.0`，该节点的
    pub fn snapshot(&mut self, view: &ViewState) -> MeterSnapshot {
        let stale = self.is_stale();
        let board_empty = self.board.is_empty();
        let parsed_ids = &mut self.parsed_ids;
        let board = &self.board;
        let mut find = |id: &str| {
            if board_empty {
                return None;
            }
            if let Some(node) = parsed_ids.get(id) {
                return board.latest(node);
            }
            let node = id.parse::<yeban_model::EntityId>().ok()?;
            parsed_ids.insert(id.to_owned(), node);
            board.latest(&node)
        };
        let mut tracks = Vec::with_capacity(view.tracks.len());
        for track in &view.tracks {
            let meter = match find(&track.id) {
                Some(frame) => ChannelMeter::from_frame(track.index, track.name.clone(), frame),
                None => ChannelMeter::silent(track.index, track.id.clone(), track.name.clone()),
            };
            tracks.push(meter);
        }
        let master = view.master.as_ref().map(|master| match find(&master.id) {
            Some(frame) => ChannelMeter::from_frame(master.index, master.name.clone(), frame),
            None => ChannelMeter::silent(master.index, master.id.clone(), master.name.clone()),
        });
        let master_true_peak_dbtp = master.as_ref().and_then(|m| {
            (m.quantum.is_some()
                && m.true_peak_dbtp.is_finite()
                && m.true_peak_dbtp > METER_FLOOR_DBFS)
                .then_some(m.true_peak_dbtp)
        });
        let mut shot = MeterSnapshot {
            tracks,
            master,
            quantum: self.board.latest_quantum(),
            nodes_seen: self.board.len(),
            stale,
            master_integrated_lufs: None,
            master_true_peak_dbtp,
        };
        let now = std::time::Instant::now();
        for meter in shot.tracks.iter_mut().chain(shot.master.iter_mut()) {
            if meter.over {
                if !self.over_latched.contains(meter.node_id.as_str()) {
                    self.over_latched.insert(meter.node_id.clone());
                }
            } else if !self.over_latched.is_empty()
                && self.over_latched.contains(meter.node_id.as_str())
            {
                meter.over = true;
            }
            let hold = match self.track_peak_holds.get(&meter.node_id).copied() {
                Some((prev_level, _prev_at)) if meter.level >= prev_level => {
                    self.track_peak_holds
                        .insert(meter.node_id.clone(), (meter.level, now));
                    meter.level
                }
                Some((prev_level, prev_at)) => {
                    let elapsed = now.duration_since(prev_at).as_secs_f32();
                    let decayed = if elapsed <= 1.5 {
                        prev_level
                    } else {
                        (prev_level - (elapsed - 1.5) * 0.25).max(meter.level)
                    };
                    if decayed <= 0.001 && meter.level <= 0.001 {
                        self.track_peak_holds.remove(&meter.node_id);
                        0.0
                    } else {
                        decayed
                    }
                }
                None if meter.level > 0.001 => {
                    self.track_peak_holds
                        .insert(meter.node_id.clone(), (meter.level, now));
                    meter.level
                }
                None => 0.0,
            };
            meter.peak_hold_level = hold;
        }
        if let Some(master) = &shot.master
            && let Some(q) = master.quantum
            && self.master_last_quantum != Some(q)
        {
            self.master_last_quantum = Some(q);
            self.master_integrated.push_block(master.lufs);
            if master.true_peak_dbtp.is_finite() && master.true_peak_dbtp > METER_FLOOR_DBFS {
                self.master_true_peak_hold_dbtp = Some(
                    self.master_true_peak_hold_dbtp
                        .map_or(master.true_peak_dbtp, |prev| {
                            prev.max(master.true_peak_dbtp)
                        }),
                );
            }
        }
        shot.master_integrated_lufs = self.master_integrated.integrated_lufs();
        shot.master_true_peak_dbtp = self.master_true_peak_hold_dbtp;
        shot
    }

    /// 清空过载锁存与控制室积分/真峰值保持（下一次 [`snapshot`](Self::snapshot) 从"当下"重新开始；
    pub fn clear_over_latches(&mut self) {
        let had_latches = !self.over_latched.is_empty()
            || !self.track_peak_holds.is_empty()
            || self.master_true_peak_hold_dbtp.is_some()
            || self.master_integrated.has_blocks();
        self.over_latched.clear();
        self.track_peak_holds.clear();
        self.master_integrated.reset();
        self.master_last_quantum = self.board.latest_quantum();
        self.master_true_peak_hold_dbtp = None;
        if had_latches {
            self.ui_gen = self.ui_gen.wrapping_add(1);
        }
    }

    /// 电平的 UI 代际号：有新电平帧或过期态翻转时前进，空闲时不动
    /// —— 心跳据此判定"空闲无变化"，整条重活腿可以直接跳过（ISS-MXG2BLUQ-41D9CB）。
    #[must_use]
    pub fn ui_generation(&self) -> u64 {
        self.ui_gen
    }

    /// Decide whether the current snapshot should be pushed into Slint UI:
    /// skip idle frames, and throttle steady-state updates to ~30 Hz (33 ms)
    /// while immediately delivering track-count / stale transitions (P3-3).
    #[must_use]
    pub fn needs_ui_apply(&self, tracks_len: usize, stale: bool) -> bool {
        let Some((prev_gen, prev_len, prev_stale)) = self.last_applied_sig else {
            return true;
        };
        if self.last_applied_reset_epoch != ui_reset_epoch() {
            return true;
        }
        if prev_gen == self.ui_gen && prev_len == tracks_len && prev_stale == stale {
            return false;
        }
        if prev_len != tracks_len || prev_stale != stale {
            return true;
        }
        #[cfg(not(test))]
        if let Some(last) = self.last_ui_apply_at
            && last.elapsed() < std::time::Duration::from_millis(33)
        {
            return false;
        }
        true
    }

    /// 记录本次快照已刷进 Slint UI。
    pub fn mark_ui_applied(&mut self, tracks_len: usize, stale: bool) {
        self.last_applied_sig = Some((self.ui_gen, tracks_len, stale));
        self.last_applied_reset_epoch = ui_reset_epoch();
        self.last_ui_apply_at = Some(std::time::Instant::now());
    }
}

#[cfg(test)]
mod ui_reset_epoch_tests {
    use super::*;

    #[test]
    fn notify_ui_meters_reset_forces_reapply_even_when_sig_unchanged() {
        let mut rt = MeterRuntime::empty();
        rt.mark_ui_applied(4, false);
        assert!(!rt.needs_ui_apply(4, false));
        notify_ui_meters_reset();
        assert!(rt.needs_ui_apply(4, false));
        rt.mark_ui_applied(4, false);
        assert!(!rt.needs_ui_apply(4, false));
    }
}
