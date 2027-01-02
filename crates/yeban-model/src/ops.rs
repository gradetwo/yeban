//! 强类型可逆领域操作日志 [ARCH-OPS-001, ROAD-M1-003]。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::ModelError;
use crate::ids::{AssetHash, EntityId};
use crate::music::{MidiNote, SlideConfig};
use crate::preset::TrackPresetState;
use crate::project::TrackKind;
use crate::project::{
    AssetMetadata, AutomationLane, AutomationPoint, AutomationTarget, ChordMarker, ClipContent,
    ClipPlacement, ClipPoolEntry, DeviceDefinition, KeySignature, LaneChainDef, LoopConfig,
    MAX_BPM, MIN_BPM, ModRoute, ModSource, ParameterValue, PlacementCue, PlaybackMarker,
    PluginBinding, ProjectAudioConfig, RoutingEdge, SamplerBinding, SceneV3, SectionV3, TakeGroup,
    TimeSignature, TrackV3, TransportConfig, YebanProjectV1, validate_lane_chains,
};

use crate::display_name::{has_visible_base, is_invisible_or_control};

/// 显示名不得为空、纯空白、含控制/零宽字符，或无可见基字（纯组合标记
/// 渲染不可见，T-FIX-2020681；与 MCP 工具面同一口径，口径定义在
/// [`crate::display_name`] 一处）。
fn validate_display_name(field: &'static str, text: &str) -> Result<(), ModelError> {
    if !has_visible_base(text) || text.chars().any(is_invisible_or_control) {
        return Err(ModelError::InvalidDisplayName { field });
    }
    Ok(())
}

/// 标题/作者可为空（作者缺省为空、标题缺省 `Untitled`），但非空时不得
/// 含控制/零宽字符、也不得无可见基字（T-FIX-2020284、T-FIX-2020681：
/// 创建工程与 setTitle/setAuthor 此前接受控制字符/纯组合标记并落盘）。
/// 播放标记名称上限（字符数，T-FIX-2020635）：与 GUI 标尺/列表的可见
/// 宽度相称；超长响亮拒绝，不再接受后静默省略截断显示。
pub const MARKER_LABEL_MAX_CHARS: usize = 64;

/// 播放标记名称校验（T-FIX-2020635）：非空可见名、长度有界、与其它
/// 标记不重名。`exclude_id` 为重命名时自身 id（改回原名不算重名）。
/// GUI 与 MCP 共用同一口径，校验在模型层一处。
/// T-FIX-2021353：重名判定按 trim 后比较（首尾空格不得绕过守卫，
/// 既有落盘的带空格名也算冲突方）；带首尾空格的名字本身响亮拒绝、
/// 不落盘——不在 apply 时静默 trim，否则 op 载荷与落盘标签不一致、
/// 逆操作按精确标签匹配会失配。
fn validate_marker_label(
    doc: &YebanProjectV1,
    label: &str,
    exclude_id: Option<EntityId>,
) -> Result<(), ModelError> {
    validate_display_name("marker.label", label)?;
    let chars = label.chars().count();
    if chars > MARKER_LABEL_MAX_CHARS {
        return Err(ModelError::PlaybackMarkerLabelTooLong {
            chars,
            max: MARKER_LABEL_MAX_CHARS,
        });
    }
    let trimmed = label.trim();
    if let Some(existing) = doc
        .markers
        .iter()
        .find(|m| Some(m.id) != exclude_id && m.label.trim() == trimmed)
    {
        return Err(ModelError::PlaybackMarkerLabelDuplicate {
            tick: existing.tick,
            label: trimmed.chars().take(MARKER_LABEL_MAX_CHARS).collect(),
        });
    }
    if trimmed != label {
        return Err(ModelError::InvalidDisplayName {
            field: "marker.label",
        });
    }
    Ok(())
}

fn validate_no_control_chars(field: &'static str, text: &str) -> Result<(), ModelError> {
    if text.chars().any(is_invisible_or_control) || (!text.is_empty() && !has_visible_base(text)) {
        return Err(ModelError::InvalidDisplayName { field });
    }
    Ok(())
}

/// 操作来源 [ARCH-OPS-001]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum OpOrigin {
    /// 用户界面直接操作。
    UserUi,
    /// MIDI 硬件输入。
    MidiInput,
    /// MCP 代理提案（保留提案身份与代理名，便于审计与一键回滚定位）。
    McpProposal {
        /// 提案身份。
        proposal_id: EntityId,
        /// 提交提案的代理名。
        agent_name: String,
    },
    /// MCP 代理的**直接编辑**：工具在活跃工程上直接改一位并提交，**不创建提案**。
    McpEdit {
        /// 执行直接编辑的代理名。
        agent_name: String,
    },
    /// 撤销/重做自身产生的操作。
    UndoRedo,
    /// 自动化录制（录制结束后的**落盘**动作，不是实时播放）。
    AutomationRecord,
    /// 外部工程/格式导入。
    Import,
    /// 历史数据迁移器产生。
    Migration,
}

/// 带来源与时间戳的操作日志条目 [ARCH-OPS-001]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StampedOp {
    /// 操作来源。
    pub origin: OpOrigin,
    /// Unix 毫秒时间戳（由调用方提供，模型层不自取时钟以保证可测试性）。
    pub timestamp: u64,
    /// 领域操作本体。
    pub op: Op,
}

/// 批量同形 op 的紧凑持久化编码：同一提交内 512 条 `SetClipGain` /
/// `SetClipPlacementFade` 共享列名、实体 ID 前缀与重复数值字典，避免每个
/// placement 重复写整段 JSON 键名。读端兼容旧数组格式；内存仍展开为原始 op。
pub mod compact_ops {
    use std::collections::BTreeMap;
    use std::fmt;

    use serde::de::{MapAccess, SeqAccess, Visitor};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::{Value, json};

    use super::{Op, OpOrigin, StampedOp};

    #[derive(Serialize, Deserialize)]
    struct CompactOps {
        #[serde(rename = "$compactOps")]
        version: u8,
        origin: OpOrigin,
        timestamp: u64,
        /// `Some` = 单个 `Op::Batch` 包装；`None` = 同源同戳的平铺 op 序列。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        kind: String,
        columns: Value,
    }

    fn encode_id_table(values: Vec<String>) -> Value {
        let mut prefix = values.first().cloned().unwrap_or_default();
        for v in &values {
            let n = prefix
                .bytes()
                .zip(v.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            prefix.truncate(n);
        }
        if prefix.len() >= 8 {
            let suffixes: Vec<&str> = values.iter().map(|v| &v[prefix.len()..]).collect();
            json!({"prefix": prefix, "suffixes": suffixes})
        } else {
            json!(values)
        }
    }

    fn encode_ids(values: Vec<String>) -> Value {
        let mut positions: BTreeMap<&str, usize> = BTreeMap::new();
        let mut dict: Vec<String> = Vec::new();
        let mut idx = Vec::with_capacity(values.len());
        for v in &values {
            let next = dict.len();
            let position = *positions.entry(v.as_str()).or_insert_with(|| {
                dict.push(v.clone());
                next
            });
            idx.push(position);
        }
        if dict.len() * 2 < values.len() {
            json!({"dict": encode_id_table(dict), "idx": idx})
        } else {
            encode_id_table(values)
        }
    }

    fn decode_ids(value: &Value) -> Result<Vec<String>, serde_json::Error> {
        if let Some(idx) = value.get("idx") {
            let dict = decode_ids(&value["dict"])?;
            let indices: Vec<usize> = serde_json::from_value(idx.clone())?;
            return indices
                .into_iter()
                .map(|i| {
                    dict.get(i).cloned().ok_or_else(|| {
                        serde_json::Error::io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "compact op id index out of range",
                        ))
                    })
                })
                .collect();
        }
        if let Some(arr) = value.as_array() {
            return arr
                .iter()
                .map(|v| {
                    v.as_str().map(str::to_owned).ok_or_else(|| {
                        serde_json::Error::io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "compact op id is not a string",
                        ))
                    })
                })
                .collect();
        }
        let prefix = value["prefix"].as_str().unwrap_or_default();
        value["suffixes"]
            .as_array()
            .ok_or_else(|| {
                serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "compact op id column missing suffixes",
                ))
            })?
            .iter()
            .map(|v| {
                v.as_str().map(|s| format!("{prefix}{s}")).ok_or_else(|| {
                    serde_json::Error::io(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "compact op id suffix is not a string",
                    ))
                })
            })
            .collect()
    }

    fn encode_opt_u64(values: &[Option<u64>]) -> Value {
        let mut positions: BTreeMap<Option<u64>, usize> = BTreeMap::new();
        let mut dict: Vec<Option<u64>> = Vec::new();
        let mut idx = Vec::with_capacity(values.len());
        for &v in values {
            let next = dict.len();
            let position = *positions.entry(v).or_insert_with(|| {
                dict.push(v);
                next
            });
            idx.push(position);
        }
        if dict.len() * 2 < values.len() {
            json!({"dict": dict, "idx": idx})
        } else {
            json!(values)
        }
    }

    fn decode_opt_u64(value: &Value) -> Result<Vec<Option<u64>>, serde_json::Error> {
        if value.get("idx").is_some() {
            let dict: Vec<Option<u64>> = serde_json::from_value(value["dict"].clone())?;
            let idx: Vec<usize> = serde_json::from_value(value["idx"].clone())?;
            return idx
                .into_iter()
                .map(|i| {
                    dict.get(i).copied().ok_or_else(|| {
                        serde_json::Error::io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "compact op option index out of range",
                        ))
                    })
                })
                .collect();
        }
        serde_json::from_value(value.clone())
    }

    fn encode_f32(values: Vec<f32>) -> Value {
        let mut positions: BTreeMap<u32, usize> = BTreeMap::new();
        let mut dict: Vec<f32> = Vec::new();
        let mut idx = Vec::with_capacity(values.len());
        for v in values {
            let next = dict.len();
            let position = *positions.entry(v.to_bits()).or_insert_with(|| {
                dict.push(v);
                next
            });
            idx.push(position);
        }
        if dict.len() * 2 < idx.len() {
            json!({"dict": dict, "idx": idx})
        } else {
            json!(dict)
        }
    }

    fn decode_f32(value: &Value, expected: usize) -> Result<Vec<f32>, serde_json::Error> {
        if value.get("idx").is_some() {
            let dict: Vec<f32> = serde_json::from_value(value["dict"].clone())?;
            let idx: Vec<usize> = serde_json::from_value(value["idx"].clone())?;
            return idx
                .into_iter()
                .map(|i| {
                    dict.get(i).copied().ok_or_else(|| {
                        serde_json::Error::io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "compact op float index out of range",
                        ))
                    })
                })
                .collect();
        }
        let vals: Vec<f32> = serde_json::from_value(value.clone())?;
        if vals.len() != expected {
            return Err(serde_json::Error::io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "compact op float column length mismatch",
            )));
        }
        Ok(vals)
    }

    fn encode_bools(values: &[bool]) -> Value {
        let bits: Vec<u8> = values.iter().map(|&v| u8::from(v)).collect();
        json!(bits)
    }

    fn decode_bools(value: &Value, expected: usize) -> Result<Vec<bool>, serde_json::Error> {
        let bits: Vec<u8> = serde_json::from_value(value.clone())?;
        if bits.len() != expected {
            return Err(serde_json::Error::io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "compact op bool column length mismatch",
            )));
        }
        bits.into_iter()
            .map(|b| match b {
                0 => Ok(false),
                1 => Ok(true),
                _ => Err(serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "compact op bool value must be 0 or 1",
                ))),
            })
            .collect()
    }

    fn encode_opt_f32(values: &[Option<f32>]) -> Value {
        let mut positions: BTreeMap<Option<u32>, usize> = BTreeMap::new();
        let mut dict: Vec<Option<f32>> = Vec::new();
        let mut idx = Vec::with_capacity(values.len());
        for &v in values {
            let key = v.map(f32::to_bits);
            let next = dict.len();
            let position = *positions.entry(key).or_insert_with(|| {
                dict.push(v);
                next
            });
            idx.push(position);
        }
        if dict.len() * 2 < idx.len() {
            json!({"dict": dict, "idx": idx})
        } else {
            json!(values)
        }
    }

    fn decode_opt_f32(
        value: &Value,
        expected: usize,
    ) -> Result<Vec<Option<f32>>, serde_json::Error> {
        if value.get("idx").is_some() {
            let dict: Vec<Option<f32>> = serde_json::from_value(value["dict"].clone())?;
            let idx: Vec<usize> = serde_json::from_value(value["idx"].clone())?;
            if idx.len() != expected {
                return Err(serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "compact op opt float index length mismatch",
                )));
            }
            return idx
                .into_iter()
                .map(|i| {
                    dict.get(i).copied().ok_or_else(|| {
                        serde_json::Error::io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "compact op opt float index out of range",
                        ))
                    })
                })
                .collect();
        }
        let vals: Vec<Option<f32>> = serde_json::from_value(value.clone())?;
        if vals.len() != expected {
            return Err(serde_json::Error::io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "compact op opt float column length mismatch",
            )));
        }
        Ok(vals)
    }

    fn encode_opt_strings(values: &[Option<String>]) -> Value {
        let mut positions: BTreeMap<Option<&str>, usize> = BTreeMap::new();
        let mut dict: Vec<Option<String>> = Vec::new();
        let mut idx = Vec::with_capacity(values.len());
        for v in values {
            let next = dict.len();
            let position = *positions.entry(v.as_deref()).or_insert_with(|| {
                dict.push(v.clone());
                next
            });
            idx.push(position);
        }
        if dict.len() * 2 < idx.len() {
            json!({"dict": dict, "idx": idx})
        } else {
            json!(values)
        }
    }

    fn decode_opt_strings(
        value: &Value,
        expected: usize,
    ) -> Result<Vec<Option<String>>, serde_json::Error> {
        if value.get("idx").is_some() {
            let dict: Vec<Option<String>> = serde_json::from_value(value["dict"].clone())?;
            let idx: Vec<usize> = serde_json::from_value(value["idx"].clone())?;
            if idx.len() != expected {
                return Err(serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "compact op opt string index length mismatch",
                )));
            }
            return idx
                .into_iter()
                .map(|i| {
                    dict.get(i).cloned().ok_or_else(|| {
                        serde_json::Error::io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "compact op opt string index out of range",
                        ))
                    })
                })
                .collect();
        }
        let vals: Vec<Option<String>> = serde_json::from_value(value.clone())?;
        if vals.len() != expected {
            return Err(serde_json::Error::io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "compact op opt string column length mismatch",
            )));
        }
        Ok(vals)
    }

    fn encode_columns(ops: &[&Op]) -> Option<(&'static str, Value)> {
        if ops.len() < 8 {
            return None;
        }
        if ops.iter().all(|op| matches!(op, Op::SetClipGain { .. })) {
            let mut clip_ids = Vec::with_capacity(ops.len());
            let mut old_gain = Vec::with_capacity(ops.len());
            let mut new_gain = Vec::with_capacity(ops.len());
            for op in ops {
                let Op::SetClipGain {
                    clip_id,
                    old_gain_db,
                    new_gain_db,
                } = op
                else {
                    unreachable!()
                };
                clip_ids.push(clip_id.to_canonical_string());
                old_gain.push(*old_gain_db);
                new_gain.push(*new_gain_db);
            }
            return Some((
                "SetClipGain",
                json!({
                    "clipIds": encode_ids(clip_ids),
                    "oldGainDb": encode_f32(old_gain),
                    "newGainDb": encode_f32(new_gain),
                }),
            ));
        }
        if ops
            .iter()
            .all(|op| matches!(op, Op::SetClipPlacementFade { .. }))
        {
            let mut track_ids = Vec::with_capacity(ops.len());
            let mut placement_ids = Vec::with_capacity(ops.len());
            let mut old_in = Vec::with_capacity(ops.len());
            let mut old_out = Vec::with_capacity(ops.len());
            let mut new_in = Vec::with_capacity(ops.len());
            let mut new_out = Vec::with_capacity(ops.len());
            for op in ops {
                let Op::SetClipPlacementFade {
                    track_id,
                    placement_id,
                    old_fade_in_ticks,
                    old_fade_out_ticks,
                    new_fade_in_ticks,
                    new_fade_out_ticks,
                } = op
                else {
                    unreachable!()
                };
                track_ids.push(track_id.to_canonical_string());
                placement_ids.push(placement_id.to_canonical_string());
                old_in.push(*old_fade_in_ticks);
                old_out.push(*old_fade_out_ticks);
                new_in.push(*new_fade_in_ticks);
                new_out.push(*new_fade_out_ticks);
            }
            return Some((
                "SetClipPlacementFade",
                json!({
                    "trackIds": encode_ids(track_ids),
                    "placementIds": encode_ids(placement_ids),
                    "oldFadeInTicks": encode_opt_u64(&old_in),
                    "oldFadeOutTicks": encode_opt_u64(&old_out),
                    "newFadeInTicks": encode_opt_u64(&new_in),
                    "newFadeOutTicks": encode_opt_u64(&new_out),
                }),
            ));
        }
        if ops.iter().all(|op| matches!(op, Op::SetTrackMute { .. })) {
            let mut track_ids = Vec::with_capacity(ops.len());
            let mut old_mute = Vec::with_capacity(ops.len());
            let mut new_mute = Vec::with_capacity(ops.len());
            for op in ops {
                let Op::SetTrackMute {
                    track_id,
                    old_mute: old_m,
                    new_mute: new_m,
                } = op
                else {
                    unreachable!()
                };
                track_ids.push(track_id.to_canonical_string());
                old_mute.push(*old_m);
                new_mute.push(*new_m);
            }
            return Some((
                "SetTrackMute",
                json!({
                    "trackIds": encode_ids(track_ids),
                    "oldMute": encode_bools(&old_mute),
                    "newMute": encode_bools(&new_mute),
                }),
            ));
        }
        if ops.iter().all(|op| matches!(op, Op::SetTrackSolo { .. })) {
            let mut track_ids = Vec::with_capacity(ops.len());
            let mut old_solo = Vec::with_capacity(ops.len());
            let mut new_solo = Vec::with_capacity(ops.len());
            for op in ops {
                let Op::SetTrackSolo {
                    track_id,
                    old_solo: old_s,
                    new_solo: new_s,
                } = op
                else {
                    unreachable!()
                };
                track_ids.push(track_id.to_canonical_string());
                old_solo.push(*old_s);
                new_solo.push(*new_s);
            }
            return Some((
                "SetTrackSolo",
                json!({
                    "trackIds": encode_ids(track_ids),
                    "oldSolo": encode_bools(&old_solo),
                    "newSolo": encode_bools(&new_solo),
                }),
            ));
        }
        if ops.iter().all(|op| matches!(op, Op::SetTrackColor { .. })) {
            let mut track_ids = Vec::with_capacity(ops.len());
            let mut old_color = Vec::with_capacity(ops.len());
            let mut new_color = Vec::with_capacity(ops.len());
            for op in ops {
                let Op::SetTrackColor {
                    track_id,
                    old_color: old_c,
                    new_color: new_c,
                } = op
                else {
                    unreachable!()
                };
                track_ids.push(track_id.to_canonical_string());
                old_color.push(old_c.clone());
                new_color.push(new_c.clone());
            }
            return Some((
                "SetTrackColor",
                json!({
                    "trackIds": encode_ids(track_ids),
                    "oldColor": encode_opt_strings(&old_color),
                    "newColor": encode_opt_strings(&new_color),
                }),
            ));
        }
        if ops
            .iter()
            .all(|op| matches!(op, Op::SetDeviceBypassed { .. }))
        {
            let mut track_ids = Vec::with_capacity(ops.len());
            let mut device_ids = Vec::with_capacity(ops.len());
            let mut old_bypassed = Vec::with_capacity(ops.len());
            let mut new_bypassed = Vec::with_capacity(ops.len());
            for op in ops {
                let Op::SetDeviceBypassed {
                    track_id,
                    device_id,
                    old_bypassed: old_b,
                    new_bypassed: new_b,
                } = op
                else {
                    unreachable!()
                };
                track_ids.push(track_id.to_canonical_string());
                device_ids.push(device_id.to_canonical_string());
                old_bypassed.push(*old_b);
                new_bypassed.push(*new_b);
            }
            return Some((
                "SetDeviceBypassed",
                json!({
                    "trackIds": encode_ids(track_ids),
                    "deviceIds": encode_ids(device_ids),
                    "oldBypassed": encode_bools(&old_bypassed),
                    "newBypassed": encode_bools(&new_bypassed),
                }),
            ));
        }
        if ops
            .iter()
            .all(|op| matches!(op, Op::SetClipPlacementMuted { .. }))
        {
            let mut track_ids = Vec::with_capacity(ops.len());
            let mut placement_ids = Vec::with_capacity(ops.len());
            let mut old_muted = Vec::with_capacity(ops.len());
            let mut new_muted = Vec::with_capacity(ops.len());
            for op in ops {
                let Op::SetClipPlacementMuted {
                    track_id,
                    placement_id,
                    old_muted: old_m,
                    new_muted: new_m,
                } = op
                else {
                    unreachable!()
                };
                track_ids.push(track_id.to_canonical_string());
                placement_ids.push(placement_id.to_canonical_string());
                old_muted.push(*old_m);
                new_muted.push(*new_m);
            }
            return Some((
                "SetClipPlacementMuted",
                json!({
                    "trackIds": encode_ids(track_ids),
                    "placementIds": encode_ids(placement_ids),
                    "oldMuted": encode_bools(&old_muted),
                    "newMuted": encode_bools(&new_muted),
                }),
            ));
        }
        if ops.iter().all(|op| matches!(op, Op::SetRoutingGain { .. })) {
            let mut edge_ids = Vec::with_capacity(ops.len());
            let mut old_gain = Vec::with_capacity(ops.len());
            let mut new_gain = Vec::with_capacity(ops.len());
            for op in ops {
                let Op::SetRoutingGain {
                    edge_id,
                    old_gain_db,
                    new_gain_db,
                } = op
                else {
                    unreachable!()
                };
                edge_ids.push(edge_id.to_canonical_string());
                old_gain.push(*old_gain_db);
                new_gain.push(*new_gain_db);
            }
            return Some((
                "SetRoutingGain",
                json!({
                    "edgeIds": encode_ids(edge_ids),
                    "oldGainDb": encode_opt_f32(&old_gain),
                    "newGainDb": encode_opt_f32(&new_gain),
                }),
            ));
        }
        if ops.iter().all(|op| matches!(op, Op::SetParam { .. })) {
            use crate::project::AutomationTarget;
            if ops.iter().all(|op| {
                matches!(
                    op,
                    Op::SetParam {
                        target: AutomationTarget::DeviceParam { .. },
                        ..
                    }
                )
            }) {
                let mut track_ids = Vec::with_capacity(ops.len());
                let mut slots = Vec::with_capacity(ops.len());
                let mut params = Vec::with_capacity(ops.len());
                let mut old_vals = Vec::with_capacity(ops.len());
                let mut new_vals = Vec::with_capacity(ops.len());
                for op in ops {
                    let Op::SetParam {
                        target:
                            AutomationTarget::DeviceParam {
                                track_id,
                                slot_index,
                                param_index,
                            },
                        old_val,
                        new_val,
                    } = op
                    else {
                        unreachable!()
                    };
                    track_ids.push(track_id.to_canonical_string());
                    slots.push(*slot_index);
                    params.push(*param_index);
                    old_vals.push(*old_val);
                    new_vals.push(*new_val);
                }
                return Some((
                    "SetParam.DeviceParam",
                    json!({
                        "trackIds": encode_ids(track_ids),
                        "slotIndexes": slots,
                        "paramIndexes": params,
                        "oldVal": encode_f32(old_vals),
                        "newVal": encode_f32(new_vals),
                    }),
                ));
            }
            if ops.iter().all(|op| {
                matches!(
                    op,
                    Op::SetParam {
                        target: AutomationTarget::TrackVolume { .. },
                        ..
                    }
                )
            }) {
                let mut track_ids = Vec::with_capacity(ops.len());
                let mut old_vals = Vec::with_capacity(ops.len());
                let mut new_vals = Vec::with_capacity(ops.len());
                for op in ops {
                    let Op::SetParam {
                        target: AutomationTarget::TrackVolume { track_id },
                        old_val,
                        new_val,
                    } = op
                    else {
                        unreachable!()
                    };
                    track_ids.push(track_id.to_canonical_string());
                    old_vals.push(*old_val);
                    new_vals.push(*new_val);
                }
                return Some((
                    "SetParam.TrackVolume",
                    json!({
                        "trackIds": encode_ids(track_ids),
                        "oldVal": encode_f32(old_vals),
                        "newVal": encode_f32(new_vals),
                    }),
                ));
            }
            if ops.iter().all(|op| {
                matches!(
                    op,
                    Op::SetParam {
                        target: AutomationTarget::TrackPan { .. },
                        ..
                    }
                )
            }) {
                let mut track_ids = Vec::with_capacity(ops.len());
                let mut old_vals = Vec::with_capacity(ops.len());
                let mut new_vals = Vec::with_capacity(ops.len());
                for op in ops {
                    let Op::SetParam {
                        target: AutomationTarget::TrackPan { track_id },
                        old_val,
                        new_val,
                    } = op
                    else {
                        unreachable!()
                    };
                    track_ids.push(track_id.to_canonical_string());
                    old_vals.push(*old_val);
                    new_vals.push(*new_val);
                }
                return Some((
                    "SetParam.TrackPan",
                    json!({
                        "trackIds": encode_ids(track_ids),
                        "oldVal": encode_f32(old_vals),
                        "newVal": encode_f32(new_vals),
                    }),
                ));
            }
        }
        None
    }

    fn compact(ops: &[StampedOp]) -> Option<CompactOps> {
        let (origin, timestamp, description, inner_refs) = if let [stamped] = ops {
            if let Op::Batch {
                ops: inner,
                description,
            } = &stamped.op
            {
                (
                    stamped.origin.clone(),
                    stamped.timestamp,
                    Some(description.clone()),
                    inner.iter().collect::<Vec<_>>(),
                )
            } else {
                return None;
            }
        } else {
            let first = ops.first()?;
            if ops.iter().any(|stamped| {
                stamped.origin != first.origin || stamped.timestamp != first.timestamp
            }) {
                return None;
            }
            (
                first.origin.clone(),
                first.timestamp,
                None,
                ops.iter().map(|stamped| &stamped.op).collect::<Vec<_>>(),
            )
        };
        let (kind, columns) = encode_columns(&inner_refs)?;
        Some(CompactOps {
            version: 1,
            origin,
            timestamp,
            description,
            kind: kind.to_owned(),
            columns,
        })
    }

    fn expand(compact: CompactOps) -> Result<Vec<StampedOp>, serde_json::Error> {
        if compact.version != 1 {
            return Err(serde_json::Error::io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unsupported $compactOps version",
            )));
        }
        let cols = &compact.columns;
        let mut inner = Vec::new();
        if compact.kind == "SetClipGain" {
            let ids = decode_ids(&cols["clipIds"])?;
            let old = decode_f32(&cols["oldGainDb"], ids.len())?;
            let new = decode_f32(&cols["newGainDb"], ids.len())?;
            for ((id, old_gain_db), new_gain_db) in ids.into_iter().zip(old).zip(new) {
                inner.push(Op::SetClipGain {
                    clip_id: parse_id(&id)?,
                    old_gain_db,
                    new_gain_db,
                });
            }
        } else if compact.kind == "SetClipPlacementFade" {
            let tracks = decode_ids(&cols["trackIds"])?;
            let placements = decode_ids(&cols["placementIds"])?;
            let n = tracks.len();
            let old_in = decode_opt_u64(&cols["oldFadeInTicks"])?;
            let old_out = decode_opt_u64(&cols["oldFadeOutTicks"])?;
            let new_in = decode_opt_u64(&cols["newFadeInTicks"])?;
            let new_out = decode_opt_u64(&cols["newFadeOutTicks"])?;
            if placements.len() != n
                || old_in.len() != n
                || old_out.len() != n
                || new_in.len() != n
                || new_out.len() != n
            {
                return Err(serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "compact fade column length mismatch",
                )));
            }
            for i in 0..n {
                inner.push(Op::SetClipPlacementFade {
                    track_id: parse_id(&tracks[i])?,
                    placement_id: parse_id(&placements[i])?,
                    old_fade_in_ticks: old_in[i],
                    old_fade_out_ticks: old_out[i],
                    new_fade_in_ticks: new_in[i],
                    new_fade_out_ticks: new_out[i],
                });
            }
        } else if compact.kind == "SetTrackMute" {
            let tracks = decode_ids(&cols["trackIds"])?;
            let n = tracks.len();
            let old_m = decode_bools(&cols["oldMute"], n)?;
            let new_m = decode_bools(&cols["newMute"], n)?;
            for i in 0..n {
                inner.push(Op::SetTrackMute {
                    track_id: parse_id(&tracks[i])?,
                    old_mute: old_m[i],
                    new_mute: new_m[i],
                });
            }
        } else if compact.kind == "SetTrackSolo" {
            let tracks = decode_ids(&cols["trackIds"])?;
            let n = tracks.len();
            let old_s = decode_bools(&cols["oldSolo"], n)?;
            let new_s = decode_bools(&cols["newSolo"], n)?;
            for i in 0..n {
                inner.push(Op::SetTrackSolo {
                    track_id: parse_id(&tracks[i])?,
                    old_solo: old_s[i],
                    new_solo: new_s[i],
                });
            }
        } else if compact.kind == "SetTrackColor" {
            let tracks = decode_ids(&cols["trackIds"])?;
            let n = tracks.len();
            let old_c = decode_opt_strings(&cols["oldColor"], n)?;
            let new_c = decode_opt_strings(&cols["newColor"], n)?;
            for i in 0..n {
                inner.push(Op::SetTrackColor {
                    track_id: parse_id(&tracks[i])?,
                    old_color: old_c[i].clone(),
                    new_color: new_c[i].clone(),
                });
            }
        } else if compact.kind == "SetDeviceBypassed" {
            let tracks = decode_ids(&cols["trackIds"])?;
            let devices = decode_ids(&cols["deviceIds"])?;
            let n = tracks.len();
            if devices.len() != n {
                return Err(serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "compact device bypass column length mismatch",
                )));
            }
            let old_b = decode_bools(&cols["oldBypassed"], n)?;
            let new_b = decode_bools(&cols["newBypassed"], n)?;
            for i in 0..n {
                inner.push(Op::SetDeviceBypassed {
                    track_id: parse_id(&tracks[i])?,
                    device_id: parse_id(&devices[i])?,
                    old_bypassed: old_b[i],
                    new_bypassed: new_b[i],
                });
            }
        } else if compact.kind == "SetClipPlacementMuted" {
            let tracks = decode_ids(&cols["trackIds"])?;
            let placements = decode_ids(&cols["placementIds"])?;
            let n = tracks.len();
            if placements.len() != n {
                return Err(serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "compact placement mute column length mismatch",
                )));
            }
            let old_m = decode_bools(&cols["oldMuted"], n)?;
            let new_m = decode_bools(&cols["newMuted"], n)?;
            for i in 0..n {
                inner.push(Op::SetClipPlacementMuted {
                    track_id: parse_id(&tracks[i])?,
                    placement_id: parse_id(&placements[i])?,
                    old_muted: old_m[i],
                    new_muted: new_m[i],
                });
            }
        } else if compact.kind == "SetRoutingGain" {
            let edges = decode_ids(&cols["edgeIds"])?;
            let n = edges.len();
            let old_g = decode_opt_f32(&cols["oldGainDb"], n)?;
            let new_g = decode_opt_f32(&cols["newGainDb"], n)?;
            for i in 0..n {
                inner.push(Op::SetRoutingGain {
                    edge_id: parse_id(&edges[i])?,
                    old_gain_db: old_g[i],
                    new_gain_db: new_g[i],
                });
            }
        } else if compact.kind == "SetParam.DeviceParam" {
            let tracks = decode_ids(&cols["trackIds"])?;
            let n = tracks.len();
            let slots: Vec<usize> = serde_json::from_value(cols["slotIndexes"].clone())?;
            let params: Vec<usize> = serde_json::from_value(cols["paramIndexes"].clone())?;
            if slots.len() != n || params.len() != n {
                return Err(serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "compact SetParam.DeviceParam column length mismatch",
                )));
            }
            let old_v = decode_f32(&cols["oldVal"], n)?;
            let new_v = decode_f32(&cols["newVal"], n)?;
            for i in 0..n {
                inner.push(Op::SetParam {
                    target: crate::project::AutomationTarget::DeviceParam {
                        track_id: parse_id(&tracks[i])?,
                        slot_index: slots[i],
                        param_index: params[i],
                    },
                    old_val: old_v[i],
                    new_val: new_v[i],
                });
            }
        } else if compact.kind == "SetParam.TrackVolume" {
            let tracks = decode_ids(&cols["trackIds"])?;
            let n = tracks.len();
            let old_v = decode_f32(&cols["oldVal"], n)?;
            let new_v = decode_f32(&cols["newVal"], n)?;
            for i in 0..n {
                inner.push(Op::SetParam {
                    target: crate::project::AutomationTarget::TrackVolume {
                        track_id: parse_id(&tracks[i])?,
                    },
                    old_val: old_v[i],
                    new_val: new_v[i],
                });
            }
        } else if compact.kind == "SetParam.TrackPan" {
            let tracks = decode_ids(&cols["trackIds"])?;
            let n = tracks.len();
            let old_v = decode_f32(&cols["oldVal"], n)?;
            let new_v = decode_f32(&cols["newVal"], n)?;
            for i in 0..n {
                inner.push(Op::SetParam {
                    target: crate::project::AutomationTarget::TrackPan {
                        track_id: parse_id(&tracks[i])?,
                    },
                    old_val: old_v[i],
                    new_val: new_v[i],
                });
            }
        } else {
            return Err(serde_json::Error::io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unknown compact op kind",
            )));
        }
        if let Some(description) = compact.description {
            Ok(vec![StampedOp {
                origin: compact.origin,
                timestamp: compact.timestamp,
                op: Op::Batch {
                    ops: inner,
                    description,
                },
            }])
        } else {
            Ok(inner
                .into_iter()
                .map(|op| StampedOp {
                    origin: compact.origin.clone(),
                    timestamp: compact.timestamp,
                    op,
                })
                .collect())
        }
    }

    fn parse_id(text: &str) -> Result<crate::ids::EntityId, serde_json::Error> {
        text.parse().map_err(|e| {
            serde_json::Error::io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("compact op id parse failed: {e}"),
            ))
        })
    }

    /// 序列化 `Vec<StampedOp>`；可压缩的批量同形 op 写入紧凑列式对象，否则写普通数组。
    pub fn serialize<S: Serializer>(ops: &[StampedOp], serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(compact) = compact(ops) {
            compact.serialize(serializer)
        } else {
            ops.serialize(serializer)
        }
    }

    /// 反序列化：旧 `Vec<StampedOp>` 数组直接流式解码（不额外落 `Value`），
    /// 紧凑对象走列式展开。
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<StampedOp>, D::Error> {
        struct OpsVisitor;

        impl<'de> Visitor<'de> for OpsVisitor {
            type Value = Vec<StampedOp>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("legacy ops array or $compactOps object")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                Vec::<StampedOp>::deserialize(serde::de::value::SeqAccessDeserializer::new(seq))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let compact =
                    CompactOps::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                expand(compact).map_err(serde::de::Error::custom)
            }
        }

        deserializer.deserialize_any(OpsVisitor)
    }
}

