//! T-FIX-2003135 定向判据：MIDI CC 会话态必须跨引擎换代交接。
//!
//! 旧实现 `reload` / `open_device_on` 造新 `EngineRuntime` 时只同步监听开关，
//! `ControlChangeState` 回到空表 ⇒ 外部控制器不补发时 CC7/CC10 跳回默认。
//! 本判据在旧代码上必须在第二次 `reload` 后读到 `None`。

use yeban_app::engine_host::EngineHost;
use yeban_engine::ring::EngineEvent;
use yeban_model::samples::filled_project;

const CHANNELS: u16 = 2;

#[test]
fn control_change_table_survives_engine_reload() {
    let project = filled_project();
    let mut host = EngineHost::new();
    host.reload(&project, 1).expect("首次重建");

    // 模拟外部控制器只发一次 CC7（音量）/ CC10（声相），之后不再补发。
    let written = host.send_engine_events(&[
        EngineEvent::ControlChange {
            controller: 7,
            value: 42,
        },
        EngineEvent::ControlChange {
            controller: 10,
            value: 99,
        },
    ]);
    assert_eq!(written, 2, "空环必须收下这两条 CC");

    let block = EngineHost::quantum_frames();
    let mut out = vec![0.0_f32; block * usize::from(CHANNELS)];
    assert_eq!(
        host.render_into(&mut out, CHANNELS, 1),
        1,
        "推一个量子让 CC 在事件边界落地"
    );
    let state = host.engine_control_change().expect("控制驱动腿有运行时");
    assert_eq!(state.received(7), Some(42), "CC7 必须真的写进引擎表");
    assert_eq!(state.received(10), Some(99), "CC10 必须真的写进引擎表");

    // 换代：新运行时必须继承旧表，而不是 `ControlChangeState::new()`。
    host.reload(&project, 2).expect("换代重建");
    let after = host.engine_control_change().expect("换代后仍有运行时");
    assert_eq!(
        after.received(7),
        Some(42),
        "换代后 CC7 不能归零（音量不能跳回默认）"
    );
    assert_eq!(
        after.received(10),
        Some(99),
        "换代后 CC10 不能归零（声相不能回中）"
    );
    assert_eq!(after.received_count(), 2, "只应交接收到过的两条");
}
