//! 判据（T-FIX-2004992）：**导出 MIDI** 走原生保存面板，且与「另存为」同一口径。
//!
//! ## 简报说法与尖端的出入（如实登记）
//!
//! 简报称「顶栏 MID 按钮现在立即写固定名 `ui-export.mid`，第二次同名导出被拒且无
//! 路径选择器」—— 在基线 `b16450562` 上**不成立**：T-FIX-2002236（`ce3aed03`，
//! 2026-12-01，已在尖端）早已让 `on_export_midi` 在有对话框的装配上弹原生保存框
//! （可改名、可换目录、取消不落盘、目标已存在问一次覆盖确认、成功回执带实际路径）。
//! 本单真正缺的那一格是**默认名**：2002236 的建议名是 `<工程标题>-<UTC 时间戳>.mid`，
//! 不是简报验收要的「默认文件名为工程名」。本文件钉的就是验收的四种情形：
//!
//! | 臂 | 情形 | 断言 |
//! | :--- | :--- | :--- |
//! | 1 | 默认名 | 保存框收到的建议名 = 净化后的工程标题 + `.mid`（⛔ 不带时间戳）；改名后文件落在改名处 |
//! | 2 | 目标已存在 + 确认覆盖 | 问一次覆盖确认，文件被新内容覆盖 |
//! | 3 | 目标已存在 + 拒绝覆盖 | 问一次覆盖确认，旧文件一位不动，导出失败 |
//! | 4 | 取消 | 保存框被问了一次，盘上一位不写 |
//!
//! ## 终局回执在 Tier-1 里看不到（如实登记）
//!
//! `outcome=ok` / `outcome=error` 的终局回执只在工作线程的
//! `upgrade_in_event_loop` 回写里落地；Tier-1 平台没有 `new_event_loop_proxy`，
//! 那次回写恒返回 `Err`（`tests/export_menu_repro_167.rs` 文件头同款登记），
//! 因此活窗口的 `module-status` 永远停在同步写下的**在途回执**
//! （`outcome=in-progress:stage=serializing:path=…`）。本文件据此断言**能观测的**：
//! 落盘文件本身（四臂的真正证据）＋ 在途回执里 `path=` 是本次选中的实际路径；
//! 「成功回执写明实际路径」那一格改在纯函数层钉 ——
//! `host::midi_export_filename_tests::success_receipt_names_the_actual_path`
//!（`midi_export_receipt_fields` 的 `path=` 取落盘报告的真实路径）。
//! ⛔ 不把"在途回执"读成"终局回执"来冒充 outcome 断言通过。
//!
//! ## 判定量（每个数字都有单位）
//!
//! | 量 | 对象 | 单位 |
//! | :--- | :--- | :--- |
//! | 建议文件名 | `ScriptedPicker` 记下的最近一次 `save` 请求 | 逐字字符串 |
//! | 落盘字节 | 目标 `.mid` 的长度 / 前 4 字节 | 字节 / `MThd` 魔数 |
//! | 覆盖确认次数 | `ScriptedPicker::overwrite_call_count` | 次数 |
//! | 哨兵字节 | 预置旧文件的原文 | 逐字节比对 |
//!
//! ## 装配与 167 复现同序
//!
//! 先接模块入口（`wire_module_actions_with`，每臂换一个脚本选择器），最后
//! `wire_aether_actions` 用 `on_*` 覆盖语义接管；菜单入口用
//! `command-execute("export-midi")` 触发（与 `tests/export_menu_repro_167.rs` 同款）。
//! 工作线程的落盘用 `host::wait_for_pending_export` join 后再断言；回执是
//! `upgrade_in_event_loop` 的回写，有界轮询等它落地（⛔ 无 sleep 定时通过）。
//!
//! ## 平台约束：本文件只有一个 `#[test]`
//!
//! `slint::platform::set_platform` 是**线程局部**的，`Tier1Window::install` 每线程只能成功
//! 一次（第二次 `AlreadySet`）⇒ 同款用法见 `tests/export_menu_repro_167.rs`。