impl StampedOp {
    /// 构造一条带戳操作。
    #[must_use]
    pub const fn new(origin: OpOrigin, timestamp: u64, op: Op) -> Self {
        Self {
            origin,
            timestamp,
            op,
        }
    }

    /// 构造一条用户界面来源的操作。
    #[must_use]
    pub const fn user_ui(timestamp: u64, op: Op) -> Self {
        Self::new(OpOrigin::UserUi, timestamp, op)
    }

    /// 应用本体操作。
    pub fn apply(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        self.op.apply(doc)
    }

    /// 应用本体操作的逆操作（单步撤销）。
    pub fn apply_inverse(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        self.op.apply_inverse(doc)
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 强类型可逆领域操作全集 [ARCH-OPS-001, ROAD-M1-003]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Op {
    /// 在片段中插入音符。
    AddNote {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 被插入的音符。
        note: MidiNote,
    },
    /// 删除音符（自带撤销载荷）。
    DeleteNote {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 被删除的音符身份。
        note_id: EntityId,
        /// 删除前的完整音符。
        previous_note: MidiNote,
    },
    /// 平移音符（tick 与音高增量）。
    MoveNote {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// tick 增量（可为负）。
        delta_tick: i64,
        /// 半音增量（可为负）。
        delta_pitch: i8,
        /// 移动前的起点 tick（可判定锚点，T-FIX-2019976）：相对位移本身
        /// 无法从文档判定「是否已应用」，锚点使重开游标推导可判定。
        /// 旧 `history.dag` 无此键时读作 `None`（仍不可判定，推导按
        /// 未应用计，见 undo_session 的登记口径）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_start_tick: Option<u64>,
        /// 移动前的音高（与 `from_start_tick` 成对的锚点）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_pitch: Option<u8>,
    },
    /// 整片段平移全部音符（T-FIX-2020313）：拖拽/移调的紧凑形态。
    /// 展开成逐音 `MoveNote` 会让大片段每步在提案与合并两条 commit 里
    /// 各存一份全量 op（16384 音符 x 60 步 = 历史未压缩 539MB）；
    /// 本 op 一条即整片段，`apply` 原子校验全部音符越界后一次平移。
    ShiftClipNotes {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// tick 增量（可为负）。
        delta_tick: i64,
        /// 半音增量（可为负；手势合成可超过 i8，故 i16）。
        delta_pitch: i16,
        /// 平移前片段内最小 start_tick（可判定锚点，口径同 MoveNote）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_min_start_tick: Option<u64>,
        /// 平移前片段内最小 pitch（与上成对）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_min_pitch: Option<u8>,
    },
    /// 修改音符力度。
    ModifyNoteVelocity {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 修改前力度。
        old_vel: u8,
        /// 修改后力度。
        new_vel: u8,
    },
    /// 设置音符的**时间位置**（起点 tick 与时值），不改任何其他字段。
    SetNoteTiming {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 修改前的起点 tick（来自当前文档）。
        old_start_tick: u64,
        /// 修改前的时值 tick（来自当前文档）。
        old_duration_ticks: u64,
        /// 修改后的起点 tick。
        new_start_tick: u64,
        /// 修改后的时值 tick（必须 ≥ 1）。
        new_duration_ticks: u64,
    },
    /// 设置一个**已有音符**的三个表现力字段（`probability` / `ratchet` /
    SetNoteExpression {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 修改前的触发概率（`None` = 必然触发）。
        old_probability: Option<f32>,
        /// 修改前的连击次数（`None` = 等价于 1）。
        old_ratchet: Option<u8>,
        /// 修改前的微时值偏移（`None` = 无偏移）。
        old_micro_timing_ticks: Option<i16>,
        /// 修改后的触发概率（`None` = 清空 = 必然触发）。
        new_probability: Option<f32>,
        /// 修改后的连击次数（`None` = 清空 = 等价于 1）。
        new_ratchet: Option<u8>,
        /// 修改后的微时值偏移（`None` = 清空 = 无偏移）。
        new_micro_timing_ticks: Option<i16>,
    },
    /// 设置一个**已有音符**的**音高形状**（弯音曲线 ＋ 滑音），一条 `Op` 整体替换。
    SetNotePitchShape {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 修改前的弯音曲线（来自当前文档；空 `Vec` = 无弯音）。
        old_bend: Vec<(u64, i16)>,
        /// 修改前的滑音（来自当前文档；`None` = 无滑音）。
        old_slide: Option<SlideConfig>,
        /// 修改后的弯音曲线（空 `Vec` = 清空 = 无弯音；⛔ 没有第二种拼法）。
        new_bend: Vec<(u64, i16)>,
        /// 修改后的滑音（`None` = 清空 = 无滑音）。
        new_slide: Option<SlideConfig>,
    },
    /// 增删改**单个**弯音点（ADR-0019）。
    SetNotePitchBendPoint {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 弯音点所在的 tick（**音符局部** tick：0 = 本音符起点，与
        /// `pitch_bend_curve` 的键同一坐标系；ADR-0012 D1）。
        tick: u64,
        /// 修改前的 `cents`（`None` 表示原先该 tick **没有**点）。
        old_cents: Option<i16>,
        /// 修改后的 `cents`（`None` 表示删除该 tick 的点）。
        new_cents: Option<i16>,
    },
    /// 设置音符的逐音微分音偏移（音分，`-1200.0..=1200.0`；`None` = 清空 / 0 音分）。
    SetNoteDetune {
        /// 所属音轨。
        track_id: EntityId,
        /// 所属片段。
        clip_id: EntityId,
        /// 音符身份。
        note_id: EntityId,
        /// 修改前的音分偏移。
        old_detune_cents: Option<f32>,
        /// 修改后的音分偏移。
        new_detune_cents: Option<f32>,
    },
    /// 在音轨时间轴上摆放片段。
    AddClipPlacement {
        /// 目标音轨。
        track_id: EntityId,
        /// 摆放内容。
        placement: ClipPlacement,
    },
    /// 移除摆放（自带撤销载荷）。
    RemoveClipPlacement {
        /// 目标音轨。
        track_id: EntityId,
        /// 摆放身份。
        placement_id: EntityId,
        /// 移除前的摆放。
        previous_placement: ClipPlacement,
        /// 移除前该摆放的 cue 身份（`None` = 原先没有）：删除同事务清理
        /// `placement_cues` 对应条目，撤销凭此还原（T-FIX-2020435）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous_cue: Option<PlacementCue>,
    },
    /// 合并同一轨上**相邻、无重叠**的 MIDI 摆放（自带完整撤销载荷）。
    MergeClipPlacements {
        /// 目标音轨。
        track_id: EntityId,
        /// 被合并的旧摆放（按起点排序；顺序也进入逆操作的放回顺序）。
        old_placements: Vec<ClipPlacement>,
        /// 合并后的新摆放。
        new_placement: ClipPlacement,
        /// 合并后的新片段池条目（MIDI）。
        new_clip: ClipPoolEntry,
        /// 被合并旧摆放的 cue 身份（摆放 id ⇒ cue）：合并同事务清理，
        /// 撤销凭此还原（T-FIX-2020435）。
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        previous_cues: BTreeMap<EntityId, PlacementCue>,
    },
    /// 把片段放进片段池。
    AddClip {
        /// 被新增的片段池条目。
        clip: ClipPoolEntry,
    },
    /// 从片段池移除片段（自带撤销载荷）。
    RemoveClip {
        /// 片段身份。
        clip_id: EntityId,
        /// 移除前的完整条目。
        previous_clip: ClipPoolEntry,
    },
    /// 设置**片段池条目的显示名**（[`ClipPoolEntry::name`]）。
    SetClipName {
        /// 目标片段身份（即 `clip_pool` 的键）。
        clip_id: EntityId,
        /// 修改前的显示名。
        old_name: String,
        /// 修改后的显示名。
        new_name: String,
    },
    /// 设置**音频片段的增益**（`ClipContent::Audio::gain_db`，单位 dB）。
    SetClipGain {
        /// 目标片段身份（即 `clip_pool` 的键）。
        clip_id: EntityId,
        /// 修改前的增益 (dB)。
        old_gain_db: f32,
        /// 修改后的增益 (dB)。
        new_gain_db: f32,
    },
    /// 设置**音频片段的弹性参数**（`ClipContent::Audio::stretch_ratio` /
    SetClipAudioTransform {
        /// 目标片段身份（即 `clip_pool` 的键）。
        clip_id: EntityId,
        /// 修改前的拉伸比。
        old_stretch_ratio: f32,
        /// 修改前的音高移动（音分）。
        old_pitch_shift_cents: f32,
        /// 修改后的拉伸比。
        new_stretch_ratio: f32,
        /// 修改后的音高移动（音分）。
        new_pitch_shift_cents: f32,
    },
    /// 设置**音频片段的混音附加参数**（`ClipContent::Audio::reverse` / `pan` / `send_db`）。
    ///
    /// 这三项与弹性参数独立：反转走 DSP 离线变换层，声像与混响送量走混音层。
    SetClipAudioExtras {
        /// 目标片段身份（即 `clip_pool` 的键）。
        clip_id: EntityId,
        /// 修改前的反转状态。
        old_reverse: bool,
        /// 修改前的声像。
        old_pan: f32,
        /// 修改前的混响送量（dB）。
        old_send_db: f32,
        /// 修改后的反转状态。
        new_reverse: bool,
        /// 修改后的声像。
        new_pan: f32,
        /// 修改后的混响送量（dB）。
        new_send_db: f32,
    },
    /// 设置**音频片段的资产引用**（`ClipContent::Audio::asset`）。
    SetClipAsset {
        /// 目标片段身份（即 `clip_pool` 的键）。
        clip_id: EntityId,
        /// 修改前的资产哈希（来自当前文档）。
        old_asset: AssetHash,
        /// 修改后的资产哈希（须已在 `doc.assets` 注册）。
        new_asset: AssetHash,
    },
    /// 切换**设备旁通**（[`DeviceDefinition::bypassed`]）。
    SetDeviceBypassed {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的旁通状态。
        old_bypassed: bool,
        /// 修改后的旁通状态。
        new_bypassed: bool,
    },
    /// 设置**设备插件绑定**（[`DeviceDefinition::plugin`]，[`PluginBinding`]）。
    SetPluginBinding {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的插件绑定（`None` = 原本无绑定）。
        old_binding: Option<PluginBinding>,
        /// 修改后的插件绑定（`None` = 解绑）。
        new_binding: Option<PluginBinding>,
    },
    /// 设置**卷积混响设备的真实 IR 资产哈希**（P1 真实 IR；[`crate::DeviceDefinition::ir_asset`]）。
    SetDeviceIrAsset {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的 IR 资产哈希（`None` = 原本用合成 IR）。
        old_ir_asset: Option<String>,
        /// 修改后的 IR 资产哈希（`None` = 回退到合成 IR）。
        new_ir_asset: Option<String>,
    },
    /// 设置**设备显示名**（[`DeviceDefinition::name`]）。
    SetDeviceName {
        /// 目标音轨（设备的容器）。
        track_id: EntityId,
        /// 目标设备身份。
        device_id: EntityId,
        /// 修改前的显示名。
        old_name: String,
        /// 修改后的显示名。
        new_name: String,
    },
    /// 设置摆放**长度**（[`ClipPlacement::duration_ticks`]）。
    SetClipPlacementDuration {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的长度（tick）。
        old_duration_ticks: u64,
        /// 修改后的长度（tick，**必须 ≥ 1**）。
        new_duration_ticks: u64,
    },
    /// 切换**摆放静音**（[`ClipPlacement::muted`]）。
    SetClipPlacementMuted {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的静音状态。
        old_muted: bool,
        /// 修改后的静音状态。
        new_muted: bool,
    },
    /// 切换**摆放独奏**（[`ClipPlacement::solo`]）。
    SetClipPlacementSolo {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的独奏状态。
        old_solo: bool,
        /// 修改后的独奏状态。
        new_solo: bool,
    },
    /// 设置摆放偏移（[`ClipPlacement::offset_samples`]，单位：采样）。
    SetClipPlacementOffset {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的偏移（采样；`None` 视作 0 的解出值）。
        old_offset_samples: i32,
        /// 修改后的偏移（采样，必须在
        new_offset_samples: i32,
    },
    /// 设置音频摆放的**素材内起点**（[`ClipPlacement::source_start_samples`]，单位：采样）。
    SetClipPlacementSourceStart {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的素材内起点（采样；`None` 视作 0 的解出值）。
        old_source_start_samples: Option<u64>,
        /// 修改后的素材内起点（采样）。
        new_source_start_samples: Option<u64>,
    },
    /// **整体替换**一条摆放的循环配置（[`ClipPlacement::loop_config`]）。
    SetClipPlacementLoop {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的**整份**循环配置（必须等于文档现值）。
        old_loop_config: LoopConfig,
        /// 修改后的**整份**循环配置（整体替换，⛔ 不是逐字段合并）。
        new_loop_config: LoopConfig,
    },
    /// 设置摆放两端的淡入/淡出（[`ClipPlacement::fade_in_ticks`] /
    SetClipPlacementFade {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（即 `clips` 的键）。
        placement_id: EntityId,
        /// 修改前的淡入（`None` = 不淡入）。
        old_fade_in_ticks: Option<u64>,
        /// 修改前的淡出（`None` = 不淡出）。
        old_fade_out_ticks: Option<u64>,
        /// 修改后的淡入（`None` = 不淡入）。
        new_fade_in_ticks: Option<u64>,
        /// 修改后的淡出（`None` = 不淡出）。
        new_fade_out_ticks: Option<u64>,
    },
    /// 设置 / 清除摆放级舞台 cue 身份（独立于共享片段池条目）。
    SetClipPlacementCue {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份。
        placement_id: EntityId,
        /// 修改前的 cue（`None` = 原先没有 cue 身份）。
        old_cue: Option<PlacementCue>,
        /// 修改后的 cue（`None` = 清除；全空字段规范化为 `None`）。
        new_cue: Option<PlacementCue>,
    },
    /// 设置 / 替换 / 清除一条摆放的多 take 组与 comp 激活区间（T-FIX-637）。
    SetClipTakes {
        /// 目标音轨（摆放的容器）。
        track_id: EntityId,
        /// 目标摆放身份（= take 组的键）。
        placement_id: EntityId,
        /// 修改前摆放自己的片段身份。
        old_clip_id: EntityId,
        /// 修改后摆放自己的片段身份（有组时必须等于组的激活 take）。
        new_clip_id: EntityId,
        /// 修改前的组（`None` = 当时没有 take 组）。
        old_group: Option<TakeGroup>,
        /// 修改后的组（`None` = 拆组）。
        new_group: Option<TakeGroup>,
    },
    /// 平移摆放。
    MoveClipPlacement {
        /// 目标音轨。
        track_id: EntityId,
        /// 摆放身份。
        placement_id: EntityId,
        /// 平移前起点。
        old_start_tick: u64,
        /// 平移后起点。
        new_start_tick: u64,
    },
    /// 把摆放移到另一条音轨（保持摆放身份，选区／撤销自然连续）。
    MoveClipPlacementToTrack {
        /// 原音轨（摆放的当前容器）。
        from_track: EntityId,
        /// 目标音轨。
        to_track: EntityId,
        /// 摆放身份。
        placement_id: EntityId,
        /// 平移前起点。
        old_start_tick: u64,
        /// 平移后起点。
        new_start_tick: u64,
    },
    /// 新增音轨。
    AddTrack {
        /// 被新增的音轨。
        track: TrackV3,
        /// 可选的插入显示顺序下标（[`YebanProjectV1::display_track_ids`]，`0..=当前显示轨数`）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// 移除音轨（自带撤销载荷）。
    RemoveTrack {
        /// 音轨身份。
        track_id: EntityId,
        /// 移除前的完整音轨。
        previous_track: TrackV3,
        /// 移除前在显示顺序（[`YebanProjectV1::display_track_ids`]）里的位置。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous_index: Option<usize>,
        /// 删除前该轨是否在 `routing_graph.nodes` 里。
        #[serde(default, skip_serializing_if = "is_false")]
        previous_routing_node: bool,
        /// 删除前所有**端点命中该轨**的路由边（源端与目的端都算）。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        previous_routing_edges: Vec<RoutingEdge>,
        /// 删除前 `folder_id` 指向该轨的**直接子轨**（T-FIX-2017657，审计
        /// 465 M-1）：删除时子轨改挂被删轨的父级，撤销时凭此清单同批挂回。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        previous_child_track_ids: Vec<EntityId>,
        /// 删除前该轨全部摆放的 cue 身份（摆放 id ⇒ cue）：删轨同事务
        /// 清理，撤销凭此还原（T-FIX-2020435）。
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        previous_cues: BTreeMap<EntityId, PlacementCue>,
        /// 删除前**存活轨**上指向端点命中该轨的路由边的 SendGain 自动化
        /// 泳道：删轨同事务级联删除，撤销凭此还原，绝不留下指向已删边
        /// 的悬空泳道（ISS-MYA7PGBE-165754）。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        previous_send_gain_lanes: Vec<AutomationLane>,
    },
    /// 移动音轨在显示顺序里的位置（2026-11-07 夜半 UI 轨道交互修复线）。
    MoveTrack {
        /// 被移动的音轨身份。
        track_id: EntityId,
        /// 移动前在显示顺序里的位置（必须等于文档现值）。
        old_index: usize,
        /// 移动后在显示顺序里的位置（`0..显示轨数`）。
        new_index: usize,
    },
    /// 连接一条路由边。
    ConnectRouting {
        /// 被连接的路由边。
        edge: RoutingEdge,
    },
    /// 断开路由边（自带撤销载荷）。
    DisconnectRouting {
        /// 路由边身份。
        edge_id: EntityId,
        /// 断开前的完整边。
        previous_edge: RoutingEdge,
    },
    /// 把节点加入路由图。
    AddRoutingNode {
        /// 节点身份（音轨或总线）。
        node: EntityId,
    },
    /// 从路由图移除节点。
    RemoveRoutingNode {
        /// 节点身份。
        node: EntityId,
    },
    /// 设置路由边增益（保留 `Option` 语义：`None` 表示单位增益）。
    SetRoutingGain {
        /// 路由边身份。
        edge_id: EntityId,
        /// 修改前增益。
        old_gain_db: Option<f32>,
        /// 修改后增益。
        new_gain_db: Option<f32>,
    },
    /// 在设备链插槽插入设备。
    InsertDevice {
        /// 目标音轨。
        track_id: EntityId,
        /// 插槽下标（`0..=len`，等于 `len` 表示追加到链尾）。
        slot_index: usize,
        /// 被插入的设备。
        device: DeviceDefinition,
    },
    /// 移除设备（自带撤销载荷）。
    RemoveDevice {
        /// 目标音轨。
        track_id: EntityId,
        /// 插槽下标。
        slot_index: usize,
        /// 移除前的完整设备。
        previous_device: DeviceDefinition,
    },
    /// 在设备链内**原子移动**一台设备（效果链排序）。
    MoveDevice {
        /// 目标音轨。
        track_id: EntityId,
        /// 移动前下标。
        from_slot: usize,
        /// 移动后下标。
        to_slot: usize,
    },
    /// 设置参数值。
    SetParam {
        /// 参数寻址目标。
        target: AutomationTarget,
        /// 修改前数值。
        old_val: f32,
        /// 修改后数值。
        new_val: f32,
    },
    /// 整体替换一台设备的参数表（T-FIX-2020453）：给只存了参数子集的
    /// 设备补齐整组参数时用，旧表整份留作撤销载荷，逆操作逐字还原
    /// 子集形态。设备身份与槽位双重对账，链已漂移时响亮拒绝不改指。
    SetDeviceParams {
        /// 目标音轨。
        track_id: EntityId,
        /// 插槽下标。
        slot_index: usize,
        /// 设备身份（须与槽位现设备一致）。
        device_id: EntityId,
        /// 修改前完整参数表。
        old_params: Vec<ParameterValue>,
        /// 修改后完整参数表。
        new_params: Vec<ParameterValue>,
    },
    /// 设置音轨**静音**。
    SetTrackMute {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前静音。
        old_mute: bool,
        /// 修改后静音。
        new_mute: bool,
    },
    /// 设置**走带配置**（[`TransportConfig`] 的三个字段整体替换）。
    SetTransportConfig {
        /// 修改前的完整走带配置。
        old_config: TransportConfig,
        /// 修改后的完整走带配置。
        new_config: TransportConfig,
    },
    /// 设置**工程音频硬件配置**（顶层 `audio_config`，整体替换）。
    SetAudioConfig {
        /// 修改前的完整音频配置。
        old_config: ProjectAudioConfig,
        /// 修改后的完整音频配置。
        new_config: ProjectAudioConfig,
    },
    /// 设置**确定性随机种子**（顶层 `rng_seed`，`[MODEL-AST-005]`）。
    SetRngSeed {
        /// 修改前的种子。
        old_seed: u64,
        /// 修改后的种子。
        new_seed: u64,
    },
    /// 设置**速度**（顶层 `bpm`，`[MODEL-AST-002]`）。
    SetTempo {
        /// 修改前的速度（BPM）。
        old_bpm: f64,
        /// 修改后的速度（BPM）。
        new_bpm: f64,
    },
    /// 设置**作者署名**（顶层 `author`，`[MODEL-AST-002]`）。
    SetAuthor {
        /// 修改前的署名。
        old_author: String,
        /// 修改后的署名。
        new_author: String,
    },
    /// 设置**作品标题**（顶层 `title`，`[MODEL-AST-002]`）。
    SetTitle {
        /// 修改前的标题。
        old_title: String,
        /// 修改后的标题。
        new_title: String,
    },
    /// 设置**工程描述**（`metadata.description`，`[MODEL-AST-002]`）。
    SetDescription {
        /// 修改前的描述。
        old_description: String,
        /// 修改后的描述。
        new_description: String,
    },
    /// 设置**工程标签**（`metadata.tags`，`[MODEL-AST-002]`）。
    SetTags {
        /// 修改前的标签表。
        old_tags: Vec<String>,
        /// 修改后的标签表。
        new_tags: Vec<String>,
    },
    /// 整体替换**歌词时间轴**（顶层 `lyrics`，`Vec<LyricLine>`）。
    SetLyrics {
        /// 修改前的歌词时间轴（整表）。
        old_lines: Vec<crate::lyrics::LyricLine>,
        /// 修改后的歌词时间轴（整表）。
        new_lines: Vec<crate::lyrics::LyricLine>,
        /// `new_lines` 由 LRC 文本（墙钟秒）换算而来时的原文；tick 形态为
        /// `None`。提案合并 rebase 据此按合并时速度图重算 tick，保持歌词
        /// 绝对时间，而不是把提案时速度换算的 tick 冻结落下（T-83）。
        /// 旧存档无此字段 ⇒ `None`（按 tick 形态原样施加）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lrc_text: Option<String>,
    },
    /// 设置**工程拍号**（顶层 `time_signature`，`[MODEL-AST-002]`）。
    SetTimeSignature {
        /// 修改前的拍号（来自当前文档）。
        old_time_signature: TimeSignature,
        /// 修改后的拍号（由 [`TimeSignature::validate`] 判决）。
        new_time_signature: TimeSignature,
    },
    /// 在指定 tick 设置或删除速度映射点（`tick > 0`）。
    SetTempoPoint {
        /// 映射点所在的 tick（必须 > 0）。
        tick: u64,
        /// 修改前的速度（`None` 表示原先不存在该映射点）。
        old_bpm: Option<f64>,
        /// 修改后的速度（`None` 表示删除该映射点）。
        new_bpm: Option<f64>,
    },
    /// 在指定 tick 设置或删除拍号映射点（`tick > 0`）。
    SetTimeSignaturePoint {
        /// 映射点所在的 tick（必须 > 0）。
        tick: u64,
        /// 修改前的拍号（`None` 表示原先不存在该映射点）。
        old_time_signature: Option<TimeSignature>,
        /// 修改后的拍号（`None` 表示删除该映射点）。
        new_time_signature: Option<TimeSignature>,
    },
    /// 设置工程调号 [MODEL-AST-002]。
    SetKeySignature {
        /// 修改前的调号（来自当前文档）。
        old_key_signature: Option<KeySignature>,
        /// 修改后的调号（由 [`KeySignature::validate`] 判决）。
        new_key_signature: Option<KeySignature>,
    },
    /// 声明（或更新）一条**资产索引**（`[MODEL-AST-007]` / `[MUST-GATE-014]`）。
    SetAsset {
        /// 资产身份（内容寻址的 CAS 键，即 `assets` 映射的键）[MODEL-AST-007]。
        asset_hash: AssetHash,
        /// 声明**之前**该资产的索引项；`None` 表示**本工程尚未声明过**它（创建）。
        old_asset: Option<AssetMetadata>,
        /// 声明**之后**的索引项（含许可、原路径、字节数、介质种类）。
        new_asset: AssetMetadata,
    },
    /// 删除一条资产索引（自带撤销载荷）。与 [`Op::RemoveScene`] 同因补齐。
    RemoveAsset {
        /// 资产身份（内容寻址的 CAS 键）。
        asset_hash: AssetHash,
        /// 删除**之前**的索引项（撤销用）。
        previous_asset: AssetMetadata,
    },
    /// 设置音轨**色标**（[`TrackV3::color`]）。
    SetTrackColor {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的色标（`None` = 未设色；投影时回退品牌分支 `#2C3A63`）。
        old_color: Option<String>,
        /// 修改后的色标（`None` = 清除；回退品牌分支 `#2C3A63`）。
        new_color: Option<String>,
    },
    /// 设置音轨的**采样器绑定**（[`TrackV3::sampler`]，即"这条轨用哪一份采样器定义文件"）。
    SetTrackSampler {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的绑定（`None` = 该轨本来不用采样器）。
        old_sampler: Option<SamplerBinding>,
        /// 修改后的绑定（`None` = 解绑 = 回到"不用采样器"）。
        new_sampler: Option<SamplerBinding>,
    },
    /// 整表替换音轨的**逐件链组**（[`TrackV3::lane_chains`]，逐件处理线期 2）。
    SetTrackLaneChains {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的逐件链组（空表 = 该轨本来没有逐件链）。
        old_lane_chains: Vec<LaneChainDef>,
        /// 修改后的逐件链组（空表 = 清除）。
        new_lane_chains: Vec<LaneChainDef>,
    },
    /// 设置音轨的**预制状态**（[`TrackV3::preset`]，设计稿 §2.6）。
    SetTrackPreset {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的预制状态（`None` = 该轨本来不用预制）。
        old_preset: Option<TrackPresetState>,
        /// 修改后的预制状态（`None` = 清除 = 回到“不用预制”）。
        new_preset: Option<TrackPresetState>,
    },
    /// 设置音轨**名字**（[`TrackV3::name`]）。
    SetTrackName {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的名字。
        old_name: String,
        /// 修改后的名字。
        new_name: String,
    },
    /// 设置音轨**独奏**。
    SetTrackSolo {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前独奏。
        old_solo: bool,
        /// 修改后独奏。
        new_solo: bool,
    },
    /// 设置音轨**独奏安全**（[`TrackV3::solo_safe`]；T-FIX-2005645 / 审计 201 F2）。
    SetTrackSoloSafe {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前独奏安全。
        old_solo_safe: bool,
        /// 修改后独奏安全。
        new_solo_safe: bool,
    },
    /// 设置音轨的**显示父级**（`TrackV3::folder_id`，T-FIX-2005608）。
    SetTrackFolder {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的父级（`None` = 根轨）。
        old_folder: Option<EntityId>,
        /// 修改后的父级（`None` = 根轨）。
        new_folder: Option<EntityId>,
    },
    /// 设置音轨作为文件夹时的**折叠态**（`TrackV3::folder_collapsed`，T-FIX-2006437）。
    SetTrackCollapsed {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的折叠态（`None` 视作 `false`）。
        old_collapsed: bool,
        /// 修改后的折叠态。
        new_collapsed: bool,
    },
    /// 设置音轨**录音就绪**（arm，[`TrackV3::armed`]；T-FIX-2005076）。
    SetTrackArmed {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前待录（解出值）。
        old_armed: bool,
        /// 修改后待录。
        new_armed: bool,
    },
    /// 设置音轨**冻结**（[`TrackV3::frozen`]；T-FIX-2005087，冻结 S1）。
    SetTrackFrozen {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前冻结（解出值）。
        old_frozen: bool,
        /// 修改后冻结。
        new_frozen: bool,
    },
    /// 设置音轨**延时**（[`TrackV3::delay_samples`]，单位：采样）。
    SetTrackDelay {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前延时（采样；`None` 视作 0 的解出值）。
        old_delay_samples: i32,
        /// 修改后延时（采样，必须在
        new_delay_samples: i32,
    },
    /// Set per-track hardware input routing for multi-track recording.
    SetTrackInputRouting {
        /// Target track.
        track_id: EntityId,
        /// Previous routing (`None` = legacy full-device mix).
        old_input_channels: Option<crate::project::TrackInputRouting>,
        /// New routing (`None` = clear back to legacy full-device mix).
        new_input_channels: Option<crate::project::TrackInputRouting>,
    },
    /// 设置音轨**调律偏移**（[`TrackV3::tune_offset_cents`]）。
    SetTrackTune {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前调律偏移（音分；`None` 视作 0.0 的解出值）。
        old_tune_cents: f64,
        /// 修改后调律偏移（音分，必须有限且在
        new_tune_cents: f64,
    },
    /// 设置音轨 **MIDI Program Change 音色号**（[`TrackV3::midi_program`]）。
    SetTrackMidiProgram {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前音色号（`None` = 未记录）。
        old_program: Option<u8>,
        /// 修改后音色号（0..=127，`None` 清除）。
        new_program: Option<u8>,
    },
    /// 设置音轨**极性反转**（[`TrackV3::invert_polarity`]）。
    SetTrackPolarity {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前极性反转。
        old_invert: bool,
        /// 修改后极性反转。
        new_invert: bool,
    },
    /// 设置宏位置。
    SetMacro {
        /// 目标音轨。
        track_id: EntityId,
        /// 宏下标。
        macro_index: usize,
        /// 修改前位置 0.0..=1.0。
        old_val: f32,
        /// 修改后位置 0.0..=1.0。
        new_val: f32,
    },
    /// 整体替换宏的映射列表（宏映射的建立 / 改绑 / 删除都走这一个变体）。
    SetMacroMappings {
        /// 目标音轨。
        track_id: EntityId,
        /// 宏下标。
        macro_index: usize,
        /// 修改前的映射列表（必须与文档现值逐项相等）。
        old_mappings: Vec<crate::project::MacroMapping>,
        /// 修改后的映射列表（逐项过 [`MacroMapping::validate`]）。
        new_mappings: Vec<crate::project::MacroMapping>,
    },
    /// 整体替换音轨的宏参数列表（预设应用/撤销时使用，保证新建音轨也能落入预设宏）。
    SetTrackMacros {
        /// 目标音轨。
        track_id: EntityId,
        /// 修改前的宏列表（必须与文档现值逐项相等）。
        old_macros: Vec<crate::project::MacroParameter>,
        /// 修改后的宏列表（逐项校验值范围与映射目标）。
        new_macros: Vec<crate::project::MacroParameter>,
    },
    /// 新增或更新一个自动化点。
    SetAutomationPoint {
        /// 自动化泳道目标。
        target: AutomationTarget,
        /// 自动化点身份。
        point_id: EntityId,
        /// 修改前的点（`None` 表示该点原先不存在）。
        old_point: Option<AutomationPoint>,
        /// 修改后的点。
        new_point: AutomationPoint,
    },
    /// 删除自动化点（自带撤销载荷）。
    RemoveAutomationPoint {
        /// 自动化泳道目标。
        target: AutomationTarget,
        /// 自动化点身份。
        point_id: EntityId,
        /// 删除前的点。
        previous_point: AutomationPoint,
    },
    /// 新增或整体替换一条自动化泳道（含其采样点、读开关、写模式与取值域）。
    SetAutomationLane {
        /// 自动化泳道目标（同时是泳道的键与身份）。
        target: AutomationTarget,
        /// 修改前的泳道（`None` 表示原先没有这条泳道）。
        old_lane: Option<AutomationLane>,
        /// 修改后的泳道。
        new_lane: AutomationLane,
    },
    /// 删除一条自动化泳道（自带撤销载荷）。
    RemoveAutomationLane {
        /// 自动化泳道目标。
        target: AutomationTarget,
        /// 删除前的完整泳道。
        previous_lane: AutomationLane,
    },
    /// 新增、更新或清空一个曲式段落。
    SetSection {
        /// 段落身份。
        section_id: EntityId,
        /// 修改前的段落。
        old_section: Option<SectionV3>,
        /// 修改后的段落。
        new_section: SectionV3,
    },
    /// 删除曲式段落（自带撤销载荷）。
    RemoveSection {
        /// 段落身份。
        section_id: EntityId,
        /// 删除前的段落。
        previous_section: SectionV3,
    },
    /// 新增、更新或清空一个场景。
    SetScene {
        /// 场景身份。
        scene_id: EntityId,
        /// 修改前的场景。
        old_scene: Option<SceneV3>,
        /// 修改后的场景。
        new_scene: SceneV3,
    },
    /// 删除场景（自带撤销载荷）。与 [`Op::RemoveSection`] 同因补齐。
    RemoveScene {
        /// 场景身份。
        scene_id: EntityId,
        /// 删除前的场景。
        previous_scene: SceneV3,
    },
    /// 添加通用播放标记点。
    AddPlaybackMarker {
        /// 完整标记（自带身份 ⇒ 删除逆操作无需读文档）。
        marker: PlaybackMarker,
    },
    /// 删除通用播放标记点（自带撤销载荷）。
    DeletePlaybackMarker {
        /// 被删除的完整标记。
        marker: PlaybackMarker,
    },
    /// 重命名通用播放标记点（只改 `label`）。
    RenamePlaybackMarker {
        /// 目标标记身份。
        id: EntityId,
        /// 修改前的显示名。
        old_label: String,
        /// 修改后的显示名。
        new_label: String,
    },
    /// Replace the project's chord marker timeline.
    SetChords {
        /// Previous chord markers.
        old_chords: Vec<ChordMarker>,
        /// New chord markers (stored sorted by `(tick, id)`).
        new_chords: Vec<ChordMarker>,
    },
    /// Insert or update a general modulation route.
    SetModRoute {
        /// Target route identity (must match `new_route.id`).
        route_id: EntityId,
        /// Previous route definition (`None` when inserting).
        old_route: Option<ModRoute>,
        /// New route definition.
        new_route: ModRoute,
    },
    /// Remove a general modulation route.
    RemoveModRoute {
        /// Target route identity.
        route_id: EntityId,
        /// Previous route definition for exact undo.
        old_route: ModRoute,
    },
    /// 原子批处理：整体成功或整体不生效。
    Batch {
        /// 子操作（按顺序应用）。
        ops: Vec<Op>,
        /// 批次描述（用于界面显示与审计）。
        description: String,
    },
}

/// 判断两个 `f32` 是否**逐位**相同（避免 `NaN`/`-0.0` 带来的语义歧义）。
#[must_use]
fn same_f32(left: f32, right: f32) -> bool {
    left.to_bits() == right.to_bits()
}

/// 判断两个速度 `f64` 是否**逐位**相同（与 [`same_f32`] 同一条口径）。
#[must_use]
fn same_f64(left: f64, right: f64) -> bool {
    left.to_bits() == right.to_bits()
}

/// 把 `-0.0` 归一化为 `+0.0`：调律偏移里两者语义相同（`apply` 本就把 `0.0` 存为
#[must_use]
fn canonical_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

/// 判断两个**可选** `f64` 是否逐位相同（`SetTempoPoint` 用）。
#[must_use]
fn same_optional_f64(left: Option<f64>, right: Option<f64>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(a), Some(b)) => same_f64(a, b),
        _ => false,
    }
}

/// 判断两个**可选** `f32` 是否逐位相同（`SetClipGain` 的增益与
#[must_use]
fn same_optional_f32(left: Option<f32>, right: Option<f32>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(a), Some(b)) => same_f32(a, b),
        _ => false,
    }
}

