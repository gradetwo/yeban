//! T-FIX-860: the arrangement scrollbars are really draggable.
//!
//! The horizontal wiring (app.slint callback arrangement-scroll-to, host
//! wire_arrangement_hscroll) existed but had no emitter on screen, and the vertical
//! arr_scroll_bar was a pure visual indicator. This criterion drives the live window:
//!
//! 1. horizontal: zoom until the timeline overflows, then drag the horizontal bar thumb
//!    travel to 75 percent and read the host scroll-x back;
//! 2. vertical: drag the vertical thumb to the bottom and check the last track row becomes
//!    addressable (content-y moved by the fraction the pointer travelled).
//!
//! Red control (documented in the receipt): with both pointer-event bodies severed the two
//! drags leave scroll-x at 0 and the last row out of the tree.

#![allow(unused)]

use slint::LogicalPosition;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::{EntityId, TrackKind, TrackV3, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);
const ROWS: usize = 30;

fn project_with_24_extra_tracks() -> YebanProjectV1 {
    let mut project = demo_project();
    for index in 0..(ROWS - 6) {
        let id = EntityId::new();
        project.tracks.insert(
            id,
            TrackV3 {
                id,
                name: format!("scrollbar track {index}"),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
    }
    // Extend the timeline horizontally: clone a real placement far to the right so the view
    // projects a content width well past the 1440 px viewport (same clip pool entry, so the
    // model stays valid).
    let (track_id, template) = project
        .tracks
        .iter()
        .find_map(|(id, track)| track.clips.values().next().map(|clip| (*id, *clip)))
        .expect("demo project must carry at least one clip placement");
    let mut far = template;
    far.id = EntityId::new();
    far.start_tick = 240 * yeban_model::ids::PPQ;
    far.duration_ticks = 4 * yeban_model::ids::PPQ;
    project
        .tracks
        .get_mut(&track_id)
        .expect("track")
        .clips
        .insert(far.id, far);
    project
}

struct Rig {
    port: LivePort<MainWindow>,
    undo: std::rc::Rc<UndoPort>,
}

impl Rig {
    fn new(project: YebanProjectV1) -> Self {
        let view = ViewState::from_project(&project).expect("fixture must project");
        let scene = DemoScene::from_view(&view);
        let undo = std::rc::Rc::new(UndoPort::new(
            UndoSession::open(
                "T-FIX-860 scrollbars",
                "yeban-app",
                project.clone(),
                1_700_000_000_000,
            )
            .expect("undo session must open"),
        ));
        let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window(&view, &scene)
        })
        .expect("tier-1 platform and main window");
        // The production process wires the horizontal callback in main.rs; build_main_window
        // alone leaves arrangement-scroll-to unhandled, so the harness must do it here.
        host::wire_arrangement_hscroll(port.ui(), &undo);
        let mut rig = Self { port, undo };
        rig.port.refresh_tree(None).expect("tree must refresh");
        rig
    }

    fn ui(&self) -> &MainWindow {
        self.port.ui()
    }

    fn bounds(&self, id: &str) -> yeban_ui_test_port::Rect {
        self.port
            .tree()
            .find_by_id(id)
            .unwrap_or_else(|| panic!("{id} must be addressable"))
            .bounds
            .unwrap_or_else(|| panic!("{id} must have geometry"))
    }

    fn has(&self, id: &str) -> bool {
        self.port.tree().find_by_id(id).is_some()
    }

    /// Drag inside an element: offsets are relative to the element's top-left corner and the
    /// motion is injected in absolute window coordinates (same discipline as roll_edit_tools).
    fn drag_in(&mut self, element_id: &str, from: (f64, f64), to: (f64, f64)) {
        let bounds = self.bounds(element_id);
        let origin_x = f64::from(bounds.x);
        let origin_y = f64::from(bounds.y);
        // Element-anchored press, then absolute window moves, then release: the
        // documented injection path (UI-TEST-002 section 12.4, same as clip_marquee_selection).
        self.port
            .dispatch_pointer_down(element_id, from.0, from.1, PointerButton::Left)
            .expect("press must land on the live window");
        const STEPS: usize = 8;
        for step in 1..=STEPS {
            let fraction = step as f64 / STEPS as f64;
            self.port
                .dispatch_pointer_move(
                    origin_x + from.0 + (to.0 - from.0) * fraction,
                    origin_y + from.1 + (to.1 - from.1) * fraction,
                )
                .expect("drag step must reach the live window");
        }
        self.port
            .dispatch_pointer_up(PointerButton::Left)
            .expect("release must reach the live window");
        self.port
            .refresh_tree(None)
            .expect("tree must refresh after drag");
    }
}

