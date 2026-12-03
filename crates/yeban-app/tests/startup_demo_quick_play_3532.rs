//! 首启 demo「到达可播放」路径的**前提核验判据**（单入口版）。
//!
//! ## 这份判据为什么重写（先读这段）
//!
//! 本文件原属 `T-FIX-2003532`，钉的是「演示页有一键试听按钮 `demo-quick-play`，
//! 点一下宿主自选 demo、缺则下载、成功自动起播」这条路径。`T-FIX-2004182`
//! 把下载入口**收敛成单入口**（Wang 2026-12-01 裁决）：摘掉 `demo-quick-play`
//! 按钮，演示页只留「选中条目 → 下载条右侧按钮 / 双击确认面板 → 下载成功自动打开」。
//! 那条提交没有动本文件，于是五条判据在 `main` 上恒红（实测 3 passed / 5 failed）。
//!
//! 本文件因此**不恢复 quick-play 入口**，而是把五条判据改写到新单入口路径上，
//! 并保留原来的判据名（具名可追溯）与原来的用意：
//!
//! | 原意 | 新路径下的落点 | 判据 |
//! | :--- | :--- | :--- |
//! | 三击内到「能播」，且不要求用户先手动挑歌 | 演示分类(1 击) → 选中/双击条目(1–2 击) → 下载入口(0–1 击) → **下载成功自动打开(0 击)** | ①⑥ |
//! | 缺 demo 时自动下载 + 状态可见 | 下载条三格（下什么 / 多大·进度 / 取消·重试）逐条刷新 | ③（原样保留） |
//! | 下载成功自动接到打开，不要第二次点击 | `download_settles_open(pending, index, ok)` ⇒ `startup-entry-activated` | ④ |
//! | 长操作全程有持续状态 | 「demo 已下载，正在打开…」+ `open-loading` 进度条；失败清意图、不假装 | ⑤ |
//! | 双击三岔门（未下载先问、下载中只报、就位直开） | `demo_open_gate` 三分支接线 | ② |
//!
//! ②④⑤ 三条在新路径上换了观测对象（下载回调的记账、终态自动打开、双击门），
//! 但每条都仍然**咬得住退化**：去掉任一处接线 / 门分岔 / 状态写点，对应判据立刻红。
//! 「检测器非空转」的两条自检（⑦⑧）扩到覆盖本次新增的**全部**检测函数，
//! 每个检测函数都有反例样本 —— 判据不许退化成恒真。
//!
//! ## 为什么读源文本而不是点按钮
//!
//! 与 `export_surface_alignment_87.rs`、`startup_demo_download_entry.rs` 同口径：
//! 首启选择器是可交互 GUI，Tier-1 测试平台没有事件循环代理，真实点击无法在单测里
//! 复现。本文件钉的是**静态契约**（`.slint` 的可见条件与接线、`host.rs` 的回调记账、
//! `startup_chooser.rs` 的纯函数文本）；「点下去真的出现」由
//! `startup_demo_download_entry.rs` 的活窗口判据与 GUI 手工验收各管一半。
//!
//! 判据读的是**源码字面量**（`@tr("…")` 的 msgid 原文、Rust 侧硬编码状态串、
//! 稳定的 `accessible-id`），与运行期 locale 无关 ⇒ en_US 与 zh_CN 下结果一致。

use std::path::{Path, PathBuf};

fn crate_root() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = option_env!("CARGO_MANIFEST_DIR") {
        candidates.push(PathBuf::from(dir));
    }
    if let Some(root) = Path::new(file!()).parent().and_then(Path::parent) {
        candidates.push(root.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("crates/yeban-app"));
    }
    for candidate in candidates {
        if candidate.join("ui/app.slint").is_file() {
            return candidate;
        }
    }
    panic!("找不到 crate 根（ui/app.slint 不存在）；判据不能在错的目录上绿");
}

