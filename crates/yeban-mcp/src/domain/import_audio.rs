//! `yeban_import_audio` 的实现 —— 把一份音频**登记成 `clip_pool` 条目**

use serde_json::{Map, Value};

use yeban_decode::{DecodeError, DecodeOptions, DecodedAsset, asset_index};
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, Op, OpOrigin, PPQ,
    YebanProjectV1,
};

use super::error::{self, Fault};
use super::extension_pure::{self, ImportSource};
use super::ids::deterministic_id;
use super::render::AssetStore;
use crate::locale::{Locale, Msg};
use crate::tools::ToolResponse;

/// 一次音频导入的**完整只读规划**（`dryRun` 与真做共用）。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioImport {
    /// 会话语言（警告 message 本地化用，规划时由调用方传入）。
    pub locale: Locale,
    /// 将要（或已经）登记进 `clip_pool` 的条目。
    pub clip: ClipPoolEntry,
    /// 将要提交的领域操作（**顺序即施加顺序**：`AddClip` 在 `AddClipPlacement` 之前）。
    pub ops: Vec<Op>,
    /// 将要（或已经）落到轨道上的摆放；`None` = 本次没有要求摆放。
    pub placement: Option<ClipPlacement>,
    /// 摆放的目标音轨（`placement.is_some()` 时必定 `Some`）。
    pub placement_track: Option<EntityId>,
    /// 摆放时值是否由**素材全长**换算而来（`false` = 调用方显式给出）。
    pub placement_duration_derived: bool,
    /// 本次调用后目标音轨上的摆放总数（无 `trackId` 时为 0；与 query 回读一致）。
    pub placement_count: usize,
    /// 来源类别。
    pub source: ImportSource,
    /// 来源的稳定引用（`asset:<sha256>` 或 `disk:<path>`）。
    pub source_ref: String,
    /// 资产哈希（内容寻址的键；由字节算出，**不接受**调用方声明）。
    pub asset: AssetHash,
    /// 需要登记进会话 CAS 池的**容器字节**（`AssetPool` 来源时为 `None`）。
    pub bytes: Option<Vec<u8>>,
    /// 该资产是否已经在工程 `assets` 索引里声明。
    pub declared_in_index: bool,
    /// 解码事实（实测，不是估算）。
    pub facts: DecodeFactsValue,
    /// 写入前的工程内容摘要。
    pub digest_before: String,
    /// 写入后的工程内容摘要（只读规划在克隆体上算出来的预测；幂等命中时为 `None`）。
    pub digest_after: Option<String>,
    /// 本次是否会向会话 CAS 池**新登记**字节（池里已有同一哈希时为 `false`）。
    /// 字节登记不进 Op 批次，但它是真实状态变更（缺失资产靠它归零），
    /// `applied` / `unchanged` 必须把它算进去。
    pub registers_new_bytes: bool,
    /// 写入前工程的缺失音频资产（clip 引用但索引或 CAS 字节缺席）。
    pub missing_before: Vec<AssetHash>,
    /// 写入后（按规划模拟）仍缺失的音频资产。
    pub missing_after: Vec<AssetHash>,
    /// 本次是缺失资产原位重链时为 `Some`（显式 `relinkMissingAssetHash`
    /// 或同哈希池内导入的隐式重链）；普通新素材导入为 `None`。
    pub relink: Option<RelinkInfo>,
}

/// 一次缺失资产原位重链的披露（响应 `data.relink`）。
#[derive(Clone, Debug, PartialEq)]
pub struct RelinkInfo {
    /// `true` = 调用方显式给 `relinkMissingAssetHash`；`false` = 普通
    /// 池内导入的文件与缺失资产同哈希，自动走重链而非新增重复 clip。
    pub explicit: bool,
    /// 被重链的缺失资产哈希（= 文件字节的实测 SHA-256，已校验相等）。
    pub missing_hash: AssetHash,
    /// 引用该资产的既有 clip（全部保留，不新增、不改名）。
    pub clip_ids: Vec<EntityId>,
    /// 调用方给了 `name` 但与既有 clip 名不同 ⇒ 未采用的名字（响亮披露，
    /// ⛔ 不静默忽略）；相同或未给时为 `None`。
    pub ignored_name: Option<String>,
}

/// 一份资产的**实测**解码事实（响应 `data.decoded`）。
#[derive(Clone, Debug, PartialEq)]
pub struct DecodeFactsValue {
    /// 采样率 (Hz)。
    pub sample_rate: u32,
    /// 声道数。
    pub channels: u16,
    /// 解出的帧数。
    pub frames: u64,
    /// 时长（秒）。
    pub duration_seconds: f64,
    /// 实际解出的样本格式短名（`u8` / `s16` / `f32` …）。
    pub pcm_format: &'static str,
    /// 模型位深名（`Int16` / `Int24` / `Float32`），不可表达时为 `None`。
    pub model_bit_depth: Option<String>,
    /// 交织 PCM 的 SHA-256（同一输入 ⇒ 同一摘要）。
    pub pcm_hash: String,
    /// 容器声明的总帧数（没声明时 `None`）。
    pub declared_frames: Option<u64>,
    /// 声明时长与解出时长是否已对账通过。
    pub duration_reconciled: bool,
    /// 容器标签里的标题（仅原样披露；未写入工程）。
    pub container_title: Option<String>,
    /// 容器标签里的艺术家（仅原样披露；未写入工程）。
    pub container_artist: Option<String>,
    /// 容器标签里的 loop 半开帧窗口（仅原样披露；未写入工程）。
    pub container_loop_points: Option<(u64, u64)>,
}

impl DecodeFactsValue {
    /// 由解码产物读事实（**唯一**的读取处；调用方随即丢弃 `DecodedAsset`）。
    #[must_use]
    pub fn of(asset: &DecodedAsset) -> Self {
        Self {
            sample_rate: asset.sample_rate(),
            channels: asset.channels(),
            frames: asset.frame_count(),
            duration_seconds: asset.duration_seconds(),
            pcm_format: super::render::pcm_format_name(asset.pcm_format()),
            model_bit_depth: asset.model_bit_depth().map(|depth| {
                serde_json::to_value(depth)
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "unknown".to_owned())
            }),
            pcm_hash: asset.pcm_hash().as_str().to_owned(),
            declared_frames: asset.declared_frames(),
            duration_reconciled: asset.duration_is_reconciled(),
            container_title: asset.title().map(str::to_owned),
            container_artist: asset.artist().map(str::to_owned),
            container_loop_points: asset.loop_points(),
        }
    }

    /// JSON 形态。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "sampleRate": self.sample_rate,
            "channels": self.channels,
            "frames": self.frames,
            "durationSeconds": self.duration_seconds,
            "pcmFormat": self.pcm_format,
            "modelBitDepth": self.model_bit_depth.clone().map_or(Value::Null, Value::from),
            "pcmHash": self.pcm_hash.clone(),
            "declaredFrames": self.declared_frames.map_or(Value::Null, Value::from),
            "durationReconciled": self.duration_reconciled,
            "containerMetadata": {
                "title": self.container_title.clone().map_or(Value::Null, Value::from),
                "artist": self.container_artist.clone().map_or(Value::Null, Value::from),
                "loopStartFrames": self.container_loop_points.map_or(Value::Null, |(start, _)| Value::from(start)),
                "loopEndFrames": self.container_loop_points.map_or(Value::Null, |(_, end)| Value::from(end)),
                "imported": false,
                "note": "容器标题/艺术家/循环点仅作读数披露，当前工程模型不保存容器标签（不会写入片段名或资产索引）",
            },
        })
    }
}

