//! T-FIX-2020291: left browser Samples list guards.
//! Covers ISS-MY88T7AS-C18055 (virtualized fixed-height rows + scroll),
//! ISS-MY88T8Y1-18C0F0 (filter/reset latency with 1000 samples), and
//! ISS-MY88TAIU-21DD21 (click = audition only, explicit place, same-start dedupe).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::LogicalPosition;
use slint::Model as _;
use slint::platform::PointerEventButton;
use yeban_app::bridge::{AssetPoolRowView, ViewState};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

const SAMPLE_COUNT: usize = 1000;

fn click(port: &LivePort<MainWindow>, id: &str) {
    let bounds = port
        .tree()
        .iter()
        .find(|node| node.id == id)
        .and_then(|node| node.bounds)
        .unwrap_or_else(|| panic!("缺少可点击元素 {id}"));
    let pos = LogicalPosition::new(
        (bounds.x as f64 + bounds.width as f64 / 2.0) as f32,
        (bounds.y as f64 + bounds.height as f64 / 2.0) as f32,
    );
    port.window().pointer_down(pos, PointerEventButton::Left);
    port.window().pointer_up(pos, PointerEventButton::Left);
    port.window().request_redraw();
}

fn open_browser(port: &mut LivePort<MainWindow>) {
    port.ui().set_show_left_inspector(true);
    port.ui().set_left_panel_tab("browser".into());
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("browser control tree");
}

fn setup(
    view: ViewState,
    project: yeban_model::project::YebanProjectV1,
) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let scene = DemoScene::from_view(&view);
    let view_rc = Rc::new(RefCell::new(view.clone()));
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let session = UndoSession::open("t20261229-browser-samples", "ui-test", project, 1)
        .expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_sidebar_contents(port.ui(), view_rc);
    host::wire_asset_pool_placement(port.ui(), Rc::clone(&undo));
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("初始控件树");
    (port, undo)
}

fn thousand_sample_view() -> (ViewState, yeban_model::project::YebanProjectV1) {
    let project = yeban_model::samples::filled_project();
    let mut view = ViewState::from_project(&project).expect("filled_project 投影");
    let template = view
        .asset_pool
        .iter()
        .find(|row| row.kind == "音频")
        .cloned()
        .expect("filled_project 含音频素材");
    view.asset_pool = (0..SAMPLE_COUNT)
        .map(|index| AssetPoolRowView {
            clip_id: template.clip_id.clone(),
            name: format!("kick_{index:04}"),
            kind: template.kind.clone(),
            detail: format!(
                "{} 字节 · 音频 44.1kHz · 前缀 {}",
                40_000 + index,
                &template.clip_id[..8.min(template.clip_id.len())]
            ),
            label: format!("kick_{index:04} · 音频"),
        })
        .collect();
    (view, project)
}

fn visible_item_indices(port: &mut LivePort<MainWindow>) -> Vec<(usize, i32, i32, i32)> {
    let tree = port.refresh_tree(None).expect("control tree");
    let mut items: Vec<(usize, i32, i32, i32)> = tree
        .iter()
        .filter_map(|node| {
            let index = node
                .id
                .strip_prefix("browser-item-")?
                .parse::<usize>()
                .ok()?;
            let bounds = node.bounds?;
            Some((
                index,
                bounds.x,
                bounds.y,
                i32::try_from(bounds.height).unwrap_or(0),
            ))
        })
        .collect();
    items.sort_by_key(|item| item.2);
    items
}

fn clip_count(undo: &UndoPort) -> usize {
    undo.with_project(|project| {
        project
            .tracks
            .values()
            .map(|track| track.clips.len())
            .sum::<usize>()
    })
    .unwrap_or(0)
}