/// 计算平移后的 tick；越出 `u64` 表示非法。
#[must_use]
fn shifted_tick(start_tick: u64, delta_tick: i64) -> Option<u64> {
    let shifted = i128::from(start_tick) + i128::from(delta_tick);
    if shifted < 0 || shifted > i128::from(u64::MAX) {
        None
    } else {
        u64::try_from(shifted).ok()
    }
}

/// 计算平移后的音高；越出 `0..=127` 表示非法。
#[must_use]
fn shifted_pitch(pitch: u8, delta_pitch: i8) -> Option<u8> {
    let shifted = i16::from(pitch) + i16::from(delta_pitch);
    if (0..=127).contains(&shifted) {
        u8::try_from(shifted).ok()
    } else {
        None
    }
}

/// 只读查询片段中的音符。
fn find_note<'a>(
    doc: &'a YebanProjectV1,
    clip_id: &EntityId,
    note_id: &EntityId,
) -> Result<Option<&'a MidiNote>, ModelError> {
    doc.note(clip_id, note_id).map(Some).or_else(|error| {
        if matches!(error, ModelError::NoteNotFound { .. }) {
            Ok(None)
        } else {
            Err(error)
        }
    })
}

/// 单条摆放的互斥守卫（T-FIX-2019247）：新增摆放、改时长这类会改动循环窗口的
/// 入口共用 [`YebanProjectV1::audio_transform_loop_conflict`]，命中即指名该摆放
/// 响亮拒绝，绝不静默交给渲染层跳过。
fn reject_transform_on_looping_placement(
    doc: &YebanProjectV1,
    placement: &ClipPlacement,
) -> Result<(), ModelError> {
    if let Some(placement) = doc.audio_transform_loop_conflict(placement) {
        return Err(ModelError::AudioClipTransformOnLoopingPlacement { placement });
    }
    Ok(())
}

/// 按片段寻址的互斥守卫（T-FIX-2017679 / T-FIX-2018104）：`SetClipAudioTransform`
/// 的正序守卫与 `SetClipAudioExtras` 的反序守卫共用。这两处的新变换要到 commit
/// 才落盘，判定时不能读片段现存的变换值：由调用方确认新变换非恒等后，这里只找
/// 该片段第一条会重复的循环摆放并指名拒绝。
fn reject_looping_placement_for_clip(
    doc: &YebanProjectV1,
    clip_id: EntityId,
) -> Result<(), ModelError> {
    for track in doc.tracks.values() {
        for placement in track.clips.values() {
            if placement.clip_id == clip_id && placement.loop_repeat().is_some() {
                return Err(ModelError::AudioClipTransformOnLoopingPlacement {
                    placement: placement.id,
                });
            }
        }
    }
    Ok(())
}

/// 这些操作不改音符/片段内容，也不新增可碰撞实体身份：校验可只覆盖受影响结构。
#[must_use]
pub fn ops_are_structural_safe(ops: &[Op]) -> bool {
    ops.iter().all(|op| match op {
        Op::Batch { ops, .. } => ops_are_structural_safe(ops),
        Op::SetTransportConfig { .. }
        | Op::SetClipPlacementLoop { .. }
        | Op::SetSection { .. }
        | Op::RemoveSection { .. }
        | Op::SetTrackFrozen { .. } => true,
        _ => false,
    })
}

/// DeviceParam 泳道绑定设备后，槽位设备被替换/删除时拒绝继续写入/删除旧泳道，
/// 避免新设备静默接管旧自动化数据。
/// 设备链插入/移除/移动后，让已绑定设备身份的 `DeviceParam` 泳道跟随设备到新槽位
/// （ISS-MY9U1MSO-FC6EF3）：按 `bound_device_id` 找设备当前下标并同步 target/map key。
fn rebind_device_param_lanes(track: &mut crate::project::TrackV3) {
    let existing = std::mem::take(&mut track.automation_lanes);
    for (target, mut lane) in existing {
        let yeban_model_target = match target {
            AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index,
            } => Some((track_id, slot_index, param_index)),
            _ => None,
        };
        if let Some((track_id, old_slot, param_index)) = yeban_model_target
            && let Some(bound) = lane.bound_device_id
            && let Some(new_slot) = track.devices.iter().position(|device| device.id == bound)
        {
            let new_target = AutomationTarget::DeviceParam {
                track_id,
                slot_index: new_slot,
                param_index,
            };
            if new_target != target && !track.automation_lanes.contains_key(&new_target) {
                lane.target = new_target;
                track.automation_lanes.insert(new_target, lane);
                continue;
            }
            let _ = old_slot;
        }
        track.automation_lanes.insert(target, lane);
    }
}

/// 设备链插入/移除/移动后，让宏映射跟随其目标设备到新槽位
/// （ISS-MYA8UXMO-0F3B8F、ISS-MXW3S1OM-3FF039）：宏映射只存
/// `DeviceParam` 的 `slot_index`、没有设备身份绑定（不像泳道的
/// `bound_device_id`），不重映射就会静默改指到换槽后的另一台设备，
/// `set_macro` 还报成功。`remap` 返回 `None` 表示目标设备已被移除，
/// 该映射随设备一并删除，绝不改指到顶替槽位的设备。跨轨映射
/// （目标 `track_id` 与宏所在轨不同）同样跟随，故遍历全工程。
fn remap_macro_device_slots(
    doc: &mut YebanProjectV1,
    track_id: EntityId,
    remap: impl Fn(usize) -> Option<usize>,
) {
    for track in doc.tracks.values_mut() {
        for macro_parameter in &mut track.macros {
            macro_parameter.mappings.retain_mut(|mapping| {
                let AutomationTarget::DeviceParam {
                    track_id: target_track,
                    slot_index,
                    ..
                } = &mut mapping.target
                else {
                    return true;
                };
                if *target_track != track_id {
                    return true;
                }
                match remap(*slot_index) {
                    Some(new_slot) => {
                        *slot_index = new_slot;
                        true
                    }
                    None => false,
                }
            });
        }
    }
}

fn reject_bound_device_drift(
    doc: &YebanProjectV1,
    target: &AutomationTarget,
) -> Result<(), ModelError> {
    let AutomationTarget::DeviceParam {
        track_id,
        slot_index,
        ..
    } = target
    else {
        return Ok(());
    };
    let Some(bound) = doc
        .automation_lane(target)
        .and_then(|lane| lane.bound_device_id)
    else {
        return Ok(());
    };
    let current = doc
        .tracks
        .get(track_id)
        .and_then(|track| track.devices.get(*slot_index))
        .map(|device| device.id);
    if current != Some(bound) {
        return Err(ModelError::AutomationTargetNotApplicable {
            detail: "DeviceParam lane is bound to a device that no longer occupies its slot",
        });
    }
    Ok(())
}

/// 命中冻结目标即返回 [`ModelError::FrozenTrack`] 的小帮手（precheck 与
/// check_frozen_target 共用，避免冻结守卫只覆盖后者而漏掉前置结构校验）。
fn reject_if_frozen(
    doc: &YebanProjectV1,
    track_id: EntityId,
    op: &'static str,
) -> Result<(), ModelError> {
    if doc.tracks.get(&track_id).is_some_and(TrackV3::is_frozen) {
        return Err(ModelError::FrozenTrack {
            track_id,
            op,
            detail: "frozen tracks only accept mix changes (mute/solo, volume/pan/send-gain parameters), rename/colour/folder/arm changes, MoveTrack/SetTrackDelay/SetTrackPolarity and SetTrackFrozen; unfreeze first to edit content",
        });
    }
    Ok(())
}

/// 路由边：任一端点冻结 ⇒ 拒绝。
fn reject_if_edge_touches_frozen_track(
    doc: &YebanProjectV1,
    source_node: EntityId,
    destination_node: EntityId,
    op: &'static str,
) -> Result<(), ModelError> {
    reject_if_frozen(doc, source_node, op)?;
    reject_if_frozen(doc, destination_node, op)
}

impl Op {
    /// 只读前置校验（含冻结守卫与 precondition）：不克隆也不改动工程。
    pub fn precheck(&self, doc: &YebanProjectV1) -> Result<(), ModelError> {
        if let Self::Batch { ops, .. } = self {
            return ops.iter().try_for_each(|op| op.precheck(doc));
        }
        self.check_frozen_target(doc)?;
        self.precondition(doc)
    }

    #[inline]
    fn reject_if(&self, mismatch: bool) -> Result<(), ModelError> {
        if mismatch {
            Err(ModelError::op_state_mismatch(self.name()))
        } else {
            Ok(())
        }
    }

    /// 合并判据使用的**音符多重集指纹**（绝对 tick 第一列；忽略音符身份）。
    fn clip_merge_note_signature(note: &MidiNote, absolute_start: u64) -> String {
        format!(
            "{absolute_start}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
            note.duration_ticks,
            note.pitch,
            note.velocity,
            note.channel,
            note.probability.map(f32::to_bits),
            note.ratchet,
            note.micro_timing_ticks,
            note.slide
                .map(|slide| (slide.duration_ticks, slide.target_pitch, slide.curve)),
            note.pitch_bend_curve,
            note.syllable,
            note.phonemes
        )
    }

    /// 一条摆放的 MIDI 音符指纹集合（按摆放内 tick 平移到绝对 tick）。
    fn clip_merge_signatures(
        doc: &YebanProjectV1,
        placement: &ClipPlacement,
    ) -> Result<Vec<String>, ModelError> {
        let clip = doc
            .clip_pool
            .get(&placement.clip_id)
            .ok_or(ModelError::clip_not_found(placement.clip_id))?;
        let ClipContent::Midi { notes } = &clip.content else {
            return Err(ModelError::clip_content_kind_mismatch(placement.clip_id));
        };
        let mut signatures = Vec::with_capacity(notes.len());
        for note in notes.values() {
            let absolute_start = placement.start_tick.checked_add(note.start_tick).ok_or(
                ModelError::merge_placements_invalid("note start tick overflows the timeline"),
            )?;
            signatures.push(Self::clip_merge_note_signature(note, absolute_start));
        }
        Ok(signatures)
    }

    /// 合并操作的地基：校验旧摆放的排列/内容，返回 `(合并起点, 合并时长)`。
    fn validate_merge_placements(
        doc: &YebanProjectV1,
        track_id: EntityId,
        old_placements: &[ClipPlacement],
    ) -> Result<(u64, u64), ModelError> {
        if old_placements.len() < 2 {
            return Err(ModelError::merge_placements_invalid(
                "merge needs at least two placements",
            ));
        }
        let track = doc.track(&track_id)?;
        let mut seen = std::collections::BTreeSet::new();
        for placement in old_placements {
            if !seen.insert(placement.id) {
                return Err(ModelError::merge_placements_invalid(
                    "duplicate placement id in merge payload",
                ));
            }
            let current = track
                .clips
                .get(&placement.id)
                .ok_or(ModelError::clip_placement_not_found(placement.id))?;
            if current != placement {
                return Err(ModelError::op_state_mismatch("MergeClipPlacements"));
            }
            placement.validate()?;
            if placement.loop_config != LoopConfig::default()
                || placement.muted
                || placement.solo
                || placement.fade_in_ticks.is_some()
                || placement.fade_out_ticks.is_some()
                || placement.offset_samples.is_some()
                || placement.source_start_samples.is_some()
            {
                return Err(ModelError::merge_placements_invalid(
                    "merge only accepts plain MIDI placements (no loop/mute/solo/fade/offset/source start)",
                ));
            }
            if !doc.clip_pool.contains_key(&placement.clip_id) {
                return Err(ModelError::clip_not_found(placement.clip_id));
            }
            let ClipContent::Midi { .. } = &doc.clip_pool[&placement.clip_id].content else {
                return Err(ModelError::clip_content_kind_mismatch(placement.clip_id));
            };
        }
        let merged_start = old_placements[0].start_tick;
        let mut cursor = merged_start;
        for (index, placement) in old_placements.iter().enumerate() {
            if placement.start_tick != cursor {
                return Err(ModelError::MergePlacementsInvalid {
                    detail: if index == 0 {
                        "old placements must be sorted by start tick"
                    } else if placement.start_tick < cursor {
                        "old placements overlap"
                    } else {
                        "old placements have a gap"
                    },
                });
            }
            cursor = cursor.checked_add(placement.duration_ticks).ok_or(
                ModelError::merge_placements_invalid("merged duration overflows tick space"),
            )?;
        }
        let merged_duration =
            cursor
                .checked_sub(merged_start)
                .ok_or(ModelError::merge_placements_invalid(
                    "merged duration underflows tick space",
                ))?;
        if merged_duration == 0 {
            return Err(ModelError::merge_placements_invalid(
                "merged duration is zero",
            ));
        }
        Ok((merged_start, merged_duration))
    }