impl AudioImport {
    /// 片段引用的 `(资产哈希文本, 增益)`；非音频内容在结构上不可能出现（明确报错，不 panic）。
    fn asset_ref(&self) -> Result<(String, f32), Fault> {
        match &self.clip.content {
            ClipContent::Audio { asset, gain_db, .. } => Ok((asset.as_str().to_owned(), *gain_db)),
            ClipContent::Midi { .. } => Err(Fault::conflict_msg(
                "音频导入计划里出现了 MIDI 片段 (内部不变量被破坏)",
            )),
        }
    }

    /// 本次是否会**新增**片段池条目（`Op::AddClip` 在场）。
    #[must_use]
    pub fn clip_created(&self) -> bool {
        self.ops.iter().any(|op| matches!(op, Op::AddClip { .. }))
    }

    /// 本次是否会**新增**摆放（`Op::AddClipPlacement` 在场）。
    #[must_use]
    pub fn placement_created(&self) -> bool {
        self.ops
            .iter()
            .any(|op| matches!(op, Op::AddClipPlacement { .. }))
    }

    /// 本次是否改变任何状态：领域 Op，或向 CAS 池新登记字节（重链缺失
    /// 资产时可能只有后者——工程文档一位不变，但缺失归零、可保存）。
    #[must_use]
    pub fn state_changed(&self) -> bool {
        !self.ops.is_empty() || self.registers_new_bytes
    }

    /// 本次是否一位都不改（片段与摆放都已逐字段存在且字节已在池里）。
    #[must_use]
    pub fn unchanged(&self) -> bool {
        !self.state_changed()
    }

    /// 响应的 `data`（`dryRun` 预览与真做共用这一个函数；`dry_run` 让 notes 如实区分是否已登记字节）。
    pub fn data(&self, dry_run: bool) -> Result<Value, Fault> {
        let (asset, gain_db) = self.asset_ref()?;
        let mut warnings = Vec::new();
        if let Some(relink) = &self.relink {
            warnings.push(serde_json::json!({
                "code": "missingAssetRelinked",
                "severity": "info",
                "blocking": false,
                "clipId": self.clip.id.to_canonical_string(),
                "missingAssetHash": relink.missing_hash.as_str(),
                "message": if relink.explicit {
                    "missing audio asset relinked in place from the given file; existing clips kept, no duplicate clip created"
                } else {
                    "imported file has the same hash as a missing audio asset, so it relinked that asset in place instead of creating a duplicate clip; give an explicit clipId or trackId to force a new clip"
                },
            }));
        } else if self
            .missing_before
            .iter()
            .any(|hash| hash.as_str() == asset)
        {
            // 显式摆放/clipId 的同哈希导入：缺失被顺带补齐，但新增了 clip，
            // 必须响亮说明而不是让调用方以为只是重链。
            warnings.push(serde_json::json!({
                "code": "missingAssetRelinked",
                "severity": "warning",
                "blocking": false,
                "clipId": self.clip.id.to_canonical_string(),
                "missingAssetHash": asset.clone(),
                "message": "imported file has the same hash as a missing audio asset and resolved it, but a new clip was created because placement or clipId was explicit; omit trackId and clipId, or use relinkMissingAssetHash, for in-place relink without a duplicate clip",
            }));
        }
        if !self.missing_after.is_empty() {
            warnings.push(serde_json::json!({
                "code": "missingAssetsRemain",
                "severity": "warning",
                "blocking": false,
                "missingAssets": hash_texts(&self.missing_after),
                "message": "project still has missing audio assets after this import; relink each with relinkMissingAssetHash plus path pointing at the original file",
            }));
        }
        if self.placement.is_none() && self.relink.is_none() {
            warnings.push(serde_json::json!({
                "code": "importPoolOnly",
                "severity": "warning",
                "blocking": false,
                "clipId": self.clip.id.to_canonical_string(),
                "message": "audio clip was imported into clip_pool only (no trackId given); it will not be audible until placed on a track",
            }));
        } else if self.unchanged() {
            warnings.push(serde_json::json!({
                "code": "noOp",
                "severity": "warning",
                "blocking": false,
                "clipId": self.clip.id.to_canonical_string(),
                "message": "identical audio clip and placement already exist; no project change was applied",
            }));
        }
        if gain_db > 6.0 {
            warnings.push(serde_json::json!({
                "code": "highGainHeadroomRisk",
                "severity": "warning",
                "blocking": false,
                "clipId": self.clip.id.to_canonical_string(),
                "clipGainMaxDb": gain_db,
                "message": self.locale.render(
                    Msg::HighGainImportClip,
                    &[
                        &self.locale.format_db(f64::from(gain_db), false),
                        &self.locale.format_db(6.0, false),
                    ],
                ),
            }));
        }
        Ok(serde_json::json!({
            "imported": true,
            "created": self.clip_created(),
            "unchanged": self.unchanged(),
            "warnings": warnings,
            "clip": {
                "clipId": self.clip.id.to_canonical_string(),
                "name": self.clip.name.clone(),
                "asset": asset,
                "gainDb": gain_db,
                "contentKind": "Audio",
            },
            "placement": self.placement_value(),
            "placementId": self.placement.as_ref().map_or(Value::Null, |placement| Value::from(placement.id.to_canonical_string())),
            "placementCount": self.placement_count,
            "source": {
                "kind": match self.source {
                    ImportSource::AssetPool => "assetPool",
                    ImportSource::DiskPath => "diskPath",
                },
                "ref": self.source_ref.clone(),
                "registeredBytes": self.bytes.as_ref().map_or(0, Vec::len),
            },
            "decoded": self.facts.to_value(),
            "budget": budget_value(),
            "declaredInIndex": self.declared_in_index,
            "relink": self.relink_value(),
            "missingAudioAssets": self.missing_after.iter().map(|hash| serde_json::json!({
                "asset": hash.as_str(),
                "message": "音频片段引用了不在工程索引/容器资产池里的资产",
            })).collect::<Vec<_>>(),
            "missingAudioAssetCount": self.missing_after.len(),
            "projectDigestBefore": self.digest_before.clone(),
            "projectDigestAfter": self.digest_after.clone().map_or(Value::Null, Value::from),
            "notes": notes(
                dry_run,
                self.bytes.is_some(),
                self.registers_new_bytes,
                self.placement.as_ref().map(|_| self.placement_created()),
                &self.facts,
                self.relink.is_some(),
            ),
        }))
    }

    /// `data.relink`：非重链导入为 `null`。
    fn relink_value(&self) -> Value {
        let Some(relink) = &self.relink else {
            return Value::Null;
        };
        serde_json::json!({
            "mode": if relink.explicit { "explicit" } else { "implicitSameHash" },
            "missingAssetHash": relink.missing_hash.as_str(),
            "clipIds": relink.clip_ids.iter().map(EntityId::to_canonical_string).collect::<Vec<_>>(),
            "createdClip": false,
            "ignoredName": relink.ignored_name.clone().map_or(Value::Null, Value::from),
            "missingBefore": hash_texts(&self.missing_before),
            "missingAfter": hash_texts(&self.missing_after),
            "missingCountAfter": self.missing_after.len(),
        })
    }

    /// `data.placement`：没要求摆放时是 `null`（**不是**一个"全零摆放"）。
    fn placement_value(&self) -> Value {
        let placement = some_or_return!(&self.placement, Value::Null);
        serde_json::json!({
            "placementId": placement.id.to_canonical_string(),
            "trackId": self
                .placement_track
                .map_or(Value::Null, |track| Value::from(track.to_canonical_string())),
            "startTick": placement.start_tick,
            "durationTicks": placement.duration_ticks,
            "muted": placement.muted,
            "placed": self.placement_created(),
            "durationRule": if self.placement_duration_derived {
                "素材全长换算: ceil(frames * PPQ * bpm / (sampleRate * 60))"
            } else {
                "调用方显式给出的 durationTicks"
            },
        })
    }
}

