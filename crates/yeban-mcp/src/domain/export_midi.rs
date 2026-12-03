//! `yeban_export_midi` 的实现 —— **只读**地把活跃工程经 `yeban-midi` 的**共享映射**
//! 投影成 SMF 字节，再以 base64 回传。
//!
//! ## 唯一实现（本模块不写第二份映射 / 编码器）
//!
//! ```text
//! YebanProjectV1
//!   └─ yeban_midi::export::export_from_project   // 共享映射层 (与 app 的 --export-midi 同一份)
//!        └─ MidiExport::to_smf_bytes()           // 共享 SMF 编码器 (midly + 独立 VLQ 核对)
//!             └─ 本模块只做 base64 + JSON 信封
//! ```
//!
//! 判据 `crates/yeban-mcp/tests/extension_tools.rs` 的
//! `export_midi_round_trips_in_memory_through_the_shared_mapping` 断言
//! "工具回传的字节 **逐字节等于** 共享映射直接编出来的字节"，并把字节喂回
//! `yeban_midi::midi::parse_smf` 数音符 —— 因此本模块不可能成为第二份会漂移的实现。
//!
//! ## 内联 base64 与可选落盘（T-FIX-1131 / D47 修订）
//!
//! `ADR-0001` **D47** 原把 MIDI 导出的**落盘出口**定为 app CLI
//! （`yeban-app --export-midi <path>`）。T-FIX-1131 修订为：**MCP 也可选落盘**，但
//! ⛔ 不得造第二份 SMF 映射/编码实现 —— 两条出口共用这里的 `plan()` 字节。
//! - 不给 `path`：维持原只读契约，字节以 base64 内联回传，由调用方决定写到哪里；
//!   回执显式标 `inline: true` / `landed: false`，不再让 Agent 误以为已落盘。
//! - 给 `path`：`apply` 复用同一份字节，走与 render/master/stems 同一把尺子
//!   （`store::guard_file_output_with_extensions` 预检 + `store::write_project_atomic_with_durability`
//!   原子落盘），回执带 `path` / `bytes` / `sha256` / `durabilityWarning`。
//!
//! 工具副作用按最坏情况声明为 `SideEffect::Disk`；`dryRun` 只走 `plan`/`describe`，
//! ⛔ 不落盘（预览给出将写的目标路径）。
//!
//! base64 是**手写**的（RFC 4648 §4）：本 crate 的规则是"不拖音频栈进 MCP"
//! （见 `crates/yeban-mcp/Cargo.toml`），而为一个 25 行的编码再引一个第三方 crate
//! 既没必要、也会动许可清单。单元判据用 RFC 4648 §10 的**官方测试向量**
//! （`""` / `"f"` / `"fo"` / `"foo"` / `"foob"` / `"fooba"` / `"foobar"`）把它钉住。
//!
//! ## 边界（如实登记）
//!
//! - 响应的 `content` 是**完整** SMF 字节的 base64；大工程会得到一个很大的字符串，
//!   调用方自己要控制上下文占用（本模块不做分页 —— 分页会把 SMF 切成不可独立解析的碎片）。
//! - 映射的全部边界（静音摆放跳过、音频片段不导出、主总线不导出、`micro_timing_ticks`
//!   并入起点、`probability` / `ratchet` 不导出……）由 `yeban-midi` 的模块文档**唯一**登记，
//!   本模块一个字节都不重新解释。
//! - ⭐ `#312`：**歌词真的进文件**——`MidiNote::syllable`（非空）由共享编码器写成
//!   `FF 05` 歌词元事件；响应里的 `data.lyrics` 是**实际写出**的条数（读
//!   `MidiExport::lyric_events`，与编码器共用同一个"什么算一条歌词"的判定）。
//!   ⚠ `MidiNote::phonemes` **没有** SMF 载体（SMF 只有一种文本槽，写进去等于把
//!   SVS 对齐数据伪装成歌词）⇒ 它们进 `data.unsupported` / `data.unsupportedCounts`
//!   的 `phonemes`（**只在**工程真的带 phonemes 时出现；计数 = 带 phonemes 的音符数，
//!   同样读 `MidiExport::notes_with_phonemes`，⛔ 不在本层重数）。
//!   ⚠ 这不是"SMF 导出损失表"：`probability` / `ratchet` / `pitch_bend_curve`
//!   是**演奏**语义（导出写"作者写下的音符"，不做触发/连击判定），不是载体装不下的
//!   音符**数据**；把它们塞进 `unsupported` 会让这张表的含义漂移（另一票再议）。
//!   ⭐ 第五份报告 C-2 起 `slide` 不在此列：它由 `yeban-midi` 的映射层按
//!   引擎求值口径折成标准 pitch bend 写出（见该 crate 的映射表）。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use yeban_midi::export::{
    ControlChangeSkipReason, MidiExportError, control_change_skips, export_from_project,
};
use yeban_midi::midi::MidiFormat;
use yeban_model::AssetHash;
use yeban_model::project::YebanProjectV1;

