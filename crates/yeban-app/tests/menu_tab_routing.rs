//! T-FIX-2005499（审计 027）：主菜单「视图 → 路由图」必须真的切到底部路由页签。
//!
//! 红对照（修复前）：`crates/yeban-app/ui/app.slint:1993` 的菜单项发
//! `command-execute("tab-routing")`，但宿主 `on_command_execute` 只有
//! `tab-pianoroll / tab-mixer / tab-devices / tab-stacked` 四臂，`tab-routing`
//! 落入 `_` 兜底 → 只弹 `"[命令] tab-routing"` toast，`console-tab` 不动、
//! 下坞不展开。本测试在修复前于该断言处变红（`console_tab` 仍为 0 而非 4）。
//!
//! 判据口径：走**生产接线**（`wire_aether_actions` 注册的 `on_command_execute`，
//! ⛔ 不抄一份 `match cmd`，否则判据测的是判据自己）；读真实 UI 状态
//! （`show-lower-dock` 与 `console-tab`），不读界面上的假数字。
//! 另附一份源码钉测试，把 A-02/A-04/A-06~A-09 的文档与菜单文案钉住，防止回潮。
//!
//! ⚠ 本文件是 app 集成测试：本地 6 GB 节点按 AGENTS.md §5.8/§5.9 只跑
//! `cargo check --test` + `cargo clippy --test`，执行记 not_run、由 CI 裁决。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

fn build_rig() -> LivePort<yeban_app::ui::MainWindow> {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("投影必须能建");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("LivePort 必须成功装配 MainWindow");
    host::apply_view(port.ui(), &view, 1440.0, 0.0);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<menu-tab-routing>",
            "yeban-app",
            project.clone(),
            1_700_000_000_000,
        )
        .expect("撤销会话必须能打开"),
    ));
    let production = host::ProductionLoop::without_engine();
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        view_cell,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    port
}

#[test]
fn menu_tab_routing_switches_to_routing_dock_tab() {
    let port = build_rig();
    let ui = port.ui();

    assert_ne!(
        ui.get_console_tab(),
        4,
        "起点不得已在路由页：否则本判据测不到切换"
    );
    ui.invoke_command_execute("tab-routing".into());
    assert!(
        ui.get_show_lower_dock(),
        "tab-routing 必须展开底部控制台（与命令面板同 id 的分支一致）"
    );
    assert_eq!(
        ui.get_console_tab(),
        4,
        "tab-routing 必须切到路由页 tab=4，而不是落入兜底 toast"
    );

    // 对照臂：tab-mixer 仍切到混音台；再发一次 tab-routing 必须幂等地回到路由页。
    ui.invoke_command_execute("tab-mixer".into());
    assert_eq!(ui.get_console_tab(), 1, "tab-mixer 必须切到混音台");
    ui.invoke_command_execute("tab-routing".into());
    assert_eq!(ui.get_console_tab(), 4, "重复 tab-routing 必须仍在路由页");
}

// ---------- 源码钉：A-02 / A-04 / A-06~A-09 的文档与菜单文案 ----------

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn read(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读不到 {rel}（{path:?}）：{e}"))
}

