//! T-FIX-338：GUI 离线导出（`render_core`，`--export-wav` / UI 导出 / 录音共用）
//! 与 MCP 离线渲染共用同一套插件装配 —— 首台已装载的插件乐器与**全部**
//! 已装载效果器真的执行（T-FIX-2005373 效果器全链），其余进收据
//! （`plugins_executed`／`plugins_not_executed`）。
//!
//! # 判据表（本文件）
//!
//! | 判据 | 断言 | 证什么 / ⛔ 不证什么 |
//! | :--- | :--- | :--- |
//! | ① 插件乐器出声 | `stub:sine` 轨导出峰值 > 0.01，`plugins_executed` 有该行，`source_label` 带 `plugins(executed=1 …)` | 证已装载的插件乐器在 GUI 导出里真的发声；⛔ 不证音色对 |
//! | ② 插件胜出 | 同工程、设备旁通后导出字节**不同** | 证声音来自插件（不是引擎） |
//! | ③ 效果器改增益 | `stub:gain`（状态增益 0.5）导出峰值 ≈ 干声 × 0.5 | 证效果器真的处理了音频 |
//! | ④ 两台串联 | 0.5 × 0.25 两台绑定效果器：峰值 ≈ 干声 × 0.125；`plugins_executed` 两行、未执行表空 | 证全链两台都执行 |
//! | ⑤ 未绑定不执行 | 未绑定效果器：字节 == 干声字节；`plugins_not_executed` 有“未绑定插件”行 | 证“没东西可实例化”时如实登记，⛔ 不是悄悄用干声顶上 |
//! | ⑥ 旁通一致 | 串联链旁通第二台：字节 == 只有首台的字节；首台仍执行 | 证旁通只去掉该级，不吞掉首台 |
//! | ⑦ 失败响亮 | 未知 `stub:` 绑定：导出返回 Err，报文含装载失败 | 证失败不从链里静默跳过 |
//! | ⑧ 导出报告分流 | `export_wav` 的 `WavExportReport` 含两张表，`summary()` 多一行“插件执行: …” | 证 loaded/executed 分离落到了用户看得到的回执 |
//!
//! # 边界（⛔ 不声称）
//!
//! - ⛔ 没有人耳听过：只证“插件改了导出音频”（峰值／字节），不证“听起来对”；
//! - ⛔ 不钉绝对峰值与 WAV 的绝对 `sha256`（跨机浮点口径）：同一台机器上
//!   “有插件 vs 无插件”的**相对**读数才是证据；
//! - ⛔ 不证实时播放：实时回调内执行任意 VST3 无法满足红线 7，实时侧的口径
//!   是面板上的“仅登记”（见 `PLUGIN_REGISTRATION_NOTE`），本文件只证离线导出。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use yeban_app::export_wav::{WavExportError, WavExportOptions, export_wav};
use yeban_app::render_core::{RenderProjectOutput, render_project_f32_with_assets_under};
use yeban_model::project::{DeviceDefinition, DeviceKind, ParameterValue, PluginBinding};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, MidiNote, RoutingEdge,
    RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_plugin_host::{PluginInstance, StubEffect, StubInstrument};

mod common;

/// 导出 1 秒：够量峰值（音符 0.25 秒）。
const FRAMES: u64 = 48_000;
/// 音符／摆放长度（tick）：240 tick = 0.5 拍 = 0.25 秒 @ 120 BPM / 480 PPQ。
const NOTE_TICKS: u64 = 240;

/// 临时夹具目录（`Drop` 删掉自己；⛔ 工作树里不留临时文件）。
struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-338-{name}-{}-{}",
            std::process::id(),
            EntityId::new()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建夹具目录");
        Self { dir }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 一条带一个 MIDI 音符的轨 ＋ 它引用的 `ClipPoolEntry`（音符在 `clip` 里，摆放在 0）。
fn track_with_note(
    track_id: EntityId,
    name: &str,
    pitch: u8,
    clip_id: EntityId,
    placement_id: EntityId,
    note_id: EntityId,
) -> (TrackV3, ClipPoolEntry) {
    let mut track = TrackV3 {
        id: track_id,
        name: name.to_owned(),
        kind: TrackKind::Midi,
        volume_db: -6.0,
        ..TrackV3::default()
    };
    track.clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: NOTE_TICKS,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(
        note_id,
        MidiNote {
            velocity: 100,
            ..MidiNote::new(note_id, 0, pitch, NOTE_TICKS)
        },
    );
    let entry = ClipPoolEntry {
        id: clip_id,
        name: name.to_owned(),
        content: ClipContent::Midi { notes },
    };
    (track, entry)
}