#[test]
fn samples_list_rows_keep_height_scroll_and_tabs_stay_reachable() {
    let (view, project) = thousand_sample_view();
    let (mut port, _undo) = setup(view, project);
    open_browser(&mut port);
    click(&port, "browser-tag-sample");
    port.window().request_redraw();
    let tabs = {
        let tree = port.refresh_tree(None).expect("tabs tree");
        let bounds = tree
            .iter()
            .find(|node| node.id == "browser-tag-sample")
            .and_then(|node| node.bounds)
            .expect("browser-tag-sample bounds");
        (
            bounds.x,
            bounds.y,
            i32::try_from(bounds.width).unwrap_or(0),
            i32::try_from(bounds.height).unwrap_or(0),
        )
    };

    let items = visible_item_indices(&mut port);
    assert!(!items.is_empty(), "1000 样本列表必须渲染可见行");
    assert!(
        items.len() <= 40,
        "ListView 应只实例化可见行，实际 {} 行（1000 条同步展开会回归行高塌缩）",
        items.len()
    );
    for pair in items.windows(2) {
        let (_, _, y0, h0) = pair[0];
        let (_, _, y1, _) = pair[1];
        assert!(h0 >= 50, "行高塌缩到 {h0}px（旧缺陷为 ~31px）");
        assert!(y0 + h0 <= y1, "相邻列表行重叠：y0={y0} h0={h0} y1={y1}");
    }
    let (_, _, first_y, first_h) = items[0];
    assert!(
        first_y >= tabs.1 + tabs.3,
        "列表首行 y={first_y} 覆盖了分类 tabs 底部 y={}",
        tabs.1 + tabs.3
    );

    // 点击 tabs 本身仍可命中（旧缺陷里列表从 y180 盖住 tabs）。
    click(&port, "browser-tag-all");
    port.window().request_redraw();
    assert_eq!(port.ui().get_browser_active_tag().as_str(), "all");
    click(&port, "browser-tag-sample");
    port.window().request_redraw();
    assert_eq!(port.ui().get_browser_active_tag().as_str(), "sample");

    let before = visible_item_indices(&mut port).first().map(|item| item.0);
    let x = f64::from(tabs.0) + f64::from(tabs.2) / 2.0;
    let y = (first_y + first_h / 2) as f64;
    for _ in 0..12 {
        let _ = port.dispatch_wheel(x, y, 0.0, -120.0);
    }
    port.window().request_redraw();
    let mut after = visible_item_indices(&mut port).first().map(|item| item.0);
    if after == before {
        for _ in 0..12 {
            let _ = port.dispatch_wheel(x, y, 0.0, 120.0);
        }
        port.window().request_redraw();
        after = visible_item_indices(&mut port).first().map(|item| item.0);
    }
    assert!(
        after != before,
        "滚轮 12 步后首可见行仍为 {before:?}（旧缺陷 20 步 0 滚动）"
    );
    println!(
        "visible_rows={} first_before={before:?} first_after={after:?}",
        items.len()
    );
}