use crate::tools::ErrorCode;

use super::error::Fault;

/// `data.encoding` 的取值（唯一字面量，判据从它派生）。
pub const BASE64_ENCODING: &str = "base64";

/// `data.source` 的取值：**唯一**映射入口的规范名字。
///
/// 把它写进响应而不是留给台账：调用方据此知道"这份字节与 app CLI 的 `--export-midi`
/// 是同一段代码产出的"，而不是两家各自实现。
pub const MAPPING_SOURCE: &str = "yeban_midi::export::export_from_project";

/// `data.encoder` 的取值：**唯一** SMF 编码器的规范名字。
pub const ENCODER_SOURCE: &str = "yeban_midi::midi::MidiExport::to_smf_bytes";

/// RFC 4648 §4 的标准 base64 字母表（`+` / `/`，带 `=` 填充）。
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 一次 `yeban_export_midi` 的规划产物（`plan` 编字节；`apply` 依 `land_path` 内联回传或落盘）。
#[derive(Debug)]
pub struct MidiExportArtifact {
    /// SMF 字节（`MThd` + conductor `MTrk` + 每条导出轨道一条 `MTrk`）。
    pub bytes: Vec<u8>,
    /// 写进 `MThd` 的时间分度（恒为工程的 960 PPQ，[MODEL-AST-001]）。
    pub ppq: u16,
    /// 写进 `MThd` 的格式（恒为 SMF 1 / [`MidiFormat::Parallel`]）。
    pub format: MidiFormat,
    /// 导出的 `MTrk` 条数（**不含** conductor 轨）。
    pub tracks: usize,
    /// 导出的音符总数。
    pub notes: usize,
    /// tempo map 的事件条数。
    pub tempos: usize,
    /// ⭐ `#312`：**实际写进 SMF** 的歌词元事件（`FF 05`）条数。
    pub lyrics: usize,
    /// ⭐ `#312`：带 `phonemes` 的音符数（SMF 无载体 ⇒ 进 `unsupported` 的 `phonemes`）。
    pub phoneme_notes: u64,
    /// 鼓轨上被显式改成非 ch10 的音符数（强制回 ch10 后仍如实告警）。
    pub drum_channel_overrides: usize,
    /// ⭐ T-FIX-2003159：**实际写进 SMF** 的 CC 事件条数（泳道 CC + RPN 弯音范围 CC，
    /// 与 `MidiExport::control_change_count` 同源；⛔ 不是"想写几条"）。
    pub control_changes: usize,
    /// ⭐ T-FIX-2003159：写出的 CC 按控制器号的分布（`{7: 2, 10: 1}`；空 = 零 CC）。
    pub control_changes_by_controller: BTreeMap<u8, usize>,
    /// ⭐ T-FIX-2003159：因门控 / 读通 / 内容缺失被跳过的 CC 点条数。
    pub control_changes_skipped: usize,
    /// ⭐ T-FIX-2003159：跳过的 CC 点按原因的分布（键 = `ControlChangeSkipReason::label`
    /// 的短名；只含条数 > 0 的原因）。
    pub control_changes_skipped_by_reason: BTreeMap<ControlChangeSkipReason, usize>,
    /// 字节的 SHA-256（与容器 CAS 的 `AssetHash` 同一口径，调用方可直接做完整性核对）。
    pub sha256: String,
    /// 可选落盘目标（T-FIX-1131）。`None` = 维持只读 base64 契约（字节内联回传）；
    /// `Some` = `apply` 阶段把同一份字节原子写到该路径，回执带 `path`。
    ///
    /// 路径护栏在 `plan` 里预检（`store::guard_file_output_with_extensions`），落盘复用与渲染/
    /// 母带/分轨同一把尺子（`store::write_project_atomic_with_durability`），
    /// ⛔ 本模块不造第二份 SMF 映射/编码实现，也不自己写盘。
    pub land_path: Option<PathBuf>,
}

