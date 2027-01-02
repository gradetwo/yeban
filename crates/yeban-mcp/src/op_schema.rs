//! `yeban_edit_notes` 的 `ops` **item schema**（`tools/list` 的

use serde_json::{Map, Value, json};

use yeban_model::music::{
    MICRO_TIMING_MAX_ABS, MIDI_PITCH_MAX, MIDI_VELOCITY_MAX, NOTE_DETUNE_CENTS_MAX_ABS,
    PITCH_BEND_CENTS_MAX_ABS, PROBABILITY_MAX, PROBABILITY_MIN, RATCHET_MAX, RATCHET_MIN,
};
use yeban_model::project::{MAX_BPM, MAX_TIMELINE_TICK, MIN_BPM};

use crate::domain::extension_pure::{CURVE_NAMES, LANE_NAMES};
use crate::domain::notes::{
    ADD_CHORD_KIND, ADD_NOTES_KIND, DEVICE_KINDS, FADE_IN_TICKS_FIELD, FADE_OUT_TICKS_FIELD,
    LANE_WRITE_MODES, LOOP_ENABLED_FIELD, LOOP_END_TICK_FIELD, LOOP_START_TICK_FIELD,
    MAX_DEVICE_PARAMS, MAX_DISPLAY_NAME_CHARS, OP_KINDS, PLACEMENT_ADD_FIELDS,
    PLACEMENT_DELTA_TICK_FIELD, PLACEMENT_IDS_FIELD, PLACEMENT_KIND_ADD, PLACEMENT_KIND_FIELD,
    PLACEMENT_KIND_MOVE, PLACEMENT_KIND_REMOVE, PLACEMENT_KIND_RESIZE, PLACEMENT_KIND_SOURCE_START,
    PLACEMENT_KIND_SWAP, PLACEMENT_KINDS, PLACEMENT_MOVE_FIELDS, PLACEMENT_REMOVE_FIELDS,
    PLACEMENT_RESIZE_FIELDS, PLACEMENT_SOURCE_START_FIELDS, PLACEMENT_SWAP_FIELDS,
    PLACEMENT_TARGET_TRACK_FIELD, SELECTION_END_TICK_FIELD, SELECTION_NOTE_IDS_FIELD,
    SELECTION_START_TICK_FIELD, SOURCE_START_SAMPLES_FIELD, TRACK_KINDS,
};
use crate::tools::ToolSpec;

/// `timeSignature` 实参形状：与 `yeban_open_project` 同一份单定义
/// （`ToolSpec::time_signature_schema`，文本形与对象形等价），只换本 op 的
/// 说明；映射点 op 另接受 `null`（删点）。
fn time_signature_op_schema(description: &str, nullable: bool) -> Value {
    let mut schema = ToolSpec::time_signature_schema();
    let object = schema
        .as_object_mut()
        .expect("time_signature_schema is an object");
    object.insert(
        "description".to_owned(),
        Value::String(description.to_owned()),
    );
    if nullable {
        object.insert("type".to_owned(), json!(["string", "object", "null"]));
        if let Some(any_of) = object.get_mut("anyOf").and_then(Value::as_array_mut) {
            any_of.push(json!({
                "type": "null",
                "description": "删除该映射点（点不存在 ⇒ `timeSignaturePointNotFound`）",
            }));
        }
    }
    schema
}

/// 一个 op 分支：判别键 + 必填集 + 属性 + （可选）封闭性。
fn op(kind: &str, description: &str, required: &[&str], properties: Value, closed: bool) -> Value {
    json!({
        "type": "object",
        "title": kind,
        "description": description,
        "required": required,
        "properties": properties,
        "additionalProperties": !closed,
    })
}

/// Add the shared optional selection-filter fields to a clip-level transform op.
fn with_selection_filter(mut properties: Value) -> Value {
    let map = properties
        .as_object_mut()
        .expect("op properties must be a JSON object");
    map.insert(
        SELECTION_NOTE_IDS_FIELD.to_owned(),
        json!({
            "type": "array",
            "items": {"type": "string"},
            "description": "可选选区音符 id 列表；只处理这些音符。重复 id ⇒ `duplicateSelectionNoteIds`，不在目标片段的 id ⇒ `selectionNoteIdsNotFound`",
        }),
    );
    map.insert(
        SELECTION_START_TICK_FIELD.to_owned(),
        json!({
            "type": "integer",
            "minimum": 0,
            "description": "可选选区起点 tick（960 PPQ，含）；按音符 `start` 过滤",
        }),
    );
    map.insert(
        SELECTION_END_TICK_FIELD.to_owned(),
        json!({
            "type": "integer",
            "minimum": 0,
            "description": "可选选区终点 tick（不含，须大于 `startTick`）；按音符 `start` 过滤",
        }),
    );
    properties
}

/// 一个 `kind` 判别属性。
fn sampler_binding_schema() -> Value {
    json!({
        "type": ["string", "null", "object"],
        "anyOf": [
            {
                "type": "string",
                "minLength": 1,
                "description": "SFZ 定义文件路径（落在采样库根之下的绝对路径存入时改写成 assets/samples/ ＋ 库根下相对部分，其余原样；不查存在性）",
            },
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["path"],
                "properties": {
                    "path": {
                        "type": "string",
                        "minLength": 1,
                        "description": "SFZ 定义文件路径（存入归一化同字符串形）",
                    },
                    "noteOctaveOverride": {
                        "type": ["integer", "null"],
                        "enum": [-24, -12, 0, 12, 24, null],
                        "description": "工程手动八度覆盖 (c)（台账 §14.4 阶段 2）：整轨键位移位半音数，只认八度步；null 或缺键 = 不设覆盖（走自动检测）。采样库八度记法与 IPN 不一致、又无嵌入根音证据时用它自救",
                    },
                },
                "description": "对象形：路径 + 可选八度覆盖；未知键响亮拒绝",
            },
            { "type": "null", "description": "解绑（缺键 ≠ 解绑）" },
        ],
        "description": "字符串 = 只给路径；对象 = 路径 + 八度覆盖；null = 解绑（缺键 ≠ 解绑）",
    })
}

/// 音轨布尔开关（`setTrackMute` / `setTrackSolo` / `setTrackPolarity`）的分支。
fn track_flag_op(
    kind_name: &'static str,
    description: &str,
    alias: &str,
    alias_description: &str,
) -> Value {
    let mut properties = json!({
        "kind": kind(kind_name),
        "trackId": id("目标音轨身份（可选；缺省 = 工具顶层的 `trackId`）"),
        "value": {
            "type": "boolean",
            "description": "目标态（规范键；不做真假值强转）",
        },
    });
    if matches!(kind_name, "setTrackMute" | "setTrackSolo") {
        properties
            .as_object_mut()
            .expect("properties 必须是对象")
            .insert(
                "trackIds".to_owned(),
                json!({
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "maxItems": crate::domain::notes::MAX_BATCH_IDS,
                    "description": "Batch target track IDs (mutually exclusive with `trackId`); over 1024 entries is loudly rejected, split into chunks.",
                }),
            );
    }
    properties
        .as_object_mut()
        .expect("properties 必须是对象")
        .insert(
            alias.to_owned(),
            json!({
                "type": "boolean",
                "description": alias_description,
            }),
        );
    json!({
        "type": "object",
        "title": kind_name,
        "description": description,
        "required": ["kind"],
        "anyOf": [
            { "required": ["value"] },
            { "required": [alias] },
        ],
        "properties": properties,
        "additionalProperties": false,
    })
}

fn kind(kind: &'static str) -> Value {
    json!({ "const": kind })
}

/// 一个 EntityId 属性（26 字符 ULID 文本）。
fn id(description: &str) -> Value {
    json!({
        "type": "string",
        "description": format!("{description}（26 字符 ULID）"),
        "minLength": 26,
        "maxLength": 26,
    })
}

/// 一个非负整数属性。
fn uint(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 0, "description": description })
}

/// 一个非空字符串属性。
fn non_empty(description: &str) -> Value {
    json!({ "type": "string", "minLength": 1, "description": description })
}

/// 一个受统一显示名长度上限约束的非空字符串属性。
fn bounded_non_empty(description: &str) -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": MAX_DISPLAY_NAME_CHARS,
        "description": description,
    })
}

/// 一条弯音曲线的 JSON schema（`add.note.pitchBendCurve` 与 `setNotePitchShape`
fn pitch_bend_curve_schema(description: &str) -> Value {
    json!({
        "type": "array",
        "description": description,
        "items": {
            "type": "array",
            "minItems": 2,
            "maxItems": 2,
            "items": {
                "type": "integer",
                "description": "第 0 项 = tick（≥ 0），第 1 项 = cents（±1200）",
            },
        },
    })
}

/// 一个滑音对象的 JSON schema（`add.note.slide` 与 `setNotePitchShape` 的滑音字段
fn slide_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "required": ["durationTicks", "targetPitch"],
        "properties": {
            "durationTicks": {
                "type": "integer",
                "minimum": 1,
                "description": "滑音时值（tick，必须非零）",
            },
            "targetPitch": {
                "type": "integer",
                "minimum": 0,
                "maximum": MIDI_PITCH_MAX,
                "description": "滑音结束时的目标音高（MIDI 0..=127）",
            },
            "curve": {
                "type": "string",
                "enum": CURVE_NAMES,
                "description": "Curve shape (optional, defaults to Linear). Accepts only the 6 canonical names: Linear, Exponential, Logarithmic, SCurve, Hold, Step; aliases and lowercase spellings are rejected. Semantics: Hold keeps the start value until the next point (zero-order hold), while Step jumps to the end value immediately at the start of the segment.",
            },
        },
        "additionalProperties": false,
    })
}

/// `add` 的 `note` 对象（`parse_note` 的字段全集，多一个键就响亮拒绝）。
fn note_object() -> Value {
    json!({
        "type": "object",
        "description": "音符载荷；`NOTE_FIELDS` 之外的键一律 `INVALID_PARAMETER_RANGE`",
        "required": ["startTick", "pitch", "durationTicks"],
        "properties": {
            "id": {
                "type": "string",
                "description": "可选；缺省由 (startTick, pitch, durationTicks) 确定性派生",
            },
            "startTick": uint("起点（tick，960 PPQ）"),
            "pitch": {
                "type": "integer",
                "minimum": 0,
                "maximum": MIDI_PITCH_MAX,
                "description": "音高（MIDI 0..=127）",
            },
            "durationTicks": {
                "type": "integer",
                "minimum": 1,
                "description": "时值（tick；0 由模型的 `ZeroDuration` 拒绝）",
            },
            "velocity": {
                "type": "integer",
                "minimum": 0,
                "maximum": MIDI_VELOCITY_MAX,
                "description": "力度（可选；缺省 `DEFAULT_VELOCITY`）",
            },
            "channel": {
                "type": "integer",
                "minimum": 0,
                "maximum": 15,
                "description": "MIDI 通道（可选，0..=15；缺省遵循所属轨道默认通道）",
            },
            "probability": {
                "type": "number",
                "minimum": 0,
                "maximum": 1,
                "description": "确定性概率触发（可选）",
            },
            "ratchet": {
                "type": "integer",
                "minimum": RATCHET_MIN,
                "maximum": RATCHET_MAX,
                "description": "连击细分（可选）",
            },
            "microTimingTicks": {
                "type": "integer",
                "minimum": -MICRO_TIMING_MAX_ABS,
                "maximum": MICRO_TIMING_MAX_ABS,
                "description": "起点偏移（可选，tick）",
            },
            "pitchBendCurve": pitch_bend_curve_schema(&format!(
                "弯音曲线（可选，缺省无弯音）：`[tick, cents]` 数组，tick 为音符局部坐标（0 = 起点）且严格升序，cents 相对 `pitch`（-{max}..={max}，模型 `MidiNote::validate` 把关，`ADR-0012` D1-D7）",
                max = PITCH_BEND_CENTS_MAX_ABS
            )),
            "slide": slide_schema("滑音（可选，缺省 = 无滑音）。`durationTicks` 与 `targetPitch` **必填**（没有目标的滑音不是滑音）；未知键响亮拒绝"),
            "syllable": {
                "type": "string",
                "maxLength": yeban_model::project::MAX_NOTE_SYLLABLE_BYTES,
                "description": "歌词音节（可选，字符串；按 UTF-8 字节计数，上限 256 字节 = 模型 MAX_NOTE_SYLLABLE_BYTES；中文约 85 字）",
            },
            "phonemes": {
                "type": "array",
                "maxItems": yeban_model::project::MAX_NOTE_PHONEMES,
                "items": {
                    "type": "string",
                    "maxLength": yeban_model::project::MAX_NOTE_PHONEME_BYTES,
                },
                "description": "音素序列（可选，字符串数组；缺省 = 空 = 无音素；最多 64 项，每项按 UTF-8 字节最多 64 字节）",
            },
            "detuneCents": {
                "type": ["number", "null"],
                "minimum": -NOTE_DETUNE_CENTS_MAX_ABS,
                "maximum": NOTE_DETUNE_CENTS_MAX_ABS,
                "description": "逐音微分音偏移（可选，音分 ±1200；null 或省略 = 0 音分，标准 12-TET）",
            },
        },
        "additionalProperties": false,
    })
}

