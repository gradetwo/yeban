//! **节拍器音量控件真的写进文档并落盘** —— T-FIX-2005099 端到端判据。
//!
//! 本文件证三件事：
//!
//! 1. 活窗口的 `set-metronome-volume` 回调改的是**权威文档**的
//!    `transport.metronome_volume`（不是第二个界面状态），且只留**一条**撤销记录；
//! 2. 0%（合法静音档）不是"缺省"：保存 → 重开后仍是 0，不会被 serde 缺省吞成 100；
//! 3. 越界目标值在宿主夹到 `0..=100`，⛔ 不写坏字段。
//!
//! 播放电平本身（0% 静音 / 50% 峰值减半）由 `yeban-engine` 的
//! `volume_scales_the_click_level_and_is_clamped` 判据逐样值证明；本文件不重复渲染音频。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
// 只用到 `live_surface.rs` 的一部分 ⇒ 其余项在本测试目标里是 dead_code，
// `-D warnings` 会判红（与既有 UI 判据同一处理）。
#[allow(dead_code)]
mod live;

use std::rc::Rc;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use yeban_app::open::{ProjectOpenOptions, open_project_archive_file};
use yeban_app::save::save_archive_file;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::container::ProjectArchive;
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;

fn assemble() -> (live::LiveUi, Rc<UndoPort>) {
    let project = yeban_model::samples::filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<metronome-volume-2005099>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开会话"),
    ));
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    (ui, port)
}

fn live_project(port: &UndoPort) -> yeban_model::YebanProjectV1 {
    port.try_project()
        .expect("端口必须有一份权威工程（没有 ⇒ 前提不成立）")
}

#[test]
fn metronome_volume_control_writes_the_document_and_survives_save_reopen() {
    let (ui, port) = assemble();
    let window = slint::ComponentHandle::clone_strong(ui.ui());

    // ① 装配初值：文档与界面镜面都是 100（旧工程缺省满音量）。
    assert_eq!(
        live_project(&port).transport.metronome_volume,
        100,
        "夹具的文档初值"
    );
    assert_eq!(window.get_metronome_volume(), 100, "装配期镜面初值");

    // ② 降到 40 ⇒ 文档真的改，镜面立刻跟，撤销步数只 +1。
    let undoable = port.display().undoable;
    window.invoke_set_metronome_volume(40);
    assert_eq!(
        live_project(&port).transport.metronome_volume,
        40,
        "回调必须写进权威文档（不是只改界面）"
    );
    assert_eq!(window.get_metronome_volume(), 40, "镜面必须立刻跟文档");
    assert_eq!(
        port.display().undoable,
        undoable + 1,
        "一次音量调整必须只留一条撤销记录"
    );

    // ③ 0% 是合法档位：再降一次，文档为 0（⛔ 不被当成缺省吞回 100）。
    window.invoke_set_metronome_volume(0);
    assert_eq!(
        live_project(&port).transport.metronome_volume,
        0,
        "0% 必须能写进文档"
    );
    assert_eq!(window.get_metronome_volume(), 0, "镜面必须显示 0%");

    // ④ 越界值在宿主夹紧：105 ⇒ 100，⛔ 不写 105。
    window.invoke_set_metronome_volume(105);
    assert_eq!(
        live_project(&port).transport.metronome_volume,
        100,
        "越界值必须夹到上限 100"
    );

    // ⑤ 落盘：把当前文档存成容器，再用公开打开入口读回；0% 档也要原样回来。
    window.invoke_set_metronome_volume(0);
    let project = live_project(&port);
    let path = std::env::temp_dir().join(format!(
        "yeban-metronome-volume-{}-{}.yeban",
        std::process::id(),
        NOW_MS
    ));
    let archive = ProjectArchive {
        project: project.clone(),
        history_dag: b"t2005099-history".to_vec(),
        proposals: None,
        assets: yeban_model::samples::filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    let report = save_archive_file(&archive, &path).expect("公开保存入口必须成功");
    assert!(report.bytes > 0, "保存必须真的写出字节");
    let opened = open_project_archive_file(&path, &ProjectOpenOptions::default())
        .expect("公开打开入口必须读回刚保存的工程");
    assert_eq!(
        opened.project.transport.metronome_volume, 0,
        "0% 音量必须落盘并在重开后原样回来"
    );
    assert_eq!(
        opened.project.transport.metronome_enabled, project.transport.metronome_enabled,
        "兄弟字段 metronome_enabled 必须逐值不变"
    );
    assert_eq!(
        opened.project.transport.count_in_bars, project.transport.count_in_bars,
        "兄弟字段 count_in_bars 必须逐值不变"
    );
    let _ = std::fs::remove_file(&path);
}
