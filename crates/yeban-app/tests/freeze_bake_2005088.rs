//! 冻结 S2 app 层判据（T-FIX-2005088）：烘焙 PCM 与分轨导出逐位一致、
//! 冻结 → 撤销 → 重做后烘焙恢复。
//!
//! ## 两条判据
//!
//! | 判据 | 断言 | 证什么 |
//! | :--- | :--- | :--- |
//! | [`frozen_bake_matches_stem_render`] | 同一 identity-master 夹具上烘焙 PCM 位摘要 == 该轨分轨导出 WAV 负载位摘要；重 EQ 主总线夹具上烘焙摘要 == 去主 devices 后同工程的分轨摘要（红对照：主总线推子 +6 dB 必须改变分轨摘要，证明比较对主总线状态敏感；分轨按 D3 只清主 devices、不清主推子，见 `stems.rs::project_without_audition`，所以 EQ 不能做这个红对照）；烘焙两次摘要相同 | 烘焙定义与中和清单正确、确定性 |
//! | [`frozen_undo_redo_restores_bake`] | host 层 freeze → undo → redo：冻结后快照有烘焙、撤销后无烘焙、重做后烘焙摘要与冻结时一致 | 装载接线 + 缓存不丢烘焙 |

use std::collections::BTreeMap;
use std::path::PathBuf;

use yeban_app::engine_host::{EditMark, EngineHost};
use yeban_app::freeze_bake::{bake_frozen_track, frozen_audio_digest};
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_mcp::domain::render::RenderArtifact;
use yeban_mcp::domain::stems::{self, StemRequest};
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, DeviceDefinition, EntityId, LoopConfig,
    Op, RoutingEdge, RoutingGraph, RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::dither::PcmBuffer;
use yeban_render::render::RenderOutput;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::write_plain_wav;

/// 夹具采样率（= 工程默认采样率）。
const RATE: u32 = 48_000;
/// 120 BPM / 960 PPQ / 48 kHz ⇒ **1 tick = 25 帧**（可手算）。
const CLIP_TICKS: u64 = 960;
/// 摆放长度：960 tick = 24 000 帧。
const CLIP_FRAMES: usize = 24_000;
/// 目标轨素材：16-bit 满量程的一半 ⇒ 归一化 0.5。
const TARGET_INT16: i16 = 16_384;
/// 另一轨素材：归一化 0.25（隔离失败时会现形）。
const OTHER_INT16: i16 = 8_192;
/// 渲染元数据用的固定时刻（只进 `rendered_at_unix_ms`，不影响音频摘要）。
const NOW_MS: u64 = 1_766_000_000_000;

/// 夹具工程的句柄。
struct Fixture {
    /// 工程（目标轨已冻结；`unfrozen()` 给一份未冻结的）。
    project: YebanProjectV1,
    /// 主总线。
    master: EntityId,
    /// 冻结目标轨（音频片段，常量 0.5）。
    target: EntityId,
    /// 另一条音频轨（音频片段，常量 0.25）。
    other: EntityId,
    /// 资产字节表（哈希 ⇒ 真 WAV 字节）。
    assets: BTreeMap<AssetHash, Vec<u8>>,
}

impl Fixture {
    /// 同一份工程、目标轨**未**冻结（undo/redo 判据的起点）。
    fn unfrozen(&self) -> YebanProjectV1 {
        let mut project = self.project.clone();
        project
            .tracks
            .get_mut(&self.target)
            .expect("夹具里必须有目标轨")
            .frozen = None;
        project
    }
}

