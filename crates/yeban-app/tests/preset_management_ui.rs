//! T-FIX-2005388：效果器/整轨预制的**保存/加载/删除/重命名入口**与作用域选择，
//! 并钉住「应用工厂预制后 UI 仍可响应」。
//!
//! 判据：
//! 1. 面板运行时树里有 `preset-save-scope-track` / `preset-save-scope-instrument`；
//!    用户行有删除与可编辑重命名入口。
//! 2. 内置合成器轨（`sampler == None`）用 `scope:"track"` 能保存成功，文件里的
//!    `scope` 逐字是 `Track`、`instrument` 是 `internal`；同一轨用
//!    `scope:"instrument"` 仍响亮拒绝并提示整轨快照。
//! 3. 重命名只改显示名（文件内 name 变、标识/文件名不变）；删除真的移除文件与行。
//! 4. 清单线程被测试接缝按住 10 秒时，应用工厂预制的回调仍在 300ms 内返回，
//!    事件循环还能跑别的排队调用；释放后行清单才落地。
//!
//! ⚠ 单个 `#[test]`：Slint 平台每线程只能装一次。
#![cfg(feature = "in-process-mcp")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::Preset;
use yeban_ui_test_port::inspect::{find_by_accessible_id, install_testing_backend_with_event_loop};

const NOW_MS: u64 = 1_760_000_000_000;
const FACTORY_ID: &str = "sys:salamander-grand:piano-warm-room";

struct HomeGuard(Option<OsString>);

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match self.0.take() {
            // SAFETY: 本测试进程独占 HOME 环境变量，guard 在 Drop 时恢复。
            Some(value) => unsafe { std::env::set_var("HOME", value) },
            // SAFETY: 同上；这是测试进程的局部环境变量改动。
            None => unsafe { std::env::remove_var("HOME") },
        }
    }
}