fn read(rel: &str) -> String {
    let path = crate_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("读不到 {}：{err}", path.display()))
}

/// 从 `fn <needle>` 起截到下一个顶层 `fn` 之前，即**函数体全文**。
///
/// ⛔ 不要用固定行数窗口代替：函数体一旦增长，窗口尾部的断言会被悄悄挤出窗口，
/// 守卫就变成「代码没坏、守卫却红」的假红（`T-FIX-2004791` 在
/// `apply_demo_download_event` 里加 22 行后即发生）。
fn fn_body(src: &str, needle: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let Some(start) = lines.iter().position(|line| line.contains(needle)) else {
        return String::new();
    };
    let end = lines[start + 1..]
        .iter()
        .position(|line| line.starts_with("fn ") || line.starts_with("pub fn "))
        .map_or(lines.len(), |offset| start + 1 + offset);
    lines[start..end].join("\n")
}

/// 取包含 `needle` 的所有行的前后窗口文本（把「标识 + 邻近契约」圈在一起）。
fn line_window(src: &str, needle: &str, before: usize, after: usize) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let mut acc = String::new();
    for (i, line) in lines.iter().enumerate() {
        if line.contains(needle) {
            let lo = i.saturating_sub(before);
            let hi = (i + after + 1).min(lines.len());
            for item in &lines[lo..hi] {
                acc.push_str(item);
                acc.push('\n');
            }
        }
    }
    acc
}

/// 演示页的**单一下载入口**（T-FIX-2004182）：
/// 下载条只在「演示分类 + 有选中条目」时出现；右侧按钮只在未下载(1) / 失败(3)
/// 时出现，接到 `demo-download(选中行)`；同一页**不得**再有一键试听按钮。
fn demo_page_single_entry(slint: &str) -> bool {
    let bar = line_window(slint, "startup-demo-download-bar", 12, 6);
    let button = line_window(slint, "startup-demo-download-button", 10, 8);
    let no_quick_play = !slint.contains("startup-demo-quick-play-button")
        && !slint.contains("demo-quick-play")
        && !slint.contains("startup-demo-quick-play");
    bar.contains("root.category == 2")
        && bar.contains("root.selected-entry >= 0")
        && button.contains("root.demo-download-state == 1 || root.demo-download-state == 3")
        && button.contains("accessible-action-default")
        && button.contains("root.demo-download(root.selected-entry)")
        && no_quick_play
}

/// 宿主下载回调给「这次下载来自哪个入口」记账（`open_after_download`），
/// 并把「下载中 / 0 B」**同步**写进卡片（点击后立刻可观察，不靠线程竞态），
/// 同时拒绝重复起下载。
fn host_records_open_intent(host: &str) -> bool {
    let window = line_window(host, "on_startup_demo_download(move |index|", 0, 120);
    window.contains("open_dl.borrow_mut() = Some(idx);")
        && window.contains("crate::startup_chooser::DemoDownloadState::Downloading {")
        && window.contains("ui.invoke_startup_demo_download_drain_requested();")
        && window.contains("std::thread::spawn")
        && window.contains("已有下载在进行，请先等它结束或取消")
}

/// 确认面板**复用**既有下载腿（不另造第二条下载路径），并先关面板。
fn confirm_reuses_download_leg(host: &str) -> bool {
    let window = line_window(host, "on_startup_demo_confirm_download(move |index|", 0, 20);
    window.contains("ui.set_startup_demo_confirm_open(false);")
        && window.contains("ui.invoke_startup_demo_download(index);")
        && window.contains("demo-confirm=download")
}

