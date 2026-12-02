//! T-FIX-435（返工 T-FIX-2004648）：绘制注入必须尊重可见音高窗口。
//!
//! 窗口外低音 48 被 `pitch_lane_with_base` 钳到最底道，与窗口内 60 逐像素折叠；
//! 它在 `view.notes` 里排在后面（"最后绘制"）。修前 `apply_scroll_view` 以
//! `pitch_range: None` 取音符 ⇒ 48 也被注入绘制数组，画在可见泳道里；
//! 修后注入点传 `Some(roll_visible_pitch_window(ui))` ⇒ 48 不得出现在 `note-ulids` 里。
//!
//! 只钉绘制注入这一支：窗口算术本身已有 T-FIX-511 的
//! `visible_pitch_range_is_base_aware`（`bridge.rs`）与
//! `published_pitch_window_follows_the_current_base`
//! （`roll_pitch_window_base.rs`）钉住，这里不重复。
//!
//! 反向：把 `host.rs:233` 的 `Some(pitch_window)` 改回 `None` ⇒ 本判据变红
//! （窗口外低音出现在注入数组里）。

use std::str::FromStr as _;

use slint::Model as _;
use yeban_app::bridge::{
    PITCH_LANE_BASE, ViewState, pitch_lane_with_base, pitch_lane_y_with_base,
    visible_pitch_range_for,
};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::project::ClipContent;
use yeban_model::{EntityId, MidiNote, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const WINDOW: Size = Size::new(1440, 900);
const VIEWPORT: f32 = 1440.0;

fn fixture_id(index: u128) -> EntityId {
    EntityId::from_str(&format!("01J8ZQ{index:020}")).expect("canonical fixture ulid")
}

/// 同一 MIDI 剪辑、同一 x/时值：一颗窗口内 60，一颗窗口外 48（排在后面）。
fn folded_pitch_project() -> (YebanProjectV1, EntityId, EntityId) {
    let mut project = yeban_model::samples::filled_project();
    let mut clip_id = None;
    for entry in project.clip_pool.values() {
        if matches!(entry.content, ClipContent::Midi { .. }) {
            clip_id = Some(entry.id);
        }
    }
    let clip_id = clip_id.expect("夹具必须有 MIDI 片段");
    let visible_id = fixture_id(10);
    let offscreen_id = fixture_id(20);
    let ClipContent::Midi { notes } = &mut project
        .clip_pool
        .get_mut(&clip_id)
        .expect("片段池条目")
        .content
    else {
        unreachable!();
    };
    notes.clear();
    notes.insert(visible_id, MidiNote::new(visible_id, 0, 60, 480));
    notes.insert(offscreen_id, MidiNote::new(offscreen_id, 0, 48, 480));
    (project, visible_id, offscreen_id)
}

#[test]
fn drawing_injection_keeps_out_notes_clamped_outside_the_pitch_window() {
    let (project, visible_id, offscreen_id) = folded_pitch_project();
    let mut view = ViewState::from_project(&project).expect("投影");
    // 作用域与选轨无关：本判据只钉纵向窗口裁剪。关掉"按选中轨收窄片段"这支，
    // 否则夹具音符可能被 `retain_clip_ids` 滤掉，与窗口无关。
    view.selected_track = None;
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(WINDOW, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + MainWindow");
    let ui = port.ui();

    // 基音 60 ⇒ 窗口 60..=75；48 在窗外，60 在窗内。
    ui.set_roll_base_pitch(i32::from(PITCH_LANE_BASE));
    let (min_pitch, max_pitch) = visible_pitch_range_for(PITCH_LANE_BASE, 16);
    assert_eq!(
        (min_pitch, max_pitch),
        (60, 75),
        "夹具前提：窗口必须是 60..=75"
    );
    assert!(
        !(min_pitch..=max_pitch).contains(&48),
        "夹具前提：48 必须在窗口之外"
    );
    assert!(
        (min_pitch..=max_pitch).contains(&60),
        "夹具前提：60 必须在窗口之内"
    );
    // 夹具前提：48 会被 `pitch_lane_with_base` 钳到与 60 同一条底道——
    // 修前它正是这样"折叠"进可见泳道的；本判据钉的是它不得被注入，而不是它不折叠。
    assert_eq!(
        pitch_lane_with_base(48, PITCH_LANE_BASE),
        pitch_lane_with_base(60, PITCH_LANE_BASE),
        "夹具前提：48 必须与 60 折叠到同一条底道"
    );

    // 走真实的绘制注入路径（`apply_view` 与滚动快路径都走它）。
    host::apply_scroll_view(ui, &view, VIEWPORT, 0.0);
    let ulids: Vec<String> = ui
        .get_note_ulids()
        .iter()
        .map(|value| value.to_string())
        .collect();
    let ys: Vec<f32> = ui.get_note_ys().iter().collect();

    assert_eq!(
        ulids,
        vec![visible_id.to_canonical_string()],
        "绘制注入必须只含窗口内那颗 60；窗口外 48 不得出现在注入数组里（现读 {ulids:?}）"
    );
    assert_eq!(
        ys.len(),
        ulids.len(),
        "六个平行数组必须共用同一索引集：`ys` 长度必须等于 `ulids` 长度"
    );
    assert_eq!(
        ys,
        vec![pitch_lane_y_with_base(60, PITCH_LANE_BASE)],
        "窗口内那颗 60 必须落在它自己的真实泳道上"
    );
    assert!(
        !ulids.contains(&offscreen_id.to_canonical_string()),
        "窗口外低音 48 即使会被钳到底道，也不得被注入绘制数组"
    );
}