/// 哈希列表的文本形态（响应里缺失清单的统一形状）。
fn hash_texts(hashes: &[AssetHash]) -> Vec<&str> {
    hashes.iter().map(AssetHash::as_str).collect()
}

/// 生效的 `PcmBudget`（**唯一**来源：`yeban_decode::DecodeOptions::default()`）。
#[must_use]
pub fn budget_value() -> Value {
    let budget = DecodeOptions::default().budget;
    serde_json::json!({
        "gate": "yeban_decode::DecodeOptions::default()",
        "maxInputBytes": budget.max_input_bytes,
        "maxPcmBytes": budget.max_pcm_bytes,
        "maxChannels": budget.max_channels,
        "maxSampleRate": budget.max_sample_rate,
        "maxDurationSecs": budget.max_duration_secs,
        "interleavedSamplesLimit": budget.interleaved_samples_limit(),
    })
}

/// 如实登记的边界（不藏在错误码后面）。
fn notes(
    dry_run: bool,
    registered_bytes: bool,
    registers_new_bytes: bool,
    placement_created: Option<bool>,
    facts: &DecodeFactsValue,
    relink: bool,
) -> Vec<&'static str> {
    let mut notes = vec![
        "CAS 池的字节不是 Op 的载荷 (模型 Op 全集没有资产变体) ⇒ 撤销 clip_pool 条目不会回收池里的字节 (needs-2)",
        "工程 assets 索引 (许可/原路径/字节数) 由本工具在同一批里声明 (Op::SetAsset, old_asset=None = 创建) ⇒ 许可留痕 (MUST-GATE-014) 与片段一起落地、一起撤销; 撤销**不**回收 CAS 池里的字节 (needs-2 仍开着)",
    ];
    if dry_run && registers_new_bytes {
        notes.push("dryRun 预览：尚未向会话 CAS 池登记容器字节；真正执行时才会登记 (内容寻址: 同一份字节不会重复登记)");
    } else if registered_bytes && registers_new_bytes {
        notes.push("本次真的向会话 CAS 池登记了容器字节 (内容寻址: 同一份字节不会重复登记)");
    } else {
        notes.push("字节已在会话 CAS 池里 (按哈希引用, 未重复登记)");
    }
    match placement_created {
        Some(true) => notes.push(
            "本次同时提交了 Op::AddClipPlacement ⇒ 片段真的落在轨道上 (渲染只遍历 track.clips; \
             只有 clip_pool 条目的片段在母带里一帧都不会出现)",
        ),
        Some(false) => notes.push("摆放已逐字段存在 ⇒ 未重复提交 Op::AddClipPlacement (幂等命中)"),
        None if relink => {
            notes.push("本次是缺失资产原位重链 ⇒ 既有 clip 与摆放原样保留, 未新增 clip 或摆放")
        }
        None => {
            notes.push("本次没有要求摆放 (未给 trackId) ⇒ 片段只在 clip_pool 里, 渲染不会遍历到它")
        }
    }
    if facts.container_title.is_some()
        || facts.container_artist.is_some()
        || facts.container_loop_points.is_some()
    {
        notes.push(
            "容器元数据未导入：标题/艺术家/循环点只在 decoded.containerMetadata 里原样披露，工程模型与资产索引不保存这些标签",
        );
    }
    notes
}

