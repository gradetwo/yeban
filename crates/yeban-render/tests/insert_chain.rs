//! **离线插入链**的判据：通道条（增益 → 3 段 EQ → 低通 → **压缩**）＋ Freeverb

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use yeban_mix::{DelayField, StripField};
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, CurveType,
    DeviceDefinition, DeviceKind, EntityId, ParameterValue, RoutingEdge, RoutingGraph, RoutingKind,
    TrackV3, YebanProjectV1,
};

use yeban_render::automation::{
    APPLIED_DEVICE_PARAM_NAMES, LaneResidual, compressing_nodes_with_lanes,
    device_param_automations, device_param_lane_is_applicable, forced_insert_instances,
    is_applied_device_param_name, unsupported_lane_reason,
};
use yeban_render::inserts::{
    InsertChain, project_inserts, project_inserts_with_forced_instances,
    project_inserts_with_forced_strips, statically_compressing_nodes, strip_source_params,
    strip_source_slot, track_has_unhandled_dsp,
};
use yeban_render::render::{
    AudioSource, BlockContext, InsertMeterReading, RenderError, RenderOptions, RenderOutput,
    RenderPlan,
};

/// 判据统一用 48 kHz（卷积 IR = 4 800 帧 = 0.1 s，与实时引擎同值）。
const SR: u32 = 48_000;

/// 判据统一用 120 BPM（延迟音符同步换算的工程速度；84 BPM 另见延迟判据）。
const BPM: f64 = 120.0;

/// "第一个设备"用的固定 ULID 序号 —— 判据不依赖顺序，这里只为可读性。
fn node(seed: u32) -> EntityId {
    let mut text = [b'0'; 26];
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    for position in 0..4 {
        text[25 - position] = ALPHABET[((seed >> (5 * position)) & 0x1F) as usize];
    }
    core::str::from_utf8(&text)
        .expect("ASCII")
        .parse()
        .expect("合法 ULID")
}

fn param(name: &str, value: f32) -> ParameterValue {
    ParameterValue {
        name: name.to_owned(),
        value,
        unit: None,
        param_id: None,
    }
}

fn effect(params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "FX".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| param(name, *value))
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

fn track(devices: Vec<DeviceDefinition>) -> TrackV3 {
    TrackV3 {
        devices,
        ..TrackV3::default()
    }
}

