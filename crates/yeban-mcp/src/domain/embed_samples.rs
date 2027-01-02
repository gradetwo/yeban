//! 保存侧内嵌收集：把谱子**逐音实际触发**的样本 ＋ SFZ 定义文本收进会话 CAS 池。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use yeban_model::container::ContainerLimits;
use yeban_model::{AssetHash, YebanProjectV1};

use super::error::Fault;
use super::sample_roots::{library_root, repo_root};
use super::sfz::{DemandLoadFilter, SampleKeyScan, resolve_sample_path, sample_keys};

/// 保存一次的内嵌产物：新的 `embedded_samples` 表 ＋ 要加进会话 CAS 池的资产
#[derive(Debug, Default)]
pub struct EmbeddedCollection {
    /// 新的 `embedded_samples` 表（渲染根相对解析路径 → SHA-256 小写十六进制）。
    pub map: BTreeMap<String, String>,
    /// 本次新收进池的资产（哈希 → 字节；SFZ 文本 ＋ 触发样本；CAS 按内容去重）。
    pub added: BTreeMap<AssetHash, Vec<u8>>,
    /// 旧表里新表不再引用、且不在工程 `assets` 里的哈希（调用方从池里删）。
    pub pruned: Vec<AssetHash>,
    /// 本次**没找到**的样本项（T-FIX-48：不再让一个缺失样本拒存整个工程，
    pub missing: Vec<MissingSample>,
    /// T-FIX-2020926：SFZ 解析告警（缺失 `#include` 等），保存/预检不得静默。
    pub warnings: Vec<serde_json::Value>,
}

/// 一条缺失样本的登记（轨道 ＋ 绑定 ＋ 具体样本键）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingSample {
    /// 绑定这个采样器的轨道身份（规范文本）。
    pub track_id: String,
    /// 轨道上记录的采样器路径（工程里的绑定原样）。
    pub binding: String,
    /// 缺失的样本键（`None` = SFZ 定义文件本身缺失）。
    pub sample: Option<String>,
    /// 机器可读原因：`sfz_missing` / `sfz_unparseable` / `sample_missing` / `ir_missing`。
    pub reason: &'static str,
    /// 人读细节（原错误文本）。
    pub detail: String,
}

fn cached_disk_asset_hash(path: &Path) -> Option<AssetHash> {
    type Key = (PathBuf, u64, u128);
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<Key, AssetHash>>> =
        std::sync::OnceLock::new();
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let key = (path.to_path_buf(), meta.len(), mtime);
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some(hit.clone());
    }
    None
}

fn store_disk_asset_hash(path: &Path, hash: &AssetHash) {
    type Key = (PathBuf, u64, u128);
    const MAX_ENTRIES: usize = 4096;
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<Key, AssetHash>>> =
        std::sync::OnceLock::new();
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if !meta.is_file() {
        return;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let key = (path.to_path_buf(), meta.len(), mtime);
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_ENTRIES && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(key, hash.clone());
    }
}

fn resolve_external_ir_path(spec: &str, base_dir: Option<&Path>) -> Option<PathBuf> {
    if spec.is_empty() || spec.starts_with("ir:") || spec.contains('\0') {
        return None;
    }
    let raw_path = Path::new(spec);
    if raw_path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let candidate = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else if let Some(dir) = base_dir {
        dir.join(raw_path)
    } else {
        raw_path.to_path_buf()
    };
    candidate.is_file().then_some(candidate)
}

/// T-FIX-2020753：绑定文件存在但不可解析（坏 SFZ / 非 `.sfz` / 非 UTF-8 /
/// 保存后被外部改坏）时，**不拒存整个工程** —— 与缺失文件同口径登记
/// `sfz_unparseable` 披露、绑定路径原样留在工程里，无关编辑照常落盘。
/// 若工程里已有旧内嵌副本，保留其映射不剪枝（外部改坏不连带丢内嵌件）。
#[allow(clippy::too_many_arguments)]
fn push_broken_binding(
    missing: &mut Vec<MissingSample>,
    map: &mut BTreeMap<String, String>,
    project: &YebanProjectV1,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
    track_id: yeban_model::EntityId,
    binding: &str,
    detail: String,
) {
    if let Some(hash_text) = project.embedded_samples.get(binding)
        && AssetHash::parse(hash_text).is_ok_and(|hash| assets.contains_key(&hash))
    {
        map.insert(binding.to_owned(), hash_text.clone());
    }
    missing.push(MissingSample {
        track_id: track_id.to_canonical_string(),
        binding: binding.to_owned(),
        sample: None,
        reason: "sfz_unparseable",
        detail,
    });
}

