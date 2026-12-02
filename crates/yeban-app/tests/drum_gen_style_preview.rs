//! T-FIX-687：鼓机**选风格即生成预听 loop**。
//!
//! 判据在真实 Tier-1 活窗口里点 `drum-gen-style-1`（真指针按下/释放），断言：
//! 风格与摇摆立即更新、弹窗不关、现有生成通道恰好新增一条已摆放的 MIDI 片段，
//! 其音符数等于 theory 用该风格 + 当前四参数生成的结果（证"真的生成了，不是只改下标"）。
//! 另有一条响亮失败：越界风格下标给 error，不生成。

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::EntityId;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_700_000_000_000;

struct Fixture {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
}

impl Fixture {
    fn new() -> Self {
        let project = filled_project();
        let undo = Rc::new(UndoPort::new(
            UndoSession::open("<drum-style-preview>", "yeban-app", project.clone(), NOW_MS)
                .expect("撤销会话必须能打开"),
        ));
        let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
        let scene = DemoScene::from_view(&view);
        let view = Rc::new(RefCell::new(view));
        let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window(&view.borrow(), &scene)
        })
        .expect("Tier-1 平台 + 生产窗口构造入口");
        host::wire_drum_gen_dialog(port.ui(), Some(Rc::clone(&undo)));
        port.ui().invoke_open_drum_gen();
        assert!(port.ui().get_drum_gen_open(), "打开回调必须真的开窗");
        Self { port, undo }
    }

    fn ui(&self) -> &MainWindow {
        self.port.ui()
    }

    fn click_style(&mut self, index: i32) {
        self.port.refresh_tree(None).expect("点击前重抓几何");
        let id = format!("drum-gen-style-{index}");
        let bounds = self
            .port
            .tree()
            .find_by_id(&id)
            .unwrap_or_else(|| panic!("控件树里必须有 {id}"))
            .bounds
            .expect("风格行必须有几何");
        assert!(bounds.width > 0 && bounds.height > 0, "{id} 几何为零");
        self.port
            .dispatch_pointer_down(&id, 4.0, 4.0, PointerButton::Left)
            .expect("风格行必须可按下");
        self.port
            .dispatch_pointer_up(PointerButton::Left)
            .expect("释放必须送达");
    }
}

fn clip_ids(project: &yeban_model::YebanProjectV1) -> BTreeSet<EntityId> {
    project.clip_pool.keys().copied().collect()
}

/// 点第二行风格 ⇒ 立即生成一条已摆放、可走带预听的 loop；弹窗留在原地。
#[test]
fn picking_a_style_generates_one_placed_pattern_immediately() {
    let mut fx = Fixture::new();
    let ui = fx.ui().clone_strong();
    let before = clip_ids(&fx.undo.project());
    let styles = yeban_theory::factory_drum_styles().expect("出厂预置");
    let expected_swing = styles[1].swing_permille;

    fx.click_style(1);
    assert_eq!(ui.get_drum_gen_style_index(), 1, "风格下标必须立刻更新");
    assert_eq!(
        ui.get_drum_gen_swing(),
        expected_swing.to_string(),
        "摇摆必须先播种为该风格定值，再按它生成"
    );
    assert!(
        ui.get_drum_gen_open(),
        "选风格生成的是预听 loop，弹窗必须留着继续挑"
    );
    assert_eq!(ui.get_drum_gen_error(), "", "成功不得留错误");

    let after = fx.undo.project();
    let new_clips: Vec<&yeban_model::ClipPoolEntry> = after
        .clip_pool
        .values()
        .filter(|entry| !before.contains(&entry.id))
        .collect();
    assert_eq!(new_clips.len(), 1, "一次选风格必须恰好生成一条片段");
    let new_id = new_clips[0].id;
    let notes = new_clips[0].content.notes().expect("鼓机片段必须是 MIDI");

    // 预听的前提是它在时间线上（`drum_gen_ops` 的 AddClipPlacement），不是只躺在池里。
    assert!(
        after.tracks.values().any(|track| track
            .clips
            .values()
            .any(|placement| placement.clip_id == new_id)),
        "新 loop 必须已摆放，才能被现有走带预听"
    );

    let expected = yeban_theory::generate_drum_pattern(
        &styles[1],
        &yeban_theory::DrumGenParams {
            complexity: 50,
            intensity: 80,
            swing_permille: Some(expected_swing),
            seed: after.rng_seed,
            bars: 4,
            fill: ui.get_drum_gen_fill(),
        },
    )
    .expect("该风格 + 当前参数必须能生成");
    assert_eq!(notes.len(), expected.len(), "必须用该风格真的生成 pattern");
}

/// 生成失败要响亮：越界风格下标写 error，且不新增半成品片段。
#[test]
fn an_out_of_range_style_refuses_loudly_without_generating() {
    let fx = Fixture::new();
    let ui = fx.ui().clone_strong();
    let before = clip_ids(&fx.undo.project());
    ui.invoke_drum_gen_style_picked(9_999);
    let error = ui.get_drum_gen_error();
    assert!(
        error.contains("越界") && error.contains("9999"),
        "越界风格必须点名失败，实际 {error:?}"
    );
    let after = fx.undo.project();
    assert_eq!(clip_ids(&after), before, "失败路径不得留下半成品片段");
}

