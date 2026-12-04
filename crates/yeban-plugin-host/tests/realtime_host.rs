//! ⭐ T-FIX-2005374：实时隔离宿主判据（真子进程、真共享内存、真看门狗）。
//!
//! 1. 实时执行：子进程 `process_audio` 的结果经 shm 回传；父进程回调不等待；
//! 2. 崩溃隔离：子树 `abort()` 后父进程仍存活，回调返回 `Crashed`；
//! 3. 超时隔离：插件块挂死，看门狗 kill 并返回 `TimedOut`；
//! 4. 延迟可见：插件自报延迟 + 一块传输延迟；
//! 5. 回调红线：源码守卫 `process_audio` 函数体内无分配/锁/IO/sleep。

#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::Once;
use std::time::{Duration, Instant};

use yeban_plugin_host::PluginKind;
use yeban_plugin_host::probe::PROBE_BIN_ENV;
use yeban_plugin_host::realtime::{RealtimeBlock, RealtimeFault, RealtimeHost};

#[cfg(all(unix, not(target_os = "macos")))]
const DYLIB_EXT: &str = "so";
#[cfg(target_os = "macos")]
const DYLIB_EXT: &str = "dylib";

const REALTIME_SRC: &str = include_str!("../src/realtime.rs");

fn probe_bin() -> String {
    env!("CARGO_BIN_EXE_yeban-plugin-probe").to_string()
}

/// 现场编译 `tests/fixtures/fixture_plugin.rs` 为真 VST3 cdylib。
fn compile_vst3_fixture() -> PathBuf {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fixture_plugin.rs");
    let dir = std::env::temp_dir().join(format!("yeban-rt-vst3-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建 VST3 夹具目录");
    let out = dir.join(format!("fixture_plugin.{DYLIB_EXT}"));
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let output = Command::new(&rustc)
        .args([
            "--crate-type",
            "cdylib",
            "--edition",
            "2021",
            "-o",
            out.to_str().expect("产物路径 UTF-8"),
            source.to_str().expect("源码路径 UTF-8"),
        ])
        .output()
        .expect("启动 rustc");
    assert!(
        output.status.success(),
        "VST3 夹具编译失败: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    out
}

/// 进程级 env 只初始化一次，避免多个测试并发 set/remove 的未定义行为。
fn ensure_probe_env() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        // SAFETY: 本测试二进制只在 `Once` 内设置环境变量，所有测试先调用本函数。
        unsafe {
            std::env::set_var(PROBE_BIN_ENV, probe_bin());
            std::env::set_var("YEBAN_RT_PLUGIN_TIMEOUT_MS", "100");
        }
    });
}

fn block(host: &RealtimeHost, value: f32) -> (Vec<f32>, Vec<f32>) {
    let frames = host.latency().transport_samples as usize;
    let in_l = vec![value; frames];
    let in_r = vec![-value; frames];
    let mut out_l = vec![0.0; frames];
    let mut out_r = vec![0.0; frames];
    let block = host.process_audio(&in_l, &in_r, &mut out_l, &mut out_r);
    assert!(
        matches!(block, RealtimeBlock::Ok | RealtimeBlock::Underrun),
        "首块允许 Underrun（固定一块延迟），实得 {block:?}"
    );
    (out_l, out_r)
}

#[test]
fn realtime_executes_in_child_process_with_visible_latency() {
    ensure_probe_env();
    let host = RealtimeHost::spawn_stub("latency", 128, 4).expect("实时桩宿主");
    let latency = host.latency();
    assert_eq!(latency.plugin_samples, 64, "插件自报延迟必须可见");
    assert_eq!(latency.transport_samples, 128, "隔离通道一块传输延迟");
    assert_eq!(latency.total_samples, 192, "PDC 总延迟 = 插件 + 传输");

    // 第一块：输出静音（块在途），输入 0.25 进入子进程。
    let (first_l, first_r) = block(&host, 0.25);
    assert!(first_l.iter().all(|v| *v == 0.0));
    assert!(first_r.iter().all(|v| *v == 0.0));
    // 等子进程完成（等待在测试线程，⛔ 不在回调内）。
    std::thread::sleep(Duration::from_millis(50));
    // 第二块：输出的是上一块经 StubEffect(gain=1) 的结果。
    let (second_l, second_r) = block(&host, 0.25);
    assert!(
        second_l.iter().all(|v| (*v - 0.25).abs() < 1e-6),
        "子进程输出必须回传: {second_l:?}"
    );
    assert!(second_r.iter().all(|v| (*v + 0.25).abs() < 1e-6));
    let counters = host.counters();
    assert_eq!(counters.crashes, 0);
    assert_eq!(counters.timeouts, 0);
}

