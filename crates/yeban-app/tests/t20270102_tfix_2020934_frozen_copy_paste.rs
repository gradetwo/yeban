//! T-FIX-2020934：冻结轨片段复制/剪切必须响亮拒绝并点名冻结轨与解冻指引，
//! 粘贴到冻结目标轨必须披露冻结原因而非误报「先选目标轨/挪播放头」；
//! 混选与普通片段复制粘贴路径保持明确、零回归。

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::str::FromStr as _;

use slint::LogicalPosition;
use slint::Model as _;
use slint::platform::{Key, PointerEventButton};
use yeban_app::bridge::{DEFAULT_TICKS_PER_PIXEL, TrackHeightLayout, ViewState};
use yeban_app::cli::Language;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{ClipContent, ClipPlacement, LoopConfig};
use yeban_model::samples::demo_project;
use yeban_model::{EntityId, TrackKind};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

type Port = LivePort<yeban_app::ui::MainWindow>;

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    clips: Vec<EntityId>,
}

fn ulid(n: u64) -> EntityId {
    EntityId::from_str(&format!("01MA{n:022}")).expect("ULID")
}

fn boot() -> Harness {
    let mut project = demo_project();
    let audio_template = project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        .cloned()
        .expect("demo project must have audio clip template");
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    let display_ids = project.display_track_ids();
    assert!(display_ids.len() >= 4, "fixture needs 4 display tracks");
    let track_names = ["FreeA", "FrozenB", "FreeC", "FreeD"];
    let clip_names = ["ClipA", "ClipB", "ClipC", "ClipD"];
    let mut clips = Vec::new();
    for (slot, track_id) in display_ids.iter().take(4).enumerate() {
        let track = project.tracks.get_mut(track_id).expect("track");
        track.kind = TrackKind::Audio;
        track.name = track_names[slot].to_string();
        track.frozen = Some(slot == 1);
        let clip_pool_id = ulid(4101 + slot as u64);
        let placement_id = ulid(3101 + slot as u64);
        let mut entry = audio_template.clone();
        entry.id = clip_pool_id;
        entry.name = clip_names[slot].to_string();
        if let ClipContent::Audio { gain_db, .. } = &mut entry.content {
            *gain_db = 0.0;
        }
        project.clip_pool.insert(clip_pool_id, entry);
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id: clip_pool_id,
                start_tick: 0,
                duration_ticks: 960,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        clips.push(placement_id);
    }
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        None,
        &HashSet::new(),
    )
    .expect("project view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("main window");
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    assert!(host::apply_language(port.ui(), Language::ZhCn));
    port.ui().set_show_lower_dock(false);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "tfix-2020934-frozen-copy-paste",
            "ui-test",
            project.clone(),
            1,
        )
        .expect("undo session"),
    ));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live view"),
    ));
    host::wire_clip_scope(port.ui(), Rc::clone(&live_view), Some(Rc::clone(&undo)));
    host::wire_undo(port.ui(), &undo);
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_clip_fade(port.ui(), &undo);
    host::wire_track_select(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    port.ui().invoke_focus_shortcut_layer();
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("initial tree");
    let _ = port.window().capture().expect("warm capture");
    Harness { port, undo, clips }
}

fn click_clip(h: &mut Harness, clip: EntityId, modifier: Option<Key>) {
    let id = format!("clip-{clip}-body");
    let tree = h.port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(&id)
        .unwrap_or_else(|| panic!("clip body {id} missing"));
    let b = node.bounds.expect("clip body geometry");
    let pos = LogicalPosition::new(
        b.x as f32 + b.width as f32 / 2.0,
        b.y as f32 + b.height as f32 / 2.0,
    );
    if let Some(key) = modifier {
        h.port.window().key_press(key);
    }
    h.port.window().pointer_down(pos, PointerEventButton::Left);
    h.port.window().pointer_up(pos, PointerEventButton::Left);
    if let Some(key) = modifier {
        h.port.window().key_release(key);
    }
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after click");
}

fn shortcut(h: &mut Harness, letter: &str) -> bool {
    let handled = h.port.ui().invoke_key_action(
        letter.into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    );
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after shortcut");
    handled
}

fn switch_language(h: &mut Harness, lang: Language) {
    assert!(
        host::apply_language(h.port.ui(), lang),
        "apply_language({lang:?})"
    );
    h.port.window().request_redraw();
    let _ = h
        .port
        .refresh_tree(None)
        .expect("tree after language switch");
}

fn selected_clips(h: &Harness) -> Vec<String> {
    h.port
        .ui()
        .get_selected_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect()
}

fn total_clips(h: &Harness) -> usize {
    h.undo
        .with_project(|project| project.tracks.values().map(|track| track.clips.len()).sum())
        .expect("project")
}

fn status(h: &Harness) -> String {
    h.port.ui().get_module_status_text().to_string()
}

fn toast(h: &Harness) -> String {
    h.port.ui().get_toast_message().to_string()
}

