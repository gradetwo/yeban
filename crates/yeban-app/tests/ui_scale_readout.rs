//! T-FIX-1018：走带栏调式读数必须来自投影，不是 Slint 默认值 / 点击双写。
//!
//! 覆盖：非 C 调工程打开、撤销 / 重做、外部 `SetKeySignature` 后重投影、
//! 点击循环提交的下一格身份、九语下标签不残留中文模板。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::startup_chooser::{key_signature_label, next_key_choice};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::KeySignature;
use yeban_model::Op;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_760_200_000_000;

fn key(sharps_flats: i8, is_minor: bool) -> KeySignature {
    KeySignature {
        sharps_flats,
        is_minor,
    }
}

#[test]
fn transport_scale_readout_is_projection_owned_and_cycle_is_model_driven() {
    let mut project = yeban_model::samples::filled_project();
    project.key_signature = Some(key(-1, true)); // D 小调：非 C，也不是旧界面的三连值
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<T-FIX-1018>", "yeban-app", project.clone(), NOW_MS).expect("撤销会话"),
    ));
    let production = ProductionLoop::start(&project, 0).expect("引擎");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));

    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();
    host::wire_undo(ui, &undo);
    host::wire_aether_actions(
        ui,
        Rc::clone(&undo),
        engine,
        view_cell,
        Rc::new(yeban_app::file_picker::NoPicker),
    );

    // 1) 打开非 C 调工程：首帧就是投影标签，不是默认 C Minor。
    assert_eq!(ui.get_scale_text().as_str(), "D 小调");
    assert_eq!(
        ui.get_scale_text().as_str(),
        key_signature_label(Some(key(-1, true)), Language::ZhCn)
    );

    // 2) 外部/模型改写后重投影：显示跟随工程，而不是停在上一次点击值。
    let old_key = project.key_signature;
    let new_key = Some(key(6, false)); // F♯ 大调
    let mut changed = project.clone();
    changed.key_signature = new_key;
    undo.commit_ops(
        NOW_MS + 1,
        "external SetKeySignature",
        vec![Op::SetKeySignature {
            old_key_signature: old_key,
            new_key_signature: new_key,
        }],
    )
    .expect("提交外部改写");
    host::apply_view(
        ui,
        &ViewState::from_project(&changed).expect("改写后投影"),
        1440.0,
        0.0,
    );
    assert_eq!(ui.get_scale_text().as_str(), "F♯ 大调");

    // 3) 撤销 / 重做都经过同一条投影，读数必须跟着版本走。
    ui.invoke_undo_step();
    assert_eq!(ui.get_scale_text().as_str(), "D 小调");
    ui.invoke_redo_step();
    assert_eq!(ui.get_scale_text().as_str(), "F♯ 大调");

    // 4) 点击循环：界面只回送宿主投影的下一格身份；提交后读数由投影回填。
    let before = undo.try_project().expect("工程").key_signature;
    let next_token = ui.get_scale_next_key_token();
    ui.invoke_transport_set_scale(next_token);
    let after = undo.try_project().expect("工程").key_signature;
    assert_eq!(after, next_key_choice(before));
    assert_eq!(
        ui.get_scale_text().as_str(),
        key_signature_label(after, Language::ZhCn)
    );

    // 5) 九语：同一个稳定身份重标，除 zh-CN 外不得残留中文“大调/小调”模板。
    for lang in Language::ALL {
        host::apply_language(ui, lang);
        let label = ui.get_scale_text().to_string();
        assert_eq!(label, key_signature_label(after, lang), "{lang:?}");
        if lang != Language::ZhCn {
            assert!(
                !label.contains("大调") && !label.contains("小调"),
                "非中文语言残留中文调式模板：{lang:?} => {label}"
            );
        }
    }
    host::apply_language(ui, Language::ZhCn);
}
