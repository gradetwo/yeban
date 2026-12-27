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
fn project_with_conv_ir(
    ir_asset: Option<&str>,
) -> (yeban_model::YebanProjectV1, yeban_model::EntityId) {
    let mut fx = bare_track_project();
    let track = fx.track;
    let entry = fx.project.tracks.get_mut(&track).expect("夹具必须含那条轨");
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
                param_id: None,
            },
            ParameterValue {
                name: "conv_wet".to_owned(),
                value: 0.2,
                unit: None,
                param_id: None,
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
    assert_ne!(
        real, plain,
        "真实 IR 应覆盖合成 IR: real={real} plain={plain}"
    );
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
    let snapshot =
        EngineSnapshot::from_project_with_ir(&project, 1, &resolver).expect("带 IR 投影应成功");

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

#[test]
fn realtime_runtime_arms_amp_cab_builtin_ir_asset() {
    use yeban_engine::meter::meter_channel;
    use yeban_engine::ring::event_channel;
    use yeban_engine::rt::EngineRuntime;
    use yeban_engine::snapshot::{SnapshotSlot, retire_channel};

    let mut fx = bare_track_project();
    let track = fx.track;
    let entry = fx.project.tracks.get_mut(&track).expect("夹具必须含那条轨");
    entry.devices.push(DeviceDefinition {
        id: yeban_model::EntityId::new(),
        name: "AmpCab".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![
            ParameterValue {
                name: "amp_drive".to_owned(),
                value: 0.65,
                unit: None,
                param_id: None,
            },
            ParameterValue {
                name: "amp_cab_model".to_owned(),
                value: 1.0,
                unit: None,
                param_id: None,
            },
        ],
        latency_samples: 0,
        plugin: None,
        ir_asset: Some("ir:cab-4x12-v30".to_owned()),
    });

    // 内置 ir:<slug> 无需自定义资产池即可在实时快照中烘焙并武装到 AmpCab 池。
    let snapshot = EngineSnapshot::from_project(&fx.project, 1).expect("内置 IR 投影应成功");
    let baked = snapshot
        .inserts()
        .get(&track)
        .and_then(|insert| insert.amp_cab_ir().first())
        .and_then(|ir| ir.as_ref());
    assert!(
        baked.is_some(),
        "AmpCab 的内置 ir:cab-4x12-v30 应在快照中烘焙"
    );

    let slot = SnapshotSlot::new(snapshot);
    let (retire, _retire_queue) = retire_channel(64);
    let (_sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(8192);
    let mut runtime = EngineRuntime::new(&slot, retire, receiver, publisher);

    let mut output = vec![0.0f32; 128 * 2];
    runtime.process_quantum(&mut output, 1);

    assert_eq!(
        runtime.armed_amp_cab_has_custom_ir(&track),
        Some(true),
        "运行态 AmpCab 池应已武装真实 WAV 箱体 IR"
    );
}

#[test]
fn realtime_snapshot_derives_vocal_shifter_pdc_latency() {
    use support::{NoteSpec, two_track_project};

    let (mut project, shifted_track, dry_track) =
        two_track_project(&[NoteSpec::quarter(60)], &[NoteSpec::quarter(64)]);
    project
        .tracks
        .get_mut(&shifted_track)
        .expect("shifted track")
        .devices
        .push(DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "Vocal Shifter".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "vocal_shifter_pitch_st".to_owned(),
                    value: 12.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "vocal_shifter_mix".to_owned(),
                    value: 0.5,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        });

    let snapshot = EngineSnapshot::from_project(&project, 1).expect("快照应成功");
    let shifted_arrival = snapshot
        .pdc()
        .arrival(&shifted_track)
        .expect("shifted track 应参与 PDC");
    let dry_comp = snapshot
        .pdc()
        .compensation(&dry_track)
        .expect("dry parallel track 应参与 PDC");
    assert!(
        shifted_arrival >= 700,
        "VocalShifter 实时 PDC 到达延迟（48kHz 下约 770 帧）应 >= 700 帧，实际 {shifted_arrival}"
    );
    assert_eq!(
        dry_comp, shifted_arrival,
        "并行干声轨应获得与 VocalShifter 等长的 PDC 延迟补偿"
    );
    assert_eq!(
        snapshot.pdc().total_latency(),
        shifted_arrival,
        "工程总 PDC 延迟应反映 VocalShifter 延迟"
    );
}

#[test]
fn realtime_runtime_multiband_comp_external_sidechain_ducks_low_band() {
    use support::{NoteSpec, two_track_project};
    use yeban_engine::meter::meter_channel;
    use yeban_engine::ring::{EngineEvent, TransportCommand, event_channel};
    use yeban_engine::rt::EngineRuntime;
    use yeban_engine::snapshot::{SnapshotSlot, retire_channel};
    use yeban_model::{RoutingEdge, RoutingKind};

    // 1. 两条轨：kick_track 弹奏持续低音作为侧链键信号，bass_track 挂仅低频受外部侧链触发的多段压缩。
    let (mut project, kick_track, bass_track) = two_track_project(
        &[NoteSpec::at(0, 1920, 36, 127)],
        &[NoteSpec::at(0, 1920, 48, 80)],
    );
    project
        .tracks
        .get_mut(&kick_track)
        .expect("kick track")
        .volume_db = 6.0;

    let sc_edge_id = yeban_model::EntityId::new();
    project.routing_graph.edges.insert(
        sc_edge_id,
        RoutingEdge {
            id: sc_edge_id,
            source_node: kick_track,
            destination_node: bass_track,
            kind: RoutingKind::Sidechain,
            gain_db: Some(0.0),
            source_lane: None,
            dest_lane: None,
        },
    );

    project
        .tracks
        .get_mut(&bass_track)
        .expect("bass track")
        .devices
        .push(DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "Multiband Comp".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "mb_low_thresh_db".to_owned(),
                    value: -36.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mb_low_ratio".to_owned(),
                    value: 10.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mb_mid_thresh_db".to_owned(),
                    value: 0.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mb_high_thresh_db".to_owned(),
                    value: 0.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mb_attack_ms".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mb_release_ms".to_owned(),
                    value: 100.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mb_sc_low_only".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        });

    let snapshot = EngineSnapshot::from_project(&project, 1).expect("侧链快照应成功");
    let slot = SnapshotSlot::new(snapshot);
    let (retire, _retire_queue) = retire_channel(64);
    let (mut sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(8192);
    let mut runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
    let _ = sender.publish(&[EngineEvent::Transport {
        command: TransportCommand::Play,
    }]);

    let mut output = vec![0.0f32; 256 * 2];
    for _ in 0..8 {
        runtime.process_quantum(&mut output, 1);
    }

    let gr = runtime
        .armed_multiband_band_gr_db(&bass_track)
        .expect("bass_track 应已武装 MultibandComp");
    assert!(
        gr[0] < -1.0,
        "外部侧链键信号应压低 MultibandComp 低频段增益，实际 gr={gr:?}"
    );
    assert!(
        gr[2] > -0.1,
        "mb_sc_low_only=1 时高频段不应被外部侧链压低，实际 gr={gr:?}"
    );
}

#[test]
fn realtime_set_param_updates_studio_plugin_dsp_live() {
    use support::{NoteSpec, two_track_project};
    use yeban_engine::meter::meter_channel;
    use yeban_engine::ring::{EngineEvent, ParamAddress, TransportCommand, event_channel};
    use yeban_engine::rt::EngineRuntime;
    use yeban_engine::snapshot::{SnapshotSlot, retire_channel};

    let (mut project, synth_track, _other) =
        two_track_project(&[NoteSpec::at(0, 1920, 36, 127)], &[]);
    project
        .tracks
        .get_mut(&synth_track)
        .expect("synth_track")
        .devices
        .push(DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "Multiband Comp".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "mb_low_thresh_db".to_owned(),
                    value: 0.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mb_low_ratio".to_owned(),
                    value: 8.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mb_attack_ms".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mb_release_ms".to_owned(),
                    value: 50.0,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        });

    let snapshot = EngineSnapshot::from_project(&project, 1).expect("快照应成功");
    let slot = SnapshotSlot::new(snapshot);
    let (retire, _retire_queue) = retire_channel(64);
    let (mut sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(8192);
    let mut runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
    let _ = sender.publish(&[EngineEvent::Transport {
        command: TransportCommand::Play,
    }]);

    let mut output = vec![0.0f32; 256 * 2];
    for _ in 0..6 {
        runtime.process_quantum(&mut output, 1);
    }
    let gr_before = runtime
        .armed_multiband_band_gr_db(&synth_track)
        .expect("应已武装 MultibandComp");
    assert!(
        gr_before[0] > -0.2,
        "阈值为 0 dB 时低频段几乎不应压缩，实际 {gr_before:?}"
    );

    let slot_id = yeban_engine::param::encode_multiband_comp_field(
        yeban_dsp::device_param::MultibandCompField::LowThresholdDb,
    );
    let _ = sender.publish(&[EngineEvent::SetParam {
        target: ParamAddress::new(synth_track, slot_id),
        value: -36.0,
    }]);
    for _ in 0..8 {
        runtime.process_quantum(&mut output, 1);
    }
    let gr_after = runtime
        .armed_multiband_band_gr_db(&synth_track)
        .expect("应已武装 MultibandComp");
    assert!(
        gr_after[0] < -2.0,
        "实时 SetParam 拉低 mb_low_thresh_db 后低频段应显著压缩，实际 {gr_after:?}"
    );
}

#[test]
fn lane_group_key_armed_includes_multiband_comp_and_gate() {
    use yeban_engine::snapshot::LaneGroupParams;
    use yeban_model::LaneChainDef;

    let mb_chain = LaneChainDef {
        keys: vec![36],
        name: "kick".to_owned(),
        devices: vec![DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "Multiband Comp".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "mb_low_thresh_db".to_owned(),
                    value: -24.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mb_low_ratio".to_owned(),
                    value: 6.0,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        }],
        pan: None,
        gain_db: None,
        mute: false,
        solo: false,
    };
    let mb_group = LaneGroupParams::from_chain(&mb_chain, 48_000, 120.0);
    assert!(
        mb_group.key_armed(),
        "挂有激活 MultibandComp 的泳道组必须标记 key_armed"
    );

    let gate_chain = LaneChainDef {
        keys: vec![38],
        name: "snare".to_owned(),
        devices: vec![DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "Noise Gate".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "gate_mode".to_owned(),
                    value: 2.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "gate_threshold_db".to_owned(),
                    value: -24.0,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        }],
        pan: None,
        gain_db: None,
        mute: false,
        solo: false,
    };
    let gate_group = LaneGroupParams::from_chain(&gate_chain, 48_000, 120.0);
    assert!(
        gate_group.key_armed(),
        "挂有 NoiseGate/Ducker 的泳道组必须标记 key_armed"
    );
}

#[test]
fn normal_track_respects_user_device_stage_order() {
    use support::{NoteSpec, two_track_project};
    use yeban_engine::meter::meter_channel;
    use yeban_engine::ring::{EngineEvent, TransportCommand, event_channel};
    use yeban_engine::rt::EngineRuntime;
    use yeban_engine::snapshot::{SnapshotSlot, retire_channel};
    use yeban_mix::InsertStage;

    fn render_with_order(amp_first: bool) -> (Vec<f32>, [InsertStage; 20]) {
        let (mut project, synth_track, _second_track) =
            two_track_project(&[NoteSpec::at(0, 1920, 48, 120)], &[]);
        let amp = DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "Amp & Cab".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "amp_gain".to_owned(),
                    value: 0.95,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "amp_drive".to_owned(),
                    value: 0.90,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "amp_cab_model".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "amp_mix".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        };
        let strip = DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "Channel Strip".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![ParameterValue {
                name: "output_gain_db".to_owned(),
                value: -18.0,
                unit: Some("dB".to_owned()),
                param_id: None,
            }],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        };
        let devices = &mut project
            .tracks
            .get_mut(&synth_track)
            .expect("synth_track")
            .devices;
        if amp_first {
            devices.push(amp);
            devices.push(strip);
        } else {
            devices.push(strip);
            devices.push(amp);
        }

        let snapshot = EngineSnapshot::from_project(&project, 1).expect("快照应成功");
        let stage_order = *snapshot
            .inserts()
            .get(&synth_track)
            .expect("track inserts")
            .stage_order();
        let slot = SnapshotSlot::new(snapshot);
        let (retire, _retire_queue) = retire_channel(64);
        let (mut sender, receiver) = event_channel(64);
        let (publisher, _collector) = meter_channel(8192);
        let mut runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
        let _ = sender.publish(&[EngineEvent::Transport {
            command: TransportCommand::Play,
        }]);

        let mut rendered = Vec::with_capacity(256 * 2 * 10);
        let mut block = vec![0.0_f32; 256 * 2];
        for _ in 0..10 {
            block.fill(0.0);
            runtime.process_quantum(&mut block, 1);
            rendered.extend_from_slice(&block);
        }
        (rendered, stage_order)
    }

    let (amp_first_out, order_a) = render_with_order(true);
    let (strip_first_out, order_b) = render_with_order(false);

    let pos_amp_a = order_a
        .iter()
        .position(|s| *s == InsertStage::AmpCab)
        .unwrap();
    let pos_strip_a = order_a
        .iter()
        .position(|s| *s == InsertStage::Strip)
        .unwrap();
    let pos_amp_b = order_b
        .iter()
        .position(|s| *s == InsertStage::AmpCab)
        .unwrap();
    let pos_strip_b = order_b
        .iter()
        .position(|s| *s == InsertStage::Strip)
        .unwrap();
    assert!(pos_amp_a < pos_strip_a, "order_a 应先 AmpCab 后 Strip");
    assert!(pos_strip_b < pos_amp_b, "order_b 应先 Strip 后 AmpCab");

    let rms_a =
        (amp_first_out.iter().map(|v| v * v).sum::<f32>() / amp_first_out.len() as f32).sqrt();
    let rms_b =
        (strip_first_out.iter().map(|v| v * v).sum::<f32>() / strip_first_out.len() as f32).sqrt();
    let max_diff = amp_first_out
        .iter()
        .zip(&strip_first_out)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        rms_a > 1e-4 && rms_b > 1e-4,
        "两路均应有有效信号: rms_a={rms_a}, rms_b={rms_b}"
    );
    assert!(
        max_diff > 1e-2,
        "交换 AmpCab 与 Strip(-18dB) 顺序后实时渲染输出应明显不同，实际 max_diff={max_diff} (rms_a={rms_a}, rms_b={rms_b})"
    );
}