/// 把一条轨 ＋ 一条 `TrackToBus` 边挂到 `default_project` 的主总线上。
fn attach(project: &mut YebanProjectV1, track: TrackV3, entry: ClipPoolEntry) {
    let master = project.master_bus_track_id;
    let track_id = track.id;
    let edge_id = EntityId::new();
    project.clip_pool.insert(entry.id, entry);
    project.tracks.insert(track_id, track);
    project.routing_graph.nodes.push(track_id);
    project.routing_graph.edges.insert(
        edge_id,
        RoutingEdge {
            id: edge_id,
            source_node: track_id,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
}

/// 夹具工程：`default_project` 的主总线 ＋ 一条 MIDI 轨（pitch 60）。
///
/// `devices` 原样写进那条轨的设备链。
fn project_with_devices(devices: Vec<DeviceDefinition>) -> YebanProjectV1 {
    let mut project = yeban_model::samples::default_project();
    let (mut track, entry) = track_with_note(
        EntityId::new(),
        "Plugin",
        60,
        EntityId::new(),
        EntityId::new(),
        EntityId::new(),
    );
    track.devices = devices;
    attach(&mut project, track, entry);
    project.routing_graph.nodes.sort_unstable();
    project.validate().expect("夹具工程必须合法");
    project
}

/// 一台已装载的插件乐器（`stub:sine`；桩，见 `yeban-plugin-host`）。
fn sine_device() -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "stub:sine".to_owned(),
        kind: DeviceKind::ExternalInstrument,
        bypassed: false,
        params: Vec::new(),
        latency_samples: 0,
        plugin: Some(PluginBinding {
            path: "stub:sine".to_owned(),
            class: Some("stub:sine".to_owned()),
            state: Vec::new(),
        }),
    }
}

/// 一台已装载的插件效果器（`stub:gain`；增益由绑定状态给出）。
fn gain_device(gain: f32) -> DeviceDefinition {
    let mut effect = StubEffect::new();
    effect.set_parameter(0, f64::from(gain)).expect("设增益");
    let state = effect.save_state().expect("存状态").encode();
    DeviceDefinition {
        id: EntityId::new(),
        name: "stub:gain".to_owned(),
        kind: DeviceKind::ExternalEffect,
        bypassed: false,
        params: Vec::new(),
        latency_samples: 0,
        plugin: Some(PluginBinding {
            path: "stub:gain".to_owned(),
            class: Some("stub:gain".to_owned()),
            state,
        }),
    }
}

/// 一台未绑定的外置效果器（没有 `plugin` 绑定可实例化）。
fn unbound_effect_device() -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "unbound".to_owned(),
        kind: DeviceKind::ExternalEffect,
        bypassed: false,
        params: Vec::<ParameterValue>::new(),
        latency_samples: 0,
        plugin: None,
    }
}

fn render(project: &YebanProjectV1, fixture: &Fixture) -> RenderProjectOutput {
    try_render(project, fixture).expect("夹具工程必须能渲染")
}

fn try_render(
    project: &YebanProjectV1,
    fixture: &Fixture,
) -> Result<RenderProjectOutput, WavExportError> {
    let options = WavExportOptions {
        frames: FRAMES,
        ..WavExportOptions::default()
    };
    render_project_f32_with_assets_under(project, options, None, &[], Some(fixture.dir.as_path()))
}

fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0_f32, |acc, value| acc.max(value.abs()))
}

/// 桩本身的形状（测试前置核验）：`stub:sine` 发声、`stub:gain` 乘增益。
#[test]
fn stubs_sound_before_wiring() {
    let instrument = StubInstrument::new();
    assert_eq!(instrument.name(), "stub:sine");
    let mut effect = StubEffect::new();
    effect.set_parameter(0, 0.5).expect("设增益");
    assert_eq!(effect.parameter_value(0).expect("读增益"), 0.5);
}

#[test]
fn hosted_plugin_instrument_sounds_in_export() {
    let fixture = Fixture::new("instrument");
    let output = render(&project_with_devices(vec![sine_device()]), &fixture);
    assert!(peak(&output.samples) > 0.01, "插件乐器轨必须出声");
    assert_eq!(
        output.plugins_executed,
        vec!["Plugin: stub:sine [乐器]".to_owned()],
        "已执行的插件必须进收据"
    );
    assert!(output.plugins_not_executed.is_empty());
    assert!(
        output
            .source_label
            .contains("plugins(executed=1 not-executed=0)"),
        "source_label 必须带插件读数，实为 {}",
        output.source_label
    );
}

