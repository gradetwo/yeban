//! T-FIX-2005299：会话顶栏时间码与分支名必须是真实值（不是 `scene.rs` 的占位常量）。
//!
//! ## 判据
//! 1. 重开一个保存时活跃分支为匿名分支的工程 ⇒ 顶栏分支名就是那条匿名分支，⛔ 不是 `main`。
//! 2. 没有撤销会话的装配 ⇒ 顶栏分支名响亮显示"无分支"，⛔ 不显示占位 `main`。
//! 3. 播放推进时顶栏时间码跟着走带走：tick 0 ⇒ `001.01.000`；3840 ticks（4/4 第二小节）
//!    ⇒ `002.01.000`；分支名不受走带影响。
//!
//! ## 边界（不许当成已证）
//! - 顶栏时间码在 tick 0 的值与旧占位字面量逐字相同（任何拍号下 tick 0 都是 `001.01.000`），
//!   因此判据 3 的红绿不在初值，而在"跟走带走"与 MCP 的 `session.timecode`（见
//!   `yeban-mcp` 侧判据）；这里钉住的是初值确实由工程拍号网格算出、且播放中变化。
//! - 本文件不跑事件循环：心跳同步（`main.rs`）由 `apply_branch_name` 的单测与
//!   `refresh_undo` 路径覆盖；这里覆盖装配初值与 `apply_transport`。

use std::rc::Rc;

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use yeban_app::bridge::demo_project;
use yeban_app::host;
use yeban_app::undo::{CommitRequest, UndoPort, UndoSession};
use yeban_engine::transport::{TransportReading, TransportState};
use yeban_model::{Op, OpOrigin};

const NOW_MS: u64 = 1_796_000_000_000;

/// 撤销一次再提交，派生一条匿名分支；经"保存 → 重开"回到保存时的活跃分支。
fn reopened_session_on_anonymous_branch() -> (UndoSession, String) {
    let project = demo_project();
    let mut session =
        UndoSession::open("<t2005299>", "yeban-app", project.clone(), NOW_MS).expect("打开");
    let start_bpm = session.project().bpm;
    session
        .commit(CommitRequest {
            now_ms: NOW_MS + 1,
            origin: OpOrigin::UserUi,
            message: "A".to_owned(),
            ops: vec![Op::SetTempo {
                old_bpm: start_bpm,
                new_bpm: 100.0,
            }],
        })
        .expect("提交 A");
    session.undo_steps(1).expect("撤销 A");
    // 撤销 A 之后文档回到起手 bpm，提交 B 的 old 必须是起手值（与 reopen 夹具同款顺序：
    // A → 撤销 A → 提交 B ⇒ 派生匿名分支）。
    session
        .commit(CommitRequest {
            now_ms: NOW_MS + 2,
            origin: OpOrigin::UserUi,
            message: "B".to_owned(),
            ops: vec![Op::SetTempo {
                old_bpm: start_bpm,
                new_bpm: 90.0,
            }],
        })
        .expect("提交 B");
    let branch = session.state().branch().to_owned();
    assert_ne!(branch, "main", "撤销后提交必须派生匿名分支（夹具前提）");
    // 保存 = 真实字节；重开 = 先 decode 再 open_with_graph（与 app 的 session_from_archive 同路）。
    let dag = yeban_model::encode_history_dag(session.graph());
    let saved_project = (*session.project()).clone();
    let graph = yeban_model::decode_history_dag(&dag)
        .expect("history.dag 必须能解码")
        .expect("非空图谱");
    let reopened =
        UndoSession::open_with_graph("<reopen>", "yeban-app", saved_project, graph, NOW_MS + 10)
            .expect("必须能重开");
    assert_eq!(
        reopened.state().branch(),
        branch,
        "重开必须回到保存时的活跃分支，而不是 main"
    );
    (reopened, branch)
}

/// 判据 1：重开到匿名分支的工程，顶栏分支名就是那条匿名分支。
#[test]
fn topbar_shows_the_reopened_active_branch_not_main() {
    let (reopened, branch) = reopened_session_on_anonymous_branch();
    let project = (*reopened.project()).clone();
    let undo = Rc::new(UndoPort::new(reopened));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            undo: Some(Rc::clone(&undo)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("活窗口");
    assert_eq!(
        live.scene.branch_name, branch,
        "装配进窗口的外壳场景必须带真实分支名"
    );
    assert_eq!(
        live.ui().get_branch_name().as_str(),
        branch,
        "顶栏分支名必须与工程状态一致（重开后的活跃分支），⛔ 不是占位 main"
    );
    assert_eq!(
        live.ui().get_timecode().as_str(),
        "001.01.000",
        "tick 0 的顶栏时间码是工程拍号网格算出的 001.01.000"
    );
}

/// 判据 3：播放推进时顶栏时间码跟着走带走，分支名不受走带影响。
#[test]
fn topbar_timecode_follows_transport_position() {
    let (reopened, branch) = reopened_session_on_anonymous_branch();
    let project = (*reopened.project()).clone();
    let undo = Rc::new(UndoPort::new(reopened));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            undo: Some(Rc::clone(&undo)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("活窗口");
    let reading = TransportReading {
        state: TransportState::Playing,
        position_ticks: 3840,
        ..TransportReading::cold()
    };
    host::apply_transport(live.ui(), reading);
    assert_eq!(
        live.ui().get_timecode().as_str(),
        "002.01.000",
        "播放到 3840 ticks（4/4 第二小节起点），顶栏时间码必须跟着走"
    );
    assert_eq!(
        live.ui().get_branch_name().as_str(),
        branch,
        "走带推进不许改分支名"
    );
}

/// 判据 2：没有撤销会话的装配，顶栏分支名响亮显示"无分支"。
#[test]
fn topbar_without_a_session_shows_no_branch_loudly() {
    let project = demo_project();
    let live = build_live_ui_with(&project, &LiveWiringOptions::default()).expect("活窗口");
    assert_eq!(
        live.scene.branch_name, "无分支",
        "没有会话就没有分支：外壳场景不许写占位 main"
    );
    assert_eq!(
        live.ui().get_branch_name().as_str(),
        "无分支",
        "无分支时顶栏必须响亮显示无分支，⛔ 不显示占位假值"
    );
    assert_eq!(
        live.ui().get_timecode().as_str(),
        "001.01.000",
        "tick 0 的顶栏时间码是工程拍号网格算出的 001.01.000"
    );
}