impl MidiExportArtifact {
    /// 工具结果的 JSON 载荷。
    ///
    /// `dryRun` 预览与真调用**共用**这一个函数（`mod.rs` 的 `describe` 把它的键并进预览），
    /// 因此"预览说的"与"真做的"逐字段相同 —— 这是 `tests/extension_tools.rs` 的 ② 号口径。
    #[must_use]
    pub fn data(&self) -> Value {
        // ⭐ T-FIX-2003159：跳过原因对象先在宏外算好（`json!` 里不接受块表达式作值）。
        let mut skipped_by_reason = serde_json::Map::new();
        for (reason, count) in &self.control_changes_skipped_by_reason {
            skipped_by_reason.insert(reason.label().to_owned(), Value::from(*count));
        }
        let mut data = json!({
            // 读数（与 `yeban_midi::export::MidiExportReport` 同名的三个计数口径一致）。
            "format": format_name(self.format),
            "formatNumber": self.format.number(),
            "ppq": self.ppq,
            "tracks": self.tracks,
            "notes": self.notes,
            "tempos": self.tempos,
            // ⭐ `#312`：歌词是**真的写进文件**的读数（不是"想写几条"）。
            "lyrics": self.lyrics,
            // ⭐ T-FIX-2003159：CC 读数（与 app CLI 的 `exported-midi:` 行 /
            // GUI 回执同源：泳道 CC + RPN 弯音范围 CC 的实际条数、按控制器号
            // 的分布、跳过条数及原因；零 CC 时分布与原因都是空对象，不是缺失键）。
            "controlChanges": self.control_changes,
            "controlChangesByController": serde_json::to_value(&self.control_changes_by_controller)
                .expect("控制器号分布必须能序列化"),
            "controlChangesSkipped": self.control_changes_skipped,
            "controlChangesSkippedByReason": Value::Object(skipped_by_reason),
            // 载荷：字节长度 + base64 正文 + SHA-256（调用方三样都要，缺一都要再问一次）。
            "bytes": self.bytes.len(),
            "encoding": BASE64_ENCODING,
            "content": base64_encode(&self.bytes),
            "sha256": self.sha256,
            // 事实来源：调用方据此确认这不是第二份实现。
            "source": MAPPING_SOURCE,
            "encoder": ENCODER_SOURCE,
            // 只读：工程状态一位都没改（`mod.rs` 的 `project_after` 对它返回 `None`）。
            "readOnly": true,
        });
        // ⭐ `#312`：只有**真的**带 phonemes 才登记（空数组 = 没有少做什么）。
        // 与 `yeban_render_master` 的 `unsupported` / `unsupportedCounts` 同一形状。
        let mut unsupported: Vec<Value> = Vec::new();
        let mut counts = serde_json::Map::new();
        if self.phoneme_notes > 0 {
            unsupported.push(Value::from("phonemes"));
            counts.insert("phonemes".to_owned(), Value::from(self.phoneme_notes));
        }
        data["unsupported"] = Value::Array(unsupported);
        data["unsupportedCounts"] = Value::Object(counts);
        // T-FIX-2002215：鼓轨强制 ch10 后，被改写的显式通道必须响亮告警。
        if self.drum_channel_overrides > 0 {
            data["drumChannelOverrides"] = Value::from(self.drum_channel_overrides);
            data["drumChannelWarning"] = Value::from(format!(
                "{} 个鼓轨音符原本显式写在非 ch10 通道，已强制为 ch10（SMF 通道 9）",
                self.drum_channel_overrides
            ));
        }
        // T-FIX-1131：显式区分"内联字节"与"已落盘文件"。
        // 无 path：`inline: true` / `landed: false`，`content` 是内联 base64 字节，
        // 调用方必须自己解码写盘 —— 不再让 Agent 按"导出给路径"的心智模型误判。
        // 有 path：`inline: false` / `landed: true`，另附 `path` / `bytes` / `sha256`
        // （后两者上面已有，此处只补 `path` 与标志位），`apply` 真的落盘。
        if let Some(path) = &self.land_path {
            data["path"] = Value::from(path.display().to_string());
            data["inline"] = Value::from(false);
            data["landed"] = Value::from(true);
            data["readOnly"] = Value::from(false);
        } else {
            data["inline"] = Value::from(true);
            data["landed"] = Value::from(false);
            data["readOnly"] = Value::from(true);
        }
        data
    }
}

