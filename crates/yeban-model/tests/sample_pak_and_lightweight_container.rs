//! Integration tests for chunked CAS `SamplePak` (`YBPAK001`) archives and
//! `.yeban` container `ProjectStorageMode::Lightweight` factory-ref hydration.

use std::collections::BTreeMap;
use std::io::Cursor;

use yeban_model::container::{ContainerError, ContainerLimits, read_project_container};
use yeban_model::project::{AssetMetadata, MediaKind, YebanProjectV1};
use yeban_model::sample_pak::{SamplePakBuilder, SamplePakError, SamplePakReader};
use yeban_model::{
    AssetHash, ProjectStorageMode, resolve_lightweight_assets, write_project_container_with_mode,
};

#[test]
fn sample_pak_deduplicates_blobs_aligns_offsets_and_verifies_chunks() {
    let shared_audio = vec![0x5Au8; 3000];
    let unique_audio = vec![0xA5u8; 2500];

    let mut builder = SamplePakBuilder::new("factory-piano", "piano").with_chunk_size(2048);
    builder.add_sample("Grand_C4_v100.wav", shared_audio.clone());
    builder.add_sample("Grand_C4_v100_rr2.wav", shared_audio.clone());
    builder.add_sample("Grand_D4_v100.wav", unique_audio.clone());

    let (mut pak_bytes, built_index) = builder.build_bytes().expect("build sample pak");
    assert_eq!(built_index.entries.len(), 3);
    assert_eq!(
        built_index.unique_blobs, 2,
        "identical audio must be deduplicated"
    );
    assert!(built_index.chunks.len() >= 3);

    // Every blob offset must be 64-byte aligned for mmap-friendly access.
    for entry in built_index.entries.values() {
        assert_eq!(entry.offset % 64, 0, "blob offset must be 64-byte aligned");
    }

    let mut reader = SamplePakReader::open(Cursor::new(&pak_bytes)).expect("open sample pak");
    assert_eq!(reader.index().pack_id, "factory-piano");
    assert_eq!(reader.index().category, "piano");
    reader.verify_all_chunks().expect("all chunks valid");

    let by_path_1 = reader
        .read_by_path("Grand_C4_v100.wav")
        .expect("read shared path 1");
    let by_path_2 = reader
        .read_by_path("Grand_C4_v100_rr2.wav")
        .expect("read shared path 2");
    assert_eq!(by_path_1, shared_audio);
    assert_eq!(by_path_2, shared_audio);

    let shared_hash = AssetHash::of_bytes(&shared_audio);
    assert_eq!(
        reader.read_by_hash(&shared_hash).expect("read by hash"),
        shared_audio
    );

    // HTTP Range plan covers the payload with valid inclusive headers.
    let plan = reader.http_range_plan();
    assert_eq!(plan.len(), built_index.chunks.len());
    assert!(plan[0].range_header().starts_with("bytes=32-"));

    // Flip 1 bit in the first payload blob -> both chunk verification and read_by_path must fail.
    let first_offset = built_index.entries["Grand_C4_v100.wav"].offset as usize;
    pak_bytes[first_offset] ^= 0x01;
    let mut corrupted =
        SamplePakReader::open(Cursor::new(&pak_bytes)).expect("index still readable");
    assert!(matches!(
        corrupted.read_by_path("Grand_C4_v100.wav"),
        Err(SamplePakError::HashMismatch { .. })
    ));
    assert!(matches!(
        corrupted.verify_all_chunks(),
        Err(SamplePakError::HashMismatch { .. })
    ));
}

#[test]
fn lightweight_project_mode_omits_factory_bytes_and_hydrates_from_sample_pak() {
    let factory_bytes = vec![0x33u8; 64 * 1024];
    let user_slice_bytes = vec![0x77u8; 1024];
    let factory_hash = AssetHash::of_bytes(&factory_bytes);
    let user_hash = AssetHash::of_bytes(&user_slice_bytes);

    // Pack the factory sample into a read-only .ybpak archive.
    let mut pak_builder = SamplePakBuilder::new("factory-piano", "piano");
    pak_builder.add_sample("Grand_C4.wav", factory_bytes.clone());
    let (pak_bytes, _) = pak_builder.build_bytes().expect("build factory pak");

    let mut project = YebanProjectV1::default();
    project.assets.insert(
        factory_hash.clone(),
        AssetMetadata {
            hash: factory_hash.clone(),
            original_path: AssetMetadata::format_factory_ref("factory-piano", "Grand_C4.wav"),
            byte_len: factory_bytes.len() as u64,
            media_kind: MediaKind::Audio,
            license: "CC0-1.0".to_owned(),
            frames: Some(16_384),
            sample_rate: Some(48_000),
        },
    );
    project.assets.insert(
        user_hash.clone(),
        AssetMetadata {
            hash: user_hash.clone(),
            original_path: "slices/vocal_chop_01.wav".to_owned(),
            byte_len: user_slice_bytes.len() as u64,
            media_kind: MediaKind::Audio,
            license: "user".to_owned(),
            frames: Some(256),
            sample_rate: Some(48_000),
        },
    );

    let mut all_assets = BTreeMap::new();
    all_assets.insert(factory_hash.clone(), factory_bytes.clone());
    all_assets.insert(user_hash.clone(), user_slice_bytes.clone());

    let full_zip =
        write_project_container_with_mode(&project, b"", &all_assets, ProjectStorageMode::Full)
            .expect("write full container");
    let light_zip = write_project_container_with_mode(
        &project,
        b"",
        &all_assets,
        ProjectStorageMode::Lightweight,
    )
    .expect("write lightweight container");

    assert!(
        light_zip.len() < full_zip.len(),
        "lightweight container ({}) must be smaller than full container ({})",
        light_zip.len(),
        full_zip.len()
    );

    // Read lightweight archive back: user slice is embedded, factory sample is omitted.
    let loaded =
        read_project_container(&light_zip, &ContainerLimits::default()).expect("read light zip");
    let embedded: BTreeMap<AssetHash, Vec<u8>> = loaded.assets.into_iter().collect();
    assert!(embedded.contains_key(&user_hash));
    assert!(!embedded.contains_key(&factory_hash));

    // Hydrate omitted factory assets from SamplePakReader with SHA-256 verification.
    let mut pak_reader = SamplePakReader::open(Cursor::new(&pak_bytes)).expect("open pak");
    let hydrated = resolve_lightweight_assets(&loaded.project, &embedded, |pack_id, rel| {
        if pack_id != pak_reader.index().pack_id {
            return Err(format!("unknown pack {pack_id}"));
        }
        pak_reader.read_by_path(rel).map_err(|e| e.to_string())
    })
    .expect("hydrate lightweight assets");

    assert_eq!(hydrated.get(&factory_hash), Some(&factory_bytes));
    assert_eq!(hydrated.get(&user_hash), Some(&user_slice_bytes));

    // Tampered factory resolver data must fail with AssetHashMismatch.
    let bad = resolve_lightweight_assets(&loaded.project, &embedded, |_pack, _rel| {
        Ok(vec![0xFFu8; 64 * 1024])
    });
    assert!(matches!(bad, Err(ContainerError::AssetHashMismatch { .. })));
}