/// `device.params.items` 的紧凑通用 schema（完整 252+13 参数字典由
/// `yeban_list_instruments(includeEffectParams: true)` 提供，避免 `tools/list` 膨胀 230+ KB）。
fn device_param_compact_item() -> Value {
    json!({
        "type": "object",
        "description": "Device parameter {name, value, unit?}; query yeban_list_instruments(includeEffectParams: true) for the full parameter catalog.",
        "required": ["name", "value"],
        "properties": {
            "name": { "type": "string", "minLength": 1 },
            "value": { "type": "number" },
            "unit": { "type": ["string", "null"] },
        },
        "additionalProperties": false,
    })
}

fn device_object() -> Value {
    json!({
        "type": "object",
        "description": "Example: {\"name\":\"EQ\",\"kind\":\"InternalEffect\",\"bypassed\":false,\"params\":[{\"name\":\"eq_low_gain\",\"value\":3.0}]}. Set kind:\"InternalInstrument\" with modal_model for modal synth.",
        "required": [
            "name",
            "kind",
        ],
        "properties": {
            "deviceId": id("Optional ULID; deterministically derived when omitted."),
            "name": bounded_non_empty("Device display name (non-empty, not whitespace-only, no control/zero-width characters, max 200 Unicode codepoints; same guard as setDeviceName, violations reject with parameterMustBeNonEmpty, longer rejects with nameTooLong)"),
            "kind": {
                "type": "string",
                "enum": DEVICE_KINDS,
                "description": "Device kind",
            },
            "bypassed": {
                "type": "boolean",
                "default": false,
                "description": "Bypass switch (defaults to false)",
            },
            "latencySamples": {
                "type": "integer",
                "minimum": 0,
                "maximum": u64::from(yeban_model::project::MAX_DEVICE_LATENCY_SAMPLES),
                "description": "External device latency in samples (0..=96000, default 0)",
            },
            "params": {
                "type": "array",
                "maxItems": MAX_DEVICE_PARAMS,
                "description": "Effect/instrument params (defaults to [], at most 512 entries; more rejects with deviceParamsTooMany); use yeban_list_instruments(includeEffectParams: true) for valid names. An InternalEffect with zero recognised params is inert and warns internalEffectNoArmingParams; an InternalInstrument on a non-Midi track warns internalInstrumentOnNonMidiTrack.",
                "items": device_param_compact_item(),
            },
        },
        "additionalProperties": false,
    })
}

/// `setAutomationLane` 的 `lane` 对象。
fn lane_object() -> Value {
    json!({
        "type": "object",
        "description": "自包含的泳道寻址 + 属性覆盖（`remove:true` 与属性键互斥）",
        "required": ["lane"],
        "properties": {
            "lane": {
                "type": "string",
                "enum": LANE_NAMES,
                "description": "自动化目标变体名（与 `yeban_edit_automation` 同一份词表）",
            },
            "edgeId": id("SendGain 的发送边身份（该目标必填）"),
            "slotIndex": uint("DeviceParam 的设备链插槽下标"),
            "paramIndex": uint("DeviceParam 的参数下标"),
            "macroIndex": uint("Macro 的宏下标"),
            "controller": {
                "type": "integer",
                "minimum": 0,
                "maximum": 127,
                "description": "MidiCc 的控制器号（该目标必填，0..=127）",
            },
            "channel": {
                "type": "integer",
                "minimum": 0,
                "maximum": 15,
                "description": "MidiCc 的 MIDI 通道（可选，0..=15；缺省沿用本轨通道；越界 invalidMidiChannel 拒绝）",
            },
            "readEnabled": {
                "type": "boolean",
                "description": "读开关（可选；缺省 = 保留现值）",
            },
            "writeMode": {
                "type": "string",
                "enum": LANE_WRITE_MODES,
                "description": "写模式（可选；缺省 = 保留现值）",
            },
            "domain": {
                "description": "取值域覆盖：{min,max} = 设显式覆盖，null = 清掉覆盖，缺省 = 保留现值",
                "oneOf": [
                    { "type": "null" },
                    {
                        "type": "object",
                        "required": ["min", "max"],
                        "properties": {
                            "min": { "type": "number" },
                            "max": { "type": "number" },
                        },
                        "additionalProperties": false,
                    },
                ],
            },
            "remove": {
                "type": "boolean",
                "description": "true = 取走这条泳道（与属性键同给是 `removeTakesNoProperties`）",
            },
        },
        "additionalProperties": false,
    })
}

/// `removeAutomationPoint` 的 `point` 对象（泳道寻址 + `tick`/`pointId` 二选一）。
fn point_object() -> Value {
    json!({
        "type": "object",
        "description": "泳道寻址 + 点寻址；`tick` 与 `pointId` **恰好给一个**",
        "required": ["lane"],
        "properties": {
            "lane": { "type": "string", "enum": LANE_NAMES },
            "edgeId": id("SendGain 的发送边身份（该目标必填）"),
            "slotIndex": uint("DeviceParam 的设备链插槽下标"),
            "paramIndex": uint("DeviceParam 的参数下标"),
            "macroIndex": uint("Macro 的宏下标"),
            "controller": {
                "type": "integer",
                "minimum": 0,
                "maximum": 127,
                "description": "MidiCc 的控制器号（该目标必填，0..=127）",
            },
            "channel": {
                "type": "integer",
                "minimum": 0,
                "maximum": 15,
                "description": "MidiCc 的 MIDI 通道（可选，0..=15；缺省沿用本轨通道；越界 invalidMidiChannel 拒绝）",
            },
            "tick": uint("点的时间位置（与 `pointId` 恰好给一个）"),
            "pointId": id("点的显式身份（与 `tick` 恰好给一个）"),
        },
        "additionalProperties": false,
        "oneOf": [
            { "required": ["tick"] },
            { "required": ["pointId"] },
        ],
    })
}

/// `setSection` 的 `section` 载荷。
fn section_object() -> Value {
    json!({
        "type": "object",
        "description": "自包含的段落载荷（`create` 显式区分新建/更新；属性按合并语义施加）。`sectionId` 必须由调用方自备（26 字符 ULID），新建不会自动分配身份",
        "required": ["sectionId"],
        "properties": {
            "sectionId": id("段落身份（调用方自备 26 字符 ULID；新建不自动分配）"),
            "create": {
                "type": "boolean",
                "description": "true = 新建（`name` 与非空 `endTick` 必填；`startTick` 省略按 0），false/缺省 = 更新",
            },
            "name": bounded_non_empty("段落名（`create:true` 时必填，上限 200 Unicode 码点）"),
            "startTick": uint("区间起点（tick；`create:true` 时省略按 0）"),
            "endTick": uint("区间终点（tick；模型要求 > startTick；`create:true` 时必填，缺 ⇒ `sectionEndTickRequiredWhenCreating`）"),
            "color": {
                "type": ["string", "null"],
                "description": "非空字符串 = 覆盖；null = 清空",
            },
        },
        "additionalProperties": false,
    })
}

/// `setScene` 的 `scene` 载荷。
fn scene_object() -> Value {
    json!({
        "type": "object",
        "description": "自包含的场景载荷（`create` 显式区分新建/更新；属性按合并语义施加）。`sceneId` 必须由调用方自备（26 字符 ULID），新建不会自动分配身份",
        "required": ["sceneId"],
        "properties": {
            "sceneId": id("场景身份（调用方自备 26 字符 ULID；新建不自动分配）"),
            "create": {
                "type": "boolean",
                "description": "true = 新建（`name` 必填），false/缺省 = 更新",
            },
            "name": bounded_non_empty("场景名（`create:true` 时必填，上限 200 Unicode 码点，超长 ⇒ nameTooLong）"),
            "tempo": {
                "type": ["number", "null"],
                "description": format!("速度覆盖（BPM {MIN_BPM}..={MAX_BPM}）；null = 清空 = 跟随工程速度"),
            },
            "color": {
                "type": ["string", "null"],
                "description": "非空字符串 = 覆盖；null = 清空",
            },
        },
        "additionalProperties": false,
    })
}

