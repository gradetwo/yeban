//! 电平的**消费侧**：`MeterCollector` → `MeterBoard` → `.slint` 电平条
//! （`[ARCH-UI-002]` 的 UI 一半；生产侧见 `docs/ledger/engine-meters-notes.md`）。
//!
//! ## 规范来源 (Normative)
//!
//! - `[ARCH-UI-002]`（架构 §1.2 原文）：**"UI 线程绝不直接读取音频实时上下文。实时线程每量子
//!   恰好一次向无锁 Meter SPSC 批量发布本量子的真峰值与 RMS 电平帧（默认量子 128 帧 / 48 kHz，
//!   约 375 次/秒）；UI 线程以 60 Hz 定时器批量抽干更新 Slint Properties。"** —— 本模块就是
//!   "UI 线程定时器批量抽干"的落地：
//!   [`MeterRuntime::poll`] 是定时器腿，[`MeterSnapshot`] 是"更新 Slint Properties"的载荷。
//! - `[ARCH-TOP-002]` / `[ARCH-RT-001]`：线程边界。**实时线程**持 `MeterPublisher`
//!   （由 `yeban_engine::meter::meter_channel` 建立），**UI 线程**持 [`MeterRuntime`]。
//!   两者之间只有那条 SPSC，**没有** `Mutex`、**没有**第二份窗口状态。
//! - `[ROAD-M2-008]`（VU/峰值电平独立 SPSC + 60Hz 抽干）、`[ROAD-M2-007]`（批量无锁环形队列）。
//!
//! ## 为什么这里**没有**第二条队列
//!
//! "实时线程发布、UI 取最新"这件事已经由引擎做完了：
//!
//! | 能力 | 归属 | 语义 |
//! | :--- | :--- | :--- |
//! | `meter_channel(capacity)` | `yeban-engine` | 建 SPSC（容量、丢弃行为、零分配全在那边） |
//! | `MeterCollector::drain_latest` | `yeban-engine` | **抽干积压**，每节点只留 `quantum` 最大的一帧 |
//! | `level::supersedes` / `MeterBoard::ingest` | `yeban-engine` | 迟到的旧帧永远顶不回新值 |
//!
//! 本模块只做三件事：**按时抽**、**把帧对上轨道**、**换算成界面要的形态**（0–1 柱高 +
//! dBFS 文本）。任何"再写一个 `VecDeque` 缓存最新帧"的做法都会造出第二份事实源
//! （`[MODEL-AST-002]` 只允许单向投影）—— 那条路被明确否决。
//!
//! ## 为什么必须"抽干"而不是"每 tick 取一批"
//!
//! `MeterCollector::tick`（FIFO 前缀）在"生产快于消费"时会长期积压，而 `rtrb` 满时丢的是
//! **最新**帧 ⇒ UI 永远看不到最新（`docs/ledger/engine-meters-notes.md` §3.1 的实测）。
//! 因此这里**只用** [`MeterCollector::drain_latest`]，并且把它当成本模块唯一的抽帧入口
//! （有判据 `poll_uses_the_drain_latest_semantics_not_the_fifo_one` 钉住）。
//!
//! ## 数值口径（判据钉住的就是这张表）
//!
//! | 量 | 定义 | 备注 |
//! | :--- | :--- | :--- |
//! | 输入幅度 | `MeterFrame::peak` / `rms_smoothed`（线性，1.0 = 0 dBFS） | 引擎已钳位 |
//! | dBFS | `20·log10(幅度)`，`幅度 ≤ 0` ⇒ `-∞` | 复用 `yeban_engine::level::dbfs` |
//! | 显示下限 | [`METER_FLOOR_DBFS`] = **-120.0** | 与引擎的 `SILENCE_FLOOR_DBFS` **同一个常量**（re-export） |
//! | 显示文本 | `{:.1}`；`> 0.0`（过载）**原值保留**成 `"+3.5"` 这种带号文本 | `-∞`/`NaN` 落到下限，`+∞` 落到 [`METER_CEIL_DBFS`] |
//! | 柱高 | `(clamped_dbfs - 下限) / (0 - 下限)`，再夹到 `0..=1` | 纯线性（对数已在 dBFS 里）；过载只能顶格，因此另有 `over` 锁存 |
//! | 过载 | `peak_dbfs > 0.0` ⇒ `ChannelMeter::over`（在 `MeterRuntime` 里**锁存**，直到清零） | 柱高夹到 1.0 会把 +3.5 dBFS 压成 0.0 dBFS 的观感，`over` 就是补这一格 |
//! | LUFS | 帧的 `momentary_lufs`（引擎 BS.1770 瞬时读数），`−∞` ⇒ 下限 | **不再由 RMS 推算**（旧 `rms − 0.691` 公式已删） |
//!
//! **"输入 NaN 不产生 NaN 显示"是两条独立的防线**：引擎侧的 `sanitize_sample` 保证实时
//! 路径不发布 `NaN`；本模块的 [`sanitize_dbfs`] 保证**即使**收到 `NaN`（测试注入、
//! 上游回归）也只会显示下限。判据 `nan_frames_never_render_as_nan` 钉住后者。