    /// `Op` 的 JSON 变体名（与 `schemas/ops.schema.json` 的键一致）。
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::AddNote { .. } => "AddNote",
            Self::DeleteNote { .. } => "DeleteNote",
            Self::MoveNote { .. } => "MoveNote",
            Self::ShiftClipNotes { .. } => "ShiftClipNotes",
            Self::ModifyNoteVelocity { .. } => "ModifyNoteVelocity",
            Self::SetNoteTiming { .. } => "SetNoteTiming",
            Self::SetNoteExpression { .. } => "SetNoteExpression",
            Self::SetNotePitchShape { .. } => "SetNotePitchShape",
            Self::SetNotePitchBendPoint { .. } => "SetNotePitchBendPoint",
            Self::SetNoteDetune { .. } => "SetNoteDetune",
            Self::AddClip { .. } => "AddClip",
            Self::RemoveClip { .. } => "RemoveClip",
            Self::SetClipName { .. } => "SetClipName",
            Self::SetClipGain { .. } => "SetClipGain",
            Self::SetClipAudioTransform { .. } => "SetClipAudioTransform",
            Self::SetClipAudioExtras { .. } => "SetClipAudioExtras",
            Self::SetClipAsset { .. } => "SetClipAsset",
            Self::AddRoutingNode { .. } => "AddRoutingNode",
            Self::RemoveRoutingNode { .. } => "RemoveRoutingNode",
            Self::AddClipPlacement { .. } => "AddClipPlacement",
            Self::RemoveClipPlacement { .. } => "RemoveClipPlacement",
            Self::MergeClipPlacements { .. } => "MergeClipPlacements",
            Self::MoveClipPlacement { .. } => "MoveClipPlacement",
            Self::MoveClipPlacementToTrack { .. } => "MoveClipPlacementToTrack",
            Self::SetClipPlacementMuted { .. } => "SetClipPlacementMuted",
            Self::SetClipPlacementSolo { .. } => "SetClipPlacementSolo",
            Self::SetClipPlacementOffset { .. } => "SetClipPlacementOffset",
            Self::SetClipPlacementSourceStart { .. } => "SetClipPlacementSourceStart",
            Self::SetClipPlacementLoop { .. } => "SetClipPlacementLoop",
            Self::SetClipPlacementDuration { .. } => "SetClipPlacementDuration",
            Self::SetClipPlacementFade { .. } => "SetClipPlacementFade",
            Self::SetClipPlacementCue { .. } => "SetClipPlacementCue",
            Self::SetClipTakes { .. } => "SetClipTakes",
            Self::AddTrack { .. } => "AddTrack",
            Self::RemoveTrack { .. } => "RemoveTrack",
            Self::MoveTrack { .. } => "MoveTrack",
            Self::ConnectRouting { .. } => "ConnectRouting",
            Self::DisconnectRouting { .. } => "DisconnectRouting",
            Self::SetRoutingGain { .. } => "SetRoutingGain",
            Self::InsertDevice { .. } => "InsertDevice",
            Self::RemoveDevice { .. } => "RemoveDevice",
            Self::MoveDevice { .. } => "MoveDevice",
            Self::SetDeviceName { .. } => "SetDeviceName",
            Self::SetDeviceBypassed { .. } => "SetDeviceBypassed",
            Self::SetPluginBinding { .. } => "SetPluginBinding",
            Self::SetDeviceIrAsset { .. } => "SetDeviceIrAsset",
            Self::SetParam { .. } => "SetParam",
            Self::SetDeviceParams { .. } => "SetDeviceParams",
            Self::SetTrackMute { .. } => "SetTrackMute",
            Self::SetTrackName { .. } => "SetTrackName",
            Self::SetTrackColor { .. } => "SetTrackColor",
            Self::SetTrackSampler { .. } => "SetTrackSampler",
            Self::SetTrackLaneChains { .. } => "SetTrackLaneChains",
            Self::SetTrackPreset { .. } => "SetTrackPreset",
            Self::SetTransportConfig { .. } => "SetTransportConfig",
            Self::SetAudioConfig { .. } => "SetAudioConfig",
            Self::SetRngSeed { .. } => "SetRngSeed",
            Self::SetTempo { .. } => "SetTempo",
            Self::SetTempoPoint { .. } => "SetTempoPoint",
            Self::SetAuthor { .. } => "SetAuthor",
            Self::SetTitle { .. } => "SetTitle",
            Self::SetDescription { .. } => "SetDescription",
            Self::SetTags { .. } => "SetTags",
            Self::SetLyrics { .. } => "SetLyrics",
            Self::SetTimeSignature { .. } => "SetTimeSignature",
            Self::SetTimeSignaturePoint { .. } => "SetTimeSignaturePoint",
            Self::SetKeySignature { .. } => "SetKeySignature",
            Self::SetAsset { .. } => "SetAsset",
            Self::RemoveAsset { .. } => "RemoveAsset",
            Self::SetTrackSolo { .. } => "SetTrackSolo",
            Self::SetTrackSoloSafe { .. } => "SetTrackSoloSafe",
            Self::SetTrackFolder { .. } => "SetTrackFolder",
            Self::SetTrackCollapsed { .. } => "SetTrackCollapsed",
            Self::SetTrackArmed { .. } => "SetTrackArmed",
            Self::SetTrackFrozen { .. } => "SetTrackFrozen",
            Self::SetTrackDelay { .. } => "SetTrackDelay",
            Self::SetTrackInputRouting { .. } => "SetTrackInputRouting",
            Self::SetTrackTune { .. } => "SetTrackTune",
            Self::SetTrackMidiProgram { .. } => "SetTrackMidiProgram",
            Self::SetTrackPolarity { .. } => "SetTrackPolarity",
            Self::SetMacro { .. } => "SetMacro",
            Self::SetMacroMappings { .. } => "SetMacroMappings",
            Self::SetTrackMacros { .. } => "SetTrackMacros",
            Self::SetAutomationPoint { .. } => "SetAutomationPoint",
            Self::RemoveAutomationPoint { .. } => "RemoveAutomationPoint",
            Self::SetAutomationLane { .. } => "SetAutomationLane",
            Self::RemoveAutomationLane { .. } => "RemoveAutomationLane",
            Self::SetSection { .. } => "SetSection",
            Self::RemoveSection { .. } => "RemoveSection",
            Self::SetScene { .. } => "SetScene",
            Self::RemoveScene { .. } => "RemoveScene",
            Self::AddPlaybackMarker { .. } => "AddPlaybackMarker",
            Self::DeletePlaybackMarker { .. } => "DeletePlaybackMarker",
            Self::RenamePlaybackMarker { .. } => "RenamePlaybackMarker",
            Self::SetChords { .. } => "SetChords",
            Self::SetModRoute { .. } => "SetModRoute",
            Self::RemoveModRoute { .. } => "RemoveModRoute",
            Self::Batch { .. } => "Batch",
        }
    }

    /// 只读前置条件检查：本操作能否作用在 `doc` 上。
    pub fn precondition(&self, doc: &YebanProjectV1) -> Result<(), ModelError> {
        match self {
            Self::AddNote {
                track_id,
                clip_id,
                note,
            } => {
                doc.track(track_id)?;
                note.validate()?;
                if find_note(doc, clip_id, &note.id)?.is_some() {
                    return Err(ModelError::duplicate_entity_id(note.id));
                }
                Ok(())
            }
            Self::DeleteNote {
                track_id,
                clip_id,
                note_id,
                previous_note,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(current != previous_note)?;
                Ok(())
            }
            Self::MoveNote {
                track_id,
                clip_id,
                note_id,
                delta_tick,
                delta_pitch,
                from_start_tick,
                from_pitch,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                // 锚点在场时当前位置必须与锚点逐字一致：这既挡住对已
                // 移动音符的重复施加，也使逆操作的 precondition 成为
                // 「本 op 是否已应用」的可判定读数（T-FIX-2019976）。
                self.reject_if(
                    from_start_tick.is_some_and(|from| from != current.start_tick)
                        || from_pitch.is_some_and(|from| from != current.pitch),
                )?;
                self.reject_if(shifted_tick(current.start_tick, *delta_tick).is_none())?;
                if let Some(next_start) = shifted_tick(current.start_tick, *delta_tick)
                    && next_start > crate::project::MAX_TIMELINE_TICK
                {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "note.start_tick",
                        value: next_start,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                if shifted_pitch(current.pitch, *delta_pitch).is_none() {
                    return Err(ModelError::PitchOutOfRange {
                        value: u16::from(current.pitch),
                    });
                }
                Ok(())
            }
            Self::ShiftClipNotes {
                track_id,
                clip_id,
                delta_tick,
                delta_pitch,
                from_min_start_tick,
                from_min_pitch,
            } => {
                doc.track(track_id)?;
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let notes = clip
                    .content
                    .notes()
                    .ok_or(ModelError::clip_content_kind_mismatch(*clip_id))?;
                // 锚点 = 平移前最小 start/pitch；整片段平移后最小值同量
                // 移动，故锚点使「是否已应用」可判定（同 MoveNote 口径）。
                self.reject_if(
                    from_min_start_tick.is_some_and(|from| {
                        notes.values().map(|note| note.start_tick).min() != Some(from)
                    }) || from_min_pitch.is_some_and(|from| {
                        notes.values().map(|note| note.pitch).min() != Some(from)
                    }),
                )?;
                for note in notes.values() {
                    match shifted_tick(note.start_tick, *delta_tick) {
                        None => return Err(ModelError::op_state_mismatch(self.name())),
                        Some(next) if next > crate::project::MAX_TIMELINE_TICK => {
                            return Err(ModelError::TimelineTickOutOfRange {
                                field: "note.start_tick",
                                value: next,
                                max: crate::project::MAX_TIMELINE_TICK,
                            });
                        }
                        Some(_) => {}
                    }
                    let next_pitch = i16::from(note.pitch) + *delta_pitch;
                    if !(0..=127).contains(&next_pitch) {
                        return Err(ModelError::PitchOutOfRange {
                            value: u16::from(note.pitch),
                        });
                    }
                }
                Ok(())
            }
            Self::ModifyNoteVelocity {
                track_id,
                clip_id,
                note_id,
                old_vel,
                new_vel,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(current.velocity != *old_vel)?;
                if *new_vel > crate::music::MIDI_VELOCITY_MAX {
                    return Err(ModelError::VelocityOutOfRange {
                        value: u16::from(*new_vel),
                    });
                }
                Ok(())
            }
            Self::SetNoteTiming {
                track_id,
                clip_id,
                note_id,
                old_start_tick,
                old_duration_ticks,
                new_duration_ticks,
                ..
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(
                    current.start_tick != *old_start_tick
                        || current.duration_ticks != *old_duration_ticks,
                )?;
                if *new_duration_ticks == 0 {
                    return Err(ModelError::ZeroDuration);
                }
                if *new_duration_ticks > crate::project::MAX_TIMELINE_TICK {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "placement.duration_ticks",
                        value: *new_duration_ticks,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                let next_end = current.start_tick.saturating_add(*new_duration_ticks);
                if next_end > crate::project::MAX_TIMELINE_TICK {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "placement.end_tick",
                        value: next_end,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                Ok(())
            }
            Self::SetNoteExpression {
                track_id,
                clip_id,
                note_id,
                old_probability,
                old_ratchet,
                old_micro_timing_ticks,
                new_probability,
                new_ratchet,
                new_micro_timing_ticks,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(
                    !same_optional_f32(*old_probability, current.probability)
                        || *old_ratchet != current.ratchet
                        || *old_micro_timing_ticks != current.micro_timing_ticks,
                )?;
                if let Some(probability) = new_probability
                    && (!probability.is_finite()
                        || !(crate::music::PROBABILITY_MIN..=crate::music::PROBABILITY_MAX)
                            .contains(probability))
                {
                    return Err(ModelError::probability_out_of_range(*probability));
                }
                if let Some(ratchet) = new_ratchet
                    && !(crate::music::RATCHET_MIN..=crate::music::RATCHET_MAX).contains(ratchet)
                {
                    return Err(ModelError::RatchetOutOfRange { value: *ratchet });
                }
                if let Some(micro_timing) = new_micro_timing_ticks
                    && !(-crate::music::MICRO_TIMING_MAX_ABS..=crate::music::MICRO_TIMING_MAX_ABS)
                        .contains(micro_timing)
                {
                    return Err(ModelError::MicroTimingOutOfRange {
                        value: i32::from(*micro_timing),
                    });
                }
                Ok(())
            }
            Self::SetNotePitchShape {
                track_id,
                clip_id,
                note_id,
                old_bend,
                old_slide,
                new_bend,
                new_slide,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(
                    *old_bend != current.pitch_bend_curve || *old_slide != current.slide,
                )?;
                if let Some(slide) = new_slide {
                    slide.validate()?;
                }
                crate::music::validate_pitch_bend_curve(new_bend)?;
                Ok(())
            }
            Self::SetNotePitchBendPoint {
                track_id,
                clip_id,
                note_id,
                tick,
                old_cents,
                new_cents,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(old_cents.is_none() && new_cents.is_none())?;
                let actual = current
                    .pitch_bend_curve
                    .iter()
                    .find_map(|&(t, cents)| (t == *tick).then_some(cents));
                self.reject_if(actual != *old_cents)?;
                if let Some(cents) = new_cents
                    && !(-crate::music::PITCH_BEND_CENTS_MAX_ABS
                        ..=crate::music::PITCH_BEND_CENTS_MAX_ABS)
                        .contains(cents)
                {
                    return Err(ModelError::pitch_bend_out_of_range(
                        i32::from(*cents),
                        *tick,
                    ));
                }
                Ok(())
            }
            Self::SetNoteDetune {
                track_id,
                clip_id,
                note_id,
                old_detune_cents,
                new_detune_cents,
            } => {
                doc.track(track_id)?;
                let current = doc.note(clip_id, note_id)?;
                self.reject_if(*old_detune_cents != current.detune_cents)?;
                if let Some(cents) = new_detune_cents
                    && (!cents.is_finite()
                        || !(-crate::music::NOTE_DETUNE_CENTS_MAX_ABS
                            ..=crate::music::NOTE_DETUNE_CENTS_MAX_ABS)
                            .contains(cents))
                {
                    return Err(ModelError::NoteDetuneOutOfRange {
                        value: f64::from(*cents),
                    });
                }
                Ok(())
            }
            Self::AddClipPlacement {
                track_id,
                placement,
            } => {
                let track = doc.track(track_id)?;
                placement.validate()?;
                if !doc.clip_pool.contains_key(&placement.clip_id) {
                    return Err(ModelError::clip_not_found(placement.clip_id));
                }
                if track.clips.contains_key(&placement.id) {
                    return Err(ModelError::duplicate_entity_id(placement.id));
                }
                // 已带非恒等变换的片段再插一条会重复的循环摆放，渲染三路会整段
                // 静默跳过；在此与正/反序守卫同一口径响亮拒绝。
                reject_transform_on_looping_placement(doc, placement)?;
                Ok(())
            }
            Self::RemoveClipPlacement {
                track_id,
                placement_id,
                previous_placement,
                previous_cue,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current != previous_placement)?;
                // cue 载荷必须与活文档一致：漏报 cue 的删除会让撤销丢 cue，
                // 响亮拒绝而不是静默清理（T-FIX-2020435）。
                self.reject_if(doc.placement_cues.get(placement_id) != previous_cue.as_ref())?;
                if doc.take_groups.contains_key(placement_id) {
                    return Err(ModelError::TakeGroupBlocksRemoval {
                        placement: *placement_id,
                    });
                }
                Ok(())
            }
            Self::MergeClipPlacements {
                track_id,
                old_placements,
                new_placement,
                new_clip,
                previous_cues,
            } => {
                let (merged_start, merged_duration) =
                    Self::validate_merge_placements(doc, *track_id, old_placements)?;
                let live_cues: BTreeMap<EntityId, PlacementCue> = old_placements
                    .iter()
                    .filter_map(|placement| {
                        doc.placement_cues
                            .get(&placement.id)
                            .map(|cue| (placement.id, cue.clone()))
                    })
                    .collect();
                self.reject_if(live_cues != *previous_cues)?;
                new_placement.validate()?;
                new_clip.content.validate()?;
                let track = doc.track(track_id)?;
                if new_placement.clip_id != new_clip.id {
                    return Err(ModelError::merge_placements_invalid(
                        "new placement clip_id must equal new_clip id",
                    ));
                }
                if new_placement.id == new_clip.id {
                    return Err(ModelError::merge_placements_invalid(
                        "new placement id and new clip id must differ",
                    ));
                }
                if track.clips.contains_key(&new_placement.id) {
                    return Err(ModelError::duplicate_entity_id(new_placement.id));
                }
                if doc.clip_pool.contains_key(&new_clip.id) {
                    return Err(ModelError::duplicate_entity_id(new_clip.id));
                }
                if new_placement.start_tick != merged_start
                    || new_placement.duration_ticks != merged_duration
                {
                    return Err(ModelError::merge_placements_invalid(
                        "new placement span must equal the old duration sum",
                    ));
                }
                if new_placement.loop_config != LoopConfig::default()
                    || new_placement.muted
                    || new_placement.solo
                    || new_placement.fade_in_ticks.is_some()
                    || new_placement.fade_out_ticks.is_some()
                    || new_placement.offset_samples.is_some()
                    || new_placement.source_start_samples.is_some()
                {
                    return Err(ModelError::merge_placements_invalid(
                        "new placement must be a plain MIDI placement",
                    ));
                }
                let ClipContent::Midi { notes } = &new_clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(new_clip.id));
                };
                let mut expected = Vec::new();
                for placement in old_placements {
                    expected.extend(Self::clip_merge_signatures(doc, placement)?);
                }
                let mut actual = Vec::with_capacity(notes.len());
                for note in notes.values() {
                    let absolute_start = merged_start.checked_add(note.start_tick).ok_or(
                        ModelError::merge_placements_invalid(
                            "merged note start tick overflows the timeline",
                        ),
                    )?;
                    actual.push(Self::clip_merge_note_signature(note, absolute_start));
                }
                expected.sort_unstable();
                actual.sort_unstable();
                if expected != actual {
                    return Err(ModelError::merge_placements_invalid(
                        "new clip note multiset does not match the old placements",
                    ));
                }
                Ok(())
            }
            Self::SetClipPlacementDuration {
                track_id,
                placement_id,
                old_duration_ticks,
                new_duration_ticks,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.duration_ticks != *old_duration_ticks)?;
                if *new_duration_ticks == 0 {
                    return Err(ModelError::ZeroDuration);
                }
                if *new_duration_ticks > crate::project::MAX_TIMELINE_TICK {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "placement.duration_ticks",
                        value: *new_duration_ticks,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                let next_end = current.start_tick.saturating_add(*new_duration_ticks);
                if next_end > crate::project::MAX_TIMELINE_TICK {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "placement.end_tick",
                        value: next_end,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                let fade_in = current.fade_in_ticks.unwrap_or(0);
                let fade_out = current.fade_out_ticks.unwrap_or(0);
                if fade_in > *new_duration_ticks
                    || fade_out > *new_duration_ticks
                    || fade_in.saturating_add(fade_out) > *new_duration_ticks
                {
                    return Err(ModelError::ClipFadeOutOfRange {
                        fade_in_ticks: fade_in,
                        fade_out_ticks: fade_out,
                        duration_ticks: *new_duration_ticks,
                    });
                }
                // 加长摆放会让原本不重复的循环窗口开始重复；带非恒等变换时同样
                // 落入渲染静默跳过，按同一守卫在改动前拒绝。
                let mut prospective = *current;
                prospective.duration_ticks = *new_duration_ticks;
                prospective.validate()?;
                reject_transform_on_looping_placement(doc, &prospective)?;
                Ok(())
            }
            Self::SetClipPlacementFade {
                track_id,
                placement_id,
                old_fade_in_ticks,
                old_fade_out_ticks,
                new_fade_in_ticks,
                new_fade_out_ticks,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(
                    current.fade_in_ticks != *old_fade_in_ticks
                        || current.fade_out_ticks != *old_fade_out_ticks,
                )?;
                let fade_in = new_fade_in_ticks.unwrap_or(0);
                let fade_out = new_fade_out_ticks.unwrap_or(0);
                if *new_fade_in_ticks == Some(0) || *new_fade_out_ticks == Some(0) {
                    return Err(ModelError::ClipFadeOutOfRange {
                        fade_in_ticks: fade_in,
                        fade_out_ticks: fade_out,
                        duration_ticks: current.duration_ticks,
                    });
                }
                if fade_in > current.duration_ticks
                    || fade_out > current.duration_ticks
                    || fade_in.saturating_add(fade_out) > current.duration_ticks
                {
                    return Err(ModelError::ClipFadeOutOfRange {
                        fade_in_ticks: fade_in,
                        fade_out_ticks: fade_out,
                        duration_ticks: current.duration_ticks,
                    });
                }
                Ok(())
            }
            Self::SetClipPlacementCue {
                track_id,
                placement_id,
                old_cue,
                new_cue,
            } => {
                let track = doc.track(track_id)?;
                let _placement = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                if let Some(cue) = new_cue {
                    cue.validate()?;
                }
                self.reject_if(doc.placement_cues.get(placement_id) != old_cue.as_ref())?;
                Ok(())
            }
            Self::SetClipTakes {
                track_id,
                placement_id,
                old_clip_id,
                new_clip_id,
                old_group,
                new_group,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.clip_id != *old_clip_id)?;
                let current_group = doc.take_groups.get(placement_id);
                self.reject_if(current_group != old_group.as_ref())?;
                if !doc.clip_pool.contains_key(new_clip_id) {
                    return Err(ModelError::clip_not_found(*new_clip_id));
                }
                if let Some(group) = new_group {
                    if group.id != *placement_id {
                        return Err(ModelError::entity_key_mismatch(*placement_id, group.id));
                    }
                    group.validate_shape(&doc.clip_pool, current)?;
                    if group.active_clip() != Some(*new_clip_id) {
                        return Err(ModelError::TakeGroupActiveMismatch {
                            placement: *placement_id,
                            placement_clip: *new_clip_id,
                            take_clip: group.active_clip().unwrap_or(*new_clip_id),
                        });
                    }
                }
                Ok(())
            }
            Self::SetClipPlacementMuted {
                track_id,
                placement_id,
                old_muted,
                ..
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.muted != *old_muted)?;
                Ok(())
            }
            Self::SetClipPlacementSolo {
                track_id,
                placement_id,
                old_solo,
                ..
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.solo != *old_solo)?;
                Ok(())
            }
            Self::SetClipPlacementOffset {
                track_id,
                placement_id,
                old_offset_samples,
                new_offset_samples,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.offset_samples.unwrap_or(0) != *old_offset_samples)?;
                if !(-crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES
                    ..=crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES)
                    .contains(new_offset_samples)
                {
                    return Err(ModelError::ClipOffsetOutOfRange {
                        value: *new_offset_samples,
                    });
                }
                Ok(())
            }
            Self::SetClipPlacementSourceStart {
                track_id,
                placement_id,
                old_source_start_samples,
                new_source_start_samples: _,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.source_start_samples != *old_source_start_samples)?;
                let entry = doc
                    .clip_pool
                    .get(&current.clip_id)
                    .ok_or(ModelError::clip_not_found(current.clip_id))?;
                if !matches!(entry.content, crate::project::ClipContent::Audio { .. }) {
                    return Err(ModelError::clip_content_kind_mismatch(current.clip_id));
                }
                Ok(())
            }
            Self::SetClipPlacementLoop {
                track_id,
                placement_id,
                old_loop_config,
                new_loop_config,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.loop_config != *old_loop_config)?;
                new_loop_config.validate()?;
                // 反序守卫（T-FIX-2017679，审计 484 N-04）：片段已带非恒等变换
                // （拉伸/移调/反转）时再开出会重复的循环，渲染三路会整段静默
                // 跳过。须与 SetClipAudioTransform 的正序守卫对称响亮拒绝；
                // 关循环、或终点不小于时值（无重复计划）的窗口不受影响。
                let mut prospective = *current;
                prospective.loop_config = *new_loop_config;
                prospective.validate()?;
                reject_transform_on_looping_placement(doc, &prospective)?;
                Ok(())
            }
            Self::MoveClipPlacement {
                track_id,
                placement_id,
                old_start_tick,
                new_start_tick,
            } => {
                let track = doc.track(track_id)?;
                let current = track
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.start_tick != *old_start_tick)?;
                if *new_start_tick > crate::project::MAX_TIMELINE_TICK {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "placement.start_tick",
                        value: *new_start_tick,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                let next_end = new_start_tick.saturating_add(current.duration_ticks);
                if next_end > crate::project::MAX_TIMELINE_TICK {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "placement.end_tick",
                        value: next_end,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                Ok(())
            }
            Self::MoveClipPlacementToTrack {
                from_track,
                to_track,
                placement_id,
                old_start_tick,
                new_start_tick,
            } => {
                if from_track == to_track {
                    return Err(ModelError::op_state_mismatch(self.name()));
                }
                let from = doc.track(from_track)?;
                let current = from
                    .clips
                    .get(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                self.reject_if(current.start_tick != *old_start_tick)?;
                if *new_start_tick > crate::project::MAX_TIMELINE_TICK {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "placement.start_tick",
                        value: *new_start_tick,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                let next_end = new_start_tick.saturating_add(current.duration_ticks);
                if next_end > crate::project::MAX_TIMELINE_TICK {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "placement.end_tick",
                        value: next_end,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                doc.track(to_track)?;
                Ok(())
            }
            Self::AddTrack { track, index } => {
                validate_display_name("track.name", &track.name)?;
                track.validate()?;
                if doc.tracks.contains_key(&track.id) {
                    return Err(ModelError::duplicate_entity_id(track.id));
                }
                // 主总线全工程唯一（T-FIX-2016758）：第二条 kind=Master 的轨既不接主总线也不接
                // 任何节点，新建时会被静默丢线且显示名仍是「主总线」，故在 op 层（GUI 与 MCP 同一入口）
                // 响亮拒绝，并点明已存在的那一条。
                if track.kind == TrackKind::Master
                    && let Some(existing) = doc.existing_master_bus_track_id()
                {
                    return Err(ModelError::master_bus_already_present(existing));
                }
                if let Some(target_index) = index {
                    self.reject_if(track.id == doc.master_bus_track_id && !track.id.is_nil())?;
                    self.reject_if(*target_index > doc.display_track_ids().len())?;
                }
                if let Some(path) = doc.folder_cycle_path_with_track(track) {
                    return Err(ModelError::FolderCycle { path });
                }
                Ok(())
            }
            Self::RemoveTrack {
                track_id,
                previous_track,
                previous_index,
                previous_child_track_ids,
                previous_cues,
                previous_send_gain_lanes,
                ..
            } => {
                if *track_id == doc.master_bus_track_id && !track_id.is_nil() {
                    return Err(ModelError::op_state_mismatch(self.name()));
                }
                let current = doc.track(track_id)?;
                self.reject_if(current != previous_track)?;
                // 删除音轨会连带移除 incident 边并级联清理存活轨上的 SendGain
                // 泳道/宏映射；若任一端点或承载映射的音轨已冻结，必须像显式
                // DisconnectRouting 一样响亮拒绝，不能静默改动冻结轨状态。
                let incident_edges: Vec<_> = doc
                    .routing_graph
                    .edges
                    .values()
                    .filter(|edge| {
                        edge.source_node == *track_id || edge.destination_node == *track_id
                    })
                    .copied()
                    .collect();
                for edge in &incident_edges {
                    reject_if_edge_touches_frozen_track(
                        doc,
                        edge.source_node,
                        edge.destination_node,
                        self.name(),
                    )?;
                }
                for (macro_track_id, macro_track) in &doc.tracks {
                    if !macro_track.is_frozen() {
                        continue;
                    }
                    let touches_incident = macro_track.macros.iter().any(|macro_parameter| {
                        macro_parameter.mappings.iter().any(|mapping| {
                            matches!(
                                mapping.target,
                                AutomationTarget::SendGain { edge_id, .. }
                                    if incident_edges.iter().any(|edge| edge.id == edge_id)
                            )
                        })
                    });
                    if touches_incident {
                        reject_if_frozen(doc, *macro_track_id, self.name())?;
                    }
                }
                // T-FIX-2017657：子轨清单必须与活文档一致，漏报子轨的载荷
                // 响亮拒绝，绝不让删除留下悬空 folder_id 或撤销漏还原。
                let mut claimed = previous_child_track_ids.clone();
                claimed.sort();
                self.reject_if(claimed != doc.child_track_ids(track_id))?;
                self.reject_if(doc.placement_cues_on_track(track_id) != *previous_cues)?;
                // ISS-MYA7PGBE-165754：载荷不得漏报会被删轨悬空的存活轨
                // SendGain 泳道，也不得伪造泳道。边已先行断开的同批构造
                // （如预听草稿替换先 DisconnectRouting 再 RemoveTrack）
                // 允许载荷携带边已不在图中的泳道，但泳道本身必须与活
                // 文档逐字一致且挂在存活轨上。
                {
                    let orphaned = doc.send_gain_lanes_orphaned_by_track_removal(track_id);
                    self.reject_if(
                        orphaned
                            .iter()
                            .any(|lane| !previous_send_gain_lanes.contains(lane)),
                    )?;
                    let mut seen_targets = std::collections::BTreeSet::new();
                    for lane in previous_send_gain_lanes {
                        self.reject_if(!seen_targets.insert(lane.target))?;
                        let AutomationTarget::SendGain {
                            track_id: lane_track,
                            edge_id,
                        } = lane.target
                        else {
                            return Err(ModelError::op_state_mismatch(self.name()));
                        };
                        self.reject_if(lane_track == *track_id)?;
                        let live_lane = doc
                            .tracks
                            .get(&lane_track)
                            .and_then(|track| track.automation_lanes.get(&lane.target));
                        self.reject_if(live_lane != Some(lane))?;
                        if let Some(edge) = doc.routing_graph.edges.get(&edge_id) {
                            self.reject_if(
                                edge.source_node != *track_id && edge.destination_node != *track_id,
                            )?;
                        }
                    }
                }
                if let Some(expected_index) = previous_index {
                    let current_index =
                        doc.display_track_ids().iter().position(|id| id == track_id);
                    self.reject_if(current_index != Some(*expected_index))?;
                }
                if let Some(placement) = current
                    .clips
                    .keys()
                    .find(|placement_id| doc.take_groups.contains_key(*placement_id))
                {
                    return Err(ModelError::TakeGroupBlocksRemoval {
                        placement: *placement,
                    });
                }
                Ok(())
            }
            Self::MoveTrack {
                track_id,
                old_index,
                new_index,
            } => {
                self.reject_if(*track_id == doc.master_bus_track_id && !track_id.is_nil())?;
                doc.track(track_id)?;
                let order = doc.display_track_ids();
                let current = order
                    .iter()
                    .position(|id| id == track_id)
                    .ok_or(ModelError::track_not_found(*track_id))?;
                self.reject_if(current != *old_index)?;
                self.reject_if(*new_index >= order.len())?;
                if *new_index == *old_index {
                    return Err(ModelError::op_state_mismatch(self.name()));
                }
                Ok(())
            }
            Self::AddClip { clip } => {
                validate_display_name("clip.name", &clip.name)?;
                clip.content.validate()?;
                if doc.clip_pool.contains_key(&clip.id) {
                    return Err(ModelError::duplicate_entity_id(clip.id));
                }
                Ok(())
            }
            Self::SetClipName {
                clip_id,
                old_name,
                new_name,
            } => {
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                validate_display_name("clip.name", new_name)?;
                self.reject_if(clip.name != *old_name)?;
                Ok(())
            }
            Self::SetClipGain {
                clip_id,
                old_gain_db,
                new_gain_db,
            } => {
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let ClipContent::Audio { gain_db, .. } = &clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                self.reject_if(!same_f32(*gain_db, *old_gain_db))?;
                if !new_gain_db.is_finite() {
                    return Err(ModelError::non_finite(
                        "clip.audio.gain_db",
                        f64::from(*new_gain_db),
                    ));
                }
                if !(crate::project::CLIP_GAIN_MIN_DB..=crate::project::CLIP_GAIN_MAX_DB)
                    .contains(new_gain_db)
                {
                    return Err(ModelError::GainOutOfRange {
                        value: *new_gain_db,
                    });
                }
                Ok(())
            }
            Self::SetClipAudioTransform {
                clip_id,
                old_stretch_ratio,
                old_pitch_shift_cents,
                new_stretch_ratio,
                new_pitch_shift_cents,
            } => {
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let ClipContent::Audio {
                    stretch_ratio,
                    pitch_shift_cents,
                    ..
                } = &clip.content
                else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                self.reject_if(
                    !same_f32(*stretch_ratio, *old_stretch_ratio)
                        || !same_f32(*pitch_shift_cents, *old_pitch_shift_cents),
                )?;
                crate::AudioClipTransform {
                    stretch_ratio: *new_stretch_ratio,
                    pitch_shift_cents: *new_pitch_shift_cents,
                    reverse: false,
                }
                .validate()?;
                let new_transform = crate::AudioClipTransform {
                    stretch_ratio: *new_stretch_ratio,
                    pitch_shift_cents: *new_pitch_shift_cents,
                    reverse: false,
                };
                if !new_transform.is_identity() {
                    reject_looping_placement_for_clip(doc, *clip_id)?;
                }
                Ok(())
            }
            Self::SetClipAudioExtras {
                clip_id,
                old_reverse,
                old_pan,
                old_send_db,
                new_reverse,
                new_pan,
                new_send_db,
            } => {
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let ClipContent::Audio {
                    reverse,
                    pan,
                    send_db,
                    ..
                } = &clip.content
                else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                self.reject_if(
                    *reverse != *old_reverse
                        || !same_f32(*pan, *old_pan)
                        || !same_f32(*send_db, *old_send_db),
                )?;
                if !new_pan.is_finite() || new_pan.abs() > 1.0 {
                    return Err(ModelError::non_finite(
                        "clip.audio.pan",
                        f64::from(*new_pan),
                    ));
                }
                if !new_send_db.is_finite() || *new_send_db > 24.0 {
                    return Err(ModelError::non_finite(
                        "clip.audio.send_db",
                        f64::from(*new_send_db),
                    ));
                }
                // 反序守卫（T-FIX-2017679，审计 484 N-04）：已有循环摆放时把
                // 反转打开，同样会落入渲染三路整段静默跳过。只拦「关→开」
                // 这一跳变：关反转、只改声像/送量、以及旧文档已存的
                // 循环+反转状态的逃生路径都不受影响。
                if !old_reverse && *new_reverse {
                    reject_looping_placement_for_clip(doc, *clip_id)?;
                }
                Ok(())
            }
            Self::SetClipAsset {
                clip_id,
                old_asset,
                new_asset,
            } => {
                let clip = doc
                    .clip_pool
                    .get(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let ClipContent::Audio { asset, .. } = &clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                self.reject_if(asset != old_asset)?;
                self.reject_if(!doc.assets.contains_key(new_asset))?;
                Ok(())
            }
            Self::RemoveClip { clip_id, .. } => {
                if !doc.clip_pool.contains_key(clip_id) {
                    return Err(ModelError::clip_not_found(*clip_id));
                }
                let placement_count = doc
                    .tracks
                    .values()
                    .flat_map(|track| track.clips.values())
                    .filter(|placement| placement.clip_id == *clip_id)
                    .count();
                if placement_count > 0 {
                    return Err(ModelError::ClipInUse {
                        clip_id: *clip_id,
                        placement_count,
                    });
                }
                Ok(())
            }
            Self::AddRoutingNode { node } => {
                if doc.routing_graph.nodes.contains(node) {
                    return Err(ModelError::duplicate_entity_id(*node));
                }
                Ok(())
            }
            Self::RemoveRoutingNode { node } => {
                // ISS-MXTCYEEA-F6BE37: never remove the master bus routing node.
                if *node == doc.master_bus_track_id && !node.is_nil() {
                    return Err(ModelError::op_state_mismatch(self.name()));
                }
                if !doc.routing_graph.nodes.contains(node) {
                    return Err(ModelError::routing_node_not_found(*node));
                }
                let edge_count = doc
                    .routing_graph
                    .edges
                    .values()
                    .filter(|edge| edge.source_node == *node || edge.destination_node == *node)
                    .count();
                if edge_count > 0 {
                    return Err(ModelError::RoutingNodeInUse {
                        node: *node,
                        edge_count,
                    });
                }
                Ok(())
            }
            Self::ConnectRouting { edge } => {
                edge.validate()?;
                for endpoint in [edge.source_node, edge.destination_node] {
                    if !doc.routing_graph.nodes.contains(&endpoint) {
                        return Err(ModelError::routing_node_not_found(endpoint));
                    }
                }
                if edge.kind == crate::project::RoutingKind::Sidechain
                    && !doc.master_bus_track_id.is_nil()
                    && edge.destination_node == doc.master_bus_track_id
                {
                    // 按身份拒（目的轨缺失/种类漂移时种类矩阵判不了）。
                    return Err(ModelError::SidechainDestinationIsMaster {
                        master: edge.destination_node,
                    });
                }
                // 幻影端点与端点种类矩阵：与文档校验共用一处定义
                // （`RoutingEdge::validate_endpoints`，T-FIX-2020130）。
                edge.validate_endpoints(&doc.tracks)?;
                if doc.routing_graph.edges.contains_key(&edge.id) {
                    return Err(ModelError::duplicate_entity_id(edge.id));
                }
                if let Some(existing) = doc.routing_graph.find_edge(
                    edge.source_node,
                    edge.destination_node,
                    edge.kind,
                    edge.source_lane,
                    edge.dest_lane,
                ) {
                    return Err(ModelError::RoutingEdgeDuplicate {
                        edge: edge.id,
                        existing_edge: existing.id,
                    });
                }
                if edge.kind == crate::project::RoutingKind::Sidechain {
                    // 目的组口径（裁决 4581 B3）：节点级边以目的节点为组；
                    // lane 边以目的轨 lane_chains 中含 dest_lane 的组为组，
                    // 无组命中时以该 lane 键本身为组。不同组互不冲突
                    // （鼓预置同轨多组 lane 侧链依赖此口径），同组第二条
                    // 只会静默不求值（首边胜出），响亮拒绝。
                    #[derive(PartialEq)]
                    enum DestGroup {
                        Node,
                        LaneGroup(usize),
                        LaneKey(u8),
                    }
                    let dest_group = |dest_lane: Option<u8>| match dest_lane {
                        None => DestGroup::Node,
                        Some(key) => doc
                            .tracks
                            .get(&edge.destination_node)
                            .and_then(|track| {
                                track
                                    .lane_chains
                                    .iter()
                                    .position(|chain| chain.keys.contains(&key))
                            })
                            .map_or(DestGroup::LaneKey(key), DestGroup::LaneGroup),
                    };
                    let group = dest_group(edge.dest_lane);
                    if let Some(existing) = doc.routing_graph.edges.values().find(|existing| {
                        existing.kind == crate::project::RoutingKind::Sidechain
                            && existing.destination_node == edge.destination_node
                            && dest_group(existing.dest_lane) == group
                    }) {
                        return Err(ModelError::SidechainDestinationAlreadyKeyed {
                            destination: edge.destination_node,
                            existing_edge: existing.id,
                            dest_lane: edge.dest_lane,
                        });
                    }
                }
                if edge.kind != crate::project::RoutingKind::Sidechain
                    && doc
                        .routing_graph
                        .has_audio_path(edge.destination_node, edge.source_node)
                {
                    let mut probe = doc.routing_graph.clone();
                    probe.edges.insert(edge.id, *edge);
                    probe.validate_acyclic()?;
                }
                Ok(())
            }
            Self::DisconnectRouting {
                edge_id,
                previous_edge,
            } => {
                let current = doc
                    .routing_graph
                    .edges
                    .get(edge_id)
                    .ok_or(ModelError::RoutingEdgeNotFound { id: *edge_id })?;
                self.reject_if(current != previous_edge)?;
                Ok(())
            }
            Self::SetRoutingGain {
                edge_id,
                old_gain_db,
                new_gain_db,
            } => {
                let current = doc
                    .routing_graph
                    .edges
                    .get(edge_id)
                    .ok_or(ModelError::RoutingEdgeNotFound { id: *edge_id })?;
                self.reject_if(!same_optional_f32(current.gain_db, *old_gain_db))?;
                if let Some(gain_db) = new_gain_db {
                    if !gain_db.is_finite() {
                        return Err(ModelError::non_finite(
                            "routing.edge.gain_db",
                            f64::from(*gain_db),
                        ));
                    }
                    if !(crate::automation::NOMINAL_GAIN_MIN_DB
                        ..=crate::automation::NOMINAL_GAIN_MAX_DB)
                        .contains(gain_db)
                    {
                        return Err(ModelError::GainOutOfRange { value: *gain_db });
                    }
                }
                Ok(())
            }
            Self::SetDeviceBypassed {
                track_id,
                device_id,
                old_bypassed,
                ..
            } => {
                let track = doc.track(track_id)?;
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                self.reject_if(track.devices[index].bypassed != *old_bypassed)?;
                Ok(())
            }
            Self::SetDeviceName {
                track_id,
                device_id,
                old_name,
                new_name,
            } => {
                validate_display_name("device.name", new_name)?;
                let track = doc.track(track_id)?;
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                self.reject_if(track.devices[index].name != *old_name)?;
                Ok(())
            }
            Self::SetPluginBinding {
                track_id,
                device_id,
                old_binding,
                new_binding,
            } => {
                let track = doc.track(track_id)?;
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                let device = &track.devices[index];
                self.reject_if(device.plugin != *old_binding)?;
                if new_binding.is_some() {
                    let mut candidate = device.clone();
                    candidate.plugin = new_binding.clone();
                    candidate.validate()?;
                }
                Ok(())
            }
            Self::InsertDevice {
                track_id,
                slot_index,
                device,
            } => {
                validate_display_name("device.name", &device.name)?;
                let track = doc.track(track_id)?;
                if *slot_index > track.devices.len() {
                    return Err(ModelError::device_slot_out_of_range(
                        *slot_index,
                        track.devices.len(),
                    ));
                }
                device.validate()?;
                if track
                    .devices
                    .iter()
                    .any(|existing| existing.id == device.id)
                {
                    return Err(ModelError::duplicate_entity_id(device.id));
                }
                Ok(())
            }
            Self::RemoveDevice {
                track_id,
                slot_index,
                previous_device,
            } => {
                let track = doc.track(track_id)?;
                let current =
                    track
                        .devices
                        .get(*slot_index)
                        .ok_or(ModelError::device_slot_out_of_range(
                            *slot_index,
                            track.devices.len(),
                        ))?;
                self.reject_if(current != previous_device)?;
                Ok(())
            }
            Self::MoveDevice {
                track_id,
                from_slot,
                to_slot,
            } => {
                let track = doc.track(track_id)?;
                let len = track.devices.len();
                for index in [*from_slot, *to_slot] {
                    if index >= len {
                        return Err(ModelError::device_slot_out_of_range(index, len));
                    }
                }
                Ok(())
            }
            Self::SetParam {
                target,
                old_val,
                new_val,
            } => {
                let current = read_param(doc, *target)?;
                self.reject_if(!same_f32(current, *old_val))?;
                validate_param_value(*target, *new_val)
            }
            Self::SetDeviceParams {
                track_id,
                slot_index,
                device_id,
                old_params,
                new_params,
            } => {
                let track = doc.track(track_id)?;
                let device =
                    track
                        .devices
                        .get(*slot_index)
                        .ok_or(ModelError::device_slot_out_of_range(
                            *slot_index,
                            track.devices.len(),
                        ))?;
                self.reject_if(device.id != *device_id || device.params != *old_params)?;
                if let Some(param) = new_params.iter().find(|param| !param.value.is_finite()) {
                    return Err(ModelError::non_finite(
                        "param.value",
                        f64::from(param.value),
                    ));
                }
                Ok(())
            }
            Self::SetTrackColor {
                track_id,
                old_color,
                ..
            } => {
                self.reject_if(doc.track(track_id)?.color != *old_color)?;
                Ok(())
            }
            Self::SetTrackSampler {
                track_id,
                old_sampler,
                ..
            } => {
                self.reject_if(doc.track(track_id)?.sampler != *old_sampler)?;
                Ok(())
            }
            Self::SetTrackLaneChains {
                track_id,
                old_lane_chains,
                new_lane_chains,
            } => {
                validate_lane_chains(new_lane_chains)?;
                self.reject_if(doc.track(track_id)?.lane_chains != *old_lane_chains)?;
                Ok(())
            }
            Self::SetTrackPreset {
                track_id,
                old_preset,
                ..
            } => {
                self.reject_if(doc.track(track_id)?.preset.as_deref() != old_preset.as_ref())?;
                Ok(())
            }
            Self::SetTrackName {
                track_id,
                old_name,
                new_name,
            } => {
                validate_display_name("track.name", new_name)?;
                self.reject_if(doc.track(track_id)?.name != *old_name)?;
                Ok(())
            }
            Self::SetTrackMute {
                track_id, old_mute, ..
            } => {
                self.reject_if(doc.track(track_id)?.mute != *old_mute)?;
                Ok(())
            }
            Self::SetTrackSolo {
                track_id, old_solo, ..
            } => {
                self.reject_if(doc.track(track_id)?.solo != *old_solo)?;
                Ok(())
            }
            Self::SetTrackFolder {
                track_id,
                old_folder,
                new_folder,
            } => {
                self.reject_if(doc.track(track_id)?.folder_id != *old_folder)?;
                if let Some(parent) = new_folder {
                    if *parent == *track_id {
                        return Err(ModelError::FolderCycle {
                            path: vec![*track_id, *parent, *track_id],
                        });
                    }
                    // 父级种类拒绝与工程校验共用一处定义（T-FIX-2020131）。
                    doc.validate_folder_parent(*parent)?;
                    let mut cursor = Some(*parent);
                    for _ in 0..doc.tracks.len() {
                        let Some(id) = cursor else { break };
                        if id == *track_id {
                            return Err(ModelError::FolderCycle {
                                path: vec![*track_id, *parent, *track_id],
                            });
                        }
                        cursor = doc.tracks.get(&id).and_then(|track| track.folder_id);
                    }
                }
                Ok(())
            }
            Self::SetTrackCollapsed {
                track_id,
                old_collapsed,
                ..
            } => {
                if doc.track(track_id)?.folder_collapsed.unwrap_or(false) != *old_collapsed {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTrackSoloSafe {
                track_id,
                old_solo_safe,
                ..
            } => {
                self.reject_if(doc.track(track_id)?.solo_safe != *old_solo_safe)?;
                Ok(())
            }
            Self::SetTrackArmed {
                track_id,
                old_armed,
                ..
            } => {
                let track = doc.track(track_id)?;
                self.reject_if(track.is_armed() != *old_armed)?;
                self.reject_if(track.kind != TrackKind::Audio)?;
                Ok(())
            }
            Self::SetTrackFrozen {
                track_id,
                old_frozen,
                ..
            } => {
                self.reject_if(doc.track(track_id)?.is_frozen() != *old_frozen)?;
                Ok(())
            }
            Self::SetTrackDelay {
                track_id,
                old_delay_samples,
                new_delay_samples,
            } => {
                self.reject_if(
                    doc.track(track_id)?.delay_samples.unwrap_or(0) != *old_delay_samples,
                )?;
                if !(-crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES
                    ..=crate::music::PHASE_ALIGN_MAX_ABS_SAMPLES)
                    .contains(new_delay_samples)
                {
                    return Err(ModelError::TrackDelayOutOfRange {
                        value: *new_delay_samples,
                    });
                }
                Ok(())
            }
            Self::SetTrackInputRouting {
                track_id,
                old_input_channels,
                ..
            } => {
                self.reject_if(doc.track(track_id)?.input_channels != *old_input_channels)?;
                Ok(())
            }
            Self::SetTrackTune {
                track_id,
                old_tune_cents,
                new_tune_cents,
            } => {
                self.reject_if(!same_f64(
                    canonical_zero(doc.track(track_id)?.tune_offset_cents.unwrap_or(0.0)),
                    canonical_zero(*old_tune_cents),
                ))?;
                let normalized_new = canonical_zero(*new_tune_cents);
                if !normalized_new.is_finite()
                    || !(-crate::music::TRACK_TUNE_MAX_ABS_CENTS
                        ..=crate::music::TRACK_TUNE_MAX_ABS_CENTS)
                        .contains(&normalized_new)
                {
                    return Err(ModelError::TrackTuneOutOfRange {
                        value: normalized_new,
                    });
                }
                Ok(())
            }
            Self::SetTrackMidiProgram {
                track_id,
                old_program,
                new_program,
            } => {
                self.reject_if(doc.track(track_id)?.midi_program != *old_program)?;
                if let Some(program) = new_program
                    && *program > 127
                {
                    return Err(ModelError::MidiProgramOutOfRange { value: *program });
                }
                Ok(())
            }
            Self::SetTrackPolarity {
                track_id,
                old_invert,
                ..
            } => {
                self.reject_if(
                    doc.track(track_id)?.invert_polarity.unwrap_or(false) != *old_invert,
                )?;
                Ok(())
            }
            Self::SetTransportConfig {
                old_config,
                new_config,
            } => {
                new_config.validate()?;
                self.reject_if(doc.transport != *old_config)?;
                Ok(())
            }
            Self::SetAudioConfig { old_config, .. } => {
                if doc.audio_config != *old_config {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetRngSeed { old_seed, .. } => {
                if doc.rng_seed != *old_seed {
                    return Err(ModelError::OpStateMismatch { op: self.name() });
                }
                Ok(())
            }
            Self::SetTempo { old_bpm, new_bpm } => {
                if !new_bpm.is_finite() || !(MIN_BPM..=MAX_BPM).contains(new_bpm) {
                    return Err(ModelError::bpm_out_of_range(*new_bpm));
                }
                self.reject_if(!same_f64(doc.bpm, *old_bpm))?;
                Ok(())
            }
            Self::SetTempoPoint {
                tick,
                old_bpm,
                new_bpm,
            } => {
                if *tick == 0 {
                    return Err(ModelError::TempoMapZeroTick { tick: 0 });
                }
                if *tick > crate::project::MAX_TIMELINE_TICK {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "tempo_map.tick",
                        value: *tick,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                self.reject_if(old_bpm.is_none() && new_bpm.is_none())?;
                let current = doc.tempo_map.get(tick).copied();
                self.reject_if(!same_optional_f64(current, *old_bpm))?;
                if let Some(new_bpm) = new_bpm {
                    if !new_bpm.is_finite() {
                        return Err(ModelError::non_finite("tempo_map.bpm", *new_bpm));
                    }
                    if !(MIN_BPM..=MAX_BPM).contains(new_bpm) {
                        return Err(ModelError::bpm_out_of_range(*new_bpm));
                    }
                }
                Ok(())
            }
            Self::RemoveAsset {
                asset_hash,
                previous_asset,
            } => {
                let current = some_or_return!(
                    doc.assets.get(asset_hash),
                    Err(ModelError::op_state_mismatch(self.name()))
                );
                self.reject_if(current != previous_asset)?;
                Ok(())
            }
            Self::SetAsset {
                asset_hash,
                old_asset,
                new_asset,
            } => {
                self.reject_if(new_asset.hash != *asset_hash)?;
                self.reject_if(doc.assets.get(asset_hash) != old_asset.as_ref())?;
                Ok(())
            }
            Self::SetAuthor {
                old_author,
                new_author,
            } => {
                validate_no_control_chars("author", new_author)?;
                self.reject_if(doc.author != *old_author)?;
                Ok(())
            }
            Self::SetTitle {
                old_title,
                new_title,
            } => {
                validate_no_control_chars("title", new_title)?;
                self.reject_if(doc.title != *old_title)?;
                Ok(())
            }
            Self::SetDescription {
                old_description,
                new_description: _,
            } => {
                self.reject_if(doc.metadata.description != *old_description)?;
                Ok(())
            }
            Self::SetTags {
                old_tags,
                new_tags: _,
            } => {
                self.reject_if(doc.metadata.tags != *old_tags)?;
                Ok(())
            }
            Self::SetLyrics {
                old_lines,
                new_lines,
                lrc_text,
            } => {
                crate::lyrics::validate_lyrics(new_lines)?;
                // LRC 形态的 tick 必须与当前文档速度图换算一致：提案在
                // 主线改速后未经 rebase 重算就施加 ⇒ 响亮拒绝，绝不静默
                // 把歌词落到错误绝对时间（T-83）。
                if let Some(text) = lrc_text {
                    let resolved = crate::lyrics::parse_lrc(
                        text,
                        &doc.tempo(),
                        doc.audio_config.sample_rate.hz(),
                    )
                    .map_err(|_| ModelError::OpStateMismatch { op: self.name() })?;
                    self.reject_if(resolved != *new_lines)?;
                }
                self.reject_if(doc.lyrics != *old_lines)?;
                Ok(())
            }
            Self::SetTimeSignature {
                old_time_signature,
                new_time_signature,
            } => {
                new_time_signature.validate()?;
                self.reject_if(doc.time_signature != *old_time_signature)?;
                Ok(())
            }
            Self::SetTimeSignaturePoint {
                tick,
                old_time_signature,
                new_time_signature,
            } => {
                if *tick == 0 {
                    return Err(ModelError::TempoMapZeroTick { tick: 0 });
                }
                if *tick > crate::project::MAX_TIMELINE_TICK {
                    return Err(ModelError::TimelineTickOutOfRange {
                        field: "time_signature_map.tick",
                        value: *tick,
                        max: crate::project::MAX_TIMELINE_TICK,
                    });
                }
                self.reject_if(old_time_signature.is_none() && new_time_signature.is_none())?;
                let current = doc.time_signature_map.get(tick).copied();
                self.reject_if(current != *old_time_signature)?;
                if let Some(new_ts) = new_time_signature {
                    new_ts.validate()?;
                }
                Ok(())
            }
            Self::SetKeySignature {
                old_key_signature,
                new_key_signature,
            } => {
                if let Some(ks) = new_key_signature {
                    ks.validate()?;
                }
                self.reject_if(doc.key_signature != *old_key_signature)?;
                Ok(())
            }
            Self::SetMacro {
                track_id,
                macro_index,
                old_val,
                new_val,
            } => {
                let current = read_macro(doc, track_id, *macro_index)?;
                self.reject_if(!same_f32(current, *old_val))?;
                validate_macro_value(*new_val)
            }
            Self::SetMacroMappings {
                track_id,
                macro_index,
                old_mappings,
                new_mappings,
            } => {
                let current = read_macro_parameter(doc, track_id, *macro_index)?;
                self.reject_if(current.mappings != *old_mappings)?;
                for mapping in new_mappings {
                    mapping.validate()?;
                    mapping.target.validate_against(doc)?;
                }
                Ok(())
            }
            Self::SetTrackMacros {
                track_id,
                old_macros,
                new_macros,
            } => {
                let track = doc.track(track_id)?;
                self.reject_if(track.macros != *old_macros)?;
                for mp in new_macros {
                    mp.validate()?;
                    for mapping in &mp.mappings {
                        mapping.target.validate_against(doc)?;
                    }
                }
                Ok(())
            }
            Self::SetAutomationPoint {
                target,
                point_id,
                old_point,
                new_point,
            } => {
                self.reject_if(new_point.id != *point_id)?;
                target.validate_against(doc)?;
                reject_bound_device_drift(doc, target)?;
                new_point.validate()?;
                let current = read_automation_point(doc, target, point_id)?;
                self.reject_if(current != old_point.as_ref())?;
                if old_point.is_none() && entity_id_exists_in_project(doc, *point_id) {
                    return Err(ModelError::duplicate_entity_id(*point_id));
                }
                Ok(())
            }
            Self::RemoveAutomationPoint {
                target,
                point_id,
                previous_point,
            } => {
                target.validate_against(doc)?;
                reject_bound_device_drift(doc, target)?;
                let current = read_automation_point(doc, target, point_id)?
                    .ok_or(ModelError::AutomationPointNotFound { id: *point_id })?;
                self.reject_if(current != previous_point)?;
                Ok(())
            }
            Self::SetAutomationLane {
                target,
                old_lane,
                new_lane,
            } => {
                self.reject_if(new_lane.target != *target)?;
                self.reject_if(old_lane.as_ref().is_some_and(|lane| lane.target != *target))?;
                // ISS-MY7IVQZO-4D95B5: validate full target (track/device slot/param/send edge), not just track existence.
                target.validate_against(doc)?;
                new_lane.validate()?;
                // 全默认（隐式形状）泳道是合法的显式创建结果
                // (ISS-MYAMCODH-E7C43E)，不再拒绝；前置条件按
                // `lane_precondition_view` 归一化比较。
                self.reject_if(
                    lane_precondition_view(doc.automation_lane(target))
                        != lane_precondition_view(old_lane.as_ref()),
                )?;
                Ok(())
            }
            Self::RemoveAutomationLane {
                target,
                previous_lane,
            } => {
                self.reject_if(previous_lane.target != *target)?;
                doc.track(&target.track_id())?;
                self.reject_if(
                    lane_precondition_view(doc.automation_lane(target))
                        != lane_precondition_view(Some(previous_lane)),
                )?;
                Ok(())
            }
            Self::SetSection {
                section_id,
                old_section,
                new_section,
            } => {
                validate_display_name("section.name", &new_section.name)?;
                self.reject_if(new_section.id != *section_id)?;
                new_section.validate()?;
                self.reject_if(doc.sections.get(section_id) != old_section.as_ref())?;
                if let Some(existing) = doc.sections.values().find(|existing| {
                    existing.id != *section_id
                        && existing.start_tick < new_section.end_tick
                        && new_section.start_tick < existing.end_tick
                }) {
                    return Err(ModelError::SectionOverlap {
                        section: new_section.id,
                        existing: existing.id,
                    });
                }
                Ok(())
            }
            Self::RemoveSection {
                section_id,
                previous_section,
            } => {
                let current = doc
                    .sections
                    .get(section_id)
                    .ok_or(ModelError::SectionNotFound { id: *section_id })?;
                self.reject_if(current != previous_section)?;
                Ok(())
            }
            Self::SetScene {
                scene_id,
                old_scene,
                new_scene,
            } => {
                validate_display_name("scene.name", &new_scene.name)?;
                self.reject_if(new_scene.id != *scene_id)?;
                new_scene.validate()?;
                self.reject_if(doc.scenes.get(scene_id) != old_scene.as_ref())?;
                Ok(())
            }
            Self::RemoveScene {
                scene_id,
                previous_scene,
            } => {
                let current = doc
                    .scenes
                    .get(scene_id)
                    .ok_or(ModelError::SceneNotFound { id: *scene_id })?;
                self.reject_if(current != previous_scene)?;
                Ok(())
            }
            Self::AddPlaybackMarker { marker } => {
                self.reject_if(doc.markers.iter().any(|m| m.id == marker.id))?;
                if doc.markers.iter().any(|m| m.tick == marker.tick) {
                    return Err(ModelError::PlaybackMarkerTickOccupied { tick: marker.tick });
                }
                validate_marker_label(doc, &marker.label, None)?;
                Ok(())
            }
            Self::DeletePlaybackMarker { marker } => {
                let current = some_or_return!(
                    doc.markers.iter().find(|m| m.id == marker.id),
                    Err(ModelError::op_state_mismatch(self.name()))
                );
                self.reject_if(current.tick != marker.tick || current.label != marker.label)?;
                Ok(())
            }
            Self::RenamePlaybackMarker {
                id,
                old_label,
                new_label,
            } => {
                let current = some_or_return!(
                    doc.markers.iter().find(|m| m.id == *id),
                    Err(ModelError::op_state_mismatch(self.name()))
                );
                self.reject_if(current.label != *old_label)?;
                validate_marker_label(doc, new_label, Some(*id))?;
                Ok(())
            }
            Self::SetChords {
                old_chords,
                new_chords,
            } => {
                self.reject_if(doc.chords != *old_chords)?;
                for chord in new_chords {
                    if chord.symbol.trim().is_empty() {
                        return Err(ModelError::InvalidDisplayName {
                            field: "chords.symbol",
                        });
                    }
                }
                Ok(())
            }
            Self::SetModRoute {
                route_id,
                old_route,
                new_route,
            } => {
                if new_route.id != *route_id {
                    return Err(ModelError::InvalidDisplayName {
                        field: "mod_route.id",
                    });
                }
                if !new_route.depth.is_finite() {
                    return Err(ModelError::non_finite(
                        "mod_route.depth",
                        f64::from(new_route.depth),
                    ));
                }
                match &new_route.source {
                    ModSource::Lfo { rate_hz, phase, .. } => {
                        if !rate_hz.is_finite() || *rate_hz <= 0.0 {
                            return Err(ModelError::non_finite(
                                "mod_route.source.rate_hz",
                                f64::from(*rate_hz),
                            ));
                        }
                        if !phase.is_finite() {
                            return Err(ModelError::non_finite(
                                "mod_route.source.phase",
                                f64::from(*phase),
                            ));
                        }
                    }
                    ModSource::RandomSnh { rate_hz, .. } => {
                        if !rate_hz.is_finite() || *rate_hz <= 0.0 {
                            return Err(ModelError::non_finite(
                                "mod_route.source.rate_hz",
                                f64::from(*rate_hz),
                            ));
                        }
                    }
                    ModSource::EnvFollower {
                        attack_ms,
                        release_ms,
                        ..
                    } => {
                        if !attack_ms.is_finite() || *attack_ms < 0.0 {
                            return Err(ModelError::non_finite(
                                "mod_route.source.attack_ms",
                                f64::from(*attack_ms),
                            ));
                        }
                        if !release_ms.is_finite() || *release_ms < 0.0 {
                            return Err(ModelError::non_finite(
                                "mod_route.source.release_ms",
                                f64::from(*release_ms),
                            ));
                        }
                    }
                }
                let current = doc.mod_routes.iter().find(|r| r.id == *route_id);
                self.reject_if(current != old_route.as_ref())?;
                Ok(())
            }
            Self::RemoveModRoute {
                route_id,
                old_route,
            } => {
                let current = some_or_return!(
                    doc.mod_routes.iter().find(|r| r.id == *route_id),
                    Err(ModelError::op_state_mismatch(self.name()))
                );
                self.reject_if(current != old_route)?;
                Ok(())
            }
            Self::SetDeviceIrAsset { new_ir_asset, .. } => {
                // IR 引用支持：64 位小写 SHA-256 资产哈希、内置 `ir:<slug>`、或外置 `.wav/.aif/.aiff` 路径（禁止 NUL 与 `..` 越界）；None = 回退合成 IR。
                if let Some(spec) = new_ir_asset {
                    let is_builtin = spec.strip_prefix("ir:").is_some_and(|slug| {
                        !slug.is_empty()
                            && slug
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    });
                    let is_ir_file_path = !spec.is_empty()
                        && !spec.contains('\0')
                        && !std::path::Path::new(spec)
                            .components()
                            .any(|c| matches!(c, std::path::Component::ParentDir))
                        && std::path::Path::new(spec)
                            .extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|ext| {
                                ext.eq_ignore_ascii_case("wav")
                                    || ext.eq_ignore_ascii_case("aif")
                                    || ext.eq_ignore_ascii_case("aiff")
                            });
                    if !is_builtin && !is_ir_file_path {
                        AssetHash::parse(spec.clone())?;
                    }
                }
                Ok(())
            }
            Self::Batch { .. } => Ok(()),
        }
    }

    /// 冻结守卫（T-FIX-2005088，冻结 S2）：改动已冻结轨**声音内容**的操作一律响亮拒绝。
    fn check_frozen_target(&self, doc: &YebanProjectV1) -> Result<(), ModelError> {
        /// 片段池条目：任一引用它的摆放落在冻结轨上 ⇒ 拒绝（内容是共享的）。
        fn reject_if_clip_on_frozen_track(
            doc: &YebanProjectV1,
            clip_id: EntityId,
            op: &'static str,
        ) -> Result<(), ModelError> {
            for (track_id, track) in &doc.tracks {
                if track.is_frozen()
                    && track
                        .clips
                        .values()
                        .any(|placement| placement.clip_id == clip_id)
                {
                    return Err(ModelError::FrozenTrack {
                        track_id: *track_id,
                        op,
                        detail: "the clip is placed on a frozen track; unfreeze that track first",
                    });
                }
            }
            Ok(())
        }
        match self {
            Self::AddNote {
                track_id, clip_id, ..
            }
            | Self::DeleteNote {
                track_id, clip_id, ..
            }
            | Self::MoveNote {
                track_id, clip_id, ..
            }
            | Self::ShiftClipNotes {
                track_id, clip_id, ..
            }
            | Self::ModifyNoteVelocity {
                track_id, clip_id, ..
            }
            | Self::SetNoteTiming {
                track_id, clip_id, ..
            }
            | Self::SetNoteExpression {
                track_id, clip_id, ..
            }
            | Self::SetNotePitchShape {
                track_id, clip_id, ..
            }
            | Self::SetNotePitchBendPoint {
                track_id, clip_id, ..
            }
            | Self::SetNoteDetune {
                track_id, clip_id, ..
            } => {
                reject_if_frozen(doc, *track_id, self.name())?;
                reject_if_clip_on_frozen_track(doc, *clip_id, self.name())
            }
            Self::AddClipPlacement { track_id, .. }
            | Self::RemoveClipPlacement { track_id, .. }
            | Self::MergeClipPlacements { track_id, .. }
            | Self::MoveClipPlacement { track_id, .. }
            | Self::SetClipPlacementDuration { track_id, .. }
            | Self::SetClipPlacementMuted { track_id, .. }
            | Self::SetClipPlacementSolo { track_id, .. }
            | Self::SetClipPlacementOffset { track_id, .. }
            | Self::SetClipPlacementSourceStart { track_id, .. }
            | Self::SetClipPlacementLoop { track_id, .. }
            | Self::SetClipPlacementFade { track_id, .. }
            | Self::SetClipPlacementCue { track_id, .. }
            | Self::SetClipTakes { track_id, .. }
            | Self::SetDeviceBypassed { track_id, .. }
            | Self::SetPluginBinding { track_id, .. }
            | Self::SetDeviceIrAsset { track_id, .. }
            | Self::SetDeviceName { track_id, .. }
            | Self::InsertDevice { track_id, .. }
            | Self::RemoveDevice { track_id, .. }
            | Self::MoveDevice { track_id, .. }
            | Self::SetDeviceParams { track_id, .. }
            | Self::SetTrackSampler { track_id, .. }
            | Self::SetTrackLaneChains { track_id, .. }
            | Self::SetTrackPreset { track_id, .. }
            | Self::SetTrackTune { track_id, .. }
            | Self::SetTrackMidiProgram { track_id, .. }
            | Self::SetMacro { track_id, .. }
            | Self::SetMacroMappings { track_id, .. }
            | Self::SetTrackMacros { track_id, .. }
            | Self::RemoveTrack { track_id, .. } => reject_if_frozen(doc, *track_id, self.name()),
            Self::MoveClipPlacementToTrack {
                from_track,
                to_track,
                ..
            } => {
                reject_if_frozen(doc, *from_track, self.name())?;
                reject_if_frozen(doc, *to_track, self.name())
            }
            Self::RemoveClip { clip_id, .. }
            | Self::SetClipName { clip_id, .. }
            | Self::SetClipGain { clip_id, .. }
            | Self::SetClipAudioTransform { clip_id, .. }
            | Self::SetClipAudioExtras { clip_id, .. }
            | Self::SetClipAsset { clip_id, .. } => {
                reject_if_clip_on_frozen_track(doc, *clip_id, self.name())
            }
            Self::SetParam { target, .. }
            | Self::SetAutomationPoint { target, .. }
            | Self::RemoveAutomationPoint { target, .. }
            | Self::SetAutomationLane { target, .. }
            | Self::RemoveAutomationLane { target, .. } => {
                let (track_id, is_content) = match target {
                    AutomationTarget::TrackVolume { track_id }
                    | AutomationTarget::TrackPan { track_id }
                    | AutomationTarget::SendGain { track_id, .. } => (*track_id, false),
                    AutomationTarget::DeviceParam { track_id, .. }
                    | AutomationTarget::Macro { track_id, .. }
                    | AutomationTarget::MidiCc { track_id, .. } => (*track_id, true),
                };
                if is_content {
                    reject_if_frozen(doc, track_id, self.name())
                } else {
                    Ok(())
                }
            }
            Self::ConnectRouting { edge } => reject_if_edge_touches_frozen_track(
                doc,
                edge.source_node,
                edge.destination_node,
                self.name(),
            ),
            Self::DisconnectRouting { previous_edge, .. } => {
                reject_if_edge_touches_frozen_track(
                    doc,
                    previous_edge.source_node,
                    previous_edge.destination_node,
                    self.name(),
                )?;
                for (macro_track_id, macro_track) in &doc.tracks {
                    if !macro_track.is_frozen() {
                        continue;
                    }
                    let touches_edge = macro_track.macros.iter().any(|macro_parameter| {
                        macro_parameter.mappings.iter().any(|mapping| {
                            matches!(
                                mapping.target,
                                AutomationTarget::SendGain { edge_id, .. }
                                    if edge_id == previous_edge.id
                            )
                        })
                    });
                    if touches_edge {
                        reject_if_frozen(doc, *macro_track_id, self.name())?;
                    }
                }
                Ok(())
            }
            Self::SetRoutingGain { edge_id, .. } => match doc.routing_graph.edges.get(edge_id) {
                Some(edge) => reject_if_edge_touches_frozen_track(
                    doc,
                    edge.source_node,
                    edge.destination_node,
                    self.name(),
                ),
                None => Ok(()),
            },
            Self::AddRoutingNode { node } | Self::RemoveRoutingNode { node } => {
                reject_if_frozen(doc, *node, self.name())
            }
            Self::SetTrackFrozen {
                track_id,
                new_frozen,
                ..
            } => {
                if *new_frozen && *track_id == doc.master_bus_track_id {
                    // 主总线并未冻结：不得借 FrozenTrack 变体报「track is
                    // frozen」，用专属变体点名真正原因（T-FIX-2021346）。
                    return Err(ModelError::MasterBusFrozen { id: *track_id });
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// 应用本操作。
    pub fn apply(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        if let Self::Batch { ops, .. } = self {
            return apply_batch_fast(ops, doc);
        }
        self.check_frozen_target(doc)?;
        self.precondition(doc)?;
        self.commit(doc)
    }

    /// 构造本操作的逆操作。
    pub fn invert(&self, doc: &YebanProjectV1) -> Result<Self, ModelError> {
        let inverse = self.structural_inverse()?;
        if !matches!(self, Self::Batch { .. }) {
            inverse.precondition(doc)?;
        }
        Ok(inverse)
    }

    /// Applies an undo operation without being blocked by the frozen-track guard,
    /// while still checking structural preconditions so undoing a prior edit
    /// (e.g., restoring a send target of a frozen track) never deadlocks.
    pub fn apply_undo(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        self.precondition(doc)?;
        self.commit(doc)
    }

    /// 应用逆操作（等价于 `self.invert(doc)?.apply_undo(doc)`，批处理原位逆序零分配）。
    pub fn apply_inverse(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        if let Self::Batch { ops, .. } = self {
            let mut undone = 0usize;
            for op in ops.iter().rev() {
                match op.apply_inverse(doc) {
                    Ok(()) => undone += 1,
                    Err(error) => {
                        let start = ops.len() - undone;
                        for redo in &ops[start..] {
                            redo.apply_undo(doc)?;
                        }
                        return Err(error);
                    }
                }
            }
            return Ok(());
        }
        let inverse = self.structural_inverse()?;
        inverse.apply_undo(doc)
    }

    /// 纯结构化逆操作：只使用本操作自带的载荷，不读文档。
    pub fn structural_inverse(&self) -> Result<Self, ModelError> {
        let inverse = match self {
            Self::AddNote {
                track_id,
                clip_id,
                note,
            } => Self::DeleteNote {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: note.id,
                previous_note: note.clone(),
            },
            Self::DeleteNote {
                track_id,
                clip_id,
                previous_note,
                ..
            } => Self::AddNote {
                track_id: *track_id,
                clip_id: *clip_id,
                note: previous_note.clone(),
            },
            Self::MoveNote {
                track_id,
                clip_id,
                note_id,
                delta_tick,
                delta_pitch,
                from_start_tick,
                from_pitch,
            } => Self::MoveNote {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                delta_tick: delta_tick
                    .checked_neg()
                    .ok_or(ModelError::op_state_mismatch(self.name()))?,
                delta_pitch: delta_pitch
                    .checked_neg()
                    .ok_or(ModelError::op_state_mismatch(self.name()))?,
                // 逆操作的锚点 = 正向落点；锚点算不出（越界）时退回
                // 无锚点，而不是让结构化逆操作整体失败。
                from_start_tick: from_start_tick.and_then(|from| shifted_tick(from, *delta_tick)),
                from_pitch: from_pitch.and_then(|from| shifted_pitch(from, *delta_pitch)),
            },
            Self::ShiftClipNotes {
                track_id,
                clip_id,
                delta_tick,
                delta_pitch,
                from_min_start_tick,
                from_min_pitch,
            } => Self::ShiftClipNotes {
                track_id: *track_id,
                clip_id: *clip_id,
                delta_tick: delta_tick
                    .checked_neg()
                    .ok_or(ModelError::op_state_mismatch(self.name()))?,
                delta_pitch: delta_pitch
                    .checked_neg()
                    .ok_or(ModelError::op_state_mismatch(self.name()))?,
                from_min_start_tick: from_min_start_tick
                    .and_then(|from| shifted_tick(from, *delta_tick)),
                from_min_pitch: from_min_pitch
                    .and_then(|from| u8::try_from(i16::from(from) + *delta_pitch).ok()),
            },
            Self::ModifyNoteVelocity {
                track_id,
                clip_id,
                note_id,
                old_vel,
                new_vel,
            } => Self::ModifyNoteVelocity {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                old_vel: *new_vel,
                new_vel: *old_vel,
            },
            Self::SetNoteTiming {
                track_id,
                clip_id,
                note_id,
                old_start_tick,
                old_duration_ticks,
                new_start_tick,
                new_duration_ticks,
            } => Self::SetNoteTiming {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                old_start_tick: *new_start_tick,
                old_duration_ticks: *new_duration_ticks,
                new_start_tick: *old_start_tick,
                new_duration_ticks: *old_duration_ticks,
            },
            Self::SetNoteExpression {
                track_id,
                clip_id,
                note_id,
                old_probability,
                old_ratchet,
                old_micro_timing_ticks,
                new_probability,
                new_ratchet,
                new_micro_timing_ticks,
            } => Self::SetNoteExpression {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                old_probability: *new_probability,
                old_ratchet: *new_ratchet,
                old_micro_timing_ticks: *new_micro_timing_ticks,
                new_probability: *old_probability,
                new_ratchet: *old_ratchet,
                new_micro_timing_ticks: *old_micro_timing_ticks,
            },
            Self::SetNotePitchShape {
                track_id,
                clip_id,
                note_id,
                old_bend,
                old_slide,
                new_bend,
                new_slide,
            } => Self::SetNotePitchShape {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                old_bend: new_bend.clone(),
                old_slide: *new_slide,
                new_bend: old_bend.clone(),
                new_slide: *old_slide,
            },
            Self::SetNotePitchBendPoint {
                track_id,
                clip_id,
                note_id,
                tick,
                old_cents,
                new_cents,
            } => Self::SetNotePitchBendPoint {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                tick: *tick,
                old_cents: *new_cents,
                new_cents: *old_cents,
            },
            Self::SetNoteDetune {
                track_id,
                clip_id,
                note_id,
                old_detune_cents,
                new_detune_cents,
            } => Self::SetNoteDetune {
                track_id: *track_id,
                clip_id: *clip_id,
                note_id: *note_id,
                old_detune_cents: *new_detune_cents,
                new_detune_cents: *old_detune_cents,
            },
            Self::AddClipPlacement {
                track_id,
                placement,
            } => Self::RemoveClipPlacement {
                track_id: *track_id,
                placement_id: placement.id,
                previous_placement: *placement,
                previous_cue: None,
            },
            Self::MergeClipPlacements {
                track_id,
                old_placements,
                new_placement,
                new_clip,
                previous_cues,
            } => {
                let mut ops = vec![
                    Self::RemoveClipPlacement {
                        track_id: *track_id,
                        placement_id: new_placement.id,
                        previous_placement: *new_placement,
                        previous_cue: None,
                    },
                    Self::RemoveClip {
                        clip_id: new_clip.id,
                        previous_clip: new_clip.clone(),
                    },
                ];
                ops.extend(
                    old_placements
                        .iter()
                        .map(|placement| Self::AddClipPlacement {
                            track_id: *track_id,
                            placement: *placement,
                        }),
                );
                ops.extend(previous_cues.iter().map(|(placement_id, cue)| {
                    Self::SetClipPlacementCue {
                        track_id: *track_id,
                        placement_id: *placement_id,
                        old_cue: None,
                        new_cue: Some(cue.clone()),
                    }
                }));
                Self::Batch {
                    ops,
                    description: "undo clip placement merge".to_owned(),
                }
            }
            Self::RemoveClipPlacement {
                track_id,
                placement_id,
                previous_placement,
                previous_cue,
            } => {
                let add = Self::AddClipPlacement {
                    track_id: *track_id,
                    placement: *previous_placement,
                };
                match previous_cue {
                    Some(cue) => Self::Batch {
                        ops: vec![
                            add,
                            Self::SetClipPlacementCue {
                                track_id: *track_id,
                                placement_id: *placement_id,
                                old_cue: None,
                                new_cue: Some(cue.clone()),
                            },
                        ],
                        description: "restore removed placement and cue".to_owned(),
                    },
                    None => add,
                }
            }
            Self::SetClipPlacementDuration {
                track_id,
                placement_id,
                old_duration_ticks,
                new_duration_ticks,
            } => Self::SetClipPlacementDuration {
                track_id: *track_id,
                placement_id: *placement_id,
                old_duration_ticks: *new_duration_ticks,
                new_duration_ticks: *old_duration_ticks,
            },
            Self::SetClipPlacementFade {
                track_id,
                placement_id,
                old_fade_in_ticks,
                old_fade_out_ticks,
                new_fade_in_ticks,
                new_fade_out_ticks,
            } => Self::SetClipPlacementFade {
                track_id: *track_id,
                placement_id: *placement_id,
                old_fade_in_ticks: *new_fade_in_ticks,
                old_fade_out_ticks: *new_fade_out_ticks,
                new_fade_in_ticks: *old_fade_in_ticks,
                new_fade_out_ticks: *old_fade_out_ticks,
            },
            Self::SetClipPlacementCue {
                track_id,
                placement_id,
                old_cue,
                new_cue,
            } => Self::SetClipPlacementCue {
                track_id: *track_id,
                placement_id: *placement_id,
                old_cue: new_cue.clone(),
                new_cue: old_cue.clone(),
            },
            Self::SetClipTakes {
                track_id,
                placement_id,
                old_clip_id,
                new_clip_id,
                old_group,
                new_group,
            } => Self::SetClipTakes {
                track_id: *track_id,
                placement_id: *placement_id,
                old_clip_id: *new_clip_id,
                new_clip_id: *old_clip_id,
                old_group: new_group.clone(),
                new_group: old_group.clone(),
            },
            Self::SetClipPlacementMuted {
                track_id,
                placement_id,
                old_muted,
                new_muted,
            } => Self::SetClipPlacementMuted {
                track_id: *track_id,
                placement_id: *placement_id,
                old_muted: *new_muted,
                new_muted: *old_muted,
            },
            Self::SetClipPlacementSolo {
                track_id,
                placement_id,
                old_solo,
                new_solo,
            } => Self::SetClipPlacementSolo {
                track_id: *track_id,
                placement_id: *placement_id,
                old_solo: *new_solo,
                new_solo: *old_solo,
            },
            Self::SetClipPlacementOffset {
                track_id,
                placement_id,
                old_offset_samples,
                new_offset_samples,
            } => Self::SetClipPlacementOffset {
                track_id: *track_id,
                placement_id: *placement_id,
                old_offset_samples: *new_offset_samples,
                new_offset_samples: *old_offset_samples,
            },
            Self::SetClipPlacementSourceStart {
                track_id,
                placement_id,
                old_source_start_samples,
                new_source_start_samples,
            } => Self::SetClipPlacementSourceStart {
                track_id: *track_id,
                placement_id: *placement_id,
                old_source_start_samples: *new_source_start_samples,
                new_source_start_samples: *old_source_start_samples,
            },
            Self::SetClipPlacementLoop {
                track_id,
                placement_id,
                old_loop_config,
                new_loop_config,
            } => Self::SetClipPlacementLoop {
                track_id: *track_id,
                placement_id: *placement_id,
                old_loop_config: *new_loop_config,
                new_loop_config: *old_loop_config,
            },
            Self::MoveClipPlacement {
                track_id,
                placement_id,
                old_start_tick,
                new_start_tick,
            } => Self::MoveClipPlacement {
                track_id: *track_id,
                placement_id: *placement_id,
                old_start_tick: *new_start_tick,
                new_start_tick: *old_start_tick,
            },
            Self::MoveClipPlacementToTrack {
                from_track,
                to_track,
                placement_id,
                old_start_tick,
                new_start_tick,
            } => Self::MoveClipPlacementToTrack {
                from_track: *to_track,
                to_track: *from_track,
                placement_id: *placement_id,
                old_start_tick: *new_start_tick,
                new_start_tick: *old_start_tick,
            },
            Self::AddTrack { track, index } => Self::RemoveTrack {
                track_id: track.id,
                previous_track: track.clone(),
                previous_index: *index,
                previous_routing_node: false,
                previous_routing_edges: Vec::new(),
                previous_child_track_ids: Vec::new(),
                previous_cues: BTreeMap::new(),
                previous_send_gain_lanes: Vec::new(),
            },
            Self::RemoveTrack {
                previous_track,
                previous_index,
                previous_routing_node,
                previous_routing_edges,
                previous_child_track_ids,
                previous_cues,
                previous_send_gain_lanes,
                ..
            } => {
                let add = Self::AddTrack {
                    track: previous_track.clone(),
                    index: *previous_index,
                };
                if !*previous_routing_node
                    && previous_routing_edges.is_empty()
                    && previous_child_track_ids.is_empty()
                    && previous_cues.is_empty()
                    && previous_send_gain_lanes.is_empty()
                {
                    add
                } else {
                    let mut ops = vec![add];
                    if *previous_routing_node {
                        ops.push(Self::AddRoutingNode {
                            node: previous_track.id,
                        });
                    }
                    ops.extend(
                        previous_routing_edges
                            .iter()
                            .map(|edge| Self::ConnectRouting { edge: *edge }),
                    );
                    // T-FIX-2017657：子轨删除时改挂祖父级，撤销同批挂回父轨。
                    ops.extend(previous_child_track_ids.iter().map(|child_id| {
                        Self::SetTrackFolder {
                            track_id: *child_id,
                            old_folder: previous_track.folder_id,
                            new_folder: Some(previous_track.id),
                        }
                    }));
                    ops.extend(previous_cues.iter().map(|(placement_id, cue)| {
                        Self::SetClipPlacementCue {
                            track_id: previous_track.id,
                            placement_id: *placement_id,
                            old_cue: None,
                            new_cue: Some(cue.clone()),
                        }
                    }));
                    // ISS-MYA7PGBE-165754：边重连后同批还原被级联删除的
                    // 存活轨 SendGain 泳道。
                    ops.extend(previous_send_gain_lanes.iter().map(|lane| {
                        Self::SetAutomationLane {
                            target: lane.target,
                            old_lane: None,
                            new_lane: lane.clone(),
                        }
                    }));
                    Self::Batch {
                        ops,
                        description: "restore removed track routing".to_owned(),
                    }
                }
            }
            Self::MoveTrack {
                track_id,
                old_index,
                new_index,
            } => Self::MoveTrack {
                track_id: *track_id,
                old_index: *new_index,
                new_index: *old_index,
            },
            Self::SetClipName {
                clip_id,
                old_name,
                new_name,
            } => Self::SetClipName {
                clip_id: *clip_id,
                old_name: new_name.clone(),
                new_name: old_name.clone(),
            },
            Self::SetClipGain {
                clip_id,
                old_gain_db,
                new_gain_db,
            } => Self::SetClipGain {
                clip_id: *clip_id,
                old_gain_db: *new_gain_db,
                new_gain_db: *old_gain_db,
            },
            Self::SetClipAudioTransform {
                clip_id,
                old_stretch_ratio,
                old_pitch_shift_cents,
                new_stretch_ratio,
                new_pitch_shift_cents,
            } => Self::SetClipAudioTransform {
                clip_id: *clip_id,
                old_stretch_ratio: *new_stretch_ratio,
                old_pitch_shift_cents: *new_pitch_shift_cents,
                new_stretch_ratio: *old_stretch_ratio,
                new_pitch_shift_cents: *old_pitch_shift_cents,
            },
            Self::SetClipAudioExtras {
                clip_id,
                old_reverse,
                old_pan,
                old_send_db,
                new_reverse,
                new_pan,
                new_send_db,
            } => Self::SetClipAudioExtras {
                clip_id: *clip_id,
                old_reverse: *new_reverse,
                old_pan: *new_pan,
                old_send_db: *new_send_db,
                new_reverse: *old_reverse,
                new_pan: *old_pan,
                new_send_db: *old_send_db,
            },
            Self::SetClipAsset {
                clip_id,
                old_asset,
                new_asset,
            } => Self::SetClipAsset {
                clip_id: *clip_id,
                old_asset: new_asset.clone(),
                new_asset: old_asset.clone(),
            },
            Self::AddClip { clip } => Self::RemoveClip {
                clip_id: clip.id,
                previous_clip: clip.clone(),
            },
            Self::RemoveClip { previous_clip, .. } => Self::AddClip {
                clip: previous_clip.clone(),
            },
            Self::AddRoutingNode { node } => Self::RemoveRoutingNode { node: *node },
            Self::RemoveRoutingNode { node } => Self::AddRoutingNode { node: *node },
            Self::ConnectRouting { edge } => Self::DisconnectRouting {
                edge_id: edge.id,
                previous_edge: *edge,
            },
            Self::DisconnectRouting { previous_edge, .. } => Self::ConnectRouting {
                edge: *previous_edge,
            },
            Self::SetRoutingGain {
                edge_id,
                old_gain_db,
                new_gain_db,
            } => Self::SetRoutingGain {
                edge_id: *edge_id,
                old_gain_db: *new_gain_db,
                new_gain_db: *old_gain_db,
            },
            Self::SetDeviceBypassed {
                track_id,
                device_id,
                old_bypassed,
                new_bypassed,
            } => Self::SetDeviceBypassed {
                track_id: *track_id,
                device_id: *device_id,
                old_bypassed: *new_bypassed,
                new_bypassed: *old_bypassed,
            },
            Self::SetDeviceName {
                track_id,
                device_id,
                old_name,
                new_name,
            } => Self::SetDeviceName {
                track_id: *track_id,
                device_id: *device_id,
                old_name: new_name.clone(),
                new_name: old_name.clone(),
            },
            Self::SetPluginBinding {
                track_id,
                device_id,
                old_binding,
                new_binding,
            } => Self::SetPluginBinding {
                track_id: *track_id,
                device_id: *device_id,
                old_binding: new_binding.clone(),
                new_binding: old_binding.clone(),
            },
            Self::SetDeviceIrAsset {
                track_id,
                device_id,
                old_ir_asset,
                new_ir_asset,
            } => Self::SetDeviceIrAsset {
                track_id: *track_id,
                device_id: *device_id,
                old_ir_asset: new_ir_asset.clone(),
                new_ir_asset: old_ir_asset.clone(),
            },
            Self::InsertDevice {
                track_id,
                slot_index,
                device,
            } => Self::RemoveDevice {
                track_id: *track_id,
                slot_index: *slot_index,
                previous_device: device.clone(),
            },
            Self::RemoveDevice {
                track_id,
                slot_index,
                previous_device,
            } => Self::InsertDevice {
                track_id: *track_id,
                slot_index: *slot_index,
                device: previous_device.clone(),
            },
            Self::MoveDevice {
                track_id,
                from_slot,
                to_slot,
            } => Self::MoveDevice {
                track_id: *track_id,
                from_slot: *to_slot,
                to_slot: *from_slot,
            },
            Self::SetParam {
                target,
                old_val,
                new_val,
            } => Self::SetParam {
                target: *target,
                old_val: *new_val,
                new_val: *old_val,
            },
            Self::SetDeviceParams {
                track_id,
                slot_index,
                device_id,
                old_params,
                new_params,
            } => Self::SetDeviceParams {
                track_id: *track_id,
                slot_index: *slot_index,
                device_id: *device_id,
                old_params: new_params.clone(),
                new_params: old_params.clone(),
            },
            Self::SetTransportConfig {
                old_config,
                new_config,
            } => Self::SetTransportConfig {
                old_config: *new_config,
                new_config: *old_config,
            },
            Self::SetAudioConfig {
                old_config,
                new_config,
            } => Self::SetAudioConfig {
                old_config: *new_config,
                new_config: *old_config,
            },
            Self::SetRngSeed { old_seed, new_seed } => Self::SetRngSeed {
                old_seed: *new_seed,
                new_seed: *old_seed,
            },
            Self::SetTempo { old_bpm, new_bpm } => Self::SetTempo {
                old_bpm: *new_bpm,
                new_bpm: *old_bpm,
            },
            Self::SetTempoPoint {
                tick,
                old_bpm,
                new_bpm,
            } => Self::SetTempoPoint {
                tick: *tick,
                old_bpm: *new_bpm,
                new_bpm: *old_bpm,
            },
            Self::SetAuthor {
                old_author,
                new_author,
            } => Self::SetAuthor {
                old_author: new_author.clone(),
                new_author: old_author.clone(),
            },
            Self::SetTitle {
                old_title,
                new_title,
            } => Self::SetTitle {
                old_title: new_title.clone(),
                new_title: old_title.clone(),
            },
            Self::SetDescription {
                old_description,
                new_description,
            } => Self::SetDescription {
                old_description: new_description.clone(),
                new_description: old_description.clone(),
            },
            Self::SetTags { old_tags, new_tags } => Self::SetTags {
                old_tags: new_tags.clone(),
                new_tags: old_tags.clone(),
            },
            Self::SetLyrics {
                old_lines,
                new_lines,
                ..
            } => Self::SetLyrics {
                old_lines: new_lines.clone(),
                new_lines: old_lines.clone(),
                // 逆操作的新值是旧时间轴（tick 形态）：不携带 LRC 原文，
                // 否则撤销会被误当墙钟意图按当前速度重算。
                lrc_text: None,
            },
            Self::SetTimeSignature {
                old_time_signature,
                new_time_signature,
            } => Self::SetTimeSignature {
                old_time_signature: *new_time_signature,
                new_time_signature: *old_time_signature,
            },
            Self::SetTimeSignaturePoint {
                tick,
                old_time_signature,
                new_time_signature,
            } => Self::SetTimeSignaturePoint {
                tick: *tick,
                old_time_signature: *new_time_signature,
                new_time_signature: *old_time_signature,
            },
            Self::SetKeySignature {
                old_key_signature,
                new_key_signature,
            } => Self::SetKeySignature {
                old_key_signature: *new_key_signature,
                new_key_signature: *old_key_signature,
            },
            Self::SetAsset {
                asset_hash,
                old_asset,
                new_asset,
            } => match old_asset {
                Some(previous) => Self::SetAsset {
                    asset_hash: asset_hash.clone(),
                    old_asset: Some(new_asset.clone()),
                    new_asset: previous.clone(),
                },
                None => Self::RemoveAsset {
                    asset_hash: asset_hash.clone(),
                    previous_asset: new_asset.clone(),
                },
            },
            Self::RemoveAsset {
                asset_hash,
                previous_asset,
            } => Self::SetAsset {
                asset_hash: asset_hash.clone(),
                old_asset: None,
                new_asset: previous_asset.clone(),
            },
            Self::SetTrackColor {
                track_id,
                old_color,
                new_color,
            } => Self::SetTrackColor {
                track_id: *track_id,
                old_color: new_color.clone(),
                new_color: old_color.clone(),
            },
            Self::SetTrackSampler {
                track_id,
                old_sampler,
                new_sampler,
            } => Self::SetTrackSampler {
                track_id: *track_id,
                old_sampler: new_sampler.clone(),
                new_sampler: old_sampler.clone(),
            },
            Self::SetTrackLaneChains {
                track_id,
                old_lane_chains,
                new_lane_chains,
            } => Self::SetTrackLaneChains {
                track_id: *track_id,
                old_lane_chains: new_lane_chains.clone(),
                new_lane_chains: old_lane_chains.clone(),
            },
            Self::SetTrackPreset {
                track_id,
                old_preset,
                new_preset,
            } => Self::SetTrackPreset {
                track_id: *track_id,
                old_preset: new_preset.clone(),
                new_preset: old_preset.clone(),
            },
            Self::SetTrackName {
                track_id,
                old_name,
                new_name,
            } => Self::SetTrackName {
                track_id: *track_id,
                old_name: new_name.clone(),
                new_name: old_name.clone(),
            },
            Self::SetTrackMute {
                track_id,
                old_mute,
                new_mute,
            } => Self::SetTrackMute {
                track_id: *track_id,
                old_mute: *new_mute,
                new_mute: *old_mute,
            },
            Self::SetTrackSolo {
                track_id,
                old_solo,
                new_solo,
            } => Self::SetTrackSolo {
                track_id: *track_id,
                old_solo: *new_solo,
                new_solo: *old_solo,
            },
            Self::SetTrackSoloSafe {
                track_id,
                old_solo_safe,
                new_solo_safe,
            } => Self::SetTrackSoloSafe {
                track_id: *track_id,
                old_solo_safe: *new_solo_safe,
                new_solo_safe: *old_solo_safe,
            },
            Self::SetTrackFolder {
                track_id,
                old_folder,
                new_folder,
            } => Self::SetTrackFolder {
                track_id: *track_id,
                old_folder: *new_folder,
                new_folder: *old_folder,
            },
            Self::SetTrackCollapsed {
                track_id,
                old_collapsed,
                new_collapsed,
            } => Self::SetTrackCollapsed {
                track_id: *track_id,
                old_collapsed: *new_collapsed,
                new_collapsed: *old_collapsed,
            },
            Self::SetTrackArmed {
                track_id,
                old_armed,
                new_armed,
            } => Self::SetTrackArmed {
                track_id: *track_id,
                old_armed: *new_armed,
                new_armed: *old_armed,
            },
            Self::SetTrackFrozen {
                track_id,
                old_frozen,
                new_frozen,
            } => Self::SetTrackFrozen {
                track_id: *track_id,
                old_frozen: *new_frozen,
                new_frozen: *old_frozen,
            },
            Self::SetTrackDelay {
                track_id,
                old_delay_samples,
                new_delay_samples,
            } => Self::SetTrackDelay {
                track_id: *track_id,
                old_delay_samples: *new_delay_samples,
                new_delay_samples: *old_delay_samples,
            },
            Self::SetTrackInputRouting {
                track_id,
                old_input_channels,
                new_input_channels,
            } => Self::SetTrackInputRouting {
                track_id: *track_id,
                old_input_channels: *new_input_channels,
                new_input_channels: *old_input_channels,
            },
            Self::SetTrackTune {
                track_id,
                old_tune_cents,
                new_tune_cents,
            } => Self::SetTrackTune {
                track_id: *track_id,
                old_tune_cents: canonical_zero(*new_tune_cents),
                new_tune_cents: canonical_zero(*old_tune_cents),
            },
            Self::SetTrackMidiProgram {
                track_id,
                old_program,
                new_program,
            } => Self::SetTrackMidiProgram {
                track_id: *track_id,
                old_program: *new_program,
                new_program: *old_program,
            },
            Self::SetTrackPolarity {
                track_id,
                old_invert,
                new_invert,
            } => Self::SetTrackPolarity {
                track_id: *track_id,
                old_invert: *new_invert,
                new_invert: *old_invert,
            },
            Self::SetMacro {
                track_id,
                macro_index,
                old_val,
                new_val,
            } => Self::SetMacro {
                track_id: *track_id,
                macro_index: *macro_index,
                old_val: *new_val,
                new_val: *old_val,
            },
            Self::SetMacroMappings {
                track_id,
                macro_index,
                old_mappings,
                new_mappings,
            } => Self::SetMacroMappings {
                track_id: *track_id,
                macro_index: *macro_index,
                old_mappings: new_mappings.clone(),
                new_mappings: old_mappings.clone(),
            },
            Self::SetTrackMacros {
                track_id,
                old_macros,
                new_macros,
            } => Self::SetTrackMacros {
                track_id: *track_id,
                old_macros: new_macros.clone(),
                new_macros: old_macros.clone(),
            },
            Self::SetAutomationPoint {
                target,
                point_id,
                old_point,
                new_point,
            } => match old_point {
                Some(previous) => Self::SetAutomationPoint {
                    target: *target,
                    point_id: *point_id,
                    old_point: Some(*new_point),
                    new_point: *previous,
                },
                None => Self::RemoveAutomationPoint {
                    target: *target,
                    point_id: *point_id,
                    previous_point: *new_point,
                },
            },
            Self::RemoveAutomationPoint {
                target,
                point_id,
                previous_point,
            } => Self::SetAutomationPoint {
                target: *target,
                point_id: *point_id,
                old_point: None,
                new_point: *previous_point,
            },
            Self::SetAutomationLane {
                target,
                old_lane,
                new_lane,
            } => match old_lane {
                Some(previous) => Self::SetAutomationLane {
                    target: *target,
                    old_lane: Some(new_lane.clone()),
                    new_lane: previous.clone(),
                },
                None => Self::RemoveAutomationLane {
                    target: *target,
                    previous_lane: new_lane.clone(),
                },
            },
            Self::RemoveAutomationLane {
                target,
                previous_lane,
            } => Self::SetAutomationLane {
                target: *target,
                old_lane: None,
                new_lane: previous_lane.clone(),
            },
            Self::SetSection {
                section_id,
                old_section,
                new_section,
            } => match old_section {
                Some(previous) => Self::SetSection {
                    section_id: *section_id,
                    old_section: Some(new_section.clone()),
                    new_section: previous.clone(),
                },
                None => Self::RemoveSection {
                    section_id: *section_id,
                    previous_section: new_section.clone(),
                },
            },
            Self::RemoveSection {
                section_id,
                previous_section,
            } => Self::SetSection {
                section_id: *section_id,
                old_section: None,
                new_section: previous_section.clone(),
            },
            Self::SetScene {
                scene_id,
                old_scene,
                new_scene,
            } => match old_scene {
                Some(previous) => Self::SetScene {
                    scene_id: *scene_id,
                    old_scene: Some(new_scene.clone()),
                    new_scene: previous.clone(),
                },
                None => Self::RemoveScene {
                    scene_id: *scene_id,
                    previous_scene: new_scene.clone(),
                },
            },
            Self::RemoveScene {
                scene_id,
                previous_scene,
            } => Self::SetScene {
                scene_id: *scene_id,
                old_scene: None,
                new_scene: previous_scene.clone(),
            },
            Self::AddPlaybackMarker { marker } => Self::DeletePlaybackMarker {
                marker: marker.clone(),
            },
            Self::DeletePlaybackMarker { marker } => Self::AddPlaybackMarker {
                marker: marker.clone(),
            },
            Self::RenamePlaybackMarker {
                id,
                old_label,
                new_label,
            } => Self::RenamePlaybackMarker {
                id: *id,
                old_label: new_label.clone(),
                new_label: old_label.clone(),
            },
            Self::SetChords {
                old_chords,
                new_chords,
            } => Self::SetChords {
                old_chords: new_chords.clone(),
                new_chords: old_chords.clone(),
            },
            Self::SetModRoute {
                route_id,
                old_route,
                new_route,
            } => match old_route {
                Some(prev) => Self::SetModRoute {
                    route_id: *route_id,
                    old_route: Some(new_route.clone()),
                    new_route: prev.clone(),
                },
                None => Self::RemoveModRoute {
                    route_id: *route_id,
                    old_route: new_route.clone(),
                },
            },
            Self::RemoveModRoute {
                route_id,
                old_route,
            } => Self::SetModRoute {
                route_id: *route_id,
                old_route: None,
                new_route: old_route.clone(),
            },
            Self::Batch { ops, description } => {
                let mut inverted = Vec::with_capacity(ops.len());
                for op in ops.iter().rev() {
                    inverted.push(op.structural_inverse()?);
                }
                Self::Batch {
                    ops: inverted,
                    description: description.clone(),
                }
            }
        };
        Ok(inverse)
    }

    /// 落盘：前置条件已成立，这里只做结构变更。
    fn commit(&self, doc: &mut YebanProjectV1) -> Result<(), ModelError> {
        match self {
            Self::AddClip { clip } => {
                doc.clip_pool.insert(clip.id, clip.clone());
                Ok(())
            }
            Self::SetClipName {
                clip_id, new_name, ..
            } => {
                let clip = doc
                    .clip_pool
                    .get_mut(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                clip.name = new_name.clone();
                Ok(())
            }
            Self::SetClipGain {
                clip_id,
                new_gain_db,
                ..
            } => {
                let clip = doc
                    .clip_pool
                    .get_mut(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let ClipContent::Audio { gain_db, .. } = &mut clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                *gain_db = *new_gain_db;
                Ok(())
            }
            Self::SetClipAudioTransform {
                clip_id,
                new_stretch_ratio,
                new_pitch_shift_cents,
                ..
            } => {
                let clip = doc
                    .clip_pool
                    .get_mut(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let ClipContent::Audio {
                    stretch_ratio,
                    pitch_shift_cents,
                    ..
                } = &mut clip.content
                else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                *stretch_ratio = *new_stretch_ratio;
                *pitch_shift_cents = *new_pitch_shift_cents;
                Ok(())
            }
            Self::SetClipAudioExtras {
                clip_id,
                new_reverse,
                new_pan,
                new_send_db,
                ..
            } => {
                let clip = doc
                    .clip_pool
                    .get_mut(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let ClipContent::Audio {
                    reverse,
                    pan,
                    send_db,
                    ..
                } = &mut clip.content
                else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                *reverse = *new_reverse;
                *pan = *new_pan;
                *send_db = *new_send_db;
                Ok(())
            }
            Self::SetClipAsset {
                clip_id, new_asset, ..
            } => {
                let clip = doc
                    .clip_pool
                    .get_mut(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let ClipContent::Audio { asset, .. } = &mut clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                *asset = new_asset.clone();
                Ok(())
            }
            Self::RemoveClip { clip_id, .. } => {
                doc.clip_pool.remove(clip_id);
                Ok(())
            }
            Self::AddRoutingNode { node } => {
                let nodes = &mut doc.routing_graph.nodes;
                let position = nodes.partition_point(|existing| existing < node);
                nodes.insert(position, *node);
                Ok(())
            }
            Self::RemoveRoutingNode { node } => {
                doc.routing_graph.nodes.retain(|existing| existing != node);
                Ok(())
            }
            Self::AddNote { clip_id, note, .. } => doc.insert_note(clip_id, note.clone()),
            Self::DeleteNote {
                clip_id, note_id, ..
            } => doc.remove_note(clip_id, note_id).map(|_removed| ()),
            Self::MoveNote {
                clip_id,
                note_id,
                delta_tick,
                delta_pitch,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                if let Some(start_tick) = shifted_tick(note.start_tick, *delta_tick) {
                    note.start_tick = start_tick;
                }
                if let Some(pitch) = shifted_pitch(note.pitch, *delta_pitch) {
                    note.pitch = pitch;
                }
                // ISS-MY05CRMI-539148 / ISS-MXTPX3TU-5407C4: transpose slide target pitch alongside note pitch.
                if *delta_pitch != 0
                    && let Some(ref mut slide) = note.slide
                    && let Some(target) = shifted_pitch(slide.target_pitch, *delta_pitch)
                {
                    slide.target_pitch = target;
                }
                Ok(())
            }
            Self::ShiftClipNotes {
                clip_id,
                delta_tick,
                delta_pitch,
                ..
            } => {
                // precondition 已原子校验全部音符；这里一次遍历平移，
                // 不逐音查表（大片段拖拽的帧预算路径，T-FIX-2020313）。
                let clip = doc
                    .clip_pool
                    .get_mut(clip_id)
                    .ok_or(ModelError::clip_not_found(*clip_id))?;
                let crate::project::ClipContent::Midi { notes } = &mut clip.content else {
                    return Err(ModelError::clip_content_kind_mismatch(*clip_id));
                };
                for note in notes.values_mut() {
                    if let Some(start_tick) = shifted_tick(note.start_tick, *delta_tick) {
                        note.start_tick = start_tick;
                    }
                    if let Ok(pitch) = u8::try_from(i16::from(note.pitch) + *delta_pitch) {
                        note.pitch = pitch;
                    }
                }
                Ok(())
            }
            Self::ModifyNoteVelocity {
                clip_id,
                note_id,
                new_vel,
                ..
            } => {
                doc.note_mut(clip_id, note_id)?.velocity = *new_vel;
                Ok(())
            }
            Self::SetNoteTiming {
                clip_id,
                note_id,
                new_start_tick,
                new_duration_ticks,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                note.start_tick = *new_start_tick;
                note.duration_ticks = *new_duration_ticks;
                Ok(())
            }
            Self::SetNoteExpression {
                clip_id,
                note_id,
                new_probability,
                new_ratchet,
                new_micro_timing_ticks,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                note.probability = *new_probability;
                note.ratchet = *new_ratchet;
                note.micro_timing_ticks = *new_micro_timing_ticks;
                Ok(())
            }
            Self::SetNotePitchShape {
                clip_id,
                note_id,
                new_bend,
                new_slide,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                note.pitch_bend_curve.clone_from(new_bend);
                note.slide = *new_slide;
                Ok(())
            }
            Self::SetNotePitchBendPoint {
                clip_id,
                note_id,
                tick,
                new_cents,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                let index = note
                    .pitch_bend_curve
                    .binary_search_by_key(tick, |&(t, _)| t);
                match (index, new_cents) {
                    (Ok(index), Some(cents)) => note.pitch_bend_curve[index].1 = *cents,
                    (Ok(index), None) => {
                        note.pitch_bend_curve.remove(index);
                    }
                    (Err(index), Some(cents)) => {
                        note.pitch_bend_curve.insert(index, (*tick, *cents))
                    }
                    // precondition 已钉住旧点存在；但 commit 对任意输入
                    // 必须总——绕过 precondition 的注入响亮报错，不 panic。
                    (Err(_), None) => {
                        return Err(ModelError::PitchBendPointNotFound { tick: *tick });
                    }
                }
                Ok(())
            }
            Self::SetNoteDetune {
                clip_id,
                note_id,
                new_detune_cents,
                ..
            } => {
                let note = doc.note_mut(clip_id, note_id)?;
                note.detune_cents = *new_detune_cents;
                Ok(())
            }
            Self::AddClipPlacement {
                track_id,
                placement,
            } => {
                doc.track_mut(track_id)?
                    .clips
                    .insert(placement.id, *placement);
                Ok(())
            }
            Self::MergeClipPlacements {
                track_id,
                old_placements,
                new_placement,
                new_clip,
                ..
            } => {
                {
                    let track = doc.track_mut(track_id)?;
                    for placement in old_placements {
                        track.clips.remove(&placement.id);
                    }
                    track.clips.insert(new_placement.id, *new_placement);
                }
                for placement in old_placements {
                    doc.placement_cues.remove(&placement.id);
                }
                doc.clip_pool.insert(new_clip.id, new_clip.clone());
                Ok(())
            }
            Self::RemoveClipPlacement {
                track_id,
                placement_id,
                ..
            } => {
                doc.track_mut(track_id)?.clips.remove(placement_id);
                doc.placement_cues.remove(placement_id);
                for scene in doc.scenes.values_mut() {
                    if scene.slots.get(track_id) == Some(placement_id) {
                        scene.slots.remove(track_id);
                    }
                }
                Ok(())
            }
            Self::SetClipPlacementDuration {
                track_id,
                placement_id,
                new_duration_ticks,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.duration_ticks = *new_duration_ticks;
                }
                Ok(())
            }
            Self::SetClipPlacementFade {
                track_id,
                placement_id,
                new_fade_in_ticks,
                new_fade_out_ticks,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.fade_in_ticks = *new_fade_in_ticks;
                    placement.fade_out_ticks = *new_fade_out_ticks;
                }
                Ok(())
            }
            Self::SetClipPlacementCue {
                placement_id,
                new_cue,
                ..
            } => {
                match new_cue {
                    Some(cue) if !cue.is_empty() => {
                        doc.placement_cues.insert(*placement_id, cue.clone());
                    }
                    _ => {
                        doc.placement_cues.remove(placement_id);
                    }
                }
                Ok(())
            }
            Self::SetClipTakes {
                track_id,
                placement_id,
                new_clip_id,
                new_group,
                ..
            } => {
                match new_group {
                    Some(group) => {
                        doc.take_groups.insert(*placement_id, group.clone());
                    }
                    None => {
                        doc.take_groups.remove(placement_id);
                    }
                }
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.clip_id = *new_clip_id;
                }
                Ok(())
            }
            Self::SetClipPlacementMuted {
                track_id,
                placement_id,
                new_muted,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.muted = *new_muted;
                }
                Ok(())
            }
            Self::SetClipPlacementSolo {
                track_id,
                placement_id,
                new_solo,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.solo = *new_solo;
                }
                Ok(())
            }
            Self::SetClipPlacementOffset {
                track_id,
                placement_id,
                new_offset_samples,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.offset_samples = if *new_offset_samples == 0 {
                        None
                    } else {
                        Some(*new_offset_samples)
                    };
                }
                Ok(())
            }
            Self::SetClipPlacementSourceStart {
                track_id,
                placement_id,
                new_source_start_samples,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.source_start_samples = *new_source_start_samples;
                }
                Ok(())
            }
            Self::SetClipPlacementLoop {
                track_id,
                placement_id,
                new_loop_config,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.loop_config = *new_loop_config;
                }
                Ok(())
            }
            Self::MoveClipPlacement {
                track_id,
                placement_id,
                new_start_tick,
                ..
            } => {
                if let Some(placement) = doc.track_mut(track_id)?.clips.get_mut(placement_id) {
                    placement.start_tick = *new_start_tick;
                }
                Ok(())
            }
            Self::MoveClipPlacementToTrack {
                from_track,
                to_track,
                placement_id,
                new_start_tick,
                ..
            } => {
                if !doc.tracks.contains_key(to_track) {
                    return Err(ModelError::track_not_found(*to_track));
                }
                let mut placement = doc
                    .track_mut(from_track)?
                    .clips
                    .remove(placement_id)
                    .ok_or(ModelError::clip_placement_not_found(*placement_id))?;
                placement.start_tick = *new_start_tick;
                doc.track_mut(to_track)?
                    .clips
                    .insert(*placement_id, placement);
                Ok(())
            }
            Self::AddTrack { track, index } => doc.insert_track_at(track.clone(), *index),
            Self::RemoveTrack {
                track_id,
                previous_track,
                previous_send_gain_lanes,
                ..
            } => {
                for placement_id in previous_track.clips.keys() {
                    doc.placement_cues.remove(placement_id);
                }
                doc.remove_track(track_id)?;
                // 边已先行断开时 remove_track 的 incident 集合为空，
                // 载荷泳道在此按目标逐条级联删除（ISS-MYA7PGBE-165754）。
                for lane in previous_send_gain_lanes {
                    if let AutomationTarget::SendGain {
                        track_id: lane_track,
                        ..
                    } = lane.target
                        && let Some(track) = doc.tracks.get_mut(&lane_track)
                    {
                        track.automation_lanes.remove(&lane.target);
                    }
                }
                Ok(())
            }
            Self::MoveTrack {
                track_id,
                new_index,
                ..
            } => {
                doc.move_track(track_id, *new_index);
                Ok(())
            }
            Self::ConnectRouting { edge } => {
                let graph = &mut doc.routing_graph;
                if graph.edges.contains_key(&edge.id) {
                    return Err(ModelError::duplicate_entity_id(edge.id));
                }
                graph.edges.insert(edge.id, *edge);
                Ok(())
            }
            Self::DisconnectRouting { edge_id, .. } => {
                doc.routing_graph.edges.remove(edge_id);
                Ok(())
            }
            Self::SetRoutingGain {
                edge_id,
                new_gain_db,
                ..
            } => {
                if let Some(edge) = doc.routing_graph.edges.get_mut(edge_id) {
                    edge.gain_db = *new_gain_db;
                }
                Ok(())
            }
            Self::SetDeviceBypassed {
                track_id,
                device_id,
                new_bypassed,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                track.devices[index].bypassed = *new_bypassed;
                Ok(())
            }
            Self::SetDeviceName {
                track_id,
                device_id,
                new_name,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                track.devices[index].name = new_name.clone();
                Ok(())
            }
            Self::SetPluginBinding {
                track_id,
                device_id,
                new_binding,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                track.devices[index].plugin = new_binding.clone();
                Ok(())
            }
            Self::SetDeviceIrAsset {
                track_id,
                device_id,
                new_ir_asset,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                let index = track
                    .devices
                    .iter()
                    .position(|existing| existing.id == *device_id)
                    .ok_or(ModelError::device_slot_out_of_range(
                        track.devices.len(),
                        track.devices.len(),
                    ))?;
                track.devices[index].ir_asset = new_ir_asset.clone();
                Ok(())
            }
            Self::InsertDevice {
                track_id,
                slot_index,
                device,
            } => {
                {
                    let track = doc.track_mut(track_id)?;
                    track.devices.insert(*slot_index, device.clone());
                    rebind_device_param_lanes(track);
                }
                let inserted = *slot_index;
                remap_macro_device_slots(doc, *track_id, |slot| {
                    Some(if slot >= inserted { slot + 1 } else { slot })
                });
                Ok(())
            }
            Self::RemoveDevice {
                track_id,
                slot_index,
                ..
            } => {
                {
                    let track = doc.track_mut(track_id)?;
                    track.devices.remove(*slot_index);
                    rebind_device_param_lanes(track);
                }
                let removed = *slot_index;
                remap_macro_device_slots(doc, *track_id, |slot| match slot.cmp(&removed) {
                    std::cmp::Ordering::Less => Some(slot),
                    std::cmp::Ordering::Equal => None,
                    std::cmp::Ordering::Greater => Some(slot - 1),
                });
                Ok(())
            }
            Self::MoveDevice {
                track_id,
                from_slot,
                to_slot,
            } => {
                {
                    let track = doc.track_mut(track_id)?;
                    let devices = &mut track.devices;
                    let moved = devices.remove(*from_slot);
                    devices.insert(*to_slot, moved);
                    rebind_device_param_lanes(track);
                }
                let (from, to) = (*from_slot, *to_slot);
                remap_macro_device_slots(doc, *track_id, |slot| {
                    Some(if slot == from {
                        to
                    } else if from < to && slot > from && slot <= to {
                        slot - 1
                    } else if to < from && slot >= to && slot < from {
                        slot + 1
                    } else {
                        slot
                    })
                });
                Ok(())
            }
            Self::SetParam {
                target, new_val, ..
            } => write_param(doc, *target, *new_val),
            Self::SetDeviceParams {
                track_id,
                slot_index,
                new_params,
                ..
            } => {
                doc.track_mut(track_id)?.devices[*slot_index].params = new_params.clone();
                Ok(())
            }
            Self::SetTrackColor {
                track_id,
                new_color,
                ..
            } => {
                doc.track_mut(track_id)?.color = new_color.clone();
                Ok(())
            }
            Self::SetTrackSampler {
                track_id,
                new_sampler,
                ..
            } => {
                doc.track_mut(track_id)?.sampler = new_sampler.clone();
                Ok(())
            }
            Self::SetTrackLaneChains {
                track_id,
                new_lane_chains,
                ..
            } => {
                doc.track_mut(track_id)?.lane_chains = new_lane_chains.clone();
                Ok(())
            }
            Self::SetTrackPreset {
                track_id,
                new_preset,
                ..
            } => {
                doc.track_mut(track_id)?.preset = new_preset.clone().map(Box::new);
                Ok(())
            }
            Self::SetTrackName {
                track_id, new_name, ..
            } => {
                doc.track_mut(track_id)?.name = new_name.clone();
                Ok(())
            }
            Self::SetTrackMute {
                track_id, new_mute, ..
            } => {
                doc.track_mut(track_id)?.mute = *new_mute;
                Ok(())
            }
            Self::SetTrackSolo {
                track_id, new_solo, ..
            } => {
                doc.track_mut(track_id)?.solo = *new_solo;
                Ok(())
            }
            Self::SetTrackSoloSafe {
                track_id,
                new_solo_safe,
                ..
            } => {
                doc.track_mut(track_id)?.solo_safe = *new_solo_safe;
                Ok(())
            }
            Self::SetTrackFolder {
                track_id,
                new_folder,
                ..
            } => {
                doc.track_mut(track_id)?.folder_id = *new_folder;
                Ok(())
            }
            Self::SetTrackCollapsed {
                track_id,
                new_collapsed,
                ..
            } => {
                doc.track_mut(track_id)?.folder_collapsed =
                    if *new_collapsed { Some(true) } else { None };
                Ok(())
            }
            Self::SetTrackArmed {
                track_id,
                new_armed,
                ..
            } => {
                doc.track_mut(track_id)?.armed = if *new_armed { Some(true) } else { None };
                Ok(())
            }
            Self::SetTrackFrozen {
                track_id,
                new_frozen,
                ..
            } => {
                doc.track_mut(track_id)?.frozen = if *new_frozen { Some(true) } else { None };
                Ok(())
            }
            Self::SetTrackDelay {
                track_id,
                new_delay_samples,
                ..
            } => {
                doc.track_mut(track_id)?.delay_samples = if *new_delay_samples == 0 {
                    None
                } else {
                    Some(*new_delay_samples)
                };
                Ok(())
            }
            Self::SetTrackInputRouting {
                track_id,
                new_input_channels,
                ..
            } => {
                doc.track_mut(track_id)?.input_channels = *new_input_channels;
                Ok(())
            }
            Self::SetTrackTune {
                track_id,
                new_tune_cents,
                ..
            } => {
                let normalized = canonical_zero(*new_tune_cents);
                doc.track_mut(track_id)?.tune_offset_cents = if normalized == 0.0 {
                    None
                } else {
                    Some(normalized)
                };
                Ok(())
            }
            Self::SetTrackMidiProgram {
                track_id,
                new_program,
                ..
            } => {
                doc.track_mut(track_id)?.midi_program = *new_program;
                Ok(())
            }
            Self::SetTrackPolarity {
                track_id,
                new_invert,
                ..
            } => {
                doc.track_mut(track_id)?.invert_polarity =
                    if *new_invert { Some(true) } else { None };
                Ok(())
            }
            Self::SetTransportConfig { new_config, .. } => {
                doc.transport = *new_config;
                Ok(())
            }
            Self::SetAudioConfig { new_config, .. } => {
                doc.audio_config = *new_config;
                Ok(())
            }
            Self::SetRngSeed { new_seed, .. } => {
                doc.rng_seed = *new_seed;
                Ok(())
            }
            Self::SetTempo { new_bpm, .. } => {
                doc.bpm = *new_bpm;
                Ok(())
            }
            Self::SetTempoPoint { tick, new_bpm, .. } => {
                match new_bpm {
                    Some(bpm) => {
                        doc.tempo_map.insert(*tick, *bpm);
                    }
                    None => {
                        doc.tempo_map.remove(tick);
                    }
                }
                Ok(())
            }
            Self::SetAuthor { new_author, .. } => {
                doc.author = new_author.clone();
                Ok(())
            }
            Self::SetTitle { new_title, .. } => {
                doc.title = new_title.clone();
                Ok(())
            }
            Self::SetDescription {
                new_description, ..
            } => {
                doc.metadata.description = new_description.clone();
                Ok(())
            }
            Self::SetTags { new_tags, .. } => {
                doc.metadata.tags = new_tags.clone();
                Ok(())
            }
            Self::SetLyrics { new_lines, .. } => {
                doc.lyrics = new_lines.clone();
                Ok(())
            }
            Self::SetTimeSignature {
                new_time_signature, ..
            } => {
                doc.time_signature = *new_time_signature;
                Ok(())
            }
            Self::SetTimeSignaturePoint {
                tick,
                new_time_signature,
                ..
            } => {
                match new_time_signature {
                    Some(ts) => {
                        doc.time_signature_map.insert(*tick, *ts);
                    }
                    None => {
                        doc.time_signature_map.remove(tick);
                    }
                }
                Ok(())
            }
            Self::SetKeySignature {
                new_key_signature, ..
            } => {
                doc.key_signature = *new_key_signature;
                Ok(())
            }
            Self::RemoveAsset { asset_hash, .. } => {
                doc.assets.remove(asset_hash);
                Ok(())
            }
            Self::SetAsset {
                asset_hash,
                new_asset,
                ..
            } => {
                doc.assets.insert(asset_hash.clone(), new_asset.clone());
                Ok(())
            }
            Self::SetMacro {
                track_id,
                macro_index,
                new_val,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                if let Some(macro_parameter) = track.macros.get_mut(*macro_index) {
                    macro_parameter.value = *new_val;
                }
                Ok(())
            }
            Self::SetMacroMappings {
                track_id,
                macro_index,
                new_mappings,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                if let Some(macro_parameter) = track.macros.get_mut(*macro_index) {
                    macro_parameter.mappings = new_mappings.clone();
                }
                Ok(())
            }
            Self::SetTrackMacros {
                track_id,
                new_macros,
                ..
            } => {
                let track = doc.track_mut(track_id)?;
                track.macros = new_macros.clone();
                Ok(())
            }
            Self::SetAutomationPoint {
                target,
                point_id,
                new_point,
                ..
            } => {
                let bound_device_id = match target {
                    AutomationTarget::DeviceParam {
                        track_id,
                        slot_index,
                        ..
                    } => doc
                        .tracks
                        .get(track_id)
                        .and_then(|track| track.devices.get(*slot_index))
                        .map(|device| device.id),
                    _ => None,
                };
                let track = doc.track_mut(&target.track_id())?;
                let lane = track
                    .automation_lanes
                    .entry(*target)
                    .or_insert_with(|| AutomationLane::implicit(*target));
                if lane.bound_device_id.is_none() {
                    lane.bound_device_id = bound_device_id;
                }
                lane.points.insert(*point_id, *new_point);
                Ok(())
            }
            Self::RemoveAutomationPoint {
                target, point_id, ..
            } => {
                let track = doc.track_mut(&target.track_id())?;
                let mut drop_lane = false;
                if let Some(lane) = track.automation_lanes.get_mut(target) {
                    lane.points.remove(point_id);
                    drop_lane = lane.is_implicit();
                }
                if drop_lane {
                    track.automation_lanes.remove(target);
                }
                Ok(())
            }
            Self::SetAutomationLane {
                target, new_lane, ..
            } => {
                doc.track_mut(&target.track_id())?
                    .automation_lanes
                    .insert(*target, new_lane.clone());
                Ok(())
            }
            Self::RemoveAutomationLane { target, .. } => {
                doc.track_mut(&target.track_id())?
                    .automation_lanes
                    .remove(target);
                Ok(())
            }
            Self::SetSection {
                section_id,
                new_section,
                ..
            } => {
                doc.sections.insert(*section_id, new_section.clone());
                Ok(())
            }
            Self::RemoveSection { section_id, .. } => {
                doc.sections.remove(section_id);
                Ok(())
            }
            Self::SetScene {
                scene_id,
                new_scene,
                ..
            } => {
                doc.scenes.insert(*scene_id, new_scene.clone());
                Ok(())
            }
            Self::RemoveScene { scene_id, .. } => {
                doc.scenes.remove(scene_id);
                Ok(())
            }
            Self::AddPlaybackMarker { marker } => {
                doc.markers.push(marker.clone());
                doc.markers.sort_by_key(|m| (m.tick, m.id));
                Ok(())
            }
            Self::DeletePlaybackMarker { marker } => {
                doc.markers.retain(|m| m.id != marker.id);
                Ok(())
            }
            Self::RenamePlaybackMarker { id, new_label, .. } => {
                let marker = some_or_return!(
                    doc.markers.iter_mut().find(|m| m.id == *id),
                    Err(ModelError::op_state_mismatch(self.name()))
                );
                marker.label = new_label.clone();
                Ok(())
            }
            Self::SetChords { new_chords, .. } => {
                let mut sorted = new_chords.clone();
                sorted.sort_by_key(|c| (c.tick, c.id));
                doc.chords = sorted;
                Ok(())
            }
            Self::SetModRoute {
                route_id,
                new_route,
                ..
            } => {
                if let Some(slot) = doc.mod_routes.iter_mut().find(|r| r.id == *route_id) {
                    *slot = new_route.clone();
                } else {
                    doc.mod_routes.push(new_route.clone());
                }
                Ok(())
            }
            Self::RemoveModRoute { route_id, .. } => {
                doc.mod_routes.retain(|r| r.id != *route_id);
                Ok(())
            }
            Self::Batch { ops, .. } => {
                let mut applied = 0usize;
                for op in ops {
                    match op.apply(doc) {
                        Ok(()) => applied += 1,
                        Err(error) => {
                            for done in ops[..applied].iter().rev() {
                                done.apply_inverse(doc)?;
                            }
                            return Err(error);
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

/// 读取 [`AutomationTarget`] 指向的当前参数值。
pub(crate) fn read_param(
    doc: &YebanProjectV1,
    target: AutomationTarget,
) -> Result<f32, ModelError> {
    match target {
        AutomationTarget::TrackVolume { track_id } => Ok(doc.track(&track_id)?.volume_db),
        AutomationTarget::TrackPan { track_id } => Ok(doc.track(&track_id)?.pan),
        AutomationTarget::SendGain { .. } => Err(ModelError::AutomationTargetNotApplicable {
            detail: "send gain must be edited via Op::SetRoutingGain to preserve Option semantics",
        }),
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } => {
            let track = doc.track(&track_id)?;
            let device =
                track
                    .devices
                    .get(slot_index)
                    .ok_or(ModelError::device_slot_out_of_range(
                        slot_index,
                        track.devices.len(),
                    ))?;
            let param = device
                .params
                .get(param_index)
                .ok_or(ModelError::ParamIndexOutOfRange {
                    index: param_index,
                    len: device.params.len(),
                })?;
            Ok(param.value)
        }
        AutomationTarget::Macro {
            track_id,
            macro_index,
        } => read_macro(doc, &track_id, macro_index),
        AutomationTarget::MidiCc { .. } => Err(ModelError::AutomationTargetNotApplicable {
            detail: "MIDI CC has no static parameter: its value is the lane curve itself",
        }),
    }
}

/// 写入 [`AutomationTarget`] 指向的参数值。
fn write_param(
    doc: &mut YebanProjectV1,
    target: AutomationTarget,
    value: f32,
) -> Result<(), ModelError> {
    match target {
        AutomationTarget::TrackVolume { track_id } => {
            doc.track_mut(&track_id)?.volume_db = value;
            Ok(())
        }
        AutomationTarget::TrackPan { track_id } => {
            doc.track_mut(&track_id)?.pan = value;
            Ok(())
        }
        AutomationTarget::SendGain { .. } => Err(ModelError::AutomationTargetNotApplicable {
            detail: "send gain must be edited via Op::SetRoutingGain to preserve Option semantics",
        }),
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } => {
            let track = doc.track_mut(&track_id)?;
            let slot_count = track.devices.len();
            let device = track
                .devices
                .get_mut(slot_index)
                .ok_or(ModelError::device_slot_out_of_range(slot_index, slot_count))?;
            let param_count = device.params.len();
            let param =
                device
                    .params
                    .get_mut(param_index)
                    .ok_or(ModelError::ParamIndexOutOfRange {
                        index: param_index,
                        len: param_count,
                    })?;
            param.value = value;
            Ok(())
        }
        AutomationTarget::Macro {
            track_id,
            macro_index,
        } => {
            let track = doc.track_mut(&track_id)?;
            let macro_count = track.macros.len();
            let macro_parameter =
                track
                    .macros
                    .get_mut(macro_index)
                    .ok_or(ModelError::MacroIndexOutOfRange {
                        index: macro_index,
                        len: macro_count,
                    })?;
            macro_parameter.value = value;
            Ok(())
        }
        AutomationTarget::MidiCc { .. } => Err(ModelError::AutomationTargetNotApplicable {
            detail: "MIDI CC has no static parameter: write its lane points instead",
        }),
    }
}

/// 校验参数写入值是否落在该目标允许的范围内。
fn validate_param_value(target: AutomationTarget, value: f32) -> Result<(), ModelError> {
    if !value.is_finite() {
        return Err(ModelError::non_finite("param.value", f64::from(value)));
    }
    match target {
        AutomationTarget::TrackPan { .. } => {
            if !(-1.0..=1.0).contains(&value) {
                return Err(ModelError::PanOutOfRange { value });
            }
            Ok(())
        }
        AutomationTarget::TrackVolume { .. } | AutomationTarget::SendGain { .. } => {
            if !(crate::automation::NOMINAL_GAIN_MIN_DB..=crate::automation::NOMINAL_GAIN_MAX_DB)
                .contains(&value)
            {
                return Err(ModelError::GainOutOfRange { value });
            }
            Ok(())
        }
        AutomationTarget::Macro { .. } => validate_macro_value(value),
        _ => Ok(()),
    }
}

/// 读取宏位置。
fn read_macro(
    doc: &YebanProjectV1,
    track_id: &EntityId,
    macro_index: usize,
) -> Result<f32, ModelError> {
    Ok(read_macro_parameter(doc, track_id, macro_index)?.value)
}

/// 读一个宏参数的完整结构（[`read_macro`] 只取 `value`，这个取全部）。
fn read_macro_parameter<'a>(
    doc: &'a YebanProjectV1,
    track_id: &EntityId,
    macro_index: usize,
) -> Result<&'a crate::project::MacroParameter, ModelError> {
    let track = doc.track(track_id)?;
    track
        .macros
        .get(macro_index)
        .ok_or(ModelError::MacroIndexOutOfRange {
            index: macro_index,
            len: track.macros.len(),
        })
}

/// 校验宏位置范围。
fn validate_macro_value(value: f32) -> Result<(), ModelError> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(ModelError::MacroValueOutOfRange { value });
    }
    Ok(())
}

/// 泳道前置条件的归一化视图：隐式形状（无点 + 全默认属性）与"没有
/// 泳道"等价。显式创建的全默认泳道会落盘（回读 `exists=true`），但它
/// 与不存在逐位不可区分，故 `SetAutomationLane` / `RemoveAutomationLane`
/// 的前置条件两侧都经此视图比较——这样建/删全默认泳道、空泳道
/// `read_enabled` false→true、以及 `[建全默认泳道, 加点, 删点]` 的
/// 逆批次（删点自动回收隐式泳道后，逆序的删泳道面对的是不存在）
/// 都精确成立，同一逻辑只在此定义一次。
fn lane_precondition_view(lane: Option<&AutomationLane>) -> Option<&AutomationLane> {
    lane.filter(|lane| !lane.is_implicit())
}

/// 读取自动化点（`Ok(None)` 表示该目标/点当前不存在）。
fn read_automation_point<'a>(
    doc: &'a YebanProjectV1,
    target: &AutomationTarget,
    point_id: &EntityId,
) -> Result<Option<&'a AutomationPoint>, ModelError> {
    doc.track(&target.track_id())?;
    Ok(doc
        .automation_lane(target)
        .and_then(|lane| lane.points.get(point_id)))
}

/// Returns `true` if `id` is already assigned to any entity in `doc`
/// (matching `YebanProjectV1::validate_unique_entity_ids` namespaces).
fn collect_all_entity_ids_sorted(doc: &YebanProjectV1) -> Vec<EntityId> {
    let mut ids = Vec::with_capacity(
        1 + doc.tracks.len()
            + doc.clip_pool.len()
            + doc.sections.len()
            + doc.scenes.len()
            + doc.markers.len()
            + doc.routing_graph.edges.len()
            + doc.routing_graph.nodes.len(),
    );
    if !doc.id.is_nil() {
        ids.push(doc.id);
    }
    for track in doc.tracks.values() {
        ids.push(track.id);
        for d in &track.devices {
            ids.push(d.id);
        }
        for c in &track.lane_chains {
            for d in &c.devices {
                ids.push(d.id);
            }
        }
        ids.extend(track.clips.keys().copied());
        for lane in track.automation_lanes.values() {
            ids.extend(lane.points.keys().copied());
        }
    }
    for entry in doc.clip_pool.values() {
        ids.push(entry.id);
        if let ClipContent::Midi { notes } = &entry.content {
            ids.extend(notes.keys().copied());
        }
    }
    ids.extend(doc.sections.keys().copied());
    ids.extend(doc.scenes.keys().copied());
    for m in &doc.markers {
        ids.push(m.id);
    }
    ids.extend(doc.routing_graph.edges.keys().copied());
    ids.extend(doc.routing_graph.nodes.iter().copied());
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn build_frozen_clip_index(doc: &YebanProjectV1) -> (bool, BTreeSet<EntityId>) {
    let mut any_frozen = false;
    let mut frozen_clips = BTreeSet::new();
    for track in doc.tracks.values() {
        if track.is_frozen() {
            any_frozen = true;
            for placement in track.clips.values() {
                frozen_clips.insert(placement.clip_id);
            }
        }
    }
    (any_frozen, frozen_clips)
}

fn op_invalidates_frozen_cache(op: &Op) -> bool {
    matches!(
        op,
        Op::SetTrackFrozen { .. }
            | Op::AddClipPlacement { .. }
            | Op::RemoveClipPlacement { .. }
            | Op::MoveClipPlacementToTrack { .. }
            | Op::MergeClipPlacements { .. }
            | Op::AddTrack { .. }
            | Op::RemoveTrack { .. }
            | Op::Batch { .. }
    )
}

fn op_is_note_with_clip_check(op: &Op) -> Option<(EntityId, EntityId)> {
    match op {
        Op::AddNote {
            track_id, clip_id, ..
        }
        | Op::DeleteNote {
            track_id, clip_id, ..
        }
        | Op::MoveNote {
            track_id, clip_id, ..
        }
        | Op::ShiftClipNotes {
            track_id, clip_id, ..
        }
        | Op::ModifyNoteVelocity {
            track_id, clip_id, ..
        }
        | Op::SetNoteTiming {
            track_id, clip_id, ..
        }
        | Op::SetNoteExpression {
            track_id, clip_id, ..
        }
        | Op::SetNotePitchShape {
            track_id, clip_id, ..
        }
        | Op::SetNotePitchBendPoint {
            track_id, clip_id, ..
        }
        | Op::SetNoteDetune {
            track_id, clip_id, ..
        } => Some((*track_id, *clip_id)),
        _ => None,
    }
}

/// 批处理快速执行：缓存冻结片段集合与已存在实体 ID 表（G01 合规：纯 `Vec` + `BTreeSet`），
/// 将 `O(K · (T + P + E))` 降至 `O(E log E + K log E)`，且错误载荷与回滚语义完全一致。
fn apply_batch_fast(ops: &[Op], doc: &mut YebanProjectV1) -> Result<(), ModelError> {
    // Pure MoveTrack batches (trackOrder/moves proposals) validate
    // against one working order and land once, instead of recomputing
    // display order + normalizing per op (quadratic at 512 tracks,
    // T-FIX-2020344). Error semantics mirror the per-op precondition;
    // the document is untouched unless every op validates.
    if !ops.is_empty() && ops.iter().all(|op| matches!(op, Op::MoveTrack { .. })) {
        let mut order = doc.display_track_ids();
        for op in ops {
            let Op::MoveTrack {
                track_id,
                old_index,
                new_index,
            } = op
            else {
                unreachable!("checked above");
            };
            op.reject_if(*track_id == doc.master_bus_track_id && !track_id.is_nil())?;
            doc.track(track_id)?;
            let current = order
                .iter()
                .position(|id| id == track_id)
                .ok_or(ModelError::track_not_found(*track_id))?;
            op.reject_if(current != *old_index)?;
            op.reject_if(*new_index >= order.len())?;
            if *new_index == *old_index {
                return Err(ModelError::op_state_mismatch(op.name()));
            }
            let moved = order.remove(current);
            order.insert(*new_index, moved);
        }
        doc.set_track_order(order);
        return Ok(());
    }
    let new_auto_points = ops
        .iter()
        .filter(|op| {
            matches!(
                op,
                Op::SetAutomationPoint {
                    old_point: None,
                    ..
                }
            )
        })
        .count();
    let use_id_cache = new_auto_points >= 2;
    let mut id_cache: Option<(Vec<EntityId>, BTreeSet<EntityId>)> = None;
    let mut frozen_cache: Option<(bool, BTreeSet<EntityId>)> = None;
    let mut applied = 0usize;

    for op in ops {
        let result: Result<(), ModelError> = (|| {
            // Frozen target check (cached across note ops).
            if let Some((track_id, clip_id)) = op_is_note_with_clip_check(op) {
                if doc.tracks.get(&track_id).is_some_and(TrackV3::is_frozen) {
                    return Err(ModelError::FrozenTrack {
                        track_id,
                        op: op.name(),
                        detail: "frozen tracks only accept mix changes (mute/solo, volume/pan/send-gain parameters), rename/colour/folder/arm changes, MoveTrack/SetTrackDelay/SetTrackPolarity and SetTrackFrozen; unfreeze first to edit content",
                    });
                }
                let (any_frozen, frozen_clips) =
                    frozen_cache.get_or_insert_with(|| build_frozen_clip_index(doc));
                if *any_frozen && frozen_clips.contains(&clip_id) {
                    // Fall back to exact check_frozen_target to preserve identical first track_id payload.
                    op.check_frozen_target(doc)?;
                }
            } else {
                op.check_frozen_target(doc)?;
            }

            // Fast precondition for `SetAutomationPoint { old_point: None }` when batched.
            if use_id_cache
                && let Op::SetAutomationPoint {
                    target,
                    point_id,
                    old_point: None,
                    new_point,
                } = op
            {
                op.reject_if(new_point.id != *point_id)?;
                target.validate_against(doc)?;
                new_point.validate()?;
                op.reject_if(read_automation_point(doc, target, point_id)?.is_some())?;
                let (base_ids, added_ids) = id_cache
                    .get_or_insert_with(|| (collect_all_entity_ids_sorted(doc), BTreeSet::new()));
                if base_ids.binary_search(point_id).is_ok() || added_ids.contains(point_id) {
                    return Err(ModelError::duplicate_entity_id(*point_id));
                }
                op.commit(doc)?;
                added_ids.insert(*point_id);
                return Ok(());
            }

            op.precondition(doc)?;
            op.commit(doc)?;
            if op_invalidates_frozen_cache(op) {
                frozen_cache = None;
            }
            if use_id_cache {
                match op {
                    Op::SetAutomationPoint {
                        point_id,
                        old_point: Some(_),
                        ..
                    } => {
                        if let Some((_, added)) = &mut id_cache {
                            added.insert(*point_id);
                        }
                    }
                    Op::SetAutomationPoint { .. } => {}
                    _ => {
                        id_cache = None;
                    }
                }
            }
            Ok(())
        })();

        match result {
            Ok(()) => applied += 1,
            Err(error) => {
                for done in ops[..applied].iter().rev() {
                    done.apply_inverse(doc)?;
                }
                return Err(error);
            }
        }
    }
    Ok(())
}

fn entity_id_exists_in_project(doc: &YebanProjectV1, id: EntityId) -> bool {
    if !doc.id.is_nil() && doc.id == id {
        return true;
    }
    for track in doc.tracks.values() {
        if track.id == id
            || track.devices.iter().any(|d| d.id == id)
            || track
                .lane_chains
                .iter()
                .any(|c| c.devices.iter().any(|d| d.id == id))
            || track.clips.contains_key(&id)
            || track
                .automation_lanes
                .values()
                .any(|l| l.points.contains_key(&id))
        {
            return true;
        }
    }
    for entry in doc.clip_pool.values() {
        if entry.id == id {
            return true;
        }
        if let ClipContent::Midi { notes } = &entry.content
            && notes.contains_key(&id)
        {
            return true;
        }
    }
    doc.sections.contains_key(&id)
        || doc.scenes.contains_key(&id)
        || doc.markers.iter().any(|m| m.id == id)
        || doc.routing_graph.edges.contains_key(&id)
        || doc.routing_graph.nodes.contains(&id)
}

#[cfg(test)]
mod pitch_bend_point_tests {
    use std::collections::BTreeMap;
    use std::str::FromStr;

    use super::*;

    fn fixture() -> (YebanProjectV1, EntityId, EntityId, EntityId) {
        let track_id = EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P1F9").expect("track ulid");
        let clip_id = EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P1G6").expect("clip ulid");
        let note_id = EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P1H3").expect("note ulid");
        let mut note = MidiNote::new(note_id, 0, 60, 960);
        note.pitch_bend_curve = vec![(960, 100)];
        let mut notes = BTreeMap::new();
        notes.insert(note_id, note);
        let mut doc = YebanProjectV1::default();
        doc.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: "Lead".to_owned(),
                ..TrackV3::default()
            },
        );
        doc.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "clip".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        (doc, track_id, clip_id, note_id)
    }

    fn point_op(
        track_id: EntityId,
        clip_id: EntityId,
        note_id: EntityId,
        tick: u64,
        old_cents: Option<i16>,
        new_cents: Option<i16>,
    ) -> StampedOp {
        StampedOp::user_ui(
            1,
            Op::SetNotePitchBendPoint {
                track_id,
                clip_id,
                note_id,
                tick,
                old_cents,
                new_cents,
            },
        )
    }

    #[test]
    fn apply_without_validate_rejects_deleting_absent_pitch_bend_point() {
        let (mut doc, track_id, clip_id, note_id) = fixture();
        // 绕过上层 validate 直接 apply 注入：old/new 均为 None 且 tick 不在
        // 曲线上。apply 的 precondition 先响亮拒绝（ModelError，不 panic）。
        let op = point_op(track_id, clip_id, note_id, 480, None, None);
        assert_eq!(
            op.apply(&mut doc),
            Err(ModelError::OpStateMismatch {
                op: "SetNotePitchBendPoint"
            })
        );
        // commit 层本身也必须对任意输入总：绕过 precondition 直达 commit
        // 时返回 PitchBendPointNotFound，而不是 unreachable! panic。
        assert_eq!(
            op.op.commit(&mut doc),
            Err(ModelError::PitchBendPointNotFound { tick: 480 })
        );
        // 失败不得改动曲线。
        assert_eq!(
            doc.note(&clip_id, &note_id).expect("note").pitch_bend_curve,
            vec![(960, 100)]
        );
    }

    #[test]
    fn pitch_bend_point_add_modify_delete_still_work() {
        let (mut doc, track_id, clip_id, note_id) = fixture();
        point_op(track_id, clip_id, note_id, 480, None, Some(-50))
            .apply(&mut doc)
            .expect("add");
        point_op(track_id, clip_id, note_id, 960, Some(100), Some(200))
            .apply(&mut doc)
            .expect("modify");
        point_op(track_id, clip_id, note_id, 480, Some(-50), None)
            .apply(&mut doc)
            .expect("delete");
        assert_eq!(
            doc.note(&clip_id, &note_id).expect("note").pitch_bend_curve,
            vec![(960, 200)]
        );
    }
}

#[cfg(test)]
mod frozen_guard_content_op_tests {
    use std::collections::BTreeMap;
    use std::str::FromStr;

    use super::*;

    /// 一条轨 + 一个音频片段池条目 + 一个摆放；`frozen` 控制冻结位。
    fn fixture(frozen: bool) -> (YebanProjectV1, EntityId, EntityId, EntityId) {
        let track_id = EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P1F9").expect("track ulid");
        let clip_id = EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P1G6").expect("clip ulid");
        let placement_id =
            EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P1H3").expect("placement ulid");
        let mut clips = BTreeMap::new();
        clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                ..ClipPlacement::default()
            },
        );
        let mut doc = YebanProjectV1::default();
        doc.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: "Lead".to_owned(),
                clips,
                frozen: frozen.then_some(true),
                ..TrackV3::default()
            },
        );
        doc.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "clip".to_owned(),
                content: ClipContent::Audio {
                    asset: AssetHash::of_bytes(b"t2019837"),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        (doc, track_id, clip_id, placement_id)
    }

    fn content_ops(track_id: EntityId, clip_id: EntityId, placement_id: EntityId) -> Vec<Op> {
        vec![
            Op::SetClipPlacementSourceStart {
                track_id,
                placement_id,
                old_source_start_samples: None,
                new_source_start_samples: Some(480),
            },
            Op::SetClipAudioTransform {
                clip_id,
                old_stretch_ratio: 1.0,
                old_pitch_shift_cents: 0.0,
                new_stretch_ratio: 1.5,
                new_pitch_shift_cents: 100.0,
            },
            Op::SetClipAudioExtras {
                clip_id,
                old_reverse: false,
                old_pan: 0.0,
                old_send_db: -60.0,
                new_reverse: true,
                new_pan: 0.5,
                new_send_db: -12.0,
            },
        ]
    }

    #[test]
    fn frozen_track_rejects_source_start_transform_and_extras() {
        let (mut doc, track_id, clip_id, placement_id) = fixture(true);
        for op in content_ops(track_id, clip_id, placement_id) {
            let name = op.name();
            match op.apply(&mut doc) {
                Err(ModelError::FrozenTrack { op: got, .. }) => assert_eq!(got, name),
                other => panic!("{name} on frozen track must be FrozenTrack, got {other:?}"),
            }
        }
    }

    #[test]
    fn apply_inverse_bypasses_frozen_guard_for_undo() {
        let (mut doc, track_id, _clip_id, _placement_id) = fixture(false);
        let aux = TrackV3 {
            id: EntityId::new(),
            name: "Aux".to_owned(),
            kind: TrackKind::AuxReturn,
            ..TrackV3::default()
        };
        let aux_id = aux.id;
        Op::AddTrack {
            track: aux,
            index: Some(0),
        }
        .apply(&mut doc)
        .expect("add aux");
        doc.routing_graph.nodes.push(track_id);
        doc.routing_graph.nodes.push(aux_id);
        let edge = crate::RoutingEdge {
            id: EntityId::new(),
            source_node: track_id,
            destination_node: aux_id,
            kind: crate::RoutingKind::SendToAux,
            gain_db: Some(0.0),
            source_lane: None,
            dest_lane: None,
        };
        let connect = Op::ConnectRouting { edge };
        connect.apply(&mut doc).expect("connect send");
        // Freeze the source track, then undo ConnectRouting — must NOT deadlock with FrozenTrack.
        doc.tracks.get_mut(&track_id).expect("track").frozen = Some(true);
        connect
            .apply_inverse(&mut doc)
            .expect("undoing edge touching frozen track must succeed");
        assert!(!doc.routing_graph.edges.contains_key(&edge.id));
    }

    #[test]
    fn unfrozen_track_accepts_source_start_transform_and_extras() {
        let (mut doc, track_id, clip_id, placement_id) = fixture(false);
        for op in content_ops(track_id, clip_id, placement_id) {
            let name = op.name();
            op.apply(&mut doc)
                .unwrap_or_else(|e| panic!("{name} on unfrozen track must pass, got {e:?}"));
        }
    }
}

#[cfg(test)]
mod playback_marker_tick_tests {
    use super::*;

    #[test]
    fn adding_marker_on_occupied_tick_is_rejected() {
        let mut project = YebanProjectV1::default();
        let first = PlaybackMarker {
            id: EntityId::new(),
            tick: 960,
            label: "A".to_owned(),
        };
        Op::AddPlaybackMarker {
            marker: first.clone(),
        }
        .apply(&mut project)
        .expect("首条标记");
        let duplicate = PlaybackMarker {
            id: EntityId::new(),
            tick: 960,
            label: "B".to_owned(),
        };
        let error = Op::AddPlaybackMarker { marker: duplicate }
            .apply(&mut project)
            .expect_err("同 tick 第二条标记必须拒绝，避免被最后一条遮盖");
        assert!(matches!(
            error,
            ModelError::PlaybackMarkerTickOccupied { tick: 960 }
        ));
        assert_eq!(project.markers.len(), 1);
    }

    /// T-FIX-2020635：重名/超长/空名标记在模型层响亮拒绝（GUI 与 MCP
    /// 同一口径）；删除后重编号的升序 Rename 序列可顺序 apply。
    #[test]
    fn marker_label_duplicate_long_and_empty_are_rejected() {
        let mut project = YebanProjectV1::default();
        let first = PlaybackMarker {
            id: EntityId::new(),
            tick: 288,
            label: "Marker 1".to_owned(),
        };
        let second = PlaybackMarker {
            id: EntityId::new(),
            tick: 421,
            label: "Marker 2".to_owned(),
        };
        for marker in [first.clone(), second.clone()] {
            Op::AddPlaybackMarker { marker }
                .apply(&mut project)
                .expect("seed markers");
        }
        // 跨 tick 重名 rename 拒绝并指明冲突 tick，原名不变。
        let error = Op::RenamePlaybackMarker {
            id: second.id,
            old_label: "Marker 2".to_owned(),
            new_label: "Marker 1".to_owned(),
        }
        .apply(&mut project)
        .expect_err("duplicate label must be rejected");
        assert!(matches!(
            error,
            ModelError::PlaybackMarkerLabelDuplicate { tick: 288, .. }
        ));
        assert_eq!(project.markers[1].label, "Marker 2");
        // 200 字超长拒绝并给上限。
        let error = Op::RenamePlaybackMarker {
            id: second.id,
            old_label: "Marker 2".to_owned(),
            new_label: "A".repeat(200),
        }
        .apply(&mut project)
        .expect_err("overlong label must be rejected");
        assert!(matches!(
            error,
            ModelError::PlaybackMarkerLabelTooLong {
                chars: 200,
                max: MARKER_LABEL_MAX_CHARS
            }
        ));
        // 空名/纯空白拒绝（T-FIX-2021352：GUI 空名 Enter 须与纯空格
        // 同一口径响亮拒绝），原名不变。零宽名/含零宽字符名同理
        // （T-FIX-2021354：GUI 据此给具体原因，不再泛化提示）。
        for blank in ["", "  ", "\u{200b}", "\u{200b}\u{feff}", "A\u{200b}"] {
            assert!(
                Op::RenamePlaybackMarker {
                    id: second.id,
                    old_label: "Marker 2".to_owned(),
                    new_label: blank.to_owned(),
                }
                .apply(&mut project)
                .is_err(),
                "blank or zero-width label {blank:?} must be rejected"
            );
            assert_eq!(project.markers[1].label, "Marker 2");
        }
        // 新增重名同样拒绝。
        assert!(matches!(
            Op::AddPlaybackMarker {
                marker: PlaybackMarker {
                    id: EntityId::new(),
                    tick: 555,
                    label: "Marker 1".to_owned(),
                },
            }
            .apply(&mut project),
            Err(ModelError::PlaybackMarkerLabelDuplicate { tick: 288, .. })
        ));
        // 删除 Marker 1 后升序重编号 Marker 2 -> Marker 1 可 apply。
        Op::DeletePlaybackMarker { marker: first }
            .apply(&mut project)
            .expect("delete first");
        Op::RenamePlaybackMarker {
            id: second.id,
            old_label: "Marker 2".to_owned(),
            new_label: "Marker 1".to_owned(),
        }
        .apply(&mut project)
        .expect("renumber after delete");
        assert_eq!(project.markers[0].label, "Marker 1");
        // 正常改名成功落盘（T-FIX-2021352 三条路径之正常路径）。
        Op::RenamePlaybackMarker {
            id: second.id,
            old_label: "Marker 1".to_owned(),
            new_label: "Intro".to_owned(),
        }
        .apply(&mut project)
        .expect("normal rename");
        assert_eq!(project.markers[0].label, "Intro");
    }

    /// T-FIX-2021353 (ISS-MYCGHFCT-EA4142)：首尾空格不得绕过重名守卫。
    /// trim 后重名按重名拒绝；带首尾空格的非重名也不落盘（响亮拒绝，
    /// 避免列表出现不可区分行）；正常改名照常通过。
    #[test]
    fn marker_label_whitespace_padded_duplicate_is_rejected() {
        let mut project = YebanProjectV1::default();
        let first = PlaybackMarker {
            id: EntityId::new(),
            tick: 288,
            label: "Marker 1".to_owned(),
        };
        let second = PlaybackMarker {
            id: EntityId::new(),
            tick: 421,
            label: "Marker 2".to_owned(),
        };
        for marker in [first, second.clone()] {
            Op::AddPlaybackMarker { marker }
                .apply(&mut project)
                .expect("seed markers");
        }
        // 首尾空格重名 rename：按重名拒绝并指明冲突 tick，原名不变。
        let error = Op::RenamePlaybackMarker {
            id: second.id,
            old_label: "Marker 2".to_owned(),
            new_label: " Marker 1 ".to_owned(),
        }
        .apply(&mut project)
        .expect_err("whitespace-padded duplicate must be rejected");
        assert!(matches!(
            error,
            ModelError::PlaybackMarkerLabelDuplicate { tick: 288, .. }
        ));
        assert_eq!(project.markers[1].label, "Marker 2");
        // 首尾空格新增重名同样拒绝。
        assert!(matches!(
            Op::AddPlaybackMarker {
                marker: PlaybackMarker {
                    id: EntityId::new(),
                    tick: 555,
                    label: "  Marker 1".to_owned(),
                },
            }
            .apply(&mut project),
            Err(ModelError::PlaybackMarkerLabelDuplicate { tick: 288, .. })
        ));
        // 带首尾空格的非重名不落盘，响亮拒绝。
        assert!(
            Op::RenamePlaybackMarker {
                id: second.id,
                old_label: "Marker 2".to_owned(),
                new_label: " Intro ".to_owned(),
            }
            .apply(&mut project)
            .is_err()
        );
        assert_eq!(project.markers[1].label, "Marker 2");
        // 正常改名照常通过。
        Op::RenamePlaybackMarker {
            id: second.id,
            old_label: "Marker 2".to_owned(),
            new_label: "Intro".to_owned(),
        }
        .apply(&mut project)
        .expect("plain rename");
        assert_eq!(project.markers[1].label, "Intro");
    }
}

#[cfg(test)]
mod section_overlap_tests {
    use super::*;

    #[test]
    fn overlapping_sections_are_rejected() {
        let mut project = YebanProjectV1::default();
        let first_id = EntityId::new();
        Op::SetSection {
            section_id: first_id,
            old_section: None,
            new_section: crate::project::SectionV3 {
                id: first_id,
                name: "A".to_owned(),
                start_tick: 0,
                end_tick: 1920,
                color: None,
            },
        }
        .apply(&mut project)
        .expect("first section");
        let second_id = EntityId::new();
        let error = Op::SetSection {
            section_id: second_id,
            old_section: None,
            new_section: crate::project::SectionV3 {
                id: second_id,
                name: "B".to_owned(),
                start_tick: 1440,
                end_tick: 2880,
                color: None,
            },
        }
        .apply(&mut project)
        .expect_err("overlapping section must be rejected");
        assert!(matches!(
            error,
            ModelError::SectionOverlap { existing, .. } if existing == first_id
        ));
        assert_eq!(project.sections.len(), 1);
    }
}

#[cfg(test)]
mod clip_loop_bounds_tests {
    use super::*;

    #[test]
    fn loop_end_beyond_placement_duration_is_rejected() {
        let mut placement = ClipPlacement {
            duration_ticks: 960,
            ..ClipPlacement::default()
        };
        placement.loop_config = LoopConfig {
            enabled: true,
            start_tick: 0,
            end_tick: 960,
        };
        placement.validate().expect("loop end == duration is valid");
        placement.loop_config.end_tick = 1920;
        assert!(matches!(
            placement.validate(),
            Err(ModelError::ClipLoopOutOfRange {
                start_tick: 0,
                end_tick: 1920,
                duration_ticks: 960
            })
        ));
    }
}

#[cfg(test)]
mod display_name_tests {
    use super::*;

    #[test]
    fn track_and_clip_names_reject_blank_and_invisible_values() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        Op::AddTrack {
            track: crate::project::TrackV3 {
                id: track_id,
                name: "Track".to_owned(),
                ..crate::project::TrackV3::default()
            },
            index: None,
        }
        .apply(&mut project)
        .expect("add track");
        let device_id = EntityId::new();
        Op::InsertDevice {
            track_id,
            slot_index: 0,
            device: crate::project::DeviceDefinition {
                id: device_id,
                name: "Device".to_owned(),
                ..crate::project::DeviceDefinition::default()
            },
        }
        .apply(&mut project)
        .expect("insert device");
        let clip_id = EntityId::new();
        Op::AddClip {
            clip: crate::project::ClipPoolEntry {
                id: clip_id,
                name: "Clip".to_owned(),
                content: crate::project::ClipContent::Midi {
                    notes: std::collections::BTreeMap::new(),
                },
            },
        }
        .apply(&mut project)
        .expect("add clip");
        for bad in ["", "   ", "ok\u{200B}bad"] {
            let track_error = Op::SetTrackName {
                track_id,
                old_name: "Track".to_owned(),
                new_name: bad.to_owned(),
            }
            .apply(&mut project)
            .expect_err("invalid track name must be rejected");
            assert!(matches!(
                track_error,
                ModelError::InvalidDisplayName {
                    field: "track.name"
                }
            ));
            let clip_error = Op::SetClipName {
                clip_id,
                old_name: "Clip".to_owned(),
                new_name: bad.to_owned(),
            }
            .apply(&mut project)
            .expect_err("invalid clip name must be rejected");
            assert!(matches!(
                clip_error,
                ModelError::InvalidDisplayName { field: "clip.name" }
            ));
            let device_error = Op::SetDeviceName {
                track_id,
                device_id,
                old_name: "Device".to_owned(),
                new_name: bad.to_owned(),
            }
            .apply(&mut project)
            .expect_err("invalid device name must be rejected");
            assert!(matches!(
                device_error,
                ModelError::InvalidDisplayName {
                    field: "device.name"
                }
            ));
            let insert_error = Op::InsertDevice {
                track_id,
                slot_index: 1,
                device: crate::project::DeviceDefinition {
                    id: EntityId::new(),
                    name: bad.to_owned(),
                    ..crate::project::DeviceDefinition::default()
                },
            }
            .apply(&mut project)
            .expect_err("invalid inserted device name must be rejected");
            assert!(matches!(
                insert_error,
                ModelError::InvalidDisplayName {
                    field: "device.name"
                }
            ));
        }
        assert_eq!(project.tracks[&track_id].name, "Track");
        assert_eq!(project.clip_pool[&clip_id].name, "Clip");
        assert_eq!(project.tracks[&track_id].devices[0].name, "Device");
    }

    #[test]
    fn creating_track_clip_section_or_scene_with_blank_name_is_rejected() {
        let mut project = YebanProjectV1::default();
        for bad in ["", " ", "x\u{200B}y"] {
            let track_error = Op::AddTrack {
                track: crate::project::TrackV3 {
                    id: EntityId::new(),
                    name: bad.to_owned(),
                    ..crate::project::TrackV3::default()
                },
                index: None,
            }
            .apply(&mut project)
            .expect_err("blank track creation name must be rejected");
            assert!(matches!(
                track_error,
                ModelError::InvalidDisplayName {
                    field: "track.name"
                }
            ));
            let clip_error = Op::AddClip {
                clip: crate::project::ClipPoolEntry {
                    id: EntityId::new(),
                    name: bad.to_owned(),
                    content: crate::project::ClipContent::Midi {
                        notes: std::collections::BTreeMap::new(),
                    },
                },
            }
            .apply(&mut project)
            .expect_err("blank clip creation name must be rejected");
            assert!(matches!(
                clip_error,
                ModelError::InvalidDisplayName { field: "clip.name" }
            ));
            let section_id = EntityId::new();
            let section_error = Op::SetSection {
                section_id,
                old_section: None,
                new_section: crate::project::SectionV3 {
                    id: section_id,
                    name: bad.to_owned(),
                    start_tick: 0,
                    end_tick: 960,
                    color: None,
                },
            }
            .apply(&mut project)
            .expect_err("blank section name must be rejected");
            assert!(matches!(
                section_error,
                ModelError::InvalidDisplayName {
                    field: "section.name"
                }
            ));
            let scene_id = EntityId::new();
            let scene_error = Op::SetScene {
                scene_id,
                old_scene: None,
                new_scene: crate::project::SceneV3 {
                    id: scene_id,
                    name: bad.to_owned(),
                    tempo: None,
                    color: None,
                    slots: std::collections::BTreeMap::new(),
                },
            }
            .apply(&mut project)
            .expect_err("blank scene name must be rejected");
            assert!(matches!(
                scene_error,
                ModelError::InvalidDisplayName {
                    field: "scene.name"
                }
            ));
        }
        assert!(project.tracks.is_empty());
        assert!(project.clip_pool.is_empty());
        assert!(project.sections.is_empty());
        assert!(project.scenes.is_empty());
    }

    #[test]
    fn title_and_author_reject_control_chars_but_allow_empty() {
        let mut project = YebanProjectV1::default();
        let title_error = Op::SetTitle {
            old_title: project.title.clone(),
            new_title: "Bad\u{1}Title".to_owned(),
        }
        .apply(&mut project)
        .expect_err("control char in title must be rejected");
        assert!(matches!(
            title_error,
            ModelError::InvalidDisplayName { field: "title" }
        ));
        let author_error = Op::SetAuthor {
            old_author: String::new(),
            new_author: "A\u{200B}B".to_owned(),
        }
        .apply(&mut project)
        .expect_err("zero-width char in author must be rejected");
        assert!(matches!(
            author_error,
            ModelError::InvalidDisplayName { field: "author" }
        ));
        Op::SetAuthor {
            old_author: String::new(),
            new_author: String::new(),
        }
        .apply(&mut project)
        .expect("empty author stays allowed");
    }
}

#[cfg(test)]
mod clip_solo_tests {
    use super::*;

    #[test]
    fn clip_solo_mutes_other_placements_and_can_be_toggled_back() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        Op::AddTrack {
            track: crate::project::TrackV3 {
                id: track_id,
                name: "Track".to_owned(),
                ..crate::project::TrackV3::default()
            },
            index: None,
        }
        .apply(&mut project)
        .expect("add track");
        let clip_id = EntityId::new();
        Op::AddClip {
            clip: crate::project::ClipPoolEntry {
                id: clip_id,
                name: "Clip".to_owned(),
                content: crate::project::ClipContent::Midi {
                    notes: std::collections::BTreeMap::new(),
                },
            },
        }
        .apply(&mut project)
        .expect("add clip");
        let mut placements = Vec::new();
        for start in [0_u64, 960] {
            let placement = ClipPlacement {
                id: EntityId::new(),
                clip_id,
                start_tick: start,
                ..ClipPlacement::default()
            };
            Op::AddClipPlacement {
                track_id,
                placement,
            }
            .apply(&mut project)
            .expect("add placement");
            placements.push(placement);
        }
        let solo = Op::SetClipPlacementSolo {
            track_id,
            placement_id: placements[0].id,
            old_solo: false,
            new_solo: true,
        };
        solo.apply(&mut project).expect("solo placement");
        assert!(project.any_clip_solo());
        let first = project.tracks[&track_id].clips[&placements[0].id];
        let second = project.tracks[&track_id].clips[&placements[1].id];
        assert!(project.placement_is_audible(&first));
        assert!(!project.placement_is_audible(&second));
        solo.apply_inverse(&mut project).expect("unsolo placement");
        assert!(!project.any_clip_solo());
        let second = project.tracks[&track_id].clips[&placements[1].id];
        assert!(project.placement_is_audible(&second));
    }

    #[test]
    fn move_clip_to_missing_track_preserves_source_track() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        Op::AddTrack {
            track: crate::project::TrackV3 {
                id: track_id,
                name: "Src".to_owned(),
                ..crate::project::TrackV3::default()
            },
            index: None,
        }
        .apply(&mut project)
        .expect("add track");
        let clip_id = EntityId::new();
        Op::AddClip {
            clip: crate::project::ClipPoolEntry {
                id: clip_id,
                name: "Clip".to_owned(),
                content: crate::project::ClipContent::Midi {
                    notes: std::collections::BTreeMap::new(),
                },
            },
        }
        .apply(&mut project)
        .expect("add clip");
        let placement = ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick: 0,
            ..ClipPlacement::default()
        };
        let placement_id = placement.id;
        Op::AddClipPlacement {
            track_id,
            placement,
        }
        .apply(&mut project)
        .expect("add placement");

        let missing_track = EntityId::new();
        let op = Op::MoveClipPlacementToTrack {
            from_track: track_id,
            to_track: missing_track,
            placement_id,
            old_start_tick: 0,
            new_start_tick: 960,
        };
        let err = op.apply(&mut project);
        assert!(err.is_err(), "moving to missing track must fail");
        assert!(
            project.tracks[&track_id].clips.contains_key(&placement_id),
            "source placement must remain intact on failure"
        );
    }
}