fn graph(nodes: &[EntityId], edges: &[(EntityId, EntityId, RoutingKind)]) -> RoutingGraph {
    let mut map = BTreeMap::new();
    for &(source_node, destination_node, kind) in edges {
        let id = EntityId::new();
        map.insert(
            id,
            RoutingEdge {
                id,
                source_node,
                destination_node,
                kind,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    RoutingGraph {
        nodes: nodes.to_vec(),
        edges: map,
    }
}

/// 一段确定性的单声道缓冲：正弦 × 首尾 5 ms 余弦淡入淡出；`note_frames` 之后为静音。
fn burst(freq: f64, frames: usize, note_frames: usize, amplitude: f32) -> Vec<f32> {
    let fade = (SR as usize / 200).max(1); // 5 ms
    (0..frames)
        .map(|index| {
            if index >= note_frames {
                return 0.0;
            }
            let phase = 2.0 * core::f64::consts::PI * freq * index as f64 / f64::from(SR);
            let mut envelope = 1.0f64;
            if index < fade {
                envelope = 0.5 - 0.5 * (core::f64::consts::PI * index as f64 / fade as f64).cos();
            }
            let remaining = note_frames - index;
            if remaining < fade {
                envelope *=
                    0.5 - 0.5 * (core::f64::consts::PI * remaining as f64 / fade as f64).cos();
            }
            (amplitude as f64 * envelope * phase.sin()) as f32
        })
        .collect()
}

/// 把一条单声道缓冲复制到各声道的源。
struct BufferSource {
    mono: Vec<f32>,
    position: usize,
}

impl BufferSource {
    fn new(mono: Vec<f32>) -> Self {
        Self { mono, position: 0 }
    }
}

impl AudioSource for BufferSource {
    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        for frame in 0..context.frames {
            let value = self.mono.get(self.position + frame).copied().unwrap_or(0.0);
            for channel in 0..context.channels {
                out[frame * context.channels + channel] = value;
            }
        }
        self.position += context.frames;
        Ok(())
    }
}

/// 渲染一个"源节点 → 输出"的图，返回母带。
fn render(
    routing: &RoutingGraph,
    master: EntityId,
    inserts: &BTreeMap<EntityId, InsertChain>,
    frames: usize,
    mono: Vec<f32>,
    source_node: EntityId,
) -> RenderOutput {
    let options = RenderOptions::l1(frames as u64, 2, SR, 0x155).with_threads(1);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts(
        routing,
        master,
        options,
        &BTreeMap::new(),
        inserts,
    )
    .expect("编译");
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    sources.insert(source_node, Box::new(BufferSource::new(mono)));
    plan.execute(sources).expect("渲染")
}

/// 交错立体声缓冲在 `[start, end)` 帧上的 RMS（两声道一起算）。
fn rms(samples: &[f32], start: usize, end: usize) -> f64 {
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for frame in start..end {
        for channel in 0..2 {
            let value = f64::from(samples[frame * 2 + channel]);
            sum += value * value;
            count += 1;
        }
    }
    (sum / count as f64).sqrt()
}

/// 左声道在 `freq` 上的 DFT 幅度平方（窗口内整数个周期时无泄漏）。
fn tone_energy(samples: &[f32], start: usize, end: usize, freq: f64) -> f64 {
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    let length = (end - start) as f64;
    for frame in start..end {
        let sample = f64::from(samples[frame * 2]);
        let phase = 2.0 * core::f64::consts::PI * freq * (frame - start) as f64 / f64::from(SR);
        re += sample * phase.cos();
        im -= sample * phase.sin();
    }
    (re * re + im * im) / (length * length)
}

fn hex(digest: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 判据 1：`eq_low_gain: +12 dB` @ `low_freq: 120 Hz` 把 80 Hz 基频带能量抬高 ≥ 6 dB。
#[test]
fn a_low_shelf_raises_the_fundamental_band_by_more_than_six_db() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 24_000; // 0.5 s
    let mono = burst(80.0, frames, frames, 0.1);

    let mut tracks = BTreeMap::new();
    tracks.insert(
        track_node,
        track(vec![effect(&[
            ("eq_low_gain", 12.0),
            ("eq_low_freq", 120.0),
        ])]),
    );
    let inserts = project_inserts(&tracks, SR, BPM);
    assert!(!inserts.is_empty(), "EQ 设备必须投影出非空链");
    let with_eq = render(&routing, master, &inserts, frames, mono.clone(), track_node);
    let baseline = render(
        &routing,
        master,
        &BTreeMap::new(),
        frames,
        mono.clone(),
        track_node,
    );

    let start = 6_000;
    let end = frames;
    let boosted = tone_energy(&with_eq.samples, start, end, 80.0);
    let plain = tone_energy(&baseline.samples, start, end, 80.0);
    let gain_db = 10.0 * (boosted / plain).log10();
    println!(
        "EQ 读数: 基频带能量 有器件 = {boosted:.9e} / 无设备 = {plain:.9e} ⇒ {gain_db:+.3} dB"
    );
    assert!(
        gain_db >= 6.0,
        "低架 +12 dB @120 Hz 对 80 Hz 的能量提升只有 {gain_db:+.3} dB"
    );
}

/// 判据 2：轨 A `SendToAux` → Aux 轨上 `reverb_wet:1` / `reverb_size:0.8`，
#[test]
fn the_reverb_on_the_aux_return_keeps_ringing_after_the_note_ends() {
    let master = node(0xFF);
    let source = node(1);
    let aux = node(2);
    let routing = graph(
        &[master, source, aux],
        &[
            (source, aux, RoutingKind::SendToAux),
            (aux, master, RoutingKind::TrackToBus),
        ],
    );
    let frames = 72_000; // 1.5 s
    let note_frames = 4_800; // 0.1 s
    let mono = burst(440.0, frames, note_frames, 0.3);

    let mut wet_tracks = BTreeMap::new();
    wet_tracks.insert(
        aux,
        track(vec![effect(&[("reverb_size", 0.8), ("reverb_wet", 1.0)])]),
    );
    let wet_inserts = project_inserts(&wet_tracks, SR, BPM);
    let wet = render(&routing, master, &wet_inserts, frames, mono.clone(), source);

    let mut dry_tracks = BTreeMap::new();
    dry_tracks.insert(
        aux,
        track(vec![effect(&[("reverb_size", 0.8), ("reverb_wet", 0.0)])]),
    );
    let dry_inserts = project_inserts(&dry_tracks, SR, BPM);
    let dry = render(&routing, master, &dry_inserts, frames, mono, source);

    let tail_start = note_frames + 9_600;
    let tail_end = note_frames + 33_600;
    let wet_tail = rms(&wet.samples, tail_start, tail_end);
    let dry_tail = rms(&dry.samples, tail_start, tail_end);
    let ratio = if dry_tail > 0.0 {
        format!("{:.1}×", wet_tail / dry_tail)
    } else {
        "干 = 0 ⇒ 比值未定义".to_owned()
    };
    println!("混响读数: 200–700 ms 尾音 RMS 湿 = {wet_tail:.9e} / 干 = {dry_tail:.9e}（{ratio}）");
    assert!(
        wet_tail > 1.0e-4,
        "混响尾音几乎为零 —— 插入链没有作用到 Aux 返回轨: {wet_tail:.9e}"
    );
    assert!(
        wet_tail > dry_tail * 1_000.0,
        "湿尾应当远高于干尾: {wet_tail:.9e} vs {dry_tail:.9e}"
    );
    assert_eq!(dry_tail, 0.0, "wet=0 时器件整级跳过, 尾音必须是精确的 0");
}

/// 判据 3：同形状的卷积混响 —— IR 只有 0.1 s，因此尾音窗口取音符结束后 20–90 ms；
#[test]
fn the_convolution_on_the_aux_return_rings_for_the_length_of_its_ir() {
    let master = node(0xFF);
    let source = node(1);
    let aux = node(2);
    let routing = graph(
        &[master, source, aux],
        &[
            (source, aux, RoutingKind::SendToAux),
            (aux, master, RoutingKind::TrackToBus),
        ],
    );
    let frames = 72_000;
    let note_frames = 4_800;
    let mono = burst(440.0, frames, note_frames, 0.3);

    let mut wet_tracks = BTreeMap::new();
    wet_tracks.insert(
        aux,
        track(vec![effect(&[
            ("conv_wet", 1.0),
            ("conv_dry", 0.0),
            ("conv_ir_decay_s", 0.35),
            ("conv_ir_seed", 1.0),
        ])]),
    );
    let wet_inserts = project_inserts(&wet_tracks, SR, BPM);
    let wet = render(&routing, master, &wet_inserts, frames, mono.clone(), source);

    let mut dry_tracks = BTreeMap::new();
    dry_tracks.insert(
        aux,
        track(vec![effect(&[("conv_wet", 0.0), ("conv_dry", 1.0)])]),
    );
    let dry_inserts = project_inserts(&dry_tracks, SR, BPM);
    let dry = render(&routing, master, &dry_inserts, frames, mono, source);

    let tail_start = note_frames + 960; // 20 ms
    let tail_end = note_frames + 4_320; // 90 ms
    let wet_tail = rms(&wet.samples, tail_start, tail_end);
    let dry_tail = rms(&dry.samples, tail_start, tail_end);
    let late_start = note_frames + 9_600; // 200 ms
    let late_end = note_frames + 33_600; // 700 ms
    let wet_late = rms(&wet.samples, late_start, late_end);
    let dry_late = rms(&dry.samples, late_start, late_end);
    println!(
        "卷积读数: 20–90 ms 尾音 RMS 湿 = {wet_tail:.9e} / 干 = {dry_tail:.9e}；\
         200–700 ms RMS 湿 = {wet_late:.9e} / 干 = {dry_late:.9e}"
    );
    assert!(
        wet_tail > 1.0e-4,
        "卷积尾音几乎为零 —— 插入链没有作用到 Aux 返回轨: {wet_tail:.9e}"
    );
    assert!(
        wet_tail > dry_tail * 1_000.0,
        "湿尾应当远高于干尾: {wet_tail:.9e} vs {dry_tail:.9e}"
    );
    assert_eq!(dry_tail, 0.0, "wet=0 时器件整级跳过, 尾音必须是精确的 0");
    assert_eq!(wet_late, 0.0, "IR 只有 0.1 s ⇒ 200–700 ms 必须是 0");
    assert_eq!(dry_late, 0.0);
}

/// 判据：`conv_ir_stereo` 开关 —— 关 = 双单声道（左右逐位相同），开 = 真立体声。
#[test]
fn the_stereo_convolution_switch_decorrelates_the_aux_return() {
    let mono_chain = InsertChain::from_devices(
        &[effect(&[("conv_wet", 1.0), ("conv_ir_seed", 7.0)])],
        SR,
        BPM,
    );
    let mono_plan = mono_chain.convolution().first().expect("卷积应被识别");
    assert!(mono_plan.ir_r().is_none(), "缺省关 ⇒ 没有右 IR");
    let stereo_chain = InsertChain::from_devices(
        &[effect(&[
            ("conv_wet", 1.0),
            ("conv_ir_seed", 7.0),
            ("conv_ir_stereo", 1.0),
        ])],
        SR,
        BPM,
    );
    let stereo_plan = stereo_chain.convolution().first().expect("卷积应被识别");
    let right = stereo_plan.ir_r().expect("开关开 ⇒ 必须有右 IR");
    assert_eq!(
        stereo_plan.ir(),
        mono_plan.ir(),
        "左 IR 与单声道模式逐位相同"
    );
    assert_ne!(stereo_plan.ir(), right, "右 IR 必须是另一条噪声");
    assert_eq!(right.len(), mono_plan.ir().len());

    let master = node(0xFF);
    let source = node(1);
    let aux = node(2);
    let routing = graph(
        &[master, source, aux],
        &[
            (source, aux, RoutingKind::SendToAux),
            (aux, master, RoutingKind::TrackToBus),
        ],
    );
    let frames = 72_000;
    let note_frames = 4_800;
    let mono = burst(440.0, frames, note_frames, 0.3);
    let render_aux = |stereo: f32| {
        let mut tracks = BTreeMap::new();
        tracks.insert(
            aux,
            track(vec![effect(&[
                ("conv_wet", 1.0),
                ("conv_dry", 0.0),
                ("conv_ir_decay_s", 0.35),
                ("conv_ir_seed", 1.0),
                ("conv_ir_stereo", stereo),
            ])]),
        );
        let inserts = project_inserts(&tracks, SR, BPM);
        render(&routing, master, &inserts, frames, mono.clone(), source)
    };
    let off = render_aux(0.0);
    let mut max_diff_off = 0.0f32;
    for frame in off.samples.as_chunks::<2>().0 {
        max_diff_off = max_diff_off.max((frame[0] - frame[1]).abs());
    }
    assert_eq!(max_diff_off, 0.0, "开关关 ⇒ 母带左右必须逐位相同");

    let on = render_aux(1.0);
    let mut sum_l = 0.0f64;
    let mut sum_r = 0.0f64;
    let mut sum_ll = 0.0f64;
    let mut sum_rr = 0.0f64;
    let mut sum_lr = 0.0f64;
    let mut max_diff_on = 0.0f32;
    for frame in on.samples.as_chunks::<2>().0 {
        let l = f64::from(frame[0]);
        let r = f64::from(frame[1]);
        sum_l += l;
        sum_r += r;
        sum_ll += l * l;
        sum_rr += r * r;
        sum_lr += l * r;
        max_diff_on = max_diff_on.max((frame[0] - frame[1]).abs());
    }
    let n = (on.samples.len() / 2) as f64;
    let mean_l = sum_l / n;
    let mean_r = sum_r / n;
    let cov = sum_lr / n - mean_l * mean_r;
    let var_l = sum_ll / n - mean_l * mean_l;
    let var_r = sum_rr / n - mean_r * mean_r;
    let corr = cov / (var_l * var_r).sqrt();
    assert!(
        max_diff_on > 1.0e-3,
        "开关开 ⇒ 左右必须分开：{max_diff_on:.9e}"
    );
    assert!(
        corr < 0.99,
        "开关开 ⇒ 左右必须去相关（相关度 {corr:.4}，不是双单声道）"
    );
}

/// 判据 5：同一工程连渲两次 ⇒ SHA-256 相同（同一计划重复执行 + 全新编译各一次）。
#[test]
fn two_renders_of_the_same_project_have_the_same_sha256() {
    let master = node(0xFF);
    let source = node(1);
    let aux = node(2);
    let routing = graph(
        &[master, source, aux],
        &[
            (source, aux, RoutingKind::SendToAux),
            (aux, master, RoutingKind::TrackToBus),
        ],
    );
    let frames = 24_000;
    let mono = burst(220.0, frames, 12_000, 0.2);
    let options = RenderOptions::l1(frames as u64, 2, SR, 0x155).with_threads(1);
    let mut tracks = BTreeMap::new();
    tracks.insert(
        aux,
        track(vec![
            effect(&[("eq_low_gain", 6.0), ("eq_low_freq", 200.0)]),
            effect(&[("reverb_size", 0.7), ("reverb_wet", 0.6)]),
            effect(&[("conv_wet", 0.5), ("conv_dry", 0.5)]),
        ]),
    );
    let inserts = project_inserts(&tracks, SR, BPM);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts(
        &routing,
        master,
        options,
        &BTreeMap::new(),
        &inserts,
    )
    .expect("编译");
    let first = plan
        .execute(BTreeMap::from([(
            source,
            Box::new(BufferSource::new(mono.clone())) as Box<dyn AudioSource>,
        )]))
        .expect("第一次");
    let second = plan
        .execute(BTreeMap::from([(
            source,
            Box::new(BufferSource::new(mono.clone())) as Box<dyn AudioSource>,
        )]))
        .expect("第二次");
    let mut fresh = RenderPlan::compile_with_latencies_and_inserts(
        &routing,
        master,
        options,
        &BTreeMap::new(),
        &inserts,
    )
    .expect("重新编译");
    let third = fresh
        .execute(BTreeMap::from([(
            source,
            Box::new(BufferSource::new(mono)) as Box<dyn AudioSource>,
        )]))
        .expect("第三次");
    println!(
        "确定性读数: 同一计划两次 = {} / {}；全新编译 = {}",
        hex(&first.digest),
        hex(&second.digest),
        hex(&third.digest)
    );
    assert_eq!(first.digest, second.digest, "同一计划第二次执行的摘要不同");
    assert_eq!(first.digest, third.digest, "全新编译的摘要不同");
}

/// 判据 6a（⭐ **任务单 `#173` 修订**）：主总线上的设备链**被应用**。
#[test]
fn master_bus_inserts_are_applied() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 24_000; // 0.5 s（与判据 1 同一个窗口口径）
    let mono = burst(80.0, frames, frames, 0.1);

    let mut tracks = BTreeMap::new();
    tracks.insert(
        master,
        track(vec![effect(&[
            ("eq_low_gain", 12.0),
            ("eq_low_freq", 120.0),
        ])]),
    );
    let with_master_inserts = project_inserts(&tracks, SR, BPM);
    assert!(
        with_master_inserts.contains_key(&master),
        "投影必须包含 master（投影规则本身不剔除任何节点）"
    );
    let touched = render(
        &routing,
        master,
        &with_master_inserts,
        frames,
        mono.clone(),
        track_node,
    );
    let baseline = render(
        &routing,
        master,
        &BTreeMap::new(),
        frames,
        mono.clone(),
        track_node,
    );
    assert_ne!(
        touched.samples, baseline.samples,
        "主总线插入**没有被应用** —— 离线导出里 master 上的设备又听不到了"
    );

    let boosted = tone_energy(&touched.samples, 6_000, frames, 80.0);
    let plain = tone_energy(&baseline.samples, 6_000, frames, 80.0);
    let gain_db = 10.0 * (boosted / plain).log10();
    println!(
        "主总线 EQ 读数: 80 Hz 基频带能量 有 master 设备 = {boosted:.9e} / 无 = {plain:.9e} \
         ⇒ {gain_db:+.3} dB；摘要 有设备 = {} / 无 = {}",
        hex(&touched.digest),
        hex(&baseline.digest)
    );
    assert!(
        gain_db >= 6.0,
        "master 低架 +12 dB @120 Hz 对 80 Hz 的能量提升只有 {gain_db:+.3} dB"
    );

    let mut bypassed = effect(&[("eq_low_gain", 12.0), ("eq_low_freq", 120.0)]);
    bypassed.bypassed = true;
    let mut bypassed_tracks = BTreeMap::new();
    bypassed_tracks.insert(master, track(vec![bypassed]));
    let bypassed_inserts = project_inserts(&bypassed_tracks, SR, BPM);
    assert!(
        !bypassed_inserts.contains_key(&master),
        "旁通的 master 设备不得投影成链"
    );
    let untouched = render(
        &routing,
        master,
        &bypassed_inserts,
        frames,
        mono,
        track_node,
    );
    assert_eq!(
        untouched.samples, baseline.samples,
        "旁通的 master 设备必须让母带与无设备基线逐位相同"
    );
}

/// 判据 6b：没有可识别参数 / 全部旁通 ⇒ 空链 ⇒ 输出与无设备时**逐位相同**。
#[test]
fn unknown_or_bypassed_devices_leave_the_audio_bit_identical() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 12_000;
    let mono = burst(440.0, frames, 8_000, 0.2);
    let mut unknown_tracks = BTreeMap::new();
    unknown_tracks.insert(
        track_node,
        track(vec![effect(&[
            ("filter_cutoff_hz", 800.0),
            ("reverb_mix", 0.3),
        ])]),
    );
    let unknown_inserts = project_inserts(&unknown_tracks, SR, BPM);
    assert!(unknown_inserts.is_empty(), "未知名字不得被猜成器件");
    assert!(
        track_has_unhandled_dsp(&unknown_tracks[&track_node]),
        "未知参数必须仍被登记"
    );
    let unknown = render(
        &routing,
        master,
        &unknown_inserts,
        frames,
        mono.clone(),
        track_node,
    );
    let baseline = render(&routing, master, &BTreeMap::new(), frames, mono, track_node);
    assert_eq!(unknown.samples, baseline.samples);
}

