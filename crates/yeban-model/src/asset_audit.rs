//! 未引用资产判定（2016847）：工程 / 历史引用与会话资产池的差集，单一定义。
//!
//! 打开时审计（`yeban-app`）、MCP 读数与清理、GUI 素材池读数与清理共用本模块，
//! 不得各自再写一套引用判定。`project.assets` 索引本身**不算**引用：索引有、
//! 工程与可解析历史都不引用的池字节即未引用资产。

use std::collections::{BTreeMap, BTreeSet};

use crate::commit::CommitGraph;
use crate::ids::AssetHash;
use crate::ops::Op;
use crate::project::{ClipContent, YebanProjectV1};

/// 一条未引用资产（池里有字节、工程与历史都不引用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreferencedAsset {
    /// CAS 哈希（池键）。
    pub hash: AssetHash,
    /// 索引里的原始路径（无索引条目时为 `None`）。
    pub name: Option<String>,
    /// 池中字节数。
    pub bytes: u64,
    /// `project.assets` 是否有索引条目（清理时决定是否发 `RemoveAsset`）。
    pub indexed: bool,
}

/// 收集工程与历史里所有**必须能从资产池取到字节**的引用（哈希 → 引用位置标签）。
#[must_use]
pub fn referenced_asset_hashes(
    project: &YebanProjectV1,
    history: Option<&CommitGraph>,
) -> BTreeMap<AssetHash, BTreeSet<String>> {
    let mut refs: BTreeMap<AssetHash, BTreeSet<String>> = BTreeMap::new();
    let mut add = |hash: &AssetHash, label: String| {
        refs.entry(hash.clone()).or_default().insert(label);
    };

    for (clip_id, clip) in &project.clip_pool {
        if let ClipContent::Audio { asset, .. } = &clip.content {
            add(asset, format!("clip:{clip_id}"));
        }
    }
    for (track_id, track) in &project.tracks {
        for (placement_id, placement) in &track.clips {
            let Some(clip) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            if let ClipContent::Audio { asset, .. } = &clip.content {
                add(
                    asset,
                    format!(
                        "track:{track_id}/placement:{placement_id}/clip:{}",
                        placement.clip_id
                    ),
                );
            }
        }
    }
    for (path, hash) in &project.embedded_samples {
        if let Ok(hash) = AssetHash::parse(hash.clone()) {
            add(&hash, format!("embedded_samples:{path}"));
        }
    }
    for (track_id, track) in &project.tracks {
        for device in &track.devices {
            if let Some(hash) = device
                .ir_asset
                .as_deref()
                .and_then(|raw| AssetHash::parse(raw).ok())
            {
                add(
                    &hash,
                    format!("track:{track_id}/device:{}/irAsset", device.id),
                );
            }
        }
    }

    if let Some(graph) = history {
        for (commit_id, commit) in &graph.commits {
            for (index, stamped) in commit.ops.iter().enumerate() {
                match &stamped.op {
                    Op::AddClip { clip } => {
                        if let ClipContent::Audio { asset, .. } = &clip.content {
                            add(asset, format!("history:{commit_id}/op{index}/AddClip"));
                        }
                    }
                    Op::SetClipAsset {
                        old_asset,
                        new_asset,
                        ..
                    } => {
                        add(
                            old_asset,
                            format!("history:{commit_id}/op{index}/SetClipAsset.old"),
                        );
                        add(
                            new_asset,
                            format!("history:{commit_id}/op{index}/SetClipAsset.new"),
                        );
                    }
                    Op::SetAsset { asset_hash, .. } => {
                        add(
                            asset_hash,
                            format!("history:{commit_id}/op{index}/SetAsset"),
                        );
                    }
                    Op::SetDeviceIrAsset {
                        old_ir_asset,
                        new_ir_asset,
                        ..
                    } => {
                        for (slot, value) in [("old", old_ir_asset), ("new", new_ir_asset)] {
                            if let Some(hash) =
                                value.as_deref().and_then(|raw| AssetHash::parse(raw).ok())
                            {
                                add(
                                    &hash,
                                    format!(
                                        "history:{commit_id}/op{index}/SetDeviceIrAsset.{slot}"
                                    ),
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    refs
}

/// 仅收集工程与历史引用的哈希集合（不构造诊断标签字符串，供未引用判定复用）。
fn referenced_asset_hash_set(
    project: &YebanProjectV1,
    history: Option<&CommitGraph>,
) -> BTreeSet<AssetHash> {
    let mut refs = BTreeSet::new();
    for clip in project.clip_pool.values() {
        if let ClipContent::Audio { asset, .. } = &clip.content {
            refs.insert(asset.clone());
        }
    }
    for hash in project.embedded_samples.values() {
        if let Ok(hash) = AssetHash::parse(hash.clone()) {
            refs.insert(hash);
        }
    }
    for track in project.tracks.values() {
        for device in &track.devices {
            if let Some(hash) = device
                .ir_asset
                .as_deref()
                .and_then(|raw| AssetHash::parse(raw).ok())
            {
                refs.insert(hash);
            }
        }
    }
    if let Some(graph) = history {
        for commit in graph.commits.values() {
            for stamped in &commit.ops {
                match &stamped.op {
                    Op::AddClip { clip } => {
                        if let ClipContent::Audio { asset, .. } = &clip.content {
                            refs.insert(asset.clone());
                        }
                    }
                    Op::SetClipAsset {
                        old_asset,
                        new_asset,
                        ..
                    } => {
                        refs.insert(old_asset.clone());
                        refs.insert(new_asset.clone());
                    }
                    Op::SetAsset { asset_hash, .. } => {
                        refs.insert(asset_hash.clone());
                    }
                    Op::SetDeviceIrAsset {
                        old_ir_asset,
                        new_ir_asset,
                        ..
                    } => {
                        for value in [old_ir_asset, new_ir_asset] {
                            if let Some(hash) =
                                value.as_deref().and_then(|raw| AssetHash::parse(raw).ok())
                            {
                                refs.insert(hash);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    refs
}

/// 未引用资产清单：池条目（哈希 + 字节数）中不被工程 / 历史引用的部分，按哈希升序。
#[must_use]
pub fn unreferenced_assets<'a>(
    project: &YebanProjectV1,
    history: Option<&CommitGraph>,
    pool: impl IntoIterator<Item = (&'a AssetHash, u64)>,
) -> Vec<UnreferencedAsset> {
    let pool: Vec<(&'a AssetHash, u64)> = pool.into_iter().collect();
    if pool.is_empty() {
        return Vec::new();
    }
    let refs = referenced_asset_hash_set(project, history);
    let mut out: Vec<UnreferencedAsset> = pool
        .into_iter()
        .filter(|(hash, _)| !refs.contains(*hash))
        .map(|(hash, bytes)| {
            let meta = project.assets.get(hash);
            UnreferencedAsset {
                hash: hash.clone(),
                name: meta.map(|meta| meta.original_path.clone()),
                bytes,
                indexed: meta.is_some(),
            }
        })
        .collect();
    out.sort_by(|left, right| left.hash.cmp(&right.hash));
    out.dedup_by(|left, right| left.hash == right.hash);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{AssetMetadata, ClipPoolEntry, MediaKind};

    fn hash(seed: u8) -> AssetHash {
        AssetHash::parse(format!("{seed:02x}").repeat(32)).expect("hash")
    }

    fn meta(hash: &AssetHash, name: &str, bytes: u64) -> AssetMetadata {
        AssetMetadata {
            hash: hash.clone(),
            original_path: name.to_owned(),
            byte_len: bytes,
            media_kind: MediaKind::Audio,
            license: String::new(),
            frames: None,
            sample_rate: None,
        }
    }

    #[test]
    fn unreferenced_excludes_clip_referenced_and_keeps_index_only() {
        let used = hash(1);
        let unused = hash(2);
        let unindexed = hash(3);
        let mut project = YebanProjectV1::default();
        project
            .assets
            .insert(used.clone(), meta(&used, "used.wav", 10));
        project
            .assets
            .insert(unused.clone(), meta(&unused, "unused.wav", 20));
        let clip_id = crate::ids::EntityId::new();
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "clip".to_owned(),
                content: ClipContent::Audio {
                    asset: used.clone(),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        let pool = [
            (used.clone(), 10),
            (unused.clone(), 20),
            (unindexed.clone(), 30),
        ];
        let out = unreferenced_assets(
            &project,
            None,
            pool.iter().map(|(hash, bytes)| (hash, *bytes)),
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].hash, unused);
        assert_eq!(out[0].name.as_deref(), Some("unused.wav"));
        assert_eq!(out[0].bytes, 20);
        assert!(out[0].indexed);
        assert_eq!(out[1].hash, unindexed);
        assert_eq!(out[1].name, None);
        assert!(!out[1].indexed);
    }
}