/// 双击三岔门接线：未下载 / 失败 / 残态 ⇒ 弹确认面板（不直接打开）；
/// 下载中 ⇒ 只报状态、不重复起下载；就位 ⇒ 原样走打开腿。
fn double_click_gate_wired(host: &str) -> bool {
    let window = line_window(host, "crate::startup_chooser::demo_open_gate(", 2, 34);
    window.contains("DemoOpenGate::ConfirmDownload")
        && window.contains("ui.set_startup_demo_confirm_open(true);")
        && window.contains("DemoOpenGate::Downloading")
        && window.contains("demo-downloading")
        && window.contains("DemoOpenGate::Open => {}")
        && window.contains("demo-open=confirm-download")
}

/// 下载终态：只有「本入口发起（pending 命中）且成功」才**自动打开**，
/// 不要求第二次点击；失败 / 取消清意图、不打开（半成品不得冒充已下载）。
fn download_success_auto_opens(host: &str) -> bool {
    let window = line_window(
        host,
        "crate::startup_chooser::download_settles_open(",
        16,
        16,
    );
    window.contains("outcome=ok")
        && window.contains("ui.set_startup_open_status(\"demo 已下载，正在打开…\".into());")
        && window.contains("ui.set_startup_open_loading(true);")
        && window.contains("ui.invoke_startup_entry_activated(entry_index as i32);")
        && window.contains("*open_after_download.borrow_mut() = None;")
        && window.contains("if !ok && open_after_download.borrow().as_ref() == Some(&entry_index)")
}

/// 长操作全程有持续状态：进度事件逐条刷新卡片并保住选中项；打开阶段
/// 有「正在打开」文本 + 进度条；选择器还开着（= 没成功）时撤掉 loading。
fn long_op_status_visible(host: &str) -> bool {
    let event = fn_body(host, "fn apply_demo_download_event(");
    let open = line_window(
        host,
        "crate::startup_chooser::download_settles_open(",
        16,
        16,
    );
    event.contains("DownloadEvent::Progress { received, total }")
        && event.contains("apply_startup_category(")
        && event.contains("ui.set_startup_selected_entry(selected);")
        && open.contains("demo 已下载，正在打开…")
        && open.contains("ui.set_startup_open_loading(true);")
        && open.contains("ui.set_startup_open_loading(false);")
}

/// 「到达可播放」的点击数有上界：默认停在「新建工程」(0)，演示分类是 2，
/// 下载入口与自动打开都接线 ⇒ 最多 4 击（分类 1 + 双击 2 + 确认 1），
/// 且下载成功后**不再追加点击**。
fn clicks_to_open_bounded(slint: &str, host: &str) -> bool {
    let demos_nav =
        line_window(slint, "startup-nav-demos", 8, 6).contains("root.category-selected(2)");
    slint.contains("in property <int> category: 0;")
        && host.contains("const STARTUP_CATEGORY_DEMOS: i32 = 2;")
        && demos_nav
        && demo_page_single_entry(slint)
        && download_success_auto_opens(host)
}

/// ① 演示页只有单一下载入口：按钮在演示分类可见、无障碍可达、接到宿主回调，
/// 且一键试听入口不再存在。
#[test]
fn quick_play_button_is_demos_only_and_wired() {
    let slint = read("ui/dialogs/startup_chooser.slint");
    assert!(
        demo_page_single_entry(&slint),
        "① 演示页的下载入口退化：下载条不在「演示分类 + 有选中项」时出现 / 右侧按钮不再接 demo-download(选中行) / 一键试听按钮回流 ⇒ 到达可播放的路径失去唯一入口"
    );
}

/// ② 宿主把「这次下载是谁发起的」记进来，并同步写好下载中状态；确认面板复用
/// 同一条下载腿；双击三岔门三分支齐全。
#[test]
fn host_self_selects_and_branches_on_download_state() {
    let host = read("src/host.rs");
    assert!(
        host_records_open_intent(&host),
        "② 下载回调不再记 open_after_download / 不再同步写「下载中·0 B」/ 不再挡重复下载 ⇒ 下载完成后无从判断该不该自动打开"
    );
    assert!(
        confirm_reuses_download_leg(&host),
        "② 确认面板不再复用既有下载腿（另造第二条下载路径）⇒ 进度/取消/失败重试会分叉"
    );
    assert!(
        double_click_gate_wired(&host),
        "② 双击三岔门退化：未下载不再弹确认 / 下载中重复起下载 / 就位不走打开腿"
    );
}