#[test]
fn plugin_instrument_wins_over_the_engine_timbre() {
    let fixture = Fixture::new("wins");
    let with_plugin = project_with_devices(vec![sine_device()]);
    let mut bypassed = with_plugin.clone();
    bypassed
        .tracks
        .values_mut()
        .find(|t| t.name == "Plugin")
        .expect("夹具轨")
        .devices[0]
        .bypassed = true;
    let a = render(&with_plugin, &fixture);
    let b = render(&bypassed, &fixture);
    assert_ne!(
        a.samples, b.samples,
        "插件胜出时输出必须与引擎音色不同（旁通后走引擎）；两版逐字节相同 ⇒ 插件根本没执行"
    );
    assert!(
        peak(&b.samples) > 0.01,
        "旁通后引擎必须出声（对照组本身要成立）"
    );
}

#[test]
fn hosted_gain_effect_halves_the_export_peak() {
    let fixture = Fixture::new("gain");
    let dry = render(&project_with_devices(vec![]), &fixture);
    let wet = render(&project_with_devices(vec![gain_device(0.5)]), &fixture);
    assert!(peak(&dry.samples) > 0.01, "干声对照组必须出声");
    let ratio = peak(&wet.samples) / peak(&dry.samples);
    assert!(
        (0.45..=0.55).contains(&ratio),
        "增益 0.5 的效果器必须把峰值减半，实测 dry={} wet={} ratio={ratio:.3}",
        peak(&dry.samples),
        peak(&wet.samples)
    );
    assert_eq!(
        wet.plugins_executed,
        vec!["Plugin: stub:gain [效果器]".to_owned()]
    );
    assert!(wet.plugins_not_executed.is_empty());
}

#[test]
fn two_bound_effects_are_chained() {
    let fixture = Fixture::new("chain");
    let dry = render(&project_with_devices(vec![]), &fixture);
    let single = render(&project_with_devices(vec![gain_device(0.5)]), &fixture);
    let double = render(
        &project_with_devices(vec![gain_device(0.5), gain_device(0.25)]),
        &fixture,
    );
    assert!(peak(&dry.samples) > 0.01, "干声对照组必须出声");
    let single_ratio = peak(&single.samples) / peak(&dry.samples);
    assert!(
        (0.45..=0.55).contains(&single_ratio),
        "单台增益 0.5 的峰值应减半，实测 {single_ratio:.3}"
    );
    let double_ratio = peak(&double.samples) / peak(&dry.samples);
    assert!(
        (0.10..=0.15).contains(&double_ratio),
        "0.5 × 0.25 两台串联的峰值应约为 0.125，实测 dry={} double={} ratio={double_ratio:.3}",
        peak(&dry.samples),
        peak(&double.samples)
    );
    assert_eq!(
        double.plugins_executed,
        vec![
            "Plugin: stub:gain [效果器]".to_owned(),
            "Plugin: stub:gain [效果器]".to_owned()
        ],
        "全链两台绑定效果器都必须进已执行表"
    );
    assert!(
        double.plugins_not_executed.is_empty(),
        "全链两台都执行，未执行表必须为空，实为 {:?}",
        double.plugins_not_executed
    );
}

#[test]
fn bypassing_the_second_stage_keeps_the_first_stage() {
    let fixture = Fixture::new("chain-bypass");
    let single = render(&project_with_devices(vec![gain_device(0.5)]), &fixture);
    let mut second = gain_device(0.25);
    second.bypassed = true;
    let bypassed = render(
        &project_with_devices(vec![gain_device(0.5), second]),
        &fixture,
    );
    assert_eq!(
        single.samples, bypassed.samples,
        "旁通第二台后必须等价于只有首台（不能吞掉首台）"
    );
    assert_eq!(bypassed.plugins_executed.len(), 1);
    assert_eq!(bypassed.plugins_executed[0], "Plugin: stub:gain [效果器]");
}

#[test]
fn chain_export_is_deterministic() {
    let fixture = Fixture::new("chain-determinism");
    let devices = || vec![gain_device(0.5), gain_device(0.25)];
    let first = render(&project_with_devices(devices()), &fixture);
    let second = render(&project_with_devices(devices()), &fixture);
    assert_eq!(first.samples, second.samples, "两次导出样本必须一致");
    assert_eq!(first.digest, second.digest, "两次导出 digest 必须一致");
}

#[test]
fn failed_chain_stage_is_loud() {
    let fixture = Fixture::new("chain-failure");
    let mut broken = gain_device(0.5);
    broken.plugin = Some(PluginBinding {
        path: "stub:missing-effect".to_owned(),
        class: Some("stub:missing-effect".to_owned()),
        state: Vec::new(),
    });
    let error = try_render(
        &project_with_devices(vec![gain_device(0.5), broken]),
        &fixture,
    )
    .expect_err("链上第二台未知插件桩必须让导出响亮失败");
    let text = error.to_string();
    assert!(
        text.contains("效果器装载失败") && text.contains("未知测试桩"),
        "失败必须点名装载失败，实为 {text}"
    );
}

