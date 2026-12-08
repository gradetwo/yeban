//! `yeban_import_audio` 的实现 —— 把一份音频**登记成 `clip_pool` 条目**
//! （`ADR-0001` **D46** 的第 3 类能力）。
//!
//! ## 两条来源、一份落点
//!
//! | 来源 | 校验 | 字节从哪来 |
//! | :--- | :--- | :--- |
//! | `assetHash`（已在容器资产池 `assets/{sha256}`） | 池里**必须真的**有这个哈希的字节（否则 `ENTITY_NOT_FOUND`） | 池里已有的字节（**不**重复登记） |
//! | `path`（磁盘文件） | 先按 [`PcmBudget`] 过闸门再解码 | 一次 `std::fs::read` 的容器字节 |
//!
//! 两条来源**恰好给一个**（形状判定在 [`super::extension_pure::select_import_source`]）；
//! 两个都给或都不给都是 `INVALID_PARAMETER_RANGE`，绝不"猜一个"。
//!
//! ## 走既有 `yeban-decode`，并**尊重 `PcmBudget`**
//!
//! 两条来源都会真的解码一遍（[`DecodeOptions::default`]，与 `yeban_render_master` 的
//! 音频片段路径**同一个**预算与**同一个**资产池读法 [`render::AssetStore`]）：
//!
//! - 解码失败 ⇒ 明确错误，**不**登记一个"渲染时才发现是坏的"资产；
//! - 超预算 ⇒ `INVALID_PARAMETER_RANGE` + `data.budget = true` + 生效的五道上限
//!   （预算的闸门都发生在**分配之前**，见 `yeban-decode` 的模块文档）；
//! - 解出的 PCM 只用于**读事实**，随即释放 —— 登记进 CAS 池的是**容器字节**
//!   （渲染路径自己会解码 `ClipContent::Audio` 的资产字节，因此池里必须是原始容器）。
//!
//! ## 落点是 `Op::AddClip`（因此可逆）
//!
//! 登记本身是一条领域操作：`clip_pool` 里多一条 `ClipContent::Audio { asset, gain_db }`。
//! 因此撤销是模型自己的 [`Op::invert`]（`AddClip` ⇄ `RemoveClip`），本层**不写**逆操作。
//!
//! ## 摆放：`trackId` 一给，同一次调用就把片段落到轨道上（`Op::AddClipPlacement`）
//!
//! 只登记片段是**不可渲染**的：渲染只遍历 `track.clips`（`render.rs` 的
//! `audio_clip_source`），`clip_pool` 里没有摆放引用的条目在母带里**一帧都不出现**。
//! 模型的 `Op` 全集里**已经有** [`Op::AddClipPlacement`]（`crates/yeban-model/src/ops.rs`），
//! 缺的只是工具面：本工具此前**只有** `AddClip` 这一半。
//!
//! 因此本工具新增五个**可选**实参，形状与既有参数一致（缺省 = 一位都不改）：
//!
//! | 实参 | 缺省 | 语义 |
//! | :--- | :--- | :--- |
//! | `trackId` | 不给 | 目标音轨；**给了才摆放**（不给 = 只登记，与从前逐字节相同） |
//! | `startTick` | `0` | 摆放起点（tick） |
//! | `durationTicks` | 由素材全长换算 | 摆放时值（tick，`>= 1`）；这是**剪辑边界**（硬切） |
//! | `placementId` | 由 `(片段, 音轨, 起点)` 确定性派生 | 摆放的显式身份 |
//! | `muted` | `false` | 摆放是否静音 |
//!
//! 三条刻意的口径：
//!
//! 1. **不给 `trackId` 就不许给其余四个**（`INVALID_PARAMETER_RANGE` +
//!    `data.reason = "placementWithoutTrack"`）：没有轨道就无处摆放，静默忽略会让
//!    调用方以为片段已经落轨；
//! 2. **时值缺省是"素材全长"**：`ceil(frames * PPQ * bpm / (sampleRate * 60))`（唯一实现
//!    [`yeban_model::time_math::frames_to_ticks_ceil`]，`#248` 前它在本模块的
//!    `render_math` 里还有一份逐字副本）。向上取整保证尾部的不足一 tick
//!    不被切掉；工程速度不可用时**明确拒绝**，而不是写一个会被模型层拒掉的 `0`；
//! 3. **确认（幂等）按"片段 + 摆放"两段各自判定**：片段逐字段相同就不重复登记，
//!    摆放逐字段相同就不重复摆放。两次调用因此**一位都不改**（`unchanged: true`）。
//!    同身份但内容不同（片段或摆放）一律 `CONFLICT`。
//!
//! 两条 `Op` 在**同一次提交**里按 `AddClip` → `AddClipPlacement` 的顺序施加
//! （`undo_session::commit` 用 `Op::Batch` 包住它们，模型层的 `Batch` 是顺序施加 +
//! 整体原子），因此"片段还没进池子就先摆放"这个中间态不可能被观察到。
//!
//! ### 操作来源：`OpOrigin::McpEdit`（不再借 `Import`）
//!
//! 本工具**直接**在活跃工程上落一条片段、**不**创建提案 ⇒ 作者标签是
//! [`OpOrigin::McpEdit`]（"MCP 代理的直接编辑"）。此前借的 `Import`
//! （"外部工程/格式导入"）描述的不是"代理直接改活跃工程"这件事。
//! `agent_name` 取 [`super::AGENT_NAME`]（与 `UndoState.author` 同源）。
//! 契约**已承认**该分支（`origin.oneOf[2]` = `McpEdit`，第 82 轮起）。
//!
//! ### 撤销**不**回收 CAS 池里的字节（如实登记的边界）
//!
//! 会话 CAS 池（`assets/{sha256}`）的字节**不是** `Op` 的载荷 —— 模型的 `Op` 全集里
//! 没有任何资产变体（实测 29 个变体，`SetAsset` / `DeclareAsset` 都不存在）。于是：
//!
//! - 内容寻址 ⇒ 重复导入**同一份字节**幂等（池里只有一条），"孤儿字节"因此是可收敛的；
//! - 但 `AddClip` 的逆**不会**删掉池里的字节 ⇒ 撤销后保存会把一份未被引用的资产写进容器。
//!   这是模型的缺口（needs-2，**仍开着**），本工具**如实**在响应的 `notes` 里写出来，
//!   而不是假装撤销把一切都收回去了。
//!
//! ## ⭐ 工程层许可判定（`MUST-GATE-014` 的"仅限"在**工程文档层**的执行）
//!
//! `license` **不只是留痕**：它必须在白名单里，否则**结构化拒绝**
//! （`licenseNotAllowed`，回显该值与白名单）。
//!
//! - 白名单**现读** `assets/samples/manifest.json` 的 `licence_whitelist`
//!   （⛔ 本层**不手抄**：手抄清单会漂移，第 44 条）；
//! - ⚠ **清单读不到／结构不对 ⇒ 结构化拒绝**（`licenseWhitelistUnavailable`），
//!   ⛔ **绝不静默放行** —— 那会把"读不到"变成"全部合规"，是一处**静默的合规失效**；
//! - 非商用许可（如 `CC-BY-NC-*`）一律不在白名单里 ⇒ 拒绝。
//!
//! 历史：清单层那个同型洞**曾经**存在（`scripts/gates/validate_schemas.py` 的注释
//! 逐字记着"塞一条 `CC-BY-NC-SA` 仍 `EXIT=0`，因为当时全仓没有任何代码读它"）；
//! 本形态把**工程层**那一半补上。
//!
//!   ⭐ `needs-3`（"工程 `assets` 索引没有 `Op` ⇒ 只登记片段、不写索引"）**已关闭**：
//!   模型补齐了 [`Op::SetAsset`] / [`Op::RemoveAsset`]，本工具现在在**同一个批**里
//!   声明索引项，且那条索引项由 `yeban_decode::asset_index` 产出（⛔ 不手抄字段）。
//!
//! ## 幂等（按**内容与意图**，不靠幂等键）
//!
//! 片段身份缺省由 `(来源, 名字, 增益)` **确定性派生**（[`super::extension_pure::clip_label`]），
//! 因此重复导入同一意图会命中**同一条** `clip_pool` 记录：
//!
//! | 情形 | 结果 |
//! | :--- | :--- |
//! | 池里没有该身份 | 真登记（一条 `Op::AddClip`） |
//! | 池里有**逐字段相同**的条目 | `created: false` + `unchanged: true`，**一位都不改** |
//! | 池里有同身份但**内容不同**的条目 | `CONFLICT`（绝不静默覆盖别人的片段） |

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
use crate::tools::ToolResponse;