/// 规划一次音频导入（只读；`dryRun` 走的就是它）。
pub fn plan(
    project: &YebanProjectV1,
    assets: &dyn AssetStore,
    arguments: &Map<String, Value>,
    locale: Locale,
) -> Result<AudioImport, Fault> {
    // 显式重链是独立形态（缺失 hash + 新文件路径，不建 clip/摆放），
    // 在普通导入的 name/license/trackId 校验之前分流。
    if arguments.contains_key("relinkMissingAssetHash") {
        return plan_relink(project, assets, arguments, locale);
    }
    let missing_before = missing_hashes(project, assets);
    // 目标轨校验前置到入口、读盘/解码之前：坏文件指向非内容轨时报
    // 目标原因而非解码错误（ISS-MY8NW9UV-FC7FBB）；dryRun 共用 plan()
    // 故同口径。拒绝时尚未读盘、未登记任何资产/片段（原子无副作用）。
    let placement_track = validate_placement_target(project, arguments)?;
    let name = arguments
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| Fault::invalid_param_msg("`name` 必须是字符串"))?;
    if name.trim().is_empty() {
        return Err(fault_json!(
            invalid_param,
            "`name` 不能为空或仅包含空白字符",
            "field": "name",
            "reason": "parameterMustBeNonEmpty",
        ));
    }
    let asset_hash_arg = arguments.get("assetHash").and_then(Value::as_str);
    let path_arg = arguments.get("path").and_then(Value::as_str);
    let source = extension_pure::select_import_source(asset_hash_arg, path_arg).map_err(
        |error| match error {
            extension_pure::SourceSelectionError::Neither => {
                fault_json!(invalid_param, error.message(), "reason": "sourceMissing",
                    "hint": "新素材给 `path` 或 `assetHash` 恰好一个; 修复缺失资产给 `relinkMissingAssetHash` (缺失哈希) + `path` (原文件新位置)")
            }
            extension_pure::SourceSelectionError::Both => {
                fault_json!(invalid_param, error.message(), "reason": "sourceAmbiguous",
                    "hint": "`assetHash` 与 `path` 只能给一个; 若意图是把缺失资产重链到磁盘文件, 改用 `relinkMissingAssetHash` + `path` 并去掉 `assetHash`/`name`/`license`")
            }
        },
    )?;
    let gain_db = parse_gain(arguments)?;
    // ⚠ `license` 是**必填**：`MUST-GATE-014` 要求资产许可**逐条可查**，而
    // `yeban_decode::asset_index` 的契约明文写着"本 crate 不会凭空编一个许可字符串"
    // ⇒ 值只能由调用方给出。⛔ 本层也**不**发明默认值（那会让每条导入都留一个假许可）。
    let license = arguments
        .get("license")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            fault_json!(invalid_param, "`license` 必须是字符串 (资产许可标识, MUST-GATE-014 要求逐条可查)", "field": "license",
                    "reason": "licenseRequired",
                    "hint": "给这条资产的许可标识 (例如 `CC0-1.0`); \
                             ⛔ 本工具不发明默认值",)
        })?;

    // ⭐ **工程层许可判定**（`MUST-GATE-014` 的"仅限"在工程文档层的执行）。
    //
    // ⚠ 判定依据**现读**仓库清单（`assets/samples/manifest.json` 的 `licence_whitelist`），
    // ⛔ 本层**不手抄**一份（第 44 条：手抄清单会漂移，本会话已抓过三处同类）。
    // ⚠ 清单读不到／结构不对 ⇒ **结构化拒绝**（`licenseWhitelistUnavailable`），
    // ⛔ **绝不静默放行** —— 那会把"读不到"变成"全部合规"。
    require_allowed_licence(license)?;

    let (bytes, facts, asset, source_ref, declared_in_index, index) = match source {
        ImportSource::AssetPool => {
            let text = asset_hash_arg.unwrap_or_default();
            let hash = AssetHash::parse(text).map_err(|error| {
                fault_json!(invalid_param, format!("`assetHash` 不是合法 SHA-256: {error}"), "field": "assetHash")
            })?;
            let existing = some_or_return!(
                assets.asset(&hash),
                Err(fault_json!(entity_not_found, format!(
                        "会话资产池里没有资产 {} —— 先用 `path` 导入磁盘文件, \
                         或确认容器里真的有 assets/{}",
                        hash.as_str(),
                        hash.as_str()
                    ), "reason": "assetNotInPool",
                        "asset": hash.as_str(),
                        "hint": "`assetHash` 只接受**已经在**会话 CAS 池里的资产; 若这是工程的缺失资产, 改用 `relinkMissingAssetHash` (该哈希) + `path` (原文件新位置) 原位重链",))
            );
            let facts = decode_and_measure(existing, &format!("资产 {}", hash.as_str()))?;
            // 按哈希重导入已索引资产时没有新的磁盘路径：沿用既有索引留痕的
            // original_path，避免把合法重导入误报成 assetDeclaredDifferently。
            let original_path = project.assets.get(&hash).map_or_else(
                || format!("asset:{}", hash.as_str()),
                |entry| entry.original_path.clone(),
            );
            let mut index = asset_index(existing, &original_path, license);
            index.frames = Some(facts.frames);
            index.sample_rate = Some(facts.sample_rate);
            let declared = project.assets.contains_key(&hash);
            let source_ref = format!("asset:{}", hash.as_str());
            (None, facts, hash, source_ref, declared, index)
        }
        ImportSource::DiskPath => {
            let text = path_arg.unwrap_or_default();
            let (bytes, facts) = read_and_measure_disk(text)?;
            let mut index = asset_index(&bytes, text, license);
            index.frames = Some(facts.frames);
            index.sample_rate = Some(facts.sample_rate);
            let hash = AssetHash::of_bytes(&bytes);
            let declared = project.assets.contains_key(&hash);
            (
                Some(bytes),
                facts,
                hash,
                format!("disk:{text}"),
                declared,
                index,
            )
        }
    };

    require_supported_channels(&facts)?;

    // 同哈希池内导入 = 隐式重链：文件正是缺失资产的原字节时，原位补池
    // 而不是静默新增重复 clip（ISS-MY9ZR5WL-D8C825）。显式 trackId /
    // clipId 表示调用方确实要新 clip/摆放，走普通导入并在响应里响亮
    // 说明缺失被顺带补齐（见 data() 的 missingAssetRelinked 警告）。
    if placement_track.is_none()
        && !arguments.contains_key("clipId")
        && missing_before.contains(&asset)
    {
        let ignored_name = referencing_clips(project, &asset)
            .first()
            .filter(|clip| clip.name != name)
            .map(|_| name.to_owned());
        return finish_relink(
            project,
            assets,
            RelinkRequest {
                locale,
                explicit: false,
                target: asset,
                bytes,
                facts,
                source,
                source_ref,
                original_path: index.original_path.clone(),
                license: Some(license),
                ignored_name,
                missing_before,
            },
        );
    }

    let clip_id = match arguments.get("clipId") {
        Some(raw) => {
            let text = raw
                .as_str()
                .ok_or_else(|| Fault::invalid_param_msg("`clipId` 必须是 26 字符 ULID 字符串"))?;
            parse_entity("clipId", text)?
        }
        None => deterministic_id(&extension_pure::clip_label(&source_ref, name, gain_db)),
    };
    let clip = ClipPoolEntry {
        id: clip_id,
        name: name.to_owned(),
        content: ClipContent::Audio {
            asset: asset.clone(),
            gain_db,
            stretch_ratio: 1.0,
            pitch_shift_cents: 0.0,
            reverse: false,
            pan: 0.0,
            send_db: -60.0,
        },
    };

    let placement = plan_placement(project, arguments, clip_id, &facts, placement_track)?;

    let mut ops: Vec<Op> = Vec::new();
    match project.clip_pool.get(&clip_id) {
        Some(existing) if *existing == clip => {}
        Some(existing) => {
            return Err(
                fault_json!(conflict, format!("片段池里已有身份 {clip_id}, 但内容不同"), "clipId": clip_id.to_canonical_string(),
                    "existing": serde_json::to_value(existing).unwrap_or(Value::Null),
                    "requested": serde_json::to_value(&clip).unwrap_or(Value::Null),
                    "hint": "换一个 `clipId`, 或换一个 `name`/`gainDb` (它们参与身份派生)",),
            );
        }
        None => ops.push(Op::AddClip { clip: clip.clone() }),
    }
    if let Some(request) = &placement {
        let track = project
            .track(&request.track)
            .map_err(|error| error::from_model("摆放的目标音轨", &error))?;
        match track.clips.get(&request.placement.id) {
            Some(existing) if *existing == request.placement => {}
            Some(existing) => {
                return Err(fault_json!(conflict, format!(
                        "音轨 {} 上已有身份 {}, 但摆放内容不同",
                        request.track, request.placement.id
                    ), "trackId": request.track.to_canonical_string(),
                        "placementId": request.placement.id.to_canonical_string(),
                        "existing": serde_json::to_value(existing).unwrap_or(Value::Null),
                        "requested": serde_json::to_value(request.placement).unwrap_or(Value::Null),
                        "hint": "换一个 `placementId`/`startTick`, 或用同一条摆放的逐字段相同载荷重放",));
            }
            None => ops.push(Op::AddClipPlacement {
                track_id: request.track,
                placement: request.placement,
            }),
        }
    }

    if !declared_in_index {
        ops.push(Op::SetAsset {
            asset_hash: asset.clone(),
            old_asset: None,
            new_asset: index.clone(),
        });
    } else if let Some(existing) = project.assets.get(&asset)
        && *existing != index
    {
        // Relink path: if the CAS bytes are missing in session and the imported file has the
        // exact same SHA-256 hash, byte length, and license, allow updating original_path so
        // users can relink moved audio assets instead of hitting a dead-end CONFLICT.
        let cas_missing = assets.asset(&asset).is_none();
        if cas_missing && existing.byte_len == index.byte_len && existing.license == index.license {
            ops.push(Op::SetAsset {
                asset_hash: asset.clone(),
                old_asset: Some(existing.clone()),
                new_asset: index.clone(),
            });
        } else {
            return Err(fault_json!(conflict, format!(
                        "工程已声明过资产 {}, 但索引项与本次导入不同 \
                         (许可/原路径/字节数是留痕, ⛔ 不静默覆盖)",
                        asset.as_str()
                    ), "asset": asset.as_str(),
                        "reason": "assetDeclaredDifferently",
                        "existing": serde_json::to_value(existing).unwrap_or(Value::Null),
                        "requested": serde_json::to_value(&index).unwrap_or(Value::Null),
                        "hint": if matches!(source, ImportSource::AssetPool) {
                            "同一个哈希的索引用途是**许可留痕**; 按 assetHash 重导入沿用原 original_path, \
                             不会覆盖许可/元数据; 若确需改许可或原路径留痕, 请按磁盘 path 重新导入原文件, \
                             或显式修改工程资产索引"
                        } else {
                            "同一个哈希的索引用途是**许可留痕**; 要改许可请显式改, \
                             ⛔ 不要让一次导入顺手改掉它"
                        },));
        }
    }

    let placement_count_for = |project: &YebanProjectV1| -> Result<usize, Fault> {
        let Some(request) = &placement else {
            return Ok(0);
        };
        let track = project
            .track(&request.track)
            .map_err(|error| error::from_model("placement target track", &error))?;
        Ok(track.clips.len())
    };
    // 写入后缺失集：在模拟工程上按同一判据数，CAS 在场性含本次将登记的字节。
    let missing_after_for = |simulated: &YebanProjectV1| -> Vec<AssetHash> {
        super::store::missing_audio_assets_where(simulated, |hash| {
            assets.asset(hash).is_some() || (hash == &asset && bytes.is_some())
        })
        .into_iter()
        .collect()
    };
    let mut digest_after = None;
    let (placement_count, missing_after) = if ops.is_empty() {
        (placement_count_for(project)?, missing_after_for(project))
    } else {
        let mut simulated = project.clone();
        for op in &ops {
            op.apply(&mut simulated)
                .map_err(|error| error::from_model("音频片段登记模拟", &error))?;
        }
        simulated
            .validate()
            .map_err(|error| error::from_model("音频片段登记校验", &error))?;
        let count = placement_count_for(&simulated)?;
        digest_after = Some(digest_of(&simulated)?);
        let missing_after = missing_after_for(&simulated);
        (count, missing_after)
    };

    let registers_new_bytes = bytes.is_some() && assets.asset(&asset).is_none();
    Ok(AudioImport {
        locale,
        clip,
        ops,
        placement_track: placement.as_ref().map(|request| request.track),
        placement: placement.as_ref().map(|request| request.placement),
        placement_duration_derived: placement
            .as_ref()
            .is_some_and(|request| request.duration_derived),
        placement_count,
        source,
        source_ref,
        asset,
        bytes,
        declared_in_index,
        facts,
        digest_before: digest_of(project)?,
        digest_after,
        registers_new_bytes,
        missing_before: missing_before.into_iter().collect(),
        missing_after,
        relink: None,
    })
}