/// 投影的白名单边界：EQ / 混响 / 卷积认什么、刻意不认什么。
#[test]
fn the_projection_recognises_only_the_documented_names() {
    let eq = InsertChain::from_devices(
        &[effect(&[
            ("eq_low_gain", 12.0),
            ("low_freq", 120.0),
            ("eq_mid_q", 2.0),
        ])],
        SR,
        BPM,
    );
    let params = eq.eq().expect("EQ 应被识别");
    assert_eq!(params.low_gain, 12.0);
    assert_eq!(params.low_freq, 120.0);
    assert_eq!(params.mid_q, 2.0);

    let reverb = InsertChain::from_devices(
        &[effect(&[("reverb_size", 0.8), ("reverb_wet", 1.0)])],
        SR,
        BPM,
    );
    let params = reverb.reverb().first().expect("混响应被识别");
    assert_eq!(params.size, 0.8);
    assert_eq!(params.mix, 1.0);

    let convolution = InsertChain::from_devices(
        &[effect(&[("conv_wet", 1.0), ("conv_ir_seed", 7.0)])],
        SR,
        BPM,
    );
    let plan = convolution.convolution().first().expect("卷积应被识别");
    assert_eq!(plan.ir().len(), 4_800, "48 kHz ⇒ IR = 采样率 ÷ 10");
    assert_eq!(plan.params().wet, 1.0);

    let not_recognised = InsertChain::from_devices(
        &[effect(&[("reverb_mix", 0.3), ("reverb_width", 1.0)])],
        SR,
        BPM,
    );
    assert!(not_recognised.is_empty());
}

/// 通道条的投影边界：增益 / 滤波认什么、刻意不认什么、压缩为什么是"有投影但不执行"。
#[test]
fn the_strip_projection_mirrors_the_engine_whitelist() {
    let chain = InsertChain::from_devices(
        &[effect(&[
            ("trim_db", 3.0),
            ("output_gain", -2.0),
            ("cutoff_hz", 800.0),
            ("resonance", 0.4),
            ("filter_drive", 0.25),
        ])],
        SR,
        BPM,
    );
    let params = chain.strip().first().expect("通道条应被识别");
    assert_eq!(
        params.input_gain_db, 3.0,
        "`trim_db` 是 `input_gain_db` 的别名"
    );
    assert_eq!(params.output_gain_db, -2.0);
    assert!(
        !params.eq_enabled,
        "没写 EQ 旋钮 ⇒ EQ 级不执行（引擎 §4.1）"
    );
    assert!(!params.compressor_enabled, "没写动态旋钮 ⇒ 压缩级不执行");
    assert!(params.filter_enabled);
    assert_eq!(params.filter.cutoff_hz, 800.0);
    assert_eq!(params.filter.resonance, 0.4);
    assert_eq!(params.filter.drive, 0.25);
    assert!(!chain.is_empty());

    let not_recognised =
        InsertChain::from_devices(&[effect(&[("filter_cutoff_hz", 800.0)])], SR, BPM);
    assert!(not_recognised.is_empty());

    let compressor_only = InsertChain::from_devices(&[effect(&[("threshold_db", -30.0)])], SR, BPM);
    assert!(
        !compressor_only.strip().is_empty(),
        "压缩仍是通道条的一部分"
    );
    assert!(
        !compressor_only.is_empty(),
        "压缩级已接通（#303）⇒ 只有压缩参数的链必须挂运行态"
    );
    assert!(
        compressor_only.compresses_statically(),
        "`threshold_db` ⇒ 压缩级执行"
    );
    let disabled = InsertChain::from_devices(&[effect(&[("compressor_enabled", 0.0)])], SR, BPM);
    assert!(
        disabled.is_empty(),
        "`compressor_enabled: 0` 且三级全关 ⇒ 空链"
    );
    assert!(!disabled.compresses_statically());
}

/// 机制判据：通道条白名单逐名对账（[T-FIX-1546] 改为直接遍历**共享实现**）。
#[test]
fn strip_names_are_the_engine_whitelist() {
    for &(name, _) in StripField::SPELLINGS {
        let chain = InsertChain::from_devices(&[effect(&[(name, 0.5)])], SR, BPM);
        assert!(!chain.strip().is_empty(), "`{name}` 必须被通道条投影认下");
        assert!(
            !track_has_unhandled_dsp(&track(vec![effect(&[(name, 0.5)])])),
            "`{name}` 已被消费，不该再登记 `deviceChainDsp`"
        );
    }

    const COMPRESSOR_NAMES: &[&str] = &[
        "compressor_enabled",
        "threshold_db",
        "threshold",
        "ratio",
        "knee_db",
        "knee",
        "detector_s",
        "detector",
        "attack_s",
        "attack",
        "release_s",
        "release",
        "makeup_db",
        "makeup",
    ];
    for &name in COMPRESSOR_NAMES {
        let devices = [effect(&[(name, -20.0)])];
        let chain = InsertChain::from_devices(&devices, SR, BPM);
        assert!(!chain.strip().is_empty(), "`{name}` 仍是引擎认的通道条名字");
        assert!(
            chain.compresses_statically(),
            "`{name}` 单独出现 ⇒ 压缩级必须执行（#303）"
        );
    }

    for &name in &["filter_cutoff_hz", "reverb_mix", "reverb_width"] {
        let devices = [effect(&[(name, 0.5)])];
        let chain = InsertChain::from_devices(&devices, SR, BPM);
        assert!(chain.is_empty(), "`{name}` 刻意不认 ⇒ 不得投影出器件");
        assert!(
            track_has_unhandled_dsp(&track(vec![effect(&[(name, 0.5)])])),
            "`{name}` 没有被求值 ⇒ 必须登记"
        );
    }
}

/// 判据：输入 / 输出增益级在离线导出里真的执行 —— 各写 -6 dB，基频带能量降 6.02 dB。
#[test]
fn the_gain_stages_scale_the_master_by_the_written_db() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 24_000;
    let mono = burst(440.0, frames, frames, 0.1);
    let baseline = render(
        &routing,
        master,
        &BTreeMap::new(),
        frames,
        mono.clone(),
        track_node,
    );
    let plain = tone_energy(&baseline.samples, 6_000, frames, 440.0);

    for (name, value) in [("input_gain_db", -6.0f32), ("output_gain_db", -6.0f32)] {
        let mut tracks = BTreeMap::new();
        tracks.insert(track_node, track(vec![effect(&[(name, value)])]));
        let inserts = project_inserts(&tracks, SR, BPM);
        assert!(!inserts.is_empty(), "`{name}` 必须投影出非空链");
        let rendered = render(&routing, master, &inserts, frames, mono.clone(), track_node);
        let energy = tone_energy(&rendered.samples, 6_000, frames, 440.0);
        let gain_db = 10.0 * (energy / plain).log10();
        println!("增益读数: `{name} = {value}` ⇒ 基频带能量 {gain_db:+.3} dB");
        assert!(
            (gain_db - (-6.0206)).abs() < 0.05,
            "`{name} = {value}` 的实测增益是 {gain_db:+.3} dB，不是 -6.02 dB"
        );
    }
}

/// 判据：低通滤波级在离线导出里真的执行 —— 500 Hz 截止把 2 kHz 基频带压低。
#[test]
fn the_low_pass_filter_shapes_the_master() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 24_000;
    let mono = burst(2_000.0, frames, frames, 0.1);
    let baseline = render(
        &routing,
        master,
        &BTreeMap::new(),
        frames,
        mono.clone(),
        track_node,
    );
    let plain = tone_energy(&baseline.samples, 6_000, frames, 2_000.0);

    let mut tracks = BTreeMap::new();
    tracks.insert(
        track_node,
        track(vec![effect(&[("cutoff_hz", 500.0), ("resonance", 0.0)])]),
    );
    let inserts = project_inserts(&tracks, SR, BPM);
    assert!(!inserts.is_empty(), "`cutoff_hz` 必须投影出非空链");
    let filtered = render(&routing, master, &inserts, frames, mono, track_node);
    let energy = tone_energy(&filtered.samples, 6_000, frames, 2_000.0);
    let attenuation_db = 10.0 * (energy / plain).log10();
    println!("低通读数: 2 kHz 在 500 Hz 截止下 {attenuation_db:+.3} dB");
    assert!(
        attenuation_db <= -20.0,
        "500 Hz 低通对 2 kHz 的衰减只有 {attenuation_db:+.3} dB —— 滤波级没有执行"
    );
}

/// 判据：`track_has_unhandled_dsp` 的口径（MCP 的 `deviceChainDsp` 登记依据）。
#[test]
fn unhandled_device_classification_matches_the_slice_boundary() {
    let eq_track = track(vec![effect(&[("eq_low_gain", 6.0)])]);
    assert!(!track_has_unhandled_dsp(&eq_track), "EQ 已被消费");

    let gain_track = track(vec![effect(&[("input_gain_db", -6.0)])]);
    assert!(
        !track_has_unhandled_dsp(&gain_track),
        "增益级已被通道条消费"
    );

    let filter_track = track(vec![effect(&[("cutoff_hz", 500.0)])]);
    assert!(
        !track_has_unhandled_dsp(&filter_track),
        "滤波级已被通道条消费"
    );

    let empty_effect = track(vec![effect(&[])]);
    assert!(
        track_has_unhandled_dsp(&empty_effect),
        "没有参数可求值 ≠ 已经求值（既有 MCP 判据的口径）"
    );

    let mut bypassed = effect(&[("eq_low_gain", 6.0)]);
    bypassed.bypassed = true;
    assert!(
        !track_has_unhandled_dsp(&track(vec![bypassed])),
        "旁通设备不参与求值，也不算未消费"
    );

    let mut instrument = effect(&[("eq_low_gain", 6.0)]);
    instrument.kind = DeviceKind::InternalInstrument;
    assert!(
        track_has_unhandled_dsp(&track(vec![instrument])),
        "音源**不认**的名字（`eq_low_gain` 是通道条旋钮）仍必须登记"
    );

    let mut wave = effect(&[("osc1_wave", 1.0), ("osc2_wave", 4.0)]);
    wave.kind = DeviceKind::InternalInstrument;
    assert!(
        !track_has_unhandled_dsp(&track(vec![wave])),
        "音色 `osc*_wave` 由引擎音源投影求值（G5）⇒ 报 deviceChainDsp 就是假话"
    );

    let mut drum_kit = effect(&[("kick_note", 36.0), ("kick_tune_hz", 50.0)]);
    drum_kit.kind = DeviceKind::InternalInstrument;
    assert!(
        !track_has_unhandled_dsp(&track(vec![drum_kit])),
        "鼓机键位与旋钮由引擎鼓机投影求值 ⇒ 不登记"
    );

    let mut mixed = effect(&[("osc1_wave", 1.0), ("mystery", 2.0)]);
    mixed.kind = DeviceKind::InternalInstrument;
    assert!(
        track_has_unhandled_dsp(&track(vec![mixed])),
        "乐器设备里混着**没人消费**的名字 ⇒ 仍如实登记"
    );

    let mut empty_instrument = effect(&[]);
    empty_instrument.kind = DeviceKind::InternalInstrument;
    assert!(
        !track_has_unhandled_dsp(&track(vec![empty_instrument])),
        "空参数的乐器 = 出厂默认音色, 没有'没被求值'的东西（InternalEffect 的\
         空参数规则**不**外推到音源）"
    );

    let compressor = track(vec![effect(&[("threshold_db", -12.0), ("ratio", 4.0)])]);
    assert!(
        !track_has_unhandled_dsp(&compressor),
        "压缩已接通（#303）⇒ 不许再登记 deviceChainDsp"
    );

    let gain_and_compressor = track(vec![effect(&[
        ("input_gain_db", -6.0),
        ("threshold_db", -12.0),
    ])]);
    assert!(
        !track_has_unhandled_dsp(&gain_and_compressor),
        "增益与压缩都被消费 ⇒ 不应登记"
    );

    let unknown = track(vec![effect(&[("mystery", 1.0)])]);
    assert!(track_has_unhandled_dsp(&unknown), "未知旋钮必须仍登记");
}