/// `ops` 数组的 item schema：`OP_KINDS` 里的每个 kind 一个分支。
#[must_use]
pub fn ops_items() -> Value {
    let mut items = json!({
        "$defs": {
            "Note": note_object(),
        },
        "oneOf": [
            op(
                "add",
                "在目标片段里插入一个音符。操作对象上的多余键被**静默忽略**；`note` 里的未知键会被响亮拒绝",
                &["kind", "note"],
                json!({ "kind": kind("add"), "note": { "$ref": "#/$defs/Note" } }),
                false,
            ),
            op(
                ADD_CHORD_KIND,
                "一次插入一个和弦：`notes` 里各音共享起点（起点不齐 ⇒ `chordStartTickMismatch`，`data.opIndex` 点名第几组）；展开成 per-note 的 `add`，与 `add` 同一条撤销语义；操作对象上的未知键会被响亮拒绝",
                &["kind", "notes"],
                json!({ "kind": kind(ADD_CHORD_KIND), "notes": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "$ref": "#/$defs/Note" },
                    "description": "和弦内各音（与 `add` 的 `note` 同一形状；起点必须相同）",
                } }),
                true,
            ),
            op(
                ADD_NOTES_KIND,
                "一次插入一批音符：`notes` 里各音起点独立（旋律批量录入）；展开成 per-note 的 `add`，与 `add` 同一条撤销语义；操作对象上的未知键会被响亮拒绝",
                &["kind", "notes"],
                json!({ "kind": kind(ADD_NOTES_KIND), "notes": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "$ref": "#/$defs/Note" },
                    "description": "本批音符（与 `add` 的 `note` 同一形状；起点各自独立）",
                } }),
                true,
            ),
            op(
                "delete",
                "按键身份删除一个音符；多余键被静默忽略。可选 `clipId` 自带目标片段（第五份报告 B-4）：给了 ⇒ 本条不读工具顶层 `clipId`（顶层降为同批其它形态的缺省）；没给 ⇒ 沿旧口径读顶层",
                &["kind", "noteId"],
                json!({
                    "kind": kind("delete"),
                    "noteId": id("要删除的音符身份"),
                    "clipId": id("可选：目标片段（自带寻址，给了就不读顶层 `clipId`）"),
                }),
                false,
            ),
            op(
                "move",
                "平移一个音符（`deltaTick` / `deltaPitch` 是增量，至少给一个，缺的按 0）；只接受 `kind`/`noteId`/`deltaTick`/`deltaPitch`，未知键与 per-op `clipId`/`trackId` 被响亮拒绝（目标片段与音轨用工具顶层 `clipId`/`trackId` 寻址）",
                &["kind", "noteId"],
                json!({
                    "kind": kind("move"),
                    "noteId": id("要平移的音符身份"),
                    "deltaTick": { "type": "integer", "description": "tick 增量（可为负；省略按 0，与 deltaPitch 至少给一个）" },
                    "deltaPitch": {
                        "type": "integer",
                        "minimum": -128,
                        "maximum": 127,
                        "description": "半音增量（i8；省略按 0，与 deltaTick 至少给一个）",
                    },
                }),
                true,
            ),
            op(
                "velocity",
                "改一个音符的力度；多余键被静默忽略",
                &["kind", "noteId", "velocity"],
                json!({
                    "kind": kind("velocity"),
                    "noteId": id("目标音符身份"),
                    "velocity": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MIDI_VELOCITY_MAX,
                    },
                }),
                false,
            ),
            op(
                "setNoteTiming",
                "把音符的起点/时值设为绝对值（不改音高、力度与表现力字段）；两个旧值由服务端从当前文档读取，操作对象上的多余键被响亮拒绝",
                &["kind", "noteId", "startTick", "durationTicks"],
                json!({
                    "kind": kind("setNoteTiming"),
                    "noteId": id("目标音符身份"),
                    "startTick": uint("新起点（tick，960 PPQ）"),
                    "durationTicks": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "新时值（tick；0 由模型的 `ZeroDuration` 拒绝）",
                    },
                }),
                true,
            ),
            op(
                "setNoteExpression",
                "整体替换一个已有音符的三个表现力字段（触发概率 / 连击 / 微时序）。三个键**全部必填**（缺键 ⛔ 不等于 `null`）：`null` = 清空 = 模型的 `None`（必然触发 / 等价于 1 / 无偏移）。三个旧值由服务端从**当前文档**读取（⛔ 不信调用方），操作对象上的多余键被响亮拒绝",
                &[
                    "kind",
                    "noteId",
                    "probability",
                    "ratchet",
                    "microTimingTicks",
                ],
                json!({
                    "kind": kind("setNoteExpression"),
                    "noteId": id("目标音符身份"),
                    "probability": {
                        "type": ["number", "null"],
                        "minimum": PROBABILITY_MIN,
                        "maximum": PROBABILITY_MAX,
                        "description": "触发概率 0.0..=1.0 且有限；null = 清空 = 必然触发",
                    },
                    "ratchet": {
                        "type": ["integer", "null"],
                        "minimum": RATCHET_MIN,
                        "maximum": RATCHET_MAX,
                        "description": "连击次数 1..=16；null = 清空 = 等价于 1",
                    },
                    "microTimingTicks": {
                        "type": ["integer", "null"],
                        "minimum": -MICRO_TIMING_MAX_ABS,
                        "maximum": MICRO_TIMING_MAX_ABS,
                        "description": "起点微偏移 -240..=240 tick；null = 清空 = 无偏移",
                    },
                }),
                true,
            ),
            op(
                "setNotePitchShape",
                "整体替换一个已有音符的**音高形状** (弯音曲线 ＋ 滑音)。载荷**只带新值**: `newPitchBendCurve` 与 `newSlide` **全部必填**; 旧值由服务端从当前文档读, 写 `oldPitchBendCurve` / `oldSlide` 进来是**未知键**、响亮拒绝。弯音\"无\"只有空数组一种拼法 (`newPitchBendCurve: []`, ⛔ 无 `null`), 滑音用 `newSlide: null` 清空; 两者同时存在时**相加**。多余键被响亮拒绝",
                &[
                    "kind",
                    "noteId",
                    "newPitchBendCurve",
                    "newSlide",
                ],
                json!({
                    "kind": kind("setNotePitchShape"),
                    "noteId": id("目标音符身份"),
                    "newPitchBendCurve": pitch_bend_curve_schema(
                        "修改后的弯音曲线（空数组 = 清空 = 无弯音；数值边界由模型 `MidiNote::validate` 把关）"
                    ),
                    "newSlide": {
                        "description": "修改后的滑音（null = 清空 = 无滑音）",
                        "oneOf": [{ "type": "null" }, slide_schema("修改后的滑音对象")],
                    },
                }),
                true,
            ),
            op(
                "setPitchBendPoint",
                "增删改一个音符的**单个**弯音点: `cents` 是整数 ⇒ 在 `tick` 处插入或改值; `cents` 是 `null` ⇒ 删除该 tick 的点 (本来没有 ⇒ `ENTITY_NOT_FOUND` / `pitchBendPointNotFound`)。`tick` 是**音符局部** tick（0 = 本音符起点，跟着音符走，不与工程/摆放坐标换算；与 `pitchBendCurve` 的键同一坐标系，ADR-0012 D1），`cents` ∈ ±1200。求值语义（ADR-0012 D5/D6）：首点之前一律取 0，相邻点之间线性插值，末点之后保持末值；落在音符时值之外的点合法但永不采样。载荷**只带新值**: 旧值由服务端从当前文档读, 写 `oldCents` 进来是**未知键**、响亮拒绝。要整条替换曲线用 `setNotePitchShape`。多余键被响亮拒绝",
                &["kind", "noteId", "tick", "cents"],
                json!({
                    "kind": kind("setPitchBendPoint"),
                    "noteId": id("目标音符身份"),
                    "tick": uint("弯音点所在的**音符局部** tick（0 = 本音符起点；与 `pitchBendCurve` 的键同一坐标系，ADR-0012 D1）"),
                    "cents": {
                        "type": ["integer", "null"],
                        "minimum": -PITCH_BEND_CENTS_MAX_ABS,
                        "maximum": PITCH_BEND_CENTS_MAX_ABS,
                        "description": "音分 ±1200；null = 删除该 tick 的点",
                    },
                }),
                true,
            ),
            op(
                "setNoteDetune",
                "设置或清空单个音符的逐音微分音偏移（`detuneCents` ∈ ±1200 音分，`null` = 清空 / 恢复标准 12-TET）。适合纯律/三分损益/微分音定弦，无需借用常量弯音曲线",
                &["kind", "noteId", "detuneCents"],
                json!({
                    "kind": kind("setNoteDetune"),
                    "noteId": id("目标音符身份"),
                    "detuneCents": {
                        "type": ["number", "null"],
                        "minimum": -NOTE_DETUNE_CENTS_MAX_ABS,
                        "maximum": NOTE_DETUNE_CENTS_MAX_ABS,
                        "description": "逐音微分音偏移（音分 ±1200；null = 清空）",
                    },
                }),
                true,
            ),
            op(
                "transposeClip",
                "整片段移调：把顶层 `clipId` 那条 MIDI 片段里的**每个**音符平移 `deltaPitch` 个半音（无选区编译成一条紧凑 ShiftClipNotes、一步撤销；半音级，⛔ 读谱调）。回执 affectedNoteCount/changedNoteCount 按片段内唯一音符计数，共享该片段的多个 placement 不重复计数",
                &["kind", "deltaPitch"],
                json!({
                    "kind": kind("transposeClip"),
                    "deltaPitch": {
                        "type": "integer",
                        "minimum": -128,
                        "maximum": 127,
                        "description": "半音增量（i8）；0 合法（一条不动的移调）；目标片段由工具顶层的 clipId 给出",
                    },
                }),
                true,
            ),
            op(
                "shiftClip",
                "整片段平移：把顶层 `clipId` 那条 MIDI 片段里的**每个**音符同量平移 `deltaTick` + `deltaPitch`（拖拽双轴形态，至少给一个增量；无选区编译成一条紧凑 ShiftClipNotes、一步撤销，回执 affectedNoteCount/changedNoteCount 按片段内唯一音符计数、共享 placement 不重复计数；可选 noteIds/startTick/endTick 选区，有选区时逐音展开）。拖拽多步请配合顶层 `gestureId`/`gesturePhase` 合并成一次提交",
                &["kind"],
                json!({
                    "kind": kind("shiftClip"),
                    "deltaTick": {"type": "integer", "description": "tick 增量（可为负，缺省 0）"},
                    "deltaPitch": {"type": "integer", "minimum": -128, "maximum": 127, "description": "半音增量（可为负，缺省 0）"},
                    "noteIds": {"type": "array", "items": {"type": "string"}, "description": "可选选区音符 id"},
                    "startTick": {"type": "integer", "minimum": 0},
                    "endTick": {"type": "integer", "minimum": 0},
                }),
                true,
            ),
            op(
                "scaleSnapClip",
                "音阶吸附：把顶层 `clipId`（或 `clipIds` 批量）里选区音符吸到 `root` + `scale`/`mode` 的最近调内音；等距 tie 由 `tiePolicy`（down/up，缺省 down）服务端定义；可选 `duplicatePolicy` keep/dropQuietest 处理吸附后同 (tick,pitch) 重复音；服务端一次展开为少量 `move`，一步撤销；响应 warnings 回 pitchTransformSummary（改动摘要）",
                &["kind", "root"],
                json!({
                    "kind": kind("scaleSnapClip"),
                    "root": {
                        "oneOf": [{"type": "string"}, {"type": "integer", "minimum": 0, "maximum": 11}],
                        "description": "主音音名（C..B/#/b）或音级 0..=11",
                    },
                    "scale": {"type": "string", "description": "目标音阶/调式（major/minor/dorian/phrygian/lydian/mixolydian/locrian/harmonicMinor/melodicMinor/pentatonicMajor/pentatonicMinor/chromatic）"},
                    "mode": {"type": "string", "description": "`scale` 的别名（二者同时给必须一致）"},
                    "tiePolicy": {"type": "string", "enum": ["down", "up"], "description": "等距吸附平局方向，缺省 down"},
                    "duplicatePolicy": {"type": "string", "enum": ["keep", "dropQuietest"], "description": "重复 (tick,pitch) 处理，缺省 keep"},
                    "noteIds": {"type": "array", "items": {"type": "string"}, "description": "可选选区音符 id（重复/未知 id 响亮拒绝）"},
                    "startTick": {"type": "integer", "minimum": 0},
                    "endTick": {"type": "integer", "minimum": 0},
                    "clipIds": {"type": "array", "items": {"type": "string"}, "description": "可选跨片段批量目标；省略=顶层 clipId"},
                }),
                true,
            ),
            op(
                "modeTransformClip",
                "调式变换：在主音 `root` 下，把 `fromMode`（别名 `fromScale`）音阶的同度数音映射到 `toMode`（别名 `toScale`）；非调内音先按 `tiePolicy` 归位；支持 noteIds 选区与 clipIds 跨片段批量；duplicatePolicy 处理重复音；响应 warnings 回 pitchTransformSummary",
                &["kind", "root", "fromMode", "toMode"],
                json!({
                    "kind": kind("modeTransformClip"),
                    "root": {
                        "oneOf": [{"type": "string"}, {"type": "integer", "minimum": 0, "maximum": 11}],
                        "description": "主音音名或音级 0..=11",
                    },
                    "fromMode": {"type": "string", "description": "源调式（别名 fromScale）"},
                    "toMode": {"type": "string", "description": "目标调式（别名 toScale，音数必须与源调式相同）"},
                    "tiePolicy": {"type": "string", "enum": ["down", "up"], "description": "非调内音归位平局方向，缺省 down"},
                    "duplicatePolicy": {"type": "string", "enum": ["keep", "dropQuietest"], "description": "重复 (tick,pitch) 处理，缺省 keep"},
                    "noteIds": {"type": "array", "items": {"type": "string"}},
                    "startTick": {"type": "integer", "minimum": 0},
                    "endTick": {"type": "integer", "minimum": 0},
                    "clipIds": {"type": "array", "items": {"type": "string"}},
                }),
                true,
            ),
            op(
                "quantizeClip",
                "整片段量化：把顶层 `clipId` 那条 MIDI 片段里**每个**音符的 `start` 吸到 `gridTicks` 的最近整数倍（`strengthPermille` < 1000 时只走比例距离；可选 `swingPermille` 0..=1000 按 GUI 量化摇摆口径移动奇数格线：0 = 平直，500 = 奇数格线后移 25% 网格（gridTicks*swingPermille/2000 = gridTicks/4，如 240→300），250 = +12.5%、1000 = +50%；⛔ 与 generate_drum_pattern / propose_section 的 swingPermille 同名异义：鼓机/段落口径 500 = 平直、范围 500..=1000；摇摆为 0 时已在格上的音符不动，摇摆非零时奇数线上的音符随线后移；微时值按强度同比拉回（`strengthPermille` 1000 清空微时值）；支持 `noteIds` / `startTick` / `endTick` 选区；一步撤销）",
                &["kind", "gridTicks"],
                with_selection_filter(json!({
                    "kind": kind("quantizeClip"),
                    "gridTicks": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "量化栅格（tick）；960 PPQ 下 240=十六分音符、480=八分、960=四分",
                    },
                    "strengthPermille": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 1000,
                        "description": "量化强度（‰）；缺省 1000 = 完全吸附；0 合法（什么都不动）",
                    },
                    "swingPermille": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 1000,
                        "description": "摇摆（‰，0..=1000）；缺省 0 = 平直/不摆动；500 = 奇数格线后移 25% 网格（gridTicks*swingPermille/2000 = gridTicks/4，如 240→300）；250 = +12.5%、1000 = +50%；与 GUI 量化摇摆同口径；⛔ 与 generate_drum_pattern / propose_section 的 swingPermille 同名异义（鼓机/段落口径 500 = 平直、范围 500..=1000）；越界响亮拒绝",
                    },
                })),
                true,
            ),
            op(
                "invertClip",
                "整片段倒影：把顶层 `clipId` 那条 MIDI 片段里**每个**音符绕 `axisPitch` 轴镜像（`axisPitch` 缺省 = 片段音域中点 ⇒ 恒不越界；显式轴镜像后越出 0..=127 ⇒ `OUT_OF_RANGE`；一步撤销）",
                &["kind"],
                json!({
                    "kind": kind("invertClip"),
                    "axisPitch": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MIDI_PITCH_MAX,
                        "description": "倒影轴音高（可选；缺省 = 片段音域中点）",
                    },
                }),
                true,
            ),
            op(
                "retrogradeClip",
                "整片段逆行：把顶层 `clipId` 那条 MIDI 片段的音符排布在其占用区间内**整体镜像**（最早开始的音符变成最后结束，时值不变，一步撤销）；可选 `noteIds` / `startTick` / `endTick` 选区只处理命中音符，未知 `noteIds` 响亮拒绝（`selectionNoteIdsNotFound`），响应始终回执 `affectedNoteCount`。多片段批量：给 `clipIds` 数组则一次调用原子逆行全部目标片段（选区逐片段施加），顶层 `clipId` 不再必需；未知 id ⇒ `retrogradeClipNotFound`、重复 id ⇒ `duplicateClipIds`、空数组 ⇒ `emptyClipIds`，整批拒绝不施加",
                &["kind"],
                with_selection_filter(json!({
                    "kind": kind("retrogradeClip"),
                    "clipIds": {"type": "array", "items": {"type": "string"}, "description": "可选跨片段批量目标；省略=顶层 clipId；给了则顶层 clipId 不再必需"},
                })),
                true,
            ),
            op(
                "splitNote",
                "Split note at splitTick (lyrics kept on left half).",
                &["kind", "noteId", "splitTick"],
                json!({
                    "kind": kind("splitNote"),
                    "noteId": id("Note ID"),
                    "splitTick": { "type": "integer", "minimum": 0 },
                }),
                true,
            ),
            op(
                "mergeNotes",
                "Merge 2+ same-pitch notes in top-level clip.",
                &["kind", "noteIds"],
                json!({
                    "kind": kind("mergeNotes"),
                    "noteIds": { "type": "array", "items": { "type": "string" } },
                }),
                true,
            ),
            op(
                "humanizeClip",
                "整片段人性化: 对顶层 `clipId` 那条 MIDI 片段里**每个**音符加确定性的微时值 (±`timeJitterTicks`) 与力度 (±`velocityJitter`) 抖动。有效种子按轨派生: 同 (`seed`, 轨) ⇒ 永远同一份\"手感\" (跨进程稳定; 一步撤销), 不同轨抖动序列也不同。`model = \"structured\"` 时走结构化抖动 v2 (高斯分布 + 自回归平滑 + 相邻音阻尼)",
                &["kind", "seed"],
                json!({
                    "kind": kind("humanizeClip"),
                    "seed": uint("抖动种子（确定性：同（seed，轨）重放同一手感）"),
                    "timeJitterTicks": uint("微时值抖动幅度 ±N tick（在 ±240 的模型边界内被截断；缺省 0 = 不动时值）"),
                    "velocityJitter": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MIDI_VELOCITY_MAX,
                        "description": "力度抖动幅度 ±N（结果压进 1..=127，缺省 0 = 不动力度）",
                    },
                    "model": {
                        "type": "string",
                        "enum": ["uniform", "structured"],
                        "description": "抖动模型（缺省 \"uniform\" = 旧均匀；\"structured\" = v2 结构化：高斯 + AR(2) + 阻尼）",
                    },
                    "timingStdTicks": uint("结构化时值高斯 σ（tick；缺省 = timeJitterTicks / 3，最小 1；仅 model = \"structured\" 用）"),
                    "velocityStd": uint("结构化力度高斯 σ（缺省 = velocityJitter / 3，最小 1；仅 model = \"structured\" 用）"),
                    "arAlphaPermille": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 950,
                        "description": "自回归系数 α 千分比（0..=950；缺省 800；α 近 1 平滑、近 0 独立；仅 model = \"structured\" 用）",
                    },
                    "hmmStayPermille": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 990,
                        "description": "HMM 自留概率 p 千分比（0..=990；仅 model = \"structured\" 用）",
                    },
                    "hurstPermille": {
                        "type": "integer",
                        "minimum": 500,
                        "maximum": 950,
                        "description": "分形高斯噪声 fGn Hurst 指数 H 千分比（500..=950；仅 model = \"structured\" 用）",
                    },
                    "fgnWeightPermille": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 1000,
                        "description": "fGn 混合权重 w 千分比（0..=1000；仅 model = \"structured\" 用）",
                    },
                }),
                true,
            ),
            op(
                "velocityShapeClip",
                "整片段力度塑形: 把顶层 `clipId` 那条 MIDI 片段里**每个**音符的力度按声部/角色映进目标带 (舒适区 `comfortMin`–`comfortMax` 缺省 65–95; 重音 `accentMin` 起, 缺省 101; 幽灵音 `ghostMin`–`ghostMax` 缺省 35–50)。声部按同 tick 和弦组内音高排位（最低 bass、最高 melody、单音 melody）；重音 = 力度 ≥ `accentMin` 或旋律音在拍点；幽灵音 = 力度 ≤ `ghostMax`。`strengthPermille` 缺省 1000 = 全额; `jitter` 是带内 seed 抖动 (缺省 ±3)。有效种子按轨派生: 同 (`seed`, 轨) ⇒ 永远同一份塑形; 一步撤销。五端点必须满足完整次序链 `1 ≤ ghostMin ≤ ghostMax ≤ comfortMin ≤ comfortMax < accentMin ≤ 127`, 不满足 ⇒ `INVALID_PARAMETER_RANGE`",
                &["kind", "seed"],
                json!({
                    "kind": kind("velocityShapeClip"),
                    "seed": uint("塑形种子（确定性：同（seed，轨）重放同一塑形）"),
                    "comfortMin": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MIDI_VELOCITY_MAX,
                        "description": "舒适区下限（缺省 65）",
                    },
                    "comfortMax": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MIDI_VELOCITY_MAX,
                        "description": "舒适区上限（缺省 95）",
                    },
                    "accentMin": {
                        "type": "integer",
                        "minimum": 2,
                        "maximum": MIDI_VELOCITY_MAX,
                        "description": "重音下限（缺省 101）",
                    },
                    "ghostMin": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MIDI_VELOCITY_MAX,
                        "description": "幽灵音下限（缺省 35）",
                    },
                    "ghostMax": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MIDI_VELOCITY_MAX,
                        "description": "幽灵音上限（缺省 50）",
                    },
                    "strengthPermille": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 1000,
                        "description": "施加强度（‰）；缺省 1000 = 全额；0 合法（什么都不动）",
                    },
                    "jitter": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 20,
                        "description": "带内抖动幅度 ±N（缺省 3；沿 tick 序阻尼）",
                    },
                }),
                true,
            ),
            op(
                "chordStaggerClip",
                "整片段和弦错开: 把顶层 `clipId` 那条 MIDI 片段里同 `start_tick` 的和弦组内各音按 `direction` 依次延迟 (`up` 缺省 = 低音先、高音后; `down` = 高音先、低音后)。首音锚定, 组内总微时值严格递增; 每和弦实际步长 = `staggerTicks` ±25% (seed 决定); `jitterTicks` 是每音附加 seed 抖动 (缺省 0)。经 `microTimingTicks` (±240 钳制) 写出, 单音组不动; 有效种子按轨派生: 同 (`seed`, 轨) ⇒ 永远同一份错开; 一步撤销",
                &["kind", "seed", "staggerTicks"],
                json!({
                    "kind": kind("chordStaggerClip"),
                    "seed": uint("错开种子（确定性：同（seed，轨）重放同一错开）"),
                    "staggerTicks": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 240,
                        "description": "每步标称错开量（tick，1..=240）",
                    },
                    "direction": {
                        "type": "string",
                        "enum": ["up", "down"],
                        "description": "错开方向（缺省 \"up\" = 低音先、高音后）",
                    },
                    "jitterTicks": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 240,
                        "description": "每音附加抖动幅度 ±N tick（0..=240，缺省 0 = 不抖）",
                    },
                }),
                true,
            ),
            op(
                "duplicateClip",
                "克隆源片段的池条目（MIDI/音频通吃）：源由本条 `clipId` 点名，或省略时读顶层 `clipId`/`clipName`（同批多条各带 `clipId` 可复制不同源片段；两处都缺 ⇒ `clipIdRequired` 响亮拒绝）；`newClipId`/`name` 可选；`trackId`+`startTick` 成对给出 ⇒ 顺便摆一份新摆放（`durationTicks` 缺省 = 源片段内容跨度；`trackId` 必须存在）；新身份撞库 ⇒ `CONFLICT`。一步撤销（内部是一组 `AddClip`[+`AddClipPlacement`])",
                &["kind"],
                json!({
                    "kind": kind("duplicateClip"),
                    "clipId": id("源片段身份（可选；给则本条自带源寻址、不读顶层 clipId，省略 = 顶层 clipId/clipName）"),
                    "newClipId": id("新片段身份（可选；缺省 = 从源身份+新名决定论派生）"),
                    "name": bounded_non_empty("新片段名（可选；缺省 = \"{源名} copy\"；上限 200 Unicode 码点，超长 ⇒ nameTooLong）"),
                    "trackId": id("要摆放到的音轨身份（可选；与 `startTick` 必须成对给出）"),
                    "startTick": uint("新摆放的起始 tick（可选；与 `trackId` 必须成对给出）"),
                    "durationTicks": uint("新摆放的时值（可选；缺省 = 源片段内容跨度；音频片段请显式给出）"),
                }),
                true,
            ),
            op(
                "insertDevice",
                "在目标音轨的设备链里插入一台设备。目标音轨缺省是工具顶层的 `trackId`，`trackId` 可逐条点名另一条音轨（T-FIX-652：两处都缺时 `INVALID_PARAMETER_RANGE` 点名 `ops[i].trackId`）。要得到 EQ / 混响 / 卷积混响：`device.kind:\"InternalEffect\"` + `bypassed:false` + 在 `device.params` 里写 `eq_*` / `reverb_*` / `conv_*` 名字（名字、单位、值域、缺省值见 `device.params.items`）",
                &["kind", "device"],
                json!({
                    "kind": kind("insertDevice"),
                    "trackId": id("目标音轨身份（可选；缺省 = 工具顶层的 `trackId`）"),
                    "slotIndex": uint("插槽下标（可选；缺省 = 追加到链尾；> 链长则 OUT_OF_RANGE）"),
                    "device": device_object(),
                }),
                true,
            ),
            op(
                "removeDevice",
                "按身份从目标音轨的设备链里取走一台设备。目标音轨缺省是工具顶层的 `trackId`，`trackId` 可逐条点名另一条音轨（T-FIX-652：两处都缺时 `INVALID_PARAMETER_RANGE` 点名 `ops[i].trackId`）",
                &["kind", "deviceId"],
                json!({
                    "kind": kind("removeDevice"),
                    "trackId": id("目标音轨身份（可选；缺省 = 工具顶层的 `trackId`）"),
                    "deviceId": id("要取走的设备身份"),
                }),
                true,
            ),
            op(
                "moveDevice",
                "在目标音轨的设备链内原子移动一台设备（fromSlot/toSlot 都是移动前的槽位下标）",
                &["kind", "trackId", "fromSlot", "toSlot"],
                json!({
                    "kind": kind("moveDevice"),
                    "trackId": id("目标音轨身份"),
                    "fromSlot": uint("移动前的槽位下标"),
                    "toSlot": uint("移动后的槽位下标（必须 < 设备链长度）"),
                }),
                true,
            ),
            op(
                "setParam",
    "写**静态**参数: `lane:\"TrackVolume\"` (dB) / `lane:\"TrackPan\"` (-1.0..=1.0) / `lane:\"DeviceParam\"` (另需设备寻址 `deviceId`（稳定身份，推荐）或 `slotIndex`（当前槽位；二选一或同给须一致，不一致 ⇒ `deviceIdSlotMismatch`，身份不存在 ⇒ `deviceNotFound` 不回退槽位），加 `paramIndex` 或 `paramName` 按名寻址)。量二选一: `value` 绝对值, 或 `delta` 相对增量 (服务端逐实例基于当前值相加、保持各实例偏移, 同批多实例一次调用完成, 不需全表读回; delta 结果越界钳位到边界并在 `resolvedParams`/`warnings` 披露 `clamped`（绝对 `value` 越界仍整批原子拒绝）; 两者同给 ⇒ `setParamValueDeltaAmbiguous`, 都不给 ⇒ `setParamValueOrDeltaRequired`)。目标音轨缺省是工具顶层的 `trackId`, 也可逐条点名另一条音轨; 设备参数的 `value`/`delta` 结果必须是离线渲染器真的消费的参数 (名字不在白名单 ⇒ `paramNotSupported`, ⛔ 不静默写入)。操作对象上的多余键**响亮拒绝** (`INVALID_PARAMETER_RANGE` / `unknownSetParamField`, 带多余键名与可用键); ⛔ 不静默忽略、不回退缺省。成功响应 `resolvedParams` 回显有界 (上限 32 条, 总数与截断见 `resolvedParamsCount` / `resolvedParamsTruncated`，三条泳道同形：每条带 `lane`/`trackId`/`previousValue`（写入前）与 `appliedValue`（钳位后实际值），设备参数另含命中的 `deviceId`，`delta` 模式另带请求的 `delta`，钳位时另带 `clamped:true`/`requestedValue`，`warnings` 的 `setParamDeltaClamped` 同步带 `clamped`/`previousValue`/`opIndex`+`opIndexBasis:\"submittedOps\"`（提交 `ops[]` 下标而非 `opSummary` 下标）/`noOp`（已在边界钳位同值被丢弃时 true）；混批同值丢弃的 `noOp` warning 带被丢弃的提交下标 `opIndices`，提案标题只数有效 op；`delta:0` 或与当前值相同的 `setParam` 不再空转建提交，整批同值返回 `applied:false`/`unchanged:true`/`noOpCount` 与 `noOp` warning)",
                &["kind", "lane"],
                json!({
                    "kind": kind("setParam"),
                    "trackId": id("目标音轨身份（可选；缺省 = 工具顶层的 `trackId`）"),
                    "lane": {
                        "type": "string",
                        "enum": ["TrackVolume", "TrackPan", "DeviceParam"],
                        "description": "只认这三个规范名（SendGain/Macro 与未知名字都响亮拒绝）",
                    },
                    "slotIndex": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "DeviceParam 寻址（仅 `lane:\"DeviceParam\"`）：`track.devices` 槽位下标，与 `deviceId` 至少给一个（同给须一致 `deviceIdSlotMismatch`）；插入/移动后槽位漂移以 `deviceSlotDrift` 披露，越界 `slotOutOfRange`",
                    },
                    "deviceId": id("DeviceParam 寻址（仅 `lane:\"DeviceParam\"`）：设备稳定身份，与 `slotIndex` 至少给一个（同给须一致）；漂移后仍命中同一台，不存在 `deviceNotFound` 不回退槽位"),
                    "paramIndex": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "DeviceParam 寻址（仅 `lane:\"DeviceParam\"`）：该设备 `params` 参数下标，与 `paramName` 至少给一个（同给须指向同一参数），越界 `paramIndexOutOfRange`",
                    },
                    "paramName": {
                        "type": "string",
                        "description": "DeviceParam 寻址（仅 `lane:\"DeviceParam\"`）：按名寻址（大小写不敏感），与 `paramIndex` 至少给一个（同给不一致 `paramNameIndexMismatch`）；未知 `paramNameNotFound` 列可用名，同名多个 `paramNameAmbiguous`，内部效果未实例化参数自动补齐参数集",
                    },
                    "value": {
                        "type": "number",
                        "description": "绝对值（与 `delta` 二选一）：TrackVolume 单位 dB（有限值）；TrackPan 单位 1.0 = 右、-1.0 = 左；DeviceParam 是目标参数的绝对值",
                    },
                    "delta": {
                        "type": "number",
                        "description": "相对增量（与 `value` 二选一）：服务端逐实例读当前值相加，保持各实例偏移；delta 结果越界钳位到边界并披露 clamped，绝对值越界整批原子拒绝",
                    },
                }),
                true,
            ),
            track_flag_op(
                "setTrackMute",
                "写目标音轨的 `mute` 开关。值可写规范键 `value`，也可直接照 `yeban_query_project` 回读的 `mute` 抄（二选一、等价；同给报错）。目标缺省 = 顶层 `trackId`，`trackId` 可逐条点名另一条音轨",
                "mute",
                "读回键别名：与 `yeban_query_project` 回读的轨对象 `mute` 同名，照抄即可",
            ),
            track_flag_op(
                "setTrackSolo",
                "写目标音轨的 `solo` 开关。值可写规范键 `value`，也可直接照 `yeban_query_project` 回读的 `solo` 抄（二选一、等价；同给报错）。目标缺省 = 顶层 `trackId`，`trackId` 可逐条点名另一条音轨",
                "solo",
                "读回键别名：与 `yeban_query_project` 回读的轨对象 `solo` 同名，照抄即可",
            ),
            track_flag_op(
                "setTrackPolarity",
                "写目标音轨的 `invert_polarity` 开关（极性反转）。值可写规范键 `value`，也可直接照 `yeban_query_project` 回读的 `invert_polarity` 抄（二选一、等价；同给报错）。目标缺省 = 顶层 `trackId`，`trackId` 可逐条点名另一条音轨",
                "invert_polarity",
                "读回键别名：与 `yeban_query_project` 回读的轨对象 `invert_polarity` 同名，照抄即可",
            ),
            op(
                "setTrackDelay",
                "写目标音轨的 `delay_samples`（手动相位对齐；目标缺省 = 顶层 `trackId`，`trackId` 可逐条点名另一条音轨）",
                &["kind"],
                json!({
                    "kind": kind("setTrackDelay"),
                    "trackId": id("目标音轨身份（可选；缺省 = 工具顶层的 `trackId`）"),
                    "delaySamples": {
                        "type": "integer",
                        "minimum": -4800,
                        "maximum": 4800,
                        "description": "目标延时（整数采样；48 kHz 下 ±100 ms；与 `delayMs` 二选一，恰好给一个）",
                    },
                    "delayMs": {
                        "type": "number",
                        "description": "目标延时（毫秒；换算口径：采样 = 四舍五入（毫秒 × 工程采样率 ÷ 1000），工程采样率是 `audio_config.sample_rate`；换算后必须在 ±4800 采样内；与 `delaySamples` 二选一，恰好给一个）",
                    },
                }),
                true,
            ),
            op(
                "setTrackTune",
                "写目标音轨的 `tune_offset_cents`（轨级调律偏移，B8；目标缺省 = 顶层 `trackId`，`trackId` 可逐条点名另一条音轨）",
                &["kind", "tuneCents"],
                json!({
                    "kind": kind("setTrackTune"),
                    "trackId": id("目标音轨身份（可选；缺省 = 工具顶层的 `trackId`）"),
                    "tuneCents": {
                        "type": "number",
                        "minimum": -100,
                        "maximum": 100,
                        "description": "目标调律偏移（音分；恒定，全轨音符共用；与 SFZ `tune` 域 −100..=100 对齐；−100 覆盖 ixox 长笛库偏差，约 −31.8 覆盖 432 Hz 基准；0 = 无偏移）",
                    },
                }),
                true,
            ),
            op(
                "setTransportConfig",
                "改走带配置（开关 / 预备拍 / 启动量化必填；可选 metronomeVolume 0..=100，省略保持工程现值；与当前配置完全相同（含省略音量继承现值后相同）时为 noOp：整批同值返回 applied:false/unchanged:true/created:false/projectUnchanged:true/noOpCount 与 noOp warning，不建提交/提案、不占 undo 栈，dryRun wouldChangeState=false）",
                &["kind", "metronomeEnabled", "countInBars", "launchQuantization"],
                json!({
                    "kind": kind("setTransportConfig"),
                    "metronomeEnabled": { "type": "boolean" },
                    "metronomeVolume": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": yeban_model::project::METRONOME_VOLUME_MAX,
                        "description": "可选节拍器音量百分比 0..=100；省略 = 保持工程现值，越界 ⇒ `INVALID_PARAMETER_RANGE` / `metronomeVolumeOutOfRange`"
                    },
                    "countInBars": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 2,
                        "description": "预备小节数（0..=2，与界面 `next_count_in_bars` 同域；越界响亮拒绝，不静默夹取）",
                    },
                    "launchQuantization": {
                        "type": "string",
                        "enum": ["Off", "Bar", "TwoBars", "FourBars", "EightBars", "HalfBeat", "QuarterBeat", "EighthBeat", "SixteenthBeat"],
                        "description": "启动量化（模型 serde 名）",
                    },
                }),
                true,
            ),
            op(
                "setTempo",
                &format!("写工程速度（BPM {MIN_BPM:?}..={MAX_BPM:?}）"),
                &["kind", "bpm"],
                json!({
                    "kind": kind("setTempo"),
                    "bpm": {
                        "type": "number",
                        "minimum": MIN_BPM,
                        "maximum": MAX_BPM,
                        "description": "新速度（BPM；模型 `BpmOutOfRange` 判）",
                    },
                }),
                true,
            ),
            op(
                "deleteRange",
                "多轨区间删除关缝（ripple delete，T-FIX-2020343）：删除 `[startTick, endTick)` 内的多轨内容并同步关缝——跨界摆放切分为保留段/前移段（音频右段自动推进素材内起点 `source_start_samples`）、区间内摆放删除、起点 ≥ endTick 的后续摆放前移 `endTick-startTick`；`trackIds` 缺省/null 或列全全部轨（含 master）= 全局波纹，`sections` 同步移除/裁短/前移；`trackIds` 为真子集时仅选中轨摆放/自动化关缝，`sections` 与未选轨保持原位（有段落本会被波纹时 warnings 报 `deleteRangeSectionsNotRippled`）；区间在所选轨零命中响亮拒绝 `deleteRangeNoEffect`、不静默提交；整次调用编译为同一原子批（历史 +1 步）；`deleteRange` 必须单独作为本次 ops 唯一操作；越界/空区间/反向区间/未知或重复轨 id 响亮拒绝、不静默钳位、不部分执行（工程不变）",
                &["kind", "startTick", "endTick"],
                json!({
                    "kind": kind("deleteRange"),
                    "startTick": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": yeban_model::project::MAX_TIMELINE_TICK,
                        "description": "删除区间起点（含，960 PPQ tick；0..=100000000）",
                    },
                    "endTick": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": yeban_model::project::MAX_TIMELINE_TICK,
                        "description": "删除区间终点（不含，必须 > startTick；1..=100000000）",
                    },
                    "trackIds": {
                        "type": ["array", "null"],
                        "items": {"type": "string"},
                        "minItems": 1,
                        "maxItems": crate::domain::notes::MAX_BATCH_IDS,
                        "description": "可选目标音轨 id（26 字符 ULID）集合；省略或 null = 全部轨；空数组/重复/未知 id 响亮拒绝",
                    },
                }),
                true,
            ),
            op(
                "setClipPlacementDuration",
                "改一条已有摆放的长度（必须 ≥ 1）",
                &["kind", "trackId", "placementId", "durationTicks"],
                json!({
                    "kind": kind("setClipPlacementDuration"),
                    "trackId": id("摆放所在的音轨身份"),
                    "placementId": id("摆放身份"),
                    "durationTicks": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "新长度（tick；0 由模型 `ZeroDuration` 拒绝）",
                    },
                }),
                true,
            ),
            op(
                "setClipPlacementOffset",
                "改一条已有摆放的偏移（手动相位对齐：采样粒度的平移量，不动起点 tick、不动长度）",
                &["kind", "trackId", "placementId", "offsetSamples"],
                json!({
                    "kind": kind("setClipPlacementOffset"),
                    "trackId": id("摆放所在的音轨身份"),
                    "placementId": id("摆放身份"),
                    "offsetSamples": {
                        "type": "integer",
                        "minimum": -4800,
                        "maximum": 4800,
                        "description": "新偏移（整数采样；48 kHz 下 ±100 ms；越界由模型 `ClipOffsetOutOfRange` 拒绝）",
                    },
                }),
                true,
            ),
            op(
                "setClipPlacementFade",
                "部分更新一条已有音频摆放的淡入/淡出（省略一侧 = 保留该摆放该侧现值，批量只调一侧无需全量读回；`null` = 清除该侧淡化，响应 warnings 以 `clipPlacementFadeCleared` 披露被清除侧与计数；两侧都省略拒绝；保留 placementId，只适用于音频片段）",
                &["kind", "trackId"],
                json!({
                    "kind": kind("setClipPlacementFade"),
                    "trackId": id("摆放所在的音轨身份"),
                    "placementId": id("摆放身份（单条；与 `placementIds` 互斥）"),
                    "placementIds": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": crate::domain::notes::MAX_BATCH_IDS,
                        "description": "Batch placement IDs (mutually exclusive with `placementId`); over 1024 entries is loudly rejected, split into chunks.",
                    },
                    "fadeInTicks": {
                        "type": ["integer", "null"],
                        "minimum": 1,
                        "description": "新淡入（tick；省略 = 保留现值；`null` = 清除淡入并在 warnings 披露；`0` 由模型 `ClipFadeOutOfRange` 拒绝）",
                    },
                    "fadeOutTicks": {
                        "type": ["integer", "null"],
                        "minimum": 1,
                        "description": "新淡出（tick；省略 = 保留现值；`null` = 清除淡出并在 warnings 披露；`0` 由模型 `ClipFadeOutOfRange` 拒绝）",
                    },
                }),
                true,
            ),
            op(
                "setTrackColor",
                "写一条音轨的色标（`null` = 清除，回退品牌分支 `#2C3A63`）",
                &["kind", "trackId", "color"],
                json!({
                    "kind": kind("setTrackColor"),
                    "trackId": id("目标音轨身份"),
                    "color": {
                        "type": ["string", "null"],
                        "description": "非空字符串 = 设值（合法写法：可选 `#` + 3/6 位十六进制，如 `#RGB` 或 `#RRGGBB`，存储归一化为大写 `#RRGGBB`；其他字符串 ⇒ `INVALID_PARAMETER_RANGE` / `trackColorMustBeHexColor`）；null = 清除（缺键 ≠ 清除）；数字/对象/布尔等非字符串非 null ⇒ `trackColorMustBeHexColorMustBeString`",
                    },
                }),
                true,
            ),
            op(
                "setTrackSampler",
                "给一条音轨绑定采样器定义文件（`null` = 解绑）。这是**模型里早就有、工具面此前不可达**的那条路（`Op::SetTrackSampler` ⇒ `TrackV3.sampler`）；`yeban_render_master` 会**真的**用它发声（与 app 的 `--track-sampler` 同一条音源）。目标音轨可由本 op 的 `trackId` 或顶层 `trackId` 任一给出（两处同给必须指向同一条轨）；目标必须是 MIDI 轨",
                &["kind", "sampler"],
                json!({
                    "kind": kind("setTrackSampler"),
                    "trackId": id("可选目标音轨身份（省略 = 回退顶层 trackId；与顶层同给必须一致）"),
                    "sampler": sampler_binding_schema(),
                }),
                true,
            ),
            op(
                "setClipPlacementMuted",
                "切换一条摆放的静音",
                &["kind", "trackId", "muted"],
                json!({
                    "kind": kind("setClipPlacementMuted"),
                    "trackId": id("摆放所在的音轨身份"),
                    "placementId": id("摆放身份（单条；与 `placementIds` 互斥）"),
                    "placementIds": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": crate::domain::notes::MAX_BATCH_IDS,
                        "description": "Batch placement IDs (mutually exclusive with `placementId`); over 1024 entries is loudly rejected, split into chunks.",
                    },
                    "muted": { "type": "boolean" },
                }),
                true,
            ),
            op(
                "setClipPlacementSolo",
                "切换一条摆放的独奏（存在任意独奏摆放时未独奏摆放不发声）",
                &["kind", "trackId", "solo"],
                json!({
                    "kind": kind("setClipPlacementSolo"),
                    "trackId": id("摆放所在的音轨身份"),
                    "placementId": id("摆放身份（单条；与 `placementIds` 互斥）"),
                    "placementIds": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": crate::domain::notes::MAX_BATCH_IDS,
                        "description": "Batch placement IDs (mutually exclusive with `placementId`); over 1024 entries is loudly rejected, split into chunks.",
                    },
                    "solo": { "type": "boolean" },
                }),
                true,
            ),
            op(
                "setClipPlacementLoop",
                "整体替换一条摆放的循环配置（`LoopConfig` 三项全部必填；旧值由服务端从当前文档读，载荷只带新值）",
                &[
                    "kind",
                    "trackId",
                    "placementId",
                    "loopEnabled",
                    "loopStartTick",
                    "loopEndTick",
                ],
                json!({
                    "kind": kind("setClipPlacementLoop"),
                    "trackId": id("摆放所在的音轨身份"),
                    "placementId": id("摆放身份"),
                    "loopEnabled": {
                        "type": "boolean",
                        "description": "是否启用循环（整体替换的一部分，必填）",
                    },
                    "loopStartTick": uint("循环起点（摆放相对 tick，必填）"),
                    "loopEndTick": uint("循环终点（摆放相对 tick，不含；必填；启用时不得超过摆放时长，超出 ⇒ `INVALID_PARAMETER_RANGE` / `loopEndBeyondPlacement`）"),
                }),
                true,
            ),
            op(
                "setDeviceBypassed",
                "切换一台设备的旁通（旁通设备不计入 PDC、也不武装效果器）",
                &["kind", "trackId", "deviceId", "bypassed"],
                json!({
                    "kind": kind("setDeviceBypassed"),
                    "trackId": id("设备所在的音轨身份"),
                    "deviceId": id("目标设备身份"),
                    "bypassed": { "type": "boolean" },
                }),
                true,
            ),
            op(
                "setDeviceName",
                "改一台设备的显示名（身份 `deviceId` 不变；新名字必须非空、非纯空白、不含控制/零宽字符且不超过 200 Unicode 码点，超长响亮拒绝 `nameTooLong`）",
                &["kind", "trackId", "deviceId", "name"],
                json!({
                    "kind": kind("setDeviceName"),
                    "trackId": id("设备所在的音轨身份"),
                    "deviceId": id("目标设备身份"),
                    "name": { "type": "string", "minLength": 1, "maxLength": MAX_DISPLAY_NAME_CHARS, "pattern": "\\S", "description": "新显示名（非空、非纯空白、不含控制/零宽字符、最多 200 Unicode 码点；空/空白/控制字符 ⇒ `INVALID_PARAMETER_RANGE` / `parameterMustBeNonEmpty`，超长 ⇒ `nameTooLong`）" },
                }),
                true,
            ),
            op(
                "setClipName",
                "改片段池条目的显示名（身份 `clipId` 不变；新名字必须非空、非纯空白、不含控制/零宽字符且不超过 200 Unicode 码点，超长响亮拒绝 `nameTooLong`）",
                &["kind", "clipId", "name"],
                json!({
                    "kind": kind("setClipName"),
                    "clipId": id("目标片段身份"),
                    "name": { "type": "string", "minLength": 1, "maxLength": MAX_DISPLAY_NAME_CHARS, "pattern": "\\S", "description": "新显示名（非空、非纯空白、不含控制/零宽字符、最多 200 Unicode 码点；空/空白/控制字符 ⇒ `INVALID_PARAMETER_RANGE` / `parameterMustBeNonEmpty`，超长 ⇒ `nameTooLong`）" },
                }),
                true,
            ),
            op(
                "setPlacementCue",
                "写一条摆放的舞台 cue 身份（cue 号/名/备注/standby；省略字段保留原值，文本字段给 null 清除，至少给 name/number/notes/standby 之一；同值重复写入返回 applied:false/unchanged:true/noOpCount 与 noOp warning，不建提交/提案；清除不存在的 cue（从未设置或重复清除）整批原子拒绝 CONFLICT/placementCueNotFound，不假成功；已有 cue 改值或全清到全空默认拒绝，须显式 overwrite:true 并披露旧值→新值（全清披露 cueCleared:true 与旧 cue）；cue 号与 cue 名跨 placement 必须唯一（撞名整批原子拒绝 CONFLICT/duplicatePlacementCueName 并点名冲突 placement/编号/tick，同批互换名字合法）；cue 表经 yeban_export_musicxml format=cueSheetText/cueSheetCsv 导出）",
                &["kind", "trackId", "placementId"],
                json!({
                    "kind": kind("setPlacementCue"),
                    "trackId": id("摆放所在音轨身份"),
                    "placementId": id("目标摆放身份"),
                    "name": { "type": ["string", "null"], "minLength": 1, "maxLength": 200, "pattern": "\\S", "description": "cue 显示名（非空、非纯空白，≤200 码点；空串与纯空白同口径拒绝 INVALID_PARAMETER_RANGE/placementCueNameMustBeNonEmpty 且原子不落盘；null 显式清除名称（回执披露旧值→清除，回读该字段缺省而非空串），省略保留现名；名称跨 placement 唯一，trim 后 ASCII 大小写不敏感，空名不参与）" },
                    "number": { "type": ["string", "null"], "maxLength": 64, "description": "舞台 cue 号如 Q12（≤64 码点；null 清除，省略保留）" },
                    "notes": { "type": ["string", "null"], "maxLength": 2000, "description": "cue 备注（≤2000 码点；null 清除，省略保留）" },
                    "standby": { "type": "boolean", "description": "待机提示开关（省略保留）" },
                    "overwrite": { "type": "boolean", "description": "显式覆盖既有 cue 的开关（默认 false）：同 placement 改值/改号/全清到全空默认响亮拒绝（placementCueOverwrite）；传 true 才允许覆盖或清除，并在回执 warnings 披露 placementCueOverwritten 旧值→新值" },
                }),
                true,
            ),
            op(
                "setClipGain",
                "改音频片段的增益（目标 `clipId` 在操作对象里，⛔ 不读顶层 `clipId`；MIDI 片段会被拒）",
                &["kind", "clipId", "gainDb"],
                json!({
                    "kind": kind("setClipGain"),
                    "clipId": id("目标音频片段身份（必须存在且内容是 Audio）"),
                    "gainDb": {
                        "type": "number",
                        "minimum": f64::from(yeban_model::project::CLIP_GAIN_MIN_DB),
                        "maximum": f64::from(yeban_model::project::CLIP_GAIN_MAX_DB),
                        "description": "新增益 (dB)：-96..=24（模型 `CLIP_GAIN_MIN_DB..=CLIP_GAIN_MAX_DB`）；越界 ⇒ `INVALID_PARAMETER_RANGE` / `gainOutOfRange`，收窄到 f32 后非有限同样拒绝",
                    },
                }),
                true,
            ),
            op(
                "setClipAudioExtras",
                "改音频片段的混音附加参数与弹性参数：反转 / 声像 / 混响送量 / 弹性拉伸比 / 音高移动（目标 `clipId`，MIDI 片段会被拒；未给的可选字段保留原值）",
                &["kind", "clipId"],
                json!({
                    "kind": kind("setClipAudioExtras"),
                    "clipId": id("目标音频片段身份（必须存在且内容是 Audio）"),
                    "reverse": { "type": "boolean", "description": "可选：true = 整段倒放；缺省保留原值" },
                    "pan": { "type": "number", "minimum": -1.0, "maximum": 1.0, "description": "可选：等功率声像 -1..1；缺省保留原值" },
                    "sendDb": { "type": "number", "maximum": 24.0, "description": "可选：混响送量 dB（<= -60 不送）；缺省保留原值" },
                    "stretchRatio": { "type": "number", "minimum": 0.25, "maximum": 4.0, "description": "可选：弹性拉伸比（输出秒/输入秒，1.0 = 原速）；越界/非有限 ⇒ `INVALID_PARAMETER_RANGE` / `stretchRatioOutOfRange`；缺省保留原值" },
                    "pitchShiftCents": { "type": "number", "minimum": -1200.0, "maximum": 1200.0, "description": "可选：音高移动（音分，与拉伸比独立）；越界/非有限 ⇒ `INVALID_PARAMETER_RANGE` / `pitchShiftCentsOutOfRange`；缺省保留原值" },
                }),
                true,
            ),
            op(
                "setTrackName",
                "改音轨显示名（身份 `trackId` 不变；新名字必须非空、非纯空白、不含控制/零宽字符且不超过 200 Unicode 码点，超长响亮拒绝 `nameTooLong`）",
                &["kind", "trackId", "name"],
                json!({
                    "kind": kind("setTrackName"),
                    "trackId": id("目标音轨身份"),
                    "name": { "type": "string", "minLength": 1, "maxLength": MAX_DISPLAY_NAME_CHARS, "pattern": "\\S", "description": "新名字（非空、非纯空白、不含控制/零宽字符、最多 200 Unicode 码点；空/空白/控制字符 ⇒ `INVALID_PARAMETER_RANGE` / `parameterMustBeNonEmpty`，超长 ⇒ `nameTooLong`）" },
                }),
                true,
            ),
            op(
                "setAuthor",
                "写工程作者署名（可空串；非空时与显示名同守卫，最多 200 Unicode 码点，超长响亮拒绝 `nameTooLong`）",
                &["kind", "author"],
                json!({
                    "kind": kind("setAuthor"),
                    "author": { "type": "string", "maxLength": MAX_DISPLAY_NAME_CHARS, "description": "新署名（可空串；非空时非纯空白、不含控制/零宽字符、最多 200 Unicode 码点，长度按原始输入码点判定、超长 ⇒ `nameTooLong` 且实际长度报原始码点数；落盘取 NFC 规范形，归一化改写时 warnings 以 `titleAuthorNfcNormalized` 披露）" },
                }),
                true,
            ),
            op(
                "setTitle",
                "写工程标题（`title` 是必需顶层字段；可空串，非空时与显示名同守卫，最多 200 Unicode 码点，超长响亮拒绝 `nameTooLong`）",
                &["kind", "title"],
                json!({
                    "kind": kind("setTitle"),
                    "title": { "type": "string", "maxLength": MAX_DISPLAY_NAME_CHARS, "description": "新标题（可空串；非空时非纯空白、不含控制/零宽字符、最多 200 Unicode 码点，长度按原始输入码点判定、超长 ⇒ `nameTooLong` 且实际长度报原始码点数；落盘取 NFC 规范形，归一化改写时 warnings 以 `titleAuthorNfcNormalized` 披露）" },
                }),
                true,
            ),
            op(
                "setLyrics",
                "整体替换工程歌词时间轴（顶层 `lyrics`；`lines` 与 `lrcText` 恰好二选一，旧值由服务端从当前文档读）",
                &["kind"],
                json!({
                    "kind": kind("setLyrics"),
                    "lines": {
                        "type": "array",
                        "description": "行数组形态：每行 {startTick, text}，整体替换。与 `lrcText` 恰好二选一（同给 ⇒ `lyricsFormAmbiguous`，都不给 ⇒ `lyricsFormRequired`）",
                        "items": {
                            "type": "object",
                            "required": ["startTick", "text"],
                            "properties": {
                                "startTick": { "type": "integer", "minimum": 0, "maximum": 100000000, "description": "起始 tick（960 PPQ，0..=100000000，与其它时间线 tick 同上限）" },
                                "text": { "type": "string", "description": "整行词（非空；值域由模型 `validate_lyrics` 判）" },
                            },
                            "additionalProperties": false,
                        },
                    },
                    "lrcText": {
                        "type": "string",
                        "description": "LRC 文本形态：走模型既有 `parse_lrc`（按工程速度映射换算 tick），产物与 `lines` 形态一致。`[offset:毫秒]` 按整首文件全局生效（含文件后部声明）；带时间戳但无正文的行、增强 LRC 逐字时间戳 `<mm:ss.xx>` 与畸形时间戳均响亮拒绝（`lyricsParseFailed`），不静默丢弃。提案（autoMerge:false）合并时按合并时速度图重算 tick 保持墙钟绝对时间，主线改速后重算会在合并回执以 `proposalLyricsRetimed` 警告披露；`lines` 形态则按 tick 冻结。与 `lines` 恰好二选一",
                    },
                }),
                true,
            ),
            op(
                "setTimeSignature",
                "写工程拍号（顶层 `time_signature`；与 `yeban_open_project` 的 `timeSignature` 同词同义，文本形与对象形等价，值域由模型 `TimeSignature::validate` 判）",
                &["kind", "timeSignature"],
                json!({
                    "kind": kind("setTimeSignature"),
                    "timeSignature": time_signature_op_schema(
                        "新拍号：\"N/D\" 文本（例 \"3/4\"、\"6/8\"）或对象 {\"numerator\":3,\"denominator\":4}，两形等价。形状错误 ⇒ `INVALID_PARAMETER_RANGE`；取值越界 ⇒ `OUT_OF_RANGE`。⛔ 这里不复制值域表：判定它的唯一入口是模型 `TimeSignature::validate`",
                        false,
                    ),
                }),
                true,
            ),
            op(
                "setKeySignature",
                "写工程调号（顶层 `key_signature`；`null` 表示未设定/清空调号，对象包含 `sharpsFlats` 与 `isMinor`，值域由模型 `KeySignature::validate` 判）",
                &["kind", "keySignature"],
                json!({
                    "kind": kind("setKeySignature"),
                    "keySignature": {
                        "type": ["object", "null"],
                        "description": "新调号对象或 null（清空调号）。`sharpsFlats` 为升降号数量（-7..=7，负数为降号，正数为升号，0 为 C 大调 / A 小调），`isMinor` 为是否小调（false = 大调, true = 小调）",
                        "properties": {
                            "sharpsFlats": {
                                "type": "integer",
                                "minimum": -7,
                                "maximum": 7,
                                "description": "升降号数量（-7 到 +7：负数为降号，正数为升号，0 为 C 大调 / A 小调）",
                            },
                            "isMinor": {
                                "type": "boolean",
                                "description": "是否为小调（false = 大调 Major, true = 小调 Minor）",
                            },
                        },
                        "required": ["sharpsFlats", "isMinor"],
                        "additionalProperties": false,
                    },
                }),
                true,
            ),
            op(
                "setTempoPoint",
                "写 `tempo_map` 里一个速度映射点（`tick` ≥ 1；`bpm` 为 `null` = 删除该点，⛔ 缺键不是删除；旧值由服务端从当前文档读）",
                &["kind", "tick", "bpm"],
                json!({
                    "kind": kind("setTempoPoint"),
                    "tick": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "映射点 tick（≥ 1）。tick 0 属于工程速度本身，归 `setTempo` ⇒ `tempoMapZeroTick`",
                    },
                    "bpm": {
                        "type": ["number", "null"],
                        "minimum": 20.0,
                        "maximum": 999.0,
                        "description": "新 BPM（20.0..=999.0，越界 ⇒ `bpmOutOfRange`）或 `null` = 删除该映射点（点不存在 ⇒ `tempoPointNotFound`）",
                    },
                }),
                true,
            ),
            op(
                "setTimeSignaturePoint",
                "写 `time_signature_map` 里一个拍号映射点（`tick` ≥ 1；`timeSignature` 为 `null` = 删除该点；与 `setTimeSignature` 同词同义，文本形与对象形等价，值域由模型 `TimeSignature::validate` 判）",
                &["kind", "tick", "timeSignature"],
                json!({
                    "kind": kind("setTimeSignaturePoint"),
                    "tick": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "映射点 tick（≥ 1）。tick 0 的拍号是顶层 `project.time_signature`，归 `setTimeSignature` ⇒ `tempoMapZeroTick`",
                    },
                    "timeSignature": time_signature_op_schema(
                        "新拍号：\"N/D\" 文本（例 \"3/4\"、\"6/8\"）或对象 {\"numerator\":3,\"denominator\":4}，两形等价；或 `null` = 删除该映射点（点不存在 ⇒ `timeSignaturePointNotFound`）。形状错误 ⇒ `INVALID_PARAMETER_RANGE`；取值越界 ⇒ `OUT_OF_RANGE`。⛔ 这里不复制值域表：判定它的唯一入口是模型 `TimeSignature::validate`",
                        true,
                    ),
                }),
                true,
            ),
            op(
                "setAutomationLane",
                "写一条自动化泳道自己的属性，或 `remove:true` 取走它（目标音轨 = 顶层 `trackId`）",
                &["kind", "lane"],
                json!({
                    "kind": kind("setAutomationLane"),
                    "lane": lane_object(),
                }),
                false,
            ),
            op(
                "removeAutomationPoint",
                "取走泳道里的一个自动化点（`point` 里 `tick` 或 `pointId` 恰好一个）",
                &["kind", "point"],
                json!({
                    "kind": kind("removeAutomationPoint"),
                    "point": point_object(),
                }),
                true,
            ),
            op(
                "removeClip",
                "取走顶层 `clipId` 那个片段池条目（还有摆放引用它则 CONFLICT）；载荷为空",
                &["kind"],
                json!({ "kind": kind("removeClip") }),
                true,
            ),
            op(
                "removeAsset",
                "取走一条资产索引项（自带 `assetHash`；被片段引用则拒）",
                &["kind", "assetHash"],
                json!({
                    "kind": kind("removeAsset"),
                    "assetHash": {
                        "type": "string",
                        "description": "资产内容哈希（64 位 SHA-256 十六进制）",
                        "minLength": 64,
                        "maxLength": 64,
                    },
                }),
                true,
            ),
            op(
                "setAsset",
                "改一条资产索引项的许可 / 原路径（至少给一个可改字段）",
                &["kind", "assetHash"],
                json!({
                    "kind": kind("setAsset"),
                    "assetHash": {
                        "type": "string",
                        "description": "资产内容哈希（64 位 SHA-256 十六进制）",
                        "minLength": 64,
                        "maxLength": 64,
                    },
                    "license": {
                        "type": "string",
                        "minLength": 1,
                        "description": "许可标识（可选，但不能是空串）",
                    },
                    "originalPath": {
                        "type": "string",
                        "minLength": 1,
                        "description": "原路径（可选，但不能是空串）",
                    },
                }),
                true,
            ),
            op(
                "removeTrack",
                "取走一条音轨本身（连带它的摆放与自动化泳道，并一起清掉它在路由图里的边与节点；主总线被拒）",
                &["kind", "trackId"],
                json!({
                    "kind": kind("removeTrack"),
                    "trackId": id("要取走的音轨身份"),
                }),
                true,
            ),
            op(
                "setRoutingGain",
                "写一条路由边的静态增益（`value:null` = 清除既有增益重置回单位增益，与显式 0 dB 可区分；清除既有值时回执 warnings 报 `routingGainResetToUnity` 点名旧值）",
                &["kind", "edgeId", "value"],
                json!({
                    "kind": kind("setRoutingGain"),
                    "edgeId": id("路由边身份"),
                    "value": {
                        "type": ["number", "null"],
                        "description": "目标增益（dB）；null = 单位增益（必填，缺键不是 null）",
                    },
                }),
                true,
            ),
            op(
                "connectRouting",
                "建立一条路由边（两端必须已在 `routing_graph.nodes` 里）。要建一条**发送**：`edgeKind:\"SendToAux\"`，`sourceNode` = 音轨身份，`destinationNode` = 辅助返回轨身份",
                &["kind", "edgeId", "sourceNode", "destinationNode", "edgeKind"],
                json!({
                    "kind": kind("connectRouting"),
                    "edgeId": id("新边身份"),
                    "sourceNode": id("源节点身份（必须已在 routing_graph.nodes 里）"),
                    "destinationNode": id("目标节点身份（必须已在 routing_graph.nodes 里）"),
                    "edgeKind": {
                        "type": "string",
                        "enum": ["TrackToBus", "BusToMaster", "SendToAux", "Sidechain"],
                        "description": "路由类型（模型 serde 名）；发送 = SendToAux",
                    },
                    "gainDb": {
                        "type": ["number", "null"],
                        "description": "可选；省略或 null = 单位增益，数字 = 该边增益（dB，必须有限）",
                    },
                }),
                true,
            ),
            op(
                "disconnectRouting",
                "断开（取走）一条路由边；载荷为空",
                &["kind", "edgeId"],
                json!({
                    "kind": kind("disconnectRouting"),
                    "edgeId": id("要断开的路由边身份"),
                }),
                true,
            ),
            op(
                "addTrack",
                "新增一条空形状音轨；Midi/Audio/AuxReturn 轨会自动加入 routing_graph.nodes 并连到主总线（不要同批再补 addRoutingNode）；Midi/Audio/AuxReturn 轨接主总线；工程里没有主总线时不接线。`kind: \"Master\"` 不接线，而且全系统只有一条主总线：工程里已有主总线轨时传 `Master` 会被响亮拒绝（错误点名已存在的那条主总线轨），不会静默建出第二条。`trackId` 可省略：省略时服务端按 `(name, trackKind, 批内序号)` 确定性派生并在成功回执的 `createdTrackIds[]` 点名；显式给出且已存在 ⇒ `CONFLICT/trackAlreadyExists`（幂等拒绝），请改用省略形态或换一个未被占用的 26 字符 ULID",
                &["kind", "name", "trackKind"],
                json!({
                    "kind": kind("addTrack"),
                    "trackId": id("新音轨身份（可选；省略 = 服务端确定性派生，显式重复 ⇒ CONFLICT/trackAlreadyExists）"),
                    "name": bounded_non_empty("音轨显示名（上限 200 Unicode 码点，超长 ⇒ nameTooLong）"),
                    "trackKind": {
                        "type": "string",
                        "enum": TRACK_KINDS.to_vec(),
                        "description": "音轨类型（模型 serde 名）",
                    },
                }),
                true,
            ),
            op(
                "duplicateTrack",
                "整轨复制（与 GUI track-duplicate 同语义）：深拷贝源轨片段池条目/摆放/take 组/设备链/逐件链/自动化泳道/宏映射与全部出边（到总线/发送/侧链键），全部换新身份，新轨插在源轨正下方；录音准备与冻结不随复制，文件夹子轨/场景插槽/指向源轨的入边/摆放 cue 不复制，指向未复制边（如自发送）的发送增益泳道与宏映射丢弃。`trackId` = 源轨（必填，主总线 ⇒ CONFLICT/masterBusTrackCannotBeDuplicated，源不存在 ⇒ ENTITY_NOT_FOUND/trackNotFound）；`newTrackId` 可选（缺省 = 由源身份+新名决定论派生，撞既有 ⇒ CONFLICT/trackAlreadyExists）；`name` 可选（缺省 = \"{源名} copy\"，重名自动加序号；显式名撞既有轨名 ⇒ CONFLICT/duplicateTrackName）。新轨身份经成功回执 `createdTrackIds[]` 点名，`willCreate` 列新片段池条目与路由边。一步撤销",
                &["kind", "trackId"],
                json!({
                    "kind": kind("duplicateTrack"),
                    "trackId": id("源音轨身份（必填；主总线不可复制）"),
                    "newTrackId": id("新音轨身份（可选；省略 = 服务端决定论派生，显式重复 ⇒ CONFLICT/trackAlreadyExists）"),
                    "name": bounded_non_empty("新音轨显示名（可选；缺省 = \"{源名} copy\" 并自动避重名；上限 200 Unicode 码点，超长 ⇒ nameTooLong）"),
                }),
                true,
            ),
            op(
                "addRoutingNode",
                "把一个身份加进 `routing_graph.nodes`（不要求它是一条真实音轨）",
                &["kind", "nodeId"],
                json!({
                    "kind": kind("addRoutingNode"),
                    "nodeId": id("节点身份"),
                }),
                true,
            ),
            op(
                "removeRoutingNode",
                "从 `routing_graph.nodes` 取走一个节点（没有任何边引用它；主总线被拒）",
                &["kind", "nodeId"],
                json!({
                    "kind": kind("removeRoutingNode"),
                    "nodeId": id("要取走的节点身份"),
                }),
                true,
            ),
            op(
                "removeSection",
                "取走一个曲式段落（`sectionId` 与 `sectionName` 二选一：后者按名取走，\
                 多义响亮报错并给候选；两者都缺 / 并存都由解析器响亮拒绝，schema 的 \
                 `required` 表达不了二选一，只钉 `kind`）",
                &["kind"],
                json!({
                    "kind": kind("removeSection"),
                    "sectionId": id("要取走的段落身份"),
                    "sectionName": non_empty("要取走的段落名（与 `sectionId` 二选一）"),
                }),
                true,
            ),
            op(
                "removeScene",
                "取走一个场景",
                &["kind", "sceneId"],
                json!({
                    "kind": kind("removeScene"),
                    "sceneId": id("要取走的场景身份"),
                }),
                true,
            ),
            op(
                "setSection",
                "写入一个曲式段落（`create:true` 新建，缺省更新；属性按合并语义施加）",
                &["kind", "section"],
                json!({
                    "kind": kind("setSection"),
                    "section": section_object(),
                }),
                true,
            ),
            op(
                "insertTime",
                "`insertTime` 原子时间插入/波纹移位：把 `atTick` 起的 placements、sections、automation 点、tempo/拍号映射点、歌词行、标记与和弦标注整体平移 `deltaTicks`（正=插入右移，负=删除左移），一次调用编译成一个原子批次（单条历史提交、撤销一步还原）。跨 `atTick` 的 section 只把结尾同步加 delta（正延长/负缩短）并在 `warnings[]` 报 `sectionSpanningAtTickExtended`；跨起点的 placement 保持原位不切开并报 `placementSpanningAtTickUnchanged`；负向导致越界、段落折叠/重叠、摆放重叠或自动化点撞 tick 时整批响亮拒绝且不改工程",
                &["kind", "atTick", "deltaTicks"],
                json!({
                    "kind": kind("insertTime"),
                    "atTick": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_TIMELINE_TICK,
                        "description": "波纹起点 tick（含）：起点大于等于该值的 placements/sections/automation 点/映射点/歌词行/标记/和弦标注参与平移",
                    },
                    "deltaTicks": {
                        "type": "integer",
                        "description": "平移 tick，不能为 0；正数 = 在 atTick 插入时间（后面右移），负数 = 移除时间（后面左移）；结果必须落在时间轴 0..=100000000 内",
                    },
                }),
                true,
            ),
            op(
                "setScene",
                "写入一个场景（`create:true` 新建，缺省更新；属性按合并语义施加）",
                &["kind", "scene"],
                json!({
                    "kind": kind("setScene"),
                    "scene": scene_object(),
                }),
                true,
            ),
        ],
        "description": format!(
            "逐 kind 的 op 形状（`OP_KINDS` 全集，共 {} 个）。要写 EQ / 混响 / 卷积混响见 `insertDevice` 分支的 `device.params.items`；要建发送见 `connectRouting` 的 `edgeKind:\"SendToAux\"`。顶层 `clipId` 的逐 kind 口径见根上的 `x-envelope` 与每个分支的 `x-envelope.clipId`。",
            OP_KINDS.len(),
        ),
    });
    publish_envelope_clip(&mut items);
    items
}