/// 工程当前缺失的音频资产哈希集（与保存守卫同一判据，见
/// `store::missing_audio_assets_where`）。
fn missing_hashes(
    project: &YebanProjectV1,
    assets: &dyn AssetStore,
) -> std::collections::BTreeSet<AssetHash> {
    super::store::missing_audio_assets_where(project, |hash| assets.asset(hash).is_some())
}

/// 引用某资产哈希的全部既有 clip（`clip_pool` 键序，确定性）。
fn referencing_clips<'a>(
    project: &'a YebanProjectV1,
    target: &AssetHash,
) -> Vec<&'a ClipPoolEntry> {
    project
        .clip_pool
        .values()
        .filter(|clip| matches!(&clip.content, ClipContent::Audio { asset, .. } if asset == target))
        .collect()
}

/// 读磁盘音频文件并实测解码（普通导入与重链共用：`.yeban` 容器拒绝、
/// 有界读、解码预算都在这一处）。
fn read_and_measure_disk(text: &str) -> Result<(Vec<u8>, DecodeFactsValue), Fault> {
    if std::path::Path::new(text)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yeban"))
    {
        return Err(fault_json!(
            invalid_param,
            format!("`path` 指向夜半工程容器而非音频文件：{text}；拒绝从 .yeban 容器里静默抽取内嵌 WAV"),
            "reason": "projectContainerNotAudio",
            "field": "path",
            "path": text,
            "hint": "先用 yeban_open_project 打开工程，再从资产池用 assetHash 导入；或给真正的 WAV/FLAC/OGG/MP3 文件",
        ));
    }
    let bytes = super::store::read_bounded(std::path::Path::new(text), 512 * 1024 * 1024, text)?;
    let facts = decode_and_measure(&bytes, &format!("文件 {text}"))?;
    Ok((bytes, facts))
}

/// 声道布局守卫（渲染层只支持 1–2 声道；导入与重链同口径）。
fn require_supported_channels(facts: &DecodeFactsValue) -> Result<(), Fault> {
    if facts.channels > 2 {
        return Err(fault_json!(invalid_param, format!(
                "素材是 {} 声道，渲染层只支持 1–2 声道（导入即拒，工程未改动）",
                facts.channels
            ), "reason": "unsupportedChannelLayout",
                "channels": facts.channels,
                "supported": [1, 2],
                "stateChanged": false,));
    }
    Ok(())
}

/// 规划一次**显式**缺失资产重链：`relinkMissingAssetHash`（缺失哈希）+
/// `path`（原文件的新位置）。校验文件字节的 SHA-256 与缺失哈希逐字相等
/// 后原位补池：登记 CAS 字节、更新资产索引 `originalPath`，既有 clip 与
/// 摆放原样保留，⛔ 不新增 clip。哈希不符响亮拒绝且零状态变更。
/// `name` / `license` 可省略（既有 clip 名与索引许可原样保留）；给了则
/// 校验后披露未采用的名字 / 拒绝与索引不一致的许可，⛔ 不静默忽略。
fn plan_relink(
    project: &YebanProjectV1,
    assets: &dyn AssetStore,
    arguments: &Map<String, Value>,
    locale: Locale,
) -> Result<AudioImport, Fault> {
    for field in [
        "assetHash",
        "trackId",
        "startTick",
        "durationTicks",
        "placementId",
        "muted",
        "clipId",
        "gainDb",
    ] {
        if arguments.contains_key(field) {
            return Err(fault_json!(invalid_param, format!(
                    "重链形态不接受 `{field}` —— 重链只把缺失资产补回原位, 不建 clip/摆放; \
                     只给 `relinkMissingAssetHash` + `path`"
                ), "reason": "relinkParamNotApplicable",
                    "field": field,
                    "stateChanged": false,
                    "hint": format!("去掉 `{field}`; 要新 clip/摆放请走普通导入 (不给 `relinkMissingAssetHash`)"),));
        }
    }
    let target_text = arguments
        .get("relinkMissingAssetHash")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            fault_json!(invalid_param, "`relinkMissingAssetHash` 必须是缺失资产的 SHA-256 字符串",
                "reason": "relinkHashInvalid",
                "field": "relinkMissingAssetHash",
                "stateChanged": false,
                "hint": "哈希取自打开/保存响应的 missingAudioAssets[].asset")
        })?;
    let target = AssetHash::parse(target_text).map_err(|error| {
        fault_json!(invalid_param, format!("`relinkMissingAssetHash` 不是合法 SHA-256: {error}"),
            "reason": "relinkHashInvalid",
            "field": "relinkMissingAssetHash",
            "stateChanged": false,
            "hint": "哈希取自打开/保存响应的 missingAudioAssets[].asset")
    })?;
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            fault_json!(invalid_param, "重链必须给 `path` (缺失资产原文件的新位置)",
            "reason": "relinkRequiresPath",
            "field": "path",
            "stateChanged": false,
            "hint": "给原文件的磁盘路径; 服务端会校验其 SHA-256 与 relinkMissingAssetHash 相等")
        })?;
    let name = match arguments.get("name") {
        None => None,
        Some(raw) => Some(
            raw.as_str()
                .ok_or_else(|| Fault::invalid_param_msg("`name` must be a string"))?,
        ),
    };
    let license = match arguments.get("license") {
        None => None,
        Some(raw) => Some(raw.as_str().ok_or_else(|| {
            fault_json!(invalid_param, "`license` 必须是字符串 (资产许可标识, MUST-GATE-014 要求逐条可查)", "field": "license",
                    "reason": "licenseRequired",
                    "stateChanged": false,
                    "hint": "重链可省略 `license` (保留索引原许可); 给了就必须与索引一致",)
        })?),
    };
    if let Some(license) = license {
        require_allowed_licence(license)?;
    }
    let missing_before = missing_hashes(project, assets);
    let clips = referencing_clips(project, &target);
    if clips.is_empty() {
        let missing: Vec<&str> = missing_before.iter().map(AssetHash::as_str).collect();
        return Err(fault_json!(entity_not_found, format!(
                "工程里没有 clip 引用资产 {} —— 无从重链 (工程未改动)",
                target.as_str()
            ), "reason": "relinkTargetNotReferenced",
                "missingAssetHash": target.as_str(),
                "missingAssets": missing,
                "stateChanged": false,
                "hint": "从 missingAssets 里选一个缺失哈希作 relinkMissingAssetHash; 普通新素材导入不要给该参数",));
    }
    let (bytes, facts) = read_and_measure_disk(path)?;
    require_supported_channels(&facts)?;
    let actual = AssetHash::of_bytes(&bytes);
    if actual != target {
        let hint = "path 指向的不是缺失资产的原文件; 找到与 missingAssetHash 同哈希的原文件再重链, \
                    或去掉 relinkMissingAssetHash 把它当普通新素材导入";
        return Err(fault_json!(conflict, format!(
                "重链文件哈希不符: 期望缺失资产 {}, 文件 {path} 实测 {} —— 拒绝, 工程未改动、不新增素材",
                target.as_str(),
                actual.as_str()
            ), "reason": "relinkHashMismatch",
                "missingAssetHash": target.as_str(),
                "actualHash": actual.as_str(),
                "path": path,
                "stateChanged": false,
                "hint": hint,
                "nextStep": { "action": hint },));
    }
    let ignored_name = name
        .filter(|given| clips.first().is_some_and(|clip| clip.name != *given))
        .map(str::to_owned);
    finish_relink(
        project,
        assets,
        RelinkRequest {
            locale,
            explicit: true,
            target,
            bytes: Some(bytes),
            facts,
            source: ImportSource::DiskPath,
            source_ref: format!("disk:{path}"),
            original_path: path.to_owned(),
            license,
            ignored_name,
            missing_before,
        },
    )
}