/// ③ 下载条暴露「下什么 / 多大·进度 / 成败·取消」三要素（原样保留）。
#[test]
fn download_bar_exposes_what_size_progress_and_outcome() {
    let slint = read("ui/dialogs/startup_chooser.slint");
    for (token, label) in [
        ("startup-demo-download-bar", "下载条本体"),
        ("demo-download-title", "下什么（标题）"),
        ("startup-demo-download-progress", "多大 / 进度"),
        ("startup-demo-download-button", "下载 / 重试"),
        ("startup-demo-cancel-download-button", "取消"),
    ] {
        assert!(
            slint.contains(token),
            "③ 下载条缺「{label}」({token}) ⇒ 缺 demo 时状态不可见"
        );
    }
    let src = read("src/startup_chooser.rs");
    assert!(
        src.contains("pub fn progress_text") && src.contains("pub fn human_bytes"),
        "③ 进度文本 / 体积人读格式缺失 ⇒ 「多大、进度」无数据来源"
    );
    assert!(
        src.contains("总量未知"),
        "③ 服务端未给 Content-Length 时不再明说 ⇒ 会编一个假进度"
    );
    let host = read("src/host.rs");
    let panel = line_window(&host, "fn apply_demo_download_panel", 0, 20);
    assert!(
        panel.contains("set_startup_demo_download_title")
            && panel.contains("set_startup_demo_download_progress")
            && panel.contains("set_startup_demo_download_state"),
        "③ 宿主不再把 title/progress/state 刷进下载条 ⇒ UI 三要素断源"
    );
}

/// ④ 下载成功自动打开，不要求第二次点击；失败 / 取消不打开。
#[test]
fn download_success_auto_resumes_playback_without_second_click() {
    let host = read("src/host.rs");
    assert!(
        download_success_auto_opens(&host),
        "④ 下载成功不再自动走 startup-entry-activated ⇒ 路径从「下载完即打开」退化为「还得再点一次」"
    );
    let src = read("src/startup_chooser.rs");
    assert!(
        src.contains("pub fn download_settles_open")
            && src.contains("ok && pending == Some(index)"),
        "④ 自动打开的判据被放宽（不再要求「本次入口发起 + 成功」）⇒ 别的条目完成或失败也会误开"
    );
}

/// ⑤ 长操作全程有持续状态（下载进度逐条刷 / 打开中 / 失败不假装成功）。
#[test]
fn long_operations_show_persistent_status() {
    let host = read("src/host.rs");
    assert!(
        long_op_status_visible(&host),
        "⑤ 长操作持续状态退化：进度不再逐条刷进卡片 / 打开阶段不再写「正在打开」+ loading / 失败时不清 loading ⇒ 用户看着界面不动"
    );
    let slint = read("ui/dialogs/startup_chooser.slint");
    assert!(
        slint.contains("startup-open-progress-bar")
            && slint.contains("visible: root.open-loading;"),
        "⑤ 打开进度条被摘掉 ⇒ 打开长操作在选择器里不可见"
    );
}

/// ⑥ 「到达可播放」的点击数有上界：默认分类漂移或自动打开退化都会让上界失效。
#[test]
fn two_clicks_reach_full_playback() {
    let slint = read("ui/dialogs/startup_chooser.slint");
    let host = read("src/host.rs");
    assert!(
        clicks_to_open_bounded(&slint, &host),
        "⑥ 点击数上界退化：默认分类不再是从零开始的「新建工程」/ 演示分类枚举漂移 / 下载入口缺失 / 下载成功不再自动打开"
    );
    // 上界分解（写死在这里，任何一处退化都要重新算这个数）：
    //   分类 1 击 + 双击条目 2 击 + 确认 1 击 = 4 击到「工程已打开」；
    //   走「单击选中 → 下载按钮」则是 1 + 1 + 1 = 3 击；
    //   下载成功后 **0 击**（自动打开）。
    assert!(
        slint.contains("startup-demo-confirm-download-button"),
        "⑥ 确认面板的「下载并打开」不见了 ⇒ 未下载 demo 的路径断在确认这一步"
    );
}