use yeban_engine::level::{SILENCE_FLOOR_DBFS, dbfs_clamped};
use yeban_engine::meter::{MeterBoard, MeterCollector, MeterFrame};

use crate::bridge::ViewState;

/// UI 侧显示下限（dBFS）—— **就是**引擎的 `SILENCE_FLOOR_DBFS`。
///
/// 这里 re-export 而不是重写一个字面量：两处各写一个 `-120.0` 迟早在调整观感时漂移，
/// 而"UI 显示下限"与"引擎钳位下限"必须是同一个数（判据
/// `the_display_floor_is_the_engine_floor`）。
pub const METER_FLOOR_DBFS: f32 = SILENCE_FLOOR_DBFS;

/// 连续多少跳没有新量子就把电平判为 **stale**（界面柱置灰、文本 `"--"`）。
///
/// 取 **12 跳**：UI 心跳是 16 ms（`src/main.rs` 的 `slint::Timer`，62.5 Hz），
/// 12 × 16 ms = **192 ms**（约 1/5 秒）；引擎默认量子是 128 帧 / 48 kHz ≈ 2.67 ms，
/// 这段窗口约 72 个量子。它足以吸收偶发的一两帧 UI 抖动，又能在设备真正断流时
/// 于 1/5 秒内把"定格"与"静音"分开，不必等用户先怀疑界面卡死。
pub const METER_STALE_AFTER_TICKS: u32 = 12;
/// 非有限**上界**（dBFS）：只有 `+∞` 会落到这里。
///
/// 它**不是**显示上限：有限值一律原样保留（`peak=1.5` ⇒ `+3.52 dBFS`，文本 `"+3.5"`）。
/// 旧实现把有限值也 `clamp(下限, 0.0)`，于是削波在混音台上显示成 `"0.0"` —— 看不见。
pub const METER_CEIL_DBFS: f32 = 12.0;

/// 一个通道条的电平读数（UI 线程上的**值对象**，不是引擎状态）。
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelMeter {
    /// 视图轨道序号（0 起，**已排除**主总线）—— 与 `ViewState::tracks[i].index` 同一个数。
    ///
    /// 主总线不在这里：它单独放在 [`MeterSnapshot::master`]，因此不存在一个"索引没意义"的
    /// 通道条（那种字段迟早被人当下标用）。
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
    ///
    /// 只有主总线帧带真实读数；轨道帧恒为负无穷（不计量响度）。负无穷在
    /// [`MeterSnapshot::master_lufs`] 里被钳到显示下限 —— "没有读数"与"静音"
    /// 在界面上是同一个有限值。
    pub lufs: f32,
    /// 短时响度 short-term（3 s 窗口，LUFS，来自引擎帧的 `short_term_lufs`；T-FIX-2003941）。
    pub short_term_lufs: f32,
    /// 真峰值 dBTP（来自引擎帧的 `true_peak_dbtp()`，静音/无读数为 `-∞`；T-FIX-2003941）。
    pub true_peak_dbtp: f32,
    /// 峰值柱高（0.0–1.0，过载只能顶格），由 [`peak_fraction`] 从 `peak_dbfs` 得到。
    pub level: f32,
    /// 本帧是否过载（`peak_dbfs > 0.0`）。`MeterRuntime::snapshot` 会把它**锁存**
    /// （保持到 [`MeterRuntime::clear_over_latches`] 清零），界面因此有顶格过载态。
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
}