#[test]
fn clearing_1000_sample_search_stays_below_frame_budget() {
    let (view, project) = thousand_sample_view();
    let (mut port, _undo) = setup(view, project);
    open_browser(&mut port);
    click(&port, "browser-tag-sample");
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("sample tree");

    // 模型热路径：清空 1000 条必须在 32ms 帧预算内（不含测试用软件截图开销）。
    port.ui().invoke_sidebar_search_changed("zzzz".into());
    port.ui().invoke_sidebar_search_changed("".into());
    assert_eq!(port.ui().get_browser_items().row_count(), SAMPLE_COUNT);
    let mut model_samples = Vec::with_capacity(12);
    for _ in 0..12 {
        port.ui().invoke_sidebar_search_changed("zzzz".into());
        assert_eq!(port.ui().get_browser_items().row_count(), 0);
        let started = Instant::now();
        port.ui().invoke_sidebar_search_changed("".into());
        model_samples.push(started.elapsed());
    }
    model_samples.sort();
    let model_median = model_samples[model_samples.len() / 2];
    let model_max = *model_samples.last().expect("samples");
    println!(
        "clear_1000_samples model_median_us={} model_max_us={}",
        model_median.as_micros(),
        model_max.as_micros()
    );
    assert_eq!(port.ui().get_browser_items().row_count(), SAMPLE_COUNT);
    assert!(
        model_median < Duration::from_millis(32),
        "清空 1000 样本中位 {:?} 超过 32ms 掉帧预算（旧缺陷 ~222ms）",
        model_median
    );

    // 实际帧差：对比空列表（0 行）与清空后（1000 行）的重绘耗时，
    // ListView 只实例化可见行，新增成本应远小于旧 Flickable 全量建行。
    let mut frame_delta_samples = Vec::with_capacity(5);
    for _ in 0..5 {
        port.ui().invoke_sidebar_search_changed("zzzz".into());
        let empty_started = Instant::now();
        let _ = port.window().capture().expect("empty frame");
        let empty = empty_started.elapsed();
        let started = Instant::now();
        port.ui().invoke_sidebar_search_changed("".into());
        let _ = port.window().capture().expect("clear frame");
        let clear = started.elapsed();
        frame_delta_samples.push(clear.saturating_sub(empty));
    }
    frame_delta_samples.sort();
    let frame_delta = frame_delta_samples[2];
    println!(
        "clear_1000_samples frame_delta_ms={}",
        frame_delta.as_millis()
    );
    assert!(
        frame_delta < Duration::from_millis(80),
        "清空 1000 样本的整帧新增耗时 {:?} 超过 80ms 回归阈值（旧 Flickable 实测 ~2.3s）",
        frame_delta
    );
}

#[test]
fn sample_click_is_audition_only_and_place_is_explicit_deduped() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 投影");
    let (mut port, undo) = setup(view, project);
    open_browser(&mut port);
    click(&port, "browser-tag-sample");
    port.window().request_redraw();
    let (sample_id, place_id) = {
        let tree = port.refresh_tree(None).expect("sample row tree");
        let sample_id = tree
            .iter()
            .find(|node| node.id.starts_with("browser-item-") && node.label.starts_with("Kick"))
            .map(|node| node.id.clone())
            .expect("Kick 样本行");
        let index = sample_id.strip_prefix("browser-item-").expect("样本行 id");
        let place_id = format!("browser-sample-place-{index}");
        assert!(
            tree.iter().any(|node| node.id == place_id),
            "Kick 样本行必须有显式摆放按钮"
        );
        (sample_id, place_id)
    };

    let commits_before = undo.display().commit_count;
    let clips_before = clip_count(&undo);
    click(&port, &sample_id);
    port.window().request_redraw();
    assert_eq!(
        undo.display().commit_count,
        commits_before,
        "单击样本不得提交工程/污染 undo"
    );
    assert_eq!(clip_count(&undo), clips_before, "单击样本不得新增片段");
    assert_eq!(port.ui().get_browser_selected_item().as_str(), "Kick");
    let status = port.ui().get_browser_preview_status();
    assert!(
        status.contains("试听") && (status.contains("不可用") || status.contains("未播放")),
        "单击后必须有可见、诚实的试听状态，实际 {status:?}"
    );
    let _ = port.refresh_tree(None).expect("after audition tree");

    // 显式「摆放」按钮才写工程。
    let place_id = port
        .refresh_tree(None)
        .expect("place tree")
        .iter()
        .find(|node| node.id == place_id)
        .map(|node| node.id.clone())
        .expect("摆放按钮仍在");
    click(&port, &place_id);
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("after place tree");
    assert_eq!(
        clip_count(&undo),
        clips_before + 1,
        "显式摆放应新增 1 个片段"
    );
    assert_eq!(undo.display().commit_count, commits_before + 1);
    let clips_after_first = clip_count(&undo);
    let commits_after_first = undo.display().commit_count;

    // 同起点再次摆放被响亮拒绝，不叠同起点同 clip 片段。
    click(&port, &place_id);
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("after duplicate place tree");
    assert_eq!(
        clip_count(&undo),
        clips_after_first,
        "双击/重复摆放不得叠加同起点片段（旧缺陷一次双击叠到 3 个）"
    );
    assert_eq!(undo.display().commit_count, commits_after_first);
}
