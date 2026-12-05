//! T-FIX-2006223：SFZ 实时立体声消除三类回退（音频片段 / 处理总线 / 侧链键抽头）。
//!
//! 三类回退都是 `stereo_track` 判定里的排除条件（`rt.rs` stage 4 门）：
//! 有音频摆放、有处理型总线、有侧链键抽头时，SFZ 源走单声道渲染，右声道丢失。
//! 本片把三条排除都解除（stage 17）。每类各有一条判据：
//!
//! | # | 回退 | 判据 |
//! | :- | :--- | :--- |
//! | 1 | 音频片段 | 硬右 SFZ + 立体声片段：左声道只剩片段（SFZ 不漏进左声道），右声道 = SFZ 右 + 片段右（立体声相加） |
//! | 2 | 处理总线 | 硬右 SFZ 的处理型总线：右声道能量非零且右 >> 左（与硬右声相一致），总线插入计数 > 0 |
//! | 3 | 侧链键抽头 | 右声道独占的立体声 SFZ 作键源：目的压缩器必须压下去（修前单声道抽头只读声道 0 = 0，键静默失效） |
//!
//! 夹具口径：
//!
//! * 判据 1/2 用硬右 SFZ（单声道直流样本 0.4 + `pan=100`，左增益 `cos(π/2)` ≈
//!   6.1e-8、右增益 1.0），因此"右声道"就是信号、"左声道"就是对照。直流样本使峰值
//!   读数不受插值影响，稳态窗取音符中段（起振 / 释放之外）。
//! * 判据 3 必须用**立体声样本**（左 0、右 0.4，无区域声相）：单声道通路只取声道 0，
//!   修前抽头读到的就是 0 —— 硬右声相的单声道样本修前照样读满 0.4（声相在单声道
//!   路里根本不施加），分不出修前修后；只有声道 0 静音的立体声样本才能让修前
//!   的单声道抽头静默、修后的立体声抽头出声。
//!
//! "与离线渲染一致"的对证方式：离线渲染器在 `yeban-render` / `yeban-app`，引擎
//! 测试 crate 不依赖它们，因此这里用**解析期望 + 线性叠加**对证 —— 实时与离线读
//! 同一份 SFZ 摊平表、同一份片段 PCM、同一套增益公式；同一工程内"分开渲染再相加"
//! 与"一起渲染"的峰值相等（线性系统），就是与离线同口径的证据。键抽头那条另有
//! 离线铁证：`yeban-render/src/inserts.rs` 的 `process_with_key` 把键当作立体声
//! 交错信号，左右分开喂检波器（检波取 `max(kl², kr²)`）。

mod support;

use std::sync::Arc;

use support::{
    NoteSpec, audio_clip_asset, bare_track_project, note_project, render_snapshot, rms_peak,
    two_track_project,
};
use yeban_engine::audio_clip::AudioPcm;
use yeban_engine::sfz_instrument::{InMemorySample, SfzInstrument, SfzPlan};
use yeban_engine::snapshot::EngineSnapshot;
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, DeviceDefinition, DeviceKind, EntityId, LoopConfig,
    ParameterValue, RoutingEdge, RoutingKind, YebanProjectV1,
};
use yeban_sfz::parser::ParseLimits;

/// 400 × 128 = 51 200 帧 ≈ 1.07 s @48 kHz。
const QUANTA: usize = 400;

/// 一音符（480 tick = 12 000 帧），音高 60（与 SFZ 区域 `key=60` 对上），力度 127。
const NOTES: [NoteSpec; 1] = [NoteSpec::at(0, 480, 60, 127)];

/// 稳态窗：起振（48 帧）之后、音符结束（12 000 帧）之前。
const FROM: usize = 2000;
const TO: usize = 10_000;

/// 单声道直流样本：逐帧同一电平 ⇒ 峰值读数不受插值影响。
fn dc_sample(amplitude: f32, frames: usize) -> InMemorySample {
    InMemorySample {
        channels: 1,
        pcm: Arc::new(vec![amplitude; frames]),
        sample_hz: 48_000.0,
        loop_points: None,
    }
}

