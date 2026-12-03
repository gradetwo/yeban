//! ⭐ `T-FIX-626` 判据：**多库扫描途中可取消，取消后列表保持上一份完整快照**。
//!
//! ## 被补上的缺口
//!
//! 已安装音源扫描（递归统计每库字节 ＋ 逐包判定）是长操作，后台线程既无进度也无取消：
//! 用户只能干等，期间不知道扫到哪个库、一共几件，界面看起来像卡死。本片把
//! [`yeban_app::sound_library::scan_installed_cancellable`] 的**按库进度**与
//! **取消令牌**接到状态行与面板上的「取消扫描」钮，并用真窗口 + 注入扫描接缝断言：
//!
//! ```text
//! 第一次扫描完成 ⇒ 列表 = alpha/beta（这是"上一份完整快照"）
//! 第二次扫描（3 件库）⇒ 状态行出现 0/3：gamma（进度可见）、「取消扫描」可见
//! 用户点取消 ⇒ 状态行先"正在取消…"、收尾时"扫描已取消（列表仍是上次完整快照）"
//! 列表仍是 alpha/beta（⛔ 没有 gamma/delta 半分列表）
//! ```
//!
//! ## 判据
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（完整扫描语义不变） | 第一次扫描发布 alpha/beta，扫描态收尾清空 |
//! | ②（进度可见） | 第二轮的 `0/3：gamma`（已处理/总数/当前库）真的进了状态行，`scanning` 为真 |
//! | ③（取消可见且不留半份） | 点取消后先"正在取消…"，收尾"扫描已取消…"；列表仍是 alpha/beta；`scanning` 转假 |
//!
//! ## 边界
//!
//! - ⛔ 不用真实音源目录：注入接缝（生产实现的同一入口）造出确定性多库序列。
//! - ⛔ 不证明逐库 `dir_size_report` 耗时：那是 [`yeban_app::sound_library::dir_size_report`]
//!   的既有行为，本片只钉控制流。
//!
//! ⚠ 单 `#[test]`：Slint 平台每线程只能装一次。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use slint::Model;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, SoundInstalledScanHook, SoundInstalledSnapshot};
use yeban_app::scene::DemoScene;
use yeban_app::sound_library::InstalledScanProgress;
use yeban_ui_test_port::inspect::{find_by_accessible_id, install_testing_backend_with_event_loop};

fn snapshot(names: &[&str]) -> SoundInstalledSnapshot {
    SoundInstalledSnapshot {
        ids: names.iter().map(|name| format!("user:{name}")).collect(),
        names: names.iter().map(|name| (*name).to_owned()).collect(),
        locations: names.iter().map(|name| format!("/tmp/{name}")).collect(),
        paths: names
            .iter()
            .map(|name| PathBuf::from(format!("/tmp/{name}")))
            .collect(),
        sizes: names.iter().map(|_| "1.0 KiB".to_owned()).collect(),
        scan_failed: names.iter().map(|_| false).collect(),
        deletable: names.iter().map(|_| true).collect(),
        doctor_needed: names.iter().map(|_| false).collect(),
        doctor_result: names.iter().map(|_| "已检查".to_owned()).collect(),
        corrupt_names: Vec::new(),
        quarantine_failed: Vec::new(),
    }
}