/// 判据：非立体声 + 非空插入链 ⇒ 如实失败（不静默跳过混响/卷积）。
#[test]
fn a_non_stereo_target_refuses_a_non_empty_insert_chain() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let options = RenderOptions::l1(4_800, 1, SR, 1);
    let mut tracks = BTreeMap::new();
    tracks.insert(track_node, track(vec![effect(&[("reverb_wet", 0.5)])]));
    let inserts = project_inserts(&tracks, SR, BPM);
    let result = RenderPlan::compile_with_latencies_and_inserts(
        &routing,
        master,
        options,
        &BTreeMap::new(),
        &inserts,
    );
    assert_eq!(
        result.err(),
        Some(RenderError::UnsupportedInsertChannels(1))
    );
}

/// 判据：总线自己的源与入边**在插入链之前**已经合并。
#[test]
fn the_source_and_the_incoming_edge_are_summed_before_the_insert_chain() {
    let master = node(0xFF);
    let send_source = node(1);
    let bus = node(2);
    let routing = graph(
        &[master, send_source, bus],
        &[
            (send_source, bus, RoutingKind::SendToAux),
            (bus, master, RoutingKind::TrackToBus),
        ],
    );
    let frames = 48_000;

    let mut tracks = BTreeMap::new();
    tracks.insert(
        bus,
        track(vec![effect(&[
            ("eq_low_gain", -12.0),
            ("eq_low_freq", 120.0),
        ])]),
    );
    let inserts = project_inserts(&tracks, SR, BPM);

    let render_pair = |bus_source: f32, incoming: f32, with_eq: bool| -> RenderOutput {
        let options = RenderOptions::l1(frames as u64, 2, SR, 0x240).with_threads(1);
        let plan_inserts = if with_eq {
            inserts.clone()
        } else {
            BTreeMap::new()
        };
        let mut plan = RenderPlan::compile_with_latencies_and_inserts(
            &routing,
            master,
            options,
            &BTreeMap::new(),
            &plan_inserts,
        )
        .expect("编译");
        let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
        sources.insert(
            send_source,
            Box::new(BufferSource::new(vec![incoming; frames])),
        );
        sources.insert(bus, Box::new(BufferSource::new(vec![bus_source; frames])));
        plan.execute(sources).expect("渲染")
    };

    let tail = |output: &RenderOutput| -> f64 {
        let start = frames - 480;
        let mut sum = 0.0f64;
        for frame in start..frames {
            sum += f64::from(output.samples[frame * 2]);
        }
        sum / 480.0
    };

    let both_dry = render_pair(0.5, 0.25, false);
    let dry = tail(&both_dry);
    println!("[240/input-sum] 无 EQ 的两路和（左声道末尾均值）= {dry:.9}");
    assert!(
        (dry - 0.75).abs() < 1e-6,
        "输入端求和必须 = 0.5（自己的源）+ 0.25（入边）= 0.75，实际 {dry:.9}"
    );

    let both_wet = render_pair(0.5, 0.25, true);
    let source_wet = render_pair(0.5, 0.0, true);
    let send_wet = render_pair(0.0, 0.25, true);
    let (combined, only_source, only_send) = (tail(&both_wet), tail(&source_wet), tail(&send_wet));
    println!(
        "[240/before-inserts] 合 = {combined:.9} / 只源 = {only_source:.9} / \
         只发送 = {only_send:.9} / 源+发送 = {:.9} / 差 = {:.3e}",
        only_source + only_send,
        combined - (only_source + only_send)
    );

    assert!(
        (combined - (only_source + only_send)).abs() < 1e-3,
        "插入链必须作用在**合并后**的输入端信号上: 合 {combined:.9} vs 源+发送 {:.9}",
        only_source + only_send
    );
    assert!(
        combined < 0.5,
        "源若被放到插入链之后另加, 合会 ≥ 0.5（当前 {combined:.9}）—— 那不是 Logic 的形状"
    );
}

/// 只写 `output_gain_db: 0.0` 的设备：`from_devices` 的"已识别"兜底
#[test]
fn a_forced_strip_exists_even_when_the_projection_is_the_identity() {
    let track_id = node(2);
    let mut tracks = BTreeMap::new();
    tracks.insert(track_id, track(vec![effect(&[("output_gain_db", 0.0)])]));
    assert!(
        !project_inserts(&tracks, SR, BPM).contains_key(&track_id),
        "静态投影是恒等 ⇒ 默认不挂运行态"
    );
    let forced = project_inserts_with_forced_strips(&tracks, SR, BPM, &BTreeSet::from([track_id]));
    let chain = forced.get(&track_id).expect("强制实例化必须留下一条链");
    assert!(chain.is_forced_strip());
    assert!(!chain.is_empty(), "有器件可改 ⇒ 不是空链");
    assert!(chain.strip().is_empty());
    assert_eq!(
        strip_source_slot(&tracks[&track_id]),
        None,
        "引擎的投影规则仍认为本轨没有通道条来源（⛔ 本单不改引擎镜像）"
    );
}

/// "来源设备"只有一处判定：`strip_source_slot` / `strip_source_params` 必须与
#[test]
fn strip_source_lookup_matches_the_projection_source() {
    let track_id = node(3);
    let mut tracks = BTreeMap::new();
    tracks.insert(
        track_id,
        track(vec![
            effect(&[("mix", 0.5)]),
            effect(&[("output_gain_db", -6.0), ("eq_low_gain", 3.0)]),
        ]),
    );
    assert_eq!(strip_source_slot(&tracks[&track_id]), Some(1));
    let projected = strip_source_params(&tracks[&track_id]).expect("槽位 1 是来源");
    assert_eq!(projected.output_gain_db.to_bits(), (-6.0f32).to_bits());
    let chain = project_inserts(&tracks, SR, BPM);
    let raw = chain[&track_id].strip().first().expect("投影出通道条");
    assert_eq!(
        raw.output_gain_db.to_bits(),
        projected.output_gain_db.to_bits()
    );
    assert_eq!(
        raw.input_gain_db.to_bits(),
        projected.input_gain_db.to_bits()
    );
    assert_eq!(raw.eq_enabled, projected.eq_enabled);
}

/// 强制实例化**不改变**恒等判定以外的东西：没有强制的轨仍按原规则（空链被剔除）。
#[test]
fn forcing_one_track_does_not_materialise_other_tracks() {
    let quiet = node(4);
    let loud = node(5);
    let mut tracks = BTreeMap::new();
    tracks.insert(quiet, track(vec![effect(&[("output_gain_db", 0.0)])]));
    tracks.insert(loud, track(vec![effect(&[("output_gain_db", -12.0)])]));
    let forced = project_inserts_with_forced_strips(&tracks, SR, BPM, &BTreeSet::from([quiet]));
    assert!(forced.contains_key(&quiet));
    assert!(forced.contains_key(&loud), "-12 dB 静态投影本来就非空");
    let untouched = project_inserts(&tracks, SR, BPM);
    assert!(!untouched.contains_key(&quiet));
    assert!(untouched.contains_key(&loud));
    let empty = project_inserts_with_forced_strips(&tracks, SR, BPM, &BTreeSet::new());
    assert_eq!(empty.len(), untouched.len());
    for (id, chain) in &untouched {
        assert_eq!(empty[id].is_empty(), chain.is_empty());
        assert_eq!(empty[id].is_forced_strip(), chain.is_forced_strip());
    }
}

/// 与 [`render`] 相同，但把计划留下以读**动态级读数**（插入链器件自己的计数器）。
fn render_with_readings(
    routing: &RoutingGraph,
    master: EntityId,
    inserts: &BTreeMap<EntityId, InsertChain>,
    frames: usize,
    mono: Vec<f32>,
    source_node: EntityId,
) -> (RenderOutput, Vec<InsertMeterReading>, u32) {
    let options = RenderOptions::l1(frames as u64, 2, SR, 0x155).with_threads(1);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts(
        routing,
        master,
        options,
        &BTreeMap::new(),
        inserts,
    )
    .expect("编译");
    let longest_path = plan.longest_path_frames();
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    sources.insert(source_node, Box::new(BufferSource::new(mono)));
    let output = plan.execute(sources).expect("渲染");
    (output, plan.insert_meter_readings(), longest_path)
}

/// ⭐ `#304`：一条轨 + 一台设备 +（可选）一条 `DeviceParam` 泳道的**模型工程**。
fn project_with_device_automation(
    devices: Vec<DeviceDefinition>,
    param_index: usize,
    points: &[(u64, f32)],
) -> YebanProjectV1 {
    let track_id = node(1);
    let mut track = track(devices);
    track.id = track_id;
    if !points.is_empty() {
        let target = AutomationTarget::DeviceParam {
            track_id,
            slot_index: 0,
            param_index,
        };
        let mut lane_points = BTreeMap::new();
        for (tick, value) in points {
            let point = AutomationPoint {
                id: EntityId::new(),
                tick: *tick,
                value: *value,
                curve: CurveType::Linear,
            };
            lane_points.insert(point.id, point);
        }
        track.automation_lanes.insert(
            target,
            AutomationLane {
                target,
                points: lane_points,
                read_enabled: true,
                write_mode: AutomationWriteMode::Off,
                domain: None,
                bound_device_id: None,
            },
        );
    }
    let mut project = YebanProjectV1 {
        master_bus_track_id: node(0xFF),
        ..YebanProjectV1::default()
    };
    project.tracks.insert(track_id, track);
    project
}

/// ⭐ `#304`：编译"带设备参数自动化"的计划并执行，返回母带与通道条读数。
fn render_with_device_automations(
    routing: &RoutingGraph,
    master: EntityId,
    project: &YebanProjectV1,
    frames: usize,
    mono: Vec<f32>,
    source_node: EntityId,
) -> (RenderOutput, Vec<InsertMeterReading>) {
    let automations = device_param_automations(project, SR);
    let forced = forced_insert_instances(&automations);
    let inserts = project_inserts_with_forced_instances(&project.tracks, SR, BPM, &forced);
    let options = RenderOptions::l1(frames as u64, 2, SR, 0x155).with_threads(1);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts(
        routing,
        master,
        options,
        &BTreeMap::new(),
        &inserts,
    )
    .expect("编译");
    for automation in automations.into_values().flatten() {
        assert!(
            plan.attach_device_param_automation(automation),
            "非恒等设备参数泳道必须有运行态可改"
        );
    }
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    sources.insert(source_node, Box::new(BufferSource::new(mono)));
    let output = plan.execute(sources).expect("渲染");
    (output, plan.insert_meter_readings())
}

