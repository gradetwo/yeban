//! T-FIX-735：应用内「打开工程」必须恢复归档的 `history.dag`，撤销栈跨越保存 → 重开。
//!
//! ## 缺陷
//!
//! 修前 `open_archive_runtime` 只从归档里取 `project` 与 `assets`，`history.dag`
//! 随归档一起 drop；`open_project_session` 一律用 `UndoSession::open` 从根提交
//! 新建会话 —— 于是保存后在应用内重开，撤销栈消失；同一份文件用 `--open` 冷启动
//! 却能继续撤销（启动装配走 `session_from_archive` 恢复图谱）。
//!
//! ## 四条判据（一条一个 `#[test]`，互不依赖）
//!
//! | # | 断言 | 红法（一变量回退） |
//! | - | ---- | ---------------- |
//! | ① | 合法 `history.dag` ⇒ 打开后 `undoable == 1`，真撤一步回到改名前 | 把
//!   `open_project_session` 改回 `UndoSession::open`（忽略 `history_dag`）⇒
//!   ① 红（`undoable == 0`） |
//! | ② | 非法 `history.dag` ⇒ 响亮报错（点名 `history.dag` + 启动路径同口径
//!   `拒绝猜一个空历史`），旧会话一位不动 | 同上 ⇒ ② 红（旧代码根本不解
//!   `history.dag`，打开直接成功） |
//! | ③ | 空 `history.dag` ⇒ 从根提交开始（新建 / 样本 / 旧容器，修前行为）| 同上 ⇒
//!   ③ 仍绿（按设计：空历史本来就是根提交） |
//! | ④ | 经 `open_archive_runtime`（应用内打开那条真路）打开后，撤销栈同样恢复
//!   且真能撤回去 | 同上 ⇒ ④ 红（`undoable == 0`） |
//!
//! ## 平台
//!
//! ①②③ 只用 `UndoPort`（不碰 Slint）；④ 用 Tier-1 无头平台（与
//! `tests/open_project_background_load.rs` 同款活窗口，`production: None` ⇒
//! 引擎换代那一步跳过）。`Tier1Window::install` 每线程一次，④ 独占一个线程。

use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UiAction, UndoPort, UndoSession, project_fingerprint};
use yeban_model::EntityId;
use yeban_model::YebanProjectV1;
use yeban_model::commit::encode_history_dag;
use yeban_model::container::ProjectArchive;
use yeban_model::ops::Op;
use yeban_model::samples::{default_project, filled_project};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::render::Tier1Window;

/// 撤销会话的"现在"（判据不需要墙钟，与同类判据同款常量）。
const NOW_MS: u64 = 1_700_000_000_000;

/// 一份"已保存"的夹具：一份带一次改名提交的端口 + 改名前后的工程状态 +
/// 保存会写出的 `history.dag`（`encode_history_dag(&graph)`，与保存那一腿同款）。
struct RenamedFixture {
    port: Rc<UndoPort>,
    track_id: EntityId,
    old_name: String,
    new_name: String,
    fingerprint_before_rename: String,
    project_after_rename: YebanProjectV1,
    history_dag: Vec<u8>,
}

fn renamed_port() -> RenamedFixture {
    let project = filled_project();
    let track_id = *project.tracks.keys().next().expect("filled 工程必须有轨道");
    let old_name = project.tracks[&track_id].name.clone();
    let new_name = format!("{old_name}·改");
    let fingerprint_before_rename = project_fingerprint(&project).expect("夹具工程指纹");
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<t-fix-735>", "yeban-app", project, NOW_MS).expect("撤销会话必须能打开"),
    ));
    port.commit_ops(
        NOW_MS,
        "test: rename track",
        vec![Op::SetTrackName {
            track_id,
            old_name: old_name.clone(),
            new_name: new_name.clone(),
        }],
    )
    .expect("改名提交必须成功");
    assert_eq!(
        port.project().tracks[&track_id].name,
        new_name,
        "夹具：改名提交必须真的改了轨道名"
    );
    let project_after_rename = port.project();
    let history_dag = encode_history_dag(&port.graph());
    RenamedFixture {
        port,
        track_id,
        old_name,
        new_name,
        fingerprint_before_rename,
        project_after_rename,
        history_dag,
    }
}

/// 判据 ①：保存 → 应用内打开 → 仍可撤销到保存前步骤。
#[test]
fn in_app_open_restores_the_saved_undo_stack() {
    let fx = renamed_port();
    // 「保存→应用内打开」：新会话从归档的 history.dag 恢复（不是从根提交重建）。
    fx.port
        .open_project_session(
            "open <t-fix-735>",
            fx.project_after_rename,
            Vec::new(),
            &fx.history_dag,
            NOW_MS,
        )
        .expect("合法 history.dag 必须能打开");
    let display = fx.port.display();
    assert_eq!(
        display.commit_count, 2,
        "图谱必须恢复：根提交 + 改名提交，实测 {}",
        display.commit_count
    );
    assert_eq!(
        display.undoable, 1,
        "恢复后必须还能撤销保存前的那一步，实测 {}",
        display.undoable
    );
    assert!(display.can_undo, "恢复后 Cmd+Z 必须有效");
    // 真的撤回去：轨道名与指纹都回到改名前 —— 撤销栈不是摆设。
    fx.port.perform(UiAction::Undo);
    assert_eq!(
        fx.port.project().tracks[&fx.track_id].name,
        fx.old_name,
        "撤销必须把轨道名改回去"
    );
    assert_eq!(
        fx.port.fingerprint().as_deref(),
        Some(fx.fingerprint_before_rename.as_str()),
        "撤销后指纹必须回到改名前"
    );
    assert_eq!(fx.port.display().undone, 1, "已撤销一步");
    assert!(fx.port.display().can_redo, "撤销后必须能重做");
}

