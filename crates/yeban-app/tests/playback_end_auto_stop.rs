//! T-FIX-1122：播放越过工程结尾自动停 —— 纯逻辑三态 + 接线红对照。
//!
//! 现象：工程只有 8 小节，从第 1 小节播放不停，时间轴一路到 BAR 845、编曲视图
//! 随播放头滚走，界面也没有"到结尾自动停"的提示。修复借鉴 Logic Pro：
//! 播放头抵达工程内容末尾即 `Stop`（**位置保留**、视图不跑），并给一条可见回执。
//!
//! 判据两层（与 `demo_open_states_entry.rs` / `demo_download_entry.rs` 同款）：
//! ① **纯逻辑**：`playback_end_reached` 覆盖尾前一格 / 恰好尾 / 越过后 / 空工程；
//! ② **接线红对照**（源码级）：控制侧 `ProductionLoop::tick` 必须真的调用判定并
//!    发 `engine.stop()`、投影必须带 `content_end_tick`、回执必须写 `reason=project-end`；
//!    删任一处后检查函数必须当场点名缺口（改前红、改后绿）。

use yeban_app::host::playback_end_reached;

#[test]
fn auto_stop_boundary_states_and_empty_project() {
    let end = 8 * 3840; // 8 小节 @ 960 PPQ × 4 拍
    // 尾前一格：继续播。
    assert!(
        !playback_end_reached(end - 1, end),
        "尾前一格不得停（内容还没放完）"
    );
    // 恰好到尾：内容放完 ⇒ 停。
    assert!(
        playback_end_reached(end, end),
        "恰好到工程末尾必须停（半开区间上界，内容已放完）"
    );
    // 越过后：仍停（防一跳越过多个量子）。
    assert!(playback_end_reached(end + 12345, end), "越过工程末尾必须停");
    // 起点 / 0 位置：继续。
    assert!(!playback_end_reached(0, end), "起点不得停");
    // 空工程：永不自动停（否则一按播放立刻停）。
    assert!(!playback_end_reached(0, 0), "空工程（end=0）不得自动停");
    assert!(
        !playback_end_reached(1_000_000, 0),
        "空工程即使位置很大也不得停"
    );
}

