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
        // 钉住语言：`@tr` 默认跟系统 locale，英文 CI 上中文断言会假红。
        host::apply_language(port.ui(), yeban_app::cli::Language::ZhCn);
        port.ui().invoke_open_drum_gen();
        assert!(port.ui().get_drum_gen_open(), "打开回调必须真的开窗");
        Self { port, undo }
    }

    fn ui(&self) -> &MainWindow {
        self.port.ui()
    }

    /// 读控件树里某个 `accessible-id` 的标签（无障碍/文字两条路径都落到 label 上）。
    fn tree_label(&mut self, id: &str) -> String {
        self.port.refresh_tree(None).expect("读控件树前重抓");
        self.port
            .tree()
            .find_by_id(id)
            .unwrap_or_else(|| panic!("控件树里必须有 {id}"))
            .label
            .clone()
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

/// 真指针点选过门角色，草稿音符随角色变化，控件树同步读出选中状态。
#[test]
fn picking_fill_phrase_replaces_the_preview_with_the_selected_loop() {
    let mut fx = Fixture::new();
    let before = clip_ids(&fx.undo.project());
    let ui = fx.ui().clone_strong();
    fx.click_style(1);
    let preset = yeban_theory::factory_drum_styles().unwrap().remove(1);
    for (index, phrase) in preset.loops().iter().enumerate() {
        let expected = if index == 1 {
            format!("已选：{}", phrase.name_zh)
        } else {
            phrase.name_zh.clone()
        };
        assert_eq!(fx.tree_label(&format!("drum-gen-loop-{index}")), expected);
    }
    let previous = clip_ids(&fx.undo.project());

    fx.port
        .dispatch_pointer_down("drum-gen-loop-7", 4.0, 4.0, PointerButton::Left)
        .unwrap();
    fx.port.dispatch_pointer_up(PointerButton::Left).unwrap();

    assert!(ui.get_drum_gen_open());
    assert_eq!(ui.get_drum_gen_error(), "");
    assert_eq!(ui.get_drum_gen_loop_index(), 7);
    assert_eq!(fx.tree_label("drum-gen-loop-7"), "已选：过门乐句");
    let receipt = fx.tree_label("drum-gen-receipt-line");
    assert!(
        receipt.contains(&format!("风格「{}」", preset.name_zh))
            && receipt.contains(&format!(
                "乐句「{}」",
                preset
                    .drum_loop(yeban_theory::DrumLoopRole::FillPhrase)
                    .name_zh
            ))
            && receipt.contains("（fill_phrase）"),
        "换成过门角色后回执必须同步角色与风格，实际 {receipt:?}"
    );
    let project = fx.undo.project();
    let mut clips = project
        .clip_pool
        .values()
        .filter(|clip| !before.contains(&clip.id));
    let clip = clips.next().expect("新草稿");
    assert!(clips.next().is_none());
    assert!(!previous.contains(&clip.id));
    let mut actual = clip
        .content
        .notes()
        .unwrap()
        .values()
        .map(|note| {
            (
                note.start_tick,
                note.pitch,
                note.velocity,
                note.duration_ticks,
            )
        })
        .collect::<Vec<_>>();
    actual.sort();
    let params = yeban_theory::DrumGenParams {
        seed: project.rng_seed,
        ..yeban_theory::DrumGenParams::default()
    };
    let expected = yeban_theory::generate_drum_pattern_for_role(
        &preset,
        &params,
        yeban_theory::DrumLoopRole::FillPhrase,
    )
    .unwrap()
    .into_iter()
    .map(|note| (note.tick, note.gm_key, note.velocity, note.duration_ticks))
    .collect::<Vec<_>>();
    assert_eq!(actual, expected);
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
    assert_eq!(
        fx.tree_label("drum-gen-selected-summary"),
        format!("已选：{}", styles[1].name_zh),
        "面板标题必须读出当前已选风格"
    );
    assert!(
        fx.tree_label("drum-gen-style-1").contains("已选："),
        "选中行无障碍标签必须带已选语义"
    );
    let receipt = fx.tree_label("drum-gen-receipt-line");
    assert!(
        receipt.starts_with("[鼓机] 已生成"),
        "预听成功必须在面板里留回执行，实际 {receipt:?}"
    );
    let toast = ui.get_toast_message();
    assert!(
        toast.starts_with("[鼓机] 已生成"),
        "生成成功必须留可见回执，实际 {toast:?}"
    );
    assert!(
        toast.contains(&format!("风格「{}」", styles[1].name_zh))
            && toast.contains("乐句「")
            && toast.contains("（main_a）"),
        "回执必须带所选风格与乐句角色，实际 {toast:?}"
    );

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
    let name = &new_clips[0].name;
    assert!(
        name.contains("C50")
            && name.contains("I80")
            && name.contains(&format!("S{expected_swing}‰"))
            && name.contains("4小节")
            && name.contains(&format!("seed {}", after.rng_seed)),
        "片段名必须能回溯风格与五项关键参数，实际 {name:?}"
    );
}

/// 正式生成：关窗、toast 留风格/小节/音符数，片段名带参数摘要。
#[test]
fn applying_reports_success_and_closes_the_dialog() {
    let mut fx = Fixture::new();
    let ui = fx.ui().clone_strong();
    let before = clip_ids(&fx.undo.project());
    fx.port.refresh_tree(None).expect("读控件树前重抓");
    let bounds = fx
        .port
        .tree()
        .find_by_id("drum-gen-apply-button")
        .expect("控件树里必须有生成钮")
        .bounds
        .expect("生成钮必须有几何");
    assert!(bounds.width > 0 && bounds.height > 0, "生成钮几何为零");
    fx.port
        .dispatch_pointer_down("drum-gen-apply-button", 4.0, 4.0, PointerButton::Left)
        .expect("生成钮必须可按下");
    fx.port
        .dispatch_pointer_up(PointerButton::Left)
        .expect("释放必须送达");

    assert!(!ui.get_drum_gen_open(), "正式生成成功后必须关窗");
    let receipt = ui.get_toast_message();
    assert!(
        receipt.starts_with("[鼓机] 已生成")
            && receipt.contains("4 小节")
            && receipt.contains("个音符"),
        "成功回执必须写明小节数与音符数，实际 {receipt:?}"
    );
    let after = fx.undo.project();
    let new_clips: Vec<&yeban_model::ClipPoolEntry> = after
        .clip_pool
        .values()
        .filter(|entry| !before.contains(&entry.id))
        .collect();
    assert_eq!(new_clips.len(), 1, "一次正式生成只产出一条片段");
    assert!(
        new_clips[0].name.contains('·') && new_clips[0].name.contains("seed"),
        "片段名必须带参数摘要，实际 {:?}",
        new_clips[0].name
    );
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

fn track_ids(project: &yeban_model::YebanProjectV1) -> BTreeSet<EntityId> {
    project.tracks.keys().copied().collect()
}

/// T-FIX-1434 返工：预听必须是**可替换的一条草稿**，不是逐次叠加。
/// 点 style0 → style1 后：鼓机新增的片段恰 1 条，新增的轨也恰是 style1 那一组
/// （style0 的鼓轨 / 鼓总线轨连同路由节点一起被替换掉），留下的音符是 style1 的。
#[test]
fn switching_preview_styles_replaces_the_draft_instead_of_stacking() {
    let mut fx = Fixture::new();
    let ui = fx.ui().clone_strong();
    let baseline = clip_ids(&fx.undo.project());
    let baseline_tracks = track_ids(&fx.undo.project());
    let styles = yeban_theory::factory_drum_styles().expect("出厂预置");

    fx.click_style(0);
    let after_first = fx.undo.project();
    let first_draft_clips: Vec<_> = clip_ids(&after_first)
        .difference(&baseline)
        .copied()
        .collect();
    assert_eq!(first_draft_clips.len(), 1, "style0 应生成恰好一条草稿");
    let first_tracks: Vec<_> = track_ids(&after_first)
        .difference(&baseline_tracks)
        .copied()
        .collect();
    assert!(!first_tracks.is_empty(), "默认落点应新建鼓轨");
    assert!(
        first_tracks
            .iter()
            .all(|id| after_first.routing_graph.nodes.contains(id)),
        "新鼓轨（及可选鼓总线）必须接进路由图"
    );

    fx.click_style(1);
    assert_eq!(
        ui.get_drum_gen_error(),
        "",
        "第二次预听不得报错（否则说明替换批次被拒）"
    );
    let after_second = fx.undo.project();
    let second_drafts: Vec<_> = clip_ids(&after_second)
        .difference(&baseline)
        .copied()
        .collect();
    assert_eq!(
        second_drafts.len(),
        1,
        "style1 后鼓机草稿必须仍只有一条（旧的被替换，不是叠加）"
    );
    assert!(
        !after_second.clip_pool.contains_key(&first_draft_clips[0]),
        "style0 的草稿片段必须已被移除"
    );
    let second_tracks: Vec<_> = track_ids(&after_second)
        .difference(&baseline_tracks)
        .copied()
        .collect();
    assert_eq!(
        second_tracks.len(),
        first_tracks.len(),
        "轨数不得随换风格增长（旧鼓轨 / 鼓总线轨须整组移除）"
    );
    for old in &first_tracks {
        assert!(
            !after_second.tracks.contains_key(old),
            "style0 的鼓轨 {old} 不得留在工程里"
        );
        assert!(
            !after_second.routing_graph.nodes.contains(old),
            "style0 鼓轨的路由节点不得留下"
        );
    }

    // 该草稿的音符数必须等于 style1 + 当前参数生成结果。
    let draft = after_second
        .clip_pool
        .get(&second_drafts[0])
        .expect("草稿在池里");
    let notes = draft.content.notes().expect("MIDI 草稿");
    let expected = yeban_theory::generate_drum_pattern(
        &styles[1],
        &yeban_theory::DrumGenParams {
            complexity: 50,
            intensity: 80,
            swing_permille: Some(styles[1].swing_permille),
            seed: after_second.rng_seed,
            bars: 4,
            fill: ui.get_drum_gen_fill(),
        },
    )
    .expect("style1 必须能生成");
    assert_eq!(
        notes.len(),
        expected.len(),
        "留下的草稿必须是 style1 的 pattern"
    );
}

/// T-FIX-1434 返工：预听后按 Generate 定稿，片段数与轨数都不增（替换草稿）。
#[test]
fn generate_after_preview_does_not_grow_clip_or_track_count() {
    let mut fx = Fixture::new();
    let ui = fx.ui().clone_strong();
    let baseline = clip_ids(&fx.undo.project());
    let baseline_tracks = track_ids(&fx.undo.project());

    fx.click_style(1); // 预听：+1 草稿
    let after_preview = fx.undo.project();
    assert_eq!(
        clip_ids(&after_preview).len(),
        baseline.len() + 1,
        "预听生成一条草稿"
    );
    let preview_tracks = track_ids(&after_preview).len();

    ui.invoke_apply_drum_gen(); // Generate 定稿（非 preview）
    let after_generate = fx.undo.project();
    assert_eq!(
        clip_ids(&after_generate).len(),
        after_preview.clip_pool.len(),
        "Generate 必须替换草稿，总片段数不得增加"
    );
    assert_eq!(
        track_ids(&after_generate).len(),
        preview_tracks,
        "Generate 不得再叠一条鼓轨"
    );
    for id in &baseline_tracks {
        assert!(
            after_generate.tracks.contains_key(id),
            "用户既有轨 {id} 不得被 Generate 删掉"
        );
    }
}

/// T-FIX-1434 返工：预听前已有用户片段时，用户片段必须保留（替换只动自己的草稿）。
#[test]
fn preview_never_deletes_preexisting_user_clips() {
    let mut fx = Fixture::new();
    let baseline = clip_ids(&fx.undo.project());
    let baseline_tracks = track_ids(&fx.undo.project());
    assert!(baseline.len() >= 2, "filled_project 应带用户片段");

    fx.click_style(1);
    fx.click_style(0); // 两次预听 → 触发替换路径
    let after = fx.undo.project();
    let after_ids = clip_ids(&after);
    for id in &baseline {
        assert!(
            after_ids.contains(id),
            "用户既有片段 {id} 不得被预听替换路径删掉"
        );
    }
    for id in &baseline_tracks {
        assert!(
            after.tracks.contains_key(id),
            "用户既有轨 {id} 不得被预听替换路径删掉"
        );
    }
}