#[cfg(test)]
mod compact_ops_tests {
    use super::{Op, OpOrigin, StampedOp, compact_ops};
    use crate::ids::EntityId;

    #[derive(serde::Serialize, serde::Deserialize)]
    struct Wrapper {
        #[serde(with = "compact_ops")]
        ops: Vec<StampedOp>,
    }

    fn id(n: usize) -> EntityId {
        format!("{n:026}").parse().expect("entity id")
    }

    fn batch_stamped(ops: Vec<Op>) -> Vec<StampedOp> {
        vec![StampedOp {
            origin: OpOrigin::McpEdit {
                agent_name: "compact-test".to_owned(),
            },
            timestamp: 12345,
            op: Op::Batch {
                ops,
                description: "batch".to_owned(),
            },
        }]
    }

    #[test]
    fn compact_gain_and_fade_roundtrip_and_legacy_read() {
        let mut gain = Vec::new();
        let mut fade = Vec::new();
        for i in 0..512 {
            gain.push(Op::SetClipGain {
                clip_id: id(1_000 + i),
                old_gain_db: -3.0,
                new_gain_db: -3.5 - (i % 3) as f32,
            });
            fade.push(Op::SetClipPlacementFade {
                track_id: id(1),
                placement_id: id(10_000 + i),
                old_fade_in_ticks: if i % 2 == 0 { None } else { Some(480) },
                old_fade_out_ticks: None,
                new_fade_in_ticks: Some(960),
                new_fade_out_ticks: Some(240),
            });
        }
        let gain_batch = batch_stamped(gain.clone());
        let fade_batch = batch_stamped(fade.clone());
        let origin = OpOrigin::McpProposal {
            proposal_id: id(7),
            agent_name: "yeban-mcp".to_owned(),
        };
        let gain_flat: Vec<StampedOp> = gain
            .into_iter()
            .map(|op| StampedOp {
                origin: origin.clone(),
                timestamp: 0,
                op,
            })
            .collect();
        let fade_flat: Vec<StampedOp> = fade
            .into_iter()
            .map(|op| StampedOp {
                origin: origin.clone(),
                timestamp: 0,
                op,
            })
            .collect();
        for ops in [gain_batch, fade_batch, gain_flat, fade_flat] {
            let legacy = serde_json::to_vec(&ops).expect("legacy");
            let wrapper = Wrapper { ops: ops.clone() };
            let compact = serde_json::to_vec(&wrapper).expect("compact");
            let value: serde_json::Value = serde_json::from_slice(&compact).expect("json");
            assert_eq!(value["ops"]["$compactOps"], 1, "{value}");
            assert!(
                compact.len() * 4 < legacy.len(),
                "compact should be much smaller: compact={} legacy={}",
                compact.len(),
                legacy.len()
            );
            let decoded: Wrapper = serde_json::from_slice(&compact).expect("decode compact");
            assert_eq!(decoded.ops, wrapper.ops);
            let legacy_wrapper = serde_json::json!({"ops": ops});
            let from_legacy: Wrapper =
                serde_json::from_value(legacy_wrapper).expect("decode legacy");
            assert_eq!(from_legacy.ops, ops);
        }
    }

