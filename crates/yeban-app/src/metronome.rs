//! **节拍器的控制面落点**（`[ARCH-RT-001]` 的宿主侧那一半）。
//!
//! ## 为什么这里必须"换一代引擎"（⛔ 不是一个运行时开关）
//!
//! ⭐ 引擎的节拍器计划**住在快照里**：`EngineSnapshot::from_project` 在**投影期**读
//! `project.transport.metronome_enabled`（`snapshot.rs:515` 的 `with_metronome(..)`），
//! 实时侧读的是 `SnapshotArmed::armed_metronome_enabled`（`rt.rs:1515`）—— ⛔ **不是**
//! `Transport` 上的可变位。⇒ **改工程字段必须让快照换代**。
//!
//! ## ⭐⭐ 但"换代"有两条路，而产品的这一条⛔ 不是本模块（`D-UI-29`）
//!
//! | 路 | 谁能走到 | 代价 |
//! | :--- | :--- | :--- |
//! | ⭐ `EngineHost::publish_project`（**增量发布**：不重建 runtime、不推量子、不动走带） | **产品**：`src/main.rs` 的 60 Hz 心跳在 `EditMark`（活跃分支头 ＋ 已撤销步数）一变时，把**权威文档**投影成新一代快照（落点 `host::ProductionLoop::tick`）⇒ 界面上拨一次开关只需提交一条 `Op::SetTransportConfig` 就发声 | ⛔ 零：位置与走带状态一位不动，而且⭐ 可撤销、⭐ 会持久化 |
//! | `EngineHost::reload`（**换一代引擎** = 本模块 [`set_enabled`]） | 只在**没有可提交的对象**时可达：没有 `UndoPort` ⇒ 没有提交 ⇒ 标记永远不变 ⇒ 上面那条腿根本不会被触发（判据 / 无头装配那一形，见 `tests/metronome_switch.rs`） | 走带 `stop` → `reload` → `seek`，控制驱动形态下漂几个 tick（下一段） |
//!
//! ⇒ 本模块**不是**"用户拨节拍器"的必经点。它的调用方只剩
//! [`crate::host::apply_engine_command`] 那**一处**（`D-UI-29` 之后），
//! 由 `tests/d_ui_29_metronome_writes_the_document.rs` 的 ⑩ 从源码文本钉住。
//!
//!
//! ## ⚠ 换引擎的代价，以及本模块**必须**补回的两件事
//!
//! `EngineHost::reload` ⛔ **不保走带位置**（`engine_host.rs:301` 逐字："新引擎沿用
//! **自由跑默认值** ⇒ 通常 `Playing` / tick 0"）⇒ 若只换不补，拨一次节拍器开关就会
//! **把播放位置打回 0、并把"停"变成"跑"** —— 那是**破坏性**的。
//!
//! ⇒ 本模块按负责人裁决 (A) 补齐三件：
//! 1. ⭐ **先 `stop`**（⛔ 不从"跑"直接换）；
//! 2. ⭐ 换后 `seek(原位置)`；
//! 3. ⭐ **恢复原走带状态**（原先停 ⇒ 还停；原先跑 ⇒ 还跑）。
//!
//! ## ⚠ ⭐ **如实登记的边界：位置无法"精确"恢复，只能"封顶"**
//!
//! 控制驱动形态（无声卡）下，**每一条走带命令都要 `pump(1)` 才生效**，而 `pump` 推进
//! 走带位置（`engine_host.rs:1075` 逐字："控制驱动的**已知代价**：走带位置会因此前进一个
//! 运行时量子（128 帧）"）。本模块一次拨动要发 3 条命令（`Stop` / `Play`? / `SeekTicks`）
//! ⇒ 位置必然漂移**几个 tick**：⛔ 这不是本模块的缺陷，是**那个形态的既有代价**
//! （设备腿没有它）。
//!
//! ⇒ 本模块的承诺是**有界**的：漂移必须 ≤ [`MAX_RESTORE_DRIFT_TICKS`]，⭐ **如实报出**
//! 实测漂移量，⛔ 不假装"逐 tick 无损"。

use crate::engine_host::{EngineHost, EngineHostError};
use yeban_engine::transport::{TransportReading, TransportState};
use yeban_model::YebanProjectV1;

/// ⭐ **位置恢复的漂移上限**（tick）。
///
/// ⚠ 为什么不为 0：见模块文档的边界段 —— 控制驱动下每条命令都要 `pump(1)`，而 `pump`
/// 推进位置。3 条命令 ⇒ 漂移几个 tick 是**那个形态的既有代价**（设备腿为 0）。
pub const MAX_RESTORE_DRIFT_TICKS: u64 = 16;

/// ⭐ 拨开关之前抓住的走带现场（⭐ 恢复的唯一依据）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportSnapshot {
    /// 原来的走带状态（⭐ 停/跑/录音三档原样保留）。
    pub state: TransportState,
    /// 原来的绝对位置（960 PPQ tick）。
    pub position_ticks: u64,
}