/// `#177` 坑④：把"顶层 `clipId` 在**这个** kind 上是否必需"逐分支广播出去。
fn publish_envelope_clip(items: &mut Value) {
    use crate::domain::notes::{ENVELOPE_CLIP_KINDS, OP_KINDS};

    if let Some(branches) = items.get_mut("oneOf").and_then(Value::as_array_mut) {
        for branch in branches {
            let Some(kind) = branch
                .get("properties")
                .and_then(|properties| properties.get("kind"))
                .and_then(|kind| kind.get("const"))
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                continue;
            };
            let required = ENVELOPE_CLIP_KINDS.contains(&kind.as_str());
            let Value::Object(map) = branch else {
                continue;
            };
            if kind == "move" {
                map.insert(
                    "anyOf".to_owned(),
                    json!([
                        { "required": ["deltaTick"] },
                        { "required": ["deltaPitch"] },
                    ]),
                );
            }
            map.insert(
                "x-envelope".to_owned(),
                json!({ "clipId": if kind == "duplicateClip" {
                    "requiredUnlessOpClipId"
                } else if required {
                    "required"
                } else {
                    "ignored"
                } }),
            );
        }
    }
    let ignored: Vec<&str> = OP_KINDS
        .iter()
        .copied()
        .filter(|kind| !ENVELOPE_CLIP_KINDS.contains(kind))
        .collect();
    items["x-envelope"] = json!({
        "clipIdRequiredKinds": ENVELOPE_CLIP_KINDS,
        "clipIdIgnoredKinds": ignored,
        "alsoRequiredWhen": {
            "placement": "任何 `placement` 在场（add/单条 remove/resize/sourceStart 与绝对单发 move 要核对引用片段；批量 move/remove、delta 或纯跨轨 move 按全工程唯一 placementId 定位，可省略顶层 `clipId`，给了须命中选中摆放）",
            "create": "`create:true`（顶层 `clipId` 是**将要新建的**片段身份）",
        },
        "runtimeCheck": "需要而缺 ⇒ `INVALID_PARAMETER_RANGE`（reason `clipIdRequired`）；不读它的 kind 给了 = 接受但忽略；`duplicateClip` 可用 op 级 `clipId` 逐条点名源片段，此时顶层 `clipId` 可省略",
    });
}