/// 一条轨的通道条读数（没有运行态 ⇒ 判据自己的前置条件失败）。
fn strip_reading(readings: &[InsertMeterReading], node: EntityId) -> &InsertMeterReading {
    readings
        .iter()
        .find(|reading| reading.node == node)
        .expect("本轨必须有通道条读数")
}

/// 一条压缩器的参数：**硬膝**（`knee_db: 0`）+ 短起振/释放，读数可手算对账。
fn hard_knee_compressor(threshold_db: f32) -> DeviceDefinition {
    effect(&[
        ("threshold_db", threshold_db),
        ("ratio", 4.0),
        ("knee_db", 0.0),
        ("detector_s", 0.005),
        ("attack_s", 0.002),
        ("release_s", 0.050),
        ("makeup_db", 0.0),
    ])
}

/// 判据 1 / 2（`#303` 的核心）：**阈值以上真的被压、阈值以下一个字节都不动**。
#[test]
fn the_compressor_reduces_above_threshold_and_is_transparent_below_it() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 24_000; // 0.5 s：起振/释放都走完，稳态窗口从 0.25 s 起
    let steady = (frames / 2)..frames;

    let fade = (SR as usize / 200).max(1);
    let loud: Vec<f32> = (0..frames)
        .map(|index| {
            let envelope = if index < fade {
                index as f32 / fade as f32
            } else {
                1.0
            };
            let phase = core::f64::consts::TAU * 440.0 * index as f64 / f64::from(SR);
            (0.5f64 * f64::from(envelope) * phase.sin()) as f32
        })
        .collect();
    let baseline = render(
        &routing,
        master,
        &BTreeMap::new(),
        frames,
        loud.clone(),
        track_node,
    );
    let plain_rms = rms(&baseline.samples, steady.start, steady.end);

    let mut tracks = BTreeMap::new();
    tracks.insert(track_node, track(vec![hard_knee_compressor(-24.0)]));
    let inserts = project_inserts(&tracks, SR, BPM);
    let chain = inserts.get(&track_node).expect("压缩参数必须投影出非空链");
    assert!(chain.compresses_statically(), "`threshold_db` ⇒ 压缩级执行");
    let (compressed, readings, longest_path) =
        render_with_readings(&routing, master, &inserts, frames, loud, track_node);

    let compressed_rms = rms(&compressed.samples, steady.start, steady.end);
    let gain_db = 20.0 * (compressed_rms / plain_rms).log10();
    let read = readings
        .iter()
        .find(|reading| reading.node == track_node)
        .expect("本轨必须有通道条读数");
    println!(
        "压缩读数: 基线 RMS = {plain_rms:.6} / 压缩后 = {compressed_rms:.6} ⇒ {gain_db:+.3} dB；\
         器件读数 maxReduction = {:.3} dB / currentReduction = {:.3} dB / reductions = {} / \
         stripFrames = {} / detector = {:.3} dBFS / longestPath = {longest_path}",
        read.max_reduction_db,
        read.current_reduction_db,
        read.gain_reductions,
        read.strip_frames,
        read.detector_level_db
    );
    assert!(
        (gain_db - (-11.23)).abs() < 1.0,
        "稳态增益衰减必须是 −11.23±1.0 dB（手算 (1−1/4)·(−9.03+24)），实得 {gain_db:+.3} dB"
    );
    assert!(
        read.max_reduction_db > 10.0,
        "器件自己的最大衰减读数必须 > 10 dB，实得 {}",
        read.max_reduction_db
    );
    assert!(
        read.gain_reductions > 0 && read.gain_reductions <= read.strip_frames,
        "被压帧数必须在 (0, stripFrames] 内，实得 {}/{}",
        read.gain_reductions,
        read.strip_frames
    );
    assert!(
        read.gain_reductions >= read.strip_frames - 1_000,
        "稳态正弦（淡入 240 帧）⇒ 至少 95.8% 的帧被压，实得 {}/{}",
        read.gain_reductions,
        read.strip_frames
    );
    assert!(
        (read.detector_level_db - (-9.03)).abs() < 1.0,
        "检波器电平必须是 −9.03±1.0 dBFS（声相之前的真 RMS），实得 {}",
        read.detector_level_db
    );

    let quiet = burst(440.0, frames, frames, 0.02);
    let quiet_baseline = render(
        &routing,
        master,
        &BTreeMap::new(),
        frames,
        quiet.clone(),
        track_node,
    );
    let (quiet_compressed, quiet_readings, _) =
        render_with_readings(&routing, master, &inserts, frames, quiet, track_node);
    let quiet_read = quiet_readings
        .iter()
        .find(|reading| reading.node == track_node)
        .expect("本轨必须有通道条读数");
    println!(
        "阈值以下读数: digest 基线 = {} / 压缩后 = {}；maxReduction = {:.6} dB / reductions = {}",
        hex(&quiet_baseline.digest),
        hex(&quiet_compressed.digest),
        quiet_read.max_reduction_db,
        quiet_read.gain_reductions
    );
    assert_eq!(
        quiet_compressed.digest, quiet_baseline.digest,
        "阈值以下必须与无压缩逐字节相同（母带）"
    );
    assert_eq!(
        quiet_read.max_reduction_db, 0.0,
        "阈值以下不得出现任何增益衰减"
    );
    assert_eq!(quiet_read.gain_reductions, 0, "阈值以下不得计一次压缩");
}

/// ⭐ `#304` 判据 2/3：`threshold_db` 泳道**真的改压缩量**（GR 读数随泳道变化），
#[test]
fn an_automated_compressor_threshold_changes_the_compression_amount_and_the_master() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 24_000;
    let fade = (SR as usize / 200).max(1);
    let loud: Vec<f32> = (0..frames)
        .map(|index| {
            let envelope = if index < fade {
                index as f32 / fade as f32
            } else {
                1.0
            };
            let phase = core::f64::consts::TAU * 440.0 * index as f64 / f64::from(SR);
            (0.5f64 * f64::from(envelope) * phase.sin()) as f32
        })
        .collect();

    let base_project = project_with_device_automation(vec![hard_knee_compressor(-30.0)], 0, &[]);
    let ramp_project = project_with_device_automation(
        vec![hard_knee_compressor(-30.0)],
        0,
        &[(0, -30.0), (960, -12.0)],
    );
    let flat_project = project_with_device_automation(
        vec![hard_knee_compressor(-30.0)],
        0,
        &[(0, -30.0), (480, -30.0), (960, -30.0)],
    );

    let (base, base_readings) = render_with_device_automations(
        &routing,
        master,
        &base_project,
        frames,
        loud.clone(),
        track_node,
    );
    let (ramp, ramp_readings) = render_with_device_automations(
        &routing,
        master,
        &ramp_project,
        frames,
        loud.clone(),
        track_node,
    );
    let (flat, flat_readings) =
        render_with_device_automations(&routing, master, &flat_project, frames, loud, track_node);
    let base_read = strip_reading(&base_readings, track_node);
    let ramp_read = strip_reading(&ramp_readings, track_node);
    let flat_read = strip_reading(&flat_readings, track_node);
    println!(
        "### #304 threshold: base digest={} maxGR={:.3} curGR={:.3} / \
         ramp digest={} maxGR={:.3} curGR={:.3} / flat digest={} maxGR={:.3} curGR={:.3}",
        hex(&base.digest),
        base_read.max_reduction_db,
        base_read.current_reduction_db,
        hex(&ramp.digest),
        ramp_read.max_reduction_db,
        ramp_read.current_reduction_db,
        hex(&flat.digest),
        flat_read.max_reduction_db,
        flat_read.current_reduction_db
    );

    assert!(
        base_read.max_reduction_db > 15.0,
        "静态 −30 dB 阈值必须压 > 15 dB，实得 {}",
        base_read.max_reduction_db
    );
    assert!(
        ramp_read.current_reduction_db < 8.0,
        "泳道末端 −12 dB 阈值的稳态 GR 必须 < 8 dB，实得 {}",
        ramp_read.current_reduction_db
    );
    assert!(
        base_read.current_reduction_db - ramp_read.current_reduction_db > 5.0,
        "GR 必须随泳道变化（静态 {} / 泳道末端 {}）",
        base_read.current_reduction_db,
        ramp_read.current_reduction_db
    );
    assert_ne!(
        ramp.digest, base.digest,
        "阈值泳道必须真的改母带（静默无效会得到相同摘要）"
    );
    assert_eq!(
        flat.digest, base.digest,
        "处处等于静态值 ⇒ 必须逐字节等于无泳道"
    );
    assert_eq!(
        flat_read.max_reduction_db.to_bits(),
        base_read.max_reduction_db.to_bits(),
        "恒等泳道的 GR 读数也必须等于无泳道"
    );
    assert_eq!(
        flat_read.current_reduction_db.to_bits(),
        base_read.current_reduction_db.to_bits()
    );
}

/// ⭐ `#304` 边界判据（用户裁决：⛔ 只登记"报 applied 而听不出"）：
#[test]
fn an_explicitly_disabled_compressor_is_applied_but_has_zero_gr() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 24_000;
    let fade = (SR as usize / 200).max(1);
    let loud: Vec<f32> = (0..frames)
        .map(|index| {
            let envelope = if index < fade {
                index as f32 / fade as f32
            } else {
                1.0
            };
            let phase = core::f64::consts::TAU * 440.0 * index as f64 / f64::from(SR);
            (0.5f64 * f64::from(envelope) * phase.sin()) as f32
        })
        .collect();
    let disabled = || effect(&[("compressor_enabled", 0.0), ("threshold_db", -20.0)]);
    let base_project = project_with_device_automation(vec![disabled()], 1, &[]);
    let ramp_project =
        project_with_device_automation(vec![disabled()], 1, &[(0, -20.0), (960, -40.0)]);

    let automations = device_param_automations(&ramp_project, SR);
    let automation = automations
        .get(&track_node)
        .and_then(|lanes| lanes.first())
        .expect("门槛泳道必须被扫描到");
    assert!(automation.is_applicable(), "参数本身有落点（applied 语义）");
    assert!(!automation.is_identity(), "曲线必须是非恒等的");

    let (base, _) = render_with_device_automations(
        &routing,
        master,
        &base_project,
        frames,
        loud.clone(),
        track_node,
    );
    let (ramp, readings) =
        render_with_device_automations(&routing, master, &ramp_project, frames, loud, track_node);
    let read = strip_reading(&readings, track_node);
    println!(
        "### #304 disabled compressor + threshold lane: base digest={} / lane digest={} / \
         maxGR={:.6} curGR={:.6} reductions={}",
        hex(&base.digest),
        hex(&ramp.digest),
        read.max_reduction_db,
        read.current_reduction_db,
        read.gain_reductions
    );
    assert_eq!(
        ramp.digest, base.digest,
        "压缩级静态旁通 ⇒ 阈值泳道听不出（母带逐字节相同）"
    );
    assert_eq!(read.gain_reductions, 0, "旁通的压缩级不得计一次压缩");
    assert_eq!(
        read.max_reduction_db.to_bits(),
        0.0f32.to_bits(),
        "旁通的压缩级最大 GR 必须逐位为 0"
    );
    assert_eq!(
        read.current_reduction_db.abs().to_bits(),
        0.0f32.to_bits(),
        "旁通的压缩级当前 GR 必须为 0（器件读数是 -0.0，数值 0）"
    );
}