/// 1: the horizontal bar is a real drag target and lands the host scroll-x at 75 percent.
#[test]
fn horizontal_bar_drag_sets_the_host_scroll_offset() {
    let mut rig = Rig::new(project_with_24_extra_tracks());

    // Zoom until the timeline content is wider than the viewport (the bar only exists then).
    let lanes_width = rig.bounds("arr-lanes-flickable").width as f32;
    for _ in 0..12 {
        if rig.ui().get_arrangement_content_px() > lanes_width * 1.5 {
            break;
        }
        rig.ui().invoke_zoom_h_step(true);
    }
    rig.port
        .refresh_tree(None)
        .expect("tree must refresh after zoom");
    let content = rig.ui().get_arrangement_content_px();
    assert!(
        content > lanes_width * 1.5,
        "fixture must overflow horizontally: content {content} vs viewport {lanes_width}"
    );
    assert!(
        rig.has("arr-hscroll-bar"),
        "horizontal bar must be addressable when content overflows"
    );
    assert_eq!(
        rig.ui().get_roll_scroll_x(),
        0.0,
        "fixture must start at scroll-x 0"
    );

    let bar = rig.bounds("arr-hscroll-bar");
    let thumb = rig.bounds("arr-hscroll-thumb");
    assert!(
        bar.height > 0,
        "horizontal bar must have height, got {bar:?}"
    );
    assert!(
        (thumb.width as f32) < bar.width as f32,
        "thumb {thumb:?} must be narrower than bar {bar:?}"
    );

    // Put the pointer at 75 percent of the thumb travel: thumb_w/2 + 0.75 * (bar_w - thumb_w).
    // Press at the middle of the groove and drag by 75 percent of the thumb travel.
    let max_x = f64::from(bar.width) - f64::from(thumb.width);
    let from_x = f64::from(bar.width) / 2.0;
    rig.drag_in(
        "arr-hscroll-groove",
        (from_x, f64::from(bar.height) / 2.0),
        (from_x + 0.75 * max_x, f64::from(bar.height) / 2.0),
    );

    let span = content - lanes_width;
    let scroll = f64::from(rig.ui().get_roll_scroll_x());
    let fraction = scroll / f64::from(span);
    assert!(
        (fraction - 0.75).abs() <= 0.05,
        "drag by 75 percent of the thumb travel must land scroll-x near 75 percent of the span {span}, got {scroll} ({fraction})"
    );
    let thumb_after = rig.bounds("arr-hscroll-thumb");
    assert!(
        thumb_after.x > thumb.x,
        "thumb must move right with the scroll offset: {:?} -> {thumb_after:?}",
        thumb.x
    );
    eprintln!("[hscroll] content {content} viewport {lanes_width} span {span} scroll-x {scroll}");
}