/// 一个**正**整数属性（`>= 1`）。
fn positive_uint(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 1, "description": description })
}

/// `placement` 单个字段的 schema。字段名与类型**照抄解析器读它的那一行**
fn placement_field_schema(field: &str) -> Value {
    match field {
        PLACEMENT_TARGET_TRACK_FIELD => id(
            "摆放的目标音轨（add 省略 = 用顶层 `trackId`；move 给了 = 跨轨移动到该轨，省略 = 留在原轨）",
        ),
        "placementId" => id(
            "摆放身份（省略 = 按片段 + 音轨 + 起点确定性派生；派生 id 已被占用时自动铸新 id；批量 move 用 `placementIds`）",
        ),
        PLACEMENT_IDS_FIELD => json!({
            "type": "array",
            "minItems": 1,
            "maxItems": crate::domain::notes::MAX_BATCH_IDS,
            "items": id("摆放身份（全工程唯一 ULID；与 `placementId` 互斥）"),
            "description": "批量 move/remove 的摆放身份列表（整批原子校验，任一无效整批拒绝并点名；超过 1024 项响亮拒绝，请分批）",
        }),
        PLACEMENT_DELTA_TICK_FIELD => json!({
            "type": "integer",
            "description": "批量/相对 move 的位移（tick，可为负；所有 `placementIds` 共用；带目标 `trackId` 纯跨轨时可省或为 0，否则 0 拒绝）",
        }),
        "otherPlacementId" => id("要交换的另一条已有摆放身份（全工程唯一；`swap` 形态必填）"),
        "startTick" => uint("摆放起点（tick，缺省 0）"),
        LOOP_START_TICK_FIELD => {
            uint("循环区间起点（tick，缺省 0；只在 `loopEnabled:true` 时有意义）")
        }
        LOOP_END_TICK_FIELD => uint("循环区间终点（tick；启用时缺省 = 片段内容长度）"),
        SOURCE_START_SAMPLES_FIELD => uint("素材内起点（帧，只对音频片段有意义）"),
        "durationTicks" => positive_uint("摆放时长（tick，必须 >= 1）"),
        FADE_IN_TICKS_FIELD => positive_uint("淡入时长（tick，必须 >= 1；仅音频片段）"),
        FADE_OUT_TICKS_FIELD => positive_uint("淡出时长（tick，必须 >= 1；仅音频片段）"),
        "muted" => json!({ "type": "boolean", "description": "静音（缺省 false）" }),
        LOOP_ENABLED_FIELD => {
            json!({ "type": "boolean", "description": "循环展开开关（缺省 false）" })
        }
        other => panic!(
            "op_schema::placement_field_schema 未覆盖 placement 字段 `{other}`：解析器新增了键而 schema 没跟上"
        ),
    }
}