/// 判据 3（`#303` 裁决三）：**无 lookahead、零延迟** ⇒ 输出帧数不变、冲激不移位、
#[test]
fn a_compressor_adds_no_latency_and_does_not_touch_pdc() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 24_000;
    let impulse_at = 1_000usize;
    let mut mono = vec![0.0f32; frames];
    mono[impulse_at] = 0.5;

    let baseline = render(
        &routing,
        master,
        &BTreeMap::new(),
        frames,
        mono.clone(),
        track_node,
    );
    let mut tracks = BTreeMap::new();
    tracks.insert(
        track_node,
        track(vec![effect(&[
            ("threshold_db", 0.0),
            ("ratio", 4.0),
            ("knee_db", 0.0),
        ])]),
    );
    let inserts = project_inserts(&tracks, SR, BPM);
    let (compressed, readings, longest_path) =
        render_with_readings(&routing, master, &inserts, frames, mono, track_node);

    let strip = yeban_dsp::channel_strip::ChannelStrip::new(
        yeban_dsp::channel_strip::ChannelStripParams::DEFAULT,
        SR as f32,
    );
    println!(
        "零延迟读数: frames 基线 = {} / 压缩后 = {}（请求 {frames}）；digest 基线 = {} / 压缩后 = {}；\
         ChannelStrip::latency_samples = {}；longestPath = {longest_path}；reductions = {}",
        baseline.frames,
        compressed.frames,
        hex(&baseline.digest),
        hex(&compressed.digest),
        strip.latency_samples(),
        readings
            .iter()
            .find(|reading| reading.node == track_node)
            .map_or(0, |reading| reading.gain_reductions)
    );
    assert_eq!(strip.latency_samples(), 0, "通道条/压缩器的延迟契约是 0");
    assert_eq!(
        compressed.frames, frames as u64,
        "零延迟 ⇒ 输出帧数必须等于请求帧数"
    );
    assert_eq!(
        compressed.frames, baseline.frames,
        "零延迟 ⇒ 有/无压缩的输出帧数必须相同"
    );
    assert_eq!(
        compressed.digest, baseline.digest,
        "阈上不触发时压缩器必须逐位透明（任何延迟都会破坏这一条）"
    );
    assert_eq!(longest_path, 0, "压缩器不进 PDC 表 ⇒ L_max 仍是 0");
}

/// 正对照（`#303` 判据 4）：**没有 `threshold_db` 的工程**逐字节等于改前。
const NO_COMPRESSOR_MASTER_DIGEST: &str =
    "11f47f5b2abf50437868a7064403f799f7b9489a40ccf199caf75dde66263625";

#[test]
fn a_project_without_compressor_params_keeps_its_master_bytes() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 24_000;
    let mono = burst(440.0, frames, frames, 0.3);

    let mut tracks = BTreeMap::new();
    tracks.insert(track_node, track(vec![effect(&[("input_gain_db", -6.0)])]));
    let inserts = project_inserts(&tracks, SR, BPM);
    assert!(!inserts.is_empty(), "增益级必须投影出非空链");
    assert!(
        inserts.values().all(|chain| !chain.compresses_statically()),
        "没有压缩参数 ⇒ 任何链都不得执行压缩级"
    );
    assert!(
        statically_compressing_nodes(&tracks).is_empty(),
        "预扫描也必须判成'没有会压缩的轨'"
    );
    let rendered = render(&routing, master, &inserts, frames, mono, track_node);
    println!(
        "正对照读数（无 threshold_db）: digest = {}",
        hex(&rendered.digest)
    );
    assert_eq!(
        hex(&rendered.digest),
        NO_COMPRESSOR_MASTER_DIGEST,
        "没有压缩参数的工程必须逐字节等于 #303 之前的母带"
    );
}

/// 机制判据：pre-pan tap 的**静态预扫描**（[`statically_compressing_nodes`]）与编译出来的链同解。
#[test]
fn statically_compressing_nodes_agree_with_the_compiled_chains() {
    let compressor = node(2);
    let gain_only = node(3);
    let eq_only = node(4);
    let explicit_off = node(5);
    let threshold_alias = node(6);
    let mut tracks = BTreeMap::new();
    tracks.insert(compressor, track(vec![hard_knee_compressor(-18.0)]));
    tracks.insert(gain_only, track(vec![effect(&[("input_gain_db", -3.0)])]));
    tracks.insert(eq_only, track(vec![effect(&[("eq_low_gain", 6.0)])]));
    tracks.insert(
        explicit_off,
        track(vec![effect(&[("compressor_enabled", 0.0)])]),
    );
    tracks.insert(
        threshold_alias,
        track(vec![effect(&[("threshold", -12.0)])]),
    );

    let inserts = project_inserts(&tracks, SR, BPM);
    let from_chains: BTreeSet<EntityId> = inserts
        .iter()
        .filter(|(_, chain)| chain.compresses_statically())
        .map(|(&id, _)| id)
        .collect();
    let pre_scan = statically_compressing_nodes(&tracks);
    println!("预扫描读数: statically_compressing_nodes = {pre_scan:?}；来自链 = {from_chains:?}");
    assert_eq!(pre_scan, from_chains, "预扫描与编译出来的链必须同解");
    assert_eq!(
        pre_scan,
        BTreeSet::from([compressor, threshold_alias]),
        "只有真的写了压缩参数的轨会压缩（显式 0 的开关不算）"
    );
}

/// ⭐ `#309` 机制判据：pre-pan tap 的**并集**判据必须**精度匹配**。
#[test]
fn compressing_nodes_with_lanes_counts_only_a_nonidentity_compressor_enabled_lane() {
    let devices = || {
        vec![effect(&[
            ("compressor_enabled", 0.0),
            ("threshold_db", -12.0),
        ])]
    };
    let track_id = node(1);
    let union = |project: &YebanProjectV1| {
        let automations = device_param_automations(project, SR);
        let nodes = compressing_nodes_with_lanes(&project.tracks, &automations);
        let forced = forced_insert_instances(&automations);
        (nodes, forced)
    };

    let plain = project_with_device_automation(devices(), 0, &[]);
    let (nodes, forced) = union(&plain);
    assert!(forced.strip.is_empty());
    assert!(nodes.is_empty(), "没有泳道 ⇒ 不压缩：{nodes:?}");

    let ramp = project_with_device_automation(devices(), 0, &[(0, 0.0), (1920, 1.0)]);
    let automations = device_param_automations(&ramp, SR);
    assert!(
        statically_compressing_nodes(&ramp.tracks).is_empty(),
        "静态预扫描必须仍空（这是 #308 的缺陷面）"
    );
    assert_eq!(
        compressing_nodes_with_lanes(&ramp.tracks, &automations),
        BTreeSet::from([track_id]),
        "非恒等 `compressor_enabled` 泳道 ⇒ 该轨会压缩 ⇒ 并集必须含它"
    );

    let flat = project_with_device_automation(devices(), 0, &[(0, 0.0), (1920, 0.0)]);
    let (nodes, _) = union(&flat);
    assert!(nodes.is_empty(), "平泳道是恒等 ⇒ 不得搬声相：{nodes:?}");

    let threshold_only = project_with_device_automation(devices(), 1, &[(0, -24.0), (1920, -6.0)]);
    let (nodes, forced) = union(&threshold_only);
    assert!(
        forced.strip.contains(&track_id),
        "对照：粗粒度扫描器会把这条轨置位（所以 ⛔ 不能拿它当 pre-pan 判据）"
    );
    assert!(
        nodes.is_empty(),
        "静态关时 `threshold_db` 泳道听不出 ⇒ 不得搬声相：{nodes:?}"
    );

    let target = AutomationTarget::DeviceParam {
        track_id,
        slot_index: 0,
        param_index: 0,
    };
    let mut disabled = project_with_device_automation(devices(), 0, &[(0, 0.0), (1920, 1.0)]);
    disabled
        .tracks
        .get_mut(&track_id)
        .expect("轨必须存在")
        .automation_lanes
        .get_mut(&target)
        .expect("泳道必须存在")
        .read_enabled = false;
    let (nodes, _) = union(&disabled);
    assert!(
        nodes.is_empty(),
        "read_enabled:false ⇒ 不得搬声相：{nodes:?}"
    );

    let static_on =
        project_with_device_automation(vec![effect(&[("compressor_enabled", 1.0)])], 0, &[]);
    let (nodes, _) = union(&static_on);
    assert_eq!(
        nodes,
        BTreeSet::from([track_id]),
        "静态开 ⇒ 并集必须含它（静态那一半没丢）"
    );
}

/// 判据（`#310`）：`pub fn` 名字以 `compress` 开头时，**必须**说清它看的是哪一半 ——
#[test]
fn pub_functions_about_compression_say_whether_they_mean_statically() {
    /// 规则本体：正/反对照都走这一个函数（⛔ 两边各写一套）。
    fn name_says_which_half(name: &str) -> bool {
        !name.starts_with("compress") || name.contains("statically") || name.contains("_with_lanes")
    }

    assert!(name_says_which_half("compresses_statically"));
    assert!(name_says_which_half("compressing_nodes_with_lanes"));
    assert!(!name_says_which_half("compresses"));
    assert!(!name_says_which_half("compressing_nodes"));

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut scanned = 0usize;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for entry in std::fs::read_dir(&root).expect("读 src/") {
        let path = entry.expect("目录项").path();
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("读源文件");
        scanned += 1;
        for (index, line) in source.lines().enumerate() {
            let trimmed = line.trim_start();
            let rest = trimmed
                .strip_prefix("pub fn ")
                .or_else(|| trimmed.strip_prefix("pub const fn "))
                .or_else(|| trimmed.strip_prefix("pub(crate) fn "));
            let Some(rest) = rest else { continue };
            let name = rest
                .split(|c: char| c == '(' || c == '<' || c.is_whitespace())
                .next()
                .expect("函数名");
            if !name.starts_with("compress") {
                continue;
            }
            seen.insert(name.to_owned());
            assert!(
                name_says_which_half(name),
                "{}:{}: `{name}` 的名字没说清是静态还是并集 ⇒ 静态语义必须含 `statically`、\
                 并集必须含 `_with_lanes`（#310；否则未来调用者会退回 #308）",
                path.display(),
                index + 1
            );
        }
    }
    assert!(
        scanned >= 7,
        "至少扫到 7 个源文件（与 `quantifier_lower_bounds.rs` 同一条下界），实际 {scanned}"
    );
    assert!(
        seen.contains("compresses_statically") && seen.contains("compressing_nodes_with_lanes"),
        "本判据必须真的扫到 `compresses_statically` 与 `compressing_nodes_with_lanes`：{seen:?}"
    );
}

/// 延迟拼写对账（[T-FIX-1546] 改为直接遍历**共享实现**的拼写表）：
#[test]
fn delay_names_are_the_projection_whitelist() {
    for &(name, _) in DelayField::SPELLINGS {
        let chain = InsertChain::from_devices(&[effect(&[(name, 0.5)])], SR, BPM);
        assert!(!chain.delay().is_empty(), "`{name}` 必须被延迟投影认下");
        assert!(
            !track_has_unhandled_dsp(&track(vec![effect(&[(name, 0.5)])])),
            "`{name}` 已被消费，不该再登记 `deviceChainDsp`"
        );
    }
    let unknown = InsertChain::from_devices(&[effect(&[("delay_foo", 0.5)])], SR, BPM);
    assert!(unknown.delay().is_empty());
}

