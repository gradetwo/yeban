//! ⭐ 任务单 `#253` ＝ `C1` 判据：**同一份工程 ⇒ MCP 的 `masterDigest` vs CLI 的 `digest`**。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use yeban_mcp::security::Channel;
use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig,
    MediaKind, MidiNote, ProjectAudioConfig, RoutingEdge, RoutingGraph, RoutingKind, SampleRate,
    SamplerBinding, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::dither::{BitDepth, PcmBuffer, quantize};
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::write_plain_wav;

use crate::export_wav::write_interleaved_wav;

use super::embedded_sfz_tools::{Scratch, call_tool};
use super::session_dispatcher;

/// 夹具速度：120 BPM / 960 PPQ ⇒ 1 tick = 25 帧 @ 48 kHz（可手算）。
const BPM: f64 = 120.0;
/// 采样率：工程率 ＝ 导出率 ＝ 请求率（前置条件 4）。
pub(super) const SAMPLE_RATE: u32 = 48_000;
/// 工程末端：3840 tick = 2 秒 @ 120 BPM。
pub(super) const END_TICK: u64 = 3_840;
/// 显式帧数：2 秒 @ 48 kHz。
pub(super) const FRAMES: u64 = 96_000;
/// 音频素材帧数：1 秒 @ 48 kHz。
const ASSET_FRAMES: usize = 48_000;
/// 24-bit 量化尺度 `2^(bits-1)`（`yeban_render::dither::BitDepth::Int24::scale()`）。
const I24_SCALE: f32 = 8_388_608.0;

/// ⭐ **C1 的目标值**（夹具 A，四个前置条件全满足）：两侧的 64 位十六进制摘要。
const A_DIGEST: &str = "c7f59b8202bdbc18695f42c5478d622e04b7fcada097bf74d336ed2fe7eca7cf";

/// ⭐ **夹具 A2（16-bit 整数素材）修好后的目标值**（`#254`，2026-10-20 本机实测）。
const A2_DIGEST: &str = "896faecb4cb23de1737ef9fffef9d93abe7177878a30ed0bbb155b1bc3c57ff1";

/// 夹具 A2 修好后的母带峰值 `f32` **位型**（`0x3e7a0000` = `0.244140625`）。
const A2_PEAK_BITS: u32 = 0x3e7a_0000;

/// ⭐ 夹具 B（纯 MIDI）目标值（`#268` / `ADR-0011`；2026-12-08 按 dsp perf 数值近似后实测重钉，MCP/CLI 一致且纯音频夹具未变）。
const B_DIGEST: &str = "a1758e908de051a225c9b24d4d1a0d75b12e57d21c381ce6567e7dbef1037980";

/// ⭐ 夹具 C（混合）目标值（`#268`；2026-12-08 按 dsp perf 数值近似后实测重钉，MCP/CLI 一致且纯音频夹具未变）。
const C_DIGEST: &str = "5dbd848ef293da06cb3bcaecd01aa656274f0079b35e4a7b08f730128cc5711a";

/// 一次渲染的完整读数（MCP ＋ CLI 并排）。
#[derive(Clone, Debug)]
struct Reading {
    /// 夹具/腿的名字（打印用）。
    tag: String,
    /// MCP 的 `data.masterDigest`。
    mcp_digest: String,
    /// CLI 的 `RenderProjectOutput::digest`。
    cli_digest: String,
    /// MCP 的整文件 `data.sha256`。
    mcp_sha256: String,
    /// MCP 的 `data.peak.before`（归一化前的 f32 母带峰值）。
    mcp_peak_before: f32,
    /// MCP 的 `data.peak.after`。
    mcp_peak_after: f32,
    /// MCP 的 `data.normalize.applied`。
    mcp_normalize_applied: bool,
    /// MCP 响应的 `data.frames`。
    mcp_frames: u64,
    /// CLI 的 `RenderProjectOutput::frames`。
    cli_frames: u64,
    /// CLI 母带（抖动/量化**之前**的 f32）的峰值。
    cli_peak: f32,
    /// 两侧母带的逐样本差（单位：24-bit LSB）。
    diff: SampleDiff,
}

impl Reading {
    /// 两个 `masterDigest` 是否相同。
    fn same(&self) -> bool {
        self.mcp_digest == self.cli_digest
    }

    /// 把读数逐行打印（`cargo test -- --nocapture` 直接可读）。
    fn print(&self) {
        println!(
            "### [{}] masterDigest: MCP={} CLI={} 相同={} 十六进制差={}/64",
            self.tag,
            self.mcp_digest,
            self.cli_digest,
            self.same(),
            digest_hex_distance(&self.mcp_digest, &self.cli_digest),
        );
        println!(
            "### [{}] 帧数: MCP={} CLI={} | 峰值: MCP.before={:.9} MCP.after={:.9} \
             CLI.f32={:.9} | normalize.applied={} | MCP.sha256={}",
            self.tag,
            self.mcp_frames,
            self.cli_frames,
            self.mcp_peak_before,
            self.mcp_peak_after,
            self.cli_peak,
            self.mcp_normalize_applied,
            self.mcp_sha256,
        );
        println!(
            "### [{}] 样本差（24-bit LSB）: MCP样本={} CLI样本={} 比较={} >1LSB={} \
             前4096内>1LSB={} max={} RMS={:.3} 首个>1LSB={:?}",
            self.tag,
            self.diff.mcp_len,
            self.diff.cli_len,
            self.diff.compared,
            self.diff.over_one_lsb,
            self.diff.over_one_lsb_first_4096,
            self.diff.max_abs_lsb,
            self.diff.rms_lsb,
            self.diff.first_over_one_lsb,
        );
    }
}

/// 两侧母带的逐样本差（单位：24-bit LSB）。
#[derive(Clone, Copy, Debug)]
struct SampleDiff {
    /// MCP 母带的样本数（两侧声道合计）。
    mcp_len: usize,
    /// CLI 母带的样本数（两侧声道合计）。
    cli_len: usize,
    /// 比较了多少个样本（两侧声道合计；长度不一致时只比**公共前缀**）。
    compared: usize,
    /// `|Δ| > 1 LSB`（超出抖动底）的样本数。
    over_one_lsb: usize,
    /// 前 4096 个样本里 `|Δ| > 1 LSB` 的个数（"前 N 个不同样本数"的读数）。
    over_one_lsb_first_4096: usize,
    /// 最大绝对差（LSB）。
    max_abs_lsb: i64,
    /// 差值的 RMS（LSB）。
    rms_lsb: f64,
    /// 第一个 `|Δ| > 1 LSB` 的样本下标（没有 ⇒ `None`）。
    first_over_one_lsb: Option<usize>,
}

/// 两个 64 位十六进制摘要里**不同字符**的个数（0 = 逐字相同）。
fn digest_hex_distance(left: &str, right: &str) -> usize {
    left.bytes()
        .zip(right.bytes())
        .filter(|(a, b)| a != b)
        .count()
}

/// 固定 ULID（同一次测试里两次运行拿到**同一批**实体 ⇒ 计划节点序、求和序可复现）。
pub(super) fn fixed(index: u128) -> EntityId {
    format!("01J{index:023}")
        .parse()
        .expect("固定夹具身份必须是 26 字符 Crockford Base32 ULID")
}

/// 空工程：4/4、120 BPM、48 kHz、一个主总线（⛔ 没有别的轨道）。
pub(super) fn empty_project() -> YebanProjectV1 {
    let master = fixed(1);
    YebanProjectV1 {
        bpm: BPM,
        audio_config: ProjectAudioConfig {
            sample_rate: SampleRate::Hz48000,
            ..ProjectAudioConfig::default()
        },
        master_bus_track_id: master,
        tracks: BTreeMap::from([(
            master,
            TrackV3 {
                id: master,
                name: "Master".to_owned(),
                kind: TrackKind::Master,
                ..TrackV3::default()
            },
        )]),
        routing_graph: RoutingGraph {
            nodes: vec![master],
            ..RoutingGraph::default()
        },
        ..YebanProjectV1::default()
    }
}