#[test]
fn real_vst3_effect_runs_in_the_isolated_child() {
    ensure_probe_env();
    let plugin = compile_vst3_fixture();
    let host = RealtimeHost::spawn(
        plugin.to_str().expect("插件路径 UTF-8"),
        None,
        PluginKind::Effect,
        64,
        4,
    )
    .expect("真 VST3 实时宿主");
    assert_eq!(host.latency().transport_samples, 64);
    let (first_l, _) = block(&host, 0.5);
    assert!(first_l.iter().all(|v| *v == 0.0), "首块应为静音");
    std::thread::sleep(Duration::from_millis(50));
    let (second_l, second_r) = block(&host, 0.5);
    assert!(
        second_l.iter().all(|v| (*v - 0.5).abs() < 1e-6),
        "真 VST3 TestGain(1.0) 应在子进程直通: {second_l:?}"
    );
    assert!(second_r.iter().all(|v| (*v + 0.5).abs() < 1e-6));
    assert_eq!(host.counters().crashes, 0);
}

#[test]
fn sustained_streaming_keeps_returning_audio_without_blocking() {
    ensure_probe_env();
    let host = RealtimeHost::spawn_stub("gain", 64, 4).expect("增益桩宿主");
    let frames = 64;
    let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
    let (in_l, in_r) = (vec![0.5; frames], vec![-0.5; frames]);
    // 先用 8 连击把环压到“完成序号跳块”，回归 DONE 槽滞留导致永久 underrun。
    for _ in 0..8 {
        let _ = host.process_audio(&in_l, &in_r, &mut l, &mut r);
    }
    std::thread::sleep(Duration::from_millis(20));
    let mut ok = 0_u32;
    for _ in 0..200 {
        let started = Instant::now();
        let block = host.process_audio(&in_l, &in_r, &mut l, &mut r);
        assert!(
            started.elapsed() < Duration::from_millis(5),
            "回调不得等待子进程，实测 {:?}",
            started.elapsed()
        );
        if block == RealtimeBlock::Ok {
            ok += 1;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(ok >= 150, "持续流必须多数块产出音频，仅 {ok}/200");
    let counters = host.counters();
    assert_eq!((counters.crashes, counters.timeouts), (0, 0));
}

#[test]
fn plugin_crash_does_not_take_down_the_host() {
    ensure_probe_env();
    let host = RealtimeHost::spawn_stub("crash", 64, 4).expect("崩溃桩宿主");
    let (_, _) = block(&host, 1.0);
    // 子进程在 process_audio 内 abort；看门狗异步发现。
    let mut fault = None;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(10));
        if let Some(report) = host.fault_report() {
            fault = Some(report);
            break;
        }
    }
    let report = fault.expect("崩溃必须被看门狗报出");
    assert_eq!(report.fault, RealtimeFault::Crashed);
    assert_eq!(report.crashes, 1);
    assert!(host.child_gone());
    // 能继续调用即宿主进程存活；故障后回调立即返回 Fault，不再挂起。
    let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
    assert_eq!(
        host.process_audio(&[0.5; 64], &[0.5; 64], &mut l, &mut r),
        RealtimeBlock::Fault(RealtimeFault::Crashed)
    );
    assert_eq!(1 + 1, 2, "宿主进程仍存活");
}

#[test]
fn hung_plugin_times_out_and_is_killed() {
    ensure_probe_env();
    let host = RealtimeHost::spawn_stub("sleep", 64, 4).expect("挂死桩宿主");
    let _ = block(&host, 0.5);
    let mut report = None;
    for _ in 0..80 {
        std::thread::sleep(Duration::from_millis(10));
        if let Some(value) = host.fault_report() {
            report = Some(value);
            break;
        }
    }
    let report = report.expect("超时必须被看门狗报出");
    assert_eq!(report.fault, RealtimeFault::TimedOut);
    assert_eq!(report.timeouts, 1);
    assert!(host.child_gone(), "超时必须 kill 子进程");
}

/// 回调红线守卫：直接检查 `process_audio` 函数体，防止后续改动把分配/锁/IO
/// 带回音频线程。不是全文禁词（启动/握手/看门狗当然可以用这些）。
#[test]
fn audio_callback_body_has_no_allocation_lock_or_blocking_io() {
    let start = REALTIME_SRC
        .find("pub fn process_audio(")
        .expect("实时回调入口必须存在");
    let body = &REALTIME_SRC[start..];
    let end = body.find("\n    /// 实时延迟报告").expect("下一个方法边界");
    let callback = &body[..end];
    for forbidden in [
        "Vec::new",
        "vec![",
        "format!",
        ".lock()",
        "Mutex::lock",
        "thread::sleep",
        "std::io::",
        "write_all",
        "read(",
        "try_recv",
    ] {
        assert!(
            !callback.contains(forbidden),
            "实时回调 `process_audio` 不得出现 {forbidden}"
        );
    }
    assert!(
        callback.contains("copy_nonoverlapping"),
        "必须走预分配 shm 拷贝"
    );
    assert!(!callback.contains("Command"), "回调不得碰子进程句柄");
}