/// 规划：把活跃工程投影成 SMF 字节（**本函数不碰磁盘**、不改任何状态）。
/// `land_path` 由调用方 [`super::plan_export_midi`] 依实参设置；落盘是 `apply` 的事。
///
/// # Errors
///
/// - `NO_ACTIVE_PROJECT`：由调用方 [`super::require_active`] 判（本函数只收 `&YebanProjectV1`）；
/// - `CLIP_NOT_FOUND`：摆放引用了不存在的片段；
/// - `INVALID_PARAMETER_RANGE`：拍号分母不是 2 的幂 / PPQ 装不进 SMF 头；
/// - `CONFLICT`：工程 PPQ 与编码器默认 PPQ 漂移（拒绝偷偷换算）；
/// - `RENDER_FAILED`：没有任何可导出的 MIDI 内容，或编码器拒绝。
pub fn plan(project: &YebanProjectV1) -> Result<MidiExportArtifact, Fault> {
    let export = export_from_project(project).map_err(|error| map_export_error(&error))?;
    let bytes = export.to_smf_bytes().map_err(|error| {
        Fault::domain(ErrorCode::RenderFailed, format!("SMF 编码被拒绝: {error}"))
    })?;
    // ⭐ T-FIX-2003159：跳过汇总与映射层同源（同一份 export / 同一组门函数）。
    let skips = control_change_skips(project).map_err(|error| map_export_error(&error))?;
    Ok(MidiExportArtifact {
        ppq: export.ppq,
        format: export.format,
        tracks: export.tracks.len(),
        notes: export.tracks.iter().map(|track| track.notes.len()).sum(),
        tempos: export.tempos.len(),
        // ⭐ `#312`：两个读数都从**共享映射**取（⛔ 本层不重数"什么算一条歌词"）。
        lyrics: export.lyric_events(),
        phoneme_notes: export.notes_with_phonemes(),
        drum_channel_overrides: export.drum_channel_overrides,
        control_changes: export.control_change_count(),
        control_changes_by_controller: export.control_change_distribution(),
        control_changes_skipped: skips.total,
        control_changes_skipped_by_reason: skips.by_reason,
        sha256: AssetHash::of_bytes(&bytes).as_str().to_owned(),
        bytes,
        // 本层只负责"编字节"；落盘目标由 plan_export_midi 依实参设置。
        land_path: None,
    })
}