/// 一次已校验重链的输入（显式与隐式共用收尾，逻辑只定义一次）。
struct RelinkRequest<'a> {
    locale: Locale,
    explicit: bool,
    target: AssetHash,
    bytes: Option<Vec<u8>>,
    facts: DecodeFactsValue,
    source: ImportSource,
    source_ref: String,
    original_path: String,
    license: Option<&'a str>,
    ignored_name: Option<String>,
    missing_before: std::collections::BTreeSet<AssetHash>,
}

/// 重链收尾：只动资产索引（`originalPath` 更新到新位置，许可留痕保留）
/// 与 CAS 字节登记；clip/摆放零改动。索引缺席时才需要 `license` 建索引。
fn finish_relink(
    project: &YebanProjectV1,
    assets: &dyn AssetStore,
    request: RelinkRequest<'_>,
) -> Result<AudioImport, Fault> {
    let RelinkRequest {
        locale,
        explicit,
        target,
        bytes,
        facts,
        source,
        source_ref,
        original_path,
        license,
        ignored_name,
        missing_before,
    } = request;
    let clips = referencing_clips(project, &target);
    let clip = clips.first().map(|clip| (*clip).clone()).ok_or_else(|| {
        Fault::conflict_msg("relink target has no referencing clip (internal invariant broken)")
    })?;
    let clip_ids: Vec<EntityId> = clips.iter().map(|clip| clip.id).collect();
    let existing_index = project.assets.get(&target);
    let new_index = match existing_index {
        Some(existing) => {
            if let Some(license) = license
                && license != existing.license
            {
                return Err(fault_json!(conflict, format!(
                        "重链给的许可 `{license}` 与资产 {} 索引许可 `{}` 不同 —— 拒绝顺手改许可留痕 (工程未改动)",
                        target.as_str(),
                        existing.license
                    ), "reason": "relinkLicenseMismatch",
                        "missingAssetHash": target.as_str(),
                        "stateChanged": false,
                        "hint": "去掉 `license` 重链即可保留索引原许可; 要改许可请显式改索引",));
            }
            if let Some(bytes) = &bytes
                && existing.byte_len != u64::try_from(bytes.len()).unwrap_or(u64::MAX)
            {
                return Err(fault_json!(conflict, format!(
                        "资产 {} 索引字节数 {} 与重链文件字节数 {} 不一致 (索引已损坏, 工程未改动)",
                        target.as_str(),
                        existing.byte_len,
                        bytes.len()
                    ), "reason": "relinkIndexInconsistent",
                        "missingAssetHash": target.as_str(),
                        "stateChanged": false,
                        "hint": "哈希相同而字节数不同说明索引留痕损坏; 先核对工程文件来源",));
            }
            let mut index = existing.clone();
            index.original_path = original_path;
            index.frames = Some(facts.frames);
            index.sample_rate = Some(facts.sample_rate);
            index
        }
        None => {
            let license = license.ok_or_else(|| {
                fault_json!(invalid_param, "该缺失资产尚无索引项, 重链建索引需要 `license` (MUST-GATE-014 逐条可查)",
                    "field": "license",
                    "reason": "licenseRequired",
                    "stateChanged": false,
                    "hint": "给这条资产的许可标识 (例如 `CC0-1.0`); 索引已存在的重链可省略",)
            })?;
            let index_bytes = bytes
                .as_deref()
                .or_else(|| assets.asset(&target))
                .ok_or_else(|| {
                    Fault::conflict_msg("重链既无文件字节也无池内字节 (内部不变量被破坏)")
                })?;
            let mut index = asset_index(index_bytes, &original_path, license);
            index.frames = Some(facts.frames);
            index.sample_rate = Some(facts.sample_rate);
            index
        }
    };
    let ops = if existing_index == Some(&new_index) {
        Vec::new()
    } else {
        vec![Op::SetAsset {
            asset_hash: target.clone(),
            old_asset: existing_index.cloned(),
            new_asset: new_index,
        }]
    };
    let digest_before = digest_of(project)?;
    let (digest_after, missing_after) = if ops.is_empty() {
        let missing_after = super::store::missing_audio_assets_where(project, |hash| {
            assets.asset(hash).is_some() || (hash == &target && bytes.is_some())
        })
        .into_iter()
        .collect();
        (Some(digest_before.clone()), missing_after)
    } else {
        let mut simulated = project.clone();
        for op in &ops {
            op.apply(&mut simulated)
                .map_err(|error| error::from_model("asset relink simulation", &error))?;
        }
        simulated
            .validate()
            .map_err(|error| error::from_model("asset relink validation", &error))?;
        let missing_after = super::store::missing_audio_assets_where(&simulated, |hash| {
            assets.asset(hash).is_some() || (hash == &target && bytes.is_some())
        })
        .into_iter()
        .collect();
        (Some(digest_of(&simulated)?), missing_after)
    };
    let registers_new_bytes = bytes.is_some() && assets.asset(&target).is_none();
    Ok(AudioImport {
        locale,
        clip,
        ops,
        placement: None,
        placement_track: None,
        placement_duration_derived: false,
        placement_count: 0,
        source,
        source_ref,
        asset: target.clone(),
        bytes,
        declared_in_index: existing_index.is_some(),
        facts,
        digest_before,
        digest_after,
        registers_new_bytes,
        missing_before: missing_before.into_iter().collect(),
        missing_after,
        relink: Some(RelinkInfo {
            explicit,
            missing_hash: target,
            clip_ids,
            ignored_name,
        }),
    })
}

/// 一次**已校验**的摆放请求（`trackId` 给定时才存在）。
#[derive(Clone, Debug, PartialEq)]
struct PlacementRequest {
    /// 目标音轨。
    track: EntityId,
    /// 摆放载荷。
    placement: ClipPlacement,
    /// 时值是否由素材全长换算而来。
    duration_derived: bool,
}

/// 校验摆放目标轨（`plan()` 入口、读盘/解码之前调用）：无 `trackId`
/// ⇒ pool-only（但给了摆放兄弟实参仍响亮拒绝）；给了 ⇒ 轨必须存在且
/// 是内容轨（Master/AuxReturn 由共享守卫拒绝）。
fn validate_placement_target(
    project: &YebanProjectV1,
    arguments: &Map<String, Value>,
) -> Result<Option<EntityId>, Fault> {
    let Some(track_raw) = arguments.get("trackId") else {
        if let Some(name) = ["startTick", "durationTicks", "placementId", "muted"]
            .into_iter()
            .find(|name| arguments.contains_key(*name))
        {
            return Err(fault_json!(invalid_param, format!(
                    "给了 `{name}` 却没有给 `trackId` —— 没有目标音轨就无处摆放; \
                     要么给出 `trackId`, 要么去掉这四个摆放实参"
                ), "reason": "placementWithoutTrack", "field": name));
        }
        return Ok(None);
    };
    let track_text = track_raw
        .as_str()
        .ok_or_else(|| Fault::invalid_param_msg("`trackId` 必须是 26 字符 ULID 字符串"))?;
    let track = parse_entity("trackId", track_text)?;
    let target = project
        .track(&track)
        .map_err(|error| error::from_model("摆放的目标音轨", &error))?;
    super::notes::reject_non_content_placement_target(project, track, target)?;
    Ok(Some(track))
}