fn isolated_home(tag: &str) -> (PathBuf, HomeGuard) {
    let dir = std::env::temp_dir().join(format!(
        "yeban-preset-management-{tag}-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时 HOME");
    let old = std::env::var_os("HOME");
    // SAFETY: 测试进程没有其他线程在读写 HOME；guard 负责恢复。
    unsafe { std::env::set_var("HOME", &dir) };
    (dir, HomeGuard(old))
}

fn preset_file(_home: &Path, id: &str) -> PathBuf {
    let path = yeban_mcp::domain::preset::user_preset_path(id).expect("用户预制路径");
    std::fs::create_dir_all(path.parent().expect("用户预制库目录")).expect("建用户预制库");
    path
}

fn seed_user_preset(home: &Path) -> (String, PathBuf) {
    let id = format!(
        "user:{}",
        yeban_model::ids::EntityId::new().to_canonical_string()
    );
    let mut preset =
        Preset::parse(include_str!("../../../assets/presets/piano-warm-room.json").as_bytes())
            .expect("工厂预制必须能解析");
    preset.id = id.clone();
    preset.name = "T5388 Seed".to_owned();
    let path = preset_file(home, &id);
    std::fs::write(
        &path,
        serde_json::to_vec(&preset).expect("预制必须能序列化"),
    )
    .expect("写种子用户预制");
    (id, path)
}

/// 每轮 `run_event_loop` 排空一次排队回调；返回 false = 超时。
fn pump_until(_ui: &yeban_app::ui::MainWindow, mut ready: impl FnMut() -> bool) -> bool {
    for _ in 0..3000 {
        slint::quit_event_loop().expect("无头平台必须提供事件循环 proxy");
        slint::run_event_loop().expect("无头事件循环必须正常返回");
        if ready() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn rows_has(ui: &yeban_app::ui::MainWindow, id: &str) -> bool {
    let rows = ui.get_preset_rows();
    (0..rows.row_count())
        .filter_map(|index| rows.row_data(index))
        .any(|row| row.id.as_str() == id)
}

#[test]
fn preset_scope_management_and_apply_stay_responsive() {
    let (home, _guard) = isolated_home("scope");
    let (seed_id, seed_path) = seed_user_preset(&home);
    eprintln!(
        "seed path={} exists={}",
        seed_path.display(),
        seed_path.is_file()
    );
    let (listed, skipped) = yeban_mcp::domain::preset::user_library_presets();
    eprintln!(
        "listed={} skipped={skipped:?} ids={:?}",
        listed.len(),
        listed
            .iter()
            .map(|(p, _)| p.id.as_str())
            .collect::<Vec<_>>()
    );

    install_testing_backend_with_event_loop();
    let project = yeban_model::samples::demo_project();
    let synth_tracks: Vec<yeban_model::EntityId> = project
        .tracks
        .values()
        .filter(|track| {
            track.id != project.master_bus_track_id
                && track.sampler.is_none()
                && matches!(track.kind, yeban_model::TrackKind::Midi)
        })
        .map(|track| track.id)
        .collect();
    assert!(
        synth_tracks.len() >= 2,
        "演示工程需要至少两条仍绑定内置合成器的 MIDI 轨"
    );
    let synth_track = synth_tracks[0];
    let save_track = synth_tracks[1];
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 1).expect("构造窗口");
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<preset-management>", "yeban-app", project, NOW_MS).expect("会话"),
    ));
    ui.set_selected_track_id(synth_track.to_canonical_string().into());
    host::wire_preset_library(&ui, Some(Rc::clone(&port)));

    // 打开并等种子行落地；此时清单线程没有被按住。
    host::set_preset_list_hook(None);
    ui.invoke_open_preset_library();
    assert!(
        pump_until(&ui, || rows_has(&ui, &seed_id)),
        "打开面板后种子用户预制必须出现在行模型里；rows={} error={:?} toast={:?}",
        ui.get_preset_rows().row_count(),
        ui.get_preset_error(),
        ui.get_toast_message()
    );

    // 入口在运行时树里真的存在。
    assert!(
        find_by_accessible_id(&ui, "preset-save-scope-track").is_some(),
        "整轨作用域按钮必须在运行时树里"
    );
    assert!(
        find_by_accessible_id(&ui, "preset-save-scope-instrument").is_some(),
        "乐器作用域按钮必须在运行时树里"
    );
    let seed_index = (0..ui.get_preset_rows().row_count())
        .find(|index| {
            ui.get_preset_rows()
                .row_data(*index)
                .is_some_and(|row| row.id.as_str() == seed_id)
        })
        .expect("种子行");
    assert!(
        find_by_accessible_id(&ui, &format!("preset-rename-{seed_index}")).is_some(),
        "用户行必须有重命名入口"
    );
    assert!(
        find_by_accessible_id(&ui, &format!("preset-delete-{seed_index}")).is_some(),
        "用户行必须有删除入口"
    );

    // 把清单线程按住：应用工厂预制仍须立刻返回，事件循环还能跑别的回调。
    let (started_tx, started_rx): (Sender<()>, Receiver<()>) = std::sync::mpsc::channel();
    let (release_tx, release_rx): (Sender<()>, Receiver<()>) = std::sync::mpsc::channel();
    let started_tx = Arc::new(Mutex::new(started_tx));
    let release_rx = Arc::new(Mutex::new(release_rx));
    host::set_preset_list_hook(Some(Arc::new({
        let started_tx = Arc::clone(&started_tx);
        let release_rx = Arc::clone(&release_rx);
        move || {
            started_tx
                .lock()
                .expect("started 通道")
                .send(())
                .expect("测试仍持有 started 接收端");
            release_rx
                .lock()
                .expect("release 通道")
                .recv_timeout(Duration::from_secs(15))
                .expect("测试必须放行清单线程");
        }
    })));

    let apply_started = Instant::now();
    ui.invoke_preset_apply(FACTORY_ID.into());
    assert!(
        apply_started.elapsed() < Duration::from_millis(300),
        "应用工厂预制不得等待清单扫描（实测 {:?}）",
        apply_started.elapsed()
    );
    assert_eq!(
        ui.get_preset_error().to_string(),
        "",
        "应用工厂预制不应报错"
    );
    assert_eq!(
        started_rx.recv_timeout(Duration::from_secs(5)),
        Ok(()),
        "应用后必须真的派发了清单线程"
    );
    // 清单线程按住时，事件循环仍能执行另一条排队调用 ⇒ UI 没被同步工作占死。
    let (marker_tx, marker_rx) = std::sync::mpsc::channel();
    slint::invoke_from_event_loop(move || {
        marker_tx.send(()).expect("测试仍持有 marker 接收端");
    })
    .expect("无头平台必须接受 invoke_from_event_loop");
    slint::quit_event_loop().expect("proxy");
    slint::run_event_loop().expect("事件循环");
    assert!(
        marker_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
        "应用后的清单扫描期间事件循环必须继续推进"
    );
    let applied = port.try_project().expect("工程仍在");
    assert_eq!(
        applied
            .track(&synth_track)
            .expect("轨存在")
            .preset
            .as_ref()
            .and_then(|state| state.preset_id.as_deref()),
        Some(FACTORY_ID),
        "应用后轨上必须写进工厂预制标识"
    );
    release_tx.send(()).expect("释放清单线程");
    assert!(
        pump_until(&ui, || rows_has(&ui, &seed_id)),
        "释放后清单必须落地"
    );
    host::set_preset_list_hook(None);

    // 换到另一条仍是内置合成器的轨（应用工厂预制已把第一条绑上采样器）。
    ui.set_selected_track_id(save_track.to_canonical_string().into());
    // 合成器轨 + track 作用域：保存成功，文件内容是整轨快照。
    let saved_name = "T5388 Synth Track";
    ui.set_preset_save_scope("track".into());
    ui.set_preset_save_name(saved_name.into());
    ui.invoke_preset_save(saved_name.into(), "track".into());
    let saved_id = {
        let mut found = None;
        for _ in 0..3000 {
            let rows = ui.get_preset_rows();
            if let Some(row) = (0..rows.row_count())
                .filter_map(|index| rows.row_data(index))
                .find(|row| row.name.as_str() == saved_name)
            {
                found = Some(row.id.to_string());
                break;
            }
            slint::quit_event_loop().expect("proxy");
            slint::run_event_loop().expect("事件循环");
            std::thread::sleep(Duration::from_millis(10));
        }
        found.unwrap_or_else(|| {
            panic!(
                "合成器轨必须能用 track 作用域另存成功；error={:?}",
                ui.get_preset_error()
            )
        })
    };
    assert_eq!(
        ui.get_preset_error().to_string(),
        "",
        "合成器轨 track 作用域不得被拒：{}",
        ui.get_preset_error()
    );
    let saved_path = preset_file(&home, &saved_id);
    let saved: Preset = Preset::parse(&std::fs::read(&saved_path).expect("读另存文件"))
        .expect("另存文件必须是合法预制");
    assert_eq!(saved.scope, yeban_model::preset::PresetScope::Track);
    assert_eq!(saved.instrument, "internal");
    assert_eq!(saved.name, saved_name);

    // 同一合成器轨 + instrument 作用域：仍按原口径响亮拒绝（不是静默成功）。
    let rejected_name = "T5388 Synth Instrument";
    ui.invoke_preset_save(rejected_name.into(), "instrument".into());
    assert!(
        ui.get_preset_error().contains("整轨快照请用"),
        "合成器轨用 instrument 作用域必须给整轨快照提示，实际: {}",
        ui.get_preset_error()
    );

    // 重命名：显示名变，标识与文件名不动。
    let renamed = "T5388 Renamed";
    ui.invoke_preset_rename(saved_id.clone().into(), renamed.into());
    assert!(
        pump_until(&ui, || {
            let rows = ui.get_preset_rows();
            (0..rows.row_count())
                .filter_map(|index| rows.row_data(index))
                .any(|row| row.id.as_str() == saved_id && row.name.as_str() == renamed)
        }),
        "重命名后行模型必须显示新名"
    );
    let after_rename: Preset = Preset::parse(&std::fs::read(&saved_path).expect("读重命名文件"))
        .expect("重命名后仍是合法预制");
    assert_eq!(after_rename.id, saved_id, "重命名不得换标识");
    assert_eq!(after_rename.name, renamed);
    assert!(saved_path.is_file(), "重命名不得换文件名");

    // 删除：文件与行都消失。
    ui.invoke_preset_delete(saved_id.clone().into());
    assert!(
        pump_until(&ui, || !rows_has(&ui, &saved_id)),
        "删除后行必须消失"
    );
    assert!(!saved_path.exists(), "删除后用户库文件必须不存在");
    assert_eq!(
        ui.get_preset_error().to_string(),
        "",
        "删除自己刚存、未被工程引用的预制不应报错"
    );

    // 种子文件仍在（删除只作用于目标 id）。
    assert!(seed_path.is_file(), "删除不得误伤其它用户预制");
}
