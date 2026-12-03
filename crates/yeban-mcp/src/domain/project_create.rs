//! "从零建一个可渲染的工程"—— `yeban_open_project` 的 **`create: true`** 分支
//! [MCP-TOOL-001]。
//!
//! ## 为什么放在 `yeban_open_project` 而不新增工具
//!
//! 交付形态是"从一个**不存在的路径**开始"（`ADR-0001` D46 的扩张原则：
//! 先扩既有工具的参数，只有确实不合适才新增工具）。`yeban_open_project` 已经拥有
//! 三样本能力需要的东西：`path` 实参、`.yeban.lock` 的取锁协议、以及"打开后成为
//! 会话活跃工程"的落点。`create: true` 因此是"打开一个**新建的**工程"，
//! 不是第二个入口 ⇒ `TOOL_COUNT` 保持 **17**、契约的
//! `definitions.ToolCall.properties.name.enum` 一字不动、没有任何新工具 ID。
//!
//! ## ⚠ 本模块**不**改模型层：主总线身份**不是**任何 `Op` 的载荷
//!
//! 逐条事实（`crates/yeban-model/src/ops.rs`）：
//!
//! - [`Op::AddTrack`] 的前置条件是"音轨自校验通过 + `id` 不重复"（`ops.rs:634`），
//!   它的 `apply` 只做 `doc.insert_track(...)`（`ops.rs:1329`）——
//!   **一次都不写** `master_bus_track_id`；
//! - [`Op::AddRoutingNode`] 只往 `routing_graph.nodes` 里插一个身份（`ops.rs:679`）；
//! - [`Op::ConnectRouting`] 只检查"两端都在 `nodes` 里"再插一条边（`ops.rs:703`）；
//! - 全仓 `grep -rn "master_bus_track_id" crates/yeban-model/src/ops.rs` 的 5 处命中里，
//!   唯一的**写入**是测试夹具（`ops.rs:1820`），其余都是**读**（`ops.rs:645` 的
//!   `RemoveTrack` 前置条件 + `ops.rs:3287` 起的属性测试取样）。
//!
//! ⇒ 模型层的 `Op` 全集**无法**表达"把某条音轨设成主总线"。本能力因此与模型的
//! 既有样本构造器（`yeban_model::samples::filled_project()` /
//! `demo_project()`，两者都直接写 `master_bus_track_id`）走**同一条**口径：
//! **模板文档在作者手里定型**，随后的内容改动才走 `Op`。
//! 这条边界在 `docs/ledger/feature-alignment.md` 登记，本线**没有**新增 `Op` 变体
//! （那要同步 `ops.rs` + `schemas/ops.schema.json` + `error.rs` 穷举映射 + showcase）。
//!
//! ## 建出来的规范形态（默认值，全部字段都是确定性的）
//!
//! ```text
//! id                  = deterministic_id("project:id:{title}:{path}")  ← 非零、按标题+路径派生
//! master_bus_track_id = deterministic_id("project:{title}:master")
//! time_signature      = 实参 timeSignature (缺省 4/4)   ← 只在这里能设
//! tracks[master]      = TrackV3 { kind: Master, name: "Master" }
//! routing_graph.nodes = [master]                     ← 主总线**已在图里**
//! routing_graph.edges = []                           ← 还没有任何声部
//! tracks[track-0]     = TrackV3 { kind: Midi, name: "Track 1", volume_db: −12.0 }
//! clip_pool[clip-0]   = ClipContent::Midi { 4 个音符 (C4 D4 E4 G4, 各 1 拍) }
//! tracks[track-0].clips[placement-0] = 起点 0, 时值 1 小节 (由拍号算出: 4/4 = 3840, 3/4 = 2880)
//! routing_graph.edges[edge-0] = track-0 → master (TrackToBus)
//! ```
//!
//! 三条刻意的口径：
//!
//! 1. **主总线装进 `routing_graph.nodes`**：`render_master` 的
//!    `RenderPlan::compile` 要求 `master` 在节点表里（`yeban-render` 的
//!    `RenderError::MasterNotInGraph`，`render.rs:444`），而
//!    `propose_section` 又会**跳过**已经在节点表里的主总线
//!    （`section_build.rs:945` 的 `if !project.routing_graph.nodes.contains(&bus)`）
//!    —— 两个前提因此同时被满足，且不会产生"重复节点"的 `DUPLICATE_ENTITY_ID`；
//! 2. **默认给内容**：一条 MIDI 轨 + 4 个音符 + 一拍一音的摆放。没有内容的工程
//!    渲染必然 `RENDER_FAILED`（"工程里没有可渲染的内容 (0 帧)"，
//!    `render.rs:1192`），那样"可渲染"就只是句口号；
//! 3. **`propose_section` 仍然要材料**：它要求 `clip_pool` 里至少有一条
//!    MIDI 片段（`section_build.rs:818`，缺了报 `CLIP_NOT_FOUND`）。
//!    默认的 `clip-0` 就是配器骨架的第一份材料 —— 新建之后 `propose_section`
//!    可以直接跑，不需要先绕 `yeban_import_audio`（那个工具只登记 **Audio**
//!    片段，`import_audio.rs:23`，永远满足不了 MIDI 材料的要求）。
//!
//! ## 幂等 / 安全：已存在的文件**明确拒绝**
//!
//! 与 `yeban_save_project` 的语义对齐（那个工具是"刷盘到**当前**工程路径"，
//! 本工具是"写一个**新**文件"）：
//!
//! - `create: true` 且目标路径**已存在** ⇒ `CONFLICT`（`ADR-0001` D25 的 20 值联集里
//!   的既有码），`data.reason = "projectAlreadyExists"`。**绝不**静默覆盖；
//! - `create: true` 与 `readOnly: true` 同给 ⇒ `INVALID_PARAMETER_RANGE`
//!   （只读地新建一个文件是自相矛盾的要求）；
//! - 落盘仍走**唯一**入口 `store::write_project_atomic`（同目录临时文件 + `fsync` +
//!   `rename`，`ARCH-SEC-004`），本模块不自己拼 ZIP、也不自己写盘。
//!
//! ## 拍号（`arguments.timeSignature`）：模板字段里最后一个"谁也设不了"的值
//!
//! `YebanProjectV1::time_signature` 是模型层一等字段，`validate()` 真的判它，
//! 而且**已有四个消费者**：本 crate 的 `section_build::ticks_per_bar`（配器段落长度）、
//! `export_midi`（SMF 的拍号元事件）、`engine_state`（会话读数）、以及宿主的
//! 小节/时间码投影。但模型 `Op` 全集里**没有**写它的变体 ⇒ 模板层（本模块）是唯一
//! 的落点，而在加 [`TIME_SIGNATURE_PARAM`] 之前，工具面建出来的工程**恒为 `4/4`**。
//!
//! 因此本模块同时修掉一处同族缺陷：种子摆放的"一小节"不再写死 `PPQ * 4`，而是走
//! [`super::section_build::ticks_per_bar`] —— 那是"每小节多少 tick"的**唯一**算法。
//! 缺省路径（不给 `timeSignature`）在 `4/4` 下逐字节等于接线之前的行为。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value};
use yeban_model::project::{MAX_BPM, MIN_BPM};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, MidiNote, Op, RoutingEdge,
    RoutingGraph, RoutingKind, TimeSignature, TrackKind, TrackV3, YebanProjectV1,
};

use super::error::Fault;
use super::ids::deterministic_id;
use super::section_build;
use crate::tools::ErrorCode;

/// 本能力的规范 ID（只用于响应 `data` 与台账的注记，**不新增工具 ID**）。
pub const SPEC_ID: &str = "MCP-TOOL-001";

/// 默认轨道数（1 条 MIDI 轨 + 模板自带的主总线）。
pub const DEFAULT_TRACK_COUNT: u64 = 1;

/// `trackCount` 的上限。
///
/// 与 `section_build::MAX_PARTS` 同源（"一个段落最多几个声部"），
/// 因此不会出现"建得出来、配不出来"的工程。
pub const MAX_TRACK_COUNT: u64 = section_build::MAX_PARTS as u64;