/// 一次音频导入的**完整只读规划**（`dryRun` 与真做共用）。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioImport {
    /// 将要（或已经）登记进 `clip_pool` 的条目。
    pub clip: ClipPoolEntry,
    /// 将要提交的领域操作（**顺序即施加顺序**：`AddClip` 在 `AddClipPlacement` 之前）。
    ///
    /// 空 = 片段与摆放都已逐字段存在（幂等命中，一位都不改）。
    pub ops: Vec<Op>,
    /// 将要（或已经）落到轨道上的摆放；`None` = 本次没有要求摆放。
    pub placement: Option<ClipPlacement>,
    /// 摆放的目标音轨（`placement.is_some()` 时必定 `Some`）。
    pub placement_track: Option<EntityId>,
    /// 摆放时值是否由**素材全长**换算而来（`false` = 调用方显式给出）。
    pub placement_duration_derived: bool,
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
    ///
    /// 与 `unchanged` 分开：片段已存在、只补一次摆放时 `created` 是 `false` ——
    /// 那一次调用没有新建任何片段，把它报成 `created` 会让调用方以为池里多了一条。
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

    /// 本次是否一位都不改（片段与摆放都已逐字段存在）。
    #[must_use]
    pub fn unchanged(&self) -> bool {
        self.ops.is_empty()
    }

    /// 响应的 `data`（`dryRun` 预览与真做**共用这一个函数**）。
    ///
    /// # Errors
    ///
    /// 摘要序列化失败 → `IO_ERROR`。
    pub fn data(&self) -> Result<Value, Fault> {
        let (asset, gain_db) = self.asset_ref()?;
        Ok(serde_json::json!({
            "imported": true,
            "created": self.clip_created(),
            "unchanged": self.unchanged(),
            "clip": {
                "clipId": self.clip.id.to_canonical_string(),
                "name": self.clip.name.clone(),
                "asset": asset,
                "gainDb": gain_db,
                "contentKind": "Audio",
            },
            "placement": self.placement_value(),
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
            "projectDigestBefore": self.digest_before.clone(),
            "projectDigestAfter": self.digest_after.clone().map_or(Value::Null, Value::from),
            "notes": notes(
                self.bytes.is_some(),
                self.placement.as_ref().map(|_| self.placement_created()),
            ),
        }))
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

/// 生效的 `PcmBudget`（**唯一**来源：`yeban_decode::DecodeOptions::default()`）。
///
/// 刻意**不**在这里抄一份数字：预算由 `yeban-decode` 的模块文档推导，抄一份必然漂移。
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
///
/// `placement_created` 是**三态**：`None` = 本次没要求摆放，`Some(true)` = 本次真的提交了
/// `Op::AddClipPlacement`，`Some(false)` = 摆放已逐字段存在（未重复提交）。
/// 用三态而不是"要求了就写提交"：后者会在幂等重放时**谎报**一次提交。
fn notes(registered_bytes: bool, placement_created: Option<bool>) -> Vec<&'static str> {
    let mut notes = vec![
        "CAS 池的字节不是 Op 的载荷 (模型 Op 全集没有资产变体) ⇒ 撤销 clip_pool 条目不会回收池里的字节 (needs-2)",
        "工程 assets 索引 (许可/原路径/字节数) 由本工具在同一批里声明 (Op::SetAsset, old_asset=None = 创建) ⇒ 许可留痕 (MUST-GATE-014) 与片段一起落地、一起撤销; 撤销**不**回收 CAS 池里的字节 (needs-2 仍开着)",
    ];
    if registered_bytes {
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
        None => {
            notes.push("本次没有要求摆放 (未给 trackId) ⇒ 片段只在 clip_pool 里, 渲染不会遍历到它")
        }
    }
    notes
}

