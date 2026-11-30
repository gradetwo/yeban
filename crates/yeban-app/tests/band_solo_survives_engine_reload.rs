//! T-FIX-2003136 定向判据：频段独奏是跨引擎重建的 desired 状态。
//!
//! 旧实现 `open_device_on` / `reload` 造新 `EngineRuntime` 后不交接 `band_solo`，
//! 滤波器回到未激活；若 UI 仍显示独奏，用户听到的其实是全频带。本判据在旧代码上
//! 必须在第二次 `reload` 后读到 `None`。

use yeban_app::engine_host::{BandSoloDisposition, EngineHost};
use yeban_model::samples::filled_project;

#[test]
fn band_solo_desired_state_survives_engine_reload() {
    let project = filled_project();
    let mut host = EngineHost::new();
    host.reload(&project, 1).expect("首次重建");

    assert_eq!(
        host.set_band_solo(Some(3)),
        BandSoloDisposition::Direct,
        "控制驱动腿必须直接送达"
    );
    assert_eq!(host.band_solo(), Some(Some(3)), "首次设置须武装 Mid");

    host.reload(&project, 1).expect("换代重建");
    assert_eq!(
        host.band_solo(),
        Some(Some(3)),
        "换代后必须把 desired 频段重新 apply，不能静默清空"
    );

    assert_eq!(host.set_band_solo(None), BandSoloDisposition::Direct);
    host.reload(&project, 1).expect("再次重建");
    assert_eq!(host.band_solo(), Some(None), "关闭独奏同样要跨换代保持");
}
