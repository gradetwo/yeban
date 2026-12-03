//! T-FIX-2005008：缺音源「智能下载」对话框的接线钉子（纯 `include_str!` 判据）。
//!
//! 决策与文案的行为由 `src/smart_download.rs` 的单元判据覆盖（计划去重、已装跳过、
//! 清单逐条点名、开关门控）。本文件只钉**接线**：宿主必须在打开工程时**先**问这个
//! 框，且有东西可下才弹；「取消」必须真的落回手工救援页；勾选必须真的落盘。
//!
//! ## 判据怎么变红
//!
//! - 把智能下载判决从 `publish_missing_sounds_for_project` 里摘掉（回到"直接进救援页"）⇒ ① 红；
//! - 判决不再压住救援页（两个都开）⇒ ② 红；
//! - 智能下载另写一份下载实现（不走 `start_pack_download_batch`）⇒ ③ 红；
//! - 「取消」不回救援页（静默关框）⇒ ④ 红；
//! - 勾选不落盘 ⇒ ⑤ 红；
//! - 设置里把 `smart_download` 写成"总是落键"（改了默认值语义）⇒ ⑥ 红。

const HOST: &str = include_str!("../src/host.rs");
const SETTINGS: &str = include_str!("../src/settings.rs");
const APP: &str = include_str!("../ui/app.slint");
const DIALOG: &str = include_str!("../ui/dialogs/smart_download_dialog.slint");

#[test]
fn open_project_asks_the_smart_dialog_first() {
    assert!(
        HOST.contains("open_smart_download_if_possible(ui, &rows.borrow())"),
        "publish_missing_sounds_for_project 必须先问智能下载对话框（否则回到直接进救援页的旧行为）"
    );
    assert!(
        HOST.contains("let open = has_gaps && !smart_open;"),
        "智能下载弹了就不能同时开手工救援页（两个模态叠着开 = 用户看到哪个都不确定）"
    );
}

#[test]
fn smart_dialog_reuses_the_single_batch_implementation() {
    assert!(
        HOST.contains("fn start_pack_download_batch("),
        "批处理必须只有一份实现（一键全下与智能下载共用）"
    );
    let confirm = HOST
        .split("ui.on_smart_download_confirm(move || {")
        .nth(1)
        .expect("必须装配智能下载的「确定」回调");
    let confirm = confirm.split("});").next().unwrap_or_default();
    assert!(
        confirm.contains("start_pack_download_batch(&ui, &state, plan)"),
        "「确定」必须走同一条批处理（另写一份下载 = 进度与结局口径分叉）"
    );
}

#[test]
fn cancel_returns_to_the_manual_rescue_page() {
    let cancel = HOST
        .split("ui.on_smart_download_cancel(move || {")
        .nth(1)
        .expect("必须装配智能下载的「取消」回调");
    let cancel = cancel.split("});").next().unwrap_or_default();
    assert!(
        cancel.contains("ui.set_missing_sounds_open(true)"),
        "「取消」必须回到现有救援页（要求原文第 3 条），⛔ 不能静默关框"
    );
}

#[test]
fn checkbox_persists_immediately() {
    assert!(
        HOST.contains("crate::settings::save_smart_download(on)"),
        "勾选变化必须立刻落盘（要求原文第 4 条：跨重启保留）"
    );
    assert!(
        SETTINGS.contains("pub fn save_smart_download(enabled: bool)"),
        "settings 必须提供 save_smart_download"
    );
    // 只在显式关掉时落键：缺键 = 默认勾选（首次打开的人必须先看见一次）。
    assert!(
        SETTINGS.contains("if settings.smart_download == Some(false) {"),
        "`smart_download` 只应在用户取消勾选时落键（缺键必须仍等于勾选）"
    );
    assert!(
        SETTINGS.contains("stored.unwrap_or(true)"),
        "resolve_smart_download 的默认值必须是勾选"
    );
}

#[test]
fn dialog_is_wired_and_defaults_to_closed() {
    assert!(
        APP.contains(
            "import { SmartDownloadDialog } from \"dialogs/smart_download_dialog.slint\";"
        ),
        "app.slint 必须 import 智能下载对话框"
    );
    assert!(
        APP.contains("visible: root.smart-download-open;"),
        "对话框必须由 smart-download-open 门控（默认关着 ⇒ 金帧不变）"
    );
    assert!(
        APP.contains("in-out property <bool> smart-download-open: false;"),
        "smart-download-open 的默认值必须是 false"
    );
    // 进度复用音源状态行同一份读数，⛔ 不另拼一份。
    assert!(
        APP.contains("progress-text: root.sound-library-status;"),
        "进度文案必须复用音源管理状态行（两份口径会互相矛盾）"
    );
    for id in [
        "smart-download-dialog",
        "smart-download-confirm",
        "smart-download-cancel",
        "smart-download-enable",
    ] {
        assert!(
            DIALOG.contains(&format!("accessible-id: \"{id}\";")),
            "对话框缺少语义 id {id}（无障碍树与判据都靠它寻址）"
        );
    }
    assert!(
        DIALOG.contains("text: root.prompt;") && DIALOG.contains("text: item;"),
        "标题行与逐条清单都必须由宿主写的属性渲染（⛔ 前端自己拼文案）"
    );
}
