//! T-FIX-2021005 / ISS-MYBNCMPE-52312F：内嵌 SFZ+WAV 工程外部原文件改名后，
//! GUI 缺音源扫描与引擎装载必须优先使用工程内嵌快照，与 render 判定一致。

use std::collections::BTreeMap;
use std::sync::Arc;

use yeban_app::missing_sounds::{SamplerTrackSpec, collect_from_specs};
use yeban_app::sfz_load::{EmbeddedSfzSnapshot, EmbeddedSfzStatus, decode_embedded_sfz_plan};
use yeban_model::AssetHash;

const SFZ: &str = "<region> sample=good.wav lokey=60 hikey=60 pitch_keycenter=60\n";

fn tiny_wav() -> Vec<u8> {
    let frames = 8_u32;
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&44_100_u32.to_le_bytes());
    bytes.extend_from_slice(&(44_100_u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for index in 0..frames {
        let value = (index as i16 - 4) * 1000;
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn snapshot(full: bool) -> EmbeddedSfzSnapshot {
    let sfz = SFZ.as_bytes();
    let wav = tiny_wav();
    let sfz_hash = AssetHash::of_bytes(sfz);
    let wav_hash = AssetHash::of_bytes(&wav);
    let mut map = BTreeMap::new();
    map.insert("Kit/valid.sfz".to_owned(), sfz_hash.to_string());
    if full {
        map.insert("Kit/good.wav".to_owned(), wav_hash.to_string());
    }
    let mut assets: BTreeMap<AssetHash, Arc<Vec<u8>>> = BTreeMap::new();
    assets.insert(sfz_hash, Arc::new(sfz.to_vec()));
    assets.insert(wav_hash, Arc::new(wav));
    EmbeddedSfzSnapshot::from_project_and_assets(&map, |hash| assets.get(hash).cloned())
}

fn spec(embedded: Option<EmbeddedSfzSnapshot>) -> Vec<SamplerTrackSpec> {
    vec![SamplerTrackSpec {
        track_index: 0,
        track_name: "Keys".to_owned(),
        sampler_path: "Kit/valid.sfz".to_owned(),
        embedded,
    }]
}

#[test]
fn complete_embedded_snapshot_masks_renamed_external_files_and_decodes_engine_plan() {
    // 外部 valid.sfz / good.wav 都不存在（改名场景）；内嵌完整时不得报缺音源。
    let snap = snapshot(true);
    let temp = std::env::temp_dir().join("yeban_t2021005_no_such_external");
    let rows = collect_from_specs(&spec(Some(snap.clone())), Some(&temp));
    assert!(rows.is_empty(), "内嵌完整时外部改名不应报缺音源: {rows:?}");
    assert_eq!(
        snap.embedded_status("Kit/valid.sfz"),
        Some(EmbeddedSfzStatus::Complete)
    );

    let (plan, report) = decode_embedded_sfz_plan(&snap, "Kit/valid.sfz", 48_000.0, None)
        .expect("内嵌计划应装载成功");
    assert_eq!(report.decoded_samples, 1);
    assert_eq!(report.regions, 1);
    assert_eq!(plan.region_count(), 1);
}

#[test]
fn missing_embedded_sample_is_reported_loudly_and_never_falls_back_to_disk() {
    let snap = snapshot(false);
    let rows = collect_from_specs(&spec(Some(snap.clone())), None);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].missing_samples.len(), 1);
    assert_eq!(rows[0].missing_samples[0].display_name(), "good.wav");

    let err = decode_embedded_sfz_plan(&snap, "Kit/valid.sfz", 48_000.0, None)
        .expect_err("内嵌样本缺失必须响亮报错");
    assert!(err.to_string().contains("good.wav"), "{err}");
}

#[test]
fn embedded_snapshot_is_send_shareable_for_background_scan() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<EmbeddedSfzSnapshot>();
    let snap = snapshot(true);
    let rows = std::thread::spawn(move || collect_from_specs(&spec(Some(snap)), None))
        .join()
        .expect("background scan thread");
    assert!(rows.is_empty());
}