impl ChannelMeter {
    /// 没有电平读数时的通道条（全静态：下限 + 0 柱高）。
    ///
    /// 它出现的地方比想象的多：工程刚换、引擎刚重建、混音台第一次显示。
    /// 让它有**唯一**一个构造点，是为了"没有读数"与"读数是静音"在界面上完全一致
    /// （都是有限值 `-120.0`，而不是 `""`/`NaN` 之类的第三种形态）。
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
            level_l: 0.0,
            level_r: 0.0,
            over: false,
            peak_label: display_dbfs(METER_FLOOR_DBFS),
            rms_label: display_dbfs(METER_FLOOR_DBFS),
            quantum: None,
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
            level_l: amplitude_fraction(frame.peak_l),
            level_r: amplitude_fraction(frame.peak_r),
            over: peak_dbfs > 0.0,
            peak_label: display_dbfs(peak_dbfs),
            rms_label: display_dbfs(rms_dbfs),
            quantum: Some(frame.quantum),
        }
    }
}

/// 一次 UI 定时器抽帧的**完整结果**：界面侧电平的唯一数据来源。
///
/// `tracks` 的顺序与 [`ViewState::tracks`] **逐个对齐**（混音台用下标取），
/// `master` 是主总线那一条（工程没有主总线时为 `None`）。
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
    ///
    /// 过期时界面把柱置灰、文本改 `"--"`；数值仍保留最后一帧（柱高不跳回 0），
    /// 因此"引擎断流"与"真的静音"在画面上不再同形。
    pub stale: bool,
    /// 主控门限积分响度（EBU R128 / BS.1770-4，LUFS；未有超过 -70 LUFS 门限的块时为 `None`）。
    pub master_integrated_lufs: Option<f32>,
    /// 主控真峰值保持读数（dBTP；尚未测到有效峰值时为 `None`）。
    pub master_true_peak_dbtp: Option<f32>,
}

impl MeterSnapshot {
    /// 每一轨的峰值显示文本（`track-meter-peaks` 的注入源）。
    ///
    /// stale 时统一给 `"--"`：数值仍是最后一帧，但界面不再把它冒充当前读数。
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
    ///
    /// 与 [`master_level`](Self::master_level)（两声道最大，契约面的单标量）
    /// 不同：这里读的是引擎帧里**左声道自己的峰值**。左强右弱时两者不相等——
    /// 这正是「真立体声」与「同一标量复制两遍」的判别点。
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
    ///
    /// 读数由实时线程在主总线计量时产出：`GatedLoudness` 对限制之后的母线立体声
    /// 做 K 加权 + 400 ms 滑窗（[`yeban_engine::meter::MeterBank`]），经电平 SPSC
    /// 随帧送到这里。本函数**只读帧**，不再算 `rms_dbfs − 0.691`：那个公式
    /// 没有 K 加权/窗口/门限，在 997 Hz 正弦上会把 −20.0 LUFS 报成 −23.7 LUFS。
    /// 帧里还没有读数（窗口未满 / 静音 / 采样率不支持）或没有主总线时，读数为
    /// 显示下限 METER_FLOOR_DBFS（`sanitize_dbfs` 把负无穷钳到下限）。
    #[must_use]
    pub fn master_lufs(&self) -> f32 {
        self.master
            .as_ref()
            .map_or(METER_FLOOR_DBFS, |master| sanitize_dbfs(master.lufs))
    }