#[test]
fn studio_plugin_pool_resets_state_on_slot_rebind() {
    use support::{NoteSpec, two_track_project};
    use yeban_engine::meter::meter_channel;
    use yeban_engine::ring::{EngineEvent, TransportCommand, event_channel};
    use yeban_engine::rt::EngineRuntime;
    use yeban_engine::snapshot::{SnapshotSlot, retire_channel};

    // 1. Track A 挂高压缩 MultibandComp 并运行若干量子，使其内部 GR 状态大幅为负。
    let (mut project, track_a, track_b) = two_track_project(&[NoteSpec::at(0, 1920, 36, 127)], &[]);
    let mb_heavy = DeviceDefinition {
        id: yeban_model::EntityId::new(),
        name: "Multiband Comp".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![
            ParameterValue {
                name: "mb_low_thresh_db".to_owned(),
                value: -36.0,
                unit: None,
                param_id: None,
            },
            ParameterValue {
                name: "mb_low_ratio".to_owned(),
                value: 8.0,
                unit: None,
                param_id: None,
            },
            ParameterValue {
                name: "mb_attack_ms".to_owned(),
                value: 1.0,
                unit: None,
                param_id: None,
            },
            ParameterValue {
                name: "mb_release_ms".to_owned(),
                value: 500.0,
                unit: None,
                param_id: None,
            },
        ],
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    };
    project
        .tracks
        .get_mut(&track_a)
        .expect("track_a")
        .devices
        .push(mb_heavy.clone());

    let snap1 = EngineSnapshot::from_project(&project, 1).expect("snap1");
    let slot = SnapshotSlot::new(snap1);
    let (retire, mut retire_queue) = retire_channel(64);
    let (mut sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(8192);
    let mut runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
    let _ = sender.publish(&[EngineEvent::Transport {
        command: TransportCommand::Play,
    }]);

    let mut output = vec![0.0_f32; 256 * 2];
    for _ in 0..8 {
        runtime.process_quantum(&mut output, 1);
    }
    let gr_a = runtime
        .armed_multiband_band_gr_db(&track_a)
        .expect("track_a 应已武装 MultibandComp");
    assert!(
        gr_a[0] < -2.0,
        "Track A 低频应明显进入压缩态，实际 {gr_a:?}"
    );

    // 2. 移除 Track A 的 MultibandComp、改为挂到无声的 Track B（复用同一个槽位 0）：
    //    重绑时必须清空槽位 0 的旧 GR 状态，不能泄漏 Track A 的 -2 dB 以下残余。
    project.tracks.get_mut(&track_a).unwrap().devices.clear();
    project
        .tracks
        .get_mut(&track_b)
        .expect("track_b")
        .devices
        .push(mb_heavy);
    let snap2 = EngineSnapshot::from_project(&project, 2).expect("snap2");
    slot.publish(snap2);
    runtime.process_quantum(&mut output, 1);
    let _ = retire_queue.drain(64);

    let gr_b = runtime
        .armed_multiband_band_gr_db(&track_b)
        .expect("track_b 应接管槽位并武装 MultibandComp");
    assert!(
        gr_b[0] > -0.1,
        "槽位重绑到静音 Track B 后必须 reset 旧包络状态，实际 {gr_b:?}"
    );
}