/// 加一条直连主总线的轨（`TrackToBus`，⛔ 没有 aux send / sidechain）。
pub(super) fn add_track(
    project: &mut YebanProjectV1,
    index: u128,
    kind: TrackKind,
    name: &str,
) -> EntityId {
    let id = fixed(index);
    project.tracks.insert(
        id,
        TrackV3 {
            id,
            name: name.to_owned(),
            kind,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(id);
    let edge = fixed(30 + index);
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: id,
            destination_node: project.master_bus_track_id,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    id
}

/// 把一段内容摆到轨上（`start_tick = 0`，`duration_ticks = END_TICK`）。
fn place_clip(
    project: &mut YebanProjectV1,
    track: EntityId,
    clip_index: u128,
    name: &str,
    content: ClipContent,
) {
    let clip_id = fixed(clip_index);
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: name.to_owned(),
            content,
        },
    );
    let placement_id = fixed(20 + clip_index);
    project
        .tracks
        .get_mut(&track)
        .expect("夹具轨必须存在")
        .clips
        .insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: END_TICK,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
}

/// 一份**确定性**的 32-bit float 立体声素材（⛔ 不用 `sin` ⇒ 字节跨平台一致）。
fn float_stereo_asset(scratch: &Scratch) -> (AssetHash, Vec<u8>) {
    let mut samples = Vec::with_capacity(ASSET_FRAMES * 2);
    for index in 0..ASSET_FRAMES {
        let left = (((index * 37) % 1000) as f32 / 1000.0 - 0.5) * 0.8;
        let right = (((index * 53 + 7) % 512) as f32 / 512.0 - 0.5) * 0.6;
        samples.push(left);
        samples.push(right);
    }
    let path = scratch.join("asset-f32-stereo.wav");
    write_plain_wav(
        &path,
        &PcmFormat::float(2, SAMPLE_RATE, 32),
        &PcmBuffer::Float32(samples),
    )
    .expect("写 32f 立体声夹具");
    let bytes = std::fs::read(&path).expect("读回 32f 立体声夹具");
    (AssetHash::of_bytes(&bytes), bytes)
}

/// 一份 **16-bit 整数**立体声素材（A2 读数：只用来测两侧解码归一化的口径差）。
fn int16_stereo_asset(scratch: &Scratch) -> (AssetHash, Vec<u8>) {
    let mut samples = Vec::with_capacity(ASSET_FRAMES * 2);
    for index in 0..ASSET_FRAMES {
        let left = (((index * 37) % 1000) as i32 - 500) * 16;
        let right = (((index * 53 + 7) % 512) as i32 - 256) * 16;
        samples.push(i16::try_from(left).expect("夹具在 i16 内"));
        samples.push(i16::try_from(right).expect("夹具在 i16 内"));
    }
    let path = scratch.join("asset-i16-stereo.wav");
    write_plain_wav(
        &path,
        &PcmFormat::integer(2, SAMPLE_RATE, 16),
        &PcmBuffer::Int16(samples),
    )
    .expect("写 16-bit 立体声夹具");
    let bytes = std::fs::read(&path).expect("读回 16-bit 立体声夹具");
    (AssetHash::of_bytes(&bytes), bytes)
}

/// 把音频素材摆到一条轨上（并把元数据登记进 `project.assets`）。
fn add_audio_clip(
    project: &mut YebanProjectV1,
    track: EntityId,
    clip_index: u128,
    hash: &AssetHash,
    bytes: &[u8],
    gain_db: f32,
) {
    project.assets.insert(
        hash.clone(),
        AssetMetadata {
            hash: hash.clone(),
            original_path: "fixture.wav".to_owned(),
            byte_len: u64::try_from(bytes.len()).expect("夹具字节数放得进 u64"),
            media_kind: MediaKind::Audio,
            license: "test fixture (generated in-memory)".to_owned(),

            frames: None,
            sample_rate: None,
        },
    );
    place_clip(
        project,
        track,
        clip_index,
        "audio",
        ClipContent::Audio {
            asset: hash.clone(),
            gain_db,
            stretch_ratio: 1.0,
            pitch_shift_cents: 0.0,
            reverse: false,
            pan: 0.0,
            send_db: -60.0,
        },
    );
}

/// B/C 共用的 MIDI 内容：3 个音符（⛔ 概率触发 / ratchet / 微时值全关 ⇒ 纯音源差异）。
fn midi_content() -> ClipContent {
    let notes: Vec<(u64, u8, u64)> = vec![(0, 60, 480), (960, 64, 480), (1_920, 67, 480)];
    let mut map = BTreeMap::new();
    for (offset, (start_tick, pitch, duration_ticks)) in notes.into_iter().enumerate() {
        let id = fixed(100 + offset as u128);
        map.insert(id, MidiNote::new(id, start_tick, pitch, duration_ticks));
    }
    ClipContent::Midi { notes: map }
}

/// 夹具 A：纯音频片段工程（32f 素材，`pan = 0`，`gain = 0 dB`）。
fn pure_audio_project(scratch: &Scratch) -> (YebanProjectV1, Vec<(AssetHash, Vec<u8>)>) {
    let (hash, bytes) = float_stereo_asset(scratch);
    let mut project = empty_project();
    let track = add_track(&mut project, 2, TrackKind::Audio, "Audio");
    add_audio_clip(&mut project, track, 10, &hash, &bytes, 0.0);
    project.validate().expect("夹具 A 必须合法");
    (project, vec![(hash, bytes)])
}

/// 夹具 A2：纯音频片段工程，但素材是 **16-bit 整数**（测解码归一化口径）。
fn pure_int16_project(scratch: &Scratch) -> (YebanProjectV1, Vec<(AssetHash, Vec<u8>)>) {
    let (hash, bytes) = int16_stereo_asset(scratch);
    let mut project = empty_project();
    let track = add_track(&mut project, 2, TrackKind::Audio, "Audio");
    add_audio_clip(&mut project, track, 10, &hash, &bytes, 0.0);
    project.validate().expect("夹具 A2 必须合法");
    (project, vec![(hash, bytes)])
}

/// 夹具 B：纯 MIDI 工程。
fn pure_midi_project() -> YebanProjectV1 {
    let mut project = empty_project();
    let track = add_track(&mut project, 2, TrackKind::Midi, "MIDI");
    place_clip(&mut project, track, 10, "lead", midi_content());
    project.validate().expect("夹具 B 必须合法");
    project
}

/// 夹具 C：混合（音频轨 ＋ MIDI 轨，都直连主总线）。
fn mixed_project(scratch: &Scratch) -> (YebanProjectV1, Vec<(AssetHash, Vec<u8>)>) {
    let (hash, bytes) = float_stereo_asset(scratch);
    let mut project = empty_project();
    let audio = add_track(&mut project, 2, TrackKind::Audio, "Audio");
    add_audio_clip(&mut project, audio, 10, &hash, &bytes, 0.0);
    let midi = add_track(&mut project, 3, TrackKind::Midi, "MIDI");
    place_clip(&mut project, midi, 11, "lead", midi_content());
    project.validate().expect("夹具 C 必须合法");
    (project, vec![(hash, bytes)])
}