/// 写一份**真 WAV** 并读回字节（与 `--import-audio` / 录音落盘同一个写入器）。
fn wav_bytes(tag: &str, value: i16, frames: usize) -> Vec<u8> {
    let samples: Vec<i16> = vec![value; frames];
    let path = std::env::temp_dir().join(format!(
        "yeban-2005088-{tag}-{}-{}.wav",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    write_plain_wav(
        &path,
        &PcmFormat::integer(1, RATE, 16),
        &PcmBuffer::Int16(samples),
    )
    .expect("写夹具 WAV");
    let bytes = std::fs::read(&path).expect("读夹具 WAV");
    std::fs::remove_file(&path).expect("删夹具 WAV");
    bytes
}

/// 主总线 + 两条音频轨（各一个常量音频片段）+ 直连主总线的边。
fn fixture_project() -> Fixture {
    let master = EntityId::new();
    let target = EntityId::new();
    let other = EntityId::new();
    let target_bytes = wav_bytes("target", TARGET_INT16, CLIP_FRAMES);
    let other_bytes = wav_bytes("other", OTHER_INT16, CLIP_FRAMES);
    let target_asset = AssetHash::of_bytes(&target_bytes);
    let other_asset = AssetHash::of_bytes(&other_bytes);
    let mut assets = BTreeMap::new();
    assets.insert(target_asset.clone(), target_bytes);
    assets.insert(other_asset.clone(), other_bytes);

    let mut pool = BTreeMap::new();
    let target_clip = EntityId::new();
    let other_clip = EntityId::new();
    for (clip, asset, name) in [
        (target_clip, target_asset, "Target"),
        (other_clip, other_asset, "Other"),
    ] {
        pool.insert(
            clip,
            ClipPoolEntry {
                id: clip,
                name: name.to_owned(),
                content: ClipContent::Audio {
                    asset,
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            },
        );
    }
    let placements = |clip: EntityId| {
        let placement = EntityId::new();
        let mut map = BTreeMap::new();
        map.insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: clip,
                start_tick: 0,
                duration_ticks: CLIP_TICKS,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        map
    };
    let mut tracks = BTreeMap::new();
    tracks.insert(
        target,
        TrackV3 {
            id: target,
            name: "Target".to_owned(),
            kind: TrackKind::Audio,
            clips: placements(target_clip),
            frozen: Some(true),
            ..TrackV3::default()
        },
    );
    tracks.insert(
        other,
        TrackV3 {
            id: other,
            name: "Other".to_owned(),
            kind: TrackKind::Audio,
            clips: placements(other_clip),
            ..TrackV3::default()
        },
    );
    tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    let mut routing = RoutingGraph {
        nodes: vec![target, other, master],
        ..RoutingGraph::default()
    };
    for (source, dest) in [(target, master), (other, master)] {
        let edge = EntityId::new();
        routing.edges.insert(
            edge,
            RoutingEdge {
                id: edge,
                source_node: source,
                destination_node: dest,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    let project = YebanProjectV1 {
        master_bus_track_id: master,
        routing_graph: routing,
        tracks,
        clip_pool: pool,
        ..YebanProjectV1::default()
    };
    assert_eq!(
        project.sample_rate().hz(),
        RATE,
        "夹具工程必须是 48 kHz（1 tick = 25 帧）"
    );
    Fixture {
        project,
        master,
        target,
        other,
        assets,
    }
}

/// 夹具用的工程路径（只过护栏与相对采样器解析，不落盘）。
fn fixture_project_path() -> PathBuf {
    std::env::temp_dir().join("yeban-2005088-project.yeban")
}

/// 一台重 EQ（低架 +18 dB @ 1 kHz；与 `export_wav_inserts` 的契约 EQ 同款）。
fn eq_device() -> DeviceDefinition {
    use yeban_app::bridge::{self, BuiltinEffect};
    let mut device = bridge::builtin_effect_device(BuiltinEffect::Eq).expect("契约里必须有 EQ");
    for param in &mut device.params {
        match param.name.as_str() {
            "eq_low_gain" | "eq_mid_gain" | "eq_high_gain" => param.value = 18.0,
            "eq_low_freq" => param.value = 1_000.0,
            _ => {}
        }
    }
    device
}

/// 32 字节摘要 → 小写十六进制。
fn hex_digest(digest: &[u8; 32]) -> String {
    let mut text = String::with_capacity(64);
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// 分轨产物 WAV 负载的位级摘要（`f32` 小端解码 → `digest_of`）。
///
/// 先断言它等于产物自己的 `master_digest`（解码辅助本身的自检：负载字节
/// 就是 `f32` 主样本的小端字节流）。
fn payload_digest(artifact: &RenderArtifact) -> String {
    assert_eq!(artifact.channels, 2, "分轨产物必须是立体声");
    let end = artifact.header_bytes + artifact.payload_bytes;
    let payload = artifact
        .bytes
        .get(artifact.header_bytes..end)
        .expect("分轨产物负载必须在字节范围内");
    let samples: Vec<f32> = payload
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect();
    assert_eq!(
        samples.len(),
        artifact.frames as usize * 2,
        "分轨负载长度必须等于帧数 × 声道数"
    );
    let digest = hex_digest(&RenderOutput::digest_of(&samples));
    assert_eq!(
        digest, artifact.master_digest,
        "负载解码的摘要必须等于产物 master_digest（否则解码辅助本身有问题）"
    );
    digest
}

/// 对一轨做分轨导出，返回该轨 WAV 负载的位级摘要。
fn stem_digest_for(
    project: &YebanProjectV1,
    track: EntityId,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> String {
    let batch = stems::export(
        project,
        &fixture_project_path(),
        &StemRequest {
            include_buses: false,
            out_dir: std::env::temp_dir(),
            track_ids: Some(vec![track]),
        },
        NOW_MS,
        assets,
    )
    .expect("夹具分轨导出必须成功");
    let row = batch
        .stems
        .iter()
        .find(|row| row.track_id == track)
        .expect("分轨批次里必须有目标轨");
    payload_digest(&row.artifact)
}

/// ① 烘焙 PCM 与分轨导出逐位一致（主总线恒等 / 重 EQ / 确定性）。
#[test]
fn frozen_bake_matches_stem_render() {
    let fixture = fixture_project();
    let project_path = fixture_project_path();

    // (a) 主总线恒等夹具：烘焙摘要 == 该轨分轨 WAV 负载摘要。
    let bake = bake_frozen_track(
        &fixture.project,
        fixture.target,
        &project_path,
        NOW_MS,
        &fixture.assets,
    )
    .expect("恒等主总线夹具必须烘焙成功");
    assert_eq!(
        bake.frames(),
        CLIP_FRAMES,
        "烘焙帧数必须等于摆放长度（24 000 帧）"
    );
    assert_eq!(bake.left(), bake.right(), "单声道源的烘焙必须 L == R");
    let peak = bake
        .left()
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak > 0.0, "烘焙不能是静音（实测峰值 {peak}）");
    let bake_digest = frozen_audio_digest(&bake);
    let stem_digest = stem_digest_for(&fixture.project, fixture.target, &fixture.assets);
    assert_eq!(
        bake_digest, stem_digest,
        "烘焙 PCM 的位摘要必须等于同轨分轨 WAV 负载的位摘要"
    );

    // 红对照：另一轨的烘焙摘要必须不同（摘要不是常量、隔离真的按轨区分）。
    let mut other_frozen = fixture.project.clone();
    other_frozen
        .tracks
        .get_mut(&fixture.target)
        .expect("夹具里必须有目标轨")
        .frozen = None;
    other_frozen
        .tracks
        .get_mut(&fixture.other)
        .expect("夹具里必须有另一轨")
        .frozen = Some(true);
    let other_bake = bake_frozen_track(
        &other_frozen,
        fixture.other,
        &project_path,
        NOW_MS,
        &fixture.assets,
    )
    .expect("另一轨必须烘焙成功");
    assert_ne!(
        frozen_audio_digest(&other_bake),
        bake_digest,
        "另一轨（常量 0.25）的烘焙摘要必须与目标轨（常量 0.5）不同"
    );

    // (b) 重 EQ 主总线夹具：烘焙摘要 == 去主 devices 后同工程的分轨摘要。
    let mut eq_project = fixture.project.clone();
    eq_project
        .tracks
        .get_mut(&fixture.master)
        .expect("夹具里必须有主总线")
        .devices = vec![eq_device()];
    // 红对照：分轨比较必须对主总线状态敏感 —— 主总线推子 +6 dB 必须改变分轨
    // 摘要，否则“烘焙 == 分轨”这个比较什么都证明不了。注意不能拿主总线 EQ 做
    // 这个红对照：分轨按 D3 只清主 devices（`stems.rs::project_without_audition`：
    // “分轨是轨后输出，不是总线快照”），主 devices 本来就不进分轨；主推子不
    // 清，所以推子能当灵敏度探针。
    let mut vol_project = fixture.project.clone();
    vol_project
        .tracks
        .get_mut(&fixture.master)
        .expect("夹具里必须有主总线")
        .volume_db = 6.0;
    let stem_with_vol = stem_digest_for(&vol_project, fixture.target, &fixture.assets);
    assert_ne!(
        stem_with_vol, stem_digest,
        "主总线推子 +6 dB 必须改变分轨摘要（红对照）"
    );
    let eq_bake = bake_frozen_track(
        &eq_project,
        fixture.target,
        &project_path,
        NOW_MS,
        &fixture.assets,
    )
    .expect("重 EQ 主总线夹具必须烘焙成功");
    assert_eq!(
        frozen_audio_digest(&eq_bake),
        stem_digest,
        "重 EQ 主总线夹具的烘焙摘要必须等于去主 devices 后同工程的分轨摘要（主总线不泄露进烘焙）"
    );

    // (c) 确定性：同一工程烘焙两次，逐位相同。
    let bake_again = bake_frozen_track(
        &fixture.project,
        fixture.target,
        &project_path,
        NOW_MS,
        &fixture.assets,
    )
    .expect("第二次烘焙必须成功");
    assert_eq!(bake_again, bake, "同一工程烘焙两次必须逐位相同（确定性）");
}

/// ② host 层：freeze → undo → redo 后烘焙摘要一致。
#[test]
fn frozen_undo_redo_restores_bake() {
    let fixture = fixture_project();
    let project = fixture.unfrozen();
    let project_path = fixture_project_path();

    let mut host = EngineHost::new();
    host.set_project_path(Some(project_path));
    let assets_for_host = fixture.assets.clone();
    host.set_audio_asset_source(Box::new(move |hash| assets_for_host.get(hash).cloned()));

    let port = UndoPort::new(
        UndoSession::open("freeze-bake-2005088", "yeban-app", project.clone(), NOW_MS)
            .expect("打开撤销会话"),
    );
    host.reload(&port.project(), 0).expect("reload 必须成功");
    assert!(
        host.current_snapshot()
            .expect("reload 后必须有快照")
            .frozen_audio(&fixture.target)
            .is_none(),
        "未冻结时快照里必须没有烘焙"
    );

    // freeze：提交 SetTrackFrozen → 发布 → 快照带烘焙。
    port.commit_ops(
        NOW_MS,
        "冻结目标轨",
        vec![Op::SetTrackFrozen {
            track_id: fixture.target,
            old_frozen: false,
            new_frozen: true,
        }],
    )
    .expect("冻结提交必须成功");
    let frozen_project = port.project();
    assert!(
        frozen_project
            .tracks
            .get(&fixture.target)
            .expect("工程里必须有目标轨")
            .is_frozen(),
        "提交后目标轨必须已冻结"
    );
    host.publish_project(&frozen_project, EditMark::from_display(&port.display()))
        .expect("冻结后发布必须成功");
    let first_digest = {
        let snapshot = host.current_snapshot().expect("发布后必须有快照");
        let bake = snapshot
            .frozen_audio(&fixture.target)
            .expect("冻结后快照里必须有烘焙");
        assert_eq!(bake.frames(), CLIP_FRAMES, "烘焙帧数必须等于摆放长度");
        frozen_audio_digest(bake)
    };

    // undo：撤销冻结 → 发布 → 快照无烘焙（实时回退 live 源）。
    assert!(
        port.perform(UiAction::Undo).changed(),
        "撤销冻结必须改变工程"
    );
    let unfrozen_project = port.project();
    assert!(
        !unfrozen_project
            .tracks
            .get(&fixture.target)
            .expect("工程里必须有目标轨")
            .is_frozen(),
        "撤销后目标轨必须未冻结"
    );
    host.publish_project(&unfrozen_project, EditMark::from_display(&port.display()))
        .expect("撤销后发布必须成功");
    assert!(
        host.current_snapshot()
            .expect("撤销后必须有快照")
            .frozen_audio(&fixture.target)
            .is_none(),
        "撤销后快照里必须没有烘焙"
    );

    // redo：重做冻结 → 发布 → 烘焙摘要与冻结时一致。
    assert!(
        port.perform(UiAction::Redo).changed(),
        "重做冻结必须改变工程"
    );
    let refrozen_project = port.project();
    host.publish_project(&refrozen_project, EditMark::from_display(&port.display()))
        .expect("重做后发布必须成功");
    let snapshot = host.current_snapshot().expect("重做后必须有快照");
    let bake = snapshot
        .frozen_audio(&fixture.target)
        .expect("重做后快照里必须有烘焙");
    assert_eq!(
        frozen_audio_digest(bake),
        first_digest,
        "freeze → undo → redo 后烘焙摘要必须与冻结时一致"
    );
    let report = host.frozen_bake_report();
    assert_eq!(
        report.baked.len(),
        1,
        "重做发布后烘焙读数必须记 1 条（实测 {} 条）",
        report.baked.len()
    );
    assert!(
        report.skipped.is_empty(),
        "重做发布后烘焙读数必须 0 跳过（实测 {:?}）",
        report.skipped
    );
}
