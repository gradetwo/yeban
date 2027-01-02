//! T-FIX-2020918：可选组件依赖管理 UI 判据与全尺寸截图（1600×1000 软件光栅化）。
//!
//! Run:
//! `OPTIONAL_SHOT_DIR=/path cargo test -p yeban-app --features ui-test-port --test t20270102_tfix_2020918_optional_components_ui -- --nocapture`
//!
//! 说明：无声卡/headless 环境用 `LivePort` 软件光栅化；下载经由真实
//! `ComponentManager` 的 HTTP 客户端访问本机回环测试源（替代远端 CDN），
//! 覆盖缺失/下载中/失败可重试三态与一键下载/校验/就绪门禁。

#![cfg(feature = "in-process-mcp")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use slint::Model;
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::samples::filled_project;
use yeban_services::optional_components::ComponentRegistry;
use yeban_ui_test_port::UiTestPort;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const OK_LEN: usize = 1_500_000;
const OK_SHA: &str = "2cc2b5558d084aa1a6028425874e39c0006d24f15fac357f7d74438406c29c42";

struct SlowServer {
    url: String,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SlowServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        std::thread::spawn(move || handle(stream));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(3));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url: format!("http://{addr}"),
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for SlowServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn handle(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.windows(4).any(|w| w == b"\r\n\r\n") || raw.len() > 64 * 1024 {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let target = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_owned();
    if target.starts_with("/ok.bin") {
        let body: Vec<u8> = (0..OK_LEN).map(|i| ((i * 37 + 11) % 251) as u8).collect();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
            body.len()
        );
        if stream.write_all(head.as_bytes()).is_err() {
            return;
        }
        for chunk in body.chunks(32 * 1024) {
            if stream.write_all(chunk).is_err() {
                return;
            }
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(22));
        }
    } else {
        let _ = stream.write_all(
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let _ = stream.flush();
    }
}

fn scratch_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020918-ui-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("create scratch root");
    dir
}

fn shot_dir() -> PathBuf {
    let dir = std::env::var_os("OPTIONAL_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| scratch_root("shots"));
    std::fs::create_dir_all(&dir).expect("create shot dir");
    dir
}

fn pump(port: &LivePort<yeban_app::ui::MainWindow>) {
    std::thread::sleep(Duration::from_millis(6));
    yeban_app::ui_scheduler::pump();
    yeban_ui_test_port::pump_event_loop();
    // 强制一次重绘/事件处理。
    let _ = port.ui().get_optional_missing_count();
}

fn wait_until(
    port: &LivePort<yeban_app::ui::MainWindow>,
    timeout_ms: u64,
    label: &str,
    cond: impl Fn(&yeban_app::ui::MainWindow) -> bool,
) {
    let started = Instant::now();
    loop {
        if cond(port.ui()) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_millis(timeout_ms),
            "timeout waiting for {label}; missing={} kinds={:?} status={}",
            port.ui().get_optional_missing_count(),
            port.ui()
                .get_optional_row_state_kinds()
                .iter()
                .collect::<Vec<_>>(),
            port.ui().get_optional_dialog_status()
        );
        pump(port);
    }
}

fn strings(model: slint::ModelRc<slint::SharedString>) -> Vec<String> {
    model.iter().map(|item| item.to_string()).collect()
}

fn ints(model: slint::ModelRc<i32>) -> Vec<i32> {
    model.iter().collect()
}

fn save_shot(port: &LivePort<yeban_app::ui::MainWindow>, name: &str) {
    let png = port.capture_png().expect("capture PNG");
    assert!(
        png.len() > 10_000,
        "screenshot must be a full image: {} bytes",
        png.len()
    );
    let path = shot_dir().join(name);
    std::fs::write(&path, &png).expect("write screenshot");
    println!("SHOT {} {} bytes", path.display(), png.len());
}

