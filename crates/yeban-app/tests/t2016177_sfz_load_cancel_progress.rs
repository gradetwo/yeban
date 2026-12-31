//! T-FIX-2016177 回归：大 SFZ 装载提供真取消与可量化进度。
//!
//! 根因：`on_load_sfz` 的工作线程只解析 + 顺序解码，不查取消、不报进度；
//! 横幅只显示 "装载音源 加载中…"，× 只是 Slint 侧收起提示（装载继续跑，
//! busy 不释放），用户误以为挂死（源 issue ISS-MXGB8DJH-DFC1AA）。
//!
//! 修复后：装载中横幅显示「已解码/总数（百分比%）· 当前：文件名」并驱动
//! 进度条（工作线程节流 100ms 投递）；「取消装载」按钮置代际取消标志，
//! 工作线程在下一份样本前停下，以 `outcome=cancelled` 回执排空，busy 随
//! 排空释放，随后可立即再装载；× 在装载中退为「收起这条提示（装载继续在
//! 后台进行）」，不停止装载。
//!
//! harness 说明：与 t2016176 相同——LivePort 的 Tier1Platform 不提供
//! event-loop proxy，工作线程的 `upgrade_in_event_loop` 投递在 harness 里
//! 不会被投递；本测试在 slot 变 Ready 后直接调用生产 drain 回调
//! `invoke_load_sfz_drain_requested()`，进度刷新同理直接调用生产回调
//! `invoke_load_sfz_progress_requested()`（与真实事件循环投递的回调是
//! 同一段 handler），唯一绕过的是 Slint 事件循环投递本身。

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths, SfzLoadState};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, encode_rgb8};

const WIN_W: u32 = 1600;
const WIN_H: u32 = 1000;
/// 900 region × 0.5s WAV（约 43MB，装载约 3 秒）：足够在中途可靠地取消，
/// 又不至于让夹具写盘拖垮测试。
const REGIONS: usize = 900;

/// 写一份大 SFZ + 每 region 一个有效 WAV（48kHz 单声道 16-bit、1.25s 正弦，低于 DFD 阈值），返回 SFZ 路径。
fn write_sfz_fixture() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-t2016177-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建夹具目录");
    let sample_rate: u32 = 48_000;
    // 60_000 帧（1.25s）低于 DEFAULT_DFD_THRESHOLD_FRAMES(65_536)，确保走全量 PCM 解码；
    // 预生成 24 份音高波形复用写盘，夹具构造很快，同时在高速多核 macOS 上也不会在单次轮询内全部解完。
    let frames: usize = 60_000;
    let templates: Vec<Vec<u8>> = (0..24)
        .map(|pitch| {
            let freq = 220.0 * 2f64.powf(pitch as f64 / 12.0);
            let mut data = Vec::with_capacity(44 + frames * 2);
            data.extend_from_slice(b"RIFF");
            data.extend_from_slice(&((36 + frames * 2) as u32).to_le_bytes());
            data.extend_from_slice(b"WAVEfmt ");
            data.extend_from_slice(&16u32.to_le_bytes());
            data.extend_from_slice(&1u16.to_le_bytes());
            data.extend_from_slice(&1u16.to_le_bytes());
            data.extend_from_slice(&sample_rate.to_le_bytes());
            data.extend_from_slice(&(sample_rate * 2).to_le_bytes());
            data.extend_from_slice(&2u16.to_le_bytes());
            data.extend_from_slice(&16u16.to_le_bytes());
            data.extend_from_slice(b"data");
            data.extend_from_slice(&((frames * 2) as u32).to_le_bytes());
            for t in 0..frames {
                let v = (12_000.0
                    * (2.0 * std::f64::consts::PI * freq * t as f64 / sample_rate as f64).sin())
                    as i16;
                data.extend_from_slice(&v.to_le_bytes());
            }
            data
        })
        .collect();
    for i in 0..REGIONS {
        std::fs::write(
            dir.join(format!("s{i:04}.wav")),
            &templates[i % templates.len()],
        )
        .expect("写样本 WAV");
    }
    let mut sfz = String::new();
    for i in 0..REGIONS {
        sfz.push_str(&format!(
            "<region> sample=s{i:04}.wav key={}\n",
            36 + (i % 61)
        ));
    }
    let path = dir.join("large.sfz");
    std::fs::write(&path, sfz).expect("写 SFZ");
    path
}

fn pump_for(d: Duration) {
    let start = Instant::now();
    while start.elapsed() < d {
        std::thread::sleep(Duration::from_millis(25));
        yeban_app::ui_scheduler::pump();
    }
}

fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if cond() {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
    }
}

struct Fixture {
    port: LivePort<MainWindow>,
    out: PathBuf,
}

impl Fixture {
    fn snap(&mut self, label: &str) -> String {
        let ui = self.port.ui();
        let progress = host::sfz_load_progress();
        let row = format!(
            "{} | state={:?} | in_flight={} | text={:?} | succeeded={} | progress_bar={} | decoded={}/{}",
            label,
            host::sfz_load_state(),
            ui.get_sfz_load_in_flight(),
            ui.get_module_status_text().to_string(),
            ui.get_module_status_succeeded(),
            ui.get_module_status_progress(),
            progress.decoded,
            progress.total,
        );
        println!("[t2016177] {row}");
        row
    }

    fn shot(&mut self, name: &str) {
        if let Ok(img) = self.port.window().capture() {
            let bytes = encode_rgb8(&img);
            let _ = std::fs::write(self.out.join(name), bytes);
        }
    }
}