/// `project_inserts` 的 bpm 透传：同一台同步设备在 84 BPM 与 120 BPM 下
#[test]
fn delay_projection_uses_the_project_bpm() {
    let track_id = node(77);
    let mut tracks = BTreeMap::new();
    tracks.insert(
        track_id,
        track(vec![effect(&[
            ("delay_sync_enabled", 1.0),
            ("delay_sync_num", 1.0),
            ("delay_sync_den", 2.0),
            ("delay_sync_dotted", 1.0),
            ("delay_time_s", 0.3),
        ])]),
    );
    let at_84 = project_inserts(&tracks, SR, 84.0);
    let chain_84 = at_84.get(&track_id).expect("84 BPM 应有插入链");
    assert_eq!(chain_84.delay().first().expect("延迟").time_s, 2.0);
    let at_120 = project_inserts(&tracks, SR, 120.0);
    let chain_120 = at_120.get(&track_id).expect("120 BPM 应有插入链");
    assert_eq!(chain_120.delay().first().expect("延迟").time_s, 1.5);
}

/// 判据（T-FIX-2014226）：第二台带通道条名字的设备**不再**被标记 —— 多源已执行。
#[test]
fn second_strip_device_executes_and_is_not_reported() {
    let two_strips = track(vec![
        effect(&[("eq_low_gain", 6.0)]),
        effect(&[("eq_high_gain", 3.0), ("output_gain_db", -2.0)]),
    ]);
    assert_eq!(
        strip_source_slot(&two_strips),
        Some(0),
        "首台仍是来源：本修复不改单源语义（自动化仍只落首台）"
    );
    assert!(
        !track_has_unhandled_dsp(&two_strips),
        "两台设备的参数都被离线路径消费 ⇒ 不登记 deviceChainDsp"
    );
}

/// 判据（T-FIX-2014226）：`track_has_unhandled_dsp` 的边界 —— 单台 / 顺序 / 旁通 / 别族 / 空参数。
#[test]
fn track_has_unhandled_dsp_boundary_cases() {
    let single = track(vec![effect(&[("eq_low_gain", 6.0)])]);
    assert!(!track_has_unhandled_dsp(&single), "单台来源仍被消费");

    let reverb_first = track(vec![
        effect(&[("reverb_decay_s", 1.2)]),
        effect(&[("eq_low_gain", 6.0)]),
    ]);
    assert_eq!(strip_source_slot(&reverb_first), Some(1));
    assert!(
        !track_has_unhandled_dsp(&reverb_first),
        "两台的参数都被消费"
    );

    let mut bypassed = effect(&[("eq_high_gain", 3.0)]);
    bypassed.bypassed = true;
    let bypassed_second = track(vec![effect(&[("eq_low_gain", 6.0)]), bypassed]);
    assert!(!track_has_unhandled_dsp(&bypassed_second));

    let reverb_second = track(vec![
        effect(&[("eq_low_gain", 6.0)]),
        effect(&[("reverb_decay_s", 1.2)]),
    ]);
    assert!(
        !track_has_unhandled_dsp(&reverb_second),
        "混响参数同样被消费"
    );

    let empty_second = track(vec![effect(&[("eq_low_gain", 6.0)]), effect(&[])]);
    assert!(
        track_has_unhandled_dsp(&empty_second),
        "空参数设备仍由既有规则登记"
    );
}

/// `#346`：动态 EQ 的两个新字段（`deq_q` / `deq_ratio`）必须穿过**离线投影**。
#[test]
fn the_dynamic_eq_q_and_ratio_survive_the_projection() {
    let chain = InsertChain::from_devices(
        &[effect(&[
            ("deq_freq", 4800.0),
            ("deq_threshold_db", -30.0),
            ("deq_cut_db", 4.0),
            ("deq_q", 3.5),
            ("deq_ratio", 6.0),
        ])],
        SR,
        BPM,
    );
    let strip = chain
        .strip()
        .first()
        .expect("五个 deq 字段都识别 ⇒ 必有通道条");
    assert_eq!(strip.dyn_eq.freq_hz, 4800.0);
    assert_eq!(strip.dyn_eq.max_cut_db, 4.0);
    assert_eq!(strip.dyn_eq.q, 3.5, "`deq_q` 必须落到 DynEqParams::q");
    assert_eq!(
        strip.dyn_eq.ratio, 6.0,
        "`deq_ratio` 必须落到 DynEqParams::ratio"
    );

    let alias = InsertChain::from_devices(
        &[effect(&[
            ("dyn_eq_q", 2.0),
            ("dyn_eq_ratio", 2.0),
            ("deq_cut_db", 3.0),
        ])],
        SR,
        BPM,
    );
    let strip = alias.strip().first().expect("别名同样识别");
    assert_eq!(strip.dyn_eq.q, 2.0);
    assert_eq!(strip.dyn_eq.ratio, 2.0);
}

/// `#346`：M/S 中频（`ms_mid_gain_db` / `ms_mid_freq_hz`）穿过离线投影。
#[test]
fn the_ms_mid_fields_survive_the_projection() {
    let chain = InsertChain::from_devices(
        &[effect(&[
            ("ms_mid_gain_db", 2.5),
            ("ms_mid_freq_hz", 3200.0),
            ("mono_below_hz", 180.0),
        ])],
        SR,
        BPM,
    );
    let strip = chain.strip().first().expect("三个字段都识别");
    assert_eq!(strip.ms_mid_gain_db, 2.5);
    assert_eq!(strip.ms_mid_freq_hz, 3200.0);
    assert_eq!(strip.mono_below_hz, 180.0);

    let alias = InsertChain::from_devices(
        &[effect(&[("ms_mid_gain", -1.5), ("ms_mid_freq", 4000.0)])],
        SR,
        BPM,
    );
    let strip = alias.strip().first().expect("别名同样识别");
    assert_eq!(strip.ms_mid_gain_db, -1.5);
    assert_eq!(strip.ms_mid_freq_hz, 4000.0);
}

/// T-FIX-2006378 定向测试（红前绿后）：两台 strip-family 设备串联（压缩器 → EQ），
#[test]
fn two_strip_devices_in_series_each_contribute_to_the_output() {
    let master = node(0xFF);
    let track_node = node(1);
    let routing = graph(
        &[master, track_node],
        &[(track_node, master, RoutingKind::TrackToBus)],
    );
    let frames = 24_000; // 0.5 s
    let mono = burst(80.0, frames, frames, 0.1);

    let compressor = [("threshold_db", -30.0), ("ratio", 4.0)];
    let eq_plus = [("eq_low_gain", 18.0), ("eq_low_freq", 120.0)];
    let eq_minus = [("eq_low_gain", -18.0), ("eq_low_freq", 120.0)];

    let render_with = |devices: Vec<DeviceDefinition>| {
        let mut tracks = BTreeMap::new();
        tracks.insert(track_node, track(devices));
        let inserts = project_inserts(&tracks, SR, BPM);
        render(&routing, master, &inserts, frames, mono.clone(), track_node)
    };
    let base = render_with(vec![effect(&compressor), effect(&eq_plus)]);
    let changed = render_with(vec![effect(&compressor), effect(&eq_minus)]);
    let mut bypassed_eq = effect(&eq_plus);
    bypassed_eq.bypassed = true;
    let bypassed = render_with(vec![effect(&compressor), bypassed_eq]);
    let deleted = render_with(vec![effect(&compressor)]);

    let bits = |samples: &[f32]| samples.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    let base_bits = bits(&base.samples);
    let changed_bits = bits(&changed.samples);
    let bypassed_bits = bits(&bypassed.samples);
    let deleted_bits = bits(&deleted.samples);
    println!("T-FIX-2006378 读数: 基线/改参/旁路/删除 四档样本逐位比较（帧数 {frames}）");
    assert_ne!(base_bits, changed_bits, "第二台参数变化必须改变输出");
    assert_ne!(base_bits, bypassed_bits, "旁路第二台必须改变输出");
    assert_ne!(base_bits, deleted_bits, "删除第二台必须改变输出");
    assert_eq!(
        bypassed_bits, deleted_bits,
        "旁路 = 删除（第二台不贡献），这是正确语义"
    );
    assert_ne!(changed_bits, bypassed_bits, "改参与旁路输出互不相同");
}

/// 判据（`T-FIX-2016882`）：延迟同步四参数**不可自动化** —— 块边界处理是空操作，
/// 接受泳道即静默失效。同步名不得进落点名单，泳道须响亮报残留；
/// 其余 `delay_*` 自动化不变，同步参数的静态写面（投影换算）不受影响。
#[test]
fn delay_sync_params_are_not_automatable_and_lanes_report_residual() {
    for name in [
        "delay_sync_enabled",
        "delay_sync",
        "delay_sync_num",
        "delay_sync_den",
        "delay_sync_dotted",
    ] {
        assert!(
            !is_applied_device_param_name(name),
            "{name} 不得是自动化落点名"
        );
        assert!(
            !APPLIED_DEVICE_PARAM_NAMES.contains(&name),
            "{name} 不得出现在落点名单里"
        );
    }
    for name in ["delay_time_s", "delay_feedback", "delay_mix", "delay_damp"] {
        assert!(is_applied_device_param_name(name), "{name} 仍须可自动化");
    }

    let devices = vec![effect(&[
        ("delay_mix", 0.3),
        ("delay_sync_enabled", 1.0),
        ("delay_sync_num", 3.0),
        ("delay_sync_den", 8.0),
        ("delay_sync_dotted", 1.0),
    ])];
    let track_id = node(1);
    let rendered = [track_id];

    // 同步参数泳道：无落点 + 残留原因响亮上报（不是静默接受）。
    for param_index in 1..=4 {
        let project =
            project_with_device_automation(devices.clone(), param_index, &[(0, 1.0), (1920, 2.0)]);
        let target = AutomationTarget::DeviceParam {
            track_id,
            slot_index: 0,
            param_index,
        };
        assert!(
            !device_param_lane_is_applicable(&project, &target),
            "同步参数泳道（param_index={param_index}）不得有落点"
        );
        assert_eq!(
            unsupported_lane_reason(&project, &target, &[], &[], &rendered),
            Some(LaneResidual::DeviceParamNotChannelStrip),
            "同步参数泳道必须响亮报残留"
        );
    }

    // 对照：delay_mix 泳道仍有落点。
    let project = project_with_device_automation(devices, 0, &[(0, 0.3), (1920, 0.6)]);
    let target = AutomationTarget::DeviceParam {
        track_id,
        slot_index: 0,
        param_index: 0,
    };
    assert!(
        device_param_lane_is_applicable(&project, &target),
        "delay_mix 泳道仍须有落点"
    );
    assert_eq!(
        unsupported_lane_reason(&project, &target, &[], &[], &rendered),
        None,
        "delay_mix 泳道不得报残留"
    );
}