/// 读摆放实参并构造摆放载荷（目标轨已由 [`validate_placement_target`]
/// 在解码前校验；`None` = pool-only）。
fn plan_placement(
    project: &YebanProjectV1,
    arguments: &Map<String, Value>,
    clip_id: EntityId,
    facts: &DecodeFactsValue,
    track: Option<EntityId>,
) -> Result<Option<PlacementRequest>, Fault> {
    let start_raw = arguments.get("startTick");
    let duration_raw = arguments.get("durationTicks");
    let placement_id_raw = arguments.get("placementId");
    let muted_raw = arguments.get("muted");
    let Some(track) = track else {
        return Ok(None);
    };
    let start_tick = parse_optional_u64("startTick", start_raw)?.unwrap_or(0);
    let (duration_ticks, duration_derived) = match parse_optional_u64(
        "durationTicks",
        duration_raw,
    )? {
        Some(0) => {
            return Err(
                fault_json!(invalid_param, "`durationTicks` 必须 >= 1 (模型层拒绝零时值的摆放)", "field": "durationTicks", "value": 0),
            );
        }
        Some(value) => (value, false),
        None => {
            let derived = yeban_model::time_math::frames_to_ticks_ceil(
                    facts.frames,
                    PPQ,
                    project.bpm,
                    facts.sample_rate,
                )
                .ok_or_else(|| {
                    fault_json!(invalid_param, "工程 BPM 或素材采样率无法把帧数换算成 tick ⇒ 必须显式给出 `durationTicks`", "reason": "tempoUnusable",
                            "field": "durationTicks",
                            "bpm": project.bpm,
                            "sampleRate": facts.sample_rate,
                            "frames": facts.frames,)
                })?;
            (derived, true)
        }
    };
    let placement_id = match placement_id_raw {
        Some(raw) => {
            let text = raw.as_str().ok_or_else(|| {
                Fault::invalid_param_msg("`placementId` 必须是 26 字符 ULID 字符串")
            })?;
            parse_entity("placementId", text)?
        }
        None => deterministic_id(&extension_pure::placement_label(
            &clip_id.to_canonical_string(),
            &track.to_canonical_string(),
            start_tick,
        )),
    };
    let mut placement = ClipPlacement {
        id: placement_id,
        clip_id,
        start_tick,
        duration_ticks,
        loop_config: LoopConfig::default(),
        muted: parse_optional_bool("muted", muted_raw)?.unwrap_or(false),
        solo: false,
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    };
    if placement_id_raw.is_none() {
        super::notes::ensure_default_placement_id_free(project, &track, &mut placement, None);
    }
    placement
        .validate()
        .map_err(|error| error::from_model("摆放载荷", &error))?;
    Ok(Some(PlacementRequest {
        track,
        placement,
        duration_derived,
    }))
}

/// 读一个可选的非负整数实参。
fn parse_optional_u64(field: &str, raw: Option<&Value>) -> Result<Option<u64>, Fault> {
    let value = some_or_return!(raw, Ok(None));
    value.as_u64().map(Some).ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是 >= 0 的整数"), "field": field, "value": value.clone())
    })
}

/// 读一个可选的布尔实参。
fn parse_optional_bool(field: &str, raw: Option<&Value>) -> Result<Option<bool>, Fault> {
    let value = some_or_return!(raw, Ok(None));
    value.as_bool().map(Some).ok_or_else(|| {
        fault_json!(invalid_param, format!("`{field}` 必须是布尔值"), "field": field, "value": value.clone())
    })
}

/// 编译进二进制的资产清单备份：发布包（Nightly）不一定随二进制携带 `assets/`，
/// 而进程 cwd 也不是仓库根时运行时候选路径会全部落空。
const EMBEDDED_LICENCE_MANIFEST: &str = include_str!("../../../../assets/samples/manifest.json");

/// 读一个白名单清单（`licence_whitelist` 必填、非空、全字符串）。
///
/// 先读运行时资产根（允许现场修改清单立即生效），读不到或结构损坏时退回编译期
/// 内嵌的同一份 `assets/samples/manifest.json`；两者都不可用时仍结构化拒绝。
fn read_licence_whitelist() -> Result<Vec<String>, Fault> {
    let manifest = licence_manifest_path();
    match read_licence_whitelist_from(&manifest) {
        Ok(allowed) => Ok(allowed),
        Err(file_err) => parse_licence_whitelist(
            EMBEDDED_LICENCE_MANIFEST,
            "<embedded assets/samples/manifest.json>",
        )
        .map_err(|_| file_err),
    }
}

/// 资产清单的路径（`assets/samples/manifest.json`，由仓库根拼出）。
fn licence_manifest_path() -> std::path::PathBuf {
    repo_root()
        .join("assets")
        .join("samples")
        .join("manifest.json")
}

/// [`read_licence_whitelist`] 的**可注入路径**版本（判据据此钉住全部失败路径）。
fn read_licence_whitelist_from(manifest: &std::path::Path) -> Result<Vec<String>, Fault> {
    let text = std::fs::read_to_string(manifest).map_err(|error| {
        whitelist_unavailable(&format!("读不到资产清单 {}: {error}", manifest.display()))
    })?;
    parse_licence_whitelist(&text, &manifest.display().to_string())
}

fn parse_licence_whitelist(text: &str, label: &str) -> Result<Vec<String>, Fault> {
    let parsed: Value = serde_json::from_str(text).map_err(|error| {
        whitelist_unavailable(&format!("资产清单 {} 不是合法 JSON: {error}", label))
    })?;
    let list = parsed
        .get("licence_whitelist")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            whitelist_unavailable(&format!(
                "资产清单 {} 里没有 `licence_whitelist` 数组",
                label
            ))
        })?;
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        let text = entry.as_str().ok_or_else(|| {
            whitelist_unavailable(&format!(
                "资产清单 {} 的 `licence_whitelist` 里有非字符串项",
                label
            ))
        })?;
        out.push(text.to_owned());
    }
    if out.is_empty() {
        return Err(whitelist_unavailable(&format!(
            "资产清单 {} 的 `licence_whitelist` 是空数组",
            label
        )));
    }
    Ok(out)
}

/// 仓库根：由 `CARGO_MANIFEST_DIR` 反推（与 `undo_session::production_source_roots` 同法）。
fn repo_root() -> std::path::PathBuf {
    crate::domain::sample_roots::runtime_asset_root()
}

/// 白名单不可用（读不到／结构不对）⇒ **结构化拒绝**（⛔ 绝不放行）。
fn whitelist_unavailable(detail: &str) -> Fault {
    fault_json!(invalid_param, format!("许可白名单不可用 ⇒ 拒绝本次导入: {detail}"), "reason": "licenseWhitelistUnavailable",
            "detail": detail,
            "hint": "白名单在 `assets/samples/manifest.json` 的 `licence_whitelist`;                      读不到它时**拒绝**而不是放行 (⛔ 不许把读不到变成全部合规)",)
}

/// 工程层许可判定：`licence` 必须在白名单里，否则**结构化拒绝**。
pub fn require_allowed_licence(licence: &str) -> Result<(), Fault> {
    let allowed = read_licence_whitelist()?;
    if allowed.iter().any(|entry| entry == licence) {
        return Ok(());
    }
    Err(
        fault_json!(invalid_param, format!("许可 `{licence}` 不在白名单里, 拒绝本次导入"), "reason": "licenseNotAllowed",
            "license": licence,
            "allowedLicenses": allowed,
            "hint": "白名单是 `assets/samples/manifest.json` 的 `licence_whitelist` (MUST-GATE-014 的「仅限」在工程文档层的执行); ⚠ 非商用许可 (如 `CC-BY-NC-*`) 一律不在白名单里",),
    )
}