/// 3: at maximum horizontal zoom, dragging the thumb to the far end must clamp at the
/// content/viewport boundary and must not panic inside a physical-size cast.
///
/// WIN-097 reported `euclid ... Size2D::cast ... None` (exit 101) after dragging
/// `arr-hscroll-thumb` at 5760 px/bar. The host used to pass `fraction * span` through
/// `reproject_with_scroll` with only a lower bound of 0; this leg pins the upper bound,
/// finiteness, and the thumb geometry at the same time.
#[test]
fn horizontal_thumb_drag_at_max_zoom_clamps_to_the_content_end() {
    let mut rig = Rig::new(project_with_24_extra_tracks());

    // Maximum zoom-in through the production zoom callback: it reprojects on every step
    // (unlike `set_roll_ticks_per_pixel`, which only writes the view-state property).
    host::wire_zoom_controls(rig.ui(), &rig.undo);
    for _ in 0..20 {
        if host::roll_ticks_per_pixel(rig.ui()) == 1 {
            break;
        }
        rig.ui().invoke_zoom_h_step(true);
    }
    assert_eq!(
        host::roll_ticks_per_pixel(rig.ui()),
        1,
        "fixture must reach maximum horizontal zoom"
    );
    rig.port
        .refresh_tree(None)
        .expect("tree must refresh after max zoom");
    slint::platform::update_timers_and_animations();

    let lanes_width = {
        let reported = rig.ui().get_arrangement_timeline_px();
        if reported.is_finite() && reported > 0.0 {
            reported
        } else {
            rig.bounds("arr-lanes-flickable").width as f32
        }
    };
    let content = rig.ui().get_arrangement_content_px();
    eprintln!("[max-zoom] timeline-px {lanes_width} content {content}");
    assert!(
        content.is_finite() && content > lanes_width * 1.5,
        "max-zoom fixture must overflow: content {content}, viewport {lanes_width}"
    );
    assert!(rig.has("arr-hscroll-bar"), "bar must be addressable");
    let bar = rig.bounds("arr-hscroll-bar");
    let thumb = rig.bounds("arr-hscroll-thumb");
    assert!(bar.height > 0, "bar must have height, got {bar:?}");
    assert!(
        thumb.width > 0
            && (thumb.width as f32) < bar.width as f32
            && (bar.width as f32) - (thumb.width as f32) > 0.0,
        "thumb must be narrower than the bar at max zoom: {thumb:?} vs {bar:?}"
    );

    // Press at the thumb's left edge and drag its full travel to the far right.
    // `drag-frac` starts at 0, so the pointer delta equals the thumb travel ⇒ fraction 1.
    let half_thumb = f64::from(thumb.width) / 2.0;
    rig.drag_in(
        "arr-hscroll-groove",
        (half_thumb, f64::from(bar.height) / 2.0),
        (
            f64::from(bar.width) - half_thumb,
            f64::from(bar.height) / 2.0,
        ),
    );

    let span = content - lanes_width;
    let scroll = rig.ui().get_roll_scroll_x();
    assert!(
        scroll.is_finite(),
        "scroll-x must stay finite, got {scroll}"
    );
    assert!(
        scroll >= 0.0 && scroll <= span + 1.0,
        "scroll-x must clamp to [0, span]: got {scroll}, span {span}"
    );
    assert!(
        (scroll - span).abs() <= thumb.width as f32 + 1.0,
        "dragging to the far end must land within one thumb width of the content end: got {scroll}, span {span}"
    );
    assert_eq!(
        rig.ui().get_arrangement_content_px(),
        content,
        "scroll must not mutate content width"
    );
    let thumb_after = rig.bounds("arr-hscroll-thumb");
    assert!(
        thumb_after.x > thumb.x,
        "thumb must move right: {:?} -> {thumb_after:?}",
        thumb.x
    );
    assert!(
        thumb_after.x + i32::try_from(thumb_after.width).expect("thumb width fits i32")
            <= bar.x + i32::try_from(bar.width).expect("bar width fits i32") + 1,
        "thumb must stay inside the bar at the far end: {thumb_after:?} vs {bar:?}"
    );

    // Repeat the same drag: the second pass starts at fraction 1 and must stay clamped.
    rig.drag_in(
        "arr-hscroll-groove",
        (
            f64::from(bar.width) - half_thumb,
            f64::from(bar.height) / 2.0,
        ),
        (half_thumb, f64::from(bar.height) / 2.0),
    );
    let scroll_back = rig.ui().get_roll_scroll_x();
    assert!(
        scroll_back.is_finite() && scroll_back >= 0.0 && scroll_back <= span + 1.0,
        "repeat drag must stay in bounds: got {scroll_back}, span {span}"
    );

    // Oversized / non-finite callbacks must clamp, not vanish and not reach `apply_view`.
    rig.ui().invoke_arrangement_scroll_to(span + 100_000.0);
    let overflow = rig.ui().get_roll_scroll_x();
    assert!(
        (overflow - span).abs() <= 1.0,
        "oversized target must clamp to the content end: got {overflow}, span {span}"
    );
    rig.ui().invoke_arrangement_scroll_to(f32::INFINITY);
    let positive_infinity = rig.ui().get_roll_scroll_x();
    assert!(
        (positive_infinity - span).abs() <= 1.0,
        "+infinity must clamp to the content end: got {positive_infinity}, span {span}"
    );
    rig.ui().invoke_arrangement_scroll_to(-100.0);
    let negative = rig.ui().get_roll_scroll_x();
    assert_eq!(negative, 0.0, "negative target must clamp to zero");
    rig.ui().invoke_arrangement_scroll_to(f32::NAN);
    let nan = rig.ui().get_roll_scroll_x();
    assert_eq!(
        nan, 0.0,
        "NaN target must converge to zero, not reach layout"
    );

    eprintln!(
        "[max-zoom hscroll] content {content} viewport {lanes_width} span {span} scroll {scroll} -> {scroll_back}; overflow {overflow}, +inf {positive_infinity}, negative {negative}, NaN {nan}"
    );
}

