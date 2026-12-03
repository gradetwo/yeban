//! T-FIX-2002076 / T-FIX-674：鼓机生成对话框四颗大旋钮
//! （`drum-gen-complexity-knob` / `drum-gen-intensity-knob` /
//! `drum-gen-swing-knob` / `drum-gen-bars-knob`）实机指针拖动与文本框双向同步，
//! 并驱动真实鼓机生成提交。`bars` 一颗是 T-FIX-674 返工时补上的第四颗。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_700_000_000_000;

#[test]
fn drum_gen_knobs_sync_with_parameters_and_do_not_overlap_inputs() {
    let project = filled_project();
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<drum-gen-knobs>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let view = Rc::new(RefCell::new(view));
    let mut port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view.borrow(), &scene)
    })
    .expect("Tier-1 活窗口构造必须成功");
    host::wire_drum_gen_dialog(port.ui(), Some(Rc::clone(&undo)));
    port.ui().invoke_open_drum_gen();
    assert!(port.ui().get_drum_gen_open(), "鼓机弹窗必须打开");

    port.refresh_tree(None).expect("刷新控件树");
    let mut knob_centers = Vec::new();
    for (knob_id, input_id) in [
        ("drum-gen-complexity-knob", "drum-gen-complexity-input"),
        ("drum-gen-intensity-knob", "drum-gen-intensity-input"),
        ("drum-gen-swing-knob", "drum-gen-swing-input"),
        ("drum-gen-bars-knob", "drum-gen-bars-input"),
    ] {
        let knob = port
            .tree()
            .find_by_id(knob_id)
            .unwrap_or_else(|| panic!("缺少大旋钮 {knob_id}"))
            .bounds
            .expect("大旋钮必须有几何");
        let input = port
            .tree()
            .find_by_id(input_id)
            .unwrap_or_else(|| panic!("缺少输入框 {input_id}"))
            .bounds
            .expect("输入框必须有几何");
        assert!(
            knob.width >= 44 && knob.height >= 44,
            "{knob_id} 尺寸过小: {knob:?}"
        );
        assert!(
            knob.x + (knob.width as i32) <= input.x,
            "{knob_id} ({knob:?}) 不得与 {input_id} ({input:?}) 重叠"
        );
        knob_centers.push((
            knob_id,
            knob.x as f64 + (knob.width as f64) / 2.0,
            knob.y as f64 + (knob.height as f64) / 2.0,
            (knob.width as f64) / 2.0,
            (knob.height as f64) / 2.0,
        ));
    }

    // 真实垂直向上拖动 30px（Knob 满量程 120px ⇒ +25% 量程）：
    // complexity: 50 → 75；intensity: 80 → 100（上限钳制）；swing: 500 → 550。
    // ⚠ 按下点取旋钮**几何中心**（不是写死的 22,22）：T-FIX-1142 把复杂度/强度两颗
    // 旋钮从 44px 放大到 56px，写死的偏移会让 30px 行程变成 24px（50 → 70）。
    // 断言本身（拖 30px = +25% 量程）不变，只是跟随控件尺寸。
    for (knob_id, cx, cy, half_w, half_h) in knob_centers {
        port.dispatch_pointer_down(knob_id, half_w, half_h, PointerButton::Left)
            .expect("按下旋钮");
        port.dispatch_pointer_move(cx, cy - 30.0).expect("拖动旋钮");
        port.dispatch_pointer_up(PointerButton::Left)
            .expect("释放旋钮");
    }

    assert_eq!(port.ui().get_drum_gen_complexity().as_str(), "75");
    assert_eq!(port.ui().get_drum_gen_intensity().as_str(), "100");
    let swing_val: u32 = port
        .ui()
        .get_drum_gen_swing()
        .as_str()
        .parse()
        .expect("摇摆值必须是整数");
    assert!(
        (500..=700).contains(&swing_val) && swing_val > 500,
        "向上拖动摇摆旋钮后应增大且落在 500..=700，实际 {swing_val}"
    );
    let bars_before: u32 = 4;
    let bars_val: u32 = port
        .ui()
        .get_drum_gen_bars()
        .as_str()
        .parse()
        .expect("小节数必须是整数");
    assert!(
        (1..=16).contains(&bars_val) && bars_val > bars_before,
        "向上拖动小节旋钮后应增大且落在 1..=16，实际 {bars_val}"
    );

    let before_undoable = undo.display().undoable;
    // 显式生成（非风格预听）成功后关窗；预听一次性标记先清掉，判据不依赖
    // 旋钮提交是否已消费该标记的时序。
    port.ui().set_drum_gen_preview_once(false);
    port.dispatch_pointer_down("drum-gen-apply-button", 10.0, 10.0, PointerButton::Left)
        .expect("按下生成按钮");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("释放生成按钮");
    port.refresh_tree(None).expect("刷新控件树");
    assert!(
        !port.ui().get_drum_gen_open(),
        "显式生成成功后应提交并关闭弹窗（预听路径才保留）；drum_gen_error={}",
        port.ui().get_drum_gen_error()
    );
    assert_eq!(
        undo.display().undoable,
        before_undoable + 1,
        "生成后撤销栈必须增加新提交"
    );
}