/// MCP 腿：**生产装配** [`session_dispatcher`] ＋ `yeban_render_master` 工具调用。
fn mcp_render(
    project: &YebanProjectV1,
    assets: &[(AssetHash, Vec<u8>)],
    scratch: &Scratch,
    tag: &str,
    frames: u64,
    normalize: bool,
    sample_rate: u32,
) -> Value {
    let mut dispatcher = session_dispatcher(
        project,
        &scratch.join(&format!("{tag}.session.yeban")),
        false,
        assets.iter().cloned(),
    )
    .expect("内嵌会话装配（生产路径的同一个符号）");
    let out = scratch.join(&format!("{tag}.master.wav"));
    let result = call_tool(
        &mut dispatcher,
        Channel::Http,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sampleRate": sample_rate,
            "frames": frames,
            "normalize": normalize,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(result["status"], "success", "{tag}: 渲染必须成功: {result}");
    result
}

/// CLI 腿：`render_core` 的**唯一** f32 导出入口（与 `--export-wav` 同一个函数）。
fn cli_render(
    project: &YebanProjectV1,
    assets: &[(AssetHash, Vec<u8>)],
    frames: u64,
    sample_rate: u32,
) -> crate::render_core::RenderProjectOutput {
    let options = crate::export_wav::WavExportOptions {
        container: crate::export_wav::ExportContainer::Wav,
        frames,
        sample_rate,
        channels: 2,
        seed: project.rng_seed,
        use_engine_source: true,
        bit_depth: BitDepth::Int24,
        limiter: false,
        threads: None,
        loudness: None,
        exact_range: false,
    };
    crate::render_core::render_project_f32_with_assets_under(project, options, None, assets, None)
        .expect("CLI 导出腿必须能渲染这份工程")
}

/// CLI 的 f32 母带按 24-bit 尺度取整（与 `quantize_i24` 的**缩放**同口径，但不加抖动）。
fn quantize_like_export(sample: f32) -> i32 {
    let scaled = (sample * I24_SCALE).round();
    if scaled.is_nan() {
        return 0;
    }
    scaled.clamp(-8_388_608.0, 8_388_607.0) as i32
}

/// MCP 母带文件的 **`data` 负载**（24-bit 整数码的原始字节，按样本顺序）。
pub(super) fn mcp_pcm_payload(path: &Path) -> Vec<u8> {
    let bytes = std::fs::read(path).expect("读 MCP 母带字节");
    let parsed = yeban_render::rf64::parse_container(&bytes).expect("解析 MCP 母带容器");
    assert_eq!(
        parsed.format.channels, 2,
        "MCP 母带必须是立体声（MASTER_CHANNELS = 2），实际 {}",
        parsed.format.channels
    );
    assert_eq!(
        parsed.format.bits_per_sample, 24,
        "MCP 母带必须是 24-bit 整数 PCM，实际 {} bit",
        parsed.format.bits_per_sample
    );
    assert!(!parsed.format.is_float, "MCP 母带必须是整数 PCM");
    bytes[parsed.data.clone()].to_vec()
}

/// 把 MCP 落盘的母带 `data` 负载解回 24-bit 整数码（PCM 是小端三字节）。
fn mcp_pcm_codes(path: &Path) -> Vec<i32> {
    let payload = mcp_pcm_payload(path);
    let (three_byte_chunks, remainder) = payload.as_chunks::<3>();
    assert!(
        remainder.is_empty(),
        "MCP 母带负载必须是每样本 3 字节，实际 {} 字节",
        payload.len()
    );
    three_byte_chunks
        .iter()
        .map(|three| {
            let raw =
                i32::from(three[0]) | (i32::from(three[1]) << 8) | (i32::from(three[2]) << 16);
            if raw & 0x0080_0000 != 0 {
                raw - 0x0100_0000
            } else {
                raw
            }
        })
        .collect()
}

/// 把 MCP 落盘的母带文件解回整数码，与 CLI 的 f32 母带逐样本比。
fn sample_diff(path: &Path, cli_samples: &[f32]) -> SampleDiff {
    let mcp_codes = mcp_pcm_codes(path);
    let compared = mcp_codes.len().min(cli_samples.len());
    let mut over_one_lsb = 0usize;
    let mut over_one_lsb_first_4096 = 0usize;
    let mut max_abs_lsb = 0i64;
    let mut sum_sq = 0.0_f64;
    let mut first_over_one_lsb = None;
    for (index, (&mcp, &cli)) in mcp_codes.iter().zip(cli_samples).take(compared).enumerate() {
        let cli_code = quantize_like_export(cli);
        let diff = (i64::from(mcp) - i64::from(cli_code)).abs();
        if diff > 1 {
            over_one_lsb += 1;
            if index < 4_096 {
                over_one_lsb_first_4096 += 1;
            }
            if first_over_one_lsb.is_none() {
                first_over_one_lsb = Some(index);
            }
        }
        max_abs_lsb = max_abs_lsb.max(diff);
        sum_sq += (diff as f64) * (diff as f64);
    }
    SampleDiff {
        mcp_len: mcp_codes.len(),
        cli_len: cli_samples.len(),
        compared,
        over_one_lsb,
        over_one_lsb_first_4096,
        max_abs_lsb,
        rms_lsb: if compared == 0 {
            0.0
        } else {
            (sum_sq / compared as f64).sqrt()
        },
        first_over_one_lsb,
    }
}

/// 跑一条腿：MCP 渲染 ＋ CLI 渲染 ＋ 并排读数。
#[allow(clippy::too_many_arguments)]
fn measure(
    tag: &str,
    project: &YebanProjectV1,
    assets: &[(AssetHash, Vec<u8>)],
    scratch: &Scratch,
    mcp_frames: u64,
    cli_frames: u64,
    normalize: bool,
    mcp_rate: u32,
    cli_rate: u32,
) -> Reading {
    let response = mcp_render(
        project, assets, scratch, tag, mcp_frames, normalize, mcp_rate,
    );
    let cli = cli_render(project, assets, cli_frames, cli_rate);
    let out = scratch.join(&format!("{tag}.master.wav"));
    let diff = sample_diff(&out, &cli.samples);
    let reading = Reading {
        tag: tag.to_owned(),
        mcp_digest: response["data"]["masterDigest"]
            .as_str()
            .expect("data.masterDigest")
            .to_owned(),
        cli_digest: cli.digest.clone(),
        mcp_sha256: response["data"]["sha256"]
            .as_str()
            .expect("data.sha256")
            .to_owned(),
        mcp_peak_before: response["data"]["peak"]["before"]
            .as_f64()
            .expect("data.peak.before") as f32,
        mcp_peak_after: response["data"]["peak"]["after"]
            .as_f64()
            .expect("data.peak.after") as f32,
        mcp_normalize_applied: response["data"]["normalize"]["applied"]
            .as_bool()
            .expect("data.normalize.applied"),
        mcp_frames: response["data"]["frames"].as_u64().expect("data.frames"),
        cli_frames: cli.frames,
        cli_peak: cli
            .samples
            .iter()
            .fold(0.0_f32, |acc, sample| acc.max(sample.abs())),
        diff,
    };
    reading.print();
    reading
}

/// ⭐ 判据 A（§2.1）：**纯音频、四个前置条件全满足 ⇒ 两侧 `masterDigest` 逐字相同**。
#[test]
fn the_pure_audio_fixture_digests_are_identical_when_the_preconditions_hold() {
    let scratch = Scratch::new("digest-pure-audio");
    let (project, assets) = pure_audio_project(&scratch);
    let reading = measure(
        "A-pure-audio",
        &project,
        &assets,
        &scratch,
        FRAMES,
        FRAMES,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );

    assert_eq!(reading.mcp_frames, FRAMES, "MCP 必须按显式帧数渲染");
    assert_eq!(reading.cli_frames, FRAMES, "CLI 必须按显式帧数渲染");
    assert_eq!(reading.mcp_digest.len(), 64, "摘要必须是 64 位十六进制");
    assert!(
        reading.cli_peak > 0.1,
        "夹具 A 必须真的出声（峰值 {:.9} 太小 ⇒ 相等是空转）",
        reading.cli_peak
    );
    assert!(
        reading.same(),
        "⭐ C1/夹具 A：同一工程、帧数对齐、pan=0、normalize=false、请求率=工程率时，\
         两侧 masterDigest **必须相同**。MCP={} CLI={}（十六进制差 {}/64，样本差 RMS={:.3} LSB）\
         —— 若这条红，请把两个值、差值与原因原样上报，⛔ 不要放宽判据。",
        reading.mcp_digest,
        reading.cli_digest,
        digest_hex_distance(&reading.mcp_digest, &reading.cli_digest),
        reading.diff.rms_lsb,
    );
    assert_eq!(
        reading.mcp_digest, A_DIGEST,
        "MCP 的 masterDigest 必须等于钉死的 C1 目标值"
    );
    assert_eq!(
        reading.cli_digest, A_DIGEST,
        "CLI 的 digest 必须等于钉死的 C1 目标值"
    );
    assert_eq!(
        reading.mcp_peak_before.to_bits(),
        reading.cli_peak.to_bits(),
        "摘要相同 ⇒ 两侧 f32 母带峰值也必须逐位相同：{:.9} vs {:.9}",
        reading.mcp_peak_before,
        reading.cli_peak
    );
    assert_eq!(
        reading.diff.over_one_lsb, 0,
        "两侧 f32 必须逐位一致 ⇒ 量化差只剩 TPDF 抖动底（>1 LSB 的样本数必须是 0，\
         实际 {} / {}）",
        reading.diff.over_one_lsb, reading.diff.compared
    );
}

/// ⭐ 判据 A2（§1.2 的额外读数）：**16-bit 整数素材** ⇒ 两侧解码归一化**必须同口径**。
#[test]
fn the_int16_audio_fixture_digests_are_identical_after_the_full_scale_normalization_fix() {
    let scratch = Scratch::new("digest-int16-audio");
    let (project, assets) = pure_int16_project(&scratch);
    let reading = measure(
        "A2-int16-audio",
        &project,
        &assets,
        &scratch,
        FRAMES,
        FRAMES,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );

    assert!(
        reading.same(),
        "16-bit 素材的两侧解码归一化都是 2^(bits-1)（`#254`）⇒ 摘要必须相同；\
         若不同，说明有一条解码腿把分母改回了 2^(bits-1) - 1：MCP={} CLI={}",
        reading.mcp_digest,
        reading.cli_digest
    );
    assert_eq!(
        reading.mcp_digest, A2_DIGEST,
        "MCP 侧的 16-bit 素材摘要必须逐字等于 `#254` 实测值"
    );
    assert_eq!(
        reading.cli_digest, A2_DIGEST,
        "CLI 侧的 16-bit 素材摘要必须逐字等于 `#254` 实测值（修前是 cdb02cd1…）"
    );
    assert_eq!(
        reading.mcp_peak_before.to_bits(),
        reading.cli_peak.to_bits(),
        "摘要相同 ⇒ 两侧 f32 母带峰值也必须逐位相同：{:.9} vs {:.9}",
        reading.mcp_peak_before,
        reading.cli_peak
    );
    assert_eq!(
        reading.mcp_peak_before.to_bits(),
        A2_PEAK_BITS,
        "16-bit 素材的母带峰值必须逐位等于 `#254` 实测值（{:.9}）",
        reading.mcp_peak_before
    );
    assert_eq!(
        reading.diff.over_one_lsb, 0,
        "两侧 f32 必须逐位一致 ⇒ 量化差只剩 TPDF 抖动底（>1 LSB 的样本数必须是 0，\
         实际 {} / {}）",
        reading.diff.over_one_lsb, reading.diff.compared
    );
    let ratio = f64::from(reading.mcp_peak_before) / f64::from(reading.cli_peak);
    println!(
        "### [A2] MCP/CLI 峰值比 = {ratio:.9}（修前 0.999969483 = 32767/32768；修后必须 = 1）"
    );
    assert_eq!(
        ratio, 1.0,
        "修后两侧峰值比必须**正好** 1.0（⛔ 不再是 32767/32768 = 0.999969483）"
    );
}

/// ⭐ 判据 B（§2.2）：**纯 MIDI 工程 ⇒ 两侧摘要逐位相同**（`#268` / `ADR-0011`）。
#[test]
fn the_pure_midi_fixture_digests_are_identical_after_the_engine_voice_unification() {
    let scratch = Scratch::new("digest-pure-midi");
    let project = pure_midi_project();
    let reading = measure(
        "B-pure-midi",
        &project,
        &[],
        &scratch,
        FRAMES,
        FRAMES,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );

    assert!(
        reading.same(),
        "纯 MIDI 夹具两侧必须逐位相同（MCP 与 CLI 都走 SynthEngine）；\
         若不同，说明有一条腿还在用别的 MIDI 音源：MCP={} CLI={}",
        reading.mcp_digest,
        reading.cli_digest
    );
    assert!(
        reading.cli_peak > 0.01 && reading.mcp_peak_before > 0.01,
        "两侧都必须真的出声（MCP {:.9} / CLI {:.9}）",
        reading.mcp_peak_before,
        reading.cli_peak
    );
    assert_eq!(
        reading.mcp_peak_before.to_bits(),
        reading.cli_peak.to_bits(),
        "摘要相同 ⇒ 两侧 f32 母带峰值也必须逐位相同：{:.9} vs {:.9}",
        reading.mcp_peak_before,
        reading.cli_peak
    );
    assert_eq!(
        reading.diff.over_one_lsb, 0,
        "两侧 f32 必须逐位一致 ⇒ 量化差只剩 TPDF 抖动底（>1 LSB 的样本数必须是 0，\
         实际 {} / {}）",
        reading.diff.over_one_lsb, reading.diff.compared
    );
    assert_eq!(
        reading.mcp_digest, B_DIGEST,
        "MCP 侧的纯 MIDI 摘要必须逐字等于 `#268` 实测值（修前是已知不同的两个串）"
    );
}

/// ⭐ 判据 C（§2.3）：**混合工程 ⇒ 两侧摘要逐位相同**（`#268` / `ADR-0011`）。
#[test]
fn the_mixed_fixture_digests_are_identical_after_the_engine_voice_unification() {
    let scratch = Scratch::new("digest-mixed");
    let (project, assets) = mixed_project(&scratch);
    let reading = measure(
        "C-mixed",
        &project,
        &assets,
        &scratch,
        FRAMES,
        FRAMES,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );

    assert!(
        reading.same(),
        "混合夹具两侧必须逐位相同：MCP={} CLI={}",
        reading.mcp_digest,
        reading.cli_digest
    );
    assert!(
        reading.cli_peak > 0.1,
        "夹具 C 必须真的出声（峰值 {:.9}）",
        reading.cli_peak
    );
    assert_eq!(
        reading.mcp_peak_before.to_bits(),
        reading.cli_peak.to_bits(),
        "摘要相同 ⇒ 两侧 f32 母带峰值也必须逐位相同"
    );
    assert_eq!(
        reading.diff.over_one_lsb, 0,
        "两侧 f32 逐位一致 ⇒ `|Δ| > 1 LSB` 的样本数必须是 0，实际 {} / {}",
        reading.diff.over_one_lsb, reading.diff.compared
    );
    assert_eq!(
        reading.mcp_digest, C_DIGEST,
        "MCP 侧的混合夹具摘要必须逐字等于 `#268` 实测值"
    );
}

/// ⭐ 反证 1（§2.4）：**故意不对齐帧数 ⇒ 摘要必须不同**。
#[test]
fn misaligned_frames_make_the_digests_differ() {
    let scratch = Scratch::new("digest-frames");
    let (project, assets) = pure_audio_project(&scratch);

    let aligned_full = measure(
        "R1-aligned-full",
        &project,
        &assets,
        &scratch,
        FRAMES,
        FRAMES,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );
    assert!(aligned_full.same(), "96000 帧两侧对齐时仍必须相同");
    let aligned_half = measure(
        "R1-aligned-half",
        &project,
        &assets,
        &scratch,
        FRAMES / 2,
        FRAMES / 2,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );
    assert!(
        aligned_half.same(),
        "48000 帧两侧对齐时仍必须相同（否则反证没有隔离变量）"
    );

    let mismatched = measure(
        "R1-misaligned",
        &project,
        &assets,
        &scratch,
        FRAMES,
        FRAMES / 2,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );
    assert!(
        !mismatched.same(),
        "⭐ 帧数不对齐 ⇒ 摘要**必须不同**（MCP {} vs CLI {}）",
        mismatched.mcp_digest,
        mismatched.cli_digest
    );
    assert_ne!(
        aligned_full.mcp_digest, aligned_half.mcp_digest,
        "同一侧换帧数也必须改摘要（MCP）"
    );
    assert_ne!(
        aligned_full.cli_digest, aligned_half.cli_digest,
        "同一侧换帧数也必须改摘要（CLI）"
    );
    assert_eq!(
        mismatched.mcp_digest, aligned_full.mcp_digest,
        "MCP 96000 帧那一侧与对齐档逐字相同（反证只改了 CLI 侧）"
    );
    assert_eq!(
        mismatched.cli_digest, aligned_half.cli_digest,
        "CLI 48000 帧那一侧与对齐档逐字相同（反证只改了 MCP 侧）"
    );
    // REQ-03：被截短一侧带尾帧淡出（最后 5 ms = 240 帧），公共前缀的差
    // 只许落在该淡出窗内（差只来自长度与淡出，⛔ 不是音源变化）。
    let fade_samples = 240usize * 2;
    assert!(
        mismatched.diff.over_one_lsb <= fade_samples,
        "公共前缀差 {} 必须不超出尾帧淡出窗 {} 样本",
        mismatched.diff.over_one_lsb,
        fade_samples
    );
    assert!(
        mismatched
            .diff
            .first_over_one_lsb
            .is_none_or(|first| first >= (FRAMES / 2) as usize * 2 - fade_samples),
        "首个差样本 {:?} 必须落在尾帧淡出窗内",
        mismatched.diff.first_over_one_lsb
    );
    assert_eq!(
        mismatched.diff.compared,
        (FRAMES / 2) as usize * 2,
        "公共前缀必须是被截短那一侧的全部样本"
    );
}

/// ⭐ 反证 2（§2.5）：**`pan ≠ 0` ⇒ 每一侧相对 `pan = 0` 的摘要必须不同**。
#[test]
fn a_nonzero_pan_changes_each_side_and_the_two_sides_still_agree() {
    let scratch = Scratch::new("digest-pan");
    let (mut project, assets) = pure_audio_project(&scratch);
    let plain = measure(
        "R2-pan0",
        &project,
        &assets,
        &scratch,
        FRAMES,
        FRAMES,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );

    let track = fixed(2);
    project.tracks.get_mut(&track).expect("夹具 A 的音频轨").pan = -0.5;
    project.validate().expect("pan ≠ 0 的夹具必须合法");
    let panned = measure(
        "R2-pan-minus-0.5",
        &project,
        &assets,
        &scratch,
        FRAMES,
        FRAMES,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );

    assert_ne!(
        panned.cli_digest, plain.cli_digest,
        "⭐ CLI：pan ≠ 0 必须改变摘要（否则声相没接上）"
    );
    assert_ne!(
        panned.mcp_digest, plain.mcp_digest,
        "⭐ MCP：pan ≠ 0 必须改变摘要（否则声相没接上）"
    );
    assert_eq!(
        panned.mcp_digest, panned.cli_digest,
        "pan ≠ 0 时两侧仍必须逐字相同（同一条等功率曲线）：MCP={} CLI={}",
        panned.mcp_digest, panned.cli_digest
    );
    assert_eq!(
        panned.diff.over_one_lsb, 0,
        "pan ≠ 0 时两侧 f32 仍必须逐位一致（只剩抖动底）"
    );
}

/// ⭐ 反证 3（§2.6）：**`normalize = true` ⇒ 产物文件必须不同、摘要必须不变**。
#[test]
fn normalize_changes_the_file_but_not_the_master_digest() {
    let scratch = Scratch::new("digest-normalize");
    let (project, assets) = pure_audio_project(&scratch);
    let plain = measure(
        "R3-normalize-false",
        &project,
        &assets,
        &scratch,
        FRAMES,
        FRAMES,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );
    let normalized = measure(
        "R3-normalize-true",
        &project,
        &assets,
        &scratch,
        FRAMES,
        FRAMES,
        true,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );

    assert!(
        normalized.mcp_normalize_applied,
        "normalize=true 必须真的施加（响应 data.normalize.applied）"
    );
    assert!(
        normalized.mcp_peak_after > plain.mcp_peak_before * 1.5,
        "归一化必须把峰值抬上去：before={:.9} after={:.9}",
        plain.mcp_peak_before,
        normalized.mcp_peak_after
    );
    assert_eq!(
        normalized.mcp_digest, plain.mcp_digest,
        "⭐ 归一化在摘要**之后** ⇒ normalize=true/false 的 masterDigest **必须相同**；\
         若不同 ⇒ 摘要口径分叉（报我）：true={} false={}",
        normalized.mcp_digest, plain.mcp_digest
    );
    assert_ne!(
        normalized.mcp_sha256, plain.mcp_sha256,
        "归一化必须改变**文件字节**（sha256 是抖动/量化之后的产物）"
    );
    assert!(
        normalized.diff.over_one_lsb > 0,
        "归一化后的 MCP 母带必须与 CLI（无归一化）在样本上明显不同"
    );
    println!(
        "### [R3] 摘要不变={} 文件 sha256 变={} | normalize=true 的 MCP 与未归一化 CLI 的样本差 RMS={:.3} LSB",
        normalized.mcp_digest == plain.mcp_digest,
        normalized.mcp_sha256 != plain.mcp_sha256,
        normalized.diff.rms_lsb,
    );
}

/// ⭐ 反证 4（§1.3 的采样率前置）：**请求率 ≠ 工程率 ⇒ 摘要必须不同**。
#[test]
fn a_request_rate_different_from_the_project_rate_changes_the_digests() {
    let scratch = Scratch::new("digest-rate");
    let (project, assets) = pure_audio_project(&scratch);
    let aligned = measure(
        "R4-rate-aligned",
        &project,
        &assets,
        &scratch,
        FRAMES,
        FRAMES,
        false,
        SAMPLE_RATE,
        SAMPLE_RATE,
    );
    let mismatched = measure(
        "R4-rate-mismatched",
        &project,
        &assets,
        &scratch,
        88_200,
        FRAMES,
        false,
        44_100,
        SAMPLE_RATE,
    );
    assert!(aligned.same(), "对齐档必须相同（反证前的正对照）");
    assert!(
        !mismatched.same(),
        "⭐ 请求率 ≠ 工程率 ⇒ 摘要必须不同（MCP 88.2k vs CLI 48k）"
    );
    assert_ne!(mismatched.mcp_frames, mismatched.cli_frames);
}

/// 采样器的样本：**48 000 帧 Float32 单声道**（1 秒 @ 48 kHz）。
fn structured_sampler_sample(scratch: &Scratch) -> std::path::PathBuf {
    let frames = 48_000usize;
    let mut samples = Vec::with_capacity(frames);
    for index in 0..frames {
        let step = ((index * 37) % 997) as f32 / 997.0 - 0.5;
        samples.push(step * 0.8);
    }
    let path = scratch.join("tone.wav");
    write_plain_wav(
        &path,
        &PcmFormat::float(1, SAMPLE_RATE, 32),
        &PcmBuffer::Float32(samples),
    )
    .expect("写 Float32 单声道采样器夹具");
    path
}

/// 基线区域：**没有任何** `#272` 四项参数（正对照）。
const SFZ_PLAIN: &str = "<region> sample=tone.wav key=60 pitch_keycenter=60\n";

/// `loop_mode=loop_continuous`（循环窗口 1000..3000 样本帧）。
const SFZ_LOOP: &str = "<region> sample=tone.wav key=60 pitch_keycenter=60 \
                         loop_mode=loop_continuous loop_start=1000 loop_end=3000\n";

/// `offset=5000 end=15000`（引擎按 span 切片，MCP 从 0 播到样本尾）。
const SFZ_SPAN: &str = "<region> sample=tone.wav key=60 pitch_keycenter=60 offset=5000 end=15000\n";

/// `ampeg_attack=0.05 ampeg_release=0.2`（引擎有包络，MCP 一个包络值都不读）。
const SFZ_AMPEG: &str = "<region> sample=tone.wav key=60 pitch_keycenter=60 \
                          ampeg_attack=0.05 ampeg_release=0.2\n";

/// **双层区域**：两条 `region` 命中同一个音符（引擎叠加，MCP 只取第一条）。
const SFZ_LAYERS: &str = "<region> sample=tone.wav key=60 pitch_keycenter=60 volume=-6\n\
                          <region> sample=tone.wav key=60 pitch_keycenter=60 volume=-6\n";

/// **一个 SFZ 覆盖四项**：60 = 循环、62 = 区间、64 = 包络、67 = 双层（两条）。
const SFZ_ALL: &str = include_str!("../../tests/fixtures/sampler_c1.sfz");

/// 一条采样器轨的工程：`Master` ＋ 一条 MIDI 轨（`TrackV3.sampler = sfz`）。
fn sampler_project(notes: &[(u64, u8)], sampler: Option<&Path>) -> YebanProjectV1 {
    let mut project = empty_project();
    let track = add_track(&mut project, 2, TrackKind::Midi, "Sampler");
    project.tracks.get_mut(&track).expect("夹具轨").sampler = sampler.map(|path| SamplerBinding {
        note_octave_override: None,
        path: path.display().to_string(),
    });
    let mut map = BTreeMap::new();
    for (index, (start_tick, pitch)) in notes.iter().enumerate() {
        let id = fixed(100 + index as u128);
        map.insert(id, MidiNote::new(id, *start_tick, *pitch, 960));
    }
    place_clip(
        &mut project,
        track,
        10,
        "sampler",
        ClipContent::Midi { notes: map },
    );
    project.validate().expect("采样器夹具工程必须合法");
    project
}

/// 首个"超出抖动底"（`|Δ| > 1` LSB）的样本：下标、帧、声道、两侧整数码与差值。
#[derive(Clone, Copy, Debug)]
struct DiffPoint {
    /// 交错样本下标（声道合计）。
    index: usize,
    /// 帧号（`index / 2`）。
    frame: u64,
    /// 声道（0 = 左，1 = 右）。
    channel: usize,
    /// MCP 落盘的 24-bit 整数码。
    mcp_code: i32,
    /// CLI 的 f32 母带按同一 `2^23` 尺度取整后的整数码（⛔ 不加抖动）。
    cli_code: i32,
    /// `mcp_code - cli_code`（LSB）。
    delta_lsb: i64,
}

/// 找首个 `|Δ| > 1 LSB` 的样本（`None` = 两侧只差 TPDF 抖动底）。
fn first_sample_diff(path: &Path, cli_samples: &[f32]) -> Option<DiffPoint> {
    for (index, (&mcp_code, &cli)) in mcp_pcm_codes(path).iter().zip(cli_samples).enumerate() {
        let cli_code = quantize_like_export(cli);
        let delta_lsb = i64::from(mcp_code) - i64::from(cli_code);
        if delta_lsb.abs() > 1 {
            return Some(DiffPoint {
                index,
                frame: (index / 2) as u64,
                channel: index % 2,
                mcp_code,
                cli_code,
                delta_lsb,
            });
        }
    }
    None
}

/// 一次采样器 C1 读数的全部字段（每一条都打印，⛔ 不让人猜）。
struct SamplerByteReading {
    tag: String,
    mcp_digest: String,
    cli_digest: String,
    mcp_file_sha256: String,
    cli_file_sha256: String,
    mcp_payload_sha256: String,
    cli_payload_sha256: String,
    mcp_peak: f32,
    cli_peak: f32,
    diff: SampleDiff,
    first: Option<DiffPoint>,
    label: String,
    /// CLI 腿的 `source_label`（`render_core` 的 `sfz(...)` 行就在里面）。
    cli_label: String,
    unsupported: Vec<String>,
    sampler_regions: u64,
    sampler_notes: u64,
    notes_looping: u64,
    notes_using_file_sample: u64,
    regions_with_envelope: u64,
    /// CLI 腿落盘的持久化警告（T-FIX-2008422；`None` = 完全落盘）。
    cli_durability_warning: Option<String>,
}

impl SamplerByteReading {
    fn same(&self) -> bool {
        self.mcp_digest == self.cli_digest
    }

    fn print(&self) {
        println!(
            "### [{}] masterDigest: MCP={} CLI={} 相同={}（十六进制差 {}/64）",
            self.tag,
            self.mcp_digest,
            self.cli_digest,
            self.same(),
            digest_hex_distance(&self.mcp_digest, &self.cli_digest),
        );
        println!(
            "### [{}] 导出文件 sha256: MCP={} CLI={} 相同={}（⚠ 容器/抖动不同 ⇒ 本条不可比）",
            self.tag,
            self.mcp_file_sha256,
            self.cli_file_sha256,
            self.mcp_file_sha256 == self.cli_file_sha256,
        );
        println!(
            "### [{}] PCM 负载 sha256（同一抖动种子）: MCP={} CLI={} 相同={}",
            self.tag,
            self.mcp_payload_sha256,
            self.cli_payload_sha256,
            self.mcp_payload_sha256 == self.cli_payload_sha256,
        );
        println!(
            "### [{}] 峰值: MCP.before={:.9} CLI.f32={:.9} 位型相同={}",
            self.tag,
            self.mcp_peak,
            self.cli_peak,
            self.mcp_peak.to_bits() == self.cli_peak.to_bits(),
        );
        println!(
            "### [{}] 样本差: 比较={} >1LSB={} max={} LSB RMS={:.3} 首个>1LSB={:?}",
            self.tag,
            self.diff.compared,
            self.diff.over_one_lsb,
            self.diff.max_abs_lsb,
            self.diff.rms_lsb,
            self.diff.first_over_one_lsb,
        );
        match self.first {
            Some(point) => println!(
                "### [{}] 首个不同样本: 下标={} 帧={} 声道={} MCP码={} CLI码={} 差={} LSB",
                self.tag,
                point.index,
                point.frame,
                point.channel,
                point.mcp_code,
                point.cli_code,
                point.delta_lsb,
            ),
            None => println!("### [{}] 首个不同样本: 无（只剩抖动底）", self.tag),
        }
        println!(
            "### [{}] per-track: label={}（regions={} notes={} looping={} fileSample={} envelope={}）",
            self.tag,
            self.label,
            self.sampler_regions,
            self.sampler_notes,
            self.notes_looping,
            self.notes_using_file_sample,
            self.regions_with_envelope,
        );
        println!("### [{}] CLI label: {}", self.tag, self.cli_label);
        println!("### [{}] unsupported: {:?}", self.tag, self.unsupported);
        println!(
            "### [{}] CLI 导出持久化警告: {}",
            self.tag,
            self.cli_durability_warning.as_deref().unwrap_or("<无>"),
        );
    }
}

/// 跑一条采样器 C1 读数：MCP 导出 ＋ CLI 导出 ＋ 三种"sha256"并排。
fn measure_sampler(tag: &str, project: &YebanProjectV1, scratch: &Scratch) -> SamplerByteReading {
    let response = mcp_render(project, &[], scratch, tag, FRAMES, false, SAMPLE_RATE);
    let cli = cli_render(project, &[], FRAMES, SAMPLE_RATE);
    let mcp_path = scratch.join(&format!("{tag}.master.wav"));
    let diff = sample_diff(&mcp_path, &cli.samples);
    let first = first_sample_diff(&mcp_path, &cli.samples);
    let mcp_payload_sha256 = AssetHash::of_bytes(&mcp_pcm_payload(&mcp_path))
        .as_str()
        .to_owned();
    let mut rng = yeban_render::rng::dither_rng_for(project.rng_seed, project.master_bus_track_id);
    let cli_pcm = quantize(&cli.samples, BitDepth::Int24, &mut rng);
    let cli_payload_sha256 = AssetHash::of_bytes(&cli_pcm.to_le_bytes())
        .as_str()
        .to_owned();
    let cli_path = scratch.join(&format!("{tag}.cli.wav"));
    let (_, _, cli_durability_warning) = write_interleaved_wav(
        &cli_path,
        &cli.samples,
        2,
        SAMPLE_RATE,
        project.rng_seed,
        BitDepth::Int24,
    )
    .expect("CLI 导出腿必须能落盘");
    let cli_file_sha256 = AssetHash::of_bytes(&std::fs::read(&cli_path).expect("读 CLI 导出文件"))
        .as_str()
        .to_owned();
    let data = &response["data"];
    let sources = data["sources"].as_array().expect("sources");
    let sampler = sources
        .iter()
        .find(|source| !source["sampler"].is_null())
        .expect("夹具必须有一条采样器源的读数")["sampler"]
        .clone();
    let unsupported: Vec<String> = data["unsupported"]
        .as_array()
        .expect("unsupported")
        .iter()
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect();
    let reading = SamplerByteReading {
        tag: tag.to_owned(),
        mcp_digest: data["masterDigest"]
            .as_str()
            .expect("data.masterDigest")
            .to_owned(),
        cli_digest: cli.digest.clone(),
        mcp_file_sha256: data["sha256"].as_str().expect("data.sha256").to_owned(),
        cli_file_sha256,
        mcp_payload_sha256,
        cli_payload_sha256,
        mcp_peak: data["peak"]["before"].as_f64().expect("data.peak.before") as f32,
        cli_peak: cli
            .samples
            .iter()
            .fold(0.0_f32, |acc, sample| acc.max(sample.abs())),
        diff,
        first,
        label: sampler["label"].as_str().expect("label").to_owned(),
        cli_label: cli.source_label.clone(),
        unsupported,
        sampler_regions: sampler["regions"].as_u64().expect("regions"),
        sampler_notes: sampler["notes"].as_u64().expect("notes"),
        notes_looping: sampler["notesLooping"].as_u64().expect("notesLooping"),
        notes_using_file_sample: sampler["notesUsingFileSample"]
            .as_u64()
            .expect("notesUsingFileSample"),
        regions_with_envelope: sampler["regionsWithEnvelope"]
            .as_u64()
            .expect("regionsWithEnvelope"),
        cli_durability_warning,
    };
    reading.print();
    reading
}

/// ⭐ `#272` 判据 1–5（`#274` 的**迁移后**形态）：**同一工程、同一 SFZ ⇒ 两侧字节相同**，
#[test]
fn the_sampler_export_is_byte_identical_and_the_four_features_no_longer_diverge() {
    let scratch = Scratch::new("sampler-c1");
    structured_sampler_sample(&scratch);

    let plain_sfz = scratch.write_sfz("plain.sfz", SFZ_PLAIN);
    let plain = measure_sampler(
        "baseline",
        &sampler_project(&[(0, 60)], Some(&plain_sfz)),
        &scratch,
    );
    assert!(
        plain.same(),
        "⭐ 基线区域（无 loop/offset/ampeg/双层）⇒ 两侧 masterDigest **必须相同**；\
         若不同 ⇒ 采样器路径整体不一致，⛔ 不是四项的问题。MCP={} CLI={}",
        plain.mcp_digest,
        plain.cli_digest
    );

    let no_sampler =
        measure_sampler_no_sampler("no-sampler", &sampler_project(&[(0, 60)], None), &scratch);
    assert!(
        no_sampler.same(),
        "⭐ 无采样器轨（两侧都走引擎音源）⇒ masterDigest **必须相同**（判据不假红）：\
         MCP={} CLI={}",
        no_sampler.mcp_digest,
        no_sampler.cli_digest
    );
    assert_eq!(
        no_sampler.mcp_payload_sha256, no_sampler.cli_payload_sha256,
        "无采样器轨 ⇒ 同一抖动种子下 PCM 负载也必须逐字节相同"
    );

    let one_layer_sfz = scratch.write_sfz(
        "one-layer.sfz",
        "<region> sample=tone.wav key=60 pitch_keycenter=60 volume=-6\n",
    );
    let one_layer = measure_sampler(
        "only-one-layer",
        &sampler_project(&[(0, 60)], Some(&one_layer_sfz)),
        &scratch,
    );
    const RETIRED: [(&str, &str); 4] = [
        ("loop", "sfzLoopExpansion"),
        ("span", "sfzSampleSpan"),
        ("ampeg", "sfzRegionEnvelope"),
        ("layers", "sfzRegionLayering"),
    ];
    let loop_sfz = scratch.write_sfz("loop.sfz", SFZ_LOOP);
    let span_sfz = scratch.write_sfz("span.sfz", SFZ_SPAN);
    let ampeg_sfz = scratch.write_sfz("ampeg.sfz", SFZ_AMPEG);
    let layers_sfz = scratch.write_sfz("layers.sfz", SFZ_LAYERS);
    let features: [(&str, &Path); 4] = [
        ("loop", &loop_sfz),
        ("span", &span_sfz),
        ("ampeg", &ampeg_sfz),
        ("layers", &layers_sfz),
    ];
    for (name, sfz_path) in features {
        let reading = measure_sampler(
            &format!("only-{name}"),
            &sampler_project(&[(0, 60)], Some(sfz_path)),
            &scratch,
        );
        assert!(
            reading.same(),
            "⭐ `{name}`：迁移后两侧 masterDigest **必须相同**（修前不同）；\
             MCP={} CLI={}；首个不同样本={:?}",
            reading.mcp_digest,
            reading.cli_digest,
            reading.first
        );
        assert!(
            reading.first.is_none(),
            "`{name}`: 摘要相同 ⇒ 不应再有 >1 LSB 的样本（实际 {:?}）",
            reading.first
        );
        assert!(
            reading.cli_label.contains(&reading.label),
            "`{name}`: CLI 的 source_label 必须包含与 MCP 逐字相同的 sfz(...) 行: {} vs {}",
            reading.cli_label,
            reading.label
        );
        let retired_key = RETIRED
            .iter()
            .find(|(feature, _)| *feature == name)
            .map(|(_, key)| *key)
            .expect("四项都有对应的键");
        assert!(
            !reading.unsupported.iter().any(|entry| entry == retired_key),
            "⭐ `{name}` 的输入只触发 `{retired_key}`，迁移后它**不许**再出现在 unsupported: {:?}",
            reading.unsupported
        );
        if name == "layers" {
            assert_eq!(reading.sampler_regions, 2, "双层夹具必须装出 2 条区域");
            assert_eq!(reading.sampler_notes, 1, "双层夹具只有一个音符");
            assert!(
                reading.mcp_peak > one_layer.mcp_peak * 1.5,
                "双层必须真的叠加（修前 MCP 只播第一条）: layers={} one-layer={}",
                reading.mcp_peak,
                one_layer.mcp_peak
            );
        } else {
            assert_eq!(reading.sampler_regions, 1, "单层夹具必须只有 1 条区域");
        }
    }

    let all_sfz = scratch.write_sfz("all.sfz", SFZ_ALL);
    let all = measure_sampler(
        "all-four",
        &sampler_project(
            &[(0, 60), (960, 62), (1_920, 64), (2_880, 67)],
            Some(&all_sfz),
        ),
        &scratch,
    );
    println!("### SFZ_ALL（逐字）:\n{SFZ_ALL}");
    assert!(
        all.label
            .starts_with("sfz(tracks=1 regions=5 samples=1 silent=0"),
        "夹具必须真的让 5 条区域被装载（{SFZ_ALL}）: {}",
        all.label
    );
    assert_eq!(all.sampler_regions, 5, "区域数必须是 5");
    assert_eq!(all.sampler_notes, 4, "四个音符必须都被排程");
    assert_eq!(all.notes_looping, 1, "恰好一个音符落在循环区域上");
    assert_eq!(
        all.notes_using_file_sample, 4,
        "四个音符都必须落在文件样本上"
    );
    assert_eq!(
        all.regions_with_envelope, 1,
        "恰好一个音符落在 ampeg 区域上"
    );
    assert!(
        all.same(),
        "⭐ 四项一起（迁移后）⇒ 两侧 masterDigest **必须相同**；MCP={} CLI={}",
        all.mcp_digest,
        all.cli_digest
    );
    assert_eq!(
        all.unsupported,
        Vec::<String>::new(),
        "⭐ 迁移后四项都已由引擎应用 ⇒ unsupported 必须为空（⛔ 不许再报退役的键）"
    );
    assert!(
        all.cli_label.contains(&all.label),
        "CLI 的 source_label 必须包含与 MCP 逐字相同的 sfz(...) 行: {} vs {}",
        all.cli_label,
        all.label
    );
    assert!(
        all.cli_label
            .contains("sfz(tracks=1 regions=5 samples=1 silent=0"),
        "CLI 腿也必须装出 5 条区域（⛔ 不是只有 MCP 一份）: {}",
        all.cli_label
    );

    assert_eq!(
        plain.mcp_peak.to_bits(),
        plain.cli_peak.to_bits(),
        "既有判据（峰值相等）在基线上今天为真：MCP={} CLI={} —— 本单 ⛔ 不删它",
        plain.mcp_peak,
        plain.cli_peak
    );
    assert_eq!(
        all.mcp_peak.to_bits(),
        all.cli_peak.to_bits(),
        "四项一起时峰值也相等（修前双层是 0.1243 vs 0.2486）: MCP={} CLI={}",
        all.mcp_peak,
        all.cli_peak
    );
}

/// 无采样器轨时的读数：`measure_sampler` 要求有 per-track 采样器读数，这条腿没有。
fn measure_sampler_no_sampler(
    tag: &str,
    project: &YebanProjectV1,
    scratch: &Scratch,
) -> SamplerByteReading {
    let response = mcp_render(project, &[], scratch, tag, FRAMES, false, SAMPLE_RATE);
    let cli = cli_render(project, &[], FRAMES, SAMPLE_RATE);
    let mcp_path = scratch.join(&format!("{tag}.master.wav"));
    let diff = sample_diff(&mcp_path, &cli.samples);
    let first = first_sample_diff(&mcp_path, &cli.samples);
    let mcp_payload_sha256 = AssetHash::of_bytes(&mcp_pcm_payload(&mcp_path))
        .as_str()
        .to_owned();
    let mut rng = yeban_render::rng::dither_rng_for(project.rng_seed, project.master_bus_track_id);
    let cli_pcm = quantize(&cli.samples, BitDepth::Int24, &mut rng);
    let cli_payload_sha256 = AssetHash::of_bytes(&cli_pcm.to_le_bytes())
        .as_str()
        .to_owned();
    let cli_path = scratch.join(&format!("{tag}.cli.wav"));
    let (_, _, cli_durability_warning) = write_interleaved_wav(
        &cli_path,
        &cli.samples,
        2,
        SAMPLE_RATE,
        project.rng_seed,
        BitDepth::Int24,
    )
    .expect("CLI 导出腿必须能落盘");
    let cli_file_sha256 = AssetHash::of_bytes(&std::fs::read(&cli_path).expect("读 CLI 导出文件"))
        .as_str()
        .to_owned();
    let data = &response["data"];
    assert!(
        !data["sources"].as_array().expect("sources").is_empty(),
        "夹具必须非空（否则下面那条 `.all(..)` 恒真）"
    );
    assert!(
        data["sources"]
            .as_array()
            .expect("sources")
            .iter()
            .all(|source| source["sampler"].is_null()),
        "正对照工程不得有任何采样器源: {response}"
    );
    let unsupported: Vec<String> = data["unsupported"]
        .as_array()
        .expect("unsupported")
        .iter()
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect();
    let reading = SamplerByteReading {
        tag: tag.to_owned(),
        mcp_digest: data["masterDigest"]
            .as_str()
            .expect("data.masterDigest")
            .to_owned(),
        cli_digest: cli.digest.clone(),
        mcp_file_sha256: data["sha256"].as_str().expect("data.sha256").to_owned(),
        cli_file_sha256,
        mcp_payload_sha256,
        cli_payload_sha256,
        mcp_peak: data["peak"]["before"].as_f64().expect("data.peak.before") as f32,
        cli_peak: cli
            .samples
            .iter()
            .fold(0.0_f32, |acc, sample| acc.max(sample.abs())),
        diff,
        first,
        label: "(无采样器轨)".to_owned(),
        cli_label: cli.source_label.clone(),
        unsupported,
        sampler_regions: 0,
        sampler_notes: 0,
        notes_looping: 0,
        notes_using_file_sample: 0,
        regions_with_envelope: 0,
        cli_durability_warning,
    };
    reading.print();
    reading
}

/// ⭐ `#272` **严格验收判据**（`#274` 迁移引擎 SFZ 之后必须全绿）。
type SamplerCase<'a> = (&'a str, &'a str, Vec<(u64, u8)>);

#[test]
fn the_sampler_export_must_be_byte_identical_after_the_sfz_migration() {
    let scratch = Scratch::new("sampler-c1-strict");
    structured_sampler_sample(&scratch);

    let cases: [SamplerCase<'_>; 5] = [
        ("baseline", SFZ_PLAIN, vec![(0, 60)]),
        ("loop", SFZ_LOOP, vec![(0, 60)]),
        ("span", SFZ_SPAN, vec![(0, 60)]),
        ("ampeg", SFZ_AMPEG, vec![(0, 60)]),
        ("layers", SFZ_LAYERS, vec![(0, 60)]),
    ];
    let mut readings: Vec<(String, SamplerByteReading)> = Vec::new();
    for (name, sfz_text, notes) in cases {
        let sfz = scratch.write_sfz(&format!("strict-{name}.sfz"), sfz_text);
        let reading = measure_sampler(
            &format!("strict-{name}"),
            &sampler_project(&notes, Some(&sfz)),
            &scratch,
        );
        readings.push((name.to_owned(), reading));
    }
    for (name, reading) in readings {
        assert_eq!(
            reading.mcp_digest,
            reading.cli_digest,
            "⭐ 严格验收（`{name}`）：同一工程、同一 SFZ ⇒ MCP 与 CLI 的母带字节必须相同。\
             MCP={} CLI={}；首个不同样本={:?}；峰值 MCP={} CLI={}。\
             ⚠ 这条红就是在说 `{name}` 还没迁进 MCP —— ⛔ 不要改夹具去回避它。",
            reading.mcp_digest,
            reading.cli_digest,
            reading.first,
            reading.mcp_peak,
            reading.cli_peak
        );
    }
}