/// 对一份工程做保存侧内嵌收集（⛔ 不写盘、不改工程 —— 只算出产物，调用方安装）。
pub fn collect(
    project: &YebanProjectV1,
    project_path: &Path,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> Result<EmbeddedCollection, Fault> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut missing: Vec<MissingSample> = Vec::new();
    let mut warnings: Vec<serde_json::Value> = Vec::new();
    let mut added: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
    for (track_id, track) in &project.tracks {
        let Some(binding) = track.sampler.as_ref().map(|sampler| sampler.path.as_str()) else {
            continue;
        };
        let (text, disk_path) = match super::render::resolve_sampler_path(binding, project_path) {
            Ok(disk) => {
                if !disk
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("sfz"))
                {
                    push_broken_binding(
                        &mut missing,
                        &mut map,
                        project,
                        assets,
                        *track_id,
                        binding,
                        format!(
                            "绑定的采样器文件不是 .sfz 文件，未内嵌: `{}`",
                            disk.display()
                        ),
                    );
                    continue;
                }
                let bytes = match super::store::read_bounded(&disk, 16 * 1024 * 1024, binding) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        missing.push(MissingSample {
                            track_id: track_id.to_canonical_string(),
                            binding: binding.to_owned(),
                            sample: None,
                            reason: "sfz_missing",
                            detail: format!("读采样器定义文件失败: {error:?}"),
                        });
                        continue;
                    }
                };
                let text = match String::from_utf8(bytes) {
                    Ok(text) => text,
                    Err(error) => {
                        push_broken_binding(
                            &mut missing,
                            &mut map,
                            project,
                            assets,
                            *track_id,
                            binding,
                            format!("采样器定义文件不是合法 UTF-8，未内嵌: {error}"),
                        );
                        continue;
                    }
                };
                (text, Some(disk))
            }
            Err(_) => {
                let Some(bytes) = embedded_bytes(project, assets, binding) else {
                    missing.push(MissingSample {
                        track_id: track_id.to_canonical_string(),
                        binding: binding.to_owned(),
                        sample: None,
                        reason: "sfz_missing",
                        detail: "磁盘上找不到采样器定义文件，工程里也没有内嵌副本".to_owned(),
                    });
                    continue;
                };
                let text = match String::from_utf8(bytes) {
                    Ok(text) => text,
                    Err(error) => {
                        push_broken_binding(
                            &mut missing,
                            &mut map,
                            project,
                            assets,
                            *track_id,
                            binding,
                            format!("内嵌采样器定义文件不是合法 UTF-8: {error}"),
                        );
                        continue;
                    }
                };
                (text, None)
            }
        };
        let filter = DemandLoadFilter::from_project_track(project, *track_id);
        let octave_shift = track
            .sampler
            .as_ref()
            .and_then(yeban_model::SamplerBinding::effective_octave_override)
            .unwrap_or(0);
        let scan = match sample_keys(&text, disk_path.as_deref(), binding, &filter, octave_shift) {
            Ok(scan) => scan,
            Err(fault) => {
                let detail = match &fault {
                    Fault::Domain { message, .. } => message.clone(),
                    Fault::Impl { error } => format!("{error:?}"),
                };
                push_broken_binding(
                    &mut missing,
                    &mut map,
                    project,
                    assets,
                    *track_id,
                    binding,
                    format!("采样器定义文件不可解析，未内嵌: {detail}"),
                );
                continue;
            }
        };
        let SampleKeyScan {
            keys,
            include_warnings,
        } = scan;
        for display in include_warnings {
            warnings.push(serde_json::json!({
                "code": "sfzParserWarning",
                "severity": "warning",
                "blocking": false,
                "kind": "samplerBinding",
                "trackId": track_id.to_canonical_string(),
                "binding": binding,
                "count": 1,
                "display": display,
                "detail": display,
                "message": format!("采样器绑定 `{binding}` 的 SFZ 含被跳过的 #include：{display}"),
                "hint": "缺失的 #include 片段区域未参与保存/预检；补齐被包含文件后重新保存，或先恢复完整 SFZ 再归档。",
            }));
        }
        let Some((triggered, declared)) = keys else {
            continue;
        };
        let sfz_hash = AssetHash::of_bytes(text.as_bytes());
        map.insert(binding.to_owned(), sfz_hash.as_str().to_owned());
        if !assets.contains_key(&sfz_hash) {
            added.insert(sfz_hash, text.as_bytes().to_vec());
        }
        for (raw, key) in &triggered {
            let Some(bytes) = resolve_sample_bytes(
                project_path,
                disk_path.as_deref(),
                raw,
                key,
                project,
                assets,
            ) else {
                missing.push(MissingSample {
                    track_id: track_id.to_canonical_string(),
                    binding: binding.to_owned(),
                    sample: Some(key.clone()),
                    reason: "sample_missing",
                    detail: format!("谱子触发的样本找不到: `{raw}`"),
                });
                continue;
            };
            let hash = AssetHash::of_bytes(&bytes);
            map.insert(key.clone(), hash.as_str().to_owned());
            if !assets.contains_key(&hash) {
                added.insert(hash, bytes);
            }
        }
        // T-FIX-2020567：声明全集里未被当前谱子触发、且根本不可得的样本
        // 同样登记缺失（只披露、不内嵌）：保存 missingSamples 与重开
        // preflight 不得把部分缺层当完整归档假 ok。文件在、只是未触发的
        // 不登记（demand-load 剪枝口径不变）。
        for (raw, key) in &declared {
            if triggered.contains(&(raw.clone(), key.clone())) || map.contains_key(key) {
                continue;
            }
            if sample_available(
                project_path,
                disk_path.as_deref(),
                raw,
                key,
                project,
                assets,
            ) {
                continue;
            }
            missing.push(MissingSample {
                track_id: track_id.to_canonical_string(),
                binding: binding.to_owned(),
                sample: Some(key.clone()),
                reason: "sample_missing",
                detail: format!("SFZ 声明的样本找不到（未被当前谱子触发，未内嵌）: `{raw}`"),
            });
        }
    }
    // REQ-02: 卷积混响外置 IR 文件（.wav/.aif/.aiff，<= 16 MiB）随工程内嵌至 CAS
    let project_dir = project_path.parent();
    for (track_id, track) in &project.tracks {
        for device in &track.devices {
            let Some(spec) = device.ir_asset.as_deref().map(str::trim) else {
                continue;
            };
            if spec.is_empty() || AssetHash::parse(spec).is_ok() {
                continue;
            }
            if !looks_like_external_ir_path(spec) {
                continue;
            }
            if let Some(ir_path) = resolve_external_ir_path(spec, project_dir)
                && let Some(cached_hash) = cached_disk_asset_hash(&ir_path)
                && assets.contains_key(&cached_hash)
            {
                map.insert(spec.to_owned(), cached_hash.as_str().to_owned());
                continue;
            }
            if let Some(bytes) = yeban_render::inserts::resolve_external_ir_bytes(spec, project_dir)
                && u64::try_from(bytes.len()).unwrap_or(u64::MAX) <= 16 * 1024 * 1024
            {
                let hash = AssetHash::of_bytes(&bytes);
                if let Some(ir_path) = resolve_external_ir_path(spec, project_dir) {
                    store_disk_asset_hash(&ir_path, &hash);
                }
                map.insert(spec.to_owned(), hash.as_str().to_owned());
                if !assets.contains_key(&hash) {
                    added.insert(hash, bytes);
                }
                continue;
            }
            if let Some(bytes) = embedded_bytes(project, assets, spec) {
                let hash = AssetHash::of_bytes(&bytes);
                map.insert(spec.to_owned(), hash.as_str().to_owned());
                if !assets.contains_key(&hash) {
                    added.insert(hash, bytes);
                }
                continue;
            }
            missing.push(MissingSample {
                track_id: track_id.to_canonical_string(),
                binding: device.name.clone(),
                sample: Some(spec.to_owned()),
                reason: "ir_missing",
                detail: format!("卷积混响外置 IR 文件找不到且工程中无内嵌副本: `{spec}`"),
            });
        }
    }
    let new_hashes: BTreeSet<&str> = map.values().map(String::as_str).collect();
    let pruned: Vec<AssetHash> = project
        .embedded_samples
        .values()
        .filter_map(|hash_text| AssetHash::parse(hash_text).ok())
        .filter(|hash| !new_hashes.contains(hash.as_str()) && !project.assets.contains_key(hash))
        .collect();
    Ok(EmbeddedCollection {
        map,
        added,
        pruned,
        missing,
        warnings,
    })
}