/// [`MidiExportError`] → 契约错误码的映射（**只用 `ADR-0001` D25 的 20 值联集**，不发明新码）。
///
/// | 映射失败 | 契约码 | 为什么是它 |
/// | :--- | :--- | :--- |
/// | `DanglingClip` | `CLIP_NOT_FOUND` | 摆放引用的片段不存在 —— 语义逐字相同 |
/// | `UnsupportedTimeSignature` / `PpqUnrepresentable` | `INVALID_PARAMETER_RANGE` | 工程参数装不进 SMF 的字段 |
/// | `PpqMismatch` | `CONFLICT` | 两个事实源（模型常量 / 编码器默认）互相矛盾 |
/// | `NoMidiContent` / `Encode` | `RENDER_FAILED` | 导出这个动作没能产出产物 |
///
/// 每条 `error.data` **必须**带非空 `hint`（可执行修正指引）；能点到单一工程字段的
/// 错误同时带 `field`，能对应一个现成只读/编辑工具错误带 `nextStep`。只给错误码
/// 会让 Agent 知道"失败了"却不知道"下一步做什么"（T-FIX-1090）。
fn map_export_error(error: &MidiExportError) -> Fault {
    match error {
        MidiExportError::NoMidiContent => Fault::domain_with_data(
            ErrorCode::RenderFailed,
            "工程里没有任何可导出的 MIDI 音符 (没有非主总线轨道含非静音 MIDI 摆放)",
            json!({
                "reason": "noMidiContent",
                "hint": concat!(
                    "先在一条非主总线轨道上写入至少 1 个可闻 MIDI 音符 ",
                    "(velocity > 0、durationTicks > 0, 且轨道未被 mute / 未被别的 solo 排除), ",
                    "再重试 yeban_export_midi; 可用 yeban_query_project 读取 tracks 与 clip_pool 核对摆放。",
                ),
                "nextStep": {
                    "tool": "yeban_query_project",
                    "arguments": { "fields": ["tracks", "clip_pool"] },
                    "action": "核对 tracks[].clips 与 clip_pool 里哪些 MIDI 摆放可闻, 再补音符或解除 mute/solo 后重试",
                },
            }),
        ),
        MidiExportError::DanglingClip { track, clip } => Fault::domain_with_data(
            ErrorCode::ClipNotFound,
            format!("轨道 {track} 的摆放引用了不存在的片段 {clip} (工程不合法)"),
            json!({
                "reason": "danglingClip",
                "field": "track.clips.clipId",
                "track": track.to_canonical_string(),
                "clip": clip.to_canonical_string(),
                "trackId": track.to_canonical_string(),
                "clipId": clip.to_canonical_string(),
                "hint": concat!(
                    "工程不合法: 这条摆放引用的片段不在 clip_pool 里。先用 ",
                    "yeban_query_project 读取 tracks 与 clip_pool, 定位这条摆放后把它移除, ",
                    "或改引一个现存片段 (经 yeban_edit_notes 的 removeClip / placement 形态), 再重试。",
                ),
                "nextStep": {
                    "tool": "yeban_query_project",
                    "arguments": { "fields": ["tracks", "clip_pool"] },
                    "action": "核对这条轨道上的摆放与 clip_pool, 再移除悬空摆放或改引现存片段",
                },
            }),
        ),
        MidiExportError::UnsupportedTimeSignature { denominator } => Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("拍号分母 {denominator} 不是 2 的幂, SMF 的拍号元事件表达不出来"),
            json!({
                "reason": "unsupportedTimeSignature",
                "field": "timeSignature.denominator",
                "denominator": denominator,
                "received": denominator,
                "expected": "2 的幂 (1 / 2 / 4 / 8 / 16 / 32)",
                "hint": concat!(
                    "用 yeban_edit_notes 的 setTimeSignature op 把工程拍号改成分母为 2 的幂 ",
                    "(例如 3/4 或 4/4), 再重试; yeban_export_midi 本身没有拍号入参。",
                ),
                "nextStep": {
                    "tool": "yeban_edit_notes",
                    "arguments": {
                        "ops": [{ "kind": "setTimeSignature", "timeSignature": "4/4" }],
                        "autoMerge": true,
                    },
                    "action": "先把工程拍号改成 4/4 (或保持节拍语义的其它 2 的幂分母), 再导出",
                },
            }),
        ),
        MidiExportError::PpqUnrepresentable { ppq } => Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("工程的 PPQ {ppq} 装不进 SMF 的时间分度字段"),
            json!({
                "reason": "ppqUnrepresentable",
                "field": "ppq",
                "ppq": ppq,
                "received": ppq,
                "expected": "1..=32767 (SMF 头的时间分度字段只有 15 位)",
                "hint": concat!(
                    "yeban_export_midi 没有 PPQ 入参, 本工具改不了工程的 PPQ。",
                    "先用 yeban_query_project 读工程全文的 PPQ; ",
                    "若工程来自外部导入或被手工篡改, 请按模型固定的 PPQ 重建工程后再导出, ",
                    "不要试图通过导出参数绕过。",
                ),
            }),
        ),
        MidiExportError::PpqMismatch { project, encoder } => Fault::domain_with_data(
            ErrorCode::Conflict,
            format!(
                "工程 PPQ {project} 与编码器默认 PPQ {encoder} 不一致 —— 拒绝导出 (不许偷偷换算)"
            ),
            json!({
                "reason": "ppqMismatch",
                "field": "ppq",
                "projectPpq": project,
                "encoderPpq": encoder,
                "hint": concat!(
                    "这是工程时钟基准与编码器默认值不一致的构建缺陷, ",
                    "yeban_export_midi 没有可改的入参。请保留 projectPpq 与 encoderPpq 两个值上报管理侧; ",
                    "不要手工改工程 PPQ 绕过。",
                ),
            }),
        ),
        MidiExportError::Encode(error) => Fault::domain_with_data(
            ErrorCode::RenderFailed,
            format!("SMF 编码被拒绝: {error}"),
            json!({
                "reason": "encoderRejected",
                "field": "notes",
                "encoderError": error.to_string(),
                "hint": concat!(
                    "按 encoderError 定位越界音符 (pitch / velocity 必须在 0..=127, ",
                    "durationTicks 与 delta 必须装进 SMF VLQ); ",
                    "用 yeban_query_project 读取 tracks 与 clip_pool 找到音符后修正, 再重试。",
                    "若错误文本不含具体音符, 请把整条 encoderError 随问题上报。",
                ),
                "nextStep": {
                    "tool": "yeban_query_project",
                    "arguments": { "fields": ["tracks", "clip_pool"] },
                    "action": "定位越界音符并按 encoderError 修正后重试",
                },
            }),
        ),
    }
}

