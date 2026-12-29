//! 回归测试：降噪等生成音频必须登记 `project.assets` 索引后再提交，保存不再 `MissingAsset`。

use std::collections::{BTreeMap, BTreeSet};

use yeban_app::host::{
    denoise_stereo_pcm, encode_pcm_to_wav_bytes, plan_generated_audio_clip_ops,
    plan_generated_stem_ops,
};
use yeban_app::open::{ProjectOpenOptions, open_project_archive_file};
use yeban_app::save::{SaveError, save_archive_file};
use yeban_dsp::denoise::SpectralDenoiseConfig;
use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MediaKind, Op,
    ProjectArchive, TrackKind, TrackV3, YebanProjectV1,
};

fn audio_asset_metadata(
    hash: &AssetHash,
    bytes: &[u8],
    frames: u64,
    sample_rate: u32,
) -> AssetMetadata {
    AssetMetadata {
        hash: hash.clone(),
        original_path: format!("generated/{}.wav", hash.as_str()),
        byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        media_kind: MediaKind::Audio,
        license: "generated".to_owned(),
        frames: Some(frames),
        sample_rate: Some(sample_rate),
    }
}

fn audio_clip(name: &str, id: EntityId, hash: AssetHash) -> ClipPoolEntry {
    ClipPoolEntry {
        id,
        name: name.to_owned(),
        content: ClipContent::Audio {
            asset: hash,
            gain_db: 0.0,
            stretch_ratio: 1.0,
            pitch_shift_cents: 0.0,
            reverse: false,
            pan: 0.0,
            send_db: -60.0,
        },
    }
}

fn source_project(
    source_hash: &AssetHash,
    source_bytes: &[u8],
) -> (YebanProjectV1, EntityId, EntityId) {
    let sr = 48_000u32;
    let frames = 4_800u64;
    let mut project = YebanProjectV1::default();
    let master = EntityId::new();
    project.master_bus_track_id = master;
    let track_id = EntityId::new();
    let clip_id = EntityId::new();
    let placement_id = EntityId::new();
    project
        .clip_pool
        .insert(clip_id, audio_clip("Voice", clip_id, source_hash.clone()));
    let mut track = TrackV3 {
        id: track_id,
        name: "Vox".to_owned(),
        kind: TrackKind::Audio,
        ..TrackV3::default()
    };
    track.clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 960,
            ..ClipPlacement::default()
        },
    );
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.tracks.insert(track_id, track);
    project.routing_graph.nodes = vec![master, track_id];
    project.routing_graph.sort_nodes();
    project.assets.insert(
        source_hash.clone(),
        audio_asset_metadata(source_hash, source_bytes, frames, sr),
    );
    (project, track_id, placement_id)
}

fn denoised_audio() -> (Vec<u8>, AssetHash, u64, u32) {
    let sr = 48_000u32;
    let mut left = vec![0.0f32; 4_800];
    for (index, sample) in left.iter_mut().enumerate() {
        *sample = ((index as f32) * 0.01).sin() * 0.25;
    }
    let right = left.clone();
    let source_bytes = encode_pcm_to_wav_bytes(&left, &right, sr).expect("encode source");
    let _ = source_bytes;
    let (den_l, den_r) = denoise_stereo_pcm(&left, &right, sr, &SpectralDenoiseConfig::default());
    let frames = den_l.len().min(den_r.len()) as u64;
    let wav = encode_pcm_to_wav_bytes(&den_l, &den_r, sr).expect("encode denoised");
    let hash = AssetHash::of_bytes(&wav);
    (wav, hash, frames, sr)
}