/// 保存前容器上限预检。
pub fn check_container_limits_borrowed(
    json_len: usize,
    history_len: usize,
    proposals_len: usize,
    assets: &[(&AssetHash, &[u8])],
    limits: &ContainerLimits,
) -> Result<(), Fault> {
    for &(hash, bytes) in assets {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if len > limits.max_entry_bytes {
            return Err(Fault::io_msg(format!(
                "内嵌资产 `assets/{hash}` 有 {len} 字节，超过单条目上限 {} 字节（容器上限；保存被拒绝，⛔ 不截断）",
                limits.max_entry_bytes
            )));
        }
    }
    let proposals_len_u64 = u64::try_from(proposals_len).unwrap_or(u64::MAX);
    if proposals_len_u64 > limits.max_entry_bytes {
        return Err(Fault::io_msg(format!(
            "未合并提案段 `proposals.json` 有 {proposals_len_u64} 字节，超过单条目上限 {} 字节（容器上限；保存被拒绝，⛔ 不截断）",
            limits.max_entry_bytes
        )));
    }
    let total = u64::try_from(json_len)
        .unwrap_or(u64::MAX)
        .saturating_add(u64::try_from(history_len).unwrap_or(u64::MAX))
        .saturating_add(proposals_len_u64)
        .saturating_add(
            assets
                .iter()
                .map(|(_, bytes)| u64::try_from(bytes.len()).unwrap_or(u64::MAX))
                .sum::<u64>(),
        );
    if total > limits.max_total_bytes {
        return Err(Fault::io_msg(format!(
            "容器总字节数 {total} 超过上限 {} 字节（project.json {json_len} 字节 ＋ history.dag {history_len} 字节 ＋ proposals.json {proposals_len} 字节 ＋ {count} 条资产；保存被拒绝，⛔ 不截断）",
            limits.max_total_bytes,
            count = assets.len(),
        )));
    }
    let entries = 2usize
        .saturating_add(usize::from(proposals_len > 0))
        .saturating_add(assets.len());
    if entries > limits.max_entries {
        return Err(Fault::io_msg(format!(
            "容器条目数 {entries} 超过上限 {}（project.json ＋ history.dag ＋ proposals.json（若有）＋ {} 条资产；保存被拒绝，⛔ 不截断）",
            limits.max_entries,
            assets.len(),
        )));
    }
    Ok(())
}