/// `MidiFormat` → 规范短名（响应里的 `format` 字段）。
#[must_use]
const fn format_name(format: MidiFormat) -> &'static str {
    match format {
        MidiFormat::SingleTrack => "smf0",
        MidiFormat::Parallel => "smf1",
    }
}

/// RFC 4648 §4 的标准 base64 编码（带 `=` 填充；零第三方依赖）。
///
/// # Panics
///
/// 不 panic：索引上界恒为 63 < 64（掩码 `0x3F`）。
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = chunk.get(1).copied().map_or(0, u32::from);
        let third = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (first << 16) | (second << 8) | third;
        out.push(char::from(
            BASE64_ALPHABET[((triple >> 18) & 0x3F) as usize],
        ));
        out.push(char::from(
            BASE64_ALPHABET[((triple >> 12) & 0x3F) as usize],
        ));
        if chunk.len() > 1 {
            out.push(char::from(BASE64_ALPHABET[((triple >> 6) & 0x3F) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(BASE64_ALPHABET[(triple & 0x3F) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_midi::midi::parse_smf;
    use yeban_model::samples::filled_project;

    /// RFC 4648 §10 的官方测试向量（**独立**事实源，不是从实现里导出的）。
    const RFC4648_VECTORS: [(&[u8], &str); 7] = [
        (b"", ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg=="),
        (b"fooba", "Zm9vYmE="),
        (b"foobar", "Zm9vYmFy"),
    ];

    /// 测试侧的独立解码器（与被测编码器分开写；只覆盖标准字母表 + 填充）。
    fn decode(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buffer = 0_u32;
        let mut bits = 0_u32;
        for byte in text.bytes() {
            if byte == b'=' {
                break;
            }
            let value = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                other => panic!("非法的 base64 字符: {other}"),
            };
            buffer = (buffer << 6) | u32::from(value);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push(((buffer >> bits) & 0xFF) as u8);
            }
        }
        out
    }

    #[test]
    fn base64_matches_the_rfc4648_test_vectors() {
        for (bytes, expected) in RFC4648_VECTORS {
            assert_eq!(base64_encode(bytes), expected, "编码 {bytes:?}");
            assert_eq!(decode(expected), bytes, "解码 {expected}");
        }
    }

    #[test]
    fn the_artifact_counts_match_the_parsed_smf() {
        let artifact = plan(&filled_project()).expect("filled 样本必须可导出");
        let parsed = parse_smf(&artifact.bytes).expect("回读");
        assert_eq!(parsed.notes.len(), artifact.notes, "音符数");
        // ⭐ T-FIX-62 / P2-A 复核钉：歌词必须**真的在字节里** —— `parse_smf`
        // 回读的是原始 SMF 字节中的 `FF 05` 元事件（`#317`），条数与产物
        // 自报的 `lyrics`（映射层计数）逐条对上；只对映射层计数断言证明
        // 不了字节里有事件，本条把「导出没写歌词」的探针结论钉死在字节层。
        assert_eq!(
            parsed.lyrics.len(),
            artifact.lyrics,
            "歌词条数（parse_smf 回读 FF 05）"
        );
        assert_eq!(parsed.lyrics.len(), 4, "filled 样本的四条音节各一条");
        assert_eq!(parsed.tempos.len(), artifact.tempos, "tempo 事件数");
        assert_eq!(parsed.ppq, artifact.ppq, "PPQ");
        assert_eq!(parsed.format, artifact.format, "格式");
        assert_eq!(
            artifact.sha256,
            AssetHash::of_bytes(&artifact.bytes).as_str()
        );
        assert_eq!(
            artifact.bytes.len(),
            artifact.data()["bytes"].as_u64().expect("bytes") as usize
        );
    }

    /// ⭐ `#312`：`filled` 样本的 4 条歌词是**真的**写进字节的条数；响应里的
    /// `lyrics` 读的是它（不是模型的"想写几条"）。样本没有 phonemes ⇒
    /// `unsupported` 是空数组，`unsupportedCounts` 是空对象。
    #[test]
    fn the_artifact_reports_the_lyrics_it_actually_wrote() {
        let artifact = plan(&filled_project()).expect("filled 样本必须可导出");
        assert_eq!(artifact.lyrics, 4, "do/re/mi/fa 四条");
        let data = artifact.data();
        assert_eq!(data["lyrics"], 4);
        assert_eq!(data["unsupported"], json!([]));
        assert_eq!(data["unsupportedCounts"], json!({}));
    }

    /// ⭐ T-FIX-2003159：CC 读数与 app CLI / GUI 回执同源 —— 演示工程写出 3 条
    /// CC（T1 音量泳道 3 点，全是 CC 7）；T2（音频轨）的声相泳道 3 点因无 MIDI
    /// 内容被跳过。`data()` 的四个键与回读字节逐条对账（不是只对总数）。
    #[test]
    fn the_artifact_reports_the_control_changes_it_actually_wrote() {
        let artifact = plan(&yeban_model::samples::demo_project()).expect("演示工程必须可导出");
        assert_eq!(artifact.control_changes, 3, "演示工程写出 3 条 CC 7");
        assert_eq!(
            artifact.control_changes_by_controller,
            BTreeMap::from([(7u8, 3usize)]),
            "分布只有 CC 7 × 3"
        );
        assert_eq!(
            artifact.control_changes_skipped, 3,
            "跳过 T2 声相泳道的 3 点"
        );
        assert_eq!(
            artifact.control_changes_skipped_by_reason,
            BTreeMap::from([(ControlChangeSkipReason::NoMidiContent, 3usize)]),
            "跳过原因只有无 MIDI 内容"
        );
        let data = artifact.data();
        assert_eq!(data["controlChanges"], 3);
        assert_eq!(data["controlChangesByController"], json!({ "7": 3 }));
        assert_eq!(data["controlChangesSkipped"], 3);
        assert_eq!(
            data["controlChangesSkippedByReason"],
            json!({ "noMidiContent": 3 })
        );
        // 回读字节里的 CC 事件也是 3 条 CC 7（与产物自报的读数逐条对上）。
        let parsed = parse_smf(&artifact.bytes).expect("回读");
        assert_eq!(parsed.control_changes.len(), artifact.control_changes);
        assert!(
            parsed.control_changes.iter().all(|cc| cc.controller == 7),
            "回读的 CC 全是 CC 7: {:?}",
            parsed.control_changes
        );
    }

    /// ⭐ `#312`：带 `phonemes` 的音符进 `unsupported`（`phonemes`）与
    /// `unsupportedCounts`（音符数）；歌词本身仍然照写（两条通路互不影响）。
    #[test]
    fn phonemes_are_registered_as_a_carrier_gap() {
        let mut project = filled_project();
        let mut touched = 0_u64;
        for clip in project.clip_pool.values_mut() {
            if let yeban_model::project::ClipContent::Midi { notes } = &mut clip.content {
                for note in notes.values_mut() {
                    if touched == 0 && note.syllable.is_some() {
                        note.phonemes = vec!["l".to_owned(), "a".to_owned()];
                        touched += 1;
                    }
                }
            }
        }
        assert_eq!(touched, 1, "filled 样本里必须有一颗带音节可挂");
        let artifact = plan(&project).expect("带 phonemes 的工程仍必须可导出");
        assert_eq!(artifact.phoneme_notes, 1);
        assert_eq!(artifact.lyrics, 4, "phonemes 不影响 syllable 的歌词事件");
        let data = artifact.data();
        assert_eq!(data["unsupported"], json!(["phonemes"]));
        assert_eq!(data["unsupportedCounts"], json!({ "phonemes": 1 }));
    }

    #[test]
    fn an_empty_project_is_refused_with_a_contract_code() {
        let error = plan(&YebanProjectV1::default()).expect_err("空工程没有可导出的内容");
        assert_eq!(error.domain_code(), Some(ErrorCode::RenderFailed));
    }

    /// 每一条 `MidiExportError` 的契约错误码**都不许漂移**，且 `error.data` 必须带
    /// 可执行 `hint`；能点名字段的错误必须同时给 `field`。这是 T-FIX-1090 的
    /// 恢复引导判据：只断言错误码会让 Agent 知道"失败了"，但不知道"下一步做什么"。
    #[test]
    fn every_export_error_carries_an_actionable_hint_and_points_at_its_field() {
        use std::str::FromStr;

        use yeban_midi::midi::MidiError;
        use yeban_model::EntityId;

        let track = EntityId::from_str("01ARZ3NDEKTSV4RRFFQ69G5FAV").expect("轨道 ULID");
        let clip = EntityId::from_str("01ARZ3NDEKTSV4RRFFQ69G5FAW").expect("片段 ULID");
        let cases = [
            (
                MidiExportError::NoMidiContent,
                ErrorCode::RenderFailed,
                None,
            ),
            (
                MidiExportError::DanglingClip { track, clip },
                ErrorCode::ClipNotFound,
                Some("track.clips.clipId"),
            ),
            (
                MidiExportError::UnsupportedTimeSignature { denominator: 3 },
                ErrorCode::InvalidParameterRange,
                Some("timeSignature.denominator"),
            ),
            (
                MidiExportError::PpqUnrepresentable { ppq: 70000 },
                ErrorCode::InvalidParameterRange,
                Some("ppq"),
            ),
            (
                MidiExportError::PpqMismatch {
                    project: 960,
                    encoder: 480,
                },
                ErrorCode::Conflict,
                Some("ppq"),
            ),
            (
                MidiExportError::Encode(MidiError::NoTracks),
                ErrorCode::RenderFailed,
                Some("notes"),
            ),
        ];
        for (error, expected_code, expected_field) in cases {
            let fault = map_export_error(&error);
            assert_eq!(
                fault.domain_code(),
                Some(expected_code),
                "错误码漂移: {error}"
            );
            let response = fault
                .to_tool_response()
                .expect("领域失败必须有 ToolResponse");
            let data = &response["error"]["data"];
            let object = data.as_object().expect("error.data 必须是对象");
            let hint = object["hint"]
                .as_str()
                .expect("error.data.hint 必须是字符串");
            assert!(!hint.trim().is_empty(), "hint 不许为空: {error}");
            assert!(
                object["reason"]
                    .as_str()
                    .is_some_and(|reason| !reason.is_empty()),
                "error.data.reason 必须非空: {error}"
            );
            match expected_field {
                Some(field) => assert_eq!(
                    object["field"].as_str(),
                    Some(field),
                    "可点名字段的错误必须给 field: {error}"
                ),
                None => assert!(
                    object.get("field").is_none(),
                    "没有单一字段可点的错误不应伪造 field: {error}"
                ),
            }
        }
    }

    /// `NoMidiContent` 的下一步必须真的能调用，而不是一句空话：指向只读的
    /// `yeban_query_project`，并点名 `tracks` / `clip_pool` 两个字段。
    #[test]
    fn no_midi_content_next_step_is_a_replayable_query() {
        let fault = map_export_error(&MidiExportError::NoMidiContent);
        let response = fault.to_tool_response().expect("领域失败");
        let step = &response["error"]["data"]["nextStep"];
        assert_eq!(step["tool"], json!("yeban_query_project"));
        assert_eq!(step["arguments"]["fields"], json!(["tracks", "clip_pool"]));
        assert!(
            step["action"]
                .as_str()
                .is_some_and(|action| !action.is_empty()),
            "nextStep.action 必须非空"
        );
    }
}