    #[test]
    fn compact_batch_ops_roundtrip_and_compress() {
        use crate::project::AutomationTarget;
        let origin = OpOrigin::McpEdit {
            agent_name: "compact-test".to_owned(),
        };
        let wrap = |ops: Vec<Op>| -> Vec<StampedOp> {
            vec![StampedOp {
                origin: origin.clone(),
                timestamp: 42,
                op: Op::Batch {
                    ops,
                    description: "batch".to_owned(),
                },
            }]
        };
        let n = 32_usize;
        let cases: Vec<(&str, Vec<StampedOp>)> = vec![
            (
                "SetTrackMute",
                wrap(
                    (0..n)
                        .map(|i| Op::SetTrackMute {
                            track_id: id(100 + i),
                            old_mute: i % 2 == 0,
                            new_mute: i % 2 != 0,
                        })
                        .collect(),
                ),
            ),
            (
                "SetTrackSolo",
                wrap(
                    (0..n)
                        .map(|i| Op::SetTrackSolo {
                            track_id: id(200 + i),
                            old_solo: false,
                            new_solo: i % 3 == 0,
                        })
                        .collect(),
                ),
            ),
            (
                "SetTrackColor",
                wrap(
                    (0..n)
                        .map(|i| Op::SetTrackColor {
                            track_id: id(300 + i),
                            old_color: None,
                            new_color: Some(if i % 2 == 0 {
                                "#2C3A63".to_owned()
                            } else {
                                "#A34521".to_owned()
                            }),
                        })
                        .collect(),
                ),
            ),
            (
                "SetDeviceBypassed",
                wrap(
                    (0..n)
                        .map(|i| Op::SetDeviceBypassed {
                            track_id: id(400 + i),
                            device_id: id(500 + i),
                            old_bypassed: false,
                            new_bypassed: true,
                        })
                        .collect(),
                ),
            ),
            (
                "SetClipPlacementMuted",
                wrap(
                    (0..n)
                        .map(|i| Op::SetClipPlacementMuted {
                            track_id: id(1),
                            placement_id: id(600 + i),
                            old_muted: false,
                            new_muted: true,
                        })
                        .collect(),
                ),
            ),
            (
                "SetRoutingGain",
                wrap(
                    (0..n)
                        .map(|i| Op::SetRoutingGain {
                            edge_id: id(700 + i),
                            old_gain_db: None,
                            new_gain_db: Some(-6.0),
                        })
                        .collect(),
                ),
            ),
            (
                "SetParam.DeviceParam",
                wrap(
                    (0..n)
                        .map(|i| Op::SetParam {
                            target: AutomationTarget::DeviceParam {
                                track_id: id(800 + i),
                                slot_index: 0,
                                param_index: i % 4,
                            },
                            old_val: 0.25,
                            new_val: 0.75,
                        })
                        .collect(),
                ),
            ),
            (
                "SetParam.TrackVolume",
                wrap(
                    (0..n)
                        .map(|i| Op::SetParam {
                            target: AutomationTarget::TrackVolume {
                                track_id: id(900 + i),
                            },
                            old_val: 0.0,
                            new_val: -3.0,
                        })
                        .collect(),
                ),
            ),
            (
                "SetParam.TrackPan",
                wrap(
                    (0..n)
                        .map(|i| Op::SetParam {
                            target: AutomationTarget::TrackPan {
                                track_id: id(1000 + i),
                            },
                            old_val: 0.0,
                            new_val: 0.5,
                        })
                        .collect(),
                ),
            ),
        ];

        for (expected_kind, ops) in cases {
            let legacy = serde_json::to_vec(&ops).expect("legacy");
            let wrapper = Wrapper { ops: ops.clone() };
            let compact = serde_json::to_vec(&wrapper).expect("compact");
            let value: serde_json::Value = serde_json::from_slice(&compact).expect("json");
            assert_eq!(value["ops"]["$compactOps"], 1, "{expected_kind}: {value}");
            assert_eq!(value["ops"]["kind"], expected_kind);
            assert!(
                compact.len() * 3 < legacy.len(),
                "{expected_kind} should compress >= 3x: compact={} legacy={}",
                compact.len(),
                legacy.len()
            );
            let decoded: Wrapper = serde_json::from_slice(&compact).expect("decode compact");
            assert_eq!(decoded.ops, wrapper.ops, "{expected_kind} roundtrip");
            let legacy_wrapper = serde_json::json!({"ops": ops});
            let from_legacy: Wrapper =
                serde_json::from_value(legacy_wrapper).expect("decode legacy");
            assert_eq!(from_legacy.ops, ops, "{expected_kind} legacy decode");
        }
    }
}