/// 默认种子音符：`(音高, 时值 tick)` —— C4 D4 E4 G4，各 1 拍（960 PPQ）。
pub const DEFAULT_SEED_NOTES: [(u8, u64); 4] = [(60, 960), (62, 960), (64, 960), (67, 960)];

/// `create: true` 时的**拍号**实参名（`arguments.timeSignature`，可选；缺省 = `4/4`）。
///
/// 为什么必须在这里给一条通路：`YebanProjectV1::time_signature` 是模型层的一等字段，
/// 而 `Op` 全集里**没有**写它的变体 —— 因此本模块的模板层是**唯一**能把它落进文档的
/// 地方。缺了这条参数，工具面建出来的每一个工程都只能是 `4/4`：段落长度
/// （本 crate 的 `section_build::ticks_per_bar`）、SMF 的拍号元事件（`export_midi`）
/// 与宿主的时间码全部按一个谁也设不了的值走。
pub const TIME_SIGNATURE_PARAM: &str = "timeSignature";

/// `create: true` 时的**可选最小内容**。
///
/// 全部字段都有默认值 ⇒ `create: true` 单独给就足以产出"可渲染、可配器"的工程。
#[derive(Clone, Debug, PartialEq)]
pub struct CreateConfig {
    /// 工程标题（空串 ⇒ 模型默认 `Untitled`）。
    pub title: String,
    /// 速度（BPM）。`None` ⇒ 模型默认 120。
    pub bpm: Option<f64>,
    /// 拍号（缺省 `4/4` = 模型默认）。
    ///
    /// 与 `bpm` 同一条口径：它是**顶层文档字段**，模型 `Op` 全集写不了它，
    /// 因此只能由模板定型（见 [`TIME_SIGNATURE_PARAM`] 的文档）。
    pub time_signature: TimeSignature,
    /// MIDI 轨道数（`0..=MAX_TRACK_COUNT`，默认 1；`0` = 只建 Master 轨的空工程，
    /// 不建种子轨 / Motif 片段 / 摆放）。
    pub track_count: u64,
    /// 第一个片段的名字（默认 `Motif`）。
    pub clip_name: String,
    /// 种子音符 `(音高 0..=127, 时值 tick >= 1)`；缺省 ⇒ 默认四个音，
    /// 显式空 ⇒ 不建种子片段与摆放（T-FIX-827）。
    pub notes: Vec<(u8, u64)>,
    /// 种子采样器：SFZ 路径（可选；缺省不绑）。有值 ⇒ **只绑第一条种子轨**（Track 1），
    /// `trackCount>1` 时其余轨不绑（T-FIX-1425 明确此口径，不静默全绑也不静默忽略）；
    /// 再由 `plan_create` 走与 `setTrackSampler` 同一条预制自动加载
    /// （设计稿 §2.2/§2.6）；路径存入时按 `setTrackSampler` 同一条口径归一化。
    pub sampler: Option<String>,
}

impl Default for CreateConfig {
    fn default() -> Self {
        Self {
            title: String::new(),
            bpm: None,
            time_signature: TimeSignature::default(),
            track_count: DEFAULT_TRACK_COUNT,
            clip_name: "Motif".to_owned(),
            notes: DEFAULT_SEED_NOTES.to_vec(),
            sampler: None,
        }
    }
}

/// 一次建工程的结果（文档 + 它的一份可复算描述）。
#[derive(Clone, Debug, PartialEq)]
pub struct CreatedProject {
    /// 已通过 `validate()` 的工程文档。
    pub project: YebanProjectV1,
    /// 主总线音轨身份（**非 nil**，且在 `routing_graph.nodes` 里）。
    pub master_bus_track_id: EntityId,
    /// 内容改动批次的规范描述（`AddClip` / `AddClipPlacement` / `AddRoutingNode` /
    /// `ConnectRouting`；给了 `seed.sampler` 时另有 `SetTrackSampler`，以及预制
    /// 自动加载追加的 op——`SetTrackPreset` / `InsertDevice` / `SetMacro` 等，
    /// 只在命中默认预制时出现），用于响应 `data.seed`。
    pub ops: Vec<Op>,
    /// 种子音轨身份（模板建出的内容轨，**不含**主总线），按创建顺序；
    /// `build_with_clock` 收集的 `track_ids` 原样带出，供 `seed_summary`
    /// 报 `seedTrackIds`（此前响应里只有 `trackCount` 计数、没有身份）。
    pub seed_track_ids: Vec<EntityId>,
}

/// 解析拍号实参（`arguments.timeSignature` / `ops[].timeSignature`，可选；
/// 缺省 = 模型默认 `4/4`）。
///
/// ## 写侧接受两种等价形状
///
/// - `"N/D"` 文本（例 `"3/4"`、`"6/8"`）—— 乐手写法，比两键对象更难写错；
/// - `{numerator, denominator}` 对象 —— **`yeban_query_project` 的回读形状**
///   （模型把拍号序列化成对象），客户端可以把回读值原样写回。
///
/// 两种形状最终都落到同一个模型 [`TimeSignature`]，不存在第二份语义。
///
/// ## 两类失败用两个码（形状 ≠ 取值）
///
/// - **形状**错误（其它 JSON 类型 / 没有 `/` / 任一侧不是十进制整数（**不含**
///   空白、符号或小数点）/ 对象缺键或带未知键）⇒ [`ErrorCode::InvalidParameterRange`]，
///   报文给出可照抄的两种示例；
/// - **取值**越界 ⇒ [`ErrorCode::OutOfRange`]。判定它的**唯一**入口是模型层的
///   [`TimeSignature::validate`]（`code_for_model` 已把它映到 `OUT_OF_RANGE`）：
///   本层**不复制**那张"分子 `1..=32` / 分母 `{1,2,4,8,16,32}`"的表，
///   否则它就会成为第二份会漂移的真相。
pub fn parse_time_signature(value: Option<&Value>) -> Result<TimeSignature, Fault> {
    let Some(value) = value else {
        return Ok(TimeSignature::default());
    };
    let signature = match value {
        Value::String(text) => parse_time_signature_text(text)?,
        Value::Object(object) => parse_time_signature_object(object)?,
        other => {
            return Err(invalid(&format!(
                "`timeSignature` 必须是 \"N/D\" 文本 (例: \"3/4\") 或对象 {{\"numerator\":3,\"denominator\":4}}; 实际 `{other}`"
            )));
        }
    };
    signature
        .validate()
        .map_err(|error| super::error::from_model("拍号校验", &error))?;
    Ok(signature)
}

/// 解析 `"N/D"` 文本形状的拍号。
fn parse_time_signature_text(text: &str) -> Result<TimeSignature, Fault> {
    let (numerator, denominator) = text.split_once('/').ok_or_else(|| {
        invalid(&format!(
            "`timeSignature` 必须是 \"N/D\" 文本 (例: \"3/4\") 或对象 {{\"numerator\":3,\"denominator\":4}}, 实际 `{text}`"
        ))
    })?;
    Ok(TimeSignature {
        numerator: time_signature_part(numerator, "分子")?,
        denominator: time_signature_part(denominator, "分母")?,
    })
}

/// 解析 `{numerator, denominator}` 对象形状的拍号（`yeban_query_project` 的回读形状）。
fn parse_time_signature_object(object: &Map<String, Value>) -> Result<TimeSignature, Fault> {
    const KEYS: [&str; 2] = ["numerator", "denominator"];
    let unknown: Vec<&str> = object
        .keys()
        .filter(|key| !KEYS.contains(&key.as_str()))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Err(invalid(&format!(
            "`timeSignature` 对象只接受 numerator/denominator, 未知键: {unknown:?}; 例: {{\"numerator\":3,\"denominator\":4}}"
        )));
    }
    Ok(TimeSignature {
        numerator: time_signature_object_part(object, "numerator", "分子")?,
        denominator: time_signature_object_part(object, "denominator", "分母")?,
    })
}

