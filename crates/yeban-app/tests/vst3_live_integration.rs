//! T-FIX-2012319：VST3 实时适配器的端到端判据（真 VST3、真隔离子进程、真 PDC）。
#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use yeban_app::bridge::demo_project;
use yeban_app::vst3_live::arm_first_vst3_effect;
use yeban_engine::snapshot::EngineSnapshot;
use yeban_model::{DeviceDefinition, DeviceKind, PluginBinding};
use yeban_plugin_host::PluginState;
use yeban_plugin_host::probe::PROBE_BIN_ENV;

#[cfg(all(unix, not(target_os = "macos")))]
const DYLIB_EXT: &str = "so";
#[cfg(target_os = "macos")]
const DYLIB_EXT: &str = "dylib";

fn compile_vst3_fixture() -> PathBuf {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../yeban-plugin-host/tests/fixtures/fixture_plugin.rs");
    let dir = std::env::temp_dir().join(format!("yeban-app-vst3-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建 VST3 夹具目录");
    let out = dir.join(format!("fixture_plugin_{DYLIB_EXT}.vst3"));
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let output = Command::new(rustc)
        .args([
            "--crate-type",
            "cdylib",
            "--edition",
            "2021",
            "-o",
            out.to_str().expect("产物路径"),
            source.to_str().expect("源码路径"),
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

#[test]
fn vst3_live_effect_executes_reports_pdc_and_passes_audio() {
    let probe = std::env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .join("target/debug/yeban-plugin-probe");
    assert!(
        probe.is_file(),
        "先构建 yeban-plugin-probe: {}",
        probe.display()
    );
    // SAFETY: 本测试二进制只有一个测试写这个进程级 env。
    unsafe {
        std::env::set_var(PROBE_BIN_ENV, &probe);
        std::env::set_var("YEBAN_RT_PLUGIN_TIMEOUT_MS", "500");
    }

    let plugin = compile_vst3_fixture();
    let mut project = demo_project();
    let track = project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != project.master_bus_track_id)
        .expect("demo 工程至少一条非主总线轨");
    project
        .tracks
        .get_mut(&track)
        .expect("轨存在")
        .devices
        .push(DeviceDefinition {
            name: "VST3 TestGain".into(),
            kind: DeviceKind::ExternalEffect,
            plugin: Some(PluginBinding {
                path: plugin.to_string_lossy().into_owned(),
                class: None,
                // 夹具状态就是一个 f32 gain；0.5 证明 RESTORE 在 ACT 前真的生效。
                state: PluginState {
                    processor: 0.5_f32.to_le_bytes().to_vec(),
                    controller: Vec::new(),
                }
                .encode(),
            }),
            latency_samples: 0,
            ..DeviceDefinition::default()
        });

    let snapshot = EngineSnapshot::from_project(&project, 1).expect("投影快照");
    let base_latency = snapshot.pdc().total_latency();
    let (snapshot, live) = arm_first_vst3_effect(&project, snapshot, None).expect("装载 VST3");
    let live = live.expect("工程里有一台 VST3");
    assert_eq!(live.3, 128, "夹具零延迟 + 一块传输 = 128");
    assert_eq!(
        snapshot.pdc().total_latency(),
        base_latency + 128,
        "运输延迟必须进 PDC"
    );

    let slot = &live.1;
    let mut left = vec![0.5; 128];
    let mut right = vec![-0.5; 128];
    assert!(
        slot.process(128, &mut left, &mut right),
        "首块允许 underrun"
    );
    assert!(
        left.iter().all(|v| *v == 0.0),
        "首块必须是固定一块延迟的静音"
    );
    std::thread::sleep(Duration::from_millis(50));
    left.fill(0.5);
    right.fill(-0.5);
    assert!(slot.process(128, &mut left, &mut right), "第二块必须回传");
    assert!(
        left.iter().all(|v| (*v - 0.25).abs() < 1e-6),
        "VST3 gain=0.5 应输出 0.25: {left:?}"
    );
    assert!(right.iter().all(|v| (*v + 0.25).abs() < 1e-6));
    assert!(!slot.has_failed());
}