#[test]
fn studio_six_plugins_render_deterministically_with_sha256_stability() {
    let track_id = node(101);
    let master_id = node(102);

    let mut amp = effect(&[("amp_drive", 0.45), ("amp_mix", 0.8)]);
    amp.ir_asset = Some("ir:cab-4x12-v30".to_owned());

    let devices = vec![
        effect(&[("vocal_rider_target_db", -16.0), ("vocal_rider_mix", 0.7)]),
        effect(&[("deesser_freq_hz", 6500.0), ("deesser_thresh_db", -24.0)]),
        effect(&[
            ("mb_low_thresh_db", -24.0),
            ("mb_low_ratio", 4.0),
            ("mb_mix", 0.8),
        ]),
        amp,
        effect(&[("micropitch_detune_cents", 10.0), ("micropitch_mix", 0.25)]),
        effect(&[("vocal_shifter_pitch_st", 2.0), ("vocal_shifter_mix", 0.5)]),
    ];

    let routing = graph(
        &[track_id, master_id],
        &[(track_id, master_id, RoutingKind::TrackToBus)],
    );
    let mut inserts = BTreeMap::new();
    inserts.insert(track_id, InsertChain::from_devices(&devices, SR, BPM));

    let frames = 4096;
    let src_audio = burst(220.0, frames, 2048, 0.5);

    let out_a = render(
        &routing,
        master_id,
        &inserts,
        frames,
        src_audio.clone(),
        track_id,
    );
    let out_b = render(&routing, master_id, &inserts, frames, src_audio, track_id);

    assert!(
        out_a.samples.iter().all(|s| s.is_finite()),
        "六大插件串联输出必须全有限"
    );
    assert!(
        rms(&out_a.samples, 0, frames) > 1e-4,
        "六大插件串联输出不应全静音"
    );
    assert_eq!(
        hex(&out_a.digest),
        hex(&out_b.digest),
        "六大插件串联两次离线渲染必须逐比特确定性一致"
    );
    assert_eq!(out_a.samples, out_b.samples);
}

#[test]
fn multiband_comp_external_sidechain_low_only_ducks_bass_in_offline_render() {
    let kick_id = node(201);
    let bass_id = node(202);
    let master_id = node(203);

    let frames = 4800;
    let kick_mono = burst(60.0, frames, frames, 0.9);
    let bass_mono: Vec<f32> = (0..frames)
        .map(|i| {
            let t = i as f64 / SR as f64;
            let low = (2.0 * std::f64::consts::PI * 80.0 * t).sin() * 0.4;
            let high = (2.0 * std::f64::consts::PI * 4000.0 * t).sin() * 0.25;
            (low + high) as f32
        })
        .collect();

    let mb_device = effect(&[
        ("mb_low_thresh_db", -36.0),
        ("mb_low_ratio", 10.0),
        ("mb_mid_thresh_db", 0.0),
        ("mb_high_thresh_db", 0.0),
        ("mb_attack_ms", 1.0),
        ("mb_release_ms", 80.0),
        ("mb_sc_low_only", 1.0),
    ]);

    let mut routing = graph(
        &[kick_id, bass_id, master_id],
        &[
            (kick_id, bass_id, RoutingKind::Sidechain),
            (kick_id, master_id, RoutingKind::TrackToBus),
            (bass_id, master_id, RoutingKind::TrackToBus),
        ],
    );
    // 让 kick 不直出母带（-120 dB），只作为 bass 的外部侧链键信号，同时避免被图剪枝移除。
    for edge in routing.edges.values_mut() {
        if edge.source_node == kick_id && edge.destination_node == master_id {
            edge.gain_db = Some(-60.0);
        }
    }
    let mut tracks = BTreeMap::new();
    tracks.insert(kick_id, track(Vec::new()));
    tracks.insert(bass_id, track(vec![mb_device.clone()]));
    tracks.insert(master_id, track(Vec::new()));
    let armed = statically_compressing_nodes(&tracks);
    assert!(
        armed.contains(&bass_id),
        "挂有激活 MultibandComp 的轨道必须被 statically_compressing_nodes 识别为可受外部侧链"
    );

    let mut inserts = BTreeMap::new();
    inserts.insert(bass_id, InsertChain::from_devices(&[mb_device], SR, BPM));
    let options = RenderOptions::l1(frames as u64, 2, SR, 0x255).with_threads(1);

    let mut plan_sc = RenderPlan::compile_with_latencies_and_inserts(
        &routing,
        master_id,
        options,
        &BTreeMap::new(),
        &inserts,
    )
    .expect("侧链编译");
    plan_sc.attach_key_armed_nodes(&armed);
    assert!(
        plan_sc.sidechain_skips().is_empty(),
        "MultibandComp 侧链边不应被跳过：{:?}",
        plan_sc.sidechain_skips()
    );
    let mut srcs_sc: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    srcs_sc.insert(kick_id, Box::new(BufferSource::new(kick_mono)));
    srcs_sc.insert(bass_id, Box::new(BufferSource::new(bass_mono.clone())));
    let out_sc = plan_sc.execute(srcs_sc).expect("侧链渲染");

    let mut plan_dry = RenderPlan::compile_with_latencies_and_inserts(
        &routing,
        master_id,
        options,
        &BTreeMap::new(),
        &inserts,
    )
    .expect("对照编译");
    plan_dry.attach_key_armed_nodes(&armed);
    let mut srcs_dry: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    srcs_dry.insert(kick_id, Box::new(BufferSource::new(vec![0.0; frames])));
    srcs_dry.insert(bass_id, Box::new(BufferSource::new(bass_mono)));
    let out_dry = plan_dry.execute(srcs_dry).expect("对照渲染");

    let low_sc = tone_energy(&out_sc.samples, 1024, frames, 80.0);
    let low_dry = tone_energy(&out_dry.samples, 1024, frames, 80.0);
    let high_sc = tone_energy(&out_sc.samples, 1024, frames, 4000.0);
    let high_dry = tone_energy(&out_dry.samples, 1024, frames, 4000.0);

    assert!(
        low_sc < low_dry * 0.6,
        "外部侧链键信号应显著压低 80Hz 低频能量：low_sc={low_sc}, low_dry={low_dry}"
    );
    assert!(
        (high_sc - high_dry).abs() / high_dry.max(1e-9) < 0.15,
        "mb_sc_low_only=1 时 4000Hz 高频段能量应基本不受外部侧链影响：high_sc={high_sc}, high_dry={high_dry}"
    );
}

#[test]
fn vocal_rider_lookahead_ms_is_not_automatable_and_reports_residual() {
    assert!(
        !is_applied_device_param_name("vocal_rider_lookahead_ms"),
        "vocal_rider_lookahead_ms 改变 PDC 延迟，不得进入自动化落点"
    );
    assert!(
        is_applied_device_param_name("vocal_rider_target_db"),
        "vocal_rider_target_db 须可自动化"
    );

    let devices = vec![effect(&[
        ("vocal_rider_target_db", -18.0),
        ("vocal_rider_lookahead_ms", 4.0),
    ])];
    let track_id = node(1);
    let rendered = [track_id];

    let project_la = project_with_device_automation(devices.clone(), 1, &[(0, 2.0), (1920, 6.0)]);
    let target_la = AutomationTarget::DeviceParam {
        track_id,
        slot_index: 0,
        param_index: 1,
    };
    assert!(
        !device_param_lane_is_applicable(&project_la, &target_la),
        "vocal_rider_lookahead_ms 泳道不得有落点"
    );
    assert_eq!(
        unsupported_lane_reason(&project_la, &target_la, &[], &[], &rendered),
        Some(LaneResidual::DeviceParamNotChannelStrip),
        "vocal_rider_lookahead_ms 泳道须上报残留"
    );

    let project_ok = project_with_device_automation(devices, 0, &[(0, -20.0), (1920, -14.0)]);
    let target_ok = AutomationTarget::DeviceParam {
        track_id,
        slot_index: 0,
        param_index: 0,
    };
    assert!(device_param_lane_is_applicable(&project_ok, &target_ok));
    assert_eq!(
        unsupported_lane_reason(&project_ok, &target_ok, &[], &[], &rendered),
        None
    );
}

#[test]
fn gate_ducker_external_sidechain_ducks_pad_in_offline_render() {
    let key_id = node(301);
    let pad_id = node(302);
    let master_id = node(303);

    let frames = 4800;
    let key_mono = burst(120.0, frames, frames, 0.9);
    let pad_mono = burst(440.0, frames, frames, 0.4);

    let ducker = effect(&[
        ("gate_mode", 2.0), // Ducker
        ("gate_threshold_db", -24.0),
        ("gate_range_db", -24.0),
        ("gate_attack_s", 0.002),
        ("gate_release_s", 0.05),
    ]);

    let mut tracks = BTreeMap::new();
    tracks.insert(key_id, track(Vec::new()));
    tracks.insert(pad_id, track(vec![ducker.clone()]));
    tracks.insert(master_id, track(Vec::new()));
    let armed = statically_compressing_nodes(&tracks);
    assert!(
        armed.contains(&pad_id),
        "挂有 NoiseGate/Ducker 的轨道必须被 statically_compressing_nodes 识别为可受外部侧链"
    );

    let mut routing = graph(
        &[key_id, pad_id, master_id],
        &[
            (key_id, pad_id, RoutingKind::Sidechain),
            (key_id, master_id, RoutingKind::TrackToBus),
            (pad_id, master_id, RoutingKind::TrackToBus),
        ],
    );
    for edge in routing.edges.values_mut() {
        if edge.source_node == key_id && edge.destination_node == master_id {
            edge.gain_db = Some(-60.0);
        }
    }

    let mut inserts = BTreeMap::new();
    inserts.insert(pad_id, InsertChain::from_devices(&[ducker], SR, BPM));
    let options = RenderOptions::l1(frames as u64, 2, SR, 0x355).with_threads(1);

    let mut plan_sc = RenderPlan::compile_with_latencies_and_inserts(
        &routing,
        master_id,
        options,
        &BTreeMap::new(),
        &inserts,
    )
    .expect("编译");
    plan_sc.attach_key_armed_nodes(&armed);
    assert!(
        plan_sc.sidechain_skips().is_empty(),
        "Gate 侧链边不应被跳过：{:?}",
        plan_sc.sidechain_skips()
    );
    let mut srcs_sc: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    srcs_sc.insert(key_id, Box::new(BufferSource::new(key_mono)));
    srcs_sc.insert(pad_id, Box::new(BufferSource::new(pad_mono.clone())));
    let out_sc = plan_sc.execute(srcs_sc).expect("渲染");

    let mut plan_dry = RenderPlan::compile_with_latencies_and_inserts(
        &routing,
        master_id,
        options,
        &BTreeMap::new(),
        &inserts,
    )
    .expect("对照编译");
    plan_dry.attach_key_armed_nodes(&armed);
    let mut srcs_dry: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    srcs_dry.insert(key_id, Box::new(BufferSource::new(vec![0.0; frames])));
    srcs_dry.insert(pad_id, Box::new(BufferSource::new(pad_mono)));
    let out_dry = plan_dry.execute(srcs_dry).expect("对照渲染");

    let rms_sc = rms(&out_sc.samples, 1024, frames);
    let rms_dry = rms(&out_dry.samples, 1024, frames);
    assert!(
        rms_sc < rms_dry * 0.5,
        "外部侧链键信号应显著触发 Gate Ducker 闪避：rms_sc={rms_sc}, rms_dry={rms_dry}"
    );
}
