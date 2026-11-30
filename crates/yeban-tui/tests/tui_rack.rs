//! T-FIX-1530：TUI 设备链增删入口。
//!
//! 判据对齐任务单：经选择形态插入设备后设备链读回一致、删除后一致、撤销可逆、
//! 未知设备名/越界槽位响亮拒绝且不写。设备预制复用 `yeban_app::bridge` 的既有
//! `DeviceDefinition` 构造（`BuiltinEffect`），`Op::InsertDevice` / `RemoveDevice`
//! 走同一个撤销端口。

use yeban_tui::app::App;

/// 选中轨（演示工程第一条展示轨）当前设备数。
fn selected_device_count(app: &App) -> usize {
    let id = app.selected_track_id().expect("演示工程有选中轨");
    app.project.tracks[&id].devices.len()
}

/// `:rack add eq` 经既有预制构造插入一台设备，读回一致。
#[test]
fn rack_add_inserts_a_builtin_effect_and_reads_back() {
    let mut app = App::with_demo().expect("demo app");
    let id = app.selected_track_id().expect("选中轨");
    let before = app.project.tracks[&id].devices.len();

    app.execute_command("rack add eq");

    let devices = &app.project.tracks[&id].devices;
    assert_eq!(
        devices.len(),
        before + 1,
        ":rack add eq 应在选中轨设备链追加一台设备"
    );
    let inserted = devices.last().expect("刚插入的设备");
    assert_eq!(inserted.name, "EQ", "预制名应来自 bridge 的 display_name");
    assert_eq!(
        inserted.kind,
        yeban_model::DeviceKind::InternalEffect,
        "EQ 是内置效果器"
    );
}

/// `:rack remove <槽位>` 删除后设备链读回一致。
#[test]
fn rack_remove_deletes_the_slot_and_reads_back() {
    let mut app = App::with_demo().expect("demo app");
    let id = app.selected_track_id().expect("选中轨");
    app.execute_command("rack add eq");
    let after_add = app.project.tracks[&id].devices.len();
    assert!(after_add >= 1, "前置：已插入至少一台设备");

    app.execute_command("rack remove 0");

    let after_remove = app.project.tracks[&id].devices.len();
    assert_eq!(
        after_remove,
        after_add - 1,
        ":rack remove 0 应删掉槽位 0 的设备"
    );
}

/// 插入与删除都可经撤销端口逆转。
#[test]
fn rack_add_and_remove_undoable() {
    let mut app = App::with_demo().expect("demo app");
    let before = selected_device_count(&app);

    app.execute_command("rack add reverb");
    assert_eq!(selected_device_count(&app), before + 1, "插入生效");
    app.undo(1);
    assert_eq!(
        selected_device_count(&app),
        before,
        "u 应撤销 :rack add（Op::InsertDevice 可逆）"
    );

    app.execute_command("rack add compressor");
    assert_eq!(selected_device_count(&app), before + 1, "再次插入生效");
    app.execute_command("rack remove 0");
    assert_eq!(selected_device_count(&app), before, "删除生效");
    app.undo(1);
    assert_eq!(
        selected_device_count(&app),
        before + 1,
        "u 应撤销 :rack remove（Op::RemoveDevice 带 previous_device 可逆）"
    );
}

/// 未知设备名响亮拒绝且不写。
#[test]
fn rack_add_unknown_preset_refuses_without_writing() {
    let mut app = App::with_demo().expect("demo app");
    let before = selected_device_count(&app);

    app.execute_command("rack add not-a-device");

    assert_eq!(
        selected_device_count(&app),
        before,
        "未知设备名不得写入设备链"
    );
}

/// 越界槽位响亮拒绝且不写（删除越界、插入越界两类）。
#[test]
fn rack_out_of_range_slot_refuses_without_writing() {
    let mut app = App::with_demo().expect("demo app");
    let before = selected_device_count(&app);

    app.execute_command("rack remove 99");
    assert_eq!(
        selected_device_count(&app),
        before,
        "删除越界槽位不得写入设备链"
    );

    app.execute_command(&format!("rack add eq {}", before + 5));
    assert_eq!(
        selected_device_count(&app),
        before,
        "插入越界槽位不得写入设备链"
    );
}

/// `:rack`（无参数）列出可插入的设备目录——选择形态必须可查。
#[test]
fn rack_lists_the_device_catalog() {
    let mut app = App::with_demo().expect("demo app");
    // 通过渲染读底栏日志（log 字段私有，UI 会显示最后一条）。
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use yeban_tui::ui;

    app.execute_command("rack");
    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal.draw(|f| ui::draw(f, &mut app)).expect("draw");
    let buf = terminal.backend().buffer().clone();
    let mut text = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            text.push_str(buf[(x, y)].symbol());
        }
        text.push('\n');
    }
    assert!(
        text.contains("eq") && text.contains("reverb") && text.contains("compressor"),
        ":rack 无参数应列出可插入预制目录（eq/reverb/compressor）"
    );
}