/// 立体声直流样本（交错 L/R）：左 `left`、右 `right`，逐帧同一电平。
fn stereo_dc_sample(left: f32, right: f32, frames: usize) -> InMemorySample {
    let mut pcm = Vec::with_capacity(frames * 2);
    for _ in 0..frames {
        pcm.push(left);
        pcm.push(right);
    }
    InMemorySample {
        channels: 2,
        pcm: Arc::new(pcm),
        sample_hz: 48_000.0,
        loop_points: None,
    }
}

/// `pan` 由参数决定（`100` ＝ 硬右、`0` ＝ 居中、`None` ＝ 不写声相）；其余逐字相同。
/// 区域 `key=60`。
fn plan_with_pan(pan: Option<i32>, sample: &InMemorySample) -> SfzPlan {
    let pan_text = pan.map_or(String::new(), |pan| format!(" pan={pan}"));
    let text = format!(
        "<region> sample=a.wav key=60 pitch_keycenter=60{pan_text} \
         loop_mode=loop_continuous loop_start=0 loop_end=1000 \
         ampeg_attack=0.001 ampeg_sustain=100 ampeg_release=0.001 amp_veltrack=0"
    );
    let instrument = SfzInstrument::load(text, &ParseLimits::default()).expect("有效 SFZ");
    SfzPlan::prepare(&instrument, sample, 48_000.0).expect("SFZ 摊平")
}

/// 一段交织立体声常量 PCM（每帧 L / R）。
fn stereo_dc_pcm(left: f32, right: f32, frames: usize, rate: u32) -> AudioPcm {
    let mut samples = Vec::with_capacity(frames * 2);
    for _ in 0..frames {
        samples.push(left);
        samples.push(right);
    }
    AudioPcm::new(Arc::from(samples.into_boxed_slice()), 2, rate).expect("立体声常量 PCM 必须合法")
}

/// 一段交织立体声常量 PCM（L = 0.02、R = 0.015，24 000 帧）：低电平，
/// 在 −18 dB 阈值下不触发节目检波（与 `sidechain_key.rs` 的同款夹具同口径）。
fn low_stereo_pcm(rate: u32) -> AudioPcm {
    stereo_dc_pcm(0.02, 0.015, 24_000, rate)
}

/// 往一条轨上加一段音频摆放（0 起，`duration_ticks` 长，增益 `gain_db`）。
/// 摆放与轨上已有的 MIDI 片段共存（同一张 `clips` 表）。
fn add_audio_clip(
    project: &mut YebanProjectV1,
    track: EntityId,
    gain_db: f32,
    duration_ticks: u64,
) {
    let clip = EntityId::new();
    let placement = EntityId::new();
    project.clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "Clip".to_owned(),
            content: ClipContent::Audio {
                asset: audio_clip_asset(),
                gain_db,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
            },
        },
    );
    project
        .tracks
        .get_mut(&track)
        .expect("夹具里必须有那条轨")
        .clips
        .insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: clip,
                start_tick: 0,
                duration_ticks,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
}

