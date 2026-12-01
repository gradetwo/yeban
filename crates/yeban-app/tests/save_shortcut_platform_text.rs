//! T-FIX-2004154：Ctrl+S 在不同后端给出的 `event.text` 形态下都必须落盘。
//!
//! 红对照（修复前）：`"s"` / `"S"` 落盘，而控制字符 `"\u{13}"`（Windows `WM_CHAR` /
//! winit 的 `Ctrl+S` 形态）被 `LogicalKey::from_text` 判成"不是按键" ⇒ 宿主不消费、
//! 文件不写、状态栏不报 —— 真机读数 ISS-MX4RG0V5-DC99AB 的"Ctrl+S 不落盘"。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::file_picker::{FilePicker, PickerRequest};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::{Permission, PointerButton, UiTestPort as _};
use yeban_ui_test_port::render::LivePort;

struct NoPicker;
impl FilePicker for NoPicker {
    fn choose_open(&self, _r: &PickerRequest) -> Option<std::path::PathBuf> {
        None
    }
    fn choose_save(&self, _r: &PickerRequest) -> Option<std::path::PathBuf> {
        None
    }
    fn can_prompt(&self) -> bool {
        false
    }
}

#[test]
fn every_platform_text_form_of_ctrl_s_writes_the_project() {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 0)
    })
    .expect("Tier-1 平台");

    let dir = std::env::temp_dir().join(format!("t2004154-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("临时目录");
    let file = dir.join("probe.yeban");
    let _ = std::fs::remove_file(&file);

    let shared = Rc::new(RefCell::new(project.clone()));
    host::wire_trigger_shortcut(port.ui());
    host::wire_keys(
        port.ui(),
        Rc::new(RefCell::new(Default::default())),
        None,
        None,
        Some(Rc::clone(&shared)),
    );
    host::wire_save(
        port.ui(),
        host::SaveStatus {
            target: Some(file.clone()),
            project: Rc::clone(&shared),
        },
        None,
        Rc::new(NoPicker),
        None,
    );

    // ① 三路里的"键"这一路：后端给的 text 三种形态都要落盘。
    for text in ["s", "S", "\u{13}"] {
        let _ = std::fs::remove_file(&file);
        let handled = port
            .ui()
            .invoke_key_action(text.into(), false, true, false, false);
        assert!(handled, "Ctrl+S 的 text={text:?} 必须被宿主消费");
        assert!(file.exists(), "Ctrl+S 的 text={text:?} 必须落盘");
    }

    // ② 顶栏保存按钮：与 Ctrl+S / 菜单同一个 `save-project` 回调。
    let _ = std::fs::remove_file(&file);
    port.refresh_tree(None).expect("活树");
    port.dispatch_pointer_down("transport-save-button", 15.0, 14.0, PointerButton::Left)
        .expect("顶栏保存按钮必须在活树里");
    port.dispatch_pointer_up(PointerButton::Left).expect("抬指");
    assert!(file.exists(), "顶栏保存按钮必须落盘");

    // ③ 菜单路径（同一个回调）。
    let _ = std::fs::remove_file(&file);
    port.ui().invoke_save_project();
    assert!(file.exists(), "菜单「保存工程」必须落盘");

    // ④ 反例：带 Alt 的 `\u{13}` 是 Slint 的 AltGr 码位，不许被折成 Ctrl+S。
    let _ = std::fs::remove_file(&file);
    let handled = port
        .ui()
        .invoke_key_action("\u{13}".into(), false, true, true, false);
    assert!(!handled, "AltGr 形态不许被当成 Ctrl+S");
    assert!(!file.exists(), "AltGr 形态不许写盘");

    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir(&dir);
}