/// T-FIX-2004991：选 Trap 只生成鼓型并新建「Trap Drums」轨，工程 bpm 保持夹具
/// 的 128；回执写明落点、起始小节与“保留工程 BPM”，弹窗不关。
#[test]
fn picking_trap_keeps_project_bpm_and_reports_preserved() {
    let mut fx = Fixture::new();
    let ui = fx.ui().clone_strong();
    assert_eq!(fx.undo.project().bpm, 128.0, "夹具工程 bpm 必须是 128");

    fx.click_style(0);
    assert_eq!(
        fx.undo.project().bpm,
        128.0,
        "选 Trap 不得把工程 bpm 改成风格默认 140"
    );
    assert!(
        fx.undo
            .project()
            .tracks
            .values()
            .any(|track| track.name == "Trap Drums"),
        "必须新建「Trap Drums」轨承载生成结果"
    );
    assert!(ui.get_drum_gen_open(), "预听生成后弹窗必须留着继续挑");
    assert_eq!(ui.get_drum_gen_error(), "", "成功不得留错误");
    assert!(ui.get_show_floating_toast(), "成功回执 toast 必须可见");
    let toast = ui.get_toast_message();
    assert!(
        toast.contains("保留工程 128 BPM"),
        "回执必须写明工程 BPM 未改，实际 {toast:?}"
    );
    assert!(
        toast.contains("Trap Drums") && toast.contains("第 1 小节起"),
        "回执必须点名目标轨与起始小节，实际 {toast:?}"
    );
}

/// T-FIX-2004991：连续换风格也只生成鼓型，工程 bpm 一次都不跟着风格默认走
///（lofi 默认 80、drill 默认 142 都不得落到工程上）。
#[test]
fn picking_styles_never_changes_project_bpm() {
    let mut fx = Fixture::new();
    fx.click_style(3);
    assert_eq!(
        fx.undo.project().bpm,
        128.0,
        "选 lofi 不得把工程 bpm 改成 80"
    );
    fx.click_style(1);
    assert_eq!(
        fx.undo.project().bpm,
        128.0,
        "选 drill 不得把工程 bpm 改成 142"
    );
}

/// T-FIX-2004991：撤销一次 ⇒ 该次生成的新鼓轨与片段消失，工程 bpm 始终不变。
#[test]
fn undo_after_style_pick_removes_new_track_and_keeps_bpm() {
    let mut fx = Fixture::new();
    let before = clip_ids(&fx.undo.project());
    let before_bpm = fx.undo.project().bpm;
    let before_tracks = fx.undo.project().tracks.len();
    fx.click_style(0);
    assert_eq!(fx.undo.project().bpm, before_bpm, "生成不得改工程 bpm");
    assert_eq!(
        fx.undo.project().tracks.len(),
        before_tracks + 2,
        "一次选风格必须新建一条鼓轨 + 一条鼓总线"
    );
    let after_pick = clip_ids(&fx.undo.project());
    assert_eq!(
        after_pick.len(),
        before.len() + 1,
        "一次选风格必须恰好新增一条片段"
    );

    fx.undo.perform(UiAction::Undo);
    assert_eq!(
        fx.undo.project().bpm,
        before_bpm,
        "撤销后 bpm 仍必须是原工程值"
    );
    assert_eq!(
        clip_ids(&fx.undo.project()),
        before,
        "撤销后该次生成的片段必须消失"
    );
    assert_eq!(
        fx.undo.project().tracks.len(),
        before_tracks,
        "撤销后该次新建的鼓轨必须一并消失"
    );
}

/// T-FIX-2004991：生成按钮（非预听）同样保留工程 BPM，成功后关窗并点名落点。
#[test]
fn generate_button_keeps_bpm_and_closes_dialog() {
    let fx = Fixture::new();
    let ui = fx.ui().clone_strong();
    assert_eq!(fx.undo.project().bpm, 128.0, "夹具工程 bpm 必须是 128");
    // 缺省选中风格 0（Trap），直接走生成按钮通道。
    ui.invoke_apply_drum_gen();
    assert_eq!(
        fx.undo.project().bpm,
        128.0,
        "生成后工程 bpm 必须仍是 128，不得落到风格默认 140"
    );
    assert!(
        fx.undo
            .project()
            .tracks
            .values()
            .any(|track| track.name == "Trap Drums"),
        "生成按钮必须新建「Trap Drums」轨"
    );
    assert!(!ui.get_drum_gen_open(), "生成按钮成功后弹窗必须关闭");
    assert_eq!(ui.get_drum_gen_error(), "", "成功不得留错误");
    let toast = ui.get_toast_message();
    assert!(
        toast.contains("保留工程 128 BPM"),
        "回执必须写明工程 BPM 未改，实际 {toast:?}"
    );
}

/// T-FIX-2002234：选 acoustic 风格必须在对话框里写明"缺采样、需装哪件"，
/// 且不当作生成失败（`error` 仍为空）；再选电子风格时提示清空。
#[test]
fn acoustic_style_shows_optional_sample_library_note() {
    let fx = Fixture::new();
    let ui = fx.ui().clone_strong();
    let styles = yeban_theory::factory_drum_styles().expect("出厂预置");
    let acoustic = styles
        .iter()
        .position(|preset| preset.kit_family == yeban_theory::KitFamily::Acoustic)
        .expect("至少一个 acoustic 风格");
    let electronic = styles
        .iter()
        .position(|preset| preset.kit_family == yeban_theory::KitFamily::Electronic)
        .expect("至少一个电子风格");

    assert_eq!(
        ui.get_drum_gen_kit_note(),
        "",
        "电子缺省风格不得有采样库提示"
    );
    ui.invoke_drum_gen_style_picked(acoustic as i32);
    let note = ui.get_drum_gen_kit_note().to_string();
    assert!(
        note.contains("Virtuosity"),
        "提示必须写明采样库，实际 {note:?}"
    );
    assert!(note.contains("缺"), "提示必须写明缺失，实际 {note:?}");
    assert_eq!(ui.get_drum_gen_error(), "", "采样库提示不是生成失败");

    ui.invoke_drum_gen_style_picked(electronic as i32);
    assert_eq!(ui.get_drum_gen_kit_note(), "", "电子风格提示必须清空");
}