    /// 主控 LUFS 显示文本。**未测出**时不许把显示下限冒充真实读数：
    /// stale / 无主总线 / 该主总线还没有帧（`quantum == None`）/ 帧里响度非有限
    /// （窗口未满、静音、采样率不支持）⇒ `"--"`；只有真实帧给出有限 LUFS 时
    /// 才显示读数（如 `-20.0`）。
    ///
    /// 数值侧 [`Self::master_lufs`] 仍返回钳到下限的有限值供柱高/计算使用，
    /// ⛔ 不改 DSP 口径；本函数只决定界面把什么当成"已经测出来"的读数。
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
    /// 未测出（stale / 无帧 / 窗口未满 / 静音）⇒ `"--"`；测出 ⇒ `"-14.2 LUFS"`。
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
    /// 未测出 ⇒ `"--"`（绝不留硬编码常量）；测出 ⇒ `"-14.0 LUFS"`。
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
    /// 未测出 ⇒ `"--"`（绝不留硬编码常量）；测出 ⇒ `"-0.8 dBTP"`。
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
///
/// 用它而不是"空数组"：`.slint` 的电平数组必须与 `tracks` **等长**（界面按下标取），
/// 否则换工程的那一瞬间会按下标取到别的轨道的值（或越界）。`host::apply_view` 就在用
/// 它把电平数组重置成"与当前工程等长的静音"。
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
///
/// 对齐规则：**按轨道身份**（`EntityId` 规范文本），不按下标 —— 引擎的节点集合与视图的
/// 轨道集合可能暂时不一致（快照切换、轨道增删、淘汰），按下标对齐会把 A 轨的电平画到
/// B 轨上。找不到帧的轨道给"静音"（有限值），**不给**上一条轨道的残留。
#[must_use]
pub fn snapshot(view: &ViewState, board: &MeterBoard, stale: bool) -> MeterSnapshot {
    // `MeterBoard` 内部是 `BTreeMap`（红线 4 的确定性顺序），把"面板里有什么"抄成
    // `Vec<(规范id, &MeterFrame)>` —— 轨道数在那儿是 O(轨道数 × 节点数) 的字符串比较，
    // 对 60Hz × 百轨量级完全够用，而且**不需要**在 app 侧再引入第二份索引。
    let held: Vec<(String, &MeterFrame)> = board
        .iter()
        .map(|(node, frame)| (node.to_canonical_string(), frame))
        .collect();
    let find = |id: &str| held.iter().find(|(node, _)| node == id).map(|(_, f)| *f);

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
///
/// 与引擎的 `dbfs_clamped` 的分工：那个函数处理"线性幅度 → dBFS"（生产侧），
/// 这个函数处理"已经是 dBFS 的数"（消费侧，可能来自测试注入或上游回归）。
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
    // ⭐ T-FIX-521：**只钳下限**。有限值里的 `+3.52`（幅度 1.5）是真实过载，
    // 截成 `0.0` 会让削波在混音台上彻底看不见（柱高仍由 `peak_fraction` 夹到 1.0）。
    value.max(METER_FLOOR_DBFS)
}

/// dBFS → 显示文本（`{:.1}`，过载带 `+` 号）。非有限输入先经 [`sanitize_dbfs`]。
///
/// ⭐ T-FIX-521：`> 0.0` 显式带 `+`（`"+3.5"`）—— 混音台上"0.0"与"过载"必须一眼分得开。
#[must_use]
pub fn display_dbfs(value: f32) -> String {
    let value = sanitize_dbfs(value);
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
///
/// 它**持有** [`MeterCollector`]（SPSC 的消费端）与 [`MeterBoard`]（每节点最新值），
/// 并复用一块栈外的 `scratch` 搬运缓冲。三样东西的生命周期绑定在一起，因为
/// "抽干 → 覆盖 → 面板"这三步必须在同一个线程上、按同一个节奏发生。
///
/// ## 为什么 `collector` 是 `Option`
///
/// 引擎可以在两种时刻不存在：app 刚起来还没建引擎；引擎重建的**中间态**。
/// 用 `Option` 而不是"建一条空队列"，是为了让"没有引擎"这件事在类型上可见 ——
/// 一条永远没有生产者的队列会让 `ui/tree` 显示"静音"，与"真的有引擎且在静音"无法区分。
/// BS.1770-4 / EBU R128 实时门限积分响度累积器（UI 线程消费主总线 400 ms 瞬时块）。
///
/// 采用定长直方图（−70.0..+30.0 LUFS，0.1 LU 分辨率，1000 桶，有界内存）：
/// - 第一遍（绝对门限 ≥ −70.0 LUFS）：求平均均方功率 → 相对门限 Γ_r = L_abs − 10.0 LU；
/// - 第二遍（相对门限 ≥ Γ_r）：求门限内平均均方功率 → 积分响度 LUFS。
///
/// 无任何块超过 −70.0 LUFS 时返回 `None`（界面显示 `"--"`）。
#[derive(Debug, Clone)]
struct IntegratedLoudnessAccumulator {
    counts: Vec<u64>,
    power_sums: Vec<f64>,
}

impl IntegratedLoudnessAccumulator {
    const MIN_LUFS: f64 = -70.0;
    const BIN_WIDTH: f64 = 0.1;
    const BINS: usize = 1000;

    fn new() -> Self {
        Self {
            counts: vec![0; Self::BINS],
            power_sums: vec![0.0; Self::BINS],
        }
    }

    fn reset(&mut self) {
        self.counts.fill(0);
        self.power_sums.fill(0.0);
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
    }

    fn integrated_lufs(&self) -> Option<f32> {
        let mut abs_count = 0_u64;
        let mut abs_power = 0.0_f64;
        for i in 0..Self::BINS {
            abs_count = abs_count.saturating_add(self.counts[i]);
            abs_power += self.power_sums[i];
        }
        if abs_count == 0 || abs_power <= 0.0 {
            return None;
        }
        let mean_abs = abs_power / (abs_count as f64);
        let gamma_r = -0.691 + 10.0 * mean_abs.log10() - 10.0;

        let mut rel_count = 0_u64;
        let mut rel_power = 0.0_f64;
        for i in 0..Self::BINS {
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
            return None;
        }
        let mean_rel = rel_power / (rel_count as f64);
        let lufs = (-0.691 + 10.0 * mean_rel.log10()) as f32;
        lufs.is_finite().then_some(lufs)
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
    /// 过载**锁存**（节点身份 → 是否曾经过载）。`MeterBoard` 每帧都是"当下"，
    /// 60Hz 下 +3.5 dBFS 的一帧转瞬即逝；锁存让顶格过载态留到用户清零为止。
    over_latched: std::collections::BTreeMap<String, bool>,
    /// 主总线门限积分响度累积器（T-FIX-2003941）。
    master_integrated: IntegratedLoudnessAccumulator,
    /// 最近一次已喂入积分/真峰值保持的主总线量子号（防同一量子重复记账）。
    master_last_quantum: Option<u64>,
    /// 主总线真峰值保持（dBTP，随 `adopt` / `clear_over_latches` 清零）。
    master_true_peak_hold_dbtp: Option<f32>,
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
            over_latched: std::collections::BTreeMap::new(),
            master_integrated: IntegratedLoudnessAccumulator::new(),
            master_last_quantum: None,
            master_true_peak_hold_dbtp: None,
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
    ///
    /// 语义上等于"引擎换代"：旧的电平读数不再代表任何东西，因此面板被**清空**
    /// （不是保留到新帧到达）。这条语义使 `ui/reload_engine` 有一个可被界面观测到的副作用
    /// ——混音台电平条回到下限（判据 `reload_engine_resets_the_meter_tap`）。
    pub fn adopt(&mut self, collector: MeterCollector) {
        self.collector = Some(collector);
        self.board = MeterBoard::new();
        self.scratch.clear();
        self.stale_ticks = 0;
        self.length_mismatch_reported = false;
        self.master_integrated.reset();
        self.master_last_quantum = None;
        self.master_true_peak_hold_dbtp = None;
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
    ///
    /// `expected_nodes` 是调用方预期的节点数（`轨道数 + 1`）。搬运缓冲按它扩容 ——
    /// 缓冲装不下时 `drain_latest` 仍然抽干队列（防积压）并丢弃装不下的节点，
    /// 因此这里给足容量是"不丢节点"的唯一条件。
    ///
    /// 返回本轮**见到的最新节点数**（= 面板里的节点数）。
    pub fn poll(&mut self, expected_nodes: usize) -> usize {
        let Some(collector) = self.collector.as_mut() else {
            return 0;
        };
        let before = self.board.latest_quantum();
        let want = expected_nodes.max(1);
        if self.scratch.len() < want {
            // UI 线程允许分配（红线 7 约束的是音频线程）。
            self.scratch.resize(want, MeterFrame::default());
        }
        let filled = collector.drain_latest(&mut self.scratch);
        self.board.ingest(&self.scratch[..filled]);
        let after = self.board.latest_quantum();
        if after.is_some() && after == before {
            self.stale_ticks = self.stale_ticks.saturating_add(1);
        } else {
            self.stale_ticks = 0;
        }
        self.board.len()
    }

    /// 当前读数是否 stale（语义见 [`MeterSnapshot::stale`]）。
    #[must_use]
    pub fn is_stale(&self) -> bool {
        self.board.latest_quantum().is_some() && self.stale_ticks > METER_STALE_AFTER_TICKS
    }

    /// 记录一次"界面行数 ≠ 投影轨道数"；返回 `true` 表示**本次失配第一次**出现，
    /// 调用方应发一次可见回执。连续失配只响一次，长度恢复后重新武装。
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
    /// `over` 就一直为真，直到 [`clear_over_latches`](Self::clear_over_latches) 清零
    /// （工程切换、用户点击主控电平条都会清）。
    pub fn snapshot(&mut self, view: &ViewState) -> MeterSnapshot {
        let mut shot = snapshot(view, &self.board, self.is_stale());
        for meter in shot.tracks.iter_mut().chain(shot.master.iter_mut()) {
            let latched = self
                .over_latched
                .entry(meter.node_id.clone())
                .or_insert(false);
            *latched |= meter.over;
            meter.over = *latched;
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
    /// 保留当前已见量子号，避免清零后立刻把旧面板帧重新记账）。
    pub fn clear_over_latches(&mut self) {
        self.over_latched.clear();
        self.master_integrated.reset();
        self.master_last_quantum = self.board.latest_quantum();
        self.master_true_peak_hold_dbtp = None;
    }
}