#[test]
fn denoise_clip_ops_register_asset_and_save_reopen_roundtrips() {
    let sr = 48_000u32;
    let mut left = vec![0.0f32; 4_800];
    for (index, sample) in left.iter_mut().enumerate() {
        *sample = ((index as f32) * 0.01).sin() * 0.25;
    }
    let right = left.clone();
    let source_bytes = encode_pcm_to_wav_bytes(&left, &right, sr).expect("encode source");
    let source_hash = AssetHash::of_bytes(&source_bytes);
    let (project, track_id, _placement_id) = source_project(&source_hash, &source_bytes);
    let (den_wav, den_hash, frames, sample_rate) = denoised_audio();
    let indexed_assets = BTreeSet::new();
    let ops = plan_generated_audio_clip_ops(
        "Voice (denoised)",
        den_hash.clone(),
        &den_wav,
        frames,
        sample_rate,
        &indexed_assets,
        track_id,
        0,
        960,
    );
    assert!(matches!(
        ops.first(),
        Some(Op::SetAsset {
            old_asset: None,
            ..
        })
    ));
    assert_eq!(ops.len(), 3, "SetAsset + AddClip + AddClipPlacement");
    let already_indexed = BTreeSet::from([den_hash.clone()]);
    let dedup_ops = plan_generated_audio_clip_ops(
        "Voice (denoised again)",
        den_hash.clone(),
        &den_wav,
        frames,
        sample_rate,
        &already_indexed,
        track_id,
        0,
        960,
    );
    assert_eq!(dedup_ops.len(), 2, "already indexed skips SetAsset");
    assert!(matches!(dedup_ops[0], Op::AddClip { .. }));
    let mut project = project;
    for op in ops {
        op.apply(&mut project).expect("apply denoise clip op");
    }
    let mut assets = BTreeMap::new();
    assets.insert(source_hash, source_bytes);
    assets.insert(den_hash.clone(), den_wav.clone());
    let archive = ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: assets.into_iter().collect(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    let dir = std::env::temp_dir().join(format!("yeban-denoise-save-{}", EntityId::new()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("denoise.yeban");
    let save = save_archive_file(&archive, &path);
    assert!(save.is_ok(), "denoise clip must save, got: {save:?}");
    let reopened = open_project_archive_file(&path, &ProjectOpenOptions::default())
        .expect("reopen saved project");
    let meta = reopened
        .project
        .assets
        .get(&den_hash)
        .expect("generated audio asset is indexed");
    assert_eq!(meta.byte_len, den_wav.len() as u64);
    assert_eq!(meta.frames, Some(frames));
    assert_eq!(meta.sample_rate, Some(sample_rate));
    let stored = reopened
        .assets
        .iter()
        .find(|(hash, _)| *hash == den_hash)
        .map(|(_, bytes)| bytes.as_slice())
        .expect("generated audio bytes are stored");
    assert_eq!(stored, den_wav.as_slice());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stem_separation_ops_register_new_assets_once_and_save_reopen_roundtrips() {
    let sr = 48_000u32;
    let left = vec![0.25f32; 4_800];
    let right = left.clone();
    let source_bytes = encode_pcm_to_wav_bytes(&left, &right, sr).expect("encode source");
    let source_hash = AssetHash::of_bytes(&source_bytes);
    let (project, _track_id, _placement_id) = source_project(&source_hash, &source_bytes);
    let (stem_wav, stem_hash, frames, sample_rate) = denoised_audio();
    let other_right: Vec<f32> = left.iter().map(|sample| -sample).collect();
    let other_wav = encode_pcm_to_wav_bytes(&left, &other_right, sr).expect("encode second stem");
    let other_hash = AssetHash::of_bytes(&other_wav);
    let planned = vec![
        (
            "Drums".to_owned(),
            stem_hash.clone(),
            stem_wav.len() as u64,
            frames,
            sample_rate,
        ),
        (
            "Bass".to_owned(),
            stem_hash.clone(),
            stem_wav.len() as u64,
            frames,
            sample_rate,
        ),
        (
            "Vocals".to_owned(),
            source_hash.clone(),
            source_bytes.len() as u64,
            4_800,
            sr,
        ),
        (
            "Other".to_owned(),
            other_hash.clone(),
            other_wav.len() as u64,
            frames,
            sample_rate,
        ),
    ];
    let indexed_assets: BTreeSet<AssetHash> = project.assets.keys().cloned().collect();
    let ops = plan_generated_stem_ops("Song", &planned, &indexed_assets, 0, 960);
    let set_asset_count = ops
        .iter()
        .filter(|op| {
            matches!(
                op,
                Op::SetAsset {
                    old_asset: None,
                    ..
                }
            )
        })
        .count();
    assert_eq!(
        set_asset_count, 2,
        "one SetAsset for stem_hash, one for other_hash; duplicate and already-indexed skip"
    );
    assert_eq!(
        ops.len(),
        14,
        "2 SetAsset + 4 x (AddTrack+AddClip+AddClipPlacement)"
    );
    let mut project = project;
    for op in ops {
        op.apply(&mut project).expect("apply stem op");
    }
    let mut assets = BTreeMap::new();
    assets.insert(source_hash, source_bytes);
    assets.insert(stem_hash.clone(), stem_wav);
    assets.insert(other_hash.clone(), other_wav);
    let archive = ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: assets.into_iter().collect(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    let dir = std::env::temp_dir().join(format!("yeban-stems-save-{}", EntityId::new()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("stems.yeban");
    save_archive_file(&archive, &path).expect("stem separation result must save");
    let reopened = open_project_archive_file(&path, &ProjectOpenOptions::default())
        .expect("reopen stems project");
    assert!(reopened.project.assets.contains_key(&stem_hash));
    assert!(reopened.project.assets.contains_key(&other_hash));
    assert_eq!(
        reopened.project.tracks.len(),
        6,
        "master + source + 4 stems"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_asset_index_is_loud_and_remains_recoverable() {
    let sr = 48_000u32;
    let left = vec![0.25f32; 4_800];
    let right = left.clone();
    let source_bytes = encode_pcm_to_wav_bytes(&left, &right, sr).expect("encode source");
    let source_hash = AssetHash::of_bytes(&source_bytes);
    let (project, track_id, _placement_id) = source_project(&source_hash, &source_bytes);
    let (den_wav, den_hash, frames, sample_rate) = denoised_audio();
    let new_clip_id = EntityId::new();
    let new_placement_id = EntityId::new();
    let mut project = project;
    for op in [
        Op::AddClip {
            clip: audio_clip("Voice (denoised)", new_clip_id, den_hash.clone()),
        },
        Op::AddClipPlacement {
            track_id,
            placement: ClipPlacement {
                id: new_placement_id,
                clip_id: new_clip_id,
                start_tick: 0,
                duration_ticks: 960,
                source_start_samples: Some(0),
                ..ClipPlacement::default()
            },
        },
    ] {
        op.apply(&mut project).expect("apply buggy denoise op");
    }
    let mut assets = BTreeMap::new();
    assets.insert(source_hash.clone(), source_bytes.clone());
    assets.insert(den_hash.clone(), den_wav.clone());
    let archive = ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: assets.into_iter().collect(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    let dir = std::env::temp_dir().join(format!("yeban-denoise-missing-{}", EntityId::new()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("denoise.yeban");
    let error = save_archive_file(&archive, &path).expect_err("missing index must be rejected");
    match &error {
        SaveError::MissingAsset { missing } => {
            assert!(
                missing.contains(&den_hash),
                "missing must name the new asset"
            );
        }
        other => panic!("expected MissingAsset, got {other:?}"),
    }
    assert!(error.to_string().contains("归档缺 1 项音频资产"));
    assert!(
        !path.exists(),
        "failed save must not leave a partial target file"
    );

    // Recover in memory: declare the generated asset, then retry the same save.
    let mut recover_archive = archive;
    let set_asset = Op::SetAsset {
        asset_hash: den_hash.clone(),
        old_asset: None,
        new_asset: audio_asset_metadata(&den_hash, &den_wav, frames, sample_rate),
    };
    set_asset
        .apply(&mut recover_archive.project)
        .expect("declare generated asset index");
    save_archive_file(&recover_archive, &path).expect("retry after index recovery");
    let reopened = open_project_archive_file(&path, &ProjectOpenOptions::default())
        .expect("reopen recovered project");
    assert!(reopened.project.assets.contains_key(&den_hash));
    let _ = std::fs::remove_dir_all(&dir);
}