/// 规划一次音频导入（只读；`dryRun` 走的就是它）。
///
/// # Errors
///
/// - 来源形状非法（两个都给/都不给）→ `INVALID_PARAMETER_RANGE`；
/// - 池里没有该资产 → `ENTITY_NOT_FOUND`；
/// - 磁盘文件不存在 → `FILE_NOT_FOUND`；读失败 → `IO_ERROR` / `DISK_FULL`；
/// - 解码失败 → `RENDER_FAILED`（+ `data.decodeError` 分类）；
/// - 超出 `PcmBudget` → `INVALID_PARAMETER_RANGE`（+ `data.budget = true`）；
/// - **声道数 > 2** → `INVALID_PARAMETER_RANGE`（+ `data.reason = "unsupportedChannelLayout"`、
///   `data.channels`、`data.supported = [1, 2]`）：渲染层只支持单/双声道（不做丢声道降混），
///   在这里就拒，⛔ 不让坏资产先落盘、到导出才失败（T-FIX-375）；
/// - 同身份但内容不同的片段已存在 → `CONFLICT`；
/// - 摆放形状非法（给了 `startTick`/`durationTicks`/`placementId`/`muted` 却没给 `trackId`、
///   `durationTicks == 0`、工程速度无法换算时值）→ `INVALID_PARAMETER_RANGE`；
/// - 摆放的目标音轨不存在 → `TRACK_NOT_FOUND`；同身份但内容不同的摆放已存在 → `CONFLICT`；
/// - 增益/身份形状非法 → `INVALID_PARAMETER_RANGE`。
pub fn plan(
    project: &YebanProjectV1,
    assets: &dyn AssetStore,
    arguments: &Map<String, Value>,
) -> Result<AudioImport, Fault> {
    let name = arguments
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| Fault::invalid_param_msg("`name` 必须是字符串"))?;
    let asset_hash_arg = arguments.get("assetHash").and_then(Value::as_str);
    let path_arg = arguments.get("path").and_then(Value::as_str);
    let source = extension_pure::select_import_source(asset_hash_arg, path_arg).map_err(
        |error| match error {
            extension_pure::SourceSelectionError::Neither => {
                fault_json!(invalid_param, error.message(), "reason": "sourceMissing")
            }
            extension_pure::SourceSelectionError::Both => {
                fault_json!(invalid_param, error.message(), "reason": "sourceAmbiguous")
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

    // ---- 取字节 + 解码（两条来源都要真的解码一遍） ----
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
                        "hint": "`assetHash` 只接受**已经在**会话 CAS 池里的资产",))
            );
            let facts = decode_and_measure(existing, &format!("资产 {}", hash.as_str()))?;
            // ⭐ 真实的 `AssetMetadata` 由 `yeban-decode` 的那条链产出（⛔ 本层不手抄字段）。
            // `original_path` 取寻址用的来源标签（内容寻址 ⇒ 路径只留痕、不参与寻址）。
            // ⭐ T-FIX-755：`asset_index` 只填 CAS 的基本字段；实测帧数 / 采样率
            // 由本层补进 T-FIX-742 新增的两个 Option 字段，否则工程索引里
            // 这条资产没有媒体长度（⛔ 不另造字段、不猜值）。
            let mut index = asset_index(existing, &format!("asset:{}", hash.as_str()), license);
            index.frames = Some(facts.frames);
            index.sample_rate = Some(facts.sample_rate);
            let declared = project.assets.contains_key(&hash);
            // ⚠ `AssetHash` **不是 `Copy`**：来源标签必须在把 `hash` 移进元组**之前**算好
            // （否则 `hash.as_str()` 就是"borrow of moved value"，CI 的 E0382 实测抓过）。
            let source_ref = format!("asset:{}", hash.as_str());
            (None, facts, hash, source_ref, declared, index)
        }
        ImportSource::DiskPath => {
            let text = path_arg.unwrap_or_default();
            let bytes =
                super::store::read_bounded(std::path::Path::new(text), 512 * 1024 * 1024, text)?;
            let facts = decode_and_measure(&bytes, &format!("文件 {text}"))?;
            // ⭐ 同上：索引项由 `yeban-decode` 的 `asset_index` 产出；它内部的
            // `AssetHash::of_bytes(bytes)` 与下面这次的哈希算式**同一个**（内容寻址）。
            // ⭐ T-FIX-755：CAS 复用分支同形态 —— 同一份 facts 的两个读数也补进索引。
            let mut index = asset_index(&bytes, text, license);
            index.frames = Some(facts.frames);
            index.sample_rate = Some(facts.sample_rate);
            // 内容寻址: 哈希由**字节**算出, 不接受调用方声明 (与 `Domain::put_asset` 同一口径)。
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

    // ---- 片段身份（显式或确定性派生） ----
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
        },
    };

    // ---- 摆放（可选；`trackId` 一给就摆放） ----
    // ⭐ T-FIX-375：**导入即拒**多声道素材。渲染层只支持 1–2 声道（且明文
    // 不做丢声道的静默降混）⇒ 4 声道这类资产一旦放进来，整个工程到
    // `yeban_render_master` 才 RENDER_FAILED，且失败载荷只带资产哈希。
    // 这里在**任何 op 之前**拒绝，工程一位不改。
    if facts.channels > 2 {
        return Err(fault_json!(invalid_param, format!(
                "素材是 {} 声道，渲染层只支持 1–2 声道（导入即拒，工程未改动）",
                facts.channels
            ), "reason": "unsupportedChannelLayout",
                "channels": facts.channels,
                "supported": [1, 2],));
    }

    let placement = plan_placement(project, arguments, clip_id, &facts)?;

    // ---- 幂等 / 冲突（按内容与意图，不靠幂等键；片段与摆放各自判定） ----
    let mut ops: Vec<Op> = Vec::new();
    match project.clip_pool.get(&clip_id) {
        Some(existing) if *existing == clip => {
            // 逐字段相同 ⇒ 不重复登记。
        }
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
            Some(existing) if *existing == request.placement => {
                // 逐字段相同 ⇒ 不重复摆放。
            }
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

    // ---- ⭐ 资产索引声明（与 `AddClip` **同一个 `ops` 批**） ----
    //
    // ⭐ 为什么必须在**同一个批**里：`clip_pool` 条目引用一个 CAS 哈希，而
    // `project.assets` 是那条哈希的**索引留痕**（许可/原路径/字节数，`MUST-GATE-014`
    // 要求逐条可查）。分两次提交会留下"池里有条目、索引没留痕"的**半态**，
    // 且要两次撤销。放进同一个 `Batch` ⇒ 一步撤销、半态不可观察。
    //
    // ⚠ 撤销**仍不回收 CAS 池里的字节**（那是模型的已知边界 `needs-2`：`Op` 全集里
    // 没有资产**字节**变体，字节住在容器层）—— 本步只让**索引**随片段一起可逆。
    if !declared_in_index {
        // `old_asset: None` = 本工程尚未声明过它（创建态，与 `SetScene { old_scene: None }` 同型）。
        ops.push(Op::SetAsset {
            asset_hash: asset.clone(),
            old_asset: None,
            new_asset: index.clone(),
        });
    } else if let Some(existing) = project.assets.get(&asset) {
        // ⚠ 已经声明过：**逐字段**比对，⛔ 不静默覆盖别人的许可留痕。
        if *existing != index {
            return Err(fault_json!(conflict, format!(
                    "工程已声明过资产 {}, 但索引项与本次导入不同 \
                     (许可/原路径/字节数是留痕, ⛔ 不静默覆盖)",
                    asset.as_str()
                ), "asset": asset.as_str(),
                    "reason": "assetDeclaredDifferently",
                    "existing": serde_json::to_value(existing).unwrap_or(Value::Null),
                    "requested": serde_json::to_value(&index).unwrap_or(Value::Null),
                    "hint": "同一个哈希的索引用途是**许可留痕**; 要改许可请显式改, \
                             ⛔ 不要让一次导入顺手改掉它",));
        }
        // 逐字段相同 ⇒ 幂等命中，不重复声明。
    }

    let mut digest_after = None;
    if !ops.is_empty() {
        // 与 `undo_session::commit` **同一口径**：`Batch` 是按顺序施加的，
        // 因此这里也按顺序施加，好让预览的预测逐字节等于真做后的实测摘要。
        let mut simulated = project.clone();
        for op in &ops {
            op.apply(&mut simulated)
                .map_err(|error| error::from_model("音频片段登记模拟", &error))?;
        }
        simulated
            .validate()
            .map_err(|error| error::from_model("音频片段登记校验", &error))?;
        digest_after = Some(digest_of(&simulated)?);
    }

    Ok(AudioImport {
        clip,
        ops,
        placement_track: placement.as_ref().map(|request| request.track),
        placement: placement.as_ref().map(|request| request.placement),
        placement_duration_derived: placement
            .as_ref()
            .is_some_and(|request| request.duration_derived),
        source,
        source_ref,
        asset,
        bytes,
        declared_in_index,
        facts,
        digest_before: digest_of(project)?,
        digest_after,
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

/// 读摆放实参并构造摆放载荷（`trackId` 不给 ⇒ `None`；给了 ⇒ 四个兄弟实参才有意义）。
///
/// 形状判定是**严格**的：给了 `startTick` / `durationTicks` / `placementId` / `muted`
/// 却不给 `trackId` 一律 `INVALID_PARAMETER_RANGE`（`data.reason = "placementWithoutTrack"`）——
/// 静默忽略会让调用方以为片段已经落轨。
fn plan_placement(
    project: &YebanProjectV1,
    arguments: &Map<String, Value>,
    clip_id: EntityId,
    facts: &DecodeFactsValue,
) -> Result<Option<PlacementRequest>, Fault> {
    let start_raw = arguments.get("startTick");
    let duration_raw = arguments.get("durationTicks");
    let placement_id_raw = arguments.get("placementId");
    let muted_raw = arguments.get("muted");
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
    // 目标音轨必须**真的存在**（`TrackNotFound`），且它的 `clips` 是摆放的落点。
    project
        .track(&track)
        .map_err(|error| error::from_model("摆放的目标音轨", &error))?;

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
    let placement = ClipPlacement {
        id: placement_id,
        clip_id,
        start_tick,
        duration_ticks,
        // 循环配置是模型的**必需**子结构 [ADR-0001 D43]：缺省 = 关闭（不重复）。
        // ⭐ `#241` 之后渲染器**真的展开**循环；但本工具的四个摆放实参是既有
        // 工具契约（与 `schemas/**` 同步），循环旋钮放在 `yeban_edit_notes` 的
        // `placement` 上（`loopEnabled` / `loopStartTick` / `loopEndTick`）。
        loop_config: LoopConfig::default(),
        muted: parse_optional_bool("muted", muted_raw)?.unwrap_or(false),
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    };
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

/// 解码容器字节，并读回事实（**不**保留 PCM）。
/// 读仓库许可白名单（`assets/samples/manifest.json` 的 `licence_whitelist`）。
///
/// ⭐ **现读**（⛔ 不手抄）：白名单的**唯一权威**是清单文件本身，
/// `scripts/gates/validate_schemas.py:186-210` 已经强制它与根清单的
/// `allowed_licenses` 一致或为其子集 ⇒ 读这一份**不新增歧义**。
///
/// ⚠ **任何失败路径都⛔ 不许放行**：路径不存在／读失败／不是合法 JSON／
/// `licence_whitelist` 缺失或为空或含非字符串 ⇒ 一律 `Err`，
/// 由调用方转成**结构化拒绝**（`licenseWhitelistUnavailable`）。
fn read_licence_whitelist() -> Result<Vec<String>, Fault> {
    read_licence_whitelist_from(&licence_manifest_path())
}

/// 资产清单的路径（`assets/samples/manifest.json`，由仓库根拼出）。
fn licence_manifest_path() -> std::path::PathBuf {
    repo_root()
        .join("assets")
        .join("samples")
        .join("manifest.json")
}

/// [`read_licence_whitelist`] 的**可注入路径**版本（判据据此钉住全部失败路径）。
///
/// ⚠ 抽成独立函数**不是为了多一条代码路径**，而是为了让"读不到必须拒绝"这件事
/// **可判**：产线入口 [`read_licence_whitelist`] 只是把真实路径传进来。
fn read_licence_whitelist_from(manifest: &std::path::Path) -> Result<Vec<String>, Fault> {
    let text = std::fs::read_to_string(manifest).map_err(|error| {
        whitelist_unavailable(&format!("读不到资产清单 {}: {error}", manifest.display()))
    })?;
    let parsed: Value = serde_json::from_str(&text).map_err(|error| {
        whitelist_unavailable(&format!(
            "资产清单 {} 不是合法 JSON: {error}",
            manifest.display()
        ))
    })?;
    let list = parsed
        .get("licence_whitelist")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            whitelist_unavailable(&format!(
                "资产清单 {} 里没有 `licence_whitelist` 数组",
                manifest.display()
            ))
        })?;
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        let text = entry.as_str().ok_or_else(|| {
            whitelist_unavailable(&format!(
                "资产清单 {} 的 `licence_whitelist` 里有非字符串项",
                manifest.display()
            ))
        })?;
        out.push(text.to_owned());
    }
    if out.is_empty() {
        return Err(whitelist_unavailable(&format!(
            "资产清单 {} 的 `licence_whitelist` 是空数组",
            manifest.display()
        )));
    }
    Ok(out)
}

/// 仓库根：由 `CARGO_MANIFEST_DIR` 反推（与 `undo_session::production_source_roots` 同法）。
fn repo_root() -> std::path::PathBuf {
    // T-FIX-1979：发行包无源码树 ⇒ 运行时按可执行文件/安装资源目录解析，
    // ⛔ 不把编译期构建机路径放进清单定位与错误信息。
    crate::domain::sample_roots::runtime_asset_root()
}

/// 白名单不可用（读不到／结构不对）⇒ **结构化拒绝**（⛔ 绝不放行）。
fn whitelist_unavailable(detail: &str) -> Fault {
    fault_json!(invalid_param, format!("许可白名单不可用 ⇒ 拒绝本次导入: {detail}"), "reason": "licenseWhitelistUnavailable",
            "detail": detail,
            "hint": "白名单在 `assets/samples/manifest.json` 的 `licence_whitelist`;                      读不到它时**拒绝**而不是放行 (⛔ 不许把读不到变成全部合规)",)
}

/// 工程层许可判定：`licence` 必须在白名单里，否则**结构化拒绝**。
///
/// `MUST-GATE-014` 的规范逐字是"仅限 CC0/CC-BY/MIT 协议"——**"仅限"是限制**，
/// ⛔ 不是"上报" ⇒ 不在白名单就拒。回显该值与白名单，便于调用方自纠。
/// ⚠ 它是**两处通路共用的唯一判定**（`yeban_import_audio` 的**创建/声明**
/// 与 `yeban_edit_notes` 的 `setAsset` **更新**）⇒ 引成 `pub` 让后者复用，
/// ⛔ **不复制第二份**（那会变成两套真相）。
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
///
/// | 变体 | 码 | 理由 |
/// | :--- | :--- | :--- |
/// | `Io(_)` | `FILE_NOT_FOUND` / `DISK_FULL` / `IO_ERROR`（[`error::code_for_io`]） | 真的是 I/O 失败 |
/// | `Budget(_)` | `INVALID_PARAMETER_RANGE` + `data.budget = true` | `PcmBudget` 是**请求侧**的上限闸门（"这份素材超出可导入的尺寸/时长"），不是解码器故障 |
/// | 其余 | `RENDER_FAILED` + `data.decodeError` | 与 `yeban_render_master` 的音频片段路径**同一个**口径（畸形流/不支持的容器/空流…） |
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

/// 读 `gainDb` 实参（缺省 0.0；必须有限）。
fn parse_gain(arguments: &Map<String, Value>) -> Result<f32, Fault> {
    let raw = some_or_return!(arguments.get("gainDb"), Ok(0.0));
    let value = raw
        .as_f64()
        .ok_or_else(|| Fault::invalid_param_msg("`gainDb` 必须是数字"))?;
    #[allow(clippy::cast_possible_truncation)]
    let value = value as f32;
    if !value.is_finite() {
        return Err(Fault::invalid_param(
            format!("`gainDb` 必须有限, 实际 {value}"),
            // 与 `automation::parse_point` 同一口径：`reason` 让"是**哪一道**闸门拒的"
            // 机器可读（`InvalidParameterRange` 还被别的闸门共用）。
            serde_json::json!({
                "field": "gainDb",
                "value": value,
                "reason": "nonFiniteValue",
            }),
        ));
    }
    Ok(value)
}

/// 读一个 `EntityId` 实参。
fn parse_entity(field: &str, text: &str) -> Result<EntityId, Fault> {
    use std::str::FromStr as _;
    EntityId::from_str(text)
        .map_err(|error| Fault::invalid_param_msg(format!("`{field}` 不是合法 ULID: {error}")))
}

/// 工程内容摘要（与 `Domain::project_digest` 同口径）。
fn digest_of(project: &YebanProjectV1) -> Result<String, Fault> {
    let json = super::store::serialize_project(project)?;
    Ok(super::store::digest_of(json.as_bytes()))
}

/// **施加**一次音频导入：先登记 CAS 字节（内容寻址），再提交领域操作
/// （`AddClip` 与可选的 `AddClipPlacement`，**同一次提交**）。
///
/// 顺序是刻意的：**先**把字节放进池子，**再**提交引用它的片段。反过来会让"片段已经存在、
/// 字节还没到"的窗口存在（渲染那一刻会得到一个缺字节的资产）。
///
/// # Errors
///
/// - 没有活跃工程 → `NO_ACTIVE_PROJECT`；
/// - 池登记失败 → 既有领域失败；
/// - 提交被撤销会话拒绝 → 既有映射；
/// - 真实摘要与预览预测不一致 → `CONFLICT`。
pub fn apply(domain: &mut super::Domain, import: &AudioImport) -> Result<ToolResponse, Fault> {
    // 1) 登记字节（只改内存; 持久化发生在下一次 `yeban_save_project`）。
    if let Some(bytes) = &import.bytes {
        let hash = domain.put_asset(bytes.clone())?;
        if hash != import.asset {
            return Err(
                fault_json!(conflict, "登记进 CAS 池的字节与计划里的资产哈希不符", "planned": import.asset.as_str(),
                    "actual": hash.as_str(),),
            );
        }
    }
    // 2) 提交片段（与摆放，如果有）—— 唯一会改工程文档的那一步。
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
            super::undo_session::commit(
                graph.make_mut(),
                &mut active.project,
                undo,
                super::CommitRequest {
                    now_ms,
                    // `McpEdit` = "MCP 代理的直接编辑"：本工具在活跃工程上直接落一条
                    // 片段（以及它的摆放），**不**创建提案 ⇒ `McpProposal` 不适用。
                    // （此前借的 `Import` 描述的是"外部工程/格式导入"，不是这件事。）
                    origin: OpOrigin::McpEdit {
                        agent_name: super::AGENT_NAME.to_owned(),
                    },
                    message: format!("import_audio {} ({})", import.clip.name, import.source_ref),
                    ops: import.ops.clone(),
                },
            )
            .map_err(super::undo_refusal_to_fault)?;
        }
        // 预测必须等于真实。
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
    let mut data = import.data()?;
    if let Value::Object(map) = &mut data {
        map.insert("applied".to_owned(), Value::from(!import.ops.is_empty()));
        map.insert(
            "assetPoolSize".to_owned(),
            Value::from(domain.asset_count()),
        );
        map.insert("commitCount".to_owned(), Value::from(domain.commit_count()));
    }
    Ok(ToolResponse::success(data))
}
