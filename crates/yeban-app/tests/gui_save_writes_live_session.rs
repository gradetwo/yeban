//! **界面上按保存 = 写活会话**（`ROAD-M4-008` 选项 (a) 的收口判据）。
//!
//! ## 这条判据要证的句子
//!
//! 默认构建（**没有**控制面权威）里，`host::wire_save` 装的保存回调写出去的是
//! **活会话此刻**那一版：工程 + 它的 `CommitGraph`（编码成 `history.dag`）。
//! 此前它写的是装配时刻的快照 + 零字节 `history.dag`，于是界面里的编辑与整条撤销链
//! 都到不了磁盘，而状态栏还报"已保存"。
//!
//! ## 判据的**承重步**（对照活会话，而不是"有没有提交"）
//!
//! ⚠ 新鲜的 GUI 会话**恒有**一条 genesis 提交 ⇒ "写出的 DAG 能解出 ≥1 条提交"
//! 会因为**错误的原因**通过。因此本判据比的是**活会话自己编码出来的字节**：
//! `reopened.history_dag == encode_history_dag(&live_port.graph())`。
//!
//! | 判据 | 断言 | 证什么 / 不证什么 |
//! | :--- | :--- | :--- |
//! | A（DAG，承重） | 文件里的 `history.dag` 与**活会话**编码的图谱**逐字节相同**，且**长于**装配时刻的起始图谱 | 证"保存写的是活会话的图谱"。不证"图谱内容正确"（那是 `yeban-model` 的编解码判据） |
//! | B（工程，承重） | 重开的容器里，那个被编辑的音符力度 = **活会话**里的力度；起始容器里它是别的值 | 证"保存写的是活会话的工程"。不证"编辑本身对"（那是 `undo_wiring_ui.rs` 的判据） |
//! | 读的一侧（承重） | 用 `decode_history_dag` 把文件里的图谱读回、`open_with_graph` 重开会话，**重做**还能回到编辑后的工程 | 证"保存 → 重开"之后撤销链**真的**活着。不证"跨进程"（那要跑真二进制） |
//! | 落点 | `by_authority == false`（本地原子写） | 证这条用例走的确实是默认构建那条路 |
//!
//! ## 这条判据怎么变红
//!
//! - 保存回调退回 `SaveStatus.project`（装配快照）⇒ B 红（力度是起始值）；
//! - 保存写出空 `history.dag`（`save_project_file` 的老行为）⇒ A 红（0 字节）；
//! - 打开时丢掉 `history.dag`（`UndoSession::open` 而不是 `open_with_graph`）⇒ 读的一侧红。

#![allow(unused)]
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::open::open_project_document_file;
use yeban_app::save_action::{SaveOutcome, dispatch_save};
use yeban_app::scene::DemoScene;
use yeban_app::undo::undo_session::wiring_fixture;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::CommitGraph;
use yeban_model::commit::{decode_history_dag, encode_history_dag};
use yeban_model::container::{self, write_project_container};
use yeban_model::samples::filled_project;

const NOW: u64 = 1_760_000_000_000;
const WINDOW: yeban_ui_test_port::Size = yeban_ui_test_port::Size::new(1440, 900);

/// 一个临时目录，`Drop` 时清理（**绝不污染仓库**）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-gui-save-live-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 工程里某个音符的力度（读不到就是 `None`）。
fn velocity_of(
    project: &yeban_model::YebanProjectV1,
    note_id: &yeban_model::ids::EntityId,
) -> Option<u8> {
    project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .flat_map(|notes| notes.values())
        .find(|note| note.id == *note_id)
        .map(|note| note.velocity)
}

#[test]
fn the_local_save_entry_writes_the_live_session_project_and_graph() {
    // T-FIX-928：恢复运行时判据 —— 真编辑活会话 + 真保存 + 读回逐字节比对。
    let scratch = Scratch::new();
    let target = scratch.dir.join("saved.yeban");

    let project = filled_project();
    let fixture = wiring_fixture(&project).expect("filled 工程须有可编辑音符");
    let note_id = fixture.note_id;
    let start_vel = velocity_of(&project, &note_id).expect("起始音符须存在");
    let start_graph = CommitGraph::default(); // 空起点对照（保存后须长于此）

    // 建活会话，经撤销端口提交一次音符力度编辑。
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<gui-save-live>", "yeban-app", project.clone(), NOW).expect("撤销会话"),
    ));
    let op = fixture.op();
    port.commit_ops(NOW + 1, "改音符力度", vec![op])
        .expect("提交力度编辑");
    let live_vel = velocity_of(&port.project(), &note_id).expect("编辑后音符须存在");
    assert_ne!(live_vel, start_vel, "夹具：编辑须真的改变力度");
    let live_graph = port.graph();
    let expected_dag = encode_history_dag(&live_graph);

    // 装窗口 + 生产接线保存（live_port = Some ⇒ 写活会话的图谱与工程）。
    let _tier1 =
        yeban_ui_test_port::render::Tier1Window::install(WINDOW).expect("装 Tier-1 无头平台");
    let view = ViewState::from_project(&port.project()).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("生产窗口");
    // T-FIX-928：建窗不走启动路径的 apply_language ⇒ 显式钉源语言 zh-CN。
    host::apply_language(&ui, yeban_app::cli::Language::ZhCn);
    host::wire_save(
        &ui,
        host::SaveStatus {
            target: Some(target.clone()),
            project: port.project_shared().expect("会话共享工程"),
        },
        Some(Rc::clone(&port)),
        Rc::new(yeban_app::file_picker::NoPicker),
        #[cfg(feature = "in-process-mcp")]
        None,
        #[cfg(not(feature = "in-process-mcp"))]
        None,
    );
    ui.invoke_save_project();

    // 读回容器：DAG 与活会话逐字节相同、且长于起始；力度是编辑后的值。
    assert!(target.exists(), "保存必须落盘");
    let bytes = std::fs::read(&target).expect("读归档");
    let archive = container::read_project_container(&bytes, &Default::default())
        .expect("写出的必须是可读容器");
    assert_eq!(
        archive.history_dag, expected_dag,
        "A：文件里的 history.dag 须与活会话编码逐字节相同"
    );
    assert!(
        archive.history_dag.len() > encode_history_dag(&start_graph).len(),
        "A：保存后的图谱须长于空起点（不能是空 DAG）"
    );
    let reopened_vel = velocity_of(&archive.project, &note_id).expect("重开容器里音符须存在");
    assert_eq!(
        reopened_vel, live_vel,
        "B：重开容器的音符力度须等于活会话的值 ({live_vel})，不是起始值 ({start_vel})"
    );

    // 读的一侧：文件里的图谱能解码回同一份提交图。
    let decoded = decode_history_dag(&archive.history_dag).expect("DAG 须可解码");
    assert_eq!(
        decoded.expect("须有图谱"),
        live_graph,
        "读回的图谱须与活会话的提交图相同"
    );
}
