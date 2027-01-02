//! T-FIX-2020302: marker list popup virtualizes its rows (fixed pool of 12
//! Slint row slots regardless of total marker count) so open/scroll frames stay
//! flat from 10 to 1000 markers, while row click still jumps and closes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle as _, ModelRc, VecModel};
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MarkerListItem;
use yeban_model::{EntityId, PlaybackMarker};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort};

type Port = LivePort<yeban_app::ui::MainWindow>;

fn markers(count: usize) -> Vec<PlaybackMarker> {
    (0..count)
        .map(|i| PlaybackMarker {
            id: EntityId::new(),
            tick: (i as u64) * 960,
            label: format!("Marker {}", i + 1),
        })
        .collect()
}

fn items(markers: &[PlaybackMarker]) -> Vec<MarkerListItem> {
    markers
        .iter()
        .map(|m| MarkerListItem {
            id: m.id.to_canonical_string().into(),
            label: m.label.clone().into(),
            tick: i32::try_from(m.tick).unwrap_or(i32::MAX),
            display: format!("{} · {} tick", m.label, m.tick).into(),
            is_cue: false,
            stack_index: 0,
            stack_rows: 1,
        })
        .collect()
}

fn frame(port: &Port) -> Duration {
    let started = Instant::now();
    let _ = port.window().capture().expect("capture");
    started.elapsed()
}

fn visible_rows(port: &mut Port) -> Vec<(i32, String)> {
    let tree = port.refresh_tree(None).expect("tree");
    let mut rows: Vec<(i32, String)> = tree
        .iter()
        .filter(|n| n.id.starts_with("marker-list-row-"))
        .map(|n| {
            let b = n.bounds.expect("row bounds");
            (b.y, n.id.clone())
        })
        .collect();
    rows.sort();
    rows
}

fn click_center(port: &mut Port, id: &str) -> Duration {
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    let b = node.bounds.expect("bounds");
    let (cx, cy) = (f64::from(b.width) / 2.0, f64::from(b.height) / 2.0);
    port.dispatch_pointer_down(id, cx, cy, PointerButton::Left)
        .expect("down");
    let started = Instant::now();
    port.dispatch_pointer_up(PointerButton::Left).expect("up");
    started.elapsed()
}

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort();
    values[values.len() / 2]
}

const POPUP_X: f64 = 1358.0; // 1600 - popup width 230 - 12
// PopupWindow y: 54px relative to the transport bar, plus the 27px top
// offset of the fixed 1600x1000 fixture.
const POPUP_Y: f64 = 81.0;
const WHEEL_X: f64 = POPUP_X + 115.0;
const WHEEL_Y: f64 = POPUP_Y + 112.0;

fn click_row(port: &mut Port, row_id: &str) -> Duration {
    let tree = port.refresh_tree(None).expect("tree");
    let b = tree
        .find_by_id(row_id)
        .and_then(|n| n.bounds)
        .expect("row bounds");
    // Popup row bounds are popup-local; LivePort adds element bounds again, so
    // pass popup offset + half row size as the offset.
    let x_off = POPUP_X + f64::from(b.width) / 2.0;
    let y_off = POPUP_Y + f64::from(b.height) / 2.0;
    port.dispatch_pointer_down(row_id, x_off, y_off, PointerButton::Left)
        .expect("down");
    let started = Instant::now();
    port.dispatch_pointer_up(PointerButton::Left).expect("up");
    started.elapsed()
}

