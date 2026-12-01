//! T-FIX-2003532「开发：首启 demo 三击播放路径缺口修复」——**前提核验判据**。
//!
//! ## 为什么这份判据长这样（先读这段）
//!
//! 任务正文基于一条假设：「新用户打开程序后路径超过三击 / 缺 demo 时状态不可见」。
//! 开工按纪律逐处在 `origin/main` 活尖端（`905f79a38`，其 HEAD 提交正是
//! `T-FIX-2003114` demo 封面预加载）实测，结论是**该缺口已被既有
//! T-FIX-2003006「一键试听」完整填上**：
//!
//! | 规格点 | 当前树实测 | 结论 |
//! | :--- | :--- | :--- |
//! | 三击内到完整播放 | 默认停在「新建工程」(category=0)；切「演示」(1 击) → 点「一键试听 demo」(1 击) → 宿主自选 demo、缺则自动下载、成功自动打开并 `toggle-play`（0 击）= **2 击** | 已实现 |
//! | 缺 demo 时自动下载 + 可见三要素 | 一键试听在 `Downloaded` 之外置 `pending_quick` 并触发既有下载回调；下载条显示 title(下什么) / progress(多大·进度) / state(下载·取消·重试·已下载)，失败带原因 | 已实现 |
//! | 长操作持续状态 | `quick_play_demo` 先写「正在打开 demo…」+ `open_loading=true`，成功再写「demo 已就绪，正在播放」；下载进度逐条刷入卡片 | 已实现 |
//! | 不做项：改封面预加载 | 尖端 HEAD 即 `T-FIX-2003114` | 由他人完成，本单不碰 |
//! | 不做项：改 demo 曲目清单 | `DEMOS` 固定清单未动 | 本单不碰 |
//!
//! 因此本判据**不新增/不改动任何播放路径**（那是重复造已有能力），而是把上面这张
//! 「实测状态表」钉成可执行判据：任何一项退化——按钮移到非演示分类 / 去掉
//! `demo-quick-play` 接线 / 宿主不再自选 demo / 去掉自动下载或自动续播 / 下载条
//! 少一格 / 长操作不再显示持续状态——都会红。
//!
//! ## 观测面
//!
//! 首启选择器是可交互 GUI，Tier-1 测试平台无事件循环代理，真实点击无法在单测里
//! 复现（同 `export_surface_alignment_87.rs` 的口径）。故本判据读 `.slint` +
//! `src/host.rs` + `src/startup_chooser.rs` 源文本，钉「静态契约」；真实点击可达性
//! 由 GUI 手工验收与既有的 `startup_chooser_*` 活清单判据各管一半。
//!
//! ## 语言前提
//!
//! 判据读的是**源码字面量**：`@tr("...")` 的 msgid 原文与 Rust 侧硬编码状态串
//! （「正在打开 demo…」等），二者都是编译期固定文本，不随运行时 locale 变化；
//! 检测的 `accessible-id` 是稳定标识（非翻译文案）。因此判据在 en_US.UTF-8 与
//! zh_CN.UTF-8 下结果一致（回执记录两 locale 实跑）。
//!
//! ## 已知红（本判据自己也得能变红）
//!
//! `detector_is_not_vacuous_*` 两条：拿同一检测函数去测**反例**（一个不存在的
//! accessible-id、一段没有自动续播的文本），必须得到「缺失」结论；若检测函数
//! 退化成恒真，本文件立刻红。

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

/// 「一键试听」按钮：仅在演示分类可见 + 无障碍标识 + 接到 `demo-quick-play`。
fn quick_play_button_wired(slint: &str) -> bool {
    // visible 条件在 accessible-id 之前约 8 行，窗口要往前扩到能看到它。
    let window = line_window(slint, "startup-demo-quick-play-button", 10, 16);
    window.contains("visible: root.category == 2")
        && window.contains("demo-quick-play(root.selected-entry)")
        && window.contains("accessible-action-default")
}

/// 宿主自选 demo：用户未选中时优先挑第一首官方 demo（不要求用户先选一行）。
fn host_self_selects(src: &str) -> bool {
    let window = line_window(src, "pub fn recommended_demo_index", 8, 14);
    window.contains("position(|entry| entry.download.is_some())")
}

/// 下载成功自动续播：pending 命中 + outcome=ok + 直接 `quick_play_demo`。
fn download_auto_resumes(host: &str) -> bool {
    // 成功回执字段（demo-download=finished）与自动续播调用相隔约 50 行，
    // 故以终态回执为锚点、向后扩到 quick_play_demo 所在处。
    let window = line_window(host, "demo-download=finished", 12, 62);
    window.contains("outcome=ok")
        && window.contains("quick_play_pending")
        && window.contains("quick_play_demo")
}

/// ① 一键试听按钮在演示分类可见、无障碍可达、接到宿主回调。
#[test]
fn quick_play_button_is_demos_only_and_wired() {
    let slint = read("ui/dialogs/startup_chooser.slint");
    assert!(
        quick_play_button_wired(&slint),
        "① 「一键试听 demo」按钮不在演示分类可见 / 缺 accessible-id / 未接到 demo-quick-play ⇒ 三击路径第一处退化"
    );
}