/// `placement` 每个形态的一句话说明（分支 `description`，供人读）。
fn placement_kind_description(kind_name: &str) -> &'static str {
    match kind_name {
        PLACEMENT_KIND_ADD => {
            "把已在池子里的片段摆到 `trackId` 上（`Op::AddClipPlacement`）；`kind` 缺省即本形态，全部键可选"
        }
        PLACEMENT_KIND_MOVE => {
            "平移已有摆放：单条 `{placementId,startTick}` 给绝对目标；批量 `{placementIds,deltaTick}` \
             一次调用整组原子校验并合并为一个提交；也接受单条 `placementId+deltaTick`。任一形态加 \
             目标 `trackId` 即跨轨移动（纯跨轨可省 `startTick`/`deltaTick`，起点保持不变）"
        }
        PLACEMENT_KIND_SWAP => {
            "一次交换两条已有摆放的位置（起点 + 所在轨），无需借用临时槽；`otherPlacementId` 必填"
        }
        PLACEMENT_KIND_REMOVE => {
            "取走已有摆放（撤销载荷从工程读取）：单条 `{placementId}`，或批量 `{placementIds}` \
             整批原子校验、一步 undo 整批恢复"
        }
        PLACEMENT_KIND_SOURCE_START => {
            "改一条已有**音频**摆放的素材内起点（帧）；摆放身份与时长都不动"
        }
        PLACEMENT_KIND_RESIZE => {
            "改一条已有摆放的时长（`Op::SetClipPlacementDuration`）；`durationTicks` 必须 >= 1"
        }
        other => panic!(
            "op_schema::placement_schema 未覆盖 placement 形态 `{other}`：解析器新增了形态而 schema 没跟上"
        ),
    }
}

