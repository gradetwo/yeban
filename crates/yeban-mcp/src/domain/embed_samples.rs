//! 保存侧内嵌收集：把谱子**逐音实际触发**的样本 ＋ SFZ 定义文本收进会话 CAS 池。
//!
//! ## 口径（与渲染侧同一条，⛔ 不另写一套匹配）
//!
//! * 触发集 = [`crate::domain::sfz::triggered_sample_keys`]：`DemandLoadFilter`
//!   逐音算 ＋ `wants` 逐区域判定（力度缺省值、新音符缺省 `DEFAULT_VELOCITY = 100`、
//!   键位切换、CC 门控全部与渲染的按需装载同一口径；CC 触发的区域不在本次范围）。
//! * 映射表键 = [`crate::domain::sfz::embedded_sample_key`]（绑定目录 + `sample=`
//!   原串，词法折叠）；SFZ 本身的键 = 绑定路径原样。
//! * SFZ 文本逐字节原样进 CAS（⛔ 不重写 `sample=` 行）；`sample=*silence` 不是
//!   文件、⛔ 不进集；含 `#include` 的 SFZ 整轨跳过（展开后的片段无法用单文件键索引）。
//!
//! ## 字节来源（盘上优先，已内嵌复用，缺了记 missing）
//!
//! * SFZ：`resolve_sampler_path`（工程目录 ⇒ 库根 ⇒ 仓库根 ⇒ cwd）找到 ⇒ 读盘；
//!   找不到 ⇒ 工程旧映射表里的副本（跨机重存时 SFZ 已不在盘上）；两者皆无 ⇒
//!   登记 [`MissingSample`]（`reason = "sfz_missing"`），跳过该轨继续存，不拒存。
//! * 样本：磁盘 SFZ 腿 ⇒ `resolve_sample_path`（SFZ 所在目录 ＋ `sample=` 原串，
//!   与渲染同一条）；已内嵌 SFZ 腿 ⇒ 键的四档候选（与 `resolve_sampler_path`
//!   同一条顺序，见 [`resolve_key_disk`]）；盘上找不到 ⇒ 旧映射表复用；皆无 ⇒
//!   登记 [`MissingSample`]（`reason = "sample_missing"`），不拒存。
//! * 真正会 [`Fault`] 的只有读到的 SFZ 不是合法 UTF-8、触发集解析失败等
//!   不可解析错误；缺文件只进 `missing`，由保存回执统一点名。
//!
//! ## 剪枝
//!
//! 新表是一次性重建的（不是在旧表上增量改）：旧表里**新表不再引用**的哈希、且
//! 不在工程 `assets`（音频片段）里的，进 `pruned` —— 调用方据此从会话池里删，
//! 但**绝不**删 `project.assets` 引用的（那是音频片段的资产，不是采样）。
//! 池里旧表/新表/`assets` 三者都不认识的孤儿资产一律不动（⛔ 不猜）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use yeban_model::container::ContainerLimits;
use yeban_model::{AssetHash, YebanProjectV1};

use super::error::Fault;
use super::sample_roots::{library_root, repo_root};
use super::sfz::{DemandLoadFilter, resolve_sample_path, triggered_sample_keys};

/// 保存一次的内嵌产物：新的 `embedded_samples` 表 ＋ 要加进会话 CAS 池的资产
/// ＋ 旧的内嵌资产里本次不再被引用的哈希（调用方据此剪枝）。
#[derive(Debug, Default)]
pub struct EmbeddedCollection {
    /// 新的 `embedded_samples` 表（渲染根相对解析路径 → SHA-256 小写十六进制）。
    pub map: BTreeMap<String, String>,
    /// 本次新收进池的资产（哈希 → 字节；SFZ 文本 ＋ 触发样本；CAS 按内容去重）。
    pub added: BTreeMap<AssetHash, Vec<u8>>,
    /// 旧表里新表不再引用、且不在工程 `assets` 里的哈希（调用方从池里删）。
    pub pruned: Vec<AssetHash>,
    /// 本次**没找到**的样本项（T-FIX-48：不再让一个缺失样本拒存整个工程，
    /// 改为记在这里随保存回执响亮报告）。
    pub missing: Vec<MissingSample>,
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
    /// 机器可读原因：`sfz_missing` / `sample_missing`。
    pub reason: &'static str,
    /// 人读细节（原错误文本）。
    pub detail: String,
}