/// ② 宿主自选 demo，且「已下载 / 缺则下载」两条腿都在。
#[test]
fn host_self_selects_and_branches_on_download_state() {
    let host = read("src/host.rs");
    let window = line_window(&host, "on_startup_demo_quick_play", 2, 40);
    assert!(
        window.contains("recommended_demo_index"),
        "② 宿主一键试听不再走自选函数 ⇒ 用户可能被要求先选一行，路径变长"
    );
    assert!(
        window.contains("quick_play_demo"),
        "② 已下载分支不再直接起播 ⇒ 已就绪的 demo 还要多点一次"
    );
    assert!(
        window.contains("invoke_startup_demo_download"),
        "② 未下载分支不再触发下载 ⇒ 缺 demo 时一键试听失效"
    );
    assert!(
        window.contains("pending_quick"),
        "② 不再记 pending ⇒ 下载成功无法自动接起播"
    );
    let src = read("src/startup_chooser.rs");
    assert!(
        host_self_selects(&src),
        "② 自选函数不再优先官方 demo ⇒ 推荐口径漂移"
    );
}

/// ③ 下载条暴露「下什么 / 多大·进度 / 成败·取消」三要素。
#[test]
fn download_bar_exposes_what_size_progress_and_outcome() {
    let slint = read("ui/dialogs/startup_chooser.slint");
    for (token, label) in [
        ("startup-demo-download-bar", "下载条本体"),
        ("demo-download-title", "下什么（标题）"),
        ("demo-download-progress", "多大 / 进度"),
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

/// ④ 下载成功自动打开并起播（不要求第二次点击）。
#[test]
fn download_success_auto_resumes_playback_without_second_click() {
    let host = read("src/host.rs");
    assert!(
        download_auto_resumes(&host),
        "④ 下载成功不再自动 quick_play_demo ⇒ 路径从 2 击退化成 3+ 击"
    );
}

/// ⑤ 长操作全程有持续状态（打开中 / 就绪播放 / 失败不假装成功）。
#[test]
fn long_operations_show_persistent_status() {
    let host = read("src/host.rs");
    let quick = line_window(&host, "fn quick_play_demo", 0, 24);
    assert!(
        quick.contains("正在打开 demo…") && quick.contains("set_startup_open_loading(true)"),
        "⑤ 打开 demo 不再显示「正在打开」持续状态 ⇒ 长操作无反馈"
    );
    assert!(
        quick.contains("invoke_toggle_play") && quick.contains("demo 已就绪，正在播放"),
        "⑤ 打开成功不再自动起播 / 不写就绪状态 ⇒ 到不了「完整播放」"
    );
    assert!(
        quick.contains("get_startup_chooser_open"),
        "⑤ 打开失败时不再检查选择器是否仍开着 ⇒ 可能假装播放已开始"
    );
}

/// ⑥ 默认分类不是演示分类 ⇒ 第一击切分类 + 第二击一键试听 = 2 击（≤3）。
#[test]
fn two_clicks_reach_full_playback() {
    let slint = read("ui/dialogs/startup_chooser.slint");
    assert!(
        slint.contains("in property <int> category: 0;"),
        "⑥ 选择器默认分类漂移 ⇒ 无法推导点击数上界"
    );
    let host = read("src/host.rs");
    assert!(
        host.contains("const STARTUP_CATEGORY_DEMOS: i32 = 2;"),
        "⑥ 演示分类枚举值漂移 ⇒ 按钮可见条件与分类不再对应"
    );
    let window = line_window(&host, "on_startup_demo_quick_play", 0, 40);
    assert!(
        window.contains("quick_play_demo") && window.contains("invoke_startup_demo_download"),
        "⑥ 一键试听回调不再自洽完成「下载或起播」⇒ 点击数失去上界"
    );
}

/// 自检 1：按钮检测不是恒真——一个不存在的 accessible-id 必须判为「未接线」。
#[test]
fn detector_is_not_vacuous_on_missing_button() {
    let fake = "Rectangle { accessible-id: \"no-such-button-T-FIX-2003532\"; \
                visible: root.category == 0; }";
    assert!(
        !quick_play_button_wired(fake),
        "按钮检测把一个不存在的入口判为已接线 ⇒ 恒真，上面判据失去意义"
    );
}

/// 自检 2：自动续播检测不是恒真——一段没有自动续播的文本必须判为「缺失」。
#[test]
fn detector_is_not_vacuous_on_missing_auto_resume() {
    let fake = "Some(vec![\"outcome=ok\".to_owned(), \"demo-download=finished\".to_owned()]); \
                apply_module_receipt(ui, &receipt, ok);";
    assert!(
        !download_auto_resumes(fake),
        "自动续播检测把一段没有 quick_play_demo 的文本判为有 ⇒ 恒真，④失去意义"
    );
    assert!(
        !host_self_selects("fn recommended_demo_index() { None }"),
        "自选检测把一段没有官方优先的文本判为有 ⇒ 恒真，②失去意义"
    );
}