/// `yeban_edit_notes` 的 `placement` 参数的结构化 schema：解析器
#[must_use]
pub fn placement_schema() -> Value {
    let mut branches = Vec::with_capacity(PLACEMENT_KINDS.len());
    for kind_name in PLACEMENT_KINDS {
        let (fields, required): (&[&str], &[&str]) = match kind_name {
            PLACEMENT_KIND_ADD => (PLACEMENT_ADD_FIELDS, &[]),
            PLACEMENT_KIND_MOVE => (PLACEMENT_MOVE_FIELDS, &[PLACEMENT_KIND_FIELD]),
            PLACEMENT_KIND_SWAP => (
                PLACEMENT_SWAP_FIELDS,
                &[PLACEMENT_KIND_FIELD, "placementId", "otherPlacementId"],
            ),
            PLACEMENT_KIND_REMOVE => (PLACEMENT_REMOVE_FIELDS, &[PLACEMENT_KIND_FIELD]),
            PLACEMENT_KIND_SOURCE_START => (
                &PLACEMENT_SOURCE_START_FIELDS,
                &[
                    PLACEMENT_KIND_FIELD,
                    "placementId",
                    SOURCE_START_SAMPLES_FIELD,
                ],
            ),
            PLACEMENT_KIND_RESIZE => (
                PLACEMENT_RESIZE_FIELDS,
                &[PLACEMENT_KIND_FIELD, "placementId", "durationTicks"],
            ),
            other => panic!(
                "op_schema::placement_schema 未覆盖 placement 形态 `{other}`：解析器新增了形态而 schema 没跟上"
            ),
        };
        let mut properties = Map::new();
        for field in fields {
            let schema = if *field == PLACEMENT_KIND_FIELD {
                kind(kind_name)
            } else {
                placement_field_schema(field)
            };
            properties.insert((*field).to_owned(), schema);
        }
        branches.push(op(
            kind_name,
            placement_kind_description(kind_name),
            required,
            Value::Object(properties),
            true,
        ));
        if kind_name == PLACEMENT_KIND_REMOVE
            && let Some(branch) = branches.last_mut().and_then(Value::as_object_mut)
        {
            branch.insert(
                "anyOf".to_owned(),
                json!([
                    { "required": ["placementId"] },
                    { "required": [PLACEMENT_IDS_FIELD] },
                ]),
            );
        }
        if kind_name == PLACEMENT_KIND_MOVE
            && let Some(branch) = branches.last_mut().and_then(Value::as_object_mut)
        {
            branch.insert(
                "anyOf".to_owned(),
                json!([
                    { "required": ["placementId", "startTick"] },
                    { "required": [PLACEMENT_IDS_FIELD, PLACEMENT_DELTA_TICK_FIELD] },
                    { "required": ["placementId", PLACEMENT_DELTA_TICK_FIELD] },
                    { "required": ["placementId", PLACEMENT_TARGET_TRACK_FIELD] },
                    { "required": [PLACEMENT_IDS_FIELD, PLACEMENT_TARGET_TRACK_FIELD] },
                ]),
            );
        }
    }
    json!({ "oneOf": branches })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ISS-MY9WYCAD-039CB7: setPlacementCue must have a oneOf branch.
    #[test]
    fn set_placement_cue_branch_registered() {
        let items = ops_items();
        let branches = items["oneOf"].as_array().expect("oneOf branches");
        let branch = branches
            .iter()
            .find(|branch| branch["properties"]["kind"]["const"] == "setPlacementCue")
            .expect("missing setPlacementCue branch");
        assert_eq!(branch["additionalProperties"], false);
        for field in [
            "trackId",
            "placementId",
            "name",
            "number",
            "notes",
            "standby",
            "overwrite",
        ] {
            assert!(
                branch["properties"].get(field).is_some(),
                "setPlacementCue branch missing {field}"
            );
        }
    }

    /// T-FIX-2021066: the quantizeClip branch declares the selection
    /// fields the parser accepts, so clients can discover them.
    #[test]
    fn quantize_clip_branch_declares_selection_fields() {
        let items = ops_items();
        let branches = items["oneOf"].as_array().expect("oneOf branches");
        let branch = branches
            .iter()
            .find(|branch| branch["properties"]["kind"]["const"] == "quantizeClip")
            .expect("missing quantizeClip branch");
        for field in ["noteIds", "startTick", "endTick"] {
            assert!(
                branch["properties"].get(field).is_some(),
                "quantizeClip branch missing {field}"
            );
        }
        assert_eq!(branch["properties"]["noteIds"]["type"], "array");
    }

    /// T-FIX-2019888 F5: both time-signature ops register the object form the
    /// parser accepts, not string only; the point op also keeps `null`.
    #[test]
    fn time_signature_ops_register_object_form() {
        let items = ops_items();
        let branches = items["oneOf"].as_array().expect("oneOf branches");
        for (kind_name, nullable) in [("setTimeSignature", false), ("setTimeSignaturePoint", true)]
        {
            let branch = branches
                .iter()
                .find(|branch| branch["properties"]["kind"]["const"] == kind_name)
                .unwrap_or_else(|| panic!("missing {kind_name} branch"));
            let schema = &branch["properties"]["timeSignature"];
            let types: Vec<&str> = schema["type"]
                .as_array()
                .expect("type list")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert!(types.contains(&"string"), "{kind_name}: {types:?}");
            assert!(types.contains(&"object"), "{kind_name}: {types:?}");
            assert_eq!(types.contains(&"null"), nullable, "{kind_name}: {types:?}");
            let any_of = schema["anyOf"].as_array().expect("anyOf branches");
            // T-FIX-2021104: text form declares maxLength on both ops.
            assert!(
                any_of.iter().any(|branch| branch["type"] == "string"
                    && branch["maxLength"]
                        == crate::domain::project_create::MAX_TIME_SIGNATURE_TEXT_CHARS),
                "{kind_name}: string branch maxLength"
            );
            assert!(
                any_of.iter().any(|branch| branch["type"] == "object"
                    && branch["required"] == json!(["numerator", "denominator"])),
                "{kind_name}: object branch with numerator/denominator required"
            );
        }
    }
}
