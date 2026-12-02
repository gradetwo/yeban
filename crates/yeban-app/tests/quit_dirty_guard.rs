//! T-FIX-208 判据：退出 / 关窗前的「未保存改动」保护（数据丢失级）。
//!
//! ⚠ T-FIX-526：上面若干 `#[test]` 是 `include_str!` 源码文本判据 + 纯逻辑单测，
//! ⛔ 不冒充行为覆盖。真接线由文件末尾的
//! [`after_a_runtime_project_switch_the_quit_guard_readout_matches_the_savepoint`]
//! 用真 `UndoPort` + 真换工程路径覆盖（含红对照）。
//!
//! 修前：app-quit 与窗口关闭都直接 `quit_event_loop()` / 关窗，全仓无工程脏标记，
//!       单次误按即可丢掉全部未保存编辑。
//!
//! 本文件钉住五件事，每条都是「修前必红」：
//! | # | 判据 | 修前为什么红 |
//! | :-- | :--- | :--- |
//! | 1 | `dirty_guard` 纯逻辑模块 + 单测存在 | 模块不存在 |
//! | 2 | 保存成功（Saved 分支）才 `mark_saved` | 保存点从不被记录 |
//! | 3 | app-quit 臂先判 `current_is_dirty`，dirty 弹三选 | 直接 hide + quit |
//! | 4 | Windows 三选 overlay 用 quit-confirm-open + 三 callback | 属性 / callback 都不存在 |
//! | 5 | 产品装配调 `wire_quit_guard` + 窗口 close 拦截 | 无装配 |
//!
//! ⚠ 纯 `include_str!` 判据 + 纯逻辑单测（本机不编 Slint 全量）；
//!   head 比对的行为由 `dirty_guard.rs` 的 7 个单测真跑覆盖。
#![allow(unused)]

const HOST: &str = include_str!("../src/host.rs");
const MAIN: &str = include_str!("../src/main.rs");
const LIB: &str = include_str!("../src/lib.rs");
const APP: &str = include_str!("../ui/app.slint");
const GUARD: &str = include_str!("../src/dirty_guard.rs");
/// T-FIX-2003127：共享确认按钮组件（按钮几何的唯一事实源）。
const CONFIRM_BUTTON: &str = include_str!("../ui/dialogs/confirm_dialog_button.slint");

