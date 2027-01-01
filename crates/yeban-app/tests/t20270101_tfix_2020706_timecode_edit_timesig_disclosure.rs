//! T-FIX-2020706：主时间码点击必须真正进入编辑状态机；非零播放头改拍号须披露写入拍号点而非起始拍号。
//!
//! 覆盖两 locale（zh-CN / en-US），钉死各自文案：
//! 1) 单击/双击主时间码 → 出现 `transport-timecode-field`；回车提交合法 Bar.Beat.Tick 时间码，
//!    非法文本响亮提示且不改走带，Esc 取消并静默退出；
//! 2) 非零播放头把顶栏拍号改为 3/4 → 写入 `time_signature_map` 点（tick 3840，第 2 小节起），
//!    起始拍号保持 4/4；toast/模块回执点名小节与「起始拍号不变」，顶栏读数保持 4/4 与之口径一致。

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{SharedProject, UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{KeyCode, Permission, PointerButton, Size, UiTestPort};

const WIN_W: u32 = 1600;
const WIN_H: u32 = 900;

fn click_id(port: &mut LivePort<MainWindow>, id: &str) {
    let bounds = {
        let tree = port.refresh_tree(None).expect("refresh tree");
        tree.find_by_id(id)
            .and_then(|node| node.bounds)
            .unwrap_or_else(|| panic!("node `{id}` must have bounds"))
    };
    let (cx, cy) = (
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
    );
    port.dispatch_pointer_move(f64::from(bounds.x) + cx, f64::from(bounds.y) + cy)
        .expect("pointer move");
    port.dispatch_pointer_down(id, cx, cy, PointerButton::Left)
        .expect("pointer down");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("pointer up");
    port.window().request_redraw();
}

fn click_field(port: &mut LivePort<MainWindow>, id: &str) {
    let bounds = {
        let tree = port.refresh_tree(None).expect("refresh tree");
        tree.find_by_id(id)
            .and_then(|node| node.bounds)
            .unwrap_or_else(|| panic!("node `{id}` must have bounds"))
    };
    let (cx, cy) = (
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
    );
    port.dispatch_pointer_down(id, cx, cy, PointerButton::Left)
        .expect("field down");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("field up");
}

fn type_text(port: &mut LivePort<MainWindow>, text: &str) {
    for ch in text.chars() {
        port.dispatch_key_press(KeyCode::Character(ch))
            .expect("type char");
    }
}

fn field_present(port: &mut LivePort<MainWindow>) -> bool {
    port.window().request_redraw();
    port.refresh_tree(None)
        .expect("refresh tree")
        .find_by_id("transport-timecode-field")
        .is_some()
}

fn assert_timecode_click_state_machine(port: &mut LivePort<MainWindow>, lang: Language) {
    port.ui().set_playhead_ticks(0);
    assert!(
        host::apply_language(port.ui(), lang),
        "apply_language({lang:?})"
    );
    assert!(!field_present(port), "初始不得显示时间码输入框 ({lang:?})");

    // 单击主时间码（含标签区域）：必须真正打开输入框，而不是只出 hover tooltip。
    click_id(port, "transport-timecode");
    assert!(
        field_present(port),
        "单击主时间码后必须出现 transport-timecode-field ({lang:?})"
    );
    let draft = {
        let tree = port.refresh_tree(None).expect("tree after click");
        tree.find_by_id("transport-timecode-field")
            .and_then(|node| node.value.clone())
            .unwrap_or_default()
    };
    assert!(
        draft.is_empty(),
        "进入编辑即清空草稿，便于快速敲入完整时间码: {draft:?}"
    );

    // 非法文本：回车须响亮提示，且走带不得改变。
    let before_ticks = port.ui().get_playhead_ticks();
    click_field(port, "transport-timecode-field");
    type_text(port, "bad");
    port.dispatch_key_press(KeyCode::Return)
        .expect("return invalid");
    assert!(!field_present(port), "非法提交后应按既有语义结束编辑");
    let notice = match lang {
        Language::ZhCn => "时间码无效",
        Language::EnUs => "Invalid timecode",
        other => panic!("unexpected locale: {other:?}"),
    };
    let status = port.ui().get_module_status_text().to_string();
    assert!(
        status.contains(notice),
        "非法时间码必须响亮拒绝，期望含 {notice:?}，实际 {status:?}"
    );
    assert_eq!(
        port.ui().get_playhead_ticks(),
        before_ticks,
        "非法时间码不得定位走带"
    );

    // 再次打开（英文 locale 用双击覆盖双击路径），敲入 Bar.Beat.Tick 格式回车。
    if matches!(lang, Language::EnUs) {
        click_id(port, "transport-timecode");
        click_id(port, "transport-timecode");
    } else {
        click_id(port, "transport-timecode");
    }
    assert!(
        field_present(port),
        "再次点击主时间码必须重新打开输入框 ({lang:?})"
    );
    // 无头 EngineHost 没有音频事件环，定位后的走带读数无法在这里回读
    //（同 t20261223_locate_timecode 的既有口径）。清掉上一条错误回执后，
    // 合法提交不得再写「时间码无效」；若解析失败 handler 必定重新写出该错误。
    port.ui().set_module_status_text("".into());
    click_field(port, "transport-timecode-field");
    type_text(port, "060.01.000");
    {
        let tree = port.refresh_tree(None).expect("tree before enter");
        let draft = tree
            .find_by_id("transport-timecode-field")
            .and_then(|node| node.value.clone())
            .unwrap_or_default();
        assert_eq!(
            draft, "060.01.000",
            "点击打开后键入的草稿必须完整进入输入框，不得拼上旧读数"
        );
    }
    port.dispatch_key_press(KeyCode::Return)
        .expect("return valid");
    assert!(!field_present(port), "合法提交后输入框退出");
    let status = port.ui().get_module_status_text().to_string();
    assert!(
        !status.contains("时间码无效") && !status.contains("Invalid timecode"),
        "060.01.000 属既有 Bar.Beat.Tick 格式，回车不得被判无效: {status:?}"
    );

    // Esc 取消：未提交的新草稿必须作废，且不得误触发无效/成功提交回执。
    port.ui().set_module_status_text("".into());
    click_id(port, "transport-timecode");
    assert!(field_present(port), "Esc 测试前须先打开输入框");
    click_field(port, "transport-timecode-field");
    type_text(port, "999.01.000");
    port.dispatch_key_press(KeyCode::Escape).expect("escape");
    assert!(!field_present(port), "Esc 必须关闭时间码编辑");
    let status = port.ui().get_module_status_text().to_string();
    assert!(
        status.is_empty(),
        "Esc 取消必须静默退出编辑、不提交也不报无效: {status:?}"
    );
}

fn assert_nonzero_time_signature_disclosure(port: &mut LivePort<MainWindow>, lang: Language) {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("demo projection");
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    assert!(
        host::apply_language(port.ui(), lang),
        "apply_language({lang:?})"
    );
    let session =
        UndoSession::open("t2020706-timesig", "ui-test", project.clone(), 1).expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_time_signature_commit(port.ui(), &undo);
    // 清掉上一段 state-machine 留下的错误 toast，保证本段回执从干净槽位开始。
    port.ui().invoke_dismiss_toast();
    port.ui().set_module_status_text("".into());

    // 非零播放头：4/4 第一小节内 tick 1000（非 0）→ 3/4 应落在下一小节线 tick 3840。
    port.ui().set_playhead_ticks(1000);
    let initial_display = port.ui().get_time_signature_display().to_string();
    assert_eq!(initial_display, "4/4", "初始顶栏拍号读数");

    click_id(port, "transport-time-signature-button");
    assert!(
        port.refresh_tree(None)
            .expect("tree after click")
            .find_by_id("transport-time-signature-field")
            .is_some(),
        "点击顶栏拍号须打开编辑输入"
    );
    type_text(port, "3/4");
    port.dispatch_key_press(KeyCode::Return)
        .expect("return 3/4");

    let project_after = undo.project();
    assert_eq!(
        (
            project_after.time_signature.numerator,
            project_after.time_signature.denominator
        ),
        (4, 4),
        "非零播放头改拍号不得改起始拍号"
    );
    let map: Vec<Value> = project_after
        .time_signature_map
        .iter()
        .map(|(tick, ts)| {
            serde_json::json!({
                "tick": *tick,
                "numerator": ts.numerator,
                "denominator": ts.denominator,
            })
        })
        .collect();
    assert_eq!(
        map,
        vec![serde_json::json!({"tick": 3840, "numerator": 3, "denominator": 4})],
        "应只写入第 2 小节（tick 3840）的拍号点"
    );

    let expected_notice = match lang {
        Language::ZhCn => "已在第 2 小节插入拍号 3/4（起始拍号不变）",
        Language::EnUs => "Inserted meter at bar 2: 3/4 (initial meter unchanged)",
        other => panic!("unexpected locale: {other:?}"),
    };
    let status = port.ui().get_module_status_text().to_string();
    let toast = port.ui().get_toast_message().to_string();
    assert_eq!(
        status, expected_notice,
        "模块回执必须明确披露拍号点落在第 2 小节且起始拍号不变 ({lang:?})"
    );
    assert_eq!(
        toast, expected_notice,
        "toast 与模块回执必须同文案披露拍号点 ({lang:?})"
    );
    assert_eq!(
        port.ui().get_time_signature_display().to_string(),
        "4/4",
        "顶栏读数保持起始拍号 4/4，与 toast「起始拍号不变」一致"
    );
}

#[test]
fn timecode_click_edit_and_nonzero_timesig_disclosure_zh_and_en() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("demo projection");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(
        Size::new(WIN_W, WIN_H),
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("main window");
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    let shared = SharedProject::new(project);
    host::wire_timecode_commit(port.ui(), Rc::clone(&engine), Some(shared));

    for lang in [Language::ZhCn, Language::EnUs] {
        // 先跑拍号披露：活尖端若已修（604d01a69）应直接通过，再进入时间码点击判据。
        assert_nonzero_time_signature_disclosure(&mut port, lang);
        assert_timecode_click_state_machine(&mut port, lang);
    }
}