#[test]
fn menu_shortcut_doc_pins_hold() {
    // A-02：规范不得再承诺 Delete/Backspace 能删音轨。
    let spec = read("docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md");
    assert!(
        spec.contains("删除选中的音符、选区或剪辑选区"),
        "规范 Delete 行必须是保守口径：只删音符/选区/剪辑选区"
    );
    assert!(
        !spec.contains("删除选中的音符、选区或音轨"),
        "规范不得再写 Delete/Backspace 可删音轨（实现无此臂）"
    );
    // A-04：ToggleBrowser 是 Cmd/Ctrl+Shift+B，不是 Alt+B。
    assert!(
        spec.contains("Cmd / Ctrl + Shift + B"),
        "规范浏览器行必须是 Cmd/Ctrl+Shift+B"
    );
    assert!(
        !spec.contains("Cmd / Ctrl + Alt + B"),
        "规范不得再写已过期的 Cmd/Ctrl+Alt+B"
    );

    // A-03：宿主必须有 tab-routing 臂（与四位兄弟同形）。
    let host = read("crates/yeban-app/src/host.rs");
    assert!(
        host.contains("\"tab-routing\" =>"),
        "host.rs 的 on_command_execute 必须有 tab-routing 臂"
    );
    assert!(
        host.contains("invoke_apply_dock_tab(\"routing\".into())"),
        "tab-routing 臂必须调 apply-dock-tab(\"routing\")"
    );

    // A-06~A-09：菜单文案必须带真实键位提示，且不得误读。
    let slint = read("crates/yeban-app/ui/app.slint");
    for title in [
        "归零至 001.01.000 (Enter)",
        "打开底部 设备机架 (F9)",
        "设备机架 (F9)",
        "设备堆叠 (Stacked) (F3)",
        "声像：当前轨归中",
    ] {
        assert!(
            slint.contains(&format!("@tr(\"{title}\")")),
            "菜单必须有文案 {title}"
        );
    }
    for stale in [
        "@tr(\"归零至 001.01.000\")",
        "@tr(\"打开底部 设备机架\")",
        "@tr(\"设备堆叠 (Stacked)\")",
        "@tr(\"声像：当前轨归中 (Pan C)\")",
    ] {
        assert!(!slint.contains(stale), "菜单不得残留旧文案 {stale}");
    }

    // A-01：九语 ch03/ch09 不得再把裸 Cmd/Ctrl+N 写成新建 MIDI 轨。
    for lang in ["zh", "en", "fr", "es", "pt-BR", "ja", "ko", "ru", "de"] {
        let ch03 = read(&format!(
            "docs/manual-latex/user-guide/{lang}/chapters/ch03-tracks-clips.tex"
        ));
        assert!(
            !ch03.contains("(Cmd/Ctrl+N)") && !ch03.contains("（Cmd/Ctrl+N）"),
            "{lang} ch03 不得再把裸 Cmd/Ctrl+N 写成新建 MIDI 轨"
        );
        let ch09 = read(&format!(
            "docs/manual-latex/user-guide/{lang}/chapters/ch09-shortcuts.tex"
        ));
        assert!(
            !ch09.contains("(Cmd/Ctrl+N)") && !ch09.contains("（Cmd/Ctrl+N）"),
            "{lang} ch09 不得再把裸 Cmd/Ctrl+N 写成新建 MIDI 轨"
        );
        assert!(
            ch09.contains("Cmd/Ctrl+Shift+N"),
            "{lang} ch09 必须写明新建 MIDI 轨是 Cmd/Ctrl+Shift+N"
        );
    }

    // A-05：两份顶层旧副本必须已删除（main.tex 只引 chapters 版）。
    assert!(
        !repo_root()
            .join("docs/manual-latex/user-guide/zh/ch01-quickstart.tex")
            .exists(),
        "zh 顶层旧副本 ch01-quickstart.tex 必须已删除"
    );
    assert!(
        !repo_root()
            .join("docs/manual-latex/user-guide/en/ch01-quickstart.tex")
            .exists(),
        "en 顶层旧副本 ch01-quickstart.tex 必须已删除"
    );

    // A-13：zh ch03 的 Cmd/Ctrl+D 必须是原位复制，不得称剪贴板“复制”。
    let zh_ch03 = read("docs/manual-latex/user-guide/zh/chapters/ch03-tracks-clips.tex");
    assert!(
        zh_ch03.contains("原位复制/Duplicate"),
        "zh ch03 的 Cmd/Ctrl+D 必须称原位复制/Duplicate"
    );
    assert!(
        !zh_ch03.contains("复制\\\\（Cmd/Ctrl+D）"),
        "zh ch03 不得再把 Cmd/Ctrl+D 写成剪贴板复制"
    );
}
