//! T-FIX-2016176 回归：SFZ 装载中收起提示后，完成回执不得被自动保存定时器覆盖。
//!
//! 根因：自动保存草稿定时器（默认 60 秒）每跳都向模块回执行写一条 "autosave"
//! 回执（无落点时 outcome=skipped/reason=no-active-project；草稿写完时
//! outcome=saved；入队时 outcome=queued），而 `humanize_module_receipt` 里
//! autosave 未映射且 outcome != "ok" 一律判失败 → "上一步操作没做成 · …"，
//! 并经 `sync_sfz_load_details` 清掉详情。装载本身的 drain 正确应用 ok 回执，
//! 但几秒/几十秒后定时器一跳就把它覆盖——用户看到泛化失败、详情入口消失，
//! 后续装载也被同一机制污染（源 issue ISS-MXGB87X8-DB2A90）。
//!
//! 修复后：例行自动保存回执不再写模块回执行（草稿失败仍如实上报，动作名
//! "自动保存"）；本判据覆盖 dismiss 后完成路径：dismiss → drain 完成 →
//! 定时器两跳后，完成态仍须保持（text "装载音源 完成"、详情可用）；
//! 随后一次不碰提示的正常装载同样不受污染。
//!
//! harness 说明：LivePort 的 Tier1Platform 不提供 event-loop proxy，工作线程
//! 完成后的 `upgrade_in_event_loop` drain 请求在 harness 里不会被投递；本测试
//! 在 slot 变 Ready 后直接调用生产 drain 回调 `invoke_load_sfz_drain_requested()`
//!（与真实事件循环投递的回调是同一段 handler），唯一绕过的是 Slint 事件循环
//! 投递本身（真实 app 有事件循环，投递正常工作）。

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::Model;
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
const REGIONS: usize = 150;

/// 写一份小 SFZ + 每 region 一个有效 WAV（48kHz 单声道 16-bit、0.05s 正弦），返回 SFZ 路径。
fn write_sfz_fixture() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-t2016176-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建夹具目录");
    let sample_rate: u32 = 48_000;
    let frames: usize = 2_400;
    for i in 0..REGIONS {
        let freq = 220.0 * 2f64.powf((i % 24) as f64 / 12.0);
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
        std::fs::write(dir.join(format!("s{i:04}.wav")), data).expect("写样本 WAV");
    }
    let mut sfz = String::new();
    for i in 0..REGIONS {
        sfz.push_str(&format!(
            "<region> sample=s{i:04}.wav key={}\n",
            36 + (i % 61)
        ));
    }
    let path = dir.join("small.sfz");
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
        std::thread::sleep(Duration::from_millis(100));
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
        let row = format!(
            "{} | state={:?} | text={:?} | succeeded={} | details_available={} | details_rows={} | status={:?}",
            label,
            host::sfz_load_state(),
            ui.get_module_status_text().to_string(),
            ui.get_module_status_succeeded(),
            ui.get_sfz_load_details_available(),
            ui.get_sfz_load_details_rows().row_count(),
            ui.get_module_status().to_string(),
        );
        println!("[t2016176] {row}");
        row
    }

    fn shot(&mut self, name: &str) {
        if let Ok(img) = self.port.window().capture() {
            let bytes = encode_rgb8(&img);
            let _ = std::fs::write(self.out.join(name), bytes);
        }
    }

    /// 跑一次装载；`dismiss` 为 true 时在 pending 态把 text 置空（Slint × 的精确语义）。
    /// 断言：drain 后完成态正常，且定时器两跳后完成态仍保持。
    fn run_load(&mut self, label: &str, dismiss: bool) {
        let t0 = Instant::now();
        self.port.ui().invoke_load_sfz();
        let pending = wait_until(Duration::from_secs(15), || {
            self.port
                .ui()
                .get_module_status_text()
                .to_string()
                .contains("加载中")
        });
        assert!(pending, "{label}: pending 回执未出现");
        if dismiss {
            self.port.ui().set_module_status_text("".into());
            pump_for(Duration::from_millis(300));
            let after = self.snap(&format!("{label} AFTER-DISMISS"));
            assert!(
                after.contains("text=\"\""),
                "{label}: dismiss 后 text 应为空，实际：{after}"
            );
        }
        let ready = wait_until(Duration::from_secs(120), || {
            !matches!(host::sfz_load_state(), SfzLoadState::Loading { .. })
        });
        assert!(ready, "{label}: 后台线程未在 120 秒内完成装载");
        // 直接驱动生产 drain 回调（harness 无事件循环，见文件头说明）。
        self.port.ui().invoke_load_sfz_drain_requested();
        pump_for(Duration::from_millis(500));
        let final_row = self.snap(&format!("{label} FINAL"));
        assert!(
            final_row.contains("装载音源 完成"),
            "{label}: drain 后应显示“装载音源 完成”，实际：{final_row}"
        );
        assert!(
            final_row.contains("succeeded=true") && final_row.contains("details_available=true"),
            "{label}: drain 后成功位与详情应可用，实际：{final_row}"
        );
        self.shot(&format!("{label}-final.png"));
        // 定时器观察：快进 700 帧（5 秒间隔 = 312 帧），覆盖自动保存两跳以上。
        for i in 0..700 {
            yeban_app::ui_scheduler::pump();
            if i % 100 == 99 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let observed = self.snap(&format!("{label} OBSERVED-AFTER-TIMERS"));
        self.shot(&format!("{label}-observed.png"));
        assert!(
            observed.contains("装载音源 完成"),
            "{label}: 自动保存定时器跳过后，完成态必须保持“装载音源 完成”，实际：{observed}"
        );
        assert!(
            !observed.contains("上一步操作没做成"),
            "{label}: 自动保存定时器不得把完成态覆盖成泛化失败，实际：{observed}"
        );
        assert!(
            observed.contains("details_available=true"),
            "{label}: 自动保存定时器跳过后，SFZ 详情入口必须仍可用，实际：{observed}"
        );
        println!(
            "[t2016176] {label}: OK（{}ms，drain 完成 + 定时器两跳后仍保持）",
            t0.elapsed().as_millis()
        );
    }
}

#[test]
fn dismiss_then_complete_survives_autosave_ticks() {
    let sfz = write_sfz_fixture();
    let out = std::env::temp_dir().join(format!("yeban-t2016176-out-{}", std::process::id()));
    std::fs::create_dir_all(&out).expect("建输出目录");
    println!("[t2016176] sfz={} out={}", sfz.display(), out.display());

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
        UndoSession::open("t2016176", "ui-test", project.clone(), 1).expect("测试工程必须能开会话");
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
    // 接入自动保存定时器（真实 app 同款）：间隔压到 5 秒最小值，
    // 无磁盘落点 → 每跳走 no-active-project 分支（修复前会覆盖完成回执）。
    // SAFETY: 本 test 单线程跑，set_var 在接线前完成。
    unsafe {
        std::env::set_var("YEBAN_AUTOSAVE_INTERVAL_SECS", "5");
    }
    host::wire_autosave_and_recovery(port.ui(), &undo, None, 0);
    let _ = port.window().capture().expect("预热截图");

    let mut fx = Fixture { port, out };
    // 路径 A：装载中收起提示，完成后定时器两跳仍须显示完成 + 详情可用。
    fx.run_load("load1-dismiss", true);
    // 污染检查：随后一次不碰提示的正常装载，同样不得被定时器污染。
    fx.run_load("load2-control", false);
    println!("[t2016176] DONE dismiss + control 两次装载均保持完成态");
}