#[test]
fn frozen_clip_copy_is_rejected_with_track_and_unfreeze_guidance_in_both_locales() {
    let mut h = boot();
    let frozen_clip = h.clips[1];
    click_clip(&mut h, frozen_clip, None);
    assert_eq!(selected_clips(&h), vec![frozen_clip.to_string()]);
    let commits_before = h.undo.display().commit_count;

    shortcut(&mut h, "c");
    let text = status(&h);
    assert!(
        text.contains("FrozenB")
            && text.contains("ClipB")
            && text.contains("已冻结")
            && text.contains("解冻")
            && text.contains("不能复制"),
        "zh_CN 冻结轨复制必须点名轨道/片段与解冻指引，实际：{text:?}"
    );
    assert!(
        !h.port.ui().get_module_status_succeeded(),
        "复制拒绝必须为失败态"
    );
    assert_eq!(toast(&h), text, "toast 与可见回执必须一致");
    assert!(
        !h.port.ui().get_clipboard_has_clip(),
        "冻结复制拒绝不得写入剪贴板"
    );
    assert_eq!(h.undo.display().commit_count, commits_before);

    // 菜单入口 clip-copy 必须给出同一冻结拒绝，不得回落通用复制失败。
    h.port.ui().invoke_command_execute("clip-copy".into());
    let menu_text = status(&h);
    assert!(
        menu_text.contains("FrozenB") && menu_text.contains("已冻结") && menu_text.contains("解冻"),
        "clip-copy 菜单入口也必须点名冻结轨，实际：{menu_text:?}"
    );
    assert!(!h.port.ui().get_clipboard_has_clip());

    // 剪切同根因：冻结片段不得静默失败或回落自动化，必须点名冻结。
    shortcut(&mut h, "x");
    let cut_text = status(&h);
    assert!(
        cut_text.contains("FrozenB")
            && cut_text.contains("已冻结")
            && cut_text.contains("解冻")
            && cut_text.contains("不能剪切"),
        "冻结轨剪切必须响亮拒绝并点名解冻，实际：{cut_text:?}"
    );
    assert_eq!(total_clips(&h), 4, "冻结剪切不得删除任何片段");

    switch_language(&mut h, Language::EnUs);
    shortcut(&mut h, "c");
    let en = status(&h);
    assert!(
        en.contains("FrozenB")
            && en.contains("ClipB")
            && en.to_ascii_lowercase().contains("frozen")
            && en.to_ascii_lowercase().contains("unfreeze")
            && en.contains("cannot be copied"),
        "en_US 冻结轨复制必须本地化披露冻结与解冻，实际：{en:?}"
    );
    assert!(
        !en.contains("已冻结"),
        "en_US 文案不得残留中文冻结提示：{en:?}"
    );
    assert!(!h.port.ui().get_module_status_succeeded());
    assert!(!h.port.ui().get_clipboard_has_clip());
}

#[test]
fn mixed_frozen_and_normal_copy_is_rejected_whole_with_frozen_disclosure() {
    let mut h = boot();
    let free_clip = h.clips[0];
    let frozen_clip = h.clips[1];
    click_clip(&mut h, free_clip, None);
    click_clip(&mut h, frozen_clip, Some(Key::Shift));
    assert_eq!(
        selected_clips(&h).len(),
        2,
        "fixture must select both clips"
    );

    shortcut(&mut h, "c");
    let text = status(&h);
    assert!(
        text.contains("FrozenB")
            && text.contains("ClipB")
            && text.contains("已冻结")
            && text.contains("解冻")
            && text.contains("整组均未复制"),
        "混选含冻结片段必须整组拒绝并点名冻结片段，实际：{text:?}"
    );
    assert!(!h.port.ui().get_module_status_succeeded());
    assert!(
        !h.port.ui().get_clipboard_has_clip(),
        "混选拒绝不得写入部分普通片段"
    );
    assert_eq!(selected_clips(&h).len(), 2, "拒绝不得静默丢选区");
    assert_eq!(total_clips(&h), 4, "拒绝复制不得改动工程");

    // 复制被拒后剪贴板为空：Ctrl+V 必须如实说剪贴板无内容，不得误报先选目标轨。
    h.port.ui().invoke_track_select(0);
    shortcut(&mut h, "v");
    let empty_zh = status(&h);
    assert!(
        empty_zh.contains("剪贴板") && empty_zh.contains("没有已复制的片段"),
        "空剪贴板粘贴必须如实归因，实际：{empty_zh:?}"
    );
    assert!(
        !empty_zh.contains("先把播放头挪到落点") && !empty_zh.contains("先在编曲区选中目标轨"),
        "空剪贴板不得误报目标轨/播放头前提：{empty_zh:?}"
    );

    switch_language(&mut h, Language::EnUs);
    shortcut(&mut h, "v");
    let empty_en = status(&h);
    assert!(
        empty_en.to_ascii_lowercase().contains("clipboard")
            && empty_en.to_ascii_lowercase().contains("no copied clips"),
        "en_US 空剪贴板粘贴必须本地化归因，实际：{empty_en:?}"
    );
    assert!(!empty_en.contains("没有已复制的片段"));
}