#[test]
fn sfz_load_progress_then_cancel_releases_busy() {
    let sfz = write_sfz_fixture();
    let out = std::env::temp_dir().join(format!("yeban-t2016177-out-{}", std::process::id()));
    std::fs::create_dir_all(&out).expect("建输出目录");
    println!("[t2016177] sfz={} out={}", sfz.display(), out.display());

    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(
        Size::new(WIN_W, WIN_H),
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 平台 + 主窗口");
    host::apply_language(port.ui(), Language::ZhCn);
    let session =
        UndoSession::open("t2016177", "ui-test", project.clone(), 1).expect("测试工程必须能开会话");
    let undo = Rc::new(UndoPort::new(session));
    let _midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths {
            load_sfz: sfz.clone(),
            ..Default::default()
        },
        Rc::new(NoPicker),
    );
    let _ = port.window().capture().expect("预热截图");
    let mut fx = Fixture { port, out };

    // —— 第 1 次装载：进度出现 → 取消 → 排空明示已取消 ——
    let t0 = Instant::now();
    fx.port.ui().invoke_load_sfz();
    let pending = wait_until(Duration::from_secs(15), || {
        fx.port
            .ui()
            .get_module_status_text()
            .to_string()
            .contains("加载中")
    });
    assert!(pending, "pending 回执未出现");
    assert!(
        fx.port.ui().get_sfz_load_in_flight(),
        "装载中取消按钮对应的 in-flight 标志须为 true"
    );
    // 等工作线程解出足够样本使整数百分比大于 0（900 份的 2%），
    // 再手动驱动生产进度回调；只等 decoded>=1 时百分比仍为 0。
    // 使用 1ms 紧轮询，避免高速多核 runner 在 5ms 休眠窗口内把 900 份全部解完。
    let progress_wait_t0 = Instant::now();
    let progressed = loop {
        if host::sfz_load_progress().decoded >= 18 {
            break true;
        }
        if progress_wait_t0.elapsed() >= Duration::from_secs(30) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(progressed, "30 秒内进度快照未前进（decoded 不足 18）");
    fx.port.ui().invoke_load_sfz_progress_requested();
    // 立即发出取消，避免后续 sleep / PNG 截图期间后台并行解码跑满 900/900；
    // 取消只置原子标志，不改当前进度横幅，直到下方 drain 才切为「已取消」。
    let cancel_t0 = Instant::now();
    fx.port.ui().invoke_cancel_sfz_load();
    yeban_app::ui_scheduler::pump();
    let progress_row = fx.snap("load1 PROGRESS");
    assert!(
        progress_row.contains("/900") && progress_row.contains('%'),
        "进度横幅须含「已解码/总数」与百分比，实际：{progress_row}"
    );
    assert!(
        fx.port.ui().get_module_status_progress() > 0,
        "进度条须大于 0，实际：{progress_row}"
    );
    fx.shot("load1-progress.png");
    let stopped = wait_until(Duration::from_secs(30), || {
        !matches!(host::sfz_load_state(), SfzLoadState::Loading { .. })
    });
    assert!(stopped, "取消后 30 秒内装载仍未停下");
    let decoded_at_cancel = host::sfz_load_progress().decoded;
    println!(
        "[t2016177] 取消后停下耗时 {}ms，已解码 {decoded_at_cancel}/900",
        cancel_t0.elapsed().as_millis()
    );
    assert!(
        decoded_at_cancel < REGIONS,
        "取消须在跑完全程前停下工作线程（已解码 {decoded_at_cancel}/900，疑似取消未生效）"
    );
    // 直接驱动生产 drain 回调（harness 无事件循环，见文件头说明）。
    fx.port.ui().invoke_load_sfz_drain_requested();
    pump_for(Duration::from_millis(500));
    let cancelled_row = fx.snap("load1 CANCELLED");
    assert!(
        cancelled_row.contains("已取消"),
        "排空后回执须明示「已取消」，实际：{cancelled_row}"
    );
    assert!(
        cancelled_row.contains("succeeded=false"),
        "取消排空不得报成功，实际：{cancelled_row}"
    );
    assert!(
        cancelled_row.contains("in_flight=false") && cancelled_row.contains("progress_bar=-1"),
        "排空后取消按钮须撤下、进度条须归位，实际：{cancelled_row}"
    );
    fx.shot("load1-cancelled.png");
    println!(
        "[t2016177] load1: OK（进度 → 取消 → 已取消排空，{}ms）",
        t0.elapsed().as_millis()
    );

    // —— 第 2 次装载：busy 已释放，须能立即开始并正常完成 ——
    let t1 = Instant::now();
    fx.port.ui().invoke_load_sfz();
    let pending2 = wait_until(Duration::from_secs(15), || {
        fx.port
            .ui()
            .get_module_status_text()
            .to_string()
            .contains("加载中")
    });
    assert!(pending2, "取消后第二次装载未开始（busy 疑似未释放）");
    let ready = wait_until(Duration::from_secs(120), || {
        !matches!(host::sfz_load_state(), SfzLoadState::Loading { .. })
    });
    assert!(ready, "第二次装载未在 120 秒内完成");
    fx.port.ui().invoke_load_sfz_drain_requested();
    pump_for(Duration::from_millis(500));
    let done_row = fx.snap("load2 DONE");
    assert!(
        done_row.contains("装载音源 完成"),
        "第二次装载排空后应显示“装载音源 完成”，实际：{done_row}"
    );
    assert!(
        done_row.contains("succeeded=true"),
        "第二次装载排空应报成功，实际：{done_row}"
    );
    fx.shot("load2-done.png");
    println!(
        "[t2016177] load2: OK（取消后立即重装并完成，{}ms）",
        t1.elapsed().as_millis()
    );
    println!("[t2016177] DONE 进度 + 取消释放 busy + 重装完成");
}