/// 判据 ②：非法 `history.dag` 打开时响亮报错，不静默空历史；旧会话一位不动。
#[test]
fn in_app_open_with_invalid_history_dag_fails_loudly_and_keeps_the_old_session() {
    let fx = renamed_port();
    let fingerprint_before = fx.port.fingerprint().expect("指纹");
    let undoable_before = fx.port.display().undoable;
    assert_eq!(undoable_before, 1, "夹具：打开前必须有一条可撤销的提交");
    let err = fx
        .port
        .open_project_session(
            "open <t-fix-735>",
            fx.project_after_rename,
            Vec::new(),
            b"{not json",
            NOW_MS,
        )
        .expect_err("非法 history.dag 必须响亮报错，⛔ 不能静默降级成空历史");
    assert!(
        err.contains("history.dag"),
        "报错必须点名 history.dag，实测 {err}"
    );
    assert!(
        err.contains("拒绝猜一个空历史"),
        "报错必须用启动路径同口径，实测 {err}"
    );
    // 旧会话一位不动：工程、指纹、可撤销步数全不变（换会话发生在建会话成功之后）。
    assert_eq!(
        fx.port.fingerprint().as_deref(),
        Some(fingerprint_before.as_str()),
        "打开失败后旧会话的指纹必须一位不动"
    );
    assert_eq!(
        fx.port.display().undoable,
        undoable_before,
        "旧会话的可撤销步数必须一位不动"
    );
    assert!(fx.port.display().can_undo, "旧会话仍能撤销");
    assert_eq!(
        fx.port.project().tracks[&fx.track_id].name,
        fx.new_name,
        "旧会话的工程仍是改名后的那一份"
    );
}

/// 判据 ③：空 `history.dag` ⇒ 从根提交开始（新建 / 样本 / 旧容器，修前行为一位不动）。
#[test]
fn in_app_open_with_empty_history_starts_a_fresh_session() {
    let fx = renamed_port();
    fx.port
        .open_project_session(
            "open <t-fix-735>",
            fx.project_after_rename,
            Vec::new(),
            &[],
            NOW_MS,
        )
        .expect("空 history.dag 必须能打开（新建 / 样本 / 旧容器）");
    let display = fx.port.display();
    assert_eq!(display.commit_count, 1, "空历史 = 只有根提交");
    assert_eq!(display.undoable, 0, "空历史 = 从根提交开始，撤销栈为空");
    assert!(!display.can_undo, "空历史 = Cmd+Z 无效");
}

/// 判据 ④：经 `open_archive_runtime`（应用内打开那条真路）打开后，撤销栈同样恢复。
#[test]
fn in_app_open_archive_runtime_threads_history_into_the_session() {
    // Tier-1 无头平台：每个判据跑在自己的线程上，各装一次（与
    // tests/open_project_background_load.rs 同款）。
    let _tier1 = Tier1Window::install(Size::new(1440, 900)).expect("装 Tier-1 无头平台");
    let initial = default_project();
    let view = ViewState::from_project(&initial).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 1).expect("生产窗口构造入口");
    let fx = renamed_port();
    // 端口此刻是另一份工程（初始工程）；应用内打开把归档（改名后的工程 +
    // 它的 history.dag）换进来。`production: None` ⇒ 引擎换代那一步跳过，
    // 本判据只证「归档 → 会话」这一段；`after` 是空装配。
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<t-fix-735-archive>", "yeban-app", initial, NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let runtime = host::PortOpenProject {
        port: Rc::clone(&port),
        production: None,
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    };
    let archive = ProjectArchive {
        project: fx.project_after_rename,
        history_dag: fx.history_dag,
        proposals: None,
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    runtime
        .open_archive_runtime(&ui, "in-app-open", archive, None, None)
        .expect("应用内打开必须成功");
    // 归档的工程落进来（改名后的轨道名），且撤销栈恢复。
    assert_eq!(
        port.project().tracks[&fx.track_id].name,
        fx.new_name,
        "打开后工程必须是归档里改名后的那一份"
    );
    let display = port.display();
    assert_eq!(
        display.undoable, 1,
        "经 open_archive_runtime 打开后必须还能撤销保存前的那一步，实测 {}",
        display.undoable
    );
    assert!(display.can_undo, "恢复后 Cmd+Z 必须有效");
    port.perform(UiAction::Undo);
    assert_eq!(
        port.project().tracks[&fx.track_id].name,
        fx.old_name,
        "经应用内打开恢复的撤销栈必须真的能撤回去"
    );
}
