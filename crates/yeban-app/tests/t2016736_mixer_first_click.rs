//! T-FIX-2016736 F4 真实 UI 回归：混音台 M/S 首击必须同步翻转。
//!
//! 黑盒实测：Mute 首击 700ms 内 ToggleState 不变、0px 变化，次击 69ms 生效；
//! Solo 首击正常（Mute 之后测，提交路径已热）。根因：点击后的提交+全量重投影
//! 冷启动超过观测窗，视觉 `checked` 全靠重投影回填。本单修法：提交前乐观翻转
//! 开关行（与 `preview_macro_value` 同款就地写模式），模型仍是唯一真源。
//!
//! 本测试在 LivePort 真实窗口上连续点按 Mute / Solo 各 6 次，断言每次调用后
//! 显示与模型立即一致（首击成功率 100% 的逻辑等价）。时延数值只打印不设硬门：
//! 本地 debug 构建的耗时不是验收口径，<100ms 的 Windows 实机复测仍待管理侧补测。

use slint::Model as _;
use std::rc::Rc;
use std::str::FromStr as _;
use std::time::Instant;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ids::EntityId;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn setup() -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let session =
        UndoSession::open("t2016736", "ui-test", project.clone(), 1).expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_mixer_edit(port.ui(), &undo);
    port.window().request_redraw();
    (port, undo)
}

/// （模型值，显示值）：模型取工程轨字段，显示取 `track-mutes/track-solos` 行。
fn track_switch(undo: &UndoPort, ui: &MainWindow, index: usize, mute: bool) -> (bool, bool) {
    let id = ui
        .get_track_ids()
        .row_data(index)
        .unwrap_or_default()
        .to_string();
    let track_id = EntityId::from_str(id.as_str()).expect("track id 必须可解析");
    let project = undo.project();
    let track = project.tracks.get(&track_id).expect("track 必须在工程里");
    let model = if mute { track.mute } else { track.solo };
    let display = if mute {
        ui.get_track_mutes().row_data(index).unwrap_or(false)
    } else {
        ui.get_track_solos().row_data(index).unwrap_or(false)
    };
    (model, display)
}

#[test]
fn mixer_mute_first_click_flips_synchronously() {
    let (port, undo) = setup();
    let ui = port.ui();
    for round in 0..6 {
        let (model_before, display_before) = track_switch(&undo, ui, 0, true);
        let started = Instant::now();
        ui.invoke_mixer_mute_toggle(0);
        let elapsed = started.elapsed();
        let (model_after, display_after) = track_switch(&undo, ui, 0, true);
        println!("mute round {round}: {elapsed:?}");
        assert_ne!(
            model_after, model_before,
            "第 {round} 次 Mute 点击必须翻转模型"
        );
        assert_eq!(
            display_after, model_after,
            "第 {round} 次 Mute 点击后显示必须与模型一致"
        );
        assert_eq!(
            display_after, !display_before,
            "第 {round} 次 Mute 点击必须同步翻转显示（首击不得吞点）"
        );
    }
}

#[test]
fn mixer_solo_first_click_flips_synchronously() {
    let (port, undo) = setup();
    let ui = port.ui();
    for round in 0..6 {
        let (model_before, display_before) = track_switch(&undo, ui, 0, false);
        let started = Instant::now();
        ui.invoke_mixer_solo_toggle(0);
        let elapsed = started.elapsed();
        let (model_after, display_after) = track_switch(&undo, ui, 0, false);
        println!("solo round {round}: {elapsed:?}");
        assert_ne!(
            model_after, model_before,
            "第 {round} 次 Solo 点击必须翻转模型"
        );
        assert_eq!(
            display_after, model_after,
            "第 {round} 次 Solo 点击后显示必须与模型一致"
        );
        assert_eq!(
            display_after, !display_before,
            "第 {round} 次 Solo 点击必须同步翻转显示"
        );
    }
}
