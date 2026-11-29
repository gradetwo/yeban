// declaration-guard: T-FIX-1021 回调重复注册的静态接线守卫（读 host.rs 注册语句计数），不冒充行为判据。
//! T-FIX-1021 的重复注册判据。
//!
//! 判据读的是 `host.rs` 里**真实注册语句**（`ui.on_*`），不是注释或文档：
//! 同一个 `MainWindow` 回调一旦被第二个函数注册，Slint 的后写覆盖会让前一个
//! 实现静默失效。这里把 Aether 回调集钉成三张名单：
//! - `SHARED`：`wire_aether_callbacks` 的 17 个 UI-only 转发器；
//! - `ACTIONS`：`wire_aether_actions` 的 25 个 port/engine/view 动作；
//! - `SINGLE_SPECIAL`：只能有一个真实路径的特殊回调；`LAYERED_SPECIAL`：
//!   装配兜底 ＋ 生产真实实现的分层特殊回调（恰好两处）。
//!
//! 另外 `trigger-shortcut` 唯一注册在 `wire_trigger_shortcut`。
//! 任一回调在 `host.rs` 全文中出现两次 ⇒ 本条转红；两张名单有交集 ⇒ 也转红。

const SHARED: &[&str] = &[
    "on_transport_toggle_play",
    "on_transport_toggle_rec",
    "on_transport_rewind",
    "on_transport_set_bpm",
    "on_transport_toggle_loop",
    "on_track_toggle_mute",
    "on_track_toggle_solo",
    "on_track_toggle_arm",
    "on_track_add_requested",
    "on_track_selected",
    "on_edit_tool_selected",
    "on_piano_note_select",
    "on_scene_trigger",
    "on_browser_item_load",
    "on_hot_swap_buffer_size",
    "on_ara_bind_drain_requested",
    "on_ara_bind_cancel",
];

const ACTIONS: &[&str] = &[
    "on_track_volume_changed",
    "on_track_pan_changed",
    "on_track_instrument_change",
    "on_control_room_toggle_dim",
    "on_control_room_toggle_mono",
    "on_control_room_toggle_side",
    "on_piano_note_create",
    "on_command_execute",
    "on_transport_set_scale",
    "on_device_param_changed",
    "on_piano_note_delete",
    "on_piano_note_velocity",
    "on_piano_note_split",
    "on_piano_step_toggle",
    "on_clip_trigger",
    "on_chord_audition",
    "on_piano_key_audition",
    "on_piano_key_pressed",
    "on_piano_key_released",
    "on_piano_roll_octave_shift",
    "on_dock_tab_selected",
    "on_zone_toggle",
    "on_monitor_switch",
    "on_normalize_track_heights",
    "on_open_cmd_palette",
];

const SINGLE_SPECIAL: &[&str] = &["on_export_diagnostics", "on_revert_to_last_commit"];

/// 分层特殊回调：无端口装配的兜底（`wire_ui_only_fallbacks`，只动显示态）
/// ＋生产装配的真实实现（`wire_transport`，后注册覆盖兜底）。恰好两处，
/// 第三处注册即转红。
const LAYERED_SPECIAL: &[&str] = &["on_toggle_play", "on_toggle_record"];

fn fn_body<'a>(src: &'a str, name: &str) -> &'a str {
    let marker = format!("pub fn {name}(");
    let start = src
        .find(&marker)
        .unwrap_or_else(|| panic!("host.rs 缺少 {name}"));
    let after = &src[start..];
    // 按**真实字节**推进，不能用 `lines()` 的行内长度累加：仓库是 CRLF，
    // 少算每个 `\r` 会让切片在 1000 多行后提前截断（本判据第一版就踩过）。
    let mut offset = 0usize;
    let mut end = None;
    for line in after.split_inclusive('\n') {
        let content = line.trim_end_matches(['\r', '\n']);
        if content == "}" {
            end = Some(offset + line.len());
            break;
        }
        offset += line.len();
    }
    let end = end.unwrap_or_else(|| panic!("{name} 没有顶层结束括号"));
    &after[..end]
}

fn registered(body: &str) -> Vec<&str> {
    body.lines()
        .filter_map(|line| {
            let text = line.trim_start();
            let rest = text.strip_prefix("ui.")?;
            let open = rest.find('(')?;
            let name = &rest[..open];
            name.starts_with("on_").then_some(name)
        })
        .collect()
}

fn global_registrations(src: &str, name: &str) -> usize {
    src.lines()
        .filter(|line| {
            let text = line.trim_start();
            text.strip_prefix("ui.")
                .and_then(|rest| rest.strip_prefix(name))
                .is_some_and(|rest| rest.starts_with('('))
        })
        .count()
}

#[test]
fn aether_layer_registers_each_mainwindow_callback_exactly_once() {
    let src = include_str!("../src/host.rs");
    let callbacks = registered(fn_body(src, "wire_aether_callbacks"));
    let actions = registered(fn_body(src, "wire_aether_actions"));

    assert_eq!(callbacks, SHARED, "共享转发层的名单/顺序发生漂移");
    assert_eq!(actions, ACTIONS, "上下文动作层的名单/顺序发生漂移");
    assert!(
        !callbacks.iter().any(|name| actions.contains(name)),
        "同一回调同时出现在共享层与动作层 ⇒ 后写覆盖前写"
    );

    for name in SHARED
        .iter()
        .chain(ACTIONS)
        .chain(SINGLE_SPECIAL)
        .chain(["on_trigger_shortcut"].iter())
    {
        assert_eq!(
            global_registrations(src, name),
            1,
            "{name} 在 host.rs 中被注册了不止一次；Aether 回调集必须只有一条真实路径"
        );
    }

    let fallbacks = registered(fn_body(src, "wire_ui_only_fallbacks"));
    for name in LAYERED_SPECIAL {
        assert_eq!(
            global_registrations(src, name),
            2,
            "{name} 必须恰好两处注册（装配兜底 ＋ 生产真实实现）"
        );
        assert!(
            fallbacks.contains(name),
            "{name} 的兜底注册必须在 wire_ui_only_fallbacks"
        );
    }

    let trigger = registered(fn_body(src, "wire_trigger_shortcut"));
    assert_eq!(
        trigger,
        ["on_trigger_shortcut"],
        "平台按键转发必须只注册 trigger-shortcut"
    );
}