fn decode_and_measure(bytes: &[u8], context: &str) -> Result<DecodeFactsValue, Fault> {
    let decoded = yeban_decode::decode_bytes(bytes, &DecodeOptions::default())
        .map_err(|error| decode_fault(context, &error))?;
    Ok(DecodeFactsValue::of(&decoded))
}

/// [`DecodeError`] → 契约错误码（**复用** `render.rs` 的分类名表，不造第二份词汇表）。
fn decode_fault(context: &str, error: &DecodeError) -> Fault {
    match error {
        DecodeError::Io(io) => error::from_io(context, io),
        DecodeError::Budget(violation) => {
            fault_json!(invalid_param, format!("{context} 超出解码预算 (PcmBudget): {violation}"), "budget": true,
                "reason": "pcmBudgetExceeded",
                "budgetDetail": format!("{violation:?}"),
                "budgetGate": budget_value(),)
        }
        other => {
            fault_json!(render_failed, format!("{context} 解码失败: {other}"), "reason": "assetDecodeFailed",
                "decodeError": super::render::decode_error_class(other),
                "detail": other.to_string(),
                "specId": "MODEL-AST-007",)
        }
    }
}

/// 读 `gainDb` 实参（缺省 0.0；先按 f64 校验有限且在合法 dB 域内，再窄化到 f32）。
fn parse_gain(arguments: &Map<String, Value>) -> Result<f32, Fault> {
    let raw = some_or_return!(arguments.get("gainDb"), Ok(0.0));
    let value_f64 = raw
        .as_f64()
        .ok_or_else(|| Fault::invalid_param_msg("`gainDb` 必须是数字"))?;
    let min = f64::from(yeban_model::project::CLIP_GAIN_MIN_DB);
    let max = f64::from(yeban_model::project::CLIP_GAIN_MAX_DB);
    if !value_f64.is_finite() {
        return Err(Fault::invalid_param(
            format!("`gainDb` 必须有限, 实际 {value_f64}"),
            serde_json::json!({
                "field": "gainDb",
                "value": value_f64,
                "reason": "nonFiniteValue",
            }),
        ));
    }
    if !(min..=max).contains(&value_f64) {
        return Err(Fault::invalid_param(
            format!("`gainDb` out of range {min}..={max} dB, received {value_f64}"),
            serde_json::json!({
                "field": "gainDb",
                "value": value_f64,
                "min": min,
                "max": max,
                "reason": "gainOutOfRange",
            }),
        ));
    }
    #[allow(clippy::cast_possible_truncation)]
    Ok(value_f64 as f32)
}

/// 读一个 `EntityId` 实参。
fn parse_entity(field: &str, text: &str) -> Result<EntityId, Fault> {
    use std::str::FromStr as _;
    EntityId::from_str(text)
        .map_err(|error| Fault::invalid_param_msg(format!("`{field}` 不是合法 ULID: {error}")))
}

/// 工程内容摘要（与 `Domain::project_digest` 同口径）。
fn digest_of(project: &YebanProjectV1) -> Result<String, Fault> {
    super::store::digest_of_project(project)
}

/// **施加**一次音频导入：先登记 CAS 字节（内容寻址），再提交领域操作
pub fn apply(domain: &mut super::Domain, import: &AudioImport) -> Result<ToolResponse, Fault> {
    if let Some(bytes) = &import.bytes {
        let hash = domain.put_asset(bytes.clone())?;
        if hash != import.asset {
            return Err(
                fault_json!(conflict, "登记进 CAS 池的字节与计划里的资产哈希不符", "planned": import.asset.as_str(),
                    "actual": hash.as_str(),),
            );
        }
    }
    if !import.ops.is_empty() {
        super::undo_session::check_batch_size(import.ops.len())
            .map_err(super::undo_refusal_to_fault)?;
        let now_ms = domain.now_ms();
        {
            let super::Domain {
                active,
                graph,
                undo,
                ..
            } = domain;
            let active = active.as_mut().ok_or_else(super::no_active_project)?;
            *active.cached_digest.borrow_mut() = None;
            *active.clip_digest_cache.borrow_mut() = super::store::ClipDigestCache::new();
            super::undo_session::commit(
                graph.make_mut(),
                &mut active.project,
                undo,
                super::CommitRequest {
                    now_ms,
                    origin: OpOrigin::McpEdit {
                        agent_name: super::AGENT_NAME.to_owned(),
                    },
                    message: format!("import_audio {} ({})", import.clip.name, import.source_ref),
                    ops: import.ops.clone(),
                },
            )
            .map_err(super::undo_refusal_to_fault)?;
        }
        let project = domain
            .active_project()
            .ok_or_else(super::no_active_project)?;
        let actual = digest_of(project)?;
        if import.digest_after.as_deref() != Some(actual.as_str()) {
            return Err(
                fault_json!(conflict, "音频登记后的工程摘要与只读规划的预测不一致 (预览会撒谎)", "predicted": import.digest_after.clone(),
                    "actual": actual,),
            );
        }
    }
    if let Some(placement) = &import.placement {
        let project = domain
            .active_project()
            .ok_or_else(super::no_active_project)?;
        let track_id = import.placement_track.ok_or_else(|| {
            fault_json!(conflict, "音频导入规划有摆放却缺失目标音轨身份 (内部不变量被破坏)",
                "reason": "placementTrackMissing")
        })?;
        let track = project
            .track(&track_id)
            .map_err(|error| error::from_model("placement target track", &error))?;
        let stored = track.clips.get(&placement.id).ok_or_else(|| {
            fault_json!(conflict, "import_audio 报告摆放成功但目标音轨上不存在该摆放 (拒绝假成功)",
                "reason": "placementMissingAfterCommit",
                "trackId": track_id.to_canonical_string(),
                "placementId": placement.id.to_canonical_string(),
                "placementCount": track.clips.len())
        })?;
        if stored != placement {
            return Err(fault_json!(conflict,
                "import_audio 提交后的摆放内容与规划不一致 (拒绝假成功)",
                "reason": "placementMismatchAfterCommit",
                "trackId": track_id.to_canonical_string(),
                "placementId": placement.id.to_canonical_string(),
                "expected": serde_json::to_value(placement).unwrap_or(Value::Null),
                "actual": serde_json::to_value(stored).unwrap_or(Value::Null)));
        }
        if track.clips.len() != import.placement_count {
            return Err(fault_json!(conflict,
                "import_audio 回读的摆放总数与规划不一致 (拒绝假成功)",
                "reason": "placementCountMismatchAfterCommit",
                "trackId": track_id.to_canonical_string(),
                "expected": import.placement_count,
                "actual": track.clips.len()));
        }
    }
    let mut data = import.data(false)?;
    if let Value::Object(map) = &mut data {
        map.insert("applied".to_owned(), Value::from(import.state_changed()));
        map.insert(
            "assetPoolSize".to_owned(),
            Value::from(domain.asset_count()),
        );
        map.insert("commitCount".to_owned(), Value::from(domain.commit_count()));
    }
    Ok(ToolResponse::success(data))
}

#[cfg(test)]
mod licence_whitelist_tests {
    use super::*;

    #[test]
    fn embedded_manifest_keeps_import_whitelist_available_without_asset_tree() {
        let allowed = parse_licence_whitelist(
            EMBEDDED_LICENCE_MANIFEST,
            "<embedded assets/samples/manifest.json>",
        )
        .expect("embedded manifest must parse");
        assert!(allowed.iter().any(|entry| entry == "CC0-1.0"));
        assert!(!allowed.iter().any(|entry| entry == "CC-BY-NC-4.0"));
    }
}