#[test]
fn marker_list_popup_is_virtualized_and_click_jump_works() {
    let popup_src = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/ui/transport_bar.slint"
    ));
    assert!(
        popup_src.contains("for pool[slot_idx] in 12"),
        "marker list popup must use the fixed 12-slot virtual window"
    );
    assert!(
        !popup_src.contains("for item[index] in root.marker-list"),
        "marker list popup must not instantiate one row per marker"
    );

    let mut project = demo_project();
    let all_markers = markers(1000);
    let tick_by_id: HashMap<String, u64> = all_markers
        .iter()
        .map(|m| (m.id.to_canonical_string(), m.tick))
        .collect();
    project.markers = all_markers.clone();
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("port");

    // Click callback stand-in: records the row id passed by Slint and mirrors the
    // production id->tick seek target without requiring a real engine loop.
    let jumped = Rc::new(RefCell::new(None::<String>));
    let jumped_for_cb = Rc::clone(&jumped);
    let tick_map = tick_by_id.clone();
    let ui_weak = port.ui().as_weak();
    port.ui().on_marker_jump_to(move |id| {
        let id = id.to_string();
        if let (Some(ui), Some(tick)) = (ui_weak.upgrade(), tick_map.get(&id)) {
            ui.set_playhead_ticks(i32::try_from(*tick).unwrap_or(i32::MAX));
        }
        *jumped_for_cb.borrow_mut() = Some(id);
    });

    let _ = frame(&port); // warm up base window
    port.ui().set_playing(true);
    port.ui().set_is_playing(true);

    let mut open_overheads: HashMap<usize, Vec<Duration>> = HashMap::new();
    let mut scroll_overheads: HashMap<usize, Vec<Duration>> = HashMap::new();

    for count in [10usize, 100, 1000] {
        port.ui()
            .set_marker_list(ModelRc::new(VecModel::from(items(&all_markers[..count]))));
        let _ = frame(&port);

        // Functional check on a fresh popup: row count is bounded and a row click
        // jumps to that marker, auto-closes, and leaves playback running.
        let _ = click_center(&mut port, "marker-list-button");
        let _ = frame(&port);
        let rows = visible_rows(&mut port);
        assert!(
            !rows.is_empty() && rows.len() <= 12,
            "count={count}: popup must materialize only its virtualized window (rows={})",
            rows.len()
        );
        let target = rows
            .iter()
            .rev()
            .filter(|(y, _)| *y <= 196) // fully inside the 224px popup viewport
            .find_map(|(_, id)| {
                let raw = id.strip_prefix("marker-list-row-")?;
                tick_by_id
                    .get(raw)
                    .filter(|t| **t > 0)
                    .map(|t| (id.clone(), *t))
            })
            .expect("a visible non-zero marker row");
        *jumped.borrow_mut() = None;
        let _ = click_row(&mut port, &target.0);
        let _ = frame(&port);
        assert!(
            visible_rows(&mut port).is_empty(),
            "count={count}: clicking a row must auto-close the popup"
        );
        let jumped_id = jumped.borrow().clone().unwrap_or_else(|| {
            panic!("count={count}: clicking a popup row must call marker-jump-to")
        });
        let jumped_row_id = format!("marker-list-row-{jumped_id}");
        let jumped_row_y = rows
            .iter()
            .find(|(_, id)| *id == jumped_row_id)
            .map(|(y, _)| *y)
            .unwrap_or_else(|| {
                panic!("count={count}: jumped id {jumped_id} must be a visible popup row")
            });
        let target_row_id = target.0.clone();
        let target_y = rows
            .iter()
            .find(|(_, id)| *id == target_row_id)
            .map(|(y, _)| *y)
            .unwrap();
        eprintln!(
            "FUNCTIONAL count={count} target_y={target_y} target_id={} jumped_id={jumped_id} jumped_y={jumped_row_y} inferred_popup_y={}",
            target_row_id.strip_prefix("marker-list-row-").unwrap_or(""),
            POPUP_Y + f64::from(target_y) - f64::from(jumped_row_y)
        );
        assert_eq!(
            jumped_id,
            target_row_id.strip_prefix("marker-list-row-").unwrap(),
            "count={count}: row click must pass the clicked marker id to marker-jump-to"
        );
        assert_eq!(
            port.ui().get_playhead_ticks(),
            i32::try_from(target.1).unwrap(),
            "count={count}: clicked marker tick must reach playhead"
        );
        assert!(
            port.ui().get_playing() && port.ui().get_is_playing(),
            "count={count}: jump while playing must leave playback running"
        );

        let mut per_round_open = Vec::new();
        let mut per_round_scroll = Vec::new();
        for round in 0..3 {
            let static_before = frame(&port);
            let event = click_center(&mut port, "marker-list-button");
            let open_frame = frame(&port);
            let open_total = event + open_frame;
            let rows = visible_rows(&mut port);
            assert!(
                !rows.is_empty() && rows.len() <= 12,
                "count={count} round={round}: popup rows must stay virtualized (rows={})",
                rows.len()
            );
            per_round_open.push(open_total.saturating_sub(static_before));

            let before_ids: Vec<String> = rows.iter().map(|(_, id)| id.clone()).collect();
            for _ in 0..5 {
                let t = Instant::now();
                port.dispatch_wheel(WHEEL_X, WHEEL_Y, 0.0, -80.0)
                    .expect("wheel");
                let fr = frame(&port);
                let total = t.elapsed();
                per_round_scroll.push(total.saturating_sub(static_before));
                let _ = fr;
            }
            let after_rows = visible_rows(&mut port);
            let after_ids: Vec<String> = after_rows.iter().map(|(_, id)| id.clone()).collect();
            assert!(
                after_rows.len() <= 12,
                "count={count} round={round}: scrolled popup rows must stay virtualized (rows={})",
                after_rows.len()
            );
            assert!(
                after_ids != before_ids,
                "count={count} round={round}: wheel must scroll the virtualized popup rows"
            );

            // Close via click outside (arrangement canvas), then verify popup is gone.
            let close_event = click_center(&mut port, "workspace-arrangement-canvas");
            let close_frame = frame(&port);
            let closed_rows = visible_rows(&mut port);
            assert!(
                closed_rows.is_empty(),
                "count={count} round={round}: clicking outside must close the popup"
            );
            eprintln!(
                "count={count} round={round} rows={} static={static_before:?} open={open_total:?} close={:?}",
                rows.len(),
                close_event + close_frame
            );
        }
        per_round_open.sort();
        let open_med = median(per_round_open.clone());
        let scroll_med = median(per_round_scroll.clone());
        eprintln!(
            "SUMMARY count={count} open_overheads={per_round_open:?} open_median_overhead={open_med:?} scroll_median_overhead={scroll_med:?}"
        );
        open_overheads.insert(count, per_round_open);
        scroll_overheads.insert(count, per_round_scroll);
    }

    let med_of = |map: &HashMap<usize, Vec<Duration>>, count: usize| median(map[&count].clone());
    let open10 = med_of(&open_overheads, 10);
    let open1000 = med_of(&open_overheads, 1000);
    let floor = Duration::from_millis(250);
    let limit = std::cmp::max(floor, open10.saturating_mul(5));
    assert!(
        open1000 <= limit,
        "1000-marker open overhead must stay in the same order as 10 markers: open10={open10:?} open1000={open1000:?} limit={limit:?}"
    );
    let scroll10 = med_of(&scroll_overheads, 10);
    let scroll1000 = med_of(&scroll_overheads, 1000);
    let scroll_limit = std::cmp::max(Duration::from_millis(180), scroll10.saturating_mul(5));
    assert!(
        scroll1000 <= scroll_limit,
        "1000-marker scroll overhead must stay flat: scroll10={scroll10:?} scroll1000={scroll1000:?} limit={scroll_limit:?}"
    );
}