/// 接线必备读数。`Order(a, b)` 要求 a 首次出现早于 b 首次出现（调用顺序钉子）。
enum Wiring {
    Has(&'static str),
    Order(&'static str, &'static str),
}

const REQUIRED_WIRING: [(&str, Wiring); 16] = [
    // 判定是纯函数、可单测。
    (
        "src/host.rs",
        Wiring::Has("pub const fn playback_end_reached("),
    ),
    // tick 里必须调用判定，且调用点出现在发 Stop 之前。
    (
        "src/host.rs",
        Wiring::Order(
            "playback_end_reached(transport.position_ticks, view.content_end_tick)",
            "let _ = engine.stop();",
        ),
    ),
    // 真的发 Stop（位置保留），不是 rewind、不是只刷个 UI 标记。
    ("src/host.rs", Wiring::Has("let _ = engine.stop();")),
    // 防重复发命令的状态位必须在判定里被检查。
    ("src/host.rs", Wiring::Has("!self.end_stop_fired")),
    // 投影必须带工程内容末尾（与标尺同源）。
    ("src/bridge.rs", Wiring::Has("content_end_tick: end_tick,")),
    ("src/bridge.rs", Wiring::Has("pub content_end_tick: u64,")),
    // 可见回执：非静默，写明原因。
    ("src/host.rs", Wiring::Has("\"reason=project-end\"")),
    ("src/host.rs", Wiring::Has("已播放到工程结尾，自动停止")),
    // ⭐ T-FIX-2004162：结尾态按 Space ⇒ 回起点并起播（不是从结尾再 Play）。
    ("src/host.rs", Wiring::Has("pub fn head_command_at_end(")),
    ("src/host.rs", Wiring::Has("HeadCommand::Restart")),
    ("src/host.rs", Wiring::Has("engine.restart_from_start()")),
    // 结尾态每跳落成界面属性 + 生产读数 ⇒ 持久可读（不是只在自动停那一跳）。
    (
        "src/host.rs",
        Wiring::Has("ui.set_transport_at_end(transport_at_end);"),
    ),
    ("src/host.rs", Wiring::Has("pub transport_at_end: bool,")),
    // `SeekTicks(0)` 与 `Play` 同一条批量（⛔ 不发两条 ⇒ 无自停中间态）。
    (
        "src/engine_host.rs",
        Wiring::Has("pub fn restart_from_start("),
    ),
    (
        "src/engine_host.rs",
        Wiring::Has("TransportCommand::SeekTicks(0), TransportCommand::Play"),
    ),
    (
        "ui/app.slint",
        Wiring::Has("in-out property <bool> transport-at-end: false;"),
    ),
];

fn missing(sources: &[(&str, String)]) -> Vec<String> {
    REQUIRED_WIRING
        .iter()
        .filter_map(|(file, rule)| {
            let text = sources
                .iter()
                .find(|(name, _)| *name == *file)
                .map(|(_, t)| t.as_str());
            let Some(text) = text else {
                return Some(format!("{file}: 缺源文件"));
            };
            match rule {
                Wiring::Has(n) if !text.contains(n) => Some(format!("{file}: 缺 {n}")),
                Wiring::Order(a, b) => match (text.find(a), text.find(b)) {
                    (Some(pa), Some(pb)) if pa < pb => None,
                    _ => Some(format!("{file}: 需要 `{a}` 先于 `{b}`")),
                },
                _ => None,
            }
        })
        .collect()
}

fn sources() -> Vec<(&'static str, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    vec![
        (
            "src/host.rs",
            std::fs::read_to_string(root.join("src/host.rs")).expect("读 host.rs"),
        ),
        (
            "src/bridge.rs",
            std::fs::read_to_string(root.join("src/bridge.rs")).expect("读 bridge.rs"),
        ),
        (
            "src/engine_host.rs",
            std::fs::read_to_string(root.join("src/engine_host.rs")).expect("读 engine_host.rs"),
        ),
        (
            "ui/app.slint",
            std::fs::read_to_string(root.join("ui/app.slint")).expect("读 ui/app.slint"),
        ),
    ]
}

#[test]
fn tick_wires_auto_stop_and_has_red_contrast() {
    let src = sources();
    let missing_now = missing(&src);
    assert!(
        missing_now.is_empty(),
        "结尾自动停接线不全: {missing_now:?}"
    );

    // 红对照①：删掉 tick 里的判定调用 ⇒ 必须点名时序/调用缺口。
    let mut m = src.clone();
    m[0].1 = m[0].1.replace(
        "playback_end_reached(transport.position_ticks, view.content_end_tick)",
        "REMOVED_BY_MUTATION",
    );
    let red = missing(&m);
    assert!(
        red.iter()
            .any(|x| x.contains("先于") || x.contains("position_ticks")),
        "删判定调用后必须红，实际 {red:?}"
    );

    // 红对照②：删掉投影的 content_end_tick 字段 ⇒ 必须点名缺口。
    let mut m = src.clone();
    m[1].1 = m[1]
        .1
        .replace("pub content_end_tick: u64,", "REMOVED_BY_MUTATION");
    let red = missing(&m);
    assert!(
        red.iter().any(|x| x.contains("content_end_tick")),
        "删投影字段后必须红，实际 {red:?}"
    );

    // 红对照③：删掉可见回执 ⇒ 必须点名缺口。
    let mut m = src.clone();
    m[0].1 = m[0]
        .1
        .replace("\"reason=project-end\"", "REMOVED_BY_MUTATION");
    let red = missing(&m);
    assert!(
        red.iter().any(|x| x.contains("project-end")),
        "删回执后必须红，实际 {red:?}"
    );
}
