//! T-FIX-1084 端到端判据：活窗口里选中音符 → 状态栏「选区信息」格同时显示
//! 颗数 / 音高 / 轨名 / tick 时间区间（空选区文案保持不变）。
//!
//! 这是 `publish_status_bar` ← `ViewState::selection_summary` 这条生产主链路的
//! 活窗口验证：`apply_view` 不写 `selected-ulids`，故先设选区再重投影，
//! 状态栏读到的就是选中的音符，与真实点击路径同一份事实源。

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

fn live_window() -> (LivePort<yeban_app::ui::MainWindow>, ViewState) {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let view_for_ui = view.clone();
    let live = LivePort::new(
        Size::new(1440, 900),
        Permission::Interactive,
        None,
        move || host::build_main_window(&view_for_ui, &scene),
    )
    .expect("Tier-1 活窗口");
    (live, view)
}

#[test]
fn selected_notes_show_count_pitch_and_track_in_the_live_status_bar() {
    let (live, view) = live_window();
    let ui = live.ui();
    assert!(view.notes.len() >= 2, "夹具必须至少两个音符");

    // 选两颗音符（取头尾，制造音高范围 + 可能的轨名集合）。
    let ids: Vec<String> = view.notes.iter().map(|note| note.id.clone()).collect();
    let chosen = vec![ids[0].clone(), ids[ids.len() - 1].clone()];
    ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(
        chosen
            .iter()
            .cloned()
            .map(slint::SharedString::from)
            .collect::<Vec<_>>(),
    )));

    // 重投影：apply_view 末尾的 publish_status_bar 会消费刚设的选区。
    host::apply_view(ui, &view, 1440.0, 0.0);

    let status = ui.get_status_selection().to_string();
    println!("[tfix1084] 状态栏 = {status}");

    // 与摘要同口径：四项都在状态栏文本里。
    let summary = view
        .selection_summary(&chosen)
        .expect("选中存在音符 ⇒ 有摘要");
    assert!(
        status.contains(&format!("{}", summary.count)),
        "状态栏必须显示颗数 {}: {status}",
        summary.count
    );
    assert!(
        status.contains(" – "),
        "状态栏必须保留 tick 时间区间: {status}"
    );
    let pitch = if summary.min_pitch == summary.max_pitch {
        format!("{}", summary.min_pitch)
    } else {
        format!("{}–{}", summary.min_pitch, summary.max_pitch)
    };
    assert!(
        status.contains(&pitch),
        "状态栏必须显示音高 {pitch}: {status}"
    );
    for track in &summary.track_names {
        // 超长轨名可能被截断，这里夹具轨名短，应完整出现。
        assert!(
            status.contains(track.as_str()),
            "状态栏必须显示轨名 {track}: {status}"
        );
    }
}

#[test]
fn empty_selection_keeps_the_exact_empty_wording() {
    let (live, view) = live_window();
    let ui = live.ui();
    ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(Vec::<
        slint::SharedString,
    >::new())));
    host::apply_view(ui, &view, 1440.0, 0.0);
    let status = ui.get_status_selection().to_string();
    assert_eq!(status, "选区 无", "空选区文案必须逐字不变: {status}");
}