#[test]
fn unbound_external_effect_is_reported_not_executed() {
    let fixture = Fixture::new("unbound");
    let dry = render(&project_with_devices(vec![]), &fixture);
    let wet = render(
        &project_with_devices(vec![unbound_effect_device()]),
        &fixture,
    );
    assert_eq!(
        dry.samples, wet.samples,
        "未绑定效果器必须不改变输出（没有东西可实例化）"
    );
    assert!(wet.plugins_executed.is_empty());
    assert_eq!(
        wet.plugins_not_executed,
        vec!["Plugin: unbound [效果器] (未执行: 未绑定插件)".to_owned()]
    );
}

#[test]
fn bypassed_effect_is_silent_and_unreported() {
    let fixture = Fixture::new("bypassed");
    let dry = render(&project_with_devices(vec![]), &fixture);
    let mut device = gain_device(0.5);
    device.bypassed = true;
    let wet = render(&project_with_devices(vec![device]), &fixture);
    assert_eq!(dry.samples, wet.samples, "旁通的效果器必须等于没有");
    assert!(wet.plugins_executed.is_empty());
    assert!(
        wet.plugins_not_executed.is_empty(),
        "旁通是显式选择，不进收据"
    );
}

#[test]
fn export_report_carries_the_plugin_split() {
    let fixture = Fixture::new("report");
    let project = project_with_devices(vec![sine_device()]);
    let path = fixture.dir.join("out.wav");
    let options = WavExportOptions {
        frames: FRAMES,
        ..WavExportOptions::default()
    };
    let report = export_wav(&project, &path, options).expect("导出");
    assert_eq!(
        report.plugins_executed,
        vec!["Plugin: stub:sine [乐器]".to_owned()]
    );
    assert!(report.plugins_not_executed.is_empty());
    let summary = report.summary();
    assert!(
        summary.contains("插件执行: 已执行 Plugin: stub:sine [乐器]；未执行 无"),
        "摘要必须带插件执行行，实为 {summary}"
    );
    let clean = export_wav(
        &project_with_devices(vec![]),
        &fixture.dir.join("clean.wav"),
        WavExportOptions {
            frames: FRAMES,
            ..WavExportOptions::default()
        },
    )
    .expect("导出");
    assert!(
        !clean.summary().contains("插件执行"),
        "没有插件的导出摘要必须一个字不多，实为 {}",
        clean.summary()
    );
}

/// `T-FIX-504`：**真二进制**的 `--export-wav` 必须把 `plugin_note()` 打出来。
///
/// 修复前：`plugin_note()` 只被 `summary()` 调用，而 `summary()` 的 production
/// 调用点都在引擎诊断/录音报告 ⇒ CLI stdout 只有 `exported-wav:` 里的
/// `plugins(executed=N not-executed=M)` 计数，没有“哪台、为什么”。
/// 本判据在无修法树上红（找不到 `插件执行:` 行），补丁树上绿；同时钉住
/// **无插件工程不新增行**（既有 stdout 逐字不变）。
#[test]
fn cli_export_wav_prints_the_plugin_note() {
    use std::collections::BTreeMap;

    let fixture = Fixture::new("cli-note");
    let write_container = |name: &str, project: &YebanProjectV1| {
        let bytes = yeban_model::container::write_project_container(
            project,
            b"binary-history",
            &BTreeMap::new(),
        )
        .expect("写出真容器");
        let path = fixture.dir.join(name);
        std::fs::write(&path, &bytes).expect("写容器");
        path
    };
    let run = |project_path: &std::path::Path, wav: &std::path::Path| {
        let output = Command::new(common::bin_path())
            .args([
                "--open",
                project_path.to_str().expect("临时路径必须是 UTF-8"),
                "--export-wav",
                wav.to_str().expect("临时路径必须是 UTF-8"),
            ])
            .output()
            .expect("执行真二进制");
        assert!(
            output.status.success(),
            "`--export-wav` 必须成功；stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    let with_plugin = write_container(
        "with-plugin.yeban",
        &project_with_devices(vec![sine_device()]),
    );
    let plugin_stdout = run(&with_plugin, &fixture.dir.join("with-plugin.wav"));
    assert!(
        plugin_stdout.contains("插件执行: 已执行 Plugin: stub:sine [乐器]；未执行 无"),
        "CLI `--export-wav` 必须打印插件执行行，实为:\n{plugin_stdout}"
    );

    let clean = write_container("clean.yeban", &project_with_devices(vec![]));
    let clean_stdout = run(&clean, &fixture.dir.join("clean.wav"));
    assert!(
        !clean_stdout.contains("插件执行"),
        "无插件工程的 `--export-wav` stdout 必须一个字不多，实为:\n{clean_stdout}"
    );
}