#[cfg(test)]
mod macro_slot_remap_tests {
    use super::*;
    use crate::project::{MacroMapping, MacroParameter};

    fn device(name: &str) -> DeviceDefinition {
        DeviceDefinition {
            id: EntityId::new(),
            name: name.to_owned(),
            params: vec![
                ParameterValue {
                    name: "p0".to_owned(),
                    value: 0.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "p1".to_owned(),
                    value: 0.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "reverb_wet".to_owned(),
                    value: 0.34,
                    unit: None,
                    param_id: None,
                },
            ],
            ..DeviceDefinition::default()
        }
    }

    /// 四台设备，宏 0 映射到 slot3/param2（ISS-MYA8UXMO-0F3B8F 的形态），
    /// 宏 1 映射到 slot0/param0 作对照。
    fn project_with_macros() -> (YebanProjectV1, EntityId, Vec<EntityId>) {
        let track_id = EntityId::new();
        let devices: Vec<DeviceDefinition> = ["Inst", "Eq", "Sat", "Reverb"]
            .iter()
            .map(|n| device(n))
            .collect();
        let device_ids: Vec<EntityId> = devices.iter().map(|d| d.id).collect();
        let mapping = |slot_index: usize, param_index: usize| MacroMapping {
            target: AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index,
            },
            depth: 0.5,
        };
        let mut project = YebanProjectV1::default();
        Op::AddTrack {
            track: TrackV3 {
                id: track_id,
                name: "Track".to_owned(),
                devices,
                macros: vec![
                    MacroParameter {
                        name: "Wet".to_owned(),
                        value: 0.0,
                        mappings: vec![mapping(3, 2)],
                    },
                    MacroParameter {
                        name: "Cutoff".to_owned(),
                        value: 0.0,
                        mappings: vec![mapping(0, 0)],
                    },
                ],
                ..TrackV3::default()
            },
            index: None,
        }
        .apply(&mut project)
        .expect("add track");
        (project, track_id, device_ids)
    }

    fn mapped_slots(project: &YebanProjectV1, track_id: EntityId) -> Vec<Option<usize>> {
        project.tracks[&track_id]
            .macros
            .iter()
            .map(|macro_parameter| match macro_parameter.mappings.first() {
                Some(MacroMapping {
                    target: AutomationTarget::DeviceParam { slot_index, .. },
                    ..
                }) => Some(*slot_index),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn insert_device_at_zero_shifts_macro_mappings_with_their_devices() {
        let (mut project, track_id, device_ids) = project_with_macros();
        Op::InsertDevice {
            track_id,
            slot_index: 0,
            device: device("Inserted"),
        }
        .apply(&mut project)
        .expect("insert at 0");
        assert_eq!(mapped_slots(&project, track_id), vec![Some(4), Some(1)]);
        let track = &project.tracks[&track_id];
        assert_eq!(
            track.devices[4].id, device_ids[3],
            "macro 0 still on Reverb"
        );
        assert_eq!(track.devices[1].id, device_ids[0], "macro 1 still on Inst");
    }

    #[test]
    fn insert_device_after_macro_targets_leaves_mappings_unchanged() {
        let (mut project, track_id, _device_ids) = project_with_macros();
        Op::InsertDevice {
            track_id,
            slot_index: 4,
            device: device("Tail"),
        }
        .apply(&mut project)
        .expect("append device");
        assert_eq!(mapped_slots(&project, track_id), vec![Some(3), Some(0)]);
    }

    #[test]
    fn move_device_remaps_macro_mappings() {
        let (mut project, track_id, device_ids) = project_with_macros();
        // Reverb slot3 -> slot0: macro 0 follows to 0, macro 1 (Inst) shifts to 1.
        Op::MoveDevice {
            track_id,
            from_slot: 3,
            to_slot: 0,
        }
        .apply(&mut project)
        .expect("move device");
        assert_eq!(mapped_slots(&project, track_id), vec![Some(0), Some(1)]);
        let track = &project.tracks[&track_id];
        assert_eq!(track.devices[0].id, device_ids[3]);
        assert_eq!(track.devices[1].id, device_ids[0]);
    }

    #[test]
    fn remove_device_shifts_macro_mappings_and_drops_removed_target() {
        let (mut project, track_id, device_ids) = project_with_macros();
        let previous_device = project.tracks[&track_id].devices[0].clone();
        Op::RemoveDevice {
            track_id,
            slot_index: 0,
            previous_device,
        }
        .apply(&mut project)
        .expect("remove device");
        // Macro 0 (Reverb) shifts 3 -> 2; macro 1 pointed at the removed
        // device, so its mapping is dropped instead of miswiring to Eq.
        assert_eq!(mapped_slots(&project, track_id), vec![Some(2), None]);
        assert_eq!(project.tracks[&track_id].devices[2].id, device_ids[3]);
    }
}