#[test]
fn vertical_thumb_drag_reveals_the_last_track_row() {
    let mut rig = Rig::new(project_with_24_extra_tracks());
    assert!(
        !rig.has("track-29-header"),
        "fixture must start with the last row outside the viewport"
    );
    let groove = rig.bounds("arr-scroll-groove");
    assert!(
        groove.height > 0,
        "vertical groove must have geometry, got {groove:?}"
    );
    let thumb_before = rig.bounds("arr-scroll-thumb").y;
    let first_row_before = rig.bounds("track-0-header").y;

    // Drag from the thumb centre to the bottom of the groove: fraction 1.
    let thumb_h = f64::from(rig.bounds("arr-scroll-thumb").height);
    let usable = f64::from(groove.height) - thumb_h;
    let from_y = thumb_h / 2.0;
    rig.drag_in(
        "arr-scroll-groove",
        (f64::from(groove.width) / 2.0, from_y),
        (f64::from(groove.width) / 2.0, from_y + usable),
    );

    assert!(
        rig.has("track-29-header"),
        "dragging the vertical thumb to the bottom must bring the last row into the tree"
    );
    let lanes = rig.bounds("arr-lanes-flickable");
    let last = rig.bounds("track-29-header");
    assert!(
        last.y >= lanes.y
            && last.y + i32::try_from(last.height).expect("height fits i32")
                <= lanes.y + i32::try_from(lanes.height).expect("height fits i32"),
        "last row {last:?} must land inside the lanes viewport {lanes:?}"
    );
    // Rows move up; at the bottom the first row may scroll out of the tree entirely.
    let first_row_after = rig
        .port
        .tree()
        .find_by_id("track-0-header")
        .and_then(|node| node.bounds)
        .map(|rect| rect.y);
    if let Some(y) = first_row_after {
        assert!(
            y < first_row_before,
            "rows must move up after the drag: {first_row_before} -> {y}"
        );
    }
    let thumb_after = rig.bounds("arr-scroll-thumb").y;
    assert!(
        thumb_after > thumb_before,
        "thumb must move down with the content: {thumb_before} -> {thumb_after}"
    );
    eprintln!(
        "[vscroll] first row {first_row_before} -> {first_row_after:?}, thumb {thumb_before} -> {thumb_after}"
    );
}