/// 一张效果器设备（`InternalEffect`）。
fn effect(params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "Strip".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

/// 把设备链接到工程的某条轨上（**只改夹具**，不改模型层）。
fn mount(project: &mut YebanProjectV1, track: EntityId, devices: Vec<DeviceDefinition>) {
    let entry = project.tracks.get_mut(&track).expect("夹具里必须有那条轨");
    entry.devices = devices;
}

/// 一台已武装的通道条（只开 EQ 低架，数值大 ⇒ 输出必变）。
fn armed_strip() -> DeviceDefinition {
    effect(&[("eq_low_gain", 6.0)])
}

/// 键目的上的压缩器：阈值 −18 dB、4:1、硬膝、检波 1 ms、起振 1 ms、释放 50 ms、无 makeup。
/// （与 `sidechain_key.rs` 的 COMP 同款。）
const COMP: [(&str, f32); 8] = [
    ("compressor_enabled", 1.0),
    ("threshold_db", -18.0),
    ("ratio", 4.0),
    ("knee_db", 0.0),
    ("detector_s", 0.001),
    ("attack_s", 0.001),
    ("release_s", 0.05),
    ("makeup_db", 0.0),
];

fn rms(samples: &[f32]) -> f64 {
    rms_peak(samples).0
}

fn peak(samples: &[f32]) -> f32 {
    rms_peak(samples).1
}

// ---------------------------------------------------------------- 判据 1

/// 渲染一条腿：`with_sfz` 挂硬右 SFZ，`with_clip` 加立体声片段（L 0.3 / R 0.2）。
///
/// 没有 SFZ 时音符会走合成器默认音色（很响），会污染"纯片段"对照腿 ⇒ 纯片段腿
/// 用无音符工程（只有片段）。
fn render_clip_leg(with_sfz: bool, with_clip: bool) -> support::Render {
    let mut fixture = if with_sfz {
        note_project(&NOTES)
    } else {
        bare_track_project()
    };
    if with_clip {
        add_audio_clip(&mut fixture.project, fixture.track, 0.0, 480);
    }
    let mut snapshot = EngineSnapshot::from_project(&fixture.project, 1).expect("工程快照");
    if with_clip {
        let rate = fixture.project.audio_config.sample_rate.hz();
        snapshot = snapshot
            .with_audio_asset(&audio_clip_asset(), stereo_dc_pcm(0.3, 0.2, 48_000, rate))
            .expect("注入的 PCM 必须被接受");
    }
    if with_sfz {
        let sample = dc_sample(0.4, 48_000);
        let plan = plan_with_pan(Some(100), &sample);
        snapshot = snapshot.with_sfz(fixture.track, plan);
    }
    render_snapshot(snapshot, QUANTA)
}

/// 判据 1（音频片段）：硬右 SFZ + 立体声片段，左右声道按立体声相加。
///
/// 修前：`stereo_track` 因子有摆放而为假，SFZ 走单声道 ⇒ 单声道 SFZ（0.4，不施加
/// 区域声相）漏进左声道，左峰值 ≈ (0.4 + 0.3) × 声相增益，远大于纯片段左峰值
/// （0.3 × 增益）⇒ 左声道相等那条先红。
/// 修后：SFZ 硬右，左声道只剩片段；右声道 = SFZ 右 + 片段右。
#[test]
fn stereo_sfz_and_stereo_clip_add_in_stereo() {
    let both = render_clip_leg(true, true);
    let sfz_only = render_clip_leg(true, false);
    let clip_only = render_clip_leg(false, true);

    let left_both = peak(&both.left[FROM..TO]);
    let right_both = peak(&both.right[FROM..TO]);
    let left_sfz = peak(&sfz_only.left[FROM..TO]);
    let right_sfz = peak(&sfz_only.right[FROM..TO]);
    let left_clip = peak(&clip_only.left[FROM..TO]);
    let right_clip = peak(&clip_only.right[FROM..TO]);

    // SFZ 硬右：左声道只有浮点残留（`cos(π/2)` ≈ 6.1e-8 × 0.4）。
    assert!(
        left_sfz < 1e-4,
        "SFZ 硬右时左声道必须近似静音：左峰值 = {left_sfz}"
    );
    // 右声道能量非零。
    assert!(
        right_both > 0.3,
        "右声道必须有真实能量：右峰值 = {right_both}"
    );
    // 左声道只剩片段（SFZ 不漏进左声道）。
    assert!(
        (left_both - left_clip).abs() / left_clip < 0.05,
        "左声道必须等于纯片段：两者 = {left_both}，纯片段 = {left_clip}"
    );
    // 右声道 = SFZ 右 + 片段右（立体声相加；声相增益在两边同值，可约去）。
    assert!(
        (right_both - (right_sfz + right_clip)).abs() / (right_sfz + right_clip) < 0.05,
        "右声道必须是 SFZ 右 + 片段右：两者 = {right_both}，分开 = {} + {right_clip}",
        right_sfz
    );
}

// ---------------------------------------------------------------- 判据 2

/// 渲染一条腿：`sender`（无音符、静默）发往 `bus`；`bus` 带音符 + 硬右 SFZ +
/// 已武装通道条。`process_bus` 为真时保留入边（`bus` 是处理型总线），为假时
/// 撤掉入边（`bus` 是普通立体声轨，对照腿）。
fn render_bus_leg(process_bus: bool) -> support::Render {
    let (mut project, sender, bus) = two_track_project(&[], &NOTES);
    let edge = EntityId::new();
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: sender,
            destination_node: bus,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    if !process_bus {
        project
            .routing_graph
            .edges
            .retain(|_, e| !(e.source_node == sender && e.destination_node == bus));
    }
    mount(&mut project, bus, vec![armed_strip()]);
    let sample = dc_sample(0.4, 48_000);
    let plan = plan_with_pan(Some(100), &sample);
    let snapshot = EngineSnapshot::from_project(&project, 1)
        .expect("工程快照")
        .with_sfz(bus, plan);
    render_snapshot(snapshot, QUANTA)
}

/// 判据 2（处理总线）：硬右 SFZ 的处理型总线，右声道不丢。
///
/// 修前：`stereo_track` 因子 `process_bus_inserts` 而为假，SFZ 走单声道 ⇒ 自有
/// 声源经 `render_panned_into` 按声相增益派生左右，左 ≈ 右 ⇒ 右 >> 左那条先红。
/// 修后：自有声源走成对版，右声道保留 SFZ 的右，左声道近似静音。
#[test]
fn stereo_sfz_survives_a_processing_bus() {
    let bus = render_bus_leg(true);
    let control = render_bus_leg(false);

    let left = peak(&bus.left[FROM..TO]);
    let right = peak(&bus.right[FROM..TO]);
    let control_right = peak(&control.right[FROM..TO]);

    // 总线插入链真的在转发段跑过（否则这条腿根本不是处理型总线）。
    assert!(
        bus.stats.bus_insert_frames > 0,
        "处理型总线的插入计数必须 > 0：bus_insert_frames = {}",
        bus.stats.bus_insert_frames
    );
    // 右声道能量非零。
    assert!(right > 0.15, "右声道必须有真实能量：右峰值 = {right}");
    // 硬右：右声道远大于左声道。
    assert!(
        right > 3.0 * left,
        "硬右 SFZ 的右声道必须远大于左声道：右 = {right}，左 = {left}"
    );
    // 与普通立体声轨对照：处理型总线这条路不丢右声道（EQ 低架会抬升电平，
    // 只比量级，不逐位；10% 是线性系统 + 滤波器建立的宽裕度）。
    assert!(
        (right - control_right).abs() / control_right < 0.10,
        "处理型总线右声道必须与普通轨同一量级：总线 = {right}，普通轨 = {control_right}"
    );
}

// ---------------------------------------------------------------- 判据 3

/// 键夹具：kick（响、立体声 SFZ 右声道独占）＋ pad（轻、立体声片段 + 压缩器）
/// ＋ kick→pad 侧链边。角色按实体序定：小 id = kick，大 id = pad（与
/// `sidechain_key.rs` 的 `keyed_fixture` 同款）。
fn keyed_fixture_stereo() -> (YebanProjectV1, EntityId, EntityId) {
    let (mut project, first, second) = two_track_project(
        &[NoteSpec::at(0, 3840, 60, 127)],
        &[NoteSpec::at(0, 3840, 60, 10)],
    );
    if first > second {
        let mut first_track = project.tracks.remove(&first).expect("first");
        let mut second_track = project.tracks.remove(&second).expect("second");
        std::mem::swap(&mut first_track.clips, &mut second_track.clips);
        project.tracks.insert(first, first_track);
        project.tracks.insert(second, second_track);
    }
    let (kick, pad) = if first < second {
        (first, second)
    } else {
        (second, first)
    };
    mount(&mut project, pad, vec![effect(&COMP)]);
    let edge = EntityId::new();
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: kick,
            destination_node: pad,
            kind: RoutingKind::Sidechain,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    // pad 转立体声音频片段（低电平），使 pad 走立体声插入链（`clip_stereo`
    // ⇒ `pair_track`），从而读到左右分开的键。
    let clip_ids: Vec<_> = project
        .tracks
        .get(&pad)
        .expect("pad")
        .clips
        .values()
        .map(|placement| placement.clip_id)
        .collect();
    for clip_id in clip_ids {
        project
            .clip_pool
            .get_mut(&clip_id)
            .expect("pad 的片段池项")
            .content = ClipContent::Audio {
            asset: audio_clip_asset(),
            gain_db: 0.0,
            stretch_ratio: 1.0,
            pitch_shift_cents: 0.0,
        };
    }
    (project, kick, pad)
}

/// kick 的 SFZ：立体声样本（左 0、右 0.4），无区域声相 ⇒ 立体声渲染时
/// 左 = 0、右 = 0.4；单声道渲染只取声道 0 ⇒ 0。
fn kick_plan() -> SfzPlan {
    let sample = stereo_dc_sample(0.0, 0.4, 48_000);
    plan_with_pan(None, &sample)
}

fn render_keyed(project: &YebanProjectV1, kick: EntityId) -> support::Render {
    let rate = project.audio_config.sample_rate.hz();
    let snapshot = EngineSnapshot::from_project(project, 1)
        .expect("夹具工程必须能编译成快照")
        .with_audio_asset(&audio_clip_asset(), low_stereo_pcm(rate))
        .expect("注入的 PCM 必须被接受")
        .with_sfz(kick, kick_plan());
    render_snapshot(snapshot, QUANTA)
}

/// 判据 3（侧链键抽头）：右声道独占的立体声 SFZ 作键源，目的压缩器必须压下去。
///
/// 修前：抽头是单声道（只抄 `track_scratch`），而 kick 的单声道渲染只取声道 0
/// （= 0）⇒ 检波器读到的键 ≈ 0，压缩器不动作，有键与无键输出逐位相同 ⇒
/// `assert_ne` 先红。
/// 修后：抽头是立体声对，右抽头 = 0.4，检波取 `max(kl², kr²)` ⇒ 压下去。
#[test]
fn stereo_sfz_key_ducks_stereo_pad_compressor() {
    let (keyed_project, kick, _pad) = keyed_fixture_stereo();
    let mut control_project = keyed_project.clone();
    control_project
        .routing_graph
        .edges
        .retain(|_, edge| edge.kind != RoutingKind::Sidechain);
    // 分母只取 pad 本身：kick 在两条腿里逐位相同，差值里会被消掉。
    let mut pad_alone_project = control_project.clone();
    pad_alone_project
        .tracks
        .get_mut(&kick)
        .expect("kick")
        .clips
        .clear();

    let keyed = render_keyed(&keyed_project, kick);
    let control = render_keyed(&control_project, kick);
    let pad_alone = render_keyed(&pad_alone_project, kick);
    let from = 50 * 128;
    let to = 150 * 128;
    let keyed_window = &keyed.left[from..to];
    let control_window = &control.left[from..to];
    let pad_rms = rms(&pad_alone.left[from..to]);
    assert!(pad_rms > 0.002, "pad 必须真的响：RMS = {pad_rms}");
    assert_ne!(
        keyed_window, control_window,
        "有键与无键在窗口里必须不同（否则键根本没接上）"
    );
    let diff: Vec<f32> = control_window
        .iter()
        .zip(keyed_window.iter())
        .map(|(control_sample, keyed_sample)| control_sample - keyed_sample)
        .collect();
    let diff_rms = rms(&diff);
    assert!(
        diff_rms > 0.35 * pad_rms,
        "键必须压下去：差 RMS = {diff_rms}，pad RMS = {pad_rms}（比值须 > 0.35）"
    );
}