impl TransportSnapshot {
    /// ⭐ 从一份读数抓现场。
    #[must_use]
    pub const fn from_reading(reading: &TransportReading) -> Self {
        Self {
            state: reading.state,
            position_ticks: reading.position_ticks,
        }
    }
}

/// ⭐ 一次拨动的结果（⭐ 恢复的**实测**读数，⛔ 不是"我以为恢复了"）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MetronomeOutcome {
    /// 拨动之前的现场。
    pub before: TransportSnapshot,
    /// 拨动之后的现场（⭐ 必须与 `before` 相等，否则就是这次拨动**破坏了**走带）。
    pub after: TransportSnapshot,
    /// 拨动之后节拍器是否开着（⭐ 读的是**新快照**的投影结果）。
    pub enabled: bool,
    /// ⭐ 恢复的**实测漂移**（tick，绝对值）—— ⚠ 如实报，⛔ 不假装为 0。
    pub restore_drift_ticks: u64,
}

impl MetronomeOutcome {
    /// ⭐ 走带状态是否被恢复（⭐ 这一档**要求精确**：停还停、跑还跑）。
    #[must_use]
    pub const fn state_preserved(self) -> bool {
        self.before.state as u8 == self.after.state as u8
    }

    /// ⭐ 位置是否在**有界漂移**之内恢复（⭐ 见 [`MAX_RESTORE_DRIFT_TICKS`]）。
    #[must_use]
    pub const fn position_preserved_within_bound(self) -> bool {
        self.restore_drift_ticks <= MAX_RESTORE_DRIFT_TICKS
    }
}

/// ⭐ **把工程里的节拍器开关拨到 `enabled`**，并**无损**恢复走带现场。
///
/// ⚠ **调用方只剩"没有权威会话"那一支**（`D-UI-29`）：有 `UndoPort` 时界面拨动走的是
/// **文档级提交** ＋ 既有的 60 Hz 发布腿（见模块文档那张表），压根不调到这里 ——
/// 那条路⛔ 停走带、⛔ 换代、⛔ 漂移，而且可撤销、会持久化。
///
/// 顺序（⭐ 负责人裁决 A 的 1–3 条，逐条对应）：
/// 1. 抓现场 ⇒ **先 `stop`**；
/// 2. 改工程字段 ⇒ `reload`（⭐ 换一代引擎，**这一步就是代价**）；
/// 3. `seek(原位置)` ⇒ **按原状态**恢复"跑"或"停"。
///
/// # Errors
///
/// 快照投影失败（`EngineHostError`）—— ⚠ 此时**旧的一代原样保留**（`reload` 的契约），
/// 但走带已经被第 1 步停住 ⇒ 调用方拿到 `Err` 后应当把走带恢复到 `before`。
pub fn set_enabled(
    host: &mut EngineHost,
    project: &YebanProjectV1,
    enabled: bool,
) -> Result<MetronomeOutcome, EngineHostError> {
    apply_transport_config(host, project, |next| {
        next.transport.metronome_enabled = enabled;
    })
}

/// ⭐ **改 `TransportConfig` 的通用内核**（⭐ 通行形状：任何"投影进快照的走带设置"都走它）。
///
/// 顺序（⭐ 负责人裁决 A 的 1–3 条）：① 抓现场 + **先 `stop`** ⇒ ② 改字段 + `reload`
/// ⇒ ③ **先恢复状态、后恢复位置**（⚠ 顺序反了会破坏位置：`play()` 自己会推进；
/// 早期版本把 tick 0 变成了 tick 10，实测踩过）。
fn apply_transport_config(
    host: &mut EngineHost,
    project: &YebanProjectV1,
    mutate: impl FnOnce(&mut YebanProjectV1),
) -> Result<MetronomeOutcome, EngineHostError> {
    let before = TransportSnapshot::from_reading(&host.transport());

    // ① **先 stop**：⛔ 不从"跑"直接换一代。
    host.stop();

    // ② 改字段 ⇒ 换一代引擎（这类设置都在**投影期**进快照，§模块文档）。
    let mut next = project.clone();
    mutate(&mut next);
    host.reload(&next, 0)?;

    // ③ **先恢复状态、后恢复位置**（见上）。
    match before.state {
        // ⭐ 原先在跑 ⇒ 还跑（位置马上在下一行拨回**原位置**）。
        TransportState::Playing => {
            host.play();
        }
        // ⭐ 原先停着 ⇒ 还停：`seek` 只改位置、**不改状态**（`SeekTicks` 的语义），
        // 而第 ① 步已经 `stop` 过 ⇒ 这里**什么都不用做**，状态本来就是停。
        //
        // ⚠ `Recording` 今天**不可达**（`TransportState::Recording` 是预留档、引擎侧没有
        // 入口）⇒ 它落进本支＝"当停档处理"，如实登记，⛔ 不假装支持。
        TransportState::Stopped | TransportState::Recording => {}
    }
    host.seek(before.position_ticks);

    let after_reading = host.transport();
    let after = TransportSnapshot::from_reading(&after_reading);
    Ok(MetronomeOutcome {
        before,
        after,
        enabled: next.transport.metronome_enabled,
        restore_drift_ticks: before.position_ticks.abs_diff(after.position_ticks),
    })
}