#[test]
fn optional_components_three_states_ui_and_download_flow() {
    yeban_ui_test_port::enable_event_loop_proxy();
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    let ui = port.ui();
    host::apply_language(ui, Language::ZhCn);

    // ---------- 1) 内置真实清单：缺失态（Small 必需计数 1；Large 可选不计） ----------
    let root_missing = scratch_root("missing");
    host::wire_optional_components_with_registry(
        ui,
        ComponentRegistry::builtin(),
        root_missing.clone(),
    );
    wait_until(&port, 8_000, "initial verify done", |ui| {
        !ui.get_optional_busy() && ui.get_optional_missing_count() == 1
    });
    assert!(
        ui.get_optional_banner_visible(),
        "banner must show when required dep missing"
    );
    assert_eq!(
        ui.get_optional_missing_count(),
        1,
        "only Small (required) counts; Large optional excluded"
    );
    assert!(!ui.get_optional_stem_ready());
    let label = ui.get_optional_download_all_label().to_string();
    assert!(
        label.contains("1.8 GB"),
        "one-click label must disclose ~1.8GB: {label}"
    );
    assert!(
        !label.contains("4.1 GB"),
        "optional Large must not inflate missing size: {label}"
    );
    let ids = strings(ui.get_optional_row_ids());
    assert_eq!(ids, vec!["stem-fission-small", "stem-fission-large"]);
    assert_eq!(ints(ui.get_optional_row_state_kinds()), vec![0, 0]);
    let names = strings(ui.get_optional_row_names());
    assert!(names[0].contains("Stem Fission Small"), "{names:?}");
    assert!(names[1].contains("Stem Fission Large"), "{names:?}");
    let details = strings(ui.get_optional_row_details());
    assert!(
        details[0].contains("必需") && details[0].contains("1.8 GB"),
        "{}",
        details[0]
    );
    assert!(
        details[1].contains("可选") && details[1].contains("4.1 GB"),
        "{}",
        details[1]
    );
    assert!(
        ui.get_optional_license_note().to_string().contains("MIT")
            && ui
                .get_optional_license_note()
                .to_string()
                .contains("PupuM2D"),
        "license note: {}",
        ui.get_optional_license_note()
    );

    ui.invoke_open_optional_components();
    assert!(ui.get_optional_components_open());
    pump(&port);
    let summary = ui.get_optional_dialog_summary().to_string();
    assert!(
        summary.contains("缺少 1 项必需依赖")
            && summary.contains("Large")
            && summary.contains("不计入缺失"),
        "summary: {summary}"
    );
    save_shot(&port, "01_optional_missing_guide.png");

    // 语言切换后宿主投影串必须同步切英文，不留中文。
    assert!(host::apply_language(ui, Language::EnUs));
    pump(&port);
    let summary_en = ui.get_optional_dialog_summary().to_string();
    assert!(
        summary_en.contains("1 required dependencies missing"),
        "en summary: {summary_en}"
    );
    let names_en = strings(ui.get_optional_row_names());
    assert!(
        names_en[0].contains("Stem Fission Small weights"),
        "{names_en:?}"
    );
    let details_en = strings(ui.get_optional_row_details());
    assert!(
        details_en[1].contains("Optional"),
        "en details: {details_en:?}"
    );
    assert!(host::apply_language(ui, Language::ZhCn));
    pump(&port);

    // ---------- 2) 本地回环测试源：下载中进度 → 就绪 ----------
    let server = SlowServer::start();
    let manifest_json = serde_json::json!({
        "components": [
            {
                "id": "stem-fission-small",
                "nameKey": "Stem Fission Small 权重（约 1.8 GB）",
                "featureKey": "Stem Fission 分离（Small）",
                "optional": false,
                "artifacts": [{
                    "file": "ok.bin",
                    "sizeBytes": OK_LEN,
                    "sha256": OK_SHA,
                    "mirrors": [format!("{}/ok.bin", server.url)]
                }]
            },
            {
                "id": "stem-fission-large",
                "nameKey": "Stem Fission Large 权重（约 4.1 GB）",
                "featureKey": "Stem Fission 分离（Large，可选）",
                "optional": true,
                "artifacts": [{
                    "file": "large.bin",
                    "sizeBytes": 1000,
                    "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                    "mirrors": [format!("{}/fail.bin", server.url)]
                }]
            }
        ]
    });
    let registry =
        ComponentRegistry::from_json_str(&manifest_json.to_string()).expect("valid test manifest");
    let root_progress = scratch_root("progress");
    host::wire_optional_components_with_registry(ui, registry, root_progress.clone());
    wait_until(&port, 8_000, "progress verify done", |ui| {
        !ui.get_optional_busy() && ui.get_optional_missing_count() == 1
    });
    ui.invoke_open_optional_components();
    pump(&port);
    ui.invoke_optional_download_all();
    wait_until(&port, 5_000, "downloading with progress 5..95%", |ui| {
        let kinds = ints(ui.get_optional_row_state_kinds());
        let percents = ints(ui.get_optional_row_percents());
        kinds.first() == Some(&1) && percents.first().is_some_and(|p| (5..95).contains(p))
    });
    let kinds = ints(ui.get_optional_row_state_kinds());
    assert_eq!(kinds[0], 1, "Small downloading");
    let state = strings(ui.get_optional_row_state_labels());
    assert!(state[0].contains("下载中"), "state: {state:?}");
    let progress = strings(ui.get_optional_row_progress());
    assert!(
        progress[0].contains("ok.bin") || progress[0].contains("/"),
        "progress line must show bytes/file: {}",
        progress[0]
    );
    assert!(
        ui.get_optional_banner_steps()
            .to_string()
            .contains("正在下载"),
        "banner steps disclose downloading"
    );
    save_shot(&port, "02_optional_downloading.png");

    wait_until(&port, 15_000, "Small becomes Ready", |ui| {
        !ui.get_optional_busy()
            && ints(ui.get_optional_row_state_kinds()).first() == Some(&3)
            && ui.get_optional_missing_count() == 0
    });
    assert!(
        !ui.get_optional_banner_visible(),
        "banner hides once required dep ready"
    );
    assert!(
        ui.get_optional_stem_ready(),
        "feature gate opens after Small verified"
    );
    assert_eq!(
        ui.get_optional_download_all_label().to_string(),
        "必需依赖已就绪"
    );
    let kinds = ints(ui.get_optional_row_state_kinds());
    assert_eq!(
        kinds,
        vec![3, 0],
        "Small Ready; Large optional still Missing (not auto-downloaded)"
    );
    let progress = strings(ui.get_optional_row_progress());
    assert!(
        progress[0].contains("已校验"),
        "ready line: {}",
        progress[0]
    );
    let status = ui.get_optional_dialog_status().to_string();
    assert!(
        status.contains("下载并校验完成") || status.contains("已就绪"),
        "success status must be disclosed: {status}"
    );
    let done_file = root_progress.join("stem-fission-small").join("ok.bin");
    assert_eq!(
        std::fs::metadata(&done_file)
            .expect("downloaded file")
            .len() as usize,
        OK_LEN
    );
    assert!(
        !root_progress
            .join("stem-fission-small")
            .join("ok.bin.part")
            .exists()
    );

    // ---------- 3) 失败可重试态：500 重试后 Failed（缺失计数仍为 1） ----------
    let failing_json = serde_json::json!({
        "components": [
            {
                "id": "stem-fission-small",
                "nameKey": "Stem Fission Small 权重（约 1.8 GB）",
                "featureKey": "Stem Fission 分离（Small）",
                "optional": false,
                "artifacts": [{
                    "file": "ok.bin",
                    "sizeBytes": OK_LEN,
                    "sha256": OK_SHA,
                    "mirrors": [format!("{}/fail.bin", server.url)]
                }]
            },
            {
                "id": "stem-fission-large",
                "nameKey": "Stem Fission Large 权重（约 4.1 GB）",
                "featureKey": "Stem Fission 分离（Large，可选）",
                "optional": true,
                "artifacts": [{
                    "file": "large.bin",
                    "sizeBytes": 1000,
                    "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                    "mirrors": [format!("{}/fail.bin", server.url)]
                }]
            }
        ]
    });
    let failing_registry = ComponentRegistry::from_json_str(&failing_json.to_string())
        .expect("valid failing manifest");
    let root_fail = scratch_root("fail");
    host::wire_optional_components_with_registry(ui, failing_registry, root_fail.clone());
    wait_until(&port, 8_000, "fail-case verify done", |ui| {
        !ui.get_optional_busy() && ui.get_optional_missing_count() == 1
    });
    ui.invoke_open_optional_components();
    pump(&port);
    ui.invoke_optional_download_all();
    wait_until(&port, 20_000, "Small Failed retryable", |ui| {
        !ui.get_optional_busy()
            && ints(ui.get_optional_row_state_kinds()).first() == Some(&2)
            && ui.get_optional_status_is_error()
    });
    let kinds = ints(ui.get_optional_row_state_kinds());
    assert_eq!(kinds[0], 2, "Small Failed state");
    let state = strings(ui.get_optional_row_state_labels());
    assert!(state[0].contains("可重试"), "state label: {state:?}");
    let errors = strings(ui.get_optional_row_errors());
    assert!(
        errors[0].contains("HTTP 500") && errors[0].contains("重试"),
        "failure reason + next step must be disclosed: {}",
        errors[0]
    );
    assert_eq!(
        ui.get_optional_missing_count(),
        1,
        "failed required dep still counts missing"
    );
    assert!(ui.get_optional_banner_visible());
    let status = ui.get_optional_dialog_status().to_string();
    assert!(
        status.contains("失败") && status.contains("重试"),
        "batch status: {status}"
    );
    assert!(ui.get_optional_status_is_error());
    assert!(
        !ui.get_optional_stem_ready(),
        "failed download must not open feature gate"
    );
    assert!(
        !root_fail.join("stem-fission-small").join("ok.bin").exists(),
        "no partial file may be installed as final"
    );
    save_shot(&port, "03_optional_failed_retry.png");

    // 关闭按钮与 Esc 语义：关闭后对话框隐藏。
    ui.invoke_close_optional_components();
    assert!(!ui.get_optional_components_open());
    pump(&port);

    let _ = std::fs::remove_dir_all(&root_missing);
    let _ = std::fs::remove_dir_all(&root_progress);
    let _ = std::fs::remove_dir_all(&root_fail);
}