/// 自检 1：单入口检测不是恒真 —— 没有 `demo-download` 接线的下载条必须判为「未接线」。
#[test]
fn detector_is_not_vacuous_on_missing_button() {
    let fake = "Rectangle { accessible-id: \"startup-demo-download-bar\"; \
                visible: root.category == 2 && root.selected-entry >= 0; }";
    assert!(
        !demo_page_single_entry(fake),
        "单入口检测把一条没有下载按钮的下载条判为已接线 ⇒ 恒真，①失去意义"
    );
    // 有按钮、位置也对，但**没接回调**：必须仍然判否（这是最容易漏的一种退化）。
    let button_without_callback = "visible: root.category == 2 && root.selected-entry >= 0; \
                visible: root.demo-download-state == 1 || root.demo-download-state == 3; \
                accessible-id: \"startup-demo-download-button\";";
    assert!(
        !demo_page_single_entry(button_without_callback),
        "单入口检测只看按钮存在、不看 demo-download 接线 ⇒ 断了接线也能绿"
    );
}

/// 自检 2：宿主侧四个检测函数各自都有反例 —— 去掉关键接线必须判否。
#[test]
fn detector_is_not_vacuous_on_missing_auto_resume() {
    // ④：有 outcome=ok，但没有自动打开那几行。
    let fake_resume = "let ok = fields.iter().any(|field| field == \"outcome=ok\"); \
                       apply_module_receipt(ui, &receipt, ok);";
    assert!(
        !download_success_auto_opens(fake_resume),
        "自动打开检测把一段没有 startup-entry-activated 的文本判为有 ⇒ 恒真，④失去意义"
    );
    // ②：下载回调没有 open_after_download 记账。
    let fake_download = "ui.on_startup_demo_download(move |index| { \
                         let _ = index; std::thread::spawn(|| {}); });";
    assert!(
        !host_records_open_intent(fake_download),
        "下载记账检测把没有 open_after_download 的文本判为有 ⇒ 恒真，②失去意义"
    );
    // ②：确认面板自己造下载，而不是复用既有下载腿。
    let fake_confirm = "ui.on_startup_demo_confirm_download(move |index| { \
                        let _ = index; });";
    assert!(
        !confirm_reuses_download_leg(fake_confirm),
        "确认面板检测把没有 invoke_startup_demo_download 的文本判为复用 ⇒ 恒真"
    );
    // ②：三岔门只剩「打开」一条腿。
    let fake_gate = "match crate::startup_chooser::demo_open_gate(entry.download.as_ref(), true) { \
                     DemoOpenGate::Open => {} }";
    assert!(
        !double_click_gate_wired(fake_gate),
        "三岔门检测把只有 Open 一条腿的文本判为齐全 ⇒ 恒真"
    );
    // ⑤：进度事件不刷卡片。
    let fake_long_op = "fn apply_demo_download_event() { let _ = DownloadEvent::Progress { received: 0, total: None }; }";
    assert!(
        !long_op_status_visible(fake_long_op),
        "长操作状态检测把不刷卡片的文本判为可见 ⇒ 恒真，⑤失去意义"
    );
    // ⑥：分类默认值漂移。
    assert!(
        !clicks_to_open_bounded("in property <int> category: 1;", ""),
        "点击数上界检测在默认分类不是 0 时仍判真 ⇒ 上界推导失效"
    );
}