/// 截到 `limit` 字节以内、且不切断 UTF-8 字符的切片（中文多字节安全）。
fn head_slice(s: &str, limit: usize) -> &str {
    let mut end = s.len().min(limit);
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// ① 纯逻辑模块存在、被 lib 声明、含 head 比对与保存点记账。
#[test]
fn dirty_guard_module_exists_and_is_declared() {
    assert!(
        LIB.contains("pub mod dirty_guard;"),
        "lib.rs 未声明 dirty_guard 模块"
    );
    assert!(
        GUARD.contains("pub struct SavedHead"),
        "缺 SavedHead 保存点结构"
    );
    assert!(
        GUARD.contains("pub fn mark_saved"),
        "缺 mark_saved 记账入口"
    );
    assert!(
        GUARD.contains("pub fn current_is_dirty"),
        "缺 current_is_dirty 判定"
    );
    assert!(
        GUARD.contains("current != *self.0.borrow()"),
        "脏判定必须走 head 指针比对（不是另设 dirty 布尔）"
    );
    // 行为单测真跑（撤销回保存点不脏 / 失败保存不挪点等）。
    assert!(
        GUARD.contains("fn undo_back_to_saved_point_is_clean"),
        "缺撤销回保存点的判据"
    );
    assert!(
        GUARD.contains("fn failed_save_does_not_move_the_point"),
        "缺失败保存的判据"
    );
}

/// ② 保存成功才记账 —— 失败 / 取消绝不动保存点。
#[test]
fn saved_head_is_marked_only_on_save_success() {
    let anchor = "if let crate::save_action::SaveOutcome::Saved { path, .. } = &outcome {";
    assert!(HOST.contains(anchor), "保存回调缺「仅 Saved 分支」的门槛");
    let after = HOST.split_once(anchor).expect("缺 Saved 门槛").1;
    // 窗口 = 整个 Saved 分支体（到分支收尾的 `}` + 回调收尾 `});`）：
    // 分支内注释与记账行数会随合入增长，固定字节窗会把真记账切出去。
    let branch_end = after.find("\n        }\n    });").unwrap_or(after.len());
    let window = &after[..branch_end];
    assert!(
        window.contains("crate::dirty_guard::mark_saved("),
        "Saved 分支未 mark_saved：保存成功没有前移保存点"
    );
}

/// ③ app-quit 臂先判脏：dirty 弹三选，干净才走原出口（且保留 quit_event_loop）。
#[test]
fn app_quit_interposes_dirty_check() {
    let arm = HOST
        .split_once(r#""app-quit" =>"#)
        .expect("缺 app-quit 分派臂")
        .1;
    let arm = head_slice(arm, arm.find("other =>").unwrap_or(arm.len()).min(800));
    assert!(
        arm.contains("crate::dirty_guard::current_is_dirty("),
        "app-quit 未判脏：仍能一键丢掉未保存改动"
    );
    assert!(
        arm.contains("set_quit_confirm_open(true)"),
        "dirty 时未弹三选框"
    );
    assert!(
        HOST.contains("slint::quit_event_loop()"),
        "干净路径仍必须走 quit_event_loop（既有出口判据，全局口径）"
    );
}

/// ④ Slint 侧三选框：属性 + 三 callback + overlay 三按钮。
#[test]
fn slint_has_quit_confirm_triple_choice() {
    assert!(
        APP.contains("in-out property <bool> quit-confirm-open"),
        "缺 quit-confirm-open 属性"
    );
    assert!(
        APP.contains("callback quit-save-and-exit()"),
        "缺「保存并退出」callback"
    );
    assert!(
        APP.contains("callback quit-discard-and-exit()"),
        "缺「直接退出」callback"
    );
    assert!(APP.contains("callback quit-cancel()"), "缺「取消」callback");
    // overlay 三按钮各自发一个 callback。
    assert!(
        APP.contains("root.quit-save-and-exit()"),
        "overlay 无保存并退出按钮"
    );
    assert!(
        APP.contains("root.quit-discard-and-exit()"),
        "overlay 无直接退出按钮"
    );
    assert!(APP.contains("root.quit-cancel()"), "overlay 无取消按钮");
    // Esc = 取消，优先级最高。
    let esc = APP
        .split_once("if (event.text == Key.Escape)")
        .expect("缺 Esc 处理")
        .1;
    let esc = head_slice(
        esc,
        esc.find("startup-chooser-open")
            .unwrap_or(esc.len())
            .min(400),
    );
    assert!(esc.contains("root.quit-cancel()"), "Esc 未取消退出三选");
}

/// ⑤ 产品装配 + 窗口关闭拦截 + 线程槽安装。
#[test]
fn product_assembly_wires_quit_guard() {
    assert!(
        HOST.contains("pub fn wire_quit_guard"),
        "缺 wire_quit_guard 装配函数"
    );
    assert!(
        MAIN.contains("host::wire_quit_guard(&ui, &undo_port)"),
        "main.rs 未装配退出保护"
    );
    assert!(
        HOST.contains("crate::dirty_guard::install("),
        "未安装保存点线程槽（app-quit / 保存记账无法共享真源）"
    );
    assert!(
        HOST.contains("on_close_requested("),
        "窗口关闭按钮未拦截（只挡了菜单退出）"
    );
    assert!(
        HOST.contains("slint::CloseRequestResponse::KeepWindowShown"),
        "dirty 关窗未保持窗口（会丢改动）"
    );
    // 初值 = 装配那一刻的 head（从文件打开的工程不误弹）。
    assert!(
        HOST.contains("saved.mark_saved(port.display().head)"),
        "保存点初值未设为当前 head（启动瞬间会误弹）"
    );
}

/// T-FIX-2003127 红/绿判据：三选对话框的按钮尺寸走**共享布局**。
///
/// 修前（红）：两处三选各写三颗 `Rectangle { min-height: 38px; }`，没有 `width`，
/// 被 `HorizontalLayout` 等分拉宽，整份 `VerticalLayout` 又把余高派给按钮行 ⇒
/// 按钮又宽又高、主次比例失调、两处各一套。修后（绿）：两处都消费同一个
/// `ConfirmDialogButton`（同高、按文案定宽、右对齐、间距走令牌），内联
/// `min-height: 38px` 从两处按钮行消失。
#[test]
fn confirm_dialog_buttons_use_one_shared_standard_layout() {
    // ① 共享组件存在、被 app.slint 导入且被两处三选共消费（2 处 × 3 颗 = 6）。
    assert!(
        APP.contains("import { ConfirmDialogButton } from \"dialogs/confirm_dialog_button.slint\""),
        "app.slint 未导入共享确认按钮组件"
    );
    let uses = APP.match_indices("ConfirmDialogButton {").count();
    assert!(
        uses >= 6,
        "两处三选的六颗按钮必须都走共享组件，实得 {uses} 处"
    );

    // ② 两处按钮行各自落在共享组件上，且不再有写死的 38px 按钮（修前红点）。
    for (marker, label) in [
        ("if root.quit-confirm-open", "退出三选"),
        ("if root.new-project-confirm-open", "新建三选"),
    ] {
        let block = APP
            .split_once(marker)
            .unwrap_or_else(|| panic!("缺 {label} 对话框"))
            .1;
        let block = head_slice(block, block.find("\n        }\n").unwrap_or(block.len()));
        assert!(
            block.contains("ConfirmDialogButton {"),
            "{label} 未用共享按钮组件"
        );
        assert!(
            !block.contains("min-height: 38px"),
            "{label} 仍写死 38px 最小高度（按钮被拉伸的根源）"
        );
        assert!(
            block.contains("horizontal-stretch: 1;"),
            "{label} 缺右对齐 spacer：按钮会被 HorizontalLayout 等分拉宽"
        );
        assert!(
            block.contains("spacing: Tokens.space-4;"),
            "{label} 按钮间距未走设计令牌"
        );
        assert!(
            block.contains("width: 520px;") && block.contains("height: 148px;"),
            "{label} 对话框未收紧（修前是 460x210，按钮被余高拉高）"
        );
    }

    // ③ 共享组件自身：同高定宽、文字自适应、不裁切、两主题同一份。
    assert!(
        CONFIRM_BUTTON.contains("height: 32px;"),
        "按钮高度必须固定为标准 32px，不能靠 min-height + 拉伸"
    );
    assert!(
        CONFIRM_BUTTON.contains("preferred-width: max(84px, caption.preferred-width + 24px)"),
        "按钮宽度必须按文案 + 标准内边距自适应"
    );
    assert!(
        CONFIRM_BUTTON.contains("horizontal-stretch: 0;"),
        "按钮不得被 HorizontalLayout 等分拉宽"
    );
    assert!(
        CONFIRM_BUTTON.contains("wrap: word-wrap;") && !CONFIRM_BUTTON.contains("overflow: elide;"),
        "九语长译文必须折行，不许省略号裁切"
    );
    assert!(
        CONFIRM_BUTTON.contains("primary ? 12px : 0px"),
        "主按钮只允许略宽一档（12px），不得夸张"
    );
    for token in [
        "Tokens.gold-bright",
        "Tokens.light-ink-0",
        "Tokens.bg-void",
        "Tokens.radius-sm",
        "Tokens.ink-1",
    ] {
        assert!(
            CONFIRM_BUTTON.contains(token),
            "按钮配色/圆角必须走 Tokens（两主题同一份），缺 {token}"
        );
    }
}

// ============================================================================
// T-FIX-526 ③ 真接线判据：运行期换工程后，退出守卫的脏读数与保存点一致。
#[test]
fn after_a_runtime_project_switch_the_quit_guard_readout_matches_the_savepoint() {
    use std::rc::Rc;

    use slint::ComponentHandle;
    use yeban_app::bridge::ViewState;
    use yeban_app::dirty_guard;
    use yeban_app::host;
    use yeban_app::scene::DemoScene;
    use yeban_app::undo::undo_session::wiring_fixture;
    use yeban_app::undo::{UiAction, UndoPort, UndoSession};
    use yeban_model::Op;
    use yeban_model::container::ProjectArchive;
    use yeban_ui_test_port::Size;
    use yeban_ui_test_port::render::Tier1Window;

    const NOW: u64 = 1_760_000_000_000;
    fn archive(project: yeban_model::YebanProjectV1) -> ProjectArchive {
        ProjectArchive {
            project,
            history_dag: Vec::new(),
            proposals: None,
            assets: Vec::new(),
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        }
    }

    let tier1 = Tier1Window::install(Size::new(1440, 900)).expect("Tier-1 平台");
    let mut project_a = yeban_model::samples::filled_project();
    let a_bpm = project_a.bpm;
    let a_fp = yeban_app::undo::project_fingerprint(&project_a).expect("A 指纹");
    let view = ViewState::from_project(&project_a).expect("投影 A");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 1).expect("窗口");
    tier1.resize(Size::new(1440, 900)).expect("resize");
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<t526-a>", "yeban-app", project_a, NOW).expect("会话 A"),
    ));
    host::wire_quit_guard(&ui, &port);

    let opener = host::PortOpenProject {
        port: Rc::clone(&port),
        production: None,
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    };
    let mut project_b = yeban_model::samples::filled_project();
    project_b.bpm = a_bpm + 13.0;
    opener
        .open_archive_runtime(&ui, "<t526-b>", archive(project_b), None, None)
        .expect("运行中换工程 B");
    let b_fp = port.fingerprint().expect("B 干净态指纹");
    assert_ne!(b_fp, a_fp, "A/B 内容必须不同，否则红对照失去判别力");

    dirty_guard::set_current_fingerprint(port.fingerprint());
    assert!(
        !dirty_guard::current_is_dirty(port.display().head),
        "换工程后不编辑 ⇒ 退出守卫必须放行"
    );

    let fixture = wiring_fixture(&port.project()).expect("B 夹具");
    let cur = port.project().clip_pool[&fixture.clip_id]
        .content
        .notes()
        .and_then(|n| n.get(&fixture.note_id))
        .expect("音符")
        .velocity;
    port.commit_ops(
        NOW + 1,
        "t526 B 编辑",
        vec![Op::ModifyNoteVelocity {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note_id: fixture.note_id,
            old_vel: cur,
            new_vel: cur.wrapping_add(23).max(1),
        }],
    )
    .expect("提交 B 编辑");
    assert_ne!(port.fingerprint().as_deref(), Some(b_fp.as_str()));
    dirty_guard::set_current_fingerprint(port.fingerprint());
    assert!(
        dirty_guard::current_is_dirty(port.display().head),
        "换工程后编辑 ⇒ 退出守卫必须报脏"
    );

    port.perform(UiAction::Undo);
    assert_eq!(port.fingerprint().as_deref(), Some(b_fp.as_str()));
    dirty_guard::set_current_fingerprint(port.fingerprint());
    assert!(
        !dirty_guard::current_is_dirty(port.display().head),
        "撤销回换工程后的保存点 ⇒ 退出守卫必须放行"
    );
}