/// 对一份工程做保存侧内嵌收集（⛔ 不写盘、不改工程 —— 只算出产物，调用方安装）。
///
/// 逐轨（`tracks` 的 BTreeMap 顺序）处理带 `sampler` 绑定的轨；无绑定、触发集为空
/// 的轨照常处理（SFZ 文本仍进表 —— 渲染侧凭它走内嵌腿，而不是回落磁盘）。
///
/// # Errors
///
/// SFZ 文本不是合法 UTF-8 / 触发集解析失败等不可解析错误 ⇒ [`Fault`]
/// （`samplerUnreadable`，含绑定路径）；SFZ 文件或触发样本缺失 ⇒ 只登记到
/// [`EmbeddedCollection::missing`]，保存仍成功（T-FIX-48 口径）。
pub fn collect(
    project: &YebanProjectV1,
    project_path: &Path,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> Result<EmbeddedCollection, Fault> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut missing: Vec<MissingSample> = Vec::new();
    let mut added: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
    for (track_id, track) in &project.tracks {
        let Some(binding) = track.sampler.as_ref().map(|sampler| sampler.path.as_str()) else {
            continue;
        };
        // ① SFZ 文本：盘上优先，否则已内嵌复用，否则记 missing 跳过该轨继续存。
        let (text, disk_path) = match super::render::resolve_sampler_path(binding, project_path) {
            Ok(disk) => {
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
                let text = String::from_utf8(bytes).map_err(|error| {
                    sampler_unreadable(binding, format!("采样器定义文件不是合法 UTF-8: {error}"))
                })?;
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
                let text = String::from_utf8(bytes).map_err(|error| {
                    sampler_unreadable(
                        binding,
                        format!("内嵌采样器定义文件不是合法 UTF-8: {error}"),
                    )
                })?;
                (text, None)
            }
        };
        // ② 逐音触发集；含 `#include` ⇒ 整轨跳过（SFZ 条目也不写 —— 渲染侧
        // 凭"绑定在表里"走内嵌腿，而内嵌腿装不了含 include 的 SFZ；写了表反而会
        // 把本可回落磁盘的渲染改成响亮失败。旧条目由集差剪枝）。
        let filter = DemandLoadFilter::from_project_track(project, *track_id);
        let Some(triggered) = triggered_sample_keys(&text, disk_path.as_deref(), binding, &filter)?
        else {
            continue;
        };
        // ③ SFZ 文本本身进表（键 = 绑定原样）＋ 进池。
        let sfz_hash = AssetHash::of_bytes(text.as_bytes());
        map.insert(binding.to_owned(), sfz_hash.as_str().to_owned());
        added.insert(sfz_hash, text.as_bytes().to_vec());
        for (raw, key) in triggered {
            let Some(bytes) = resolve_sample_bytes(
                project_path,
                disk_path.as_deref(),
                &raw,
                &key,
                project,
                assets,
            ) else {
                missing.push(MissingSample {
                    track_id: track_id.to_canonical_string(),
                    binding: binding.to_owned(),
                    sample: Some(key),
                    reason: "sample_missing",
                    detail: format!("谱子触发的样本找不到: `{raw}`"),
                });
                continue;
            };
            let hash = AssetHash::of_bytes(&bytes);
            map.insert(key, hash.as_str().to_owned());
            added.insert(hash, bytes);
        }
    }
    // ④ 剪枝：旧表里新表不再引用、且不在工程 `assets` 里的哈希。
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
    })
}

/// 保存前容器上限预检。
///
/// 写容器路径本身**不**执行单条目 / 总体积 / 条目数这三道上限（读侧才查，
/// 见 `yeban-model` 的 `ContainerLimits`）—— 因此保存侧必须在这里先算、
/// 响亮失败，⛔ 不静默截断。`max_ratio` 是读侧的解压炸弹判据，保存写 `stored`
/// 条目不压缩、比率恒为 1，不在这里查。
///
/// `json_len` / `history_len` 是调用方算出的 `project.json` 与 `history.dag`
/// 字节数（容器条目 ＝ 这两条 ＋ `assets/{sha256}` 池）；`assets` 是合并后
/// 的池（旧池 ＋ 新收 − 剪枝），不是本次 `added`。`proposals_len` 是未合并
/// 提案段（`proposals.json`，T-FIX-43）的字节数，`0` = 本次不写提案段。
///
/// # Errors
///
/// 任一上限被超 ⇒ [`Fault`]（`IoError`，消息点名超出的上限与实测数字）。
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
/// （调用方记 missing）。
///
/// * 磁盘 SFZ 腿：`resolve_sample_path`（SFZ 所在目录 ＋ `sample=` 原串）。
/// * 已内嵌 SFZ 腿：键的四档候选（工程目录 ⇒ 库根 ⇒ 仓库根 ⇒ cwd，见
///   [`resolve_key_disk`]，与 `resolve_sampler_path` 同一条顺序）。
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
            // 根目录外/绝对路径的样本在解析阶段就被拒绝，不能读盘。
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

/// 键（渲染根相对路径）的四档磁盘候选 —— 与 `resolve_sampler_path` 同一条顺序
/// （工程目录 ⇒ 库根 ⇒ 仓库根 ⇒ cwd），只是锚点是**键**而不是绑定路径。
///
/// 库内布局剥掉 `assets/samples/` 前缀（与 `resolve_sampler_path` 及 app 的
/// 下载脚本 `--dest` 同一条规则）。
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

/// 内嵌保存失败：`samplerUnreadable` ＋ 绑定路径 ＋ 人话原因（与渲染侧同一条 `reason`）。
fn sampler_unreadable(binding: &str, detail: String) -> Fault {
    fault_json!(io_error, format!("保存内嵌采样失败（绑定 `{binding}`）: {detail}"), "reason": "samplerUnreadable", "path": binding,)
}