/// 容器体积上限检查（拥有 `BTreeMap` 资产集合的兼容入口）。
pub fn check_container_limits(
    json_len: usize,
    history_len: usize,
    proposals_len: usize,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
    limits: &ContainerLimits,
) -> Result<(), Fault> {
    for (hash, bytes) in assets {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if len > limits.max_entry_bytes {
            return Err(Fault::io_msg(format!(
                "内嵌资产 `assets/{hash}` 有 {len} 字节，超过单条目上限 {} 字节（容器上限；保存被拒绝，⛔ 不截断）",
                limits.max_entry_bytes
            )));
        }
    }
    let proposals_len_u64 = u64::try_from(proposals_len).unwrap_or(u64::MAX);
    if proposals_len_u64 > limits.max_entry_bytes {
        return Err(Fault::io_msg(format!(
            "未合并提案段 `proposals.json` 有 {proposals_len_u64} 字节，超过单条目上限 {} 字节（容器上限；保存被拒绝，⛔ 不截断）",
            limits.max_entry_bytes
        )));
    }
    let total = u64::try_from(json_len)
        .unwrap_or(u64::MAX)
        .saturating_add(u64::try_from(history_len).unwrap_or(u64::MAX))
        .saturating_add(proposals_len_u64)
        .saturating_add(
            assets
                .values()
                .map(|bytes| u64::try_from(bytes.len()).unwrap_or(u64::MAX))
                .sum::<u64>(),
        );
    if total > limits.max_total_bytes {
        return Err(Fault::io_msg(format!(
            "容器总字节数 {total} 超过上限 {} 字节（project.json {json_len} 字节 ＋ history.dag {history_len} 字节 ＋ proposals.json {proposals_len} 字节 ＋ {count} 条资产；保存被拒绝，⛔ 不截断）",
            limits.max_total_bytes,
            count = assets.len(),
        )));
    }
    let entries = 2usize
        .saturating_add(usize::from(proposals_len > 0))
        .saturating_add(assets.len());
    if entries > limits.max_entries {
        return Err(Fault::io_msg(format!(
            "容器条目数 {entries} 超过上限 {}（project.json ＋ history.dag ＋ proposals.json（若有）＋ {} 条资产；保存被拒绝，⛔ 不截断）",
            limits.max_entries,
            assets.len(),
        )));
    }
    Ok(())
}