#[test]
fn paste_to_frozen_target_is_rejected_with_frozen_reason_in_both_locales() {
    let mut h = boot();
    let free_clip = h.clips[0];
    click_clip(&mut h, free_clip, None);
    shortcut(&mut h, "c");
    assert!(
        h.port.ui().get_clipboard_has_clip(),
        "普通片段复制必须成功写入剪贴板"
    );
    assert!(
        toast(&h).contains("已复制片段"),
        "普通复制回执：{:?}",
        toast(&h)
    );

    // 目标轨切到冻结轨；此时剪贴板里是普通片段，但落点轨冻结必须明确拒绝。
    h.port.ui().invoke_track_select(1);
    let commits_before = h.undo.display().commit_count;
    let clips_before = total_clips(&h);
    shortcut(&mut h, "v");
    let text = status(&h);
    assert!(
        text.contains("FrozenB")
            && text.contains("ClipA")
            && text.contains("已冻结")
            && text.contains("解冻")
            && text.contains("粘贴片段被拒"),
        "粘贴到冻结目标轨必须点名冻结轨与片段，实际：{text:?}"
    );
    assert!(
        !h.port.ui().get_module_status_succeeded(),
        "冻结粘贴拒绝必须为失败态"
    );
    assert_eq!(
        h.undo.display().commit_count,
        commits_before,
        "拒绝不得提交 undo"
    );
    assert_eq!(total_clips(&h), clips_before, "拒绝不得新建片段");
    assert!(
        h.port.ui().get_clipboard_has_clip(),
        "拒绝不得清空有效剪贴板"
    );

    switch_language(&mut h, Language::EnUs);
    shortcut(&mut h, "v");
    let en = status(&h);
    assert!(
        en.contains("FrozenB")
            && en.contains("ClipA")
            && en.to_ascii_lowercase().contains("is frozen")
            && en.to_ascii_lowercase().contains("unfreeze")
            && en.contains("Paste refused"),
        "en_US 冻结目标粘贴必须本地化披露，实际：{en:?}"
    );
    assert!(!en.contains("已冻结"));
    assert_eq!(total_clips(&h), clips_before);
}

#[test]
fn mixed_track_paste_hitting_frozen_target_is_atomically_rejected() {
    let mut h = boot();
    // 从普通轨 FreeA(0) 与 FreeC(2) 复制两片段；落到冻结目标 FreeB(1) 时
    // 第二条相对落到 FreeD(3)（普通），整组仍须因第一条命中冻结而原子拒绝。
    let clip_a = h.clips[0];
    let clip_c = h.clips[2];
    // Shift+点击会把新加入的片段设为主选；先点 ClipC 再 Shift 点 ClipA，
    // 使主选为 FreeA(0)、次选为 FreeC(2)，相对落点分别为冻结轨 1 与普通轨 3。
    click_clip(&mut h, clip_c, None);
    click_clip(&mut h, clip_a, Some(Key::Shift));
    assert_eq!(selected_clips(&h).len(), 2);
    shortcut(&mut h, "c");
    assert!(
        h.port.ui().get_clipboard_has_clip(),
        "两条普通片段复制必须成功"
    );

    h.port.ui().invoke_track_select(1);
    let before_total = total_clips(&h);
    let commits_before = h.undo.display().commit_count;
    shortcut(&mut h, "v");
    let text = status(&h);
    assert!(
        text.contains("FrozenB")
            && text.contains("ClipA")
            && text.contains("已冻结")
            && text.contains("解冻"),
        "混轨组命中冻结目标必须点名冻结目标与受影响片段，实际：{text:?}"
    );
    assert!(!h.port.ui().get_module_status_succeeded());
    assert_eq!(total_clips(&h), before_total, "整组拒绝不得部分粘贴第二条");
    assert_eq!(h.undo.display().commit_count, commits_before);
}

#[test]
fn normal_clip_copy_paste_still_works_in_both_locales() {
    let mut h = boot();
    let clip_a = h.clips[0];
    click_clip(&mut h, clip_a, None);
    shortcut(&mut h, "c");
    assert!(h.port.ui().get_clipboard_has_clip());
    assert!(toast(&h).contains("已复制片段"));
    h.port.ui().invoke_track_select(0);
    let before = total_clips(&h);
    let commits_before = h.undo.display().commit_count;
    shortcut(&mut h, "v");
    assert_eq!(total_clips(&h), before + 1, "普通粘贴必须新建一个片段");
    assert_eq!(
        h.undo.display().commit_count,
        commits_before + 1,
        "一次粘贴一步 undo"
    );
    assert!(
        toast(&h).contains("已粘贴片段"),
        "普通粘贴回执：{:?}",
        toast(&h)
    );

    switch_language(&mut h, Language::EnUs);
    click_clip(&mut h, clip_a, None);
    shortcut(&mut h, "c");
    assert!(
        h.port.ui().get_clipboard_has_clip(),
        "en_US 普通复制必须成功"
    );
    h.port.ui().invoke_track_select(2);
    let before_en = total_clips(&h);
    shortcut(&mut h, "v");
    assert_eq!(
        total_clips(&h),
        before_en + 1,
        "en_US 普通粘贴必须新建一个片段"
    );
}