fn drain_event_loop() {
    slint::quit_event_loop().expect("无头平台必须提供事件循环 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

fn installed_names(ui: &yeban_app::ui::MainWindow) -> Vec<String> {
    ui.get_sound_installed_names()
        .iter()
        .map(|name| name.to_string())
        .collect()
}

/// 排空事件循环直到条件成立（最多 3 秒）。
fn wait_until(ui: &yeban_app::ui::MainWindow, what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        drain_event_loop();
        if ready() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待{what}超时（现读状态行：{}；内核 {})",
            ui.get_sound_library_status(),
            installed_names(ui).join(",")
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn cancelling_a_multi_library_scan_keeps_the_last_complete_snapshot() {
    install_testing_backend_with_event_loop();
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("生产窗口");

    let calls = Arc::new(AtomicUsize::new(0));
    let scanner: SoundInstalledScanHook = {
        let calls = Arc::clone(&calls);
        Arc::new(
            move |_roots: &yeban_app::sound_library::SoundRoots,
                  run: &host::SoundInstalledScanRun,
                  on_progress: &mut dyn FnMut(
                yeban_app::sound_library::InstalledScanProgress<'_>,
            )| {
                let call = calls.fetch_add(1, Ordering::SeqCst) + 1;
                if call == 1 {
                    // 第一次：完整的"上一份快照"。
                    return Ok(Some(snapshot(&["alpha", "beta"])));
                }
                // 第二次：3 件库，第一件报完进度就等取消（模拟"用户在多库扫描途中取消"）。
                for (index, name) in ["gamma", "delta", "epsilon"].iter().enumerate() {
                    on_progress(InstalledScanProgress {
                        done: index,
                        total: 3,
                        current: name,
                    });
                    if index == 0 {
                        let deadline = std::time::Instant::now() + Duration::from_secs(10);
                        while !run.is_cancelled() && std::time::Instant::now() < deadline {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        if run.is_cancelled() {
                            // 取消：不产出半份列表。
                            return Ok(None);
                        }
                    }
                }
                Ok(Some(snapshot(&["gamma", "delta", "epsilon"])))
            },
        )
    };
    host::wire_sound_library_dialog_with_installed_scan(
        &ui,
        None,
        scanner,
        std::sync::Arc::new(|| Ok(yeban_app::sound_library::Catalog::default())),
    );

    // ① 第一次完整扫描：列表 = alpha/beta，扫描态收尾。
    ui.invoke_open_sound_library();
    wait_until(&ui, "第一份完整快照", || {
        installed_names(&ui) == vec!["alpha".to_owned(), "beta".to_owned()]
    });
    assert!(
        !ui.get_sound_library_scanning(),
        "完整扫描收尾后「取消扫描」必须收起"
    );

    // 第二轮：关掉再打开（新代号 ⇒ 新一次扫描）。
    ui.invoke_close_sound_library();
    ui.invoke_open_sound_library();

    // ② 进度可见：状态行出现「已处理/总数：当前库」（第一件是 0/3：gamma），扫描钮在场。
    wait_until(&ui, "按库进度", || {
        let status = ui.get_sound_library_status().to_string();
        status.contains("/3") && status.contains("gamma")
    });
    assert!(
        ui.get_sound_library_scanning(),
        "扫描在飞时「取消扫描」必须可用"
    );
    assert!(
        find_by_accessible_id(&ui, "sound-library-scan-cancel-button").is_some(),
        "运行时控件树里必须真的有「取消扫描」钮（⛔ 不只看属性）"
    );
    assert_eq!(
        installed_names(&ui),
        vec!["alpha".to_owned(), "beta".to_owned()],
        "扫描途中列表必须仍是上一份完整快照（⛔ 不清空、不留半份）"
    );

    // ③ 点取消：受理文案先出现，收尾文案后出现；列表一位不动。
    ui.invoke_sound_library_cancel_scan();
    assert!(
        ui.get_sound_library_status().as_str().contains("正在取消"),
        "按下取消后必须立刻有受理回执（现读：{}）",
        ui.get_sound_library_status()
    );
    wait_until(&ui, "取消收尾", || {
        ui.get_sound_library_status().as_str().contains("已取消")
            && !ui.get_sound_library_scanning()
    });
    assert!(
        ui.get_sound_library_status()
            .as_str()
            .contains("列表仍是上次完整快照"),
        "取消文案必须写明列表仍完整（现读：{}）",
        ui.get_sound_library_status()
    );
    assert!(
        !ui.get_sound_library_status_is_error(),
        "取消是用户主动动作，⛔ 不是红色错误"
    );
    assert_eq!(
        installed_names(&ui),
        vec!["alpha".to_owned(), "beta".to_owned()],
        "取消后列表必须保持上一份完整快照（⛔ 不得出现 gamma/delta 半分列表）"
    );
    assert!(
        find_by_accessible_id(&ui, "sound-library-scan-cancel-button").is_none(),
        "收尾后「取消扫描」钮必须收起（否则用户会对着一只无效钮点）"
    );
}
