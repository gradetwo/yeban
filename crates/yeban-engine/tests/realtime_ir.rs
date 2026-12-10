//! 实时侧 P1 真实 IR 判据：`EngineSnapshot` 建链时能按设备 `ir_asset` 从资产池
//! 烘焙真实 IR，覆盖参数化合成 IR；解析失败时回退合成 IR。与离线渲染同口径。

mod support;

use support::bare_track_project;
use yeban_engine::snapshot::EngineSnapshot;
use yeban_model::{DeviceDefinition, DeviceKind, ParameterValue};

const SR: u32 = 48_000;
const HASH: &str = "aabbccdd";

/// 手工构造 16-bit PCM 单声道 WAV（无第三方依赖）。
fn wav_ir(frames: usize, rate: u32) -> Vec<u8> {
    let mut w = Vec::new();
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&((36 + frames * 2) as u32).to_le_bytes());
    w.extend_from_slice(b"WAVE");
    w.extend_from_slice(b"fmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(rate * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&((frames * 2) as u32).to_le_bytes());
    for i in 0..frames {
        let env = 1.0 - i as f32 / frames as f32;
        let s = ((env * 0.5 * i8::MAX as f32) as i16).to_le_bytes();
        w.extend_from_slice(&s);
    }
    w
}

/// 一台卷积设备（带 `ir_asset` 引用）挂到 MIDI 轨上；返回 (工程, 轨 id)。
fn project_with_conv_ir(ir_asset: Option<&str>) -> (yeban_model::YebanProjectV1, yeban_model::EntityId) {
    let mut fx = bare_track_project();
    let track = fx.track;
    let entry = fx
        .project
        .tracks
        .get_mut(&track)
        .expect("夹具必须含那条轨");
    entry.devices.push(DeviceDefinition {
        id: yeban_model::EntityId::new(),
        name: "Conv".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![
            ParameterValue {
                name: "conv_dry".to_owned(),
                value: 1.0,
                unit: None,
            },
            ParameterValue {
                name: "conv_wet".to_owned(),
                value: 0.2,
                unit: None,
            },
        ],
        latency_samples: 0,
        plugin: None,
        ir_asset: ir_asset.map(str::to_owned),
    });
    (fx.project, track)
}

/// 轨上首条卷积计划的 IR 帧数（实时快照投影口径）。
fn conv_ir_frames(
    project: &yeban_model::YebanProjectV1,
    track: yeban_model::EntityId,
    with_ir: bool,
) -> Option<usize> {
    let wav = wav_ir(12_000, SR); // 0.25s @48k
    let resolver = |h: &str| (h == HASH).then(|| wav.clone());
    let snapshot = if with_ir {
        EngineSnapshot::from_project_with_ir(project, 1, &resolver).expect("带 IR 投影应成功")
    } else {
        EngineSnapshot::from_project(project, 1).expect("普通投影应成功")
    };
    snapshot
        .inserts()
        .get(&track)
        .and_then(|insert| insert.convolution().first())
        .map(|plan| plan.ir_frames())
}

#[test]
fn realtime_snapshot_bakes_real_ir_from_asset() {
    let (project, track) = project_with_conv_ir(Some(HASH));
    let plain = conv_ir_frames(&project, track, false).expect("卷积设备应被投影");
    let real = conv_ir_frames(&project, track, true).expect("卷积设备应被投影");
    // 合成 IR 默认 0.1s ≈ 4800 帧；真实 IR 0.25s ≈ 12000 帧（经首波裁剪仍 ≥ 11000）。
    assert_ne!(real, plain, "真实 IR 应覆盖合成 IR: real={real} plain={plain}");
    assert!(real >= 11_000, "真实 IR 应保留 WAV 长度: {real}");
}

#[test]
fn realtime_snapshot_falls_back_to_synth_when_ir_unresolvable() {
    // ir_asset 存在但资产池里没有这份字节 ⇒ resolver 返回 None ⇒ 回退合成 IR。
    let (project, track) = project_with_conv_ir(Some("deadbeef"));
    let plain = conv_ir_frames(&project, track, false).expect("卷积设备应被投影");
    // with_ir 路径下 resolver 只认 HASH，这里的 hash 解析不出 ⇒ 应与普通投影一致。
    let with_ir = conv_ir_frames(&project, track, true).expect("卷积设备应被投影");
    assert_eq!(
        with_ir, plain,
        "解析失败应回退合成 IR: with_ir={with_ir} plain={plain}"
    );
}

#[test]
fn realtime_snapshot_without_ir_asset_unchanged() {
    // 没有 ir_asset 的设备：带不带 resolver 都走合成 IR，逐位一致。
    let (project, track) = project_with_conv_ir(None);
    let plain = conv_ir_frames(&project, track, false).expect("卷积设备应被投影");
    let with_ir = conv_ir_frames(&project, track, true).expect("卷积设备应被投影");
    assert_eq!(with_ir, plain);
}

#[test]
fn realtime_runtime_arms_real_ir_into_convolution_pool() {
    use yeban_engine::meter::meter_channel;
    use yeban_engine::ring::event_channel;
    use yeban_engine::rt::EngineRuntime;
    use yeban_engine::snapshot::{SnapshotSlot, retire_channel};

    let wav = wav_ir(12_000, SR);
    let resolver = |h: &str| (h == HASH).then(|| wav.clone());
    let (project, track) = project_with_conv_ir(Some(HASH));
    let snapshot = EngineSnapshot::from_project_with_ir(&project, 1, &resolver)
        .expect("带 IR 投影应成功");

    let slot = SnapshotSlot::new(snapshot);
    let (retire, _retire_queue) = retire_channel(64);
    let (_sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(8192);
    let mut runtime = EngineRuntime::new(&slot, retire, receiver, publisher);

    // process_quantum 首次触发快照武装：卷积池按 plan.ir() 装载真实 IR。
    let mut output = vec![0.0f32; 128 * 2];
    runtime.process_quantum(&mut output, 1);

    let armed = runtime
        .armed_convolution_ir_frames(&track)
        .expect("该轨应武装进卷积池");
    assert!(
        armed >= 11_000,
        "运行态卷积池应装载真实 IR（≈12000 帧），而不是合成 IR（4800 帧）: armed={armed}"
    );
}