mod common;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use common::ScriptedPicker;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::host::{ModulePaths, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_700_000_000_000;

/// 示例工程的标题（`yeban_model::samples::filled_project` 的逐字标题）——
///
/// 臂 1 断言的建议名就是它 + `.mid`。标题若改，断言必须跟着改（⛔ 不从
/// `project.title` 现算期望值 —— 那样只是在打印宿主的话）。
const PROJECT_TITLE: &str = "Yeban Model Core Sample";

/// 旧文件的哨兵内容：拒绝覆盖后必须逐字节还在。
const SENTINEL: &[u8] = b"SENTINEL-NOT-OVERWRITTEN";

/// 活窗口当前的模块回执（**在途**回执是同步写下的；终局回执在 Tier-1 里到不了，
/// 见文件头 —— 这里只读"回执里有没有本次的实际路径"，⛔ 不读 outcome）。
fn current_receipt(ui: &yeban_app::ui::MainWindow) -> String {
    ui.get_module_status().to_string()
}

/// 导出 MIDI 的四种情形：默认名 / 确认覆盖 / 拒绝覆盖 / 取消。
#[test]
fn midi_export_save_dialog_follows_the_save_as_pattern() {
    let scratch = std::env::temp_dir().join(format!(
        "yeban-2004992-midi-dialog-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&scratch).expect("建临时目录");
    let _guard = ScratchGuard {
        dir: scratch.clone(),
    };

    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    assert_eq!(
        project.title, PROJECT_TITLE,
        "示例工程标题变了 ⇒ 臂 1 的期望建议名必须跟着改"
    );
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<2004992-midi-dialog>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("撤销会话必须能打开"),
    ));
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));

    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();

    assert!(
        undo.try_project().is_some(),
        "复现前提：撤销端口必须握着活跃工程"
    );
    // ⭐ 四臂各自记账、最后统一判：臂 1 红时臂 2/3/4 仍要跑（否则记录只有一半）。
    let mut failures: Vec<String> = Vec::new();

    // ---- 臂 1：默认名 = 工程名；改名后文件落在改名处 ----
    let renamed = scratch.join("renamed-by-user.mid");
    let picker1 = ScriptedPicker::answering_save(renamed.clone());
    let _ = host::wire_module_actions_with(
        ui,
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        picker1.clone(),
    );
    host::wire_aether_actions(
        ui,
        Rc::clone(&undo),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    ui.invoke_command_execute("export-midi".into());
    let _ = host::wait_for_pending_export();
    let request1 = picker1
        .last_request("save")
        .expect("臂 1：保存框必须被问一次");
    eprintln!("[2004992 臂1] request={request1:?} file={renamed:?}");
    if request1.file_name.as_deref() != Some("Yeban Model Core Sample.mid") {
        failures.push(format!(
            "臂 1：建议文件名必须是工程名 `Yeban Model Core Sample.mid`，实得 {:?}",
            request1.file_name
        ));
    }
    if request1.extensions != vec!["mid".to_owned()] {
        failures.push(format!(
            "臂 1：保存框的后缀过滤必须是 [\"mid\"]，实得 {:?}",
            request1.extensions
        ));
    }
    if picker1.overwrite_call_count() != 0 {
        failures.push(format!(
            "臂 1：全新目标不该问覆盖确认，实问 {} 次",
            picker1.overwrite_call_count()
        ));
    }
    match std::fs::read(&renamed) {
        Ok(bytes) => {
            if bytes.len() < 4 || &bytes[..4] != b"MThd" {
                failures.push(format!(
                    "臂 1：改名后的目标必须是 SMF（`MThd` 开头），实得前 4 字节 {:?}",
                    &bytes[..bytes.len().min(4)]
                ));
            }
        }
        Err(error) => failures.push(format!("臂 1：改名后的目标必须落盘: {error}")),
    }
    let receipt1 = current_receipt(ui);
    if !receipt1.contains(&format!("path={}", renamed.display())) {
        failures.push(format!(
            "臂 1：在途回执必须带本次实际路径 path={}: {receipt1}",
            renamed.display()
        ));
    }

    // ---- 臂 2：目标已存在 + 确认覆盖 → 问一次，文件被覆盖 ----
    let existing = scratch.join("existing.mid");
    std::fs::write(&existing, SENTINEL).expect("写哨兵文件");
    let picker2 = ScriptedPicker::answering_save_and_confirming_overwrite(existing.clone());
    let _ = host::wire_module_actions_with(
        ui,
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        picker2.clone(),
    );
    ui.invoke_command_execute("export-midi".into());
    let _ = host::wait_for_pending_export();
    eprintln!(
        "[2004992 臂2] overwrite_calls={} file={existing:?}",
        picker2.overwrite_call_count()
    );
    if picker2.overwrite_call_count() != 1 {
        failures.push(format!(
            "臂 2：目标已存在时覆盖确认必须恰好问一次，实问 {} 次",
            picker2.overwrite_call_count()
        ));
    }
    match std::fs::read(&existing) {
        Ok(bytes) => {
            if bytes == SENTINEL {
                failures.push("臂 2：确认覆盖后旧文件必须被新内容覆盖（哨兵还在）".to_owned());
            } else if bytes.len() < 4 || &bytes[..4] != b"MThd" {
                failures.push(format!(
                    "臂 2：确认覆盖后文件必须是 SMF（`MThd` 开头），实得前 4 字节 {:?}",
                    &bytes[..bytes.len().min(4)]
                ));
            }
        }
        Err(error) => failures.push(format!("臂 2：确认覆盖后目标必须存在: {error}")),
    }
    let receipt2 = current_receipt(ui);
    if !receipt2.contains(&format!("path={}", existing.display())) {
        failures.push(format!(
            "臂 2：在途回执必须带本次实际路径 path={}: {receipt2}",
            existing.display()
        ));
    }

    // ---- 臂 3：目标已存在 + 拒绝覆盖 → 问一次，旧文件一位不动 ----
    let kept = scratch.join("kept.mid");
    std::fs::write(&kept, SENTINEL).expect("写哨兵文件");
    let picker3 = ScriptedPicker::answering_save_and_refusing_overwrite(kept.clone());
    let _ = host::wire_module_actions_with(
        ui,
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        picker3.clone(),
    );
    ui.invoke_command_execute("export-midi".into());
    let _ = host::wait_for_pending_export();
    eprintln!(
        "[2004992 臂3] overwrite_calls={} file={kept:?}",
        picker3.overwrite_call_count()
    );
    if picker3.overwrite_call_count() != 1 {
        failures.push(format!(
            "臂 3：目标已存在时覆盖确认必须恰好问一次，实问 {} 次",
            picker3.overwrite_call_count()
        ));
    }
    match std::fs::read(&kept) {
        Ok(bytes) => {
            if bytes != SENTINEL {
                failures.push("臂 3：拒绝覆盖后旧文件必须一位不动（哨兵被改了）".to_owned());
            }
        }
        Err(error) => failures.push(format!("臂 3：拒绝覆盖后旧文件必须还在: {error}")),
    }
    let receipt3 = current_receipt(ui);
    if !receipt3.contains(&format!("path={}", kept.display())) {
        failures.push(format!(
            "臂 3：在途回执必须带本次实际路径 path={}: {receipt3}",
            kept.display()
        ));
    }

    // ---- 臂 4：取消 → 保存框被问一次，盘上一位不写 ----
    let before: Vec<String> = list_file_names(&scratch);
    let picker4 = ScriptedPicker::cancelling();
    let _ = host::wire_module_actions_with(
        ui,
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        picker4.clone(),
    );
    ui.invoke_command_execute("export-midi".into());
    // 取消不 spawn 工作线程 ⇒ 无需等；保存框的请求记录就是全部证据。
    eprintln!("[2004992 臂4] save_calls={}", picker4.call_count("save"));
    if picker4.call_count("save") != 1 {
        failures.push(format!(
            "臂 4：取消那一跳保存框必须恰好被问一次，实问 {} 次",
            picker4.call_count("save")
        ));
    }
    let after = list_file_names(&scratch);
    if after != before {
        failures.push(format!(
            "臂 4：取消后盘上必须一位不写，之前 {before:?}，之后 {after:?}"
        ));
    }

    assert!(
        failures.is_empty(),
        "导出 MIDI 保存框四情形有 {} 条失败：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// 临时目录（`Drop` 时清理，**绝不污染仓库**）。形态照 `tests/export_menu_repro_167.rs`。
struct ScratchGuard {
    dir: PathBuf,
}

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn list_file_names(dir: &PathBuf) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            out.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    out.sort();
    out
}
