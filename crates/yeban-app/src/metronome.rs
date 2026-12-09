//! **节拍器的控制面落点**（`[ARCH-RT-001]` 的宿主侧那一半）。

use crate::engine_host::{EngineHost, EngineHostError};
use yeban_engine::transport::{TransportReading, TransportState};
use yeban_model::YebanProjectV1;

/// ⭐ **位置恢复的漂移上限**（tick）。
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
fn apply_transport_config(
    host: &mut EngineHost,
    project: &YebanProjectV1,
    mutate: impl FnOnce(&mut YebanProjectV1),
) -> Result<MetronomeOutcome, EngineHostError> {
    let before = TransportSnapshot::from_reading(&host.transport());

    host.stop_nonblocking();

    let mut next = project.clone();
    mutate(&mut next);
    host.reload(&next, 0)?;

    match before.state {
        TransportState::Playing => {
            host.play_nonblocking();
        }
        TransportState::Stopped | TransportState::Recording => {}
    }
    host.seek_nonblocking(before.position_ticks);

    let after_reading = host.gui_transport_frame().reading;
    let after = TransportSnapshot::from_reading(&after_reading);
    Ok(MetronomeOutcome {
        before,
        after,
        enabled: next.transport.metronome_enabled,
        restore_drift_ticks: before.position_ticks.abs_diff(after.position_ticks),
    })
}