/// 工程旧映射表里 `binding` 指的资产字节（哈希非法 / 资产不在池里 ⇒ `None`）。
fn embedded_bytes(
    project: &YebanProjectV1,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
    binding: &str,
) -> Option<Vec<u8>> {
    let hash_text = project.embedded_samples.get(binding)?;
    let hash = AssetHash::parse(hash_text).ok()?;
    assets.get(&hash).cloned()
}

/// 一份触发样本的字节：盘上优先（与渲染同一条解析），旧表复用次之，皆无 ⇒ `None`
#[allow(clippy::too_many_arguments)]
fn resolve_sample_bytes(
    project_path: &Path,
    disk_sfz_path: Option<&Path>,
    raw: &str,
    key: &str,
    project: &YebanProjectV1,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> Option<Vec<u8>> {
    if let Some(disk) = disk_sfz_path {
        let candidate = match resolve_sample_path(disk, raw) {
            Ok(candidate) => candidate,
            Err(_) => return None,
        };
        if candidate.is_file()
            && let Ok(bytes) = super::store::read_bounded(&candidate, 512 * 1024 * 1024, key)
        {
            return Some(bytes);
        }
    } else if let Some(candidate) = resolve_key_disk(key, project_path)
        && let Ok(bytes) = super::store::read_bounded(&candidate, 512 * 1024 * 1024, key)
    {
        return Some(bytes);
    }
    let hash_text = project.embedded_samples.get(key)?;
    let hash = AssetHash::parse(hash_text).ok()?;
    assets.get(&hash).cloned()
}

/// 一份声明样本现在可不可得（只探存在、不读字节）：与
/// [`resolve_sample_bytes`] 同一条解析顺序，旧表复用同样算可得。
fn sample_available(
    project_path: &Path,
    disk_sfz_path: Option<&Path>,
    raw: &str,
    key: &str,
    project: &YebanProjectV1,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> bool {
    if let Some(disk) = disk_sfz_path {
        if let Ok(candidate) = resolve_sample_path(disk, raw)
            && candidate.is_file()
        {
            return true;
        }
    } else if resolve_key_disk(key, project_path).is_some() {
        return true;
    }
    project
        .embedded_samples
        .get(key)
        .and_then(|hash_text| AssetHash::parse(hash_text).ok())
        .is_some_and(|hash| assets.contains_key(&hash))
}

/// 键（渲染根相对路径）的四档磁盘候选 —— 与 `resolve_sampler_path` 同一条顺序
fn resolve_key_disk(key: &str, project_path: &Path) -> Option<PathBuf> {
    let candidate = Path::new(key);
    let mut tried: Vec<PathBuf> = Vec::new();
    if candidate.is_absolute() {
        tried.push(candidate.to_path_buf());
    } else {
        if let Some(dir) = project_path.parent() {
            tried.push(dir.join(candidate));
        }
        let library_relative = candidate
            .strip_prefix("assets/samples")
            .unwrap_or(candidate);
        tried.push(library_root().join(library_relative));
        tried.push(repo_root().join(candidate));
        tried.push(candidate.to_path_buf());
    }
    tried.into_iter().find(|path| path.is_file())
}

/// 判断 `ir_asset` 字段是否指向外置音频文件路径（而非内建预设名或 CAS 哈希）。
#[must_use]
pub fn looks_like_external_ir_path(spec: &str) -> bool {
    let lower = spec.to_ascii_lowercase();
    lower.ends_with(".wav")
        || lower.ends_with(".aif")
        || lower.ends_with(".aiff")
        || spec.contains('/')
        || spec.contains('\\')
}

/// REQ-02 / REQ-09: 工程级资产预检（音频片段、SFZ 采样、外置 IR），返回结构化 JSON。
#[must_use]
pub fn preflight_assets(
    project: &YebanProjectV1,
    project_path: &Path,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> serde_json::Value {
    let mut missing: Vec<serde_json::Value> = Vec::new();
    let mut embedded: Vec<serde_json::Value> = Vec::new();
    let mut external: Vec<serde_json::Value> = Vec::new();
    let mut warnings: Vec<serde_json::Value> = Vec::new();

    // 1. Audio clip CAS assets
    for hash in super::store::missing_audio_assets(project, assets) {
        missing.push(serde_json::json!({
            "kind": "audioAsset",
            "asset": hash.as_str(),
            "reason": "audio_asset_missing",
            "message": "音频片段引用了不在容器资产池里的 CAS 资产",
        }));
    }

    // 2. SFZ samplers & triggered samples
    if let Ok(collection) = collect(project, project_path, assets) {
        warnings.extend(collection.warnings.iter().cloned());
        for (key, hash_hex) in &collection.map {
            if project.embedded_samples.contains_key(key) {
                embedded.push(serde_json::json!({
                    "kind": if looks_like_external_ir_path(key) { "ir" } else { "sample" },
                    "key": key,
                    "sha256": hash_hex,
                }));
            } else {
                external.push(serde_json::json!({
                    "kind": if looks_like_external_ir_path(key) { "ir" } else { "sample" },
                    "key": key,
                    "sha256": hash_hex,
                }));
            }
        }
        for item in collection.missing {
            let kind = if item.reason == "ir_missing" {
                "ir"
            } else if item.reason == "sfz_missing" || item.reason == "sfz_unparseable" {
                "sfz"
            } else {
                "sample"
            };
            missing.push(serde_json::json!({
                "kind": kind,
                "trackId": item.track_id,
                "binding": item.binding,
                "sample": item.sample,
                "reason": item.reason,
                "detail": item.detail,
            }));
            if item.reason == "ir_missing" {
                warnings.push(serde_json::json!({
                    "code": "irFallbackSynthesized",
                    "trackId": item.track_id,
                    "device": item.binding,
                    "irAsset": item.sample,
                    "message": item.detail,
                }));
            }
        }
    }

    let ok = missing.is_empty();
    serde_json::json!({
        "ok": ok,
        "missing": missing,
        "embedded": embedded,
        "external": external,
        "warnings": warnings,
        "summary": {
            "missingCount": missing.len(),
            "embeddedCount": embedded.len(),
            "externalCount": external.len(),
            "warningCount": warnings.len(),
        },
    })
}