/// 对象形状的一半：键必须存在且是装得进 `u8` 的非负整数。
fn time_signature_object_part(
    object: &Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<u8, Fault> {
    let value = object.get(key).ok_or_else(|| {
        invalid(&format!(
            "`timeSignature` 对象缺少 {key} (例: {{\"numerator\":3,\"denominator\":4}})"
        ))
    })?;
    let raw = value.as_u64().ok_or_else(|| {
        invalid(&format!(
            "`timeSignature` 对象的 {key} 必须是十进制整数 (例: {{\"numerator\":3,\"denominator\":4}}), 实际 `{value}`"
        ))
    })?;
    u8::try_from(raw).map_err(|_| {
        Fault::domain_with_data(
            ErrorCode::OutOfRange,
            format!("`timeSignature` 的{label}超出 8 位无符号整数范围: {raw}"),
            serde_json::json!({ "component": label, "value": raw }),
        )
    })
}

/// 拍号的一半：十进制整数，且装得进 `u8`。
///
/// 装不进 `u8` 是**取值**失败（`OUT_OF_RANGE`）而不是形状失败 —— `"300/4"` 与
/// `"33/4"` 是同一类错误（数值超出模型允许的集合），不该因为"进制解析器表示不了"
/// 就换一个错误码。
fn time_signature_part(text: &str, label: &str) -> Result<u8, Fault> {
    let raw = text.parse::<u64>().map_err(|_| {
        invalid(&format!(
            "`timeSignature` 的{label}必须是十进制整数, 实际 `{text}`"
        ))
    })?;
    u8::try_from(raw).map_err(|_| {
        Fault::domain_with_data(
            ErrorCode::OutOfRange,
            format!("`timeSignature` 的{label}超出 8 位无符号整数范围: {raw}"),
            serde_json::json!({ "component": label, "value": raw }),
        )
    })
}

/// 解析 `create: true` 的可选实参。
///
/// # Errors
///
/// - `title` / `clipName` 不是字符串，或 `bpm` / `trackCount` 不是数字 ⇒
///   [`ErrorCode::InvalidParameterRange`]；
/// - `bpm` 超出模型区间（`20.0..=999.0`）或非有限 ⇒ `INVALID_PARAMETER_RANGE`
///   （与模型 [`yeban_model::error::ModelError::BpmOutOfRange`] 同一条边界，
///   在这里提前拒绝，避免写下一份 `validate()` 会拒的文档）；
/// - `trackCount` 不在 `0..=MAX_TRACK_COUNT` ⇒ `INVALID_PARAMETER_RANGE`；
/// - `trackCount=0` 时给 `seed.sampler` ⇒ `INVALID_PARAMETER_RANGE`（没有种子轨可绑）；
/// - `notes` 的任一条目形状非法、音高越界、时值为 0 ⇒ `INVALID_PARAMETER_RANGE`；
/// - `timeSignature` 的形状非法 ⇒ `INVALID_PARAMETER_RANGE`、取值越界 ⇒
///   `OUT_OF_RANGE`（两种处置的分界见 [`parse_time_signature`]）。
pub fn parse_config(
    title: Option<&Value>,
    bpm: Option<&Value>,
    time_signature: Option<&Value>,
    track_count: Option<&Value>,
    clip_name: Option<&Value>,
    notes: Option<&Value>,
    sampler: Option<&Value>,
) -> Result<CreateConfig, Fault> {
    let mut config = CreateConfig::default();
    if let Some(value) = title {
        config.title = value
            .as_str()
            .ok_or_else(|| invalid("`title` 必须是字符串"))?
            .to_owned();
    }
    if let Some(value) = clip_name {
        config.clip_name = value
            .as_str()
            .ok_or_else(|| invalid("`seed.clipName` 必须是字符串"))?
            .to_owned();
    }
    if let Some(value) = bpm {
        let bpm = value.as_f64().ok_or_else(|| invalid("`bpm` 必须是数字"))?;
        if !bpm.is_finite() || !(MIN_BPM..=MAX_BPM).contains(&bpm) {
            return Err(invalid(&format!(
                "`bpm` 必须在 {MIN_BPM}..={MAX_BPM}, 实际 {bpm}"
            )));
        }
        config.bpm = Some(bpm);
    }
    config.time_signature = parse_time_signature(time_signature)?;
    if let Some(value) = track_count {
        let count = value
            .as_u64()
            .ok_or_else(|| invalid("`seed.trackCount` 必须是非负整数"))?;
        if count > MAX_TRACK_COUNT {
            return Err(invalid(&format!(
                "`seed.trackCount` 必须在 0..={MAX_TRACK_COUNT}, 实际 {count}"
            )));
        }
        config.track_count = count;
    }
    if let Some(value) = sampler {
        config.sampler = Some(
            value
                .as_str()
                .ok_or_else(|| invalid("`seed.sampler` 必须是字符串"))?
                .to_owned(),
        );
    }
    if let Some(value) = notes {
        let array = value
            .as_array()
            .ok_or_else(|| invalid("`seed.notes` 必须是数组"))?;
        let mut parsed: Vec<(u8, u64)> = Vec::with_capacity(array.len());
        for (index, entry) in array.iter().enumerate() {
            let object = entry
                .as_object()
                .ok_or_else(|| invalid(&format!("`seed.notes[{index}]` 必须是对象")))?;
            let pitch = object
                .get("pitch")
                .and_then(Value::as_u64)
                .ok_or_else(|| invalid(&format!("`seed.notes[{index}].pitch` 必须是非负整数")))?;
            if pitch > 127 {
                return Err(invalid(&format!(
                    "`seed.notes[{index}].pitch` 必须在 0..=127, 实际 {pitch}"
                )));
            }
            let duration = object
                .get("durationTicks")
                .and_then(Value::as_u64)
                .unwrap_or(PPQ);
            if duration == 0 {
                return Err(invalid(&format!(
                    "`seed.notes[{index}].durationTicks` 必须 >= 1"
                )));
            }
            parsed.push((u8::try_from(pitch).unwrap_or(u8::MAX), duration));
        }
        config.notes = parsed;
    }
    // ⭐ T-FIX-1157：`trackCount=0` 时没有种子轨可绑采样器 —— 响亮拒绝，
    // ⛔ 不静默忽略 `seed.sampler`（调用方会以为采样器已绑上）。
    if config.track_count == 0 && config.sampler.is_some() {
        return Err(invalid(
            "`seed.trackCount=0` 时无种子轨可绑：`seed.sampler` 必须与至少一条种子轨同给（trackCount>=1）",
        ));
    }
    Ok(config)
}

/// 一拍（4/4 的一拍）= 一个四分音符 = `PPQ` tick。
const PPQ: u64 = yeban_model::PPQ;

/// ⭐ G6（审计 2026-10-27，`ADR-0026`）：种子 MIDI 轨的出厂电平（dBFS）。
/// 判据与来龙去脉见 `build_with_clock` 里 `Op::AddTrack` 处的注释。
const SEED_TRACK_VOLUME_DB: f32 = -12.0;

/// 从零构造一份"可渲染、可配器"的工程。
///
/// ⭐ `#215`：这是**创建**，因此创建时刻取**恰好一次**写进
/// `metadata.created_at_unix_ms`（时钟来自 [`yeban_model::project::now_unix_ms`]）。
/// 没有这一步时该字段恒为 `0` ⇒ 导出的 BWF `OriginationDate` 永远是 `1970-01-01`
/// （`#214` 已把两条 ASCII 戳改取工程元数据，本函数补上"谁来写这个字段"）。
///
/// # Errors
///
/// - 文档自校验失败（模型层 `validate()` 拒绝）⇒ 对应契约错误码；
/// - 内容批次的前置条件失败 ⇒ 模型层判决（**绝不**写一份半成品）。
pub fn build(config: &CreateConfig, path: &Path) -> Result<CreatedProject, Fault> {
    build_with_clock(config, path, yeban_model::project::now_unix_ms)
}

/// [`build`] 的**可注入时钟**形态：`clock` 只在建模板文档时被读**恰好一次**。
///
/// 判据用它在"次数"上做证：一个计数闭包传进来，`build_with_clock` 返回后计数必须是 1。
/// 同一个 `clock` 值 ⇒ 文档逐字节相同（判据 `building_twice_is_byte_for_byte_identical`）；
/// 两个不同时刻 ⇒ 文档只差 `metadata.created_at_unix_ms` 这一个字段。
///
/// # Errors
///
/// 同 [`build`]。
pub fn build_with_clock(
    config: &CreateConfig,
    path: &Path,
    clock: impl FnOnce() -> u64,
) -> Result<CreatedProject, Fault> {
    // 1. 模板文档（作者定型的那一层）：主总线音轨 + 它在路由图里的节点。
    //
    //    ⚠ 这一步**刻意不经 `Op`** —— 模型 `Op` 全集没有写 `master_bus_track_id`
    //    的变体（模块头逐条列了证据）。身份由 (title|path) 确定性派生，
    //    因此同一个请求（＋ 同一个创建时刻）两次建出的文档逐字节相同。
    let label = if config.title.is_empty() {
        path.display().to_string()
    } else {
        config.title.clone()
    };
    let master_id = deterministic_id(&format!("project:{label}:master"));
    // ⭐ T-FIX-710：工程身份必须是真实非零 EntityId。
    //
    // 派生输入同时含**标题**与**路径**：同一个标题在不同路径下建出的工程不得撞 id
    // （路径是工程在磁盘上的身份，标题只是显示名）。同一请求（＋ 同一创建时刻）
    // 两次调用仍得到同一身份 ⇒ 逐字节确定性判据不变。
    // ⚠ 派生只落在模板文档这一层，⛔ 不走 `Op`（模型 Op 全集无写 project.id 的变体，
    // 与 master_bus_track_id 同一口径）。
    let mut project = YebanProjectV1 {
        id: deterministic_id(&format!("project:id:{}:{}", config.title, path.display())),
        ..YebanProjectV1::default()
    };
    // ⭐ `#215`：创建时刻 —— 本次调用里**唯一**一次取时钟，之后它就在文档里。
    project.record_creation_time(clock());
    project.title = if config.title.is_empty() {
        project.title.clone()
    } else {
        config.title.clone()
    };
    if let Some(bpm) = config.bpm {
        project.bpm = bpm;
    }
    // 拍号：与 `bpm` 同一条口径 —— 顶层文档字段由**模板**定型（模型 `Op` 全集没有
    // 写 `time_signature` 的变体，见 `TIME_SIGNATURE_PARAM` 的文档）。
    project.time_signature = config.time_signature;
    project.master_bus_track_id = master_id;
    project.tracks.insert(
        master_id,
        TrackV3 {
            id: master_id,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.routing_graph = RoutingGraph {
        nodes: vec![master_id],
        edges: BTreeMap::new(),
    };

    // 2. 内容（**真的走 `Op`**，因此模型层的前置条件与自校验都真的被跑过）。
    let mut ops: Vec<Op> = Vec::new();
    // 种子摆放的"一小节"由**工程的拍号**算出，走与配器段落长度**同一个**函数
    // （`section_build::ticks_per_bar`）。早先这里写死 `PPQ * 4`，那只对 `4/4` 成立
    // —— 一旦拍号可设，写死的那条就是同一份"每小节多少 tick"的第二份算法。
    let bar_ticks = section_build::ticks_per_bar(&project);
    let mut track_ids: Vec<EntityId> = Vec::new();
    for index in 0..config.track_count {
        let track_id = deterministic_id(&format!("project:{label}:track:{index}"));
        ops.push(Op::AddTrack {
            track: TrackV3 {
                id: track_id,
                name: format!("Track {}", index + 1),
                kind: TrackKind::Midi,
                // ⭐ G6（审计 2026-10-27）：种子轨**不再** 0 dBFS 出厂。默认 Motif
                // （C4 D4 E4 G4）满幅正弦实测单源真峰值 **+0.44 dBTP** ⇒ 新建工程
                // 首听即贴天花板，叠上 `propose_section` 的声部就削波（实测主控源
                // 就是它，不是生成轨）。出厂压 **−12 dB**：−9 档实测该源 −8.56 dBFS、
                // 整段主控真峰值 −5.81，仍差判据线（≤ −6.0）0.8 dB；−12 让种子轨
                // 让出主控位，生成声部的相对分级不被一条演示轨盖住（见 `ADR-0026`）；
                // 调用方随后 `setParam` TrackVolume 会照旧覆盖。
                volume_db: SEED_TRACK_VOLUME_DB,
                ..TrackV3::default()
            },
            index: None,
        });
        ops.push(Op::AddRoutingNode { node: track_id });
        ops.push(Op::ConnectRouting {
            edge: RoutingEdge {
                id: deterministic_id(&format!("project:{label}:edge:{index}")),
                source_node: track_id,
                destination_node: master_id,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        });
        track_ids.push(track_id);
    }
    // 2.5 种子采样器：有值 ⇒ 绑到第一条种子轨（`AddTrack` 之后，轨必须先存在）。
    // 预制自动加载不在这里做 —— `build` 只产内容批次，钩子由调用方
    // （`plan_create`）在批次应用后跑同一共享函数（设计稿 §2.2）。
    if let (Some(sampler), Some(first)) = (config.sampler.as_ref(), track_ids.first().copied()) {
        ops.push(Op::SetTrackSampler {
            track_id: first,
            old_sampler: None,
            new_sampler: Some(yeban_model::SamplerBinding {
                note_octave_override: None,
                path: yeban_model::sampler_path::normalize_sampler_path_for_storage(
                    &super::sample_roots::library_root(),
                    sampler,
                ),
            }),
        });
    }
    // 2a. T-FIX-1425：每条新建 MIDI 轨各有一条 MIDI 片段 + 一小节摆放（各自独立身份）。
    //     `trackCount=N` 字面就是"给 N 条轨播种"；修前只播首轨，调用方要为"首轨/其余轨"
    //     写两套分支。轨 0 的身份沿用旧字节（`clip:0` / `placement:0` / `note:{index}`）
    //     ⇒ 缺省（trackCount=1）产物逐字节不变；轨 i>0 用带轨号后缀的独立身份。
    //     `propose_section` 要求 `clip_pool` 里至少有一条带音符的 MIDI 条目
    //     （`section_build.rs:818`），因此这不是"装饰"，是配器骨架的前置条件。
    //     ⭐ T-FIX-827：`seed.notes` 显式为空 ⇒ 不建空片段、不摆放（旧实现只看
    //     轨道在不在，空 notes 照样产空片段；缺省不给 `seed.notes` 时仍是默认四个音，不走这条）。
    if !config.notes.is_empty() {
        for (track_index, track_id) in track_ids.iter().enumerate() {
            let clip_id = if track_index == 0 {
                deterministic_id(&format!("project:{label}:clip:0"))
            } else {
                deterministic_id(&format!("project:{label}:clip:{track_index}"))
            };
            let notes: BTreeMap<EntityId, MidiNote> = config
                .notes
                .iter()
                .enumerate()
                .map(|(index, (pitch, duration))| {
                    let id = if track_index == 0 {
                        deterministic_id(&format!("project:{label}:note:{index}"))
                    } else {
                        deterministic_id(&format!("project:{label}:note:{track_index}:{index}"))
                    };
                    let start = (index as u64).saturating_mul(PPQ);
                    (id, MidiNote::new(id, start, *pitch, *duration))
                })
                .collect();
            ops.push(Op::AddClip {
                clip: ClipPoolEntry {
                    id: clip_id,
                    name: config.clip_name.clone(),
                    content: ClipContent::Midi { notes },
                },
            });
            ops.push(Op::AddClipPlacement {
                track_id: *track_id,
                placement: ClipPlacement {
                    id: if track_index == 0 {
                        deterministic_id(&format!("project:{label}:placement:0"))
                    } else {
                        deterministic_id(&format!("project:{label}:placement:{track_index}"))
                    },
                    clip_id,
                    start_tick: 0,
                    duration_ticks: bar_ticks,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            });
        }
    }

    Op::Batch {
        ops: ops.clone(),
        description: format!("create project {label}"),
    }
    .apply(&mut project)
    .map_err(|error| super::error::from_model("新建工程的内容批次", &error))?;
    project
        .validate()
        .map_err(|error| super::error::from_model("新建工程的文档校验", &error))?;
    Ok(CreatedProject {
        project,
        master_bus_track_id: master_id,
        ops,
        seed_track_ids: track_ids,
    })
}

/// 建工程响应的 `data.seed` 载荷（**从文档里数出来的**读数，不是回抄参数）。
///
/// # Errors
///
/// Returns a fault if a seed track or the clip referenced by its placement is missing.
pub fn seed_summary(created: &CreatedProject) -> Result<Value, Fault> {
    let notes = created
        .project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .map(BTreeMap::len)
        .sum::<usize>();
    let placements = created
        .project
        .tracks
        .values()
        .map(|track| track.clips.len())
        .sum::<usize>();
    // T-FIX-2003912：默认种子音符会真的混进首小节参与渲染，但旧回执只报
    // `noteCount` 等计数，调用方无从得知首小节旋律来源。这里**从文档**读出
    // 种子音高并升序回显（与 `noteCount` 同源，不回抄实参）：缺省
    // C4 D4 E4 G4 ⇒ [60, 62, 64, 67]；显式 `notes: []` 不建片段 ⇒ []。
    let mut seed_pitches: Vec<u8> = created
        .project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .flat_map(|notes| notes.values().map(|note| note.pitch))
        .collect();
    seed_pitches.sort_unstable();
    // MCP-TOOL-001 / T-FIX-2004870: expose the identities in creation order.
    let mut seed_tracks = Vec::with_capacity(created.seed_track_ids.len());
    let mut seed_clips = Vec::new();
    for track_id in &created.seed_track_ids {
        let track = created.project.tracks.get(track_id).ok_or_else(|| {
            Fault::domain(
                ErrorCode::TrackNotFound,
                format!("新建工程的回执找不到种子轨 {track_id}"),
            )
        })?;
        let track_id = track_id.to_canonical_string();
        seed_tracks.push(serde_json::json!({
            "trackId": track_id,
            "name": track.name,
        }));
        for placement in track.clips.values() {
            let clip = created
                .project
                .clip_pool
                .get(&placement.clip_id)
                .ok_or_else(|| {
                    Fault::domain(
                        ErrorCode::ClipNotFound,
                        format!("新建工程的种子摆放引用了不存在的片段 {}", placement.clip_id),
                    )
                })?;
            seed_clips.push(serde_json::json!({
                "placementId": placement.id.to_canonical_string(),
                "clipId": placement.clip_id.to_canonical_string(),
                "trackId": track_id,
                "name": clip.name,
                "startTick": placement.start_tick,
                "durationTicks": placement.duration_ticks,
                "noteCount": clip.content.notes().map_or(0, BTreeMap::len),
            }));
        }
    }
    Ok(serde_json::json!({
        // ⭐ T-FIX-1157：0 轨是"只有主总线"的空工程，模板名如实说；
        // 非 0 轨沿用既有字面（它本来就只描述"主总线 + 一条 MIDI 轨"的缺省形）。
        "template": if created
            .project
            .tracks
            .values()
            .any(|track| track.kind != TrackKind::Master)
        {
            "master-bus + one midi track"
        } else {
            "master-bus only"
        },
        "masterBusTrackId": created.master_bus_track_id.to_canonical_string(),
        "seedTrackIds": created
            .seed_track_ids
            .iter()
            .map(|id| id.to_canonical_string())
            .collect::<Vec<_>>(),
        "seedTracks": seed_tracks,
        "seedClips": seed_clips,
        "masterBusInRoutingGraph": created
            .project
            .routing_graph
            .nodes
            .contains(&created.master_bus_track_id),
        // T-FIX-1425：只数非 Master 轨（Master 单独由 `masterBusTrackId` 报出）。
        "trackCount": created
            .project
            .tracks
            .values()
            .filter(|track| track.kind != TrackKind::Master)
            .count(),
        "routingNodeCount": created.project.routing_graph.nodes.len(),
        "routingEdgeCount": created.project.routing_graph.edges.len(),
        "clipPoolCount": created.project.clip_pool.len(),
        "noteCount": notes,
        // T-FIX-2003912：种子音高回显（升序、从文档读，缺省 = [60,62,64,67]）。
        // 与 `noteCount` 逐项对应：`seedNotes.len() == noteCount`，无音符为 []。
        "seedNotes": seed_pitches,
        "placementCount": placements,
        // 拍号与"一小节多少 tick"：两者都**从文档读**（不是回抄实参），
        // 而 `ticksPerBar` 与段落长度共用同一个函数 ⇒ 调用方不必自己算拍号算术。
        "timeSignature": {
            "numerator": created.project.time_signature.numerator,
            "denominator": created.project.time_signature.denominator,
        },
        "ticksPerBar": section_build::ticks_per_bar(&created.project),
        "opKinds": created.ops.iter().map(Op::name).collect::<Vec<_>>(),
        "renderReady": notes > 0,
        "specId": SPEC_ID,
    }))
}

/// `INVALID_PARAMETER_RANGE` 的简写（`ADR-0001` D25 的 20 值联集里的既有码）。
fn invalid(message: &str) -> Fault {
    Fault::domain(ErrorCode::InvalidParameterRange, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path() -> std::path::PathBuf {
        std::path::PathBuf::from("/tmp/yeban-create-unit/demo.yeban")
    }

    /// 判据用的固定创建时刻（2025-10-09T08:53:20Z）—— 与 `render_master.rs` 的
    /// `FIXTURE_CREATED_AT_MS` 同一个量级：足够大、非 `0`、十进制 13 位。
    const FIXED_CREATED_AT_MS: u64 = 1_760_000_000_000;

    #[test]
    fn default_config_builds_a_renderable_project_with_a_master_bus() {
        let created = build(&CreateConfig::default(), &path()).expect("建工程");
        let project = &created.project;
        assert!(
            !project.master_bus_track_id.is_nil(),
            "主总线身份必须非 nil"
        );
        assert_eq!(project.master_bus_track_id, created.master_bus_track_id);
        assert!(
            project
                .routing_graph
                .nodes
                .contains(&created.master_bus_track_id),
            "主总线必须在路由图节点表里"
        );
        let master = project
            .tracks
            .get(&created.master_bus_track_id)
            .expect("主总线音轨在场");
        assert_eq!(master.kind, TrackKind::Master);
        assert!(!project.routing_graph.edges.is_empty(), "至少一条声部连接");
        assert!(
            project
                .clip_pool
                .values()
                .any(|entry| { entry.content.notes().is_some_and(|notes| !notes.is_empty()) })
        );
        project.validate().expect("新建的工程必须自校验通过");
    }

    /// ⭐ T-FIX-710 判据：新建工程的 `project.id` 非零，且按**标题 + 路径**派生。
    ///
    /// 同标题不同路径不得撞 id（路径才是磁盘身份）；同路径不同标题也不得撞 id。
    /// 同一请求两次仍由 [`building_twice_is_byte_for_byte_identical`] 钉住逐字节一致。
    #[test]
    fn created_project_id_is_nonzero_and_distinct_per_title_and_path() {
        let first = build_with_clock(&CreateConfig::default(), &path(), || FIXED_CREATED_AT_MS)
            .expect("第一次");
        let other_path = std::path::PathBuf::from("/tmp/yeban-create-unit/other.yeban");
        let other = build_with_clock(&CreateConfig::default(), &other_path, || {
            FIXED_CREATED_AT_MS
        })
        .expect("不同路径");
        let titled = CreateConfig {
            title: "Different Title".to_owned(),
            ..CreateConfig::default()
        };
        let different_title =
            build_with_clock(&titled, &path(), || FIXED_CREATED_AT_MS).expect("不同标题");

        assert!(!first.project.id.is_nil(), "project.id 必须是真实非零身份");
        assert!(!other.project.id.is_nil());
        assert_ne!(
            first.project.id, other.project.id,
            "同标题不同路径不得撞 id"
        );
        assert_ne!(
            first.project.id, different_title.project.id,
            "同路径不同标题不得撞 id"
        );
        assert_eq!(
            first.project.id,
            build_with_clock(&CreateConfig::default(), &path(), || FIXED_CREATED_AT_MS)
                .expect("重建")
                .project
                .id,
            "同一请求必须派生同一 project.id"
        );
    }

    /// ⭐ T-FIX-1153 判据补钉：新建工程的 `project.id` 必须非零，且在
    /// 保存到容器、再读回之后保持不变（`#215` 之外的另一条持久化腿）。
    ///
    /// T-FIX-710 已用 `created_project_id_is_nonzero_and_distinct_per_title_and_path`
    /// 钉住"非零 + 按标题/路径可区分 + 同请求确定"；这里补上原 T-FIX-1153 判据中
    /// **落盘往返**这一段，防止后续改容器字段时把 `project.id` 静默丢掉。
    #[test]
    fn created_project_id_is_nonzero_path_specific_and_persisted() {
        let built = build_with_clock(&CreateConfig::default(), &path(), || FIXED_CREATED_AT_MS)
            .expect("建工程");
        assert!(!built.project.id.is_nil(), "project.id 必须是真实非零身份");
        let id = built.project.id;
        let bytes = yeban_model::container::write_project_container(
            &built.project,
            &[],
            &std::collections::BTreeMap::new(),
        )
        .expect("写容器");
        let archive = yeban_model::container::read_project_container(
            &bytes,
            &yeban_model::container::ContainerLimits::default(),
        )
        .expect("读回容器");
        assert_eq!(archive.project.id, id, "保存重开后 project.id 必须不变");
    }

    /// ⭐ `#215`：**同一请求 ＋ 同一创建时刻** ⇒ 同一文档。
    ///
    /// 创建时刻是**输入**（不是"建的时候顺便读的墙钟"）：判据把时钟钉死成一个值，
    /// 两次建出的文档才该逐字节相同。换成 [`build`]（真时钟）时这条判据会把
    /// "两次跨越毫秒边界"变成偶发红 —— 那不是本判据想量的东西。
    #[test]
    fn building_twice_is_byte_for_byte_identical() {
        let first = build_with_clock(&CreateConfig::default(), &path(), || FIXED_CREATED_AT_MS)
            .expect("第一次");
        let second = build_with_clock(&CreateConfig::default(), &path(), || FIXED_CREATED_AT_MS)
            .expect("第二次");
        assert_eq!(first.project, second.project, "同一请求 ⇒ 同一文档");
        assert_eq!(
            serde_json::to_string(&first.project).expect("序列化"),
            serde_json::to_string(&second.project).expect("序列化"),
            "规范化 JSON 必须逐字节相同"
        );
        assert_eq!(
            first.project.metadata.created_at_unix_ms, FIXED_CREATED_AT_MS,
            "创建时刻必须真的落进文档（否则 BWF 会写 1970-01-01）"
        );
    }

    /// ⭐ `#215` 判据：新建工程**取时钟恰好一次**，且取到的值原样落进
    /// `metadata.created_at_unix_ms`。
    ///
    /// 牙长在"计数"上：把 `clock()` 挪到循环里、或者在 `build` 外面再补一次，
    /// 计数立刻不是 1；把字段写成 `0` / 写成另一个时刻，第二条断言立刻红。
    #[test]
    fn creating_a_project_reads_the_clock_exactly_once() {
        let calls = std::cell::Cell::new(0_u32);
        let created = build_with_clock(&CreateConfig::default(), &path(), || {
            calls.set(calls.get() + 1);
            FIXED_CREATED_AT_MS
        })
        .expect("建工程");
        assert_eq!(
            calls.get(),
            1,
            "创建时刻必须只取一次（实得 {} 次）",
            calls.get()
        );
        assert_eq!(
            created.project.metadata.created_at_unix_ms, FIXED_CREATED_AT_MS,
            "文档里的创建时刻必须就是那一次取到的值"
        );
    }

    #[test]
    fn seed_notes_really_change_the_output() {
        let config = CreateConfig {
            notes: vec![(72, 480)],
            ..CreateConfig::default()
        };
        let created = build(&config, &path()).expect("建工程");
        let notes: Vec<u8> = created
            .project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .flat_map(|notes| notes.values().map(|note| note.pitch))
            .collect();
        assert_eq!(notes, vec![72]);
    }

    /// ⭐ T-FIX-827：`seed.notes: []` 显式给空 ⇒ 不建空片段、不摆放。
    ///
    /// 旧实现只看轨道在不在就逐轨 `AddClip` + `AddClipPlacement`，
    /// 空 notes 照样产空片段（上报人实测）。
    /// 缺省（不给 `seed.notes`）仍是默认四个音 —— 那条路不在此判据里，见
    /// `default_config_builds_a_renderable_project_with_a_master_bus`。
    #[test]
    fn empty_seed_notes_create_no_clip_or_placement() {
        let config = CreateConfig {
            notes: Vec::new(),
            ..CreateConfig::default()
        };
        let created = build(&config, &path()).expect("建工程");
        assert_eq!(
            created.project.clip_pool.len(),
            0,
            "空 seed 不得产片段池条目: clip_pool={:?}",
            created.project.clip_pool.keys().collect::<Vec<_>>()
        );
        assert!(
            !created
                .project
                .tracks
                .values()
                .any(|track| !track.clips.is_empty()),
            "空 seed 不得产摆放"
        );
        assert!(
            !created
                .ops
                .iter()
                .any(|op| matches!(op, Op::AddClip { .. } | Op::AddClipPlacement { .. })),
            "空 seed 的内容批次不得含 AddClip/AddClipPlacement: {:?}",
            created.ops.iter().map(Op::name).collect::<Vec<_>>()
        );
        let summary = seed_summary(&created).expect("seed receipt");
        assert_eq!(summary["clipPoolCount"], 0, "{summary}");
        assert_eq!(summary["placementCount"], 0, "{summary}");
        assert_eq!(summary["noteCount"], 0, "{summary}");
        assert_eq!(summary["renderReady"], false, "{summary}");
        created
            .project
            .validate()
            .expect("空 seed 的工程必须自校验通过");
    }

    #[test]
    fn track_count_really_adds_tracks_and_edges() {
        let config = CreateConfig {
            track_count: 3,
            ..CreateConfig::default()
        };
        let created = build(&config, &path()).expect("建工程");
        // 3 条内容轨 + 模板的主总线。
        assert_eq!(created.project.tracks.len(), 4);
        assert_eq!(created.project.routing_graph.edges.len(), 3);
        created.project.validate().expect("自校验");
    }

    #[test]
    fn title_and_bpm_land_in_the_document() {
        let config = CreateConfig {
            title: "Demo".to_owned(),
            bpm: Some(96.0),
            ..CreateConfig::default()
        };
        let created = build(&config, &path()).expect("建工程");
        assert_eq!(created.project.title, "Demo");
        assert!((created.project.bpm - 96.0).abs() < f64::EPSILON);
        // 不同标题 ⇒ 不同身份（身份是 (标题, 角色) 的纯函数）。
        let other = build(
            &CreateConfig {
                title: "Other".to_owned(),
                ..CreateConfig::default()
            },
            &path(),
        )
        .expect("建工程");
        assert_ne!(
            created.master_bus_track_id, other.master_bus_track_id,
            "标题变了 ⇒ 身份必须跟着变"
        );
    }

    #[test]
    fn out_of_range_parameters_are_rejected_with_the_existing_code() {
        let too_fast = parse_config(
            None,
            Some(&serde_json::json!(5000.0)),
            None,
            None,
            None,
            None,
            None,
        )
        .expect_err("越界 BPM 必须被拒");
        assert_eq!(
            too_fast.domain_code(),
            Some(ErrorCode::InvalidParameterRange)
        );
        // T-FIX-1157：0 轨不再是越界（见 `track_count_zero_builds_a_master_only_project`）；
        // 这里只留仍越界的项。
        let bad_note = parse_config(
            None,
            None,
            None,
            None,
            None,
            Some(&serde_json::json!([{"pitch": 200}])),
            None,
        )
        .expect_err("越界音高必须被拒");
        assert_eq!(
            bad_note.domain_code(),
            Some(ErrorCode::InvalidParameterRange)
        );
        let zero_duration = parse_config(
            None,
            None,
            None,
            None,
            None,
            Some(&serde_json::json!([{"pitch": 60, "durationTicks": 0}])),
            None,
        )
        .expect_err("0 时值必须被拒");
        assert_eq!(
            zero_duration.domain_code(),
            Some(ErrorCode::InvalidParameterRange)
        );
    }

    #[test]
    fn seed_summary_rejects_missing_seed_entities() {
        let mut missing_track = build(&CreateConfig::default(), &path()).expect("create project");
        missing_track
            .project
            .tracks
            .remove(&missing_track.seed_track_ids[0]);
        assert_eq!(
            seed_summary(&missing_track)
                .expect_err("missing seed track")
                .domain_code(),
            Some(ErrorCode::TrackNotFound),
        );

        let mut missing_clip = build(&CreateConfig::default(), &path()).expect("create project");
        missing_clip.project.clip_pool.clear();
        assert_eq!(
            seed_summary(&missing_clip)
                .expect_err("missing seed clip")
                .domain_code(),
            Some(ErrorCode::ClipNotFound),
        );
    }

    #[test]
    fn seed_summary_reports_the_document_not_the_request() {
        let created = build(&CreateConfig::default(), &path()).expect("建工程");
        let summary = seed_summary(&created).expect("seed receipt");
        assert_eq!(summary["masterBusInRoutingGraph"], Value::Bool(true));
        assert_eq!(
            summary["masterBusTrackId"],
            Value::String(created.master_bus_track_id.to_canonical_string())
        );
        // T-FIX-1425：计数只数非 Master 轨（缺省 1 条）。
        assert_eq!(summary["trackCount"], serde_json::json!(1));
        assert_eq!(summary["noteCount"], serde_json::json!(4));
        assert_eq!(summary["routingEdgeCount"], serde_json::json!(1));
        // 两个新读数都是**从文档**算出来的（缺省 = 4/4 ⇒ 3840 tick 一小节）。
        assert_eq!(
            summary["timeSignature"],
            serde_json::json!({"numerator": 4, "denominator": 4})
        );
        assert_eq!(summary["ticksPerBar"], serde_json::json!(3_840));
    }

    /// 不给 `timeSignature` ⇒ 逐字节等于接线之前：文档 `4/4`、种子摆放正好 3840 tick。
    #[test]
    fn the_default_time_signature_keeps_the_seed_bar_at_four_four() {
        assert_eq!(
            parse_time_signature(None).expect("缺省"),
            TimeSignature::default()
        );
        let created = build(&CreateConfig::default(), &path()).expect("建工程");
        assert_eq!(created.project.time_signature.numerator, 4);
        assert_eq!(created.project.time_signature.denominator, 4);
        assert_eq!(section_build::ticks_per_bar(&created.project), 3_840);
        let durations: Vec<u64> = created
            .project
            .tracks
            .values()
            .flat_map(|track| {
                track
                    .clips
                    .values()
                    .map(|placement| placement.duration_ticks)
            })
            .collect();
        assert_eq!(durations, vec![3_840], "缺省路径必须逐字节等于接线之前");
    }

    /// `3/4` 真的落进文档，并且**真的**改变了"一小节"的两种落点：
    /// 种子摆放的时值（构造期写进 `Op`）与配器段落长度（同一个 `ticks_per_bar`）。
    #[test]
    fn time_signature_lands_in_the_document_and_drives_the_seed_bar_length() {
        let parsed = parse_time_signature(Some(&serde_json::json!("3/4"))).expect("3/4");
        assert_eq!(parsed.numerator, 3);
        assert_eq!(parsed.denominator, 4);
        let created = build(
            &CreateConfig {
                time_signature: parsed,
                ..CreateConfig::default()
            },
            &path(),
        )
        .expect("建工程");
        assert_eq!(created.project.time_signature, parsed, "文档必须带上拍号");
        // 独立事实源：这是段落长度与摆放长度共用的**唯一**算法。
        let bar = section_build::ticks_per_bar(&created.project);
        assert_eq!(bar, 2_880, "960 PPQ 的 3/4 一小节 = 3 拍 × 960");
        assert_ne!(bar, 3_840, "必须不是写死的 4/4 一小节");
        let durations: Vec<u64> = created
            .project
            .tracks
            .values()
            .flat_map(|track| {
                track
                    .clips
                    .values()
                    .map(|placement| placement.duration_ticks)
            })
            .collect();
        assert_eq!(durations, vec![bar], "种子摆放必须正好一小节");
        let summary = seed_summary(&created).expect("seed receipt");
        assert_eq!(
            summary["timeSignature"],
            serde_json::json!({"numerator": 3, "denominator": 4})
        );
        assert_eq!(summary["ticksPerBar"], serde_json::json!(2_880));
        created.project.validate().expect("自校验");
    }

    /// T-FIX-1732：写侧接受 `yeban_query_project` 回读的对象形状
    /// `{numerator, denominator}`，它与 `"N/D"` 文本语义等价；建工程后的
    /// 摘要（与 query 同一投影）必须回读同一个对象。
    #[test]
    fn time_signature_accepts_the_query_object_shape() {
        let object = serde_json::json!({"numerator": 7, "denominator": 8});
        let parsed = parse_time_signature(Some(&object)).expect("对象形状必须被接受");
        assert_eq!(parsed.numerator, 7);
        assert_eq!(parsed.denominator, 8);

        let created = build(
            &CreateConfig {
                time_signature: parsed,
                ..CreateConfig::default()
            },
            &path(),
        )
        .expect("建工程");
        assert_eq!(
            seed_summary(&created).expect("seed receipt")["timeSignature"],
            object,
            "query 投影必须回读同一个对象形状"
        );

        // 缺键 / 非整数仍是形状错误，且报文必须给可照抄的对象示例。
        for bad in [
            serde_json::json!({"numerator": 3}),
            serde_json::json!({"denominator": 4}),
            serde_json::json!({"numerator": "3", "denominator": 4}),
            serde_json::json!({"numerator": 1.5, "denominator": 4}),
        ] {
            let fault = parse_time_signature(Some(&bad))
                .expect_err(&format!("对象形状错误必须被拒: {bad}"));
            assert_eq!(
                fault.domain_code(),
                Some(ErrorCode::InvalidParameterRange),
                "对象形状错误必须报 INVALID_PARAMETER_RANGE: {bad}"
            );
            let Fault::Domain { message, .. } = &fault else {
                panic!("必须是领域失败: {fault:?}");
            };
            assert!(
                message.contains("\"numerator\":3") || message.contains("\"numerator\": 3"),
                "错误报文必须给可照抄的对象示例: {message}"
            );
        }
    }

    /// 两类失败用两个码：**形状**错误 ⇒ `INVALID_PARAMETER_RANGE`，
    /// **取值**越界 ⇒ `OUT_OF_RANGE`（后者由模型层 `TimeSignature::validate` 判决）。
    #[test]
    fn time_signature_shape_and_range_failures_use_distinct_codes() {
        for bad in [
            serde_json::json!(3),
            serde_json::json!(null),
            serde_json::json!("3"),
            serde_json::json!("three/four"),
            serde_json::json!("3/4/5"),
            serde_json::json!("3 / 4"),
        ] {
            let fault = parse_time_signature(Some(&bad)).expect_err(&format!("形状错误: {bad}"));
            assert_eq!(
                fault.domain_code(),
                Some(ErrorCode::InvalidParameterRange),
                "形状错误必须报 INVALID_PARAMETER_RANGE: {bad}"
            );
        }
        for bad in [
            serde_json::json!("0/4"),
            serde_json::json!("33/4"),
            serde_json::json!("4/0"),
            serde_json::json!("4/3"),
            serde_json::json!("4/5"),
            serde_json::json!("300/4"),
            serde_json::json!("4/400"),
        ] {
            let fault = parse_time_signature(Some(&bad)).expect_err(&format!("取值越界: {bad}"));
            assert_eq!(
                fault.domain_code(),
                Some(ErrorCode::OutOfRange),
                "取值越界必须报 OUT_OF_RANGE: {bad}"
            );
        }
    }
    /// 种子音轨数的已发布上限是 **8**（= `section_build::MAX_PARTS`），且
    /// `trackCount == 8` 放行、`9` 拒绝。
    ///
    /// 第二轮注入实测：`SB-maxparts`（`MAX_PARTS` 8 → 7）与 `PC-count`
    /// 之外的边界从未被喂过。上限**不是**可以随手改的一个数：它同时是
    /// `section_build` 的声部上限，而两处共用同一个常量 ⇒ 本判据也把那条耦合钉住。
    #[test]
    fn the_seed_track_count_ceiling_is_the_published_eight() {
        assert_eq!(MAX_TRACK_COUNT, 8);
        let eight = parse_config(
            None,
            None,
            None,
            Some(&serde_json::json!(8)),
            None,
            None,
            None,
        )
        .expect("trackCount == 8 必须放行");
        assert_eq!(eight.track_count, 8);
        let nine = parse_config(
            None,
            None,
            None,
            Some(&serde_json::json!(9)),
            None,
            None,
            None,
        )
        .expect_err("trackCount == 9 必须被拒");
        assert_eq!(nine.domain_code(), Some(ErrorCode::InvalidParameterRange));
        // 合法上界的那一次真的建得出 8 条内容轨 + 主总线。
        let created = build(&eight, &path()).expect("建工程");
        assert_eq!(created.project.tracks.len(), 9);
        created.project.validate().expect("自校验");
    }

    /// T-FIX-1157：`seed.trackCount=0` 建仅含 Master 轨的空工程。
    ///
    /// 0 = "从零开始"：只建 Master 轨与路由节点，不建种子轨、不建 Motif 片段与摆放，
    /// 工程自校验通过；`seed_summary` 的计数全部从文档读（0 轨 / 0 片段 / 0 摆放 /
    /// 0 音符、`renderReady=false`）。
    #[test]
    fn track_count_zero_builds_a_master_only_project() {
        let config = CreateConfig {
            track_count: 0,
            ..CreateConfig::default()
        };
        let first = build_with_clock(&config, &path(), || FIXED_CREATED_AT_MS).expect("第一次");
        let second = build_with_clock(&config, &path(), || FIXED_CREATED_AT_MS).expect("第二次");
        assert_eq!(first.project, second.project, "同一请求 ⇒ 同一文档");
        let created = first;
        let project = &created.project;
        assert_eq!(project.tracks.len(), 1, "只有 Master 轨");
        let master = project
            .tracks
            .get(&created.master_bus_track_id)
            .expect("主总线音轨在场");
        assert_eq!(master.kind, TrackKind::Master);
        assert!(project.clip_pool.is_empty(), "不建 Motif 片段");
        let placements: usize = project.tracks.values().map(|track| track.clips.len()).sum();
        assert_eq!(placements, 0, "不建摆放");
        assert!(created.seed_track_ids.is_empty(), "没有种子轨身份");
        assert_eq!(
            project.routing_graph.nodes,
            vec![created.master_bus_track_id],
            "路由图只有主总线节点"
        );
        assert!(project.routing_graph.edges.is_empty(), "没有声部连接");
        project.validate().expect("空工程必须自校验通过");
        let summary = seed_summary(&created).expect("seed receipt");
        assert_eq!(summary["trackCount"], serde_json::json!(0));
        assert_eq!(summary["seedTracks"], serde_json::json!([]));
        assert_eq!(summary["seedClips"], serde_json::json!([]));
        assert_eq!(summary["clipPoolCount"], serde_json::json!(0));
        assert_eq!(summary["placementCount"], serde_json::json!(0));
        assert_eq!(summary["noteCount"], serde_json::json!(0));
        assert_eq!(summary["renderReady"], Value::Bool(false));
        assert_eq!(summary["template"], "master-bus only");
        assert_eq!(summary["routingNodeCount"], serde_json::json!(1));
        assert_eq!(summary["routingEdgeCount"], serde_json::json!(0));
    }

    /// T-FIX-1157：不给 seed 的缺省行为不变（仍 1 条 MIDI 轨 + Motif + 一小节摆放）。
    #[test]
    fn default_seed_still_builds_track_one_and_motif() {
        let created = build(&CreateConfig::default(), &path()).expect("建工程");
        let project = &created.project;
        assert_eq!(project.tracks.len(), 2, "Master + Track 1");
        let seed_track = project
            .tracks
            .values()
            .find(|track| track.kind == TrackKind::Midi)
            .expect("Track 1 在场");
        assert_eq!(seed_track.name, "Track 1");
        let motif = project
            .clip_pool
            .values()
            .find(|entry| entry.name == "Motif")
            .expect("Motif 片段在场");
        assert_eq!(
            motif.content.notes().map(BTreeMap::len),
            Some(4),
            "缺省 4 个种子音符"
        );
        let placements: usize = project.tracks.values().map(|track| track.clips.len()).sum();
        assert_eq!(placements, 1, "一小节摆放");
        let summary = seed_summary(&created).expect("seed receipt");
        assert_eq!(summary["trackCount"], serde_json::json!(1));
        assert_eq!(summary["renderReady"], Value::Bool(true));
    }

    /// T-FIX-1157：`trackCount=0` 时给 `seed.sampler` 必须响亮拒绝（无种子轨可绑）。
    #[test]
    fn track_count_zero_with_sampler_is_loudly_rejected() {
        let err = parse_config(
            None,
            None,
            None,
            Some(&serde_json::json!(0)),
            None,
            None,
            Some(&serde_json::json!("/some/library.sfz")),
        )
        .expect_err("0 轨 + sampler 必须被拒");
        assert_eq!(err.domain_code(), Some(ErrorCode::InvalidParameterRange));
        match err {
            Fault::Domain { message, .. } => {
                assert!(
                    message.contains("无种子轨可绑"),
                    "拒绝文案必须点名无种子轨可绑: {message}"
                );
            }
            other => panic!("必须是领域失败: {other:?}"),
        }
        // 同一条：只给 trackCount=0（不给 sampler）必须放行。
        let zero = parse_config(
            None,
            None,
            None,
            Some(&serde_json::json!(0)),
            None,
            None,
            None,
        )
        .expect("trackCount == 0 必须放行");
        assert_eq!(zero.track_count, 0);
    }

    /// 种子音高的已发布上限是 **127**，且 `pitch == 127` 放行、`128` 拒绝。
    ///
    /// 第二轮注入实测：`PC-pitch`（`> 127` → `> 126`）**全绿** —— 既有判据只喂
    /// 过 `pitch = 200`。哨兵值 127 是 MIDI 的合法最高音，把它误拒是听得出来的缺陷。
    #[test]
    fn the_seed_pitch_ceiling_is_127_and_includes_the_boundary() {
        let top = parse_config(
            None,
            None,
            None,
            None,
            None,
            Some(&serde_json::json!([{"pitch": 127, "startTick": 0, "durationTicks": 960}])),
            None,
        )
        .expect("pitch == 127 必须放行");
        assert_eq!(top.notes[0].0, 127, "种子音符是 (音高, 时值) 二元组");
        let too_high = parse_config(
            None,
            None,
            None,
            None,
            None,
            Some(&serde_json::json!([{"pitch": 128, "startTick": 0, "durationTicks": 960}])),
            None,
        )
        .expect_err("pitch == 128 必须被拒");
        assert_eq!(
            too_high.domain_code(),
            Some(ErrorCode::InvalidParameterRange)
        );
    }

    /// `bpm` 的已发布上限是 **999**，且 `bpm == 999` 放行。
    ///
    /// 第二轮注入实测：`PC-bpm`（`..=MAX_BPM` → `..MAX_BPM`）**全绿** —— 既有判据
    /// 只喂过 5000.0。排除上端点会把一份合法工程变成"参数越界"。
    #[test]
    fn the_bpm_ceiling_includes_the_published_maximum() {
        assert_eq!(MAX_BPM, 999.0);
        let fastest = parse_config(
            None,
            Some(&serde_json::json!(999.0)),
            None,
            None,
            None,
            None,
            None,
        )
        .expect("bpm == 999 必须放行");
        assert_eq!(fastest.bpm, Some(999.0));
        let too_fast = parse_config(
            None,
            Some(&serde_json::json!(999.5)),
            None,
            None,
            None,
            None,
            None,
        )
        .expect_err("bpm == 999.5 必须被拒");
        assert_eq!(
            too_fast.domain_code(),
            Some(ErrorCode::InvalidParameterRange)
        );
    }
}
