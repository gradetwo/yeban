//! `yeban_edit_automation` 的实现 —— 自动化泳道的**读**与**写一个点**

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use yeban_model::ids::bounded_echo;
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, CurveType, DeviceDefinition, EntityId, Op,
    OpOrigin, YebanProjectV1,
};
use yeban_render::automation::LaneResidual;
use yeban_render::inserts::resolve_device_param;

use super::error::{self, Fault, MAX_ECHO_LIST_ITEMS, bounded_echo_items};
use super::extension_pure::{self, LaneKind};
use super::ids::deterministic_id;
use crate::locale::{Locale, Msg};

/// 一次调用最多读取多少个 tick 的自动化值。
pub const MAX_READ_TICKS: usize = 256;
/// 响应中 lane.points / writtenPoints 默认回显窗口大小。
pub const DEFAULT_POINTS_LIMIT: usize = 64;
/// pointsLimit 允许的最大窗口（足以一次读完 5000+ 点；更大曲线分页读）。
pub const MAX_POINTS_LIMIT: usize = 10_000;
/// 点回显分页偏移入参名。
pub const POINTS_OFFSET_PARAM: &str = "pointsOffset";
/// 点回显分页窗口入参名。
pub const POINTS_LIMIT_PARAM: &str = "pointsLimit";

/// `edit_automation` 点对象（`point` 与 `points[]` 元素）支持的字段集合。
/// 唯一一份词表：校验与错误回执都引用这里，未知键一律响亮拒绝。
pub const AUTOMATION_POINT_FIELDS: &[&str] = &["tick", "value", "curve", "pointId", "articulation"];

/// 一个 tick 上的**三态读数**（自动化值 / 静态值 / 实际生效值）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutomationReading {
    /// 查询的 tick。
    pub tick: u64,
    /// 唯一求值入口的返回值；`None` = "本泳道没有可用自动化值"。
    pub automation_value: Option<f32>,
    /// 目标的静态值（无自动化时的回退值）。
    pub static_value: f32,
    /// 实际生效值（自动化优先，否则静态）。
    pub effective_value: f32,
    /// `"automation"` 或 `"static"`。
    pub source: &'static str,
    /// 泳道的读开关（没有泳道时 `false` —— "没有值可读"）。
    pub read_enabled: bool,
}

impl AutomationReading {
    /// JSON 形态。
    #[must_use]
    pub fn to_value(self) -> Value {
        let mut map = Map::new();
        map.insert("tick".to_owned(), Value::from(self.tick));
        map.insert(
            "automationValue".to_owned(),
            self.automation_value.map_or(Value::Null, Value::from),
        );
        map.insert("staticValue".to_owned(), Value::from(self.static_value));
        map.insert(
            "effectiveValue".to_owned(),
            Value::from(self.effective_value),
        );
        map.insert("source".to_owned(), Value::from(self.source));
        map.insert("readEnabled".to_owned(), Value::from(self.read_enabled));
        Value::Object(map)
    }

    /// 泳道未在离线渲染生效时，生效值回落静态值（static wins）：
    /// `automationValue` 保留泳道读数，但 `effectiveValue`/`source`
    /// 不得再声称自动化生效（ISS-MYAC8608-DC03DE）。
    pub fn disclose_static_wins(&mut self) {
        self.effective_value = self.static_value;
        self.source = "static";
    }

    /// 按**唯一求值入口**批量读一组 tick（单次读取静态值与使能位 + 批量 `automation_values_at`）。
    fn read_batch(
        project: &YebanProjectV1,
        target: &AutomationTarget,
        ticks: &[u64],
    ) -> Result<Vec<Self>, Fault> {
        Self::read_batch_with_lane(project, project.automation_lane(target), target, ticks)
    }

    fn read_batch_with_lane(
        project: &YebanProjectV1,
        lane: Option<&AutomationLane>,
        target: &AutomationTarget,
        ticks: &[u64],
    ) -> Result<Vec<Self>, Fault> {
        if ticks.is_empty() {
            return Ok(Vec::new());
        }
        target
            .validate_against(project)
            .map_err(|error| error::from_model("自动化求值", &error))?;
        let read_enabled = lane.is_some_and(|lane| lane.read_enabled);
        let automation_values = match lane {
            Some(lane) if lane.read_enabled => lane.values_at(ticks),
            _ => vec![None; ticks.len()],
        };
        let static_value = target
            .static_value(project)
            .map_err(|error| error::from_model("静态值读取", &error))?;
        let mut out = Vec::with_capacity(ticks.len());
        for (&tick, automation_value) in ticks.iter().zip(automation_values) {
            let (effective_value, source) = match automation_value {
                Some(value) => (value, "automation"),
                None => (static_value, "static"),
            };
            out.push(Self {
                tick,
                automation_value,
                static_value,
                effective_value,
                source,
                read_enabled,
            });
        }
        Ok(out)
    }
}

/// 一次**已经校验过**的自动化点写入。
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationWrite {
    /// 点身份（显式给定或由 `(目标, tick)` 派生）。
    pub point_id: EntityId,
    /// 时间位置。
    pub tick: u64,
    /// 目标值。
    pub value: f32,
    /// 到下一个点的曲线形状。
    pub curve: CurveType,
    /// 该点原先是否已经存在（`false` = 新建）。
    pub existed: bool,
    /// 原先的值（不存在时 `None`）—— 撤销载荷的直接镜像，供调用方核对。
    pub old_value: Option<f32>,
    /// 该点与现有 lane 状态完全相同、本次未生成 op（仅出现在回执里）。
    pub unchanged: bool,
    /// 将要提交的领域操作（**唯一**的变更载体）。
    pub op: Op,
}

/// 一次自动化编辑的**完整只读规划**（`dryRun` 与真做共用同一份数据）。
#[derive(Clone, Debug)]
pub struct AutomationEdit {
    /// 会话语言（警告 message 本地化用，规划时由调用方传入）。
    pub locale: Locale,
    /// 目标音轨。
    pub track_id: EntityId,
    /// 目标（模型类型；唯一身份）。
    pub target: AutomationTarget,
    /// 确定性目标标签（点身份派生的输入）。
    pub target_label: String,
    /// 目标变体。
    pub lane_kind: LaneKind,
    /// `DeviceParam` 目标落点的**规范参数名**（设备里存的原文）。
    pub resolved_param_name: Option<String>,
    /// 泳道快照（点按 `(tick, id)` 升序 —— 模型自己的确定性顺序）。
    pub points: Vec<AutomationPoint>,
    /// 泳道是否存在（`points` 为空且没有泳道 ⇒ `false`）。
    pub lane_exists: bool,
    /// 读开关。
    pub read_enabled: bool,
    /// 写模式（模型 `AutomationWriteMode` 的名字；没有泳道时为 `null`）。
    pub write_mode: Option<String>,
    /// 单位名（模型 `AutomationUnit` 的名字，由目标派生）。
    pub unit: String,
    /// 有效取值域 `(min, max)`（泳道显式覆盖优先，否则目标固有值域）。
    pub domain: Option<(f32, f32)>,
    /// 请求读取的 tick（保持调用方顺序）。
    pub read_ticks: Vec<u64>,
    /// 写入前的读数。
    pub values_before: Vec<AutomationReading>,
    /// 将要写入的点（`None` = 只读调用或批量调用）。
    pub write: Option<AutomationWrite>,
    /// 本次批量写入的点（单点调用长度 = 1，只读 = 空）。
    pub writes: Vec<AutomationWrite>,
    /// 本次请求的全部点回执（输入顺序，含未变更点；只读 = 空）。
    /// `writtenPoints` 窗口在这份回执上分页，因此截断后按
    /// `pointsOffset` 重放同一写入能取回后续页（T-FIX-2020894）。
    pub receipt: Vec<AutomationWrite>,
    /// 写入后的读数（只读规划在克隆体上算出来的**预测**）。
    pub values_after: Option<Vec<AutomationReading>>,
    /// 写入前的工程内容摘要。
    pub digest_before: String,
    /// 写入后的工程内容摘要（预测；只读调用为 `None`）。
    pub digest_after: Option<String>,
    /// ⭐ 这次调用（写入后）的目标**在离线渲染里会不会被应用**。
    pub applied_in_offline_render: bool,
    /// 目标**没有落点**时的残差类（`None` = 有落点）。
    pub residual_reason: Option<LaneResidual>,
    /// 探针计划编译失败的原因（`None` = 正常）。
    pub offline_render_error: Option<String>,
    /// ⭐ T-FIX-563：本次调用经名字/序号解析出的身份回显（`resolvedIds`）。
    pub resolved_ids: Value,
    /// 规划期产生的说明性 warnings（f32 舍入/身份冲突/无实际写入）。
    pub plan_warnings: Vec<Value>,
    /// lane.points 回显窗口起点。
    pub points_offset: usize,
    /// lane.points 回显窗口大小。
    pub points_limit: usize,
    /// writtenPoints 回显窗口起点。
    pub written_points_offset: usize,
    /// writtenPoints 回显窗口大小。
    pub written_points_limit: usize,
}

impl AutomationEdit {
    /// 是否**只读**（没有 `point`/`points` 实参 ⇒ 一位都不改）。
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.writes.is_empty()
    }

    /// 将要施加的 op 清单。
    #[must_use]
    pub fn ops(&self) -> Vec<Op> {
        self.writes.iter().map(|w| w.op.clone()).collect()
    }

    /// 响应的 `data`（`dryRun` 预览与真做**共用这一个函数**，因此不可能漂移）。
    pub fn data(&self) -> Result<Value, Fault> {
        let mut lane = Map::new();
        lane.insert("exists".to_owned(), Value::from(self.lane_exists));
        lane.insert("readEnabled".to_owned(), Value::from(self.read_enabled));
        lane.insert(
            "writeMode".to_owned(),
            self.write_mode.clone().map_or(Value::Null, Value::from),
        );
        lane.insert("unit".to_owned(), Value::from(self.unit.clone()));
        lane.insert(
            "domain".to_owned(),
            self.domain.map_or(
                Value::Null,
                |(min, max)| serde_json::json!({ "min": min, "max": max }),
            ),
        );
        let points_total = self.points.len();
        let points_start = self.points_offset.min(points_total);
        let points_end = points_start
            .saturating_add(self.points_limit)
            .min(points_total);
        let points_window = &self.points[points_start..points_end];
        let points_truncated = points_end < points_total;
        lane.insert("pointCount".to_owned(), Value::from(points_total));
        lane.insert("pointsTotal".to_owned(), Value::from(points_total));
        lane.insert("pointsOffset".to_owned(), Value::from(points_start));
        lane.insert("pointsLimit".to_owned(), Value::from(self.points_limit));
        lane.insert(
            "pointsReturned".to_owned(),
            Value::from(points_window.len()),
        );
        lane.insert("pointsTruncated".to_owned(), Value::from(points_truncated));
        lane.insert(
            "points".to_owned(),
            Value::Array(
                points_window
                    .iter()
                    .map(|point| {
                        serde_json::json!({
                            "id": point.id.to_canonical_string(),
                            "tick": point.tick,
                            "value": point.value,
                            "curve": curve_name(point.curve),
                        })
                    })
                    .collect(),
            ),
        );

        let written = self.write.as_ref().map(|write| {
            serde_json::json!({
                "pointId": write.point_id.to_canonical_string(),
                "tick": write.tick,
                "value": write.value,
                "curve": curve_name(write.curve),
                "existed": write.existed,
                "unchanged": write.unchanged,
                "oldValue": write.old_value.map_or(Value::Null, Value::from),
                "op": write.op.name(),
            })
        });
        let written_count = self.writes.len();
        let receipt_count = self.receipt.len();
        let written_start = self.written_points_offset.min(receipt_count);
        let written_end = written_start
            .saturating_add(self.written_points_limit)
            .min(receipt_count);
        let written_window = &self.receipt[written_start..written_end];
        let writes_truncated = written_end < receipt_count;
        let written_points: Vec<Value> = written_window
            .iter()
            .map(|w| {
                serde_json::json!({
                    "pointId": w.point_id.to_canonical_string(),
                    "tick": w.tick,
                    "value": w.value,
                    "curve": curve_name(w.curve),
                    "existed": w.existed,
                    "unchanged": w.unchanged,
                    "oldValue": w.old_value.map_or(Value::Null, Value::from),
                    "op": w.op.name(),
                })
            })
            .collect();

        let mut data = serde_json::json!({
            "trackId": self.track_id.to_canonical_string(),
            "target": serde_json::to_value(self.target).unwrap_or(Value::Null),
            "targetLabel": self.target_label.clone(),
            "laneKind": self.lane_kind.as_str(),
            "resolvedParamName": self.resolved_param_name.clone().map_or(Value::Null, Value::from),
            "resolvedIds": self.resolved_ids.clone(),
            "readOnly": self.is_read_only(),
            "lane": Value::Object(lane),
            "read": {
                "ticks": self.read_ticks.clone(),
                "values": self
                    .values_after
                    .as_ref()
                    .unwrap_or(&self.values_before)
                    .iter()
                    .map(|reading| reading.to_value())
                    .collect::<Vec<_>>(),
                "entry": extension_pure::AUTOMATION_ENTRY,
            },
            "written": written.map_or(Value::Null, Value::from),
            "pointsTruncated": points_truncated,
            "writtenCount": written_count,
            "writtenPointsTotal": receipt_count,
            "writtenPointsOffset": written_start,
            "writtenPointsLimit": self.written_points_limit,
            "writtenPointsReturned": written_window.len(),
            "writtenPointsTruncated": writes_truncated,
            "writtenPoints": written_points,
            "valuesAfter": self.values_after.as_ref().map_or(Value::Null, |values| {
                Value::Array(values.iter().map(|reading| reading.to_value()).collect())
            }),
            "appliedInOfflineRender": self.applied_in_offline_render,
            "residualReason": self.residual_reason.map(LaneResidual::as_str),
            "offlineRenderError": self.offline_render_error.clone().map_or(Value::Null, Value::from),
            "projectDigestBefore": self.digest_before.clone(),
            "projectDigestAfter": self.digest_after.clone().map_or(Value::Null, Value::from),
            "origin": {
                "kind": "McpEdit",
                "author": super::AGENT_NAME,
                "note": "MCP 直接编辑 (不创建提案) ⇒ OpOrigin::McpEdit",
            },
        });
        if let Value::Object(map) = &mut data {
            let mut warnings: Vec<Value> = self.plan_warnings.clone();
            if points_truncated {
                warnings.push(serde_json::json!({
                    "code": "automationPointsTruncated",
                    "severity": "warning",
                    "blocking": false,
                    "pointsTotal": points_total,
                    "pointsOffset": points_start,
                    "pointsLimit": self.points_limit,
                    "pointsReturned": points_window.len(),
                    "nextPointsOffset": points_end,
                    "message": format!(
                        "lane.points 仅回显窗口 [{points_start}..{points_end}) / {points_total} 点；用 pointsOffset={} & pointsLimit 继续分页（最大 {}）",
                        points_end, MAX_POINTS_LIMIT
                    ),
                    "recovery": {
                        "argument": POINTS_OFFSET_PARAM,
                        "nextOffset": points_end,
                        "maxLimit": MAX_POINTS_LIMIT,
                    },
                }));
            }
            if writes_truncated {
                warnings.push(serde_json::json!({
                    "code": "automationWrittenPointsTruncated",
                    "severity": "warning",
                    "blocking": false,
                    "writtenPointsTotal": receipt_count,
                    "writtenPointsOffset": written_start,
                    "writtenPointsLimit": self.written_points_limit,
                    "writtenPointsReturned": written_window.len(),
                    "nextPointsOffset": written_end,
                    "message": format!(
                        "writtenPoints 仅回显窗口 [{written_start}..{written_end}) / {receipt_count} 点；重放同一写入并用 pointsOffset={} & pointsLimit 继续分页（最大 {}），未变更点也会回显在回执中",
                        written_end, MAX_POINTS_LIMIT
                    ),
                    "recovery": {
                        "argument": POINTS_OFFSET_PARAM,
                        "nextOffset": written_end,
                        "maxLimit": MAX_POINTS_LIMIT,
                    },
                }));
            }
            if self.lane_exists && !self.applied_in_offline_render {
                let reason = self
                    .residual_reason
                    .map_or("notApplied", LaneResidual::as_str);
                warnings.push(serde_json::json!({
                    "code": "automationLanesNotApplied",
                    "severity": "warning",
                    "blocking": false,
                    "reason": reason,
                    "message": format!(
                        "automation lane `{}` is not applied in offline render (reason: {reason}); \
                         static value wins in offline render{}",
                        self.target_label,
                        if self.residual_reason == Some(LaneResidual::DeviceBypassed) {
                            " because the device is bypassed (un-bypass it for the lane to apply)"
                        } else {
                            ""
                        }
                    ),
                }));
            }
            if matches!(self.target, AutomationTarget::TrackVolume { .. })
                && let Some(max_db) = self
                    .writes
                    .iter()
                    .map(|w| w.value)
                    .filter(|v| v.is_finite())
                    .reduce(f32::max)
                && max_db > 6.0
            {
                warnings.push(serde_json::json!({
                    "code": "highGainHeadroomRisk",
                    "severity": "warning",
                    "blocking": false,
                    "trackId": self.track_id.to_canonical_string(),
                    "automationVolumeMaxDb": max_db,
                    "message": self.locale.render(
                        Msg::HighGainAutomation,
                        &[
                            &self.locale.format_db(f64::from(max_db), false),
                            &self.locale.format_db(6.0, false),
                        ],
                    ),
                }));
            }
            map.insert("warnings".to_owned(), Value::Array(warnings));
            map.insert(
                "nextStep".to_owned(),
                if self.writes.is_empty() {
                    Value::Null
                } else {
                    super::next_step_after_landed()
                },
            );
        }
        Ok(data)
    }
}

/// 模型 `CurveType` → 规范名（**只有一份**词汇表：名字就是 `project.json` 里的写法）。
#[must_use]
pub fn curve_name(curve: CurveType) -> &'static str {
    match curve {
        CurveType::Linear => "Linear",
        CurveType::Exponential => "Exponential",
        CurveType::Logarithmic => "Logarithmic",
        CurveType::SCurve => "SCurve",
        CurveType::Hold => "Hold",
        CurveType::Step => "Step",
    }
}

/// `curve` 实参 → 模型 `CurveType`（只接受规范名，别名一律拒绝）。
///
/// 省略（`None`）按 `Linear`；显式给出就必须是字符串——显式 `null`
/// 与省略严格区分（ISS-MYCAG9VP-3CCD3A），不得静默当省略假成功。
pub(crate) fn parse_curve(raw: Option<&Value>, context: &str) -> Result<CurveType, Fault> {
    let value = some_or_return!(raw, Ok(CurveType::Linear));
    let text = some_or_return!(
        value.as_str(),
        Err(fault_json!(
            invalid_param,
            format!(
                "`{context}.curve` 必须是字符串（显式 null 不等于省略；省略才沿用已有点曲线或按 Linear）"
            ),
            "field": format!("{context}.curve"),
            "reason": "curveMustBeString",
            "received": match value {
                Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
                Value::String(text) => Value::String(bounded_echo(text)),
                Value::Array(_) | Value::Object(_) => serde_json::json!({
                    "truncated": true,
                    "receivedChars": value.to_string().len(),
                }),
            },
            "allowed": extension_pure::CURVE_NAMES,
            "stateChanged": false,
        ))
    );
    let canonical = extension_pure::canonical_curve(text).ok_or_else(|| {
        fault_json!(invalid_param, format!("未知曲线形状 `{}`", bounded_echo(text)), "field": format!("{context}.curve"),
                "received": bounded_echo(text),
                "allowed": extension_pure::CURVE_NAMES,)
    })?;
    Ok(match canonical {
        "Linear" => CurveType::Linear,
        "Exponential" => CurveType::Exponential,
        "Logarithmic" => CurveType::Logarithmic,
        "SCurve" => CurveType::SCurve,
        "Hold" => CurveType::Hold,
        "Step" => CurveType::Step,
        other => {
            return Err(
                fault_json!(invalid_param, format!("纯逻辑层的曲线名表与模型不同步: `{other}`"), "allowed": extension_pure::CURVE_NAMES),
            );
        }
    })
}

/// 拒绝当前 `lane` 变体不适用的寻址字段（硬拒绝，不静默吞掉）。
/// 各目标变体只消费自己的字段：给 `TrackVolume` 塞 `slotIndex`/`controller` 等
/// 若被静默忽略，调用方会误以为这些维度生效，因此在解析目标前统一响亮拒绝。
pub(crate) fn reject_inapplicable_lane_fields<'a>(
    kind: LaneKind,
    keys: impl Iterator<Item = &'a str>,
) -> Result<(), Fault> {
    let mut unsupported: Vec<&'a str> = keys
        .filter(|key| match *key {
            "edgeId" => !kind.needs_edge_id(),
            "slotIndex" | "paramIndex" | PARAM_NAME_FIELD => !kind.needs_device_slot(),
            "macroIndex" => !kind.needs_macro_index(),
            "controller" | "channel" => !kind.needs_controller(),
            _ => false,
        })
        .collect();
    if unsupported.is_empty() {
        return Ok(());
    }
    unsupported.sort_unstable();
    unsupported.dedup();
    let lane_name = kind.as_str();
    Err(fault_json!(invalid_param, format!(
            "`lane`=`{lane_name}` 不接受本目标不适用的字段: {}              （不会静默忽略；请删掉这些字段或改用对应 lane）",
            unsupported.join(", ")
        ), "reason": "laneFieldNotApplicable",
            "lane": lane_name,
            "field": unsupported[0],
            "unsupportedFields": unsupported,
            "hint": "每个自动化目标只接受自己的寻址键：SendGain→edgeId；DeviceParam→slotIndex/paramIndex/paramName；Macro→macroIndex；MidiCc→controller[可选 channel]；TrackVolume/TrackPan 无额外键"))
}

/// 由实参构造自动化目标（**唯一**的目标解析入口）。
pub fn parse_target(
    call_track: EntityId,
    arguments: &Map<String, Value>,
) -> Result<(AutomationTarget, LaneKind, String), Fault> {
    let lane_text = arguments
        .get("lane")
        .and_then(Value::as_str)
        .ok_or_else(|| Fault::invalid_param_msg("`lane` 必须是字符串"))?;
    let kind = LaneKind::parse(lane_text).ok_or_else(|| {
        fault_json!(invalid_param, format!("未知自动化目标 `{}`", bounded_echo(lane_text)), "field": "lane",
                "received": bounded_echo(lane_text),
                "allowed": extension_pure::LANE_NAMES,
                "note": "只接受 project.json 里的规范变体名 (不接受 trackVolume 这类别名)",)
    })?;
    reject_inapplicable_lane_fields(kind, arguments.keys().map(String::as_str))?;
    let edge = if kind.needs_edge_id() {
        let text = arguments
            .get("edgeId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                Fault::invalid_param_msg("`SendGain` 目标必须给定 `edgeId` (路由边身份)")
            })?;
        Some(parse_entity("edgeId", text)?)
    } else {
        None
    };
    let slot = if kind.needs_device_slot() {
        parse_index(arguments, "slotIndex")?
    } else {
        0
    };
    let param = if kind.needs_device_slot() {
        parse_index(arguments, "paramIndex")?
    } else {
        0
    };
    let macro_index = if kind.needs_macro_index() {
        parse_index(arguments, "macroIndex")?
    } else {
        0
    };
    let controller = if kind.needs_controller() {
        if !arguments.contains_key("controller") {
            return Err(Fault::invalid_param_msg(
                "`MidiCc` 目标必须给定 `controller` (MIDI 控制器号)",
            ));
        }
        let raw = parse_index(arguments, "controller")?;
        if raw > 127 {
            return Err(fault_json!(
                invalid_param,
                format!("`controller` 超出 MIDI CC 合法范围 0..=127: {raw}"),
                "field": "controller",
                "reason": "invalidMidiController",
                "value": raw,
                "min": 0,
                "max": 127,
                "hint": "MIDI CC 控制器编号范围为 0..=127（民族器乐技法分区为 CC20）"
            ));
        }
        u8::try_from(raw).unwrap_or(u8::MAX)
    } else {
        0
    };
    // `channel` 可选（MidiCc 的通道维度，SMF 导入按通道分泳道）：
    // 给了就必须在 0..=15，越界点名拒绝，不静默忽略落到 `None`。
    let channel = if arguments.contains_key("channel") {
        let raw = parse_index(arguments, "channel")?;
        if raw > 15 {
            return Err(fault_json!(invalid_param,
                format!("`channel` 超出 MIDI 通道范围 0..=15: {raw}"),
                "field": "channel", "reason": "invalidMidiChannel", "value": raw,
                "hint": "MIDI 通道只取 0..=15；缺省（不给 channel）沿用本轨通道"));
        }
        Some(u8::try_from(raw).unwrap_or(u8::MAX))
    } else {
        None
    };
    let slot = to_usize("slotIndex", slot)?;
    let param = to_usize("paramIndex", param)?;
    let macro_index = to_usize("macroIndex", macro_index)?;

    let target = match kind {
        LaneKind::TrackVolume => AutomationTarget::TrackVolume {
            track_id: call_track,
        },
        LaneKind::TrackPan => AutomationTarget::TrackPan {
            track_id: call_track,
        },
        LaneKind::SendGain => AutomationTarget::SendGain {
            track_id: call_track,
            edge_id: edge.ok_or_else(|| Fault::invalid_param_msg("缺少 `edgeId`"))?,
        },
        LaneKind::DeviceParam => AutomationTarget::DeviceParam {
            track_id: call_track,
            slot_index: slot,
            param_index: param,
        },
        LaneKind::Macro => AutomationTarget::Macro {
            track_id: call_track,
            macro_index,
        },
        LaneKind::MidiCc => AutomationTarget::MidiCc {
            track_id: call_track,
            controller,
            channel,
        },
    };
    let label = extension_pure::target_label(
        kind,
        &call_track.to_canonical_string(),
        edge.map(|edge| edge.to_canonical_string()).as_deref(),
        u64::from(u32::try_from(slot).unwrap_or(u32::MAX)),
        u64::from(u32::try_from(param).unwrap_or(u32::MAX)),
        u64::from(u32::try_from(macro_index).unwrap_or(u32::MAX)),
        u64::from(controller),
        channel.map(u64::from),
    );
    Ok((target, kind, label))
}

/// 读一个 `EntityId` 实参。
fn parse_entity(field: &str, text: &str) -> Result<EntityId, Fault> {
    use std::str::FromStr as _;
    EntityId::from_str(text)
        .map_err(|error| Fault::invalid_param_msg(format!("`{field}` 不是合法 ULID: {error}")))
}

/// 读一个非负整数实参（缺省 0）。
fn parse_index(arguments: &Map<String, Value>, field: &str) -> Result<u64, Fault> {
    match arguments.get(field) {
        None => Ok(0),
        Some(value) => value.as_u64().ok_or_else(|| {
            Fault::invalid_param_msg(format!("`{field}` 必须是非负整数, 实际收到 {value}"))
        }),
    }
}

/// `u64` → `usize`（宽度不足的平台上明确报错，不截断）。
fn to_usize(field: &str, value: u64) -> Result<usize, Fault> {
    usize::try_from(value)
        .map_err(|_| Fault::invalid_param_msg(format!("`{field}` 超出本平台 usize 表示范围")))
}

/// `DeviceParam` 按名寻址的实参名（`paramName`）。
pub const PARAM_NAME_FIELD: &str = "paramName";

/// 一台设备上**全部**参数名（顺序 = 下标顺序）—— 错误报文里「可用名全集」的
fn device_param_names(device: &DeviceDefinition) -> Vec<String> {
    device
        .params
        .iter()
        .map(|param| param.name.clone())
        .collect()
}

/// 参数名寻址是否命中：除大小写不敏感的字面相等外，也接受 `DeviceParamField` 同一字段的
/// 规范名/别名互认（例如设备存 `vocal_rider_mix`，自动化传 `rider_mix` 或反之）。
/// 只在两边都能解析到同一个字段落点时视为同名，避免把不同器件族的同名别名混为一谈。
fn device_param_name_matches(stored: &str, requested: &str) -> bool {
    if stored.eq_ignore_ascii_case(requested) {
        return true;
    }
    let (Some((stored_group, stored_param)), Some((requested_group, requested_param))) = (
        crate::effect_params::recognise(stored),
        crate::effect_params::recognise(requested),
    ) else {
        return false;
    };
    stored_group.id == requested_group.id && stored_param.name == requested_param.name
}

/// `0..N-1` 形式的合法区间文本；`count == 0` 时给 `无`（空集合没有合法下标）。
fn valid_range_text(count: usize) -> String {
    if count == 0 {
        "无".to_owned()
    } else {
        format!("0..={}", count - 1)
    }
}

/// 同一区间的结构化形式：`{"min": 0, "max": N-1}`；`count == 0` ⇒ `null`（没有合法下标）。
fn valid_range_value(count: usize) -> Value {
    if count == 0 {
        Value::Null
    } else {
        serde_json::json!({ "min": 0, "max": count - 1 })
    }
}

/// 可用参数名的有界回显（T-FIX-2020737）：存量名也可超长/超多，
/// 只列前 [`MAX_ECHO_LIST_ITEMS`] 条并披露总数。
fn bounded_available_names(names: &[String]) -> Vec<String> {
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    bounded_echo_items(&refs)
}

/// 参数下标越界（`reason = "paramIndexOutOfRange"`），带该设备可用名与合法区间。
fn param_index_out_of_range(
    track_text: &str,
    slot_index: usize,
    index: usize,
    names: &[String],
) -> Fault {
    fault_json!(out_of_range, format!(
            "设备参数寻址越界: 音轨 {track_text} 第 {slot_index} 槽的设备\
             没有第 {index} 个参数（共 {} 个，合法下标 {}）",
            names.len(),
            valid_range_text(names.len())
        ), "field": "paramIndex",
            "reason": "paramIndexOutOfRange",
            "trackId": track_text,
            "slotIndex": slot_index,
            "paramIndex": index,
            "paramCount": names.len(),
            "validRange": valid_range_value(names.len()),
            "availableParamNames": bounded_available_names(names),
            "availableParamNamesTotal": names.len(),
            "availableParamNamesTruncated": names.len() > MAX_ECHO_LIST_ITEMS,
            "hint": "`paramIndex` 取 0..=paramCount-1；也可改用 `paramName` 直接点名",)
}

/// 把 `DeviceParam` 的 (下标?, 名字?) 寻址解析成 (下标, 设备里存的规范名)。
pub fn resolve_device_param_address(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: Option<usize>,
    param_name: Option<&str>,
) -> Result<(usize, String), Fault> {
    let track_text = track_id.to_canonical_string();
    let track = project.tracks.get(&track_id).ok_or_else(|| {
        fault_json!(entity_not_found, format!("设备参数寻址失败: 音轨 {track_text} 不存在"), "hint": "音轨的身份由 `yeban_query_project` 的 `tracks` 字段报出",
                "reason": "trackNotFound",
                "trackId": track_text,)
    })?;
    let slot_count = track.devices.len();
    let device = track.devices.get(slot_index).ok_or_else(|| {
        fault_json!(out_of_range, format!(
                "设备参数寻址越界: 音轨 {track_text} 的第 {slot_index} 槽不存在\
                 （该轨共 {slot_count} 台设备，合法槽位 {}）",
                valid_range_text(slot_count)
            ), "field": "slotIndex",
                "reason": "slotOutOfRange",
                "trackId": track_text,
                "slotIndex": slot_index,
                "slotCount": slot_count,
                "validRange": valid_range_value(slot_count),
                "hint": "槽位下标 = `yeban_query_project` 该轨 `devices` 数组的顺序（0 起）；槽位数见 `slotCount`",)
    })?;
    let device_id = device.id.to_canonical_string();
    let names = device_param_names(device);
    let name_matches: Vec<usize> = param_name.map_or_else(Vec::new, |name| {
        names
            .iter()
            .enumerate()
            .filter(|(_, stored)| device_param_name_matches(stored, name))
            .map(|(index, _)| index)
            .collect()
    });
    let name_not_found = |name: &str| {
        fault_json!(invalid_param, format!(
                "设备参数寻址失败: 音轨 {track_text} 第 {slot_index} 槽的设备 ({device_id}) \
                 没有名为 `{}` 的参数", bounded_echo(name)
            ), "field": PARAM_NAME_FIELD,
                "reason": "paramNameNotFound",
                "trackId": track_text,
                "slotIndex": slot_index,
                "deviceId": device_id,
                "paramName": bounded_echo(name),
                "availableParamNames": bounded_available_names(&names),
            "availableParamNamesTotal": names.len(),
            "availableParamNamesTruncated": names.len() > MAX_ECHO_LIST_ITEMS,
                "hint": "可用名字见 availableParamNames (顺序即下标, 超出上限只列前若干条并以 availableParamNamesTotal 披露总数); 名字大小写不敏感",)
    };
    match (param_index, param_name) {
        (None, None) => Err(Fault::invalid_param_msg(
            "设备参数寻址必须给 `paramIndex` 或 `paramName` 至少一个",
        )),
        (Some(index), None) => {
            let stored = names
                .get(index)
                .ok_or_else(|| param_index_out_of_range(&track_text, slot_index, index, &names))?;
            Ok((index, stored.clone()))
        }
        (None, Some(name)) => match name_matches.as_slice() {
            [] => Err(name_not_found(name)),
            [only] => Ok((*only, names[*only].clone())),
            multiple => Err(fault_json!(invalid_param, format!(
                    "设备参数寻址有歧义: 音轨 {track_text} 第 {slot_index} 槽的设备 ({device_id}) \
                     有 {} 个参数都叫 `{}`, 按名无法定到唯一一个",
                    multiple.len(),
                    bounded_echo(name)
                ), "field": PARAM_NAME_FIELD,
                    "reason": "paramNameAmbiguous",
                    "trackId": track_text,
                    "slotIndex": slot_index,
                    "deviceId": device_id,
                    "paramName": bounded_echo(name),
                    "matchingIndices": multiple,
                    "availableParamNames": bounded_available_names(&names),
            "availableParamNamesTotal": names.len(),
            "availableParamNamesTruncated": names.len() > MAX_ECHO_LIST_ITEMS,
                    "hint": "同名参数请用 `paramIndex` 点名下标消歧",)),
        },
        (Some(index), Some(name)) => {
            let at_index = names
                .get(index)
                .ok_or_else(|| param_index_out_of_range(&track_text, slot_index, index, &names))?;
            if device_param_name_matches(at_index, name) {
                return Ok((index, at_index.clone()));
            }
            if name_matches.is_empty() {
                return Err(name_not_found(name));
            }
            Err(fault_json!(invalid_param, format!(
                    "设备参数寻址自相矛盾: `paramIndex` {index} 指向参数 `{}`, \
                     而 `paramName` `{}` 指向下标 {name_matches:?}",
                    bounded_echo(at_index),
                    bounded_echo(name)
                ), "field": PARAM_NAME_FIELD,
                    "reason": "paramNameIndexMismatch",
                    "trackId": track_text,
                    "slotIndex": slot_index,
                    "deviceId": device_id,
                    "paramIndex": index,
                    "paramNameAtIndex": bounded_echo(at_index),
                    "paramName": bounded_echo(name),
                    "paramNameIndices": name_matches,
                    "availableParamNames": bounded_available_names(&names),
            "availableParamNamesTotal": names.len(),
            "availableParamNamesTruncated": names.len() > MAX_ECHO_LIST_ITEMS,
                    "hint": "`paramIndex` 与 `paramName` 并存时必须指向同一个参数; \
                             只保留一个即可",))
        }
    }
}

/// 把 `paramName` 实参施加到 [`parse_target`] 的产物上（只对 `DeviceParam` 生效）。
fn apply_param_name(
    project: &YebanProjectV1,
    target: AutomationTarget,
    kind: LaneKind,
    label: String,
    arguments: &Map<String, Value>,
) -> Result<(AutomationTarget, String), Fault> {
    let AutomationTarget::DeviceParam {
        track_id,
        slot_index,
        param_index,
    } = target
    else {
        return Ok((target, label));
    };
    if kind != LaneKind::DeviceParam {
        return Ok((target, label));
    }
    let raw = some_or_return!(arguments.get(PARAM_NAME_FIELD), Ok((target, label)));
    let name = raw.as_str().ok_or_else(|| {
        Fault::invalid_param_msg(format!(
            "`{PARAM_NAME_FIELD}` 必须是字符串, 实际收到 {}",
            bounded_echo(&raw.to_string())
        ))
    })?;
    let explicit_index = arguments.contains_key("paramIndex").then_some(param_index);
    let (resolved_index, _) =
        resolve_device_param_address(project, track_id, slot_index, explicit_index, Some(name))?;
    let target = AutomationTarget::DeviceParam {
        track_id,
        slot_index,
        param_index: resolved_index,
    };
    let label = extension_pure::target_label(
        kind,
        &track_id.to_canonical_string(),
        None,
        u64::from(u32::try_from(slot_index).unwrap_or(u32::MAX)),
        u64::from(u32::try_from(resolved_index).unwrap_or(u32::MAX)),
        0,
        0,
        None,
    );
    Ok((target, label))
}

/// 规划一次自动化编辑（只读；`dryRun` 走的就是它）。
pub fn plan(
    project: &YebanProjectV1,
    arguments: &Map<String, Value>,
    track_id: EntityId,
) -> Result<AutomationEdit, Fault> {
    plan_with_cached_digest(project, arguments, track_id, None, Locale::default())
}

/// 同 [`plan`]，允许复用会话级已缓存的 `project_digest` 以免重复全工程序列化与哈希。
pub(crate) fn plan_with_cached_digest(
    project: &YebanProjectV1,
    arguments: &Map<String, Value>,
    track_id: EntityId,
    cached_digest: Option<String>,
    locale: Locale,
) -> Result<AutomationEdit, Fault> {
    let (target, lane_kind, target_label) = parse_target(track_id, arguments)?;
    let (target, target_label) =
        apply_param_name(project, target, lane_kind, target_label, arguments)?;
    if let AutomationTarget::SendGain { track_id, edge_id } = target
        && let Some(edge) = project.routing_graph.edges.get(&edge_id)
        && edge.source_node != track_id
    {
        return Err(fault_json!(
            invalid_param,
            format!(
                "`SendGain` 目标的 `trackId` ({}) 与路由边 {} 的源节点 ({}) 不一致；                 把别的轨的 trackId 和该 edgeId 同给会写到错轨泳道并吞掉正确轨的自动化",
                track_id.to_canonical_string(),
                edge_id.to_canonical_string(),
                edge.source_node.to_canonical_string()
            ),
            "reason": "sendGainTrackMismatch",
            "field": "trackId",
            "lane": "SendGain",
            "trackId": track_id.to_canonical_string(),
            "edgeId": edge_id.to_canonical_string(),
            "edgeSourceNode": edge.source_node.to_canonical_string(),
            "expectedTrackId": edge.source_node.to_canonical_string(),
            "hint": "SendGain 泳道必须落在这条路由边的源轨上：把 trackId 改成 edgeSourceNode（或用 yeban_query_project 查看 routing_graph.edges[].sourceNode）",
        ));
    }
    target
        .validate_against(project)
        .map_err(|error| error::from_model("自动化目标对账", &error))?;
    let resolved_param_name = match target {
        AutomationTarget::DeviceParam {
            track_id: target_track,
            slot_index,
            param_index,
        } => resolve_device_param(project, target_track, slot_index, param_index)
            .ok()
            .map(|resolved| resolved.param_name),
        _ => None,
    };
    let current_device_id = match target {
        AutomationTarget::DeviceParam {
            track_id: target_track,
            slot_index,
            ..
        } => project
            .tracks
            .get(&target_track)
            .and_then(|track| track.devices.get(slot_index))
            .map(|device| device.id),
        _ => None,
    };

    let lane: Option<&AutomationLane> = project.automation_lane(&target);
    let bound_device_id = lane.and_then(|lane| lane.bound_device_id);
    let device_drift = match (bound_device_id, current_device_id) {
        (Some(bound), Some(current)) if bound != current => Some((bound, current)),
        _ => None,
    };
    let unit = serde_name(&target.nominal_unit());
    let param_domain = resolved_param_name
        .as_deref()
        .and_then(device_param_value_domain);
    let lane_domain = lane
        .and_then(AutomationLane::effective_domain)
        .or_else(|| target.nominal_domain())
        .map(|domain| (domain.min(), domain.max()));
    // Intersect custom lane domains with DSP parameter bounds so a custom lane
    // domain can only narrow, never widen, hardware/DSP contract bounds.
    let domain = match (lane_domain, param_domain) {
        (Some((l_min, l_max)), Some((p_min, p_max))) => Some((l_min.max(p_min), l_max.min(p_max))),
        (Some(d), None) | (None, Some(d)) => Some(d),
        (None, None) => None,
    };

    let read_ticks = parse_read_ticks(arguments)?;
    let mut values_before = AutomationReading::read_batch(project, &target, &read_ticks)?;

    let digest_before = match cached_digest {
        Some(digest) => digest,
        None => digest_of(project)?,
    };

    let (points_offset, points_limit) = parse_points_window(arguments)?;
    let mut write = None;
    let mut writes: Vec<AutomationWrite> = Vec::new();
    let mut receipt: Vec<AutomationWrite> = Vec::new();
    let mut values_after = None;
    let mut digest_after = None;
    let mut simulated_lane: Option<AutomationLane> = None;
    let mut plan_warnings: Vec<Value> = Vec::new();
    let has_point = arguments.get("point").is_some();
    let has_points = arguments.get("points").is_some();
    let project_end_tick = if has_point || has_points {
        super::export_range::content_end_tick_and_seconds(project).0
    } else {
        0
    };
    if let Some((bound, current)) = device_drift {
        let (target_track, slot_index, param_index) = match target {
            AutomationTarget::DeviceParam {
                track_id,
                slot_index,
                param_index,
            } => (track_id, slot_index, param_index),
            _ => (track_id, 0, 0),
        };
        plan_warnings.push(serde_json::json!({
            "code": "deviceParamLaneBoundDeviceChanged",
            "severity": "warning",
            "blocking": false,
            "lane": "DeviceParam",
            "trackId": target_track.to_canonical_string(),
            "slotIndex": slot_index,
            "paramIndex": param_index,
            "boundDeviceId": bound.to_canonical_string(),
            "expectedDeviceId": bound.to_canonical_string(),
            "currentDeviceId": current.to_canonical_string(),
            "resolvedDeviceId": current.to_canonical_string(),
            "message": format!(
                "该 DeviceParam 泳道创建时绑定设备 {}，但当前槽位 {slot_index} 已是设备 {}；                 新设备不会静默接管旧泳道：只读仍可查看，写入/删除旧点会被拒绝，请显式清理或重建泳道",
                bound.to_canonical_string(),
                current.to_canonical_string()
            ),
            "hint": "用 yeban_edit_automation 对该 lane 写入会被拒绝；请用 setAutomationLane 删除旧泳道后对新设备重新建立泳道，或恢复原设备",
        }));
        if has_point || has_points {
            return Err(fault_json!(
                conflict,
                format!(
                    "DeviceParam 泳道绑定的设备 {} 已不在槽位 {slot_index}（当前设备 {}）；                     拒绝把旧泳道静默接管到新设备，未写入任何点",
                    bound.to_canonical_string(),
                    current.to_canonical_string()
                ),
                "reason": "deviceParamLaneBoundDeviceChanged",
                "lane": "DeviceParam",
                "trackId": target_track.to_canonical_string(),
                "slotIndex": slot_index,
                "paramIndex": param_index,
                "boundDeviceId": bound.to_canonical_string(),
                "currentDeviceId": current.to_canonical_string(),
                "hint": "显式清理旧泳道（setAutomationLane remove）后对新设备重建；或恢复原设备再编辑",
            ));
        }
    }
    if has_point && has_points {
        return Err(fault_json!(
            invalid_param,
            "`point` and `points` are mutually exclusive; pass only one",
            "reason": "pointAndPointsMutuallyExclusive",
            "field": "points",
        ));
    }
    if !has_point
        && !has_points
        && arguments
            .get("pointId")
            .is_some_and(|value| !value.is_null())
    {
        return Err(fault_json!(
            invalid_param,
            "`pointId` 只用于指定要写入的点身份；本次没有给 `point`/`points`，拒绝静默当作只读调用返回 success",
            "reason": "pointIdWithoutPoint",
            "field": "pointId",
            "hint": "写点请把 tick/value 放进 `point` 或 `points[]`（pointId 可放点对象内或顶层）；只读查询请去掉 pointId",
        ));
    }
    // T-FIX-2021369 (ISS-MYCJ4V1A-513633): frozen-track automation writes
    // are rejected as a class, every lane alike. TrackVolume used to slip
    // through as a "mix" edit and silently change the frozen offline
    // render with no warning, while DeviceParam hit the model guard and
    // surfaced as a bare CONFLICT. Read-only calls stay allowed.
    if (has_point || has_points)
        && project
            .track(&track_id)
            .is_ok_and(|track| track.is_frozen())
    {
        return Err(fault_json!(
            conflict,
            format!(
                "track {} is frozen: {} automation edits are not allowed on a frozen track \
                 (they would change the frozen render); no point was written",
                track_id.to_canonical_string(),
                lane_kind.as_str()
            ),
            "reason": "trackFrozen",
            "lane": lane_kind.as_str(),
            "trackId": track_id.to_canonical_string(),
            "frozen": true,
            "stateChanged": false,
            "hint": "unfreeze the track first (yeban_unfreeze_track), then retry the automation edit",
        ));
    }
    if (has_point || has_points)
        && let Some(param_name) = resolved_param_name.as_deref()
        && is_baked_only_device_param(param_name)
    {
        return Err(fault_json!(
            invalid_param,
            format!(
                "device parameter `{param_name}` is baked into the convolution IR and cannot be automated dynamically; edit it statically via yeban_edit_notes setParam instead"
            ),
            "reason": "bakedOnlyDeviceParam",
            "lane": "DeviceParam",
            "paramName": param_name,
            "stateChanged": false,
            "hint": "only conv_ir_gain_db / conv_ir_gain / conv_wet / conv_dry / conv_predelay_s are automatable dynamically",
        ));
    }
    let offline_support = if let Some(raw_points) = arguments.get("points") {
        let items = raw_points.as_array().ok_or_else(|| {
            fault_json!(
                invalid_param,
                locale.render(Msg::PointsNotArray, &[]),
                "reason": "pointsMustBeArray",
                "field": "points",
            )
        })?;
        if items.is_empty() || items.len() > 10_000 {
            return Err(fault_json!(
                invalid_param,
                locale.render(
                    Msg::PointsCountOutOfRange,
                    &[&items.len().to_string()],
                ),
                "reason": "pointsCountOutOfRange",
                "field": "points",
                "min": 1,
                "max": 10_000,
                "received": items.len(),
            ));
        }
        // Same-batch explicit pointId reuse silently moves/overwrites the earlier
        // point and drops it (ISS-MY85N53J-479DAC); reject loudly with both indices.
        let mut seen_explicit_ids: BTreeMap<EntityId, usize> = BTreeMap::new();
        for (idx, item) in items.iter().enumerate() {
            let Some(pid_raw) = item.get("pointId").filter(|value| !value.is_null()) else {
                continue;
            };
            let text = pid_raw.as_str().ok_or_else(|| {
                fault_json!(
                    invalid_param,
                    format!("`points[{idx}].pointId` 必须是 26 字符 ULID 字符串"),
                    "field": format!("points[{idx}].pointId"),
                    "reason": "pointIdMustBeString",
                    "pointIndex": idx,
                    "received": pid_raw.clone(),
                )
            })?;
            let pid = parse_entity("pointId", text).map_err(|err| match err {
                Fault::Domain {
                    code,
                    message,
                    mut data,
                } => {
                    if let Some(Value::Object(obj)) = data.as_mut() {
                        obj.entry("pointIndex".to_owned())
                            .or_insert_with(|| Value::from(idx));
                        obj.entry("field".to_owned())
                            .or_insert_with(|| Value::from(format!("points[{idx}].pointId")));
                    }
                    Fault::Domain {
                        code,
                        message: format!("points[{idx}]: {message}"),
                        data,
                    }
                }
                other => other,
            })?;
            if let Some(first) = seen_explicit_ids.get(&pid) {
                return Err(fault_json!(
                    invalid_param,
                    format!(
                        "同批 `points` 在 pointIndex {first} 与 {idx} 复用同一显式 pointId {}；\
                         后一项会移动/覆盖前一项导致丢点",
                        pid.to_canonical_string()
                    ),
                    "reason": "duplicatePointIdInBatch",
                    "field": format!("points[{idx}].pointId"),
                    "pointId": pid.to_canonical_string(),
                    "firstPointIndex": *first,
                    "pointIndex": idx,
                    "hint": "同批每个显式 pointId 只能出现一次；不同 tick 请换用不同 ULID，或省略 pointId 由服务端按 (目标, tick) 派生",
                ));
            }
            seen_explicit_ids.insert(pid, idx);
        }
        // Clone only the single target lane instead of the entire project (10k+ untouched notes).
        let mut sim_lane = lane
            .cloned()
            .unwrap_or_else(|| AutomationLane::implicit(target));
        if sim_lane.bound_device_id.is_none() {
            sim_lane.bound_device_id = current_device_id;
        }
        let mut lane_exists_in_sim = lane.is_some();
        let mut input_ticks: Vec<u64> = Vec::with_capacity(items.len());
        let mut first_out_of_order: Option<(usize, u64, u64)> = None;
        let mut tick_occurrences: BTreeMap<u64, (usize, usize)> = BTreeMap::new();
        // Candidate collisions are judged against the final simulated lane
        // below: a point that vacates the tick later in the same batch must
        // not leave a false collision warning behind (order independence).
        let mut tick_collisions: Vec<(u64, usize, EntityId, EntityId)> = Vec::new();
        let mut rounded_count = 0usize;
        let mut max_abs_rounding_error = 0.0f64;
        let mut rounding_samples: Vec<Value> = Vec::new();
        for (idx, raw_item) in items.iter().enumerate() {
            let item_args = match raw_item.as_object().and_then(|o| o.get("pointId")) {
                Some(pid) => {
                    let mut m = Map::new();
                    m.insert("pointId".to_owned(), pid.clone());
                    m
                }
                None => Map::new(),
            };
            let current_lane = if lane_exists_in_sim {
                Some(&sim_lane)
            } else {
                None
            };
            let (point_id, point) = parse_point(
                &item_args,
                raw_item,
                &target_label,
                domain,
                &unit,
                lane_kind,
                current_lane,
                resolved_param_name.as_deref(),
            )
            .map_err(|err| match err {
                Fault::Domain {
                    code,
                    message,
                    mut data,
                } => {
                    if !matches!(data, Some(Value::Object(_))) {
                        data = Some(Value::Object(serde_json::Map::new()));
                    }
                    if let Some(Value::Object(obj)) = data.as_mut() {
                        obj.entry("opIndex".to_owned())
                            .or_insert_with(|| Value::from(idx));
                        obj.entry("pointIndex".to_owned())
                            .or_insert_with(|| Value::from(idx));
                        if let Some(rest) = obj
                            .get("field")
                            .and_then(Value::as_str)
                            .and_then(|field| field.strip_prefix("point."))
                            .map(str::to_owned)
                        {
                            obj.insert(
                                "field".to_owned(),
                                Value::from(format!("points[{idx}].{rest}")),
                            );
                        }
                        if let Some(next_args) = obj
                            .get_mut("nextStep")
                            .and_then(Value::as_object_mut)
                            .and_then(|ns| ns.get_mut("arguments"))
                        {
                            let mut template = arguments.clone();
                            if let Some(pts) =
                                template.get_mut("points").and_then(Value::as_array_mut)
                            {
                                for item in pts.iter_mut() {
                                    if let Some(pt) = item.as_object_mut() {
                                        if pt.get("tick").and_then(Value::as_u64).is_none() {
                                            pt.insert("tick".to_owned(), Value::from(0));
                                        }
                                        if let Some((min, max)) = domain {
                                            let cur = pt
                                                .get("value")
                                                .and_then(Value::as_f64)
                                                .unwrap_or(f64::from(min));
                                            if !cur.is_finite()
                                                || cur < f64::from(min)
                                                || cur > f64::from(max)
                                            {
                                                pt.insert(
                                                    "value".to_owned(),
                                                    Value::from(f64::from(
                                                        cur.clamp(f64::from(min), f64::from(max))
                                                            as f32,
                                                    )),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                            *next_args = Value::Object(template);
                        }
                    }
                    Fault::Domain {
                        code,
                        message: format!("points[{idx}]: {message}"),
                        data,
                    }
                }
                other => other,
            })?;
            if let Some(&last_tick) = input_ticks.last()
                && point.tick < last_tick
                && first_out_of_order.is_none()
            {
                first_out_of_order = Some((idx, last_tick, point.tick));
            }
            input_ticks.push(point.tick);
            let entry = tick_occurrences.entry(point.tick).or_insert((idx, 0));
            entry.1 += 1;
            if let Some(existing) = sim_lane
                .points
                .values()
                .find(|existing| existing.tick == point.tick && existing.id != point_id)
            {
                tick_collisions.push((point.tick, idx, existing.id, point_id));
            }
            if let Some(raw_value) = raw_item.get("value").and_then(Value::as_f64) {
                let stored = f64::from(point.value);
                if raw_value != stored {
                    rounded_count += 1;
                    let error = (raw_value - stored).abs();
                    max_abs_rounding_error = max_abs_rounding_error.max(error);
                    if rounding_samples.len() < 5 {
                        rounding_samples.push(serde_json::json!({
                            "pointIndex": idx,
                            "tick": point.tick,
                            "requestedValue": raw_value,
                            "storedValue": stored,
                            "absError": error,
                        }));
                    }
                }
            }
            let old_point = current_lane.and_then(|l| l.points.get(&point_id)).copied();
            if let Some(old) = old_point
                && old.tick != point.tick
            {
                plan_warnings.push(serde_json::json!({
                    "code": "pointMovedExistingPointId",
                    "severity": "warning",
                    "blocking": false,
                    "pointIndex": idx,
                    "pointId": point_id.to_canonical_string(),
                    "oldTick": old.tick,
                    "newTick": point.tick,
                    "message": "显式 pointId 命中已有点但 tick 不同，服务端按该 pointId 移动已有点",
                }));
            }
            if old_point == Some(point) {
                receipt.push(AutomationWrite {
                    point_id,
                    tick: point.tick,
                    value: point.value,
                    curve: point.curve,
                    existed: true,
                    old_value: Some(point.value),
                    unchanged: true,
                    op: Op::SetAutomationPoint {
                        target,
                        point_id,
                        old_point,
                        new_point: point,
                    },
                });
                continue;
            }
            point
                .validate()
                .map_err(|error| error::from_model("automation point validate", &error))?;
            let op = Op::SetAutomationPoint {
                target,
                point_id,
                old_point,
                new_point: point,
            };
            sim_lane.points.insert(point_id, point);
            lane_exists_in_sim = true;
            let entry = AutomationWrite {
                point_id,
                tick: point.tick,
                value: point.value,
                curve: point.curve,
                existed: old_point.is_some(),
                old_value: old_point.map(|old| old.value),
                unchanged: false,
                op,
            };
            receipt.push(entry.clone());
            writes.push(entry);
        }
        let duplicated_ticks: Vec<Value> = tick_occurrences
            .iter()
            .filter(|(_, (_, count))| *count > 1)
            .map(|(tick, (first_index, count))| {
                serde_json::json!({
                    "tick": tick,
                    "occurrences": count,
                    "firstPointIndex": first_index,
                })
            })
            .collect();
        if !duplicated_ticks.is_empty() {
            let first = tick_occurrences.iter().find(|(_, (_, count))| *count > 1);
            let (first_tick, first_index, first_occurrences) =
                first.map_or((0, 0, 0), |(tick, (idx, count))| (*tick, *idx, *count));
            return Err(fault_json!(
                invalid_param,
                format!(
                    "同批 `points` 含重复 tick {first_tick}（共 {first_occurrences} 项，首次出现在 points[{first_index}]）；                     同批重复 tick 会按 last-wins 静默覆盖，整批已拒绝，未写入任何点"
                ),
                "reason": "duplicatePointTicksInBatch",
                "field": format!("points[{first_index}].tick"),
                "duplicatedTicks": duplicated_ticks,
                "firstPointIndex": first_index,
                "occurrences": first_occurrences,
                "hint": "同一 tick 只能出现一次；若意在覆盖已有稳定点，请先删除/改写该点，或把不同 tick 分开提交",
            ));
        }
        if let Some((index, previous_tick, tick)) = first_out_of_order {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "同批 `points` 非 tick 升序：points[{index}] 的 tick {tick} 小于前一项 tick {previous_tick}；                     乱序批量不会被静默重排，整批已拒绝，未写入任何点"
                ),
                "reason": "pointsNotSortedInBatch",
                "field": format!("points[{index}].tick"),
                "firstOutOfOrderIndex": index,
                "previousTick": previous_tick,
                "tick": tick,
                "stateChanged": false,
                "hint": "请按 tick 升序排序 points 后整批重新提交",
            ));
        }
        if let Some(warning) = beyond_project_end_warning(&input_ticks, project_end_tick) {
            plan_warnings.push(warning);
        }
        let tick_collisions: Vec<Value> = tick_collisions
            .into_iter()
            .filter(|(tick, _, existing_id, new_id)| {
                sim_lane
                    .points
                    .get(existing_id)
                    .is_some_and(|existing| existing.tick == *tick)
                    && sim_lane
                        .points
                        .get(new_id)
                        .is_some_and(|point| point.tick == *tick)
            })
            .map(|(tick, idx, existing_id, new_id)| {
                serde_json::json!({
                    "tick": tick,
                    "pointIndex": idx,
                    "existingPointId": existing_id.to_canonical_string(),
                    "newPointId": new_id.to_canonical_string(),
                })
            })
            .collect();
        if !tick_collisions.is_empty() {
            plan_warnings.push(serde_json::json!({
                "code": "pointTickCollisionExistingPoint",
                "severity": "warning",
                "blocking": false,
                "collisions": tick_collisions,
                "message": "同 tick 已有不同 pointId 的点；本次插入形成同 tick 多点",
            }));
        }
        if rounded_count > 0 {
            plan_warnings.push(serde_json::json!({
                "code": "pointValueRoundedToF32",
                "severity": "warning",
                "blocking": false,
                "roundedCount": rounded_count,
                "maxAbsError": max_abs_rounding_error,
                "samples": rounding_samples,
                "message": "automation 点值以 f32 存储，输入 f64 精度被舍入",
            }));
        }
        if writes.is_empty() {
            plan_warnings.push(serde_json::json!({
                "code": "noEffectiveWrites",
                "severity": "info",
                "blocking": false,
                "reason": "allPointsUnchanged",
                "requestedCount": items.len(),
                "writtenCount": 0,
                "message": "所有点与现有 lane 状态相同，未生成写入/撤销步；writtenPoints 回显本次请求回执（unchanged=true），可用 pointsOffset 分页",
            }));
            values_after = Some(values_before.clone());
            digest_after = Some(digest_before.clone());
            offline_render_support_with_lane(project, lane, &target)
        } else {
            // Validate only the affected lane instead of re-validating 10k untouched MIDI notes.
            sim_lane
                .validate()
                .map_err(|error| error::from_model("automation lane validate", &error))?;
            let after = AutomationReading::read_batch_with_lane(
                project,
                Some(&sim_lane),
                &target,
                &read_ticks,
            )?;
            values_after = Some(after);
            let is_dry_run = arguments
                .get("dryRun")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if is_dry_run {
                let mut simulated = project.clone();
                for w in &writes {
                    w.op.apply(&mut simulated)
                        .map_err(|error| error::from_model("automation batch simulate", &error))?;
                }
                digest_after = Some(digest_of(&simulated)?);
            }
            if writes.len() == 1 {
                write = writes.first().cloned();
            }
            let support = offline_render_support_with_lane(project, Some(&sim_lane), &target);
            simulated_lane = Some(sim_lane);
            support
        }
    } else if let Some(raw_point) = arguments.get("point") {
        let (point_id, point) = parse_point(
            arguments,
            raw_point,
            &target_label,
            domain,
            &unit,
            lane_kind,
            lane,
            resolved_param_name.as_deref(),
        )?;
        if let Some(warning) = beyond_project_end_warning(&[point.tick], project_end_tick) {
            plan_warnings.push(warning);
        }
        if let Some(raw_value) = raw_point.get("value").and_then(Value::as_f64) {
            let stored = f64::from(point.value);
            if raw_value != stored {
                let error = (raw_value - stored).abs();
                plan_warnings.push(serde_json::json!({
                    "code": "pointValueRoundedToF32",
                    "severity": "warning",
                    "blocking": false,
                    "roundedCount": 1,
                    "maxAbsError": error,
                    "samples": [{
                        "tick": point.tick,
                        "requestedValue": raw_value,
                        "storedValue": stored,
                        "absError": error,
                    }],
                    "message": "automation 点值以 f32 存储，输入 f64 精度被舍入",
                }));
            }
        }
        if let Some(existing) = lane.and_then(|lane| {
            lane.points
                .values()
                .find(|existing| existing.tick == point.tick && existing.id != point_id)
        }) {
            plan_warnings.push(serde_json::json!({
                "code": "pointTickCollisionExistingPoint",
                "severity": "warning",
                "blocking": false,
                "collisions": [{
                    "tick": point.tick,
                    "existingPointId": existing.id.to_canonical_string(),
                    "newPointId": point_id.to_canonical_string(),
                }],
                "message": "同 tick 已有不同 pointId 的点；本次插入形成同 tick 多点",
            }));
        }
        let old_point = lane.and_then(|lane| lane.points.get(&point_id)).copied();
        if old_point == Some(point) {
            // ISS-MXW38WUG-D88E6A：同值重写不产生变更、不消耗撤销步。
            receipt.push(AutomationWrite {
                point_id,
                tick: point.tick,
                value: point.value,
                curve: point.curve,
                existed: true,
                old_value: Some(point.value),
                unchanged: true,
                op: Op::SetAutomationPoint {
                    target,
                    point_id,
                    old_point,
                    new_point: point,
                },
            });
            plan_warnings.push(serde_json::json!({
                "code": "noEffectiveWrites",
                "severity": "info",
                "blocking": false,
                "reason": "pointUnchanged",
                "requestedCount": 1,
                "writtenCount": 0,
                "message": "该点与现有 lane 状态相同，未生成写入/撤销步；writtenPoints 回显本次请求回执（unchanged=true）",
            }));
            values_after = Some(values_before.clone());
            digest_after = Some(digest_before.clone());
            offline_render_support_with_lane(project, lane, &target)
        } else {
            point
                .validate()
                .map_err(|error| error::from_model("automation point validate", &error))?;
            let op = Op::SetAutomationPoint {
                target,
                point_id,
                old_point,
                new_point: point,
            };
            let mut sim_lane = lane
                .cloned()
                .unwrap_or_else(|| AutomationLane::implicit(target));
            if sim_lane.bound_device_id.is_none() {
                sim_lane.bound_device_id = current_device_id;
            }
            sim_lane.points.insert(point_id, point);
            sim_lane
                .validate()
                .map_err(|error| error::from_model("automation lane validate", &error))?;
            let after = AutomationReading::read_batch_with_lane(
                project,
                Some(&sim_lane),
                &target,
                &read_ticks,
            )?;
            values_after = Some(after);
            let is_dry_run = arguments
                .get("dryRun")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if is_dry_run {
                let mut simulated = project.clone();
                op.apply(&mut simulated)
                    .map_err(|error| error::from_model("automation point simulate", &error))?;
                digest_after = Some(digest_of(&simulated)?);
            }
            let w = AutomationWrite {
                point_id,
                tick: point.tick,
                value: point.value,
                curve: point.curve,
                existed: old_point.is_some(),
                old_value: old_point.map(|old| old.value),
                unchanged: false,
                op,
            };
            write = Some(w.clone());
            receipt.push(w.clone());
            writes.push(w);
            let support = offline_render_support_with_lane(project, Some(&sim_lane), &target);
            simulated_lane = Some(sim_lane);
            support
        }
    } else {
        offline_render_support_with_lane(project, lane, &target)
    };
    let (applied_in_offline_render, residual_reason, offline_render_error) = offline_support;
    if !applied_in_offline_render {
        for reading in values_before.iter_mut().chain(
            values_after
                .as_mut()
                .map_or(&mut [][..], Vec::as_mut_slice)
                .iter_mut(),
        ) {
            reading.disclose_static_wins();
        }
    }

    let response_lane: Option<&AutomationLane> = simulated_lane.as_ref().or(lane);
    let points = response_lane
        .map(AutomationLane::points_in_tick_order)
        .unwrap_or_default();
    let lane_exists = response_lane.is_some();
    let read_enabled = response_lane.is_some_and(|lane| lane.read_enabled);
    let write_mode = response_lane.map(|lane| serde_name(&lane.write_mode));
    let domain = response_lane
        .and_then(AutomationLane::effective_domain)
        .or_else(|| target.nominal_domain())
        .map(|domain| (domain.min(), domain.max()));

    Ok(AutomationEdit {
        locale,
        track_id,
        target,
        target_label,
        lane_kind,
        resolved_param_name,
        points,
        lane_exists,
        read_enabled,
        write_mode,
        unit,
        domain,
        read_ticks,
        values_before,
        write,
        writes,
        receipt,
        values_after,
        digest_before,
        digest_after,
        applied_in_offline_render,
        residual_reason,
        offline_render_error,
        resolved_ids: Value::Object(Default::default()),
        plan_warnings,
        points_offset,
        points_limit,
        written_points_offset: points_offset,
        written_points_limit: points_limit,
    })
}

/// `(applied, residual, probe_error)` —— 写侧读数的**唯一**计算处。
fn offline_render_support_with_lane(
    project: &YebanProjectV1,
    lane: Option<&AutomationLane>,
    target: &AutomationTarget,
) -> (bool, Option<LaneResidual>, Option<String>) {
    let status = super::render::offline_lane_status(project, target);
    let Some(lane) = lane else {
        // No lane exists: there is nothing to apply or warn about. Keep an
        // offline probe failure visible, but do not report a residual reason
        // for a lane that does not exist.
        return (false, None, status.error);
    };
    let evaluable = lane.read_enabled && !lane.points.is_empty();
    (evaluable && status.supported, status.residual, status.error)
}

/// 读 `ticks` 实参（缺省空；每个元素必须是非负整数；条数有护栏）。
fn parse_read_ticks(arguments: &Map<String, Value>) -> Result<Vec<u64>, Fault> {
    let value = some_or_return!(arguments.get("ticks"), Ok(Vec::new()));
    let items = some_or_return!(
        value.as_array(),
        Err(Fault::invalid_param_msg("`ticks` 必须是整数数组"))
    );
    if items.len() > MAX_READ_TICKS {
        let actual = items.len();
        return Err(fault_json!(invalid_param, format!(
                "`ticks` 最多 {MAX_READ_TICKS} 个 (实际 {actual}) —— 一次读几万个值会撑爆 Agent 上下文"
            ), "field": "ticks", "limit": MAX_READ_TICKS, "actual": actual));
    }
    let mut ticks = Vec::with_capacity(items.len());
    for item in items {
        ticks.push(item.as_u64().ok_or_else(|| {
            Fault::invalid_param_msg(format!("`ticks` 的元素必须是非负整数, 实际收到 {item}"))
        })?);
    }
    Ok(extension_pure::read_ticks(&ticks))
}

/// 解析响应点回显分页窗口（`pointsOffset` / `pointsLimit`，缺省 0 / 64）。
///
/// T-FIX-2021220 (ISS-MYCA2SC7-579309): `pointsLimit` 的合法区间只有
/// 1..=MAX_POINTS_LIMIT（0 不合法），故负数、0 与超上限共用同一
/// `pointsLimitOutOfRange` 理由与文案，并带 min/max 让恢复层把
/// nextStep 修正进合法区间；不得对负数声称「必须是非负整数」而拒绝 0。
fn parse_points_window(arguments: &Map<String, Value>) -> Result<(usize, usize), Fault> {
    let offset = match arguments.get(POINTS_OFFSET_PARAM) {
        None | Some(Value::Null) => 0usize,
        Some(raw) => match raw.as_u64() {
            Some(value) => usize::try_from(value).unwrap_or(usize::MAX),
            None => {
                let mut data = serde_json::json!({
                    "field": POINTS_OFFSET_PARAM,
                    "reason": "invalidPointsOffset",
                    "received": raw.clone(),
                });
                // 负整数带 min，恢复层据此把 nextStep 修正为 0；
                // 非整数不带，避免把 1.5 之类钳位后仍非法的值冒充修正。
                if raw.as_i64().is_some_and(|value| value < 0) {
                    data["min"] = Value::from(0);
                }
                return Err(Fault::invalid_param(
                    format!("`{POINTS_OFFSET_PARAM}` 必须是非负整数，实际收到 {raw}"),
                    data,
                ));
            }
        },
    };
    let limit = match arguments.get(POINTS_LIMIT_PARAM) {
        None | Some(Value::Null) => DEFAULT_POINTS_LIMIT,
        Some(raw) => {
            let in_range = raw
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .filter(|value| (1..=MAX_POINTS_LIMIT).contains(value));
            match in_range {
                Some(value) => value,
                None if raw.as_i64().is_some() || raw.as_u64().is_some() => {
                    return Err(fault_json!(
                        invalid_param,
                        format!(
                            "`{POINTS_LIMIT_PARAM}` 必须在 1..={MAX_POINTS_LIMIT}，实际收到 {raw}"
                        ),
                        "field": POINTS_LIMIT_PARAM,
                        "reason": "pointsLimitOutOfRange",
                        "min": 1,
                        "max": MAX_POINTS_LIMIT,
                        "received": raw.clone(),
                    ));
                }
                None => {
                    return Err(fault_json!(
                        invalid_param,
                        format!(
                            "`{POINTS_LIMIT_PARAM}` 必须是 1..={MAX_POINTS_LIMIT} 的整数，实际收到 {raw}"
                        ),
                        "field": POINTS_LIMIT_PARAM,
                        "reason": "invalidPointsLimit",
                        "received": raw.clone(),
                    ));
                }
            }
        }
    };
    Ok((offset, limit))
}

/// ISS-MYC9373U-52BD16: points past the current content end are legal
/// future arrangement, but must never land silently. One aggregated
/// warning names the project end and every offending tick (bounded list).
fn beyond_project_end_warning(ticks: &[u64], project_end_tick: u64) -> Option<Value> {
    let beyond: Vec<u64> = ticks
        .iter()
        .copied()
        .filter(|tick| *tick > project_end_tick)
        .collect();
    if beyond.is_empty() {
        return None;
    }
    Some(serde_json::json!({
        "code": "automationPointBeyondProjectEnd",
        "severity": "warning",
        "blocking": false,
        "projectEndTick": project_end_tick,
        "beyondEndCount": beyond.len(),
        "beyondEndTicks": beyond.iter().take(16).copied().collect::<Vec<_>>(),
        "beyondEndTicksTruncated": beyond.len() > 16,
        "message": format!(
            "{} 个自动化点 tick 超出工程内容末端 {project_end_tick}（最大 {}）；点已写入但位于当前内容之外，overview 时长不含这些点，save/reopen 后仍保留",
            beyond.len(),
            beyond.iter().max().copied().unwrap_or(0)
        ),
        "hint": "若非有意预写未来段落，请把 tick 改到工程内容范围内，或先延长 clip/section 再写点",
    }))
}

/// 构造 `point.tick` 解析失败的故障：六种 `reason`（`missingTick` /
fn tick_fault(
    arguments: &Map<String, Value>,
    max: u64,
    expected: &Value,
    message: String,
    received: Value,
    reason: &str,
) -> Fault {
    let mut template = arguments.clone();
    if let Some(point) = template.get_mut("point").and_then(Value::as_object_mut) {
        point.insert("tick".to_owned(), Value::from(0));
    }
    if let Some(points) = template.get_mut("points").and_then(Value::as_array_mut) {
        for item in points.iter_mut() {
            if let Some(obj) = item.as_object_mut() {
                let valid = obj
                    .get("tick")
                    .and_then(Value::as_u64)
                    .is_some_and(|tick| tick <= max);
                if !valid {
                    obj.insert("tick".to_owned(), Value::from(0));
                }
            }
        }
    }
    fault_json!(invalid_param, message, "field": "point.tick",
    "reason": reason,
    "received": received,
    "min": 0,
    "max": max,
    "expected": expected,
    "nextStep": {
        "tool": "yeban_edit_automation",
        "arguments": Value::Object(template),
        // The template tick is a substituted placeholder (0), not a
        // correction the caller chose: replaying it as-is would write
        // tick 0 and may overwrite an existing point there
        // (ISS-MYCA2R0O-C488FB).
        "needsReplacement": true,
        "action": format!("把 point.tick 改到 0..={max} 范围内后重试；模板中的 tick 是占位值，不要原样重放")
    })
}

/// 解析 `point.tick`：区分非数字、负数、非整数与超出 u64 上限四类失败。
fn parse_point_tick(arguments: &Map<String, Value>, raw: Option<&Value>) -> Result<u64, Fault> {
    // ISS-MYC9373U-52BD16 + ISS-MXSOI4CZ-A9984C + ISS-MY9RJKPP-23B514:
    // automation ticks share the model timeline cap with placements,
    // tempo and time-signature points; 1e12 / i64max / u64max ticks
    // must reject here instead of persisting and poisoning exports.
    let max = yeban_model::project::MAX_TIMELINE_TICK;
    let expected = serde_json::json!({
        "type": "integer",
        "min": 0,
        "max": max,
    });
    let raw = some_or_return!(
        raw,
        Err(tick_fault(
            arguments,
            max,
            &expected,
            "`point.tick` 必须是非负整数, 实际未提供".to_owned(),
            Value::Null,
            "missingTick",
        ))
    );
    let Value::Number(number) = raw else {
        let received = match raw {
            Value::String(text) => Value::String(text.clone()),
            other => Value::String(other.to_string()),
        };
        return Err(tick_fault(
            arguments,
            max,
            &expected,
            format!("`point.tick` 必须是整数, 实际收到 {received}"),
            received,
            "nonNumericTick",
        ));
    };
    if number.is_u64() {
        let value = number.as_u64().unwrap_or(u64::MAX);
        if value > max {
            return Err(tick_fault(
                arguments,
                max,
                &expected,
                format!("`point.tick` 超出工程时间轴上限 {max}，实际收到 {value}；整批未写入"),
                Value::from(value),
                "tickOutOfRange",
            ));
        }
        return Ok(value);
    }
    if number.is_i64() {
        let value = number.as_i64().unwrap_or(i64::MIN);
        return Err(tick_fault(
            arguments,
            max,
            &expected,
            format!("`point.tick` 不能为负数, 实际收到 {value}"),
            Value::from(value),
            "negativeTick",
        ));
    }
    let value = some_or_return!(
        number.as_f64(),
        Err(tick_fault(
            arguments,
            max,
            &expected,
            "`point.tick` 必须是整数, 实际收到超出 JSON 数值范围的值".to_owned(),
            Value::String(number.to_string()),
            "nonNumericTick",
        ))
    );
    if !value.is_finite() {
        return Err(tick_fault(
            arguments,
            max,
            &expected,
            "`point.tick` 必须是有限整数".to_owned(),
            Value::String(number.to_string()),
            "nonFiniteTick",
        ));
    }
    // ISS-MYC93XX5-ADEB0B: an integer literal past u64 (2^64) or below
    // i64 (-u64max) reaches here as an integer-valued f64. It is out of
    // range, not non-integer, and its echo must not float-ify into
    // scientific notation: expand the held f64 to an exact integer
    // string and disclose that JSON double rounding may have moved the
    // low digits from the literal the caller sent.
    let overflow_echo = |value: f64| -> String {
        if value.abs() < 1e30 {
            format!("{value:.0}")
        } else {
            number.to_string()
        }
    };
    if value < 0.0 {
        if value.fract() == 0.0 && value < i64::MIN as f64 {
            let echo = overflow_echo(value);
            return Err(tick_fault(
                arguments,
                max,
                &expected,
                format!(
                    "`point.tick` 不能为负数, 实际收到约 {echo}（超出 i64 范围，JSON 数值按双精度近似，低位可能与原字面量不同）"
                ),
                Value::String(echo),
                "negativeTick",
            ));
        }
        return Err(tick_fault(
            arguments,
            max,
            &expected,
            format!("`point.tick` 不能为负数, 实际收到 {number}"),
            Value::Number(number.clone()),
            "negativeTick",
        ));
    }
    if value.fract() == 0.0 && value > max as f64 {
        // `u64::MAX as f64` rounds up to exactly 2^64, which is itself
        // past u64, so the comparison is inclusive.
        if value >= u64::MAX as f64 {
            let echo = overflow_echo(value);
            return Err(tick_fault(
                arguments,
                max,
                &expected,
                format!(
                    "`point.tick` 超出工程时间轴上限 {max}，实际收到约 {echo}（超出 u64 范围，JSON 数值按双精度近似，低位可能与原字面量不同）；整批未写入"
                ),
                Value::String(echo),
                "tickOutOfRange",
            ));
        }
        return Err(tick_fault(
            arguments,
            max,
            &expected,
            format!("`point.tick` 超出工程时间轴上限 {max}，实际收到 {number}；整批未写入"),
            Value::Number(number.clone()),
            "tickOutOfRange",
        ));
    }
    // Reject any JSON floating-point number (e.g. 480.0 or -0.0) strictly to match other integer tick fields.
    Err(tick_fault(
        arguments,
        max,
        &expected,
        format!("point.tick must be an integer (no decimal point), got {number}"),
        Value::Number(number.clone()),
        "nonIntegerTick",
    ))
}

/// DeviceParam 自动化的有效值域：优先取效果参数契约，其次内置合成器参数表。
fn device_param_value_domain(name: &str) -> Option<(f32, f32)> {
    if let Some((_, spec)) = crate::effect_params::recognise(name) {
        return Some((spec.min as f32, spec.max as f32));
    }
    super::notes::builtin_instrument_param_range(name).map(|(min, max, _)| (min as f32, max as f32))
}

/// Returns `true` for convolution IR synthesis parameters that are baked into
/// the IR at plan time and cannot be automated dynamically (`ISS-MY0KO5OF-D0F44D`).
/// `conv_ir_gain_db` / `conv_ir_gain` remain automatable in offline render.
fn is_baked_only_device_param(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "conv_ir_preset"
            | "conv_ir_decay_s"
            | "conv_ir_decay"
            | "conv_ir_seed"
            | "conv_ir_stereo"
            | "conv_ir_len_s"
            | "conv_ir_len"
            | "conv_ir_lowpass_hz"
            | "conv_ir_lp_hz"
            | "conv_ir_highpass_hz"
            | "conv_ir_hp_hz"
            | "conv_ir_predelay_s"
            | "conv_ir_pre_delay_s"
            | "conv_ir_predelay"
    )
}

/// 拒绝点对象里 [`AUTOMATION_POINT_FIELDS`] 之外的键。
///
/// `point`（单点）与 `points[]`（批量元素）共用 [`parse_point`] 这一处解析，
/// 因此未知键校验也只有这一份：`delta`/`deviceId`/`bogusKey` 等不会被静默吞掉。
fn reject_unknown_point_fields(object: &Map<String, Value>) -> Result<(), Fault> {
    let mut unknown: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !AUTOMATION_POINT_FIELDS.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let first_field = bounded_echo(&format!("point.{}", unknown[0]));
    Err(fault_json!(
        invalid_param,
        format!(
            "`point` 里有不支持的键: {} (支持集合: {:?}; 未知键不会被静默忽略, 写入值为绝对值而非增量)",
            bounded_echo(&unknown.join(", ")),
            AUTOMATION_POINT_FIELDS
        ),
        "reason": "unknownPointField",
        "field": first_field,
        "unsupportedFields": bounded_echo_items(&unknown),
        "unsupportedFieldsTotal": unknown.len(),
        "unsupportedFieldsTruncated": unknown.len() > MAX_ECHO_LIST_ITEMS,
        "supportedPointFields": AUTOMATION_POINT_FIELDS,
        "hint": "点对象只接受 tick / value / curve / pointId / articulation（CC20 技法名）；增量语义不在本工具支持范围"
    ))
}

/// 解析 `point` 实参 → `(点身份, 模型点)`。
///
/// `existing_lane` 用于 ISS-MXW38XIT-01B623：省略 `curve` 时沿用该点原有曲线，
/// 不再静默重置成 `Linear`。
#[allow(clippy::too_many_arguments)]
fn parse_point(
    arguments: &Map<String, Value>,
    raw: &Value,
    target_label: &str,
    domain: Option<(f32, f32)>,
    unit: &str,
    lane_kind: LaneKind,
    existing_lane: Option<&AutomationLane>,
    resolved_param_name: Option<&str>,
) -> Result<(EntityId, AutomationPoint), Fault> {
    let lane_name = format!("{lane_kind:?}");
    let object = raw.as_object().ok_or_else(|| {
        Fault::invalid_param_msg(
            "`point` 必须是对象, 形如 {\"tick\": 0, \"value\": -6.0, \"curve\": \"Linear\"}",
        )
    })?;
    reject_unknown_point_fields(object)?;
    let tick = parse_point_tick(arguments, object.get("tick"))?;
    let articulation_zone = if let Some(raw_art) = object.get("articulation") {
        let art_str = raw_art.as_str().ok_or_else(|| {
            fault_json!(
                invalid_param,
                format!("`point.articulation` 必须是字符串, 实际收到 {raw_art}"),
                "field": "point.articulation",
                "reason": "invalidArticulationType"
            )
        })?;
        if lane_kind != LaneKind::MidiCc
            || !(target_label.ends_with("#cc20") || target_label.contains("#cc20@"))
        {
            return Err(fault_json!(
                invalid_param,
                format!("`point.articulation` 仅适用于 `MidiCc` CC20（民族器乐技法分区）, 当前目标为 {target_label}"),
                "field": "point.articulation",
                "reason": "articulationRequiresCc20",
                "target": target_label
            ));
        }
        let parsed = yeban_model::articulation::FolkArticulation::parse(art_str).ok_or_else(|| {
            fault_json!(
                invalid_param,
                format!("未知技法名 `{art_str}`; CC20 合法技法: normal / grace_slide_up / instrument_special / tail_turn"),
                "field": "point.articulation",
                "reason": "unknownCc20Articulation",
                "received": art_str,
                "validCc20Articulations": ["normal", "grace_slide_up", "instrument_special", "tail_turn"]
            )
        })?;
        let Some((lo, hi, canonical)) = parsed.cc20_zone() else {
            return Err(fault_json!(
                invalid_param,
                format!("技法 `{}` ({}) 没有 CC20 分区，请改用键位开关 MIDI {:?}（在 `yeban_edit_notes` 的 `note.articulation` 中指定）", parsed.id(), parsed.zh_label(), parsed.keyswitch_midi()),
                "field": "point.articulation",
                "reason": "articulationKeyswitchOnly",
                "articulation": parsed.id(),
                "keyswitchMidi": parsed.keyswitch_midi(),
                "validCc20Articulations": ["normal", "grace_slide_up", "instrument_special", "tail_turn"]
            ));
        };
        Some((parsed, lo, hi, canonical))
    } else {
        None
    };
    let value = if let Some((art, lo, hi, canonical)) = articulation_zone {
        match object.get("value") {
            None | Some(Value::Null) => f64::from(canonical),
            Some(raw_v) => {
                let v = raw_v.as_f64().ok_or_else(|| {
                    fault_json!(
                        invalid_param,
                        format!("`point.value` 必须是有限数字, 实际收到 {raw_v}"),
                        "field": "point.value",
                        "reason": "valueMustBeNumber"
                    )
                })?;
                if !(f64::from(lo)..=f64::from(hi)).contains(&v) {
                    return Err(fault_json!(
                        invalid_param,
                        format!("`point.value` = {v} 不在技法 `{}` 的 CC20 分区 {lo}..={hi} 内（规范值 {canonical}）", art.id()),
                        "field": "point.value",
                        "reason": "articulationValueMismatch",
                        "articulation": art.id(),
                        "zoneMin": lo,
                        "zoneMax": hi,
                        "canonicalValue": canonical,
                        "received": v
                    ));
                }
                v
            }
        }
    } else {
        object.get("value").and_then(Value::as_f64).ok_or_else(|| {
        // ISS-MYBWK8KG-AE2649: a non-numeric `point.value` ("NaN" string,
        // null, bool, ...) is a TYPE error, not an out-of-range number.
        // Tag it `valueMustBeNumber` so the recovery layer keeps the
        // rejected value verbatim, marks the template `needsReplacement`
        // and asks for a finite number, instead of fabricating a
        // replayable "clamped" value (-60 dB / 0) the caller never asked
        // for. Numeric out-of-range below keeps the clamped template.
        let received = match object.get("value") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::String(text)) => Value::String(bounded_echo(text)),
            Some(other) if other.to_string().len() <= 128 => other.clone(),
            Some(other) => serde_json::json!({
                "truncated": true,
                "receivedChars": other.to_string().len(),
            }),
        };
        let mut data = serde_json::json!({
            "field": "point.value",
            "reason": "valueMustBeNumber",
            "received": received,
            "lane": lane_name,
            "unit": unit,
            "hint": "把 `point.value` 改成有限数字后重试；非数值输入没有可钳位的数值，模板不会替你填入任意数值",
        });
        if let Some((min, max)) = domain
            && let Some(obj) = data.as_object_mut()
        {
            obj.insert("min".to_owned(), Value::from(min));
            obj.insert("max".to_owned(), Value::from(max));
            obj.insert(
                "validRange".to_owned(),
                serde_json::json!({ "min": min, "max": max }),
            );
        }
        Fault::invalid_param(
            format!("`point.value` must be a finite number (lane={lane_name}, unit={unit})"),
            data,
        )
    })?
    };
    #[allow(clippy::cast_possible_truncation)]
    let value = value as f32;
    if !value.is_finite() {
        let mut data = serde_json::json!({
            "field": "point.value",
            "value": value,
            "reason": "nonFiniteValue",
            "lane": lane_name,
            "unit": unit,
        });
        if let Some((min, max)) = domain
            && let Some(obj) = data.as_object_mut()
        {
            obj.insert("min".to_owned(), Value::from(min));
            obj.insert("max".to_owned(), Value::from(max));
            obj.insert(
                "validRange".to_owned(),
                serde_json::json!({ "min": min, "max": max }),
            );
        }
        return Err(Fault::out_of_range(
            format!("`point.value` must be finite (lane={lane_name}, unit={unit}), got {value}"),
            data,
        ));
    }
    if lane_kind == LaneKind::DeviceParam
        && let Some(param_name) = resolved_param_name
    {
        // ISS-MYBWK8KG-AE2649: the shared DeviceParam validator reports
        // `deviceParamOutOfRange` without naming the automation field
        // (builtin params carry no `field` at all, discrete params say
        // bare `value`), so the recovery layer could not clamp
        // `point.value` and replayed the illegal number verbatim while
        // TrackVolume/TrackPan/MidiCc got clamped templates. Pin the
        // error to `point.value` (batch callers remap it to
        // `points[i].value`) and backfill the legal range so numeric
        // out-of-range resolves to the nearest legal bound.
        super::notes::validate_device_param_value(param_name, value).map_err(|err| match err {
            Fault::Domain {
                code,
                message,
                data,
            } => {
                let mut obj = match data {
                    Some(Value::Object(obj)) => obj,
                    _ => Map::new(),
                };
                obj.insert("field".to_owned(), Value::from("point.value"));
                obj.entry("lane".to_owned())
                    .or_insert_with(|| Value::from(lane_name.clone()));
                obj.entry("unit".to_owned())
                    .or_insert_with(|| Value::from(unit));
                if let Some((min, max)) = domain {
                    obj.entry("min".to_owned())
                        .or_insert_with(|| Value::from(min));
                    obj.entry("max".to_owned())
                        .or_insert_with(|| Value::from(max));
                    obj.entry("validRange".to_owned())
                        .or_insert_with(|| serde_json::json!({ "min": min, "max": max }));
                }
                Fault::Domain {
                    code,
                    message,
                    data: Some(Value::Object(obj)),
                }
            }
            other => other,
        })?;
    }
    if let Some((min, max)) = domain
        && (value < min || value > max)
    {
        return Err(fault_json!(
            out_of_range,
            format!("`point.value` {value} out of range [{min}, {max}] (lane={lane_name}, unit={unit})"),
            "field": "point.value",
            "lane": lane_name,
            "unit": unit,
            "value": value,
            "min": min,
            "max": max,
            "domainMin": min,
            "domainMax": max,
            "validRange": { "min": min, "max": max },
        ));
    }
    let nested_point_id = object.get("pointId").filter(|value| !value.is_null());
    let top_level_point_id = arguments.get("pointId").filter(|value| !value.is_null());
    let parse_pid = |raw: &Value, field: &str| -> Result<EntityId, Fault> {
        let text = raw.as_str().ok_or_else(|| {
            fault_json!(
                invalid_param,
                format!("`{field}` 必须是 26 字符 ULID 字符串"),
                "field": field,
                "reason": "pointIdMustBeString",
                "received": raw.clone(),
            )
        })?;
        parse_entity(field, text)
    };
    let point_id = match (nested_point_id, top_level_point_id) {
        (Some(nested), Some(top)) => {
            let nested_id = parse_pid(nested, "point.pointId")?;
            let top_id = parse_pid(top, "pointId")?;
            if nested_id != top_id {
                return Err(fault_json!(
                    invalid_param,
                    format!(
                        "`point.pointId` ({}) 与顶层 `pointId` ({}) 指向不同身份，自相矛盾",
                        nested_id.to_canonical_string(),
                        top_id.to_canonical_string()
                    ),
                    "reason": "conflictingPointIds",
                    "pointPointId": nested_id.to_canonical_string(),
                    "pointId": top_id.to_canonical_string(),
                    "hint": "只保留一个显式 pointId（`point.pointId` 或顶层 `pointId`）",
                ));
            }
            nested_id
        }
        (Some(nested), None) => parse_pid(nested, "point.pointId")?,
        (None, Some(top)) => parse_pid(top, "pointId")?,
        (None, None) => {
            let derived = deterministic_id(&extension_pure::point_label(target_label, tick));
            if let Some(lane) = existing_lane
                && !lane.points.contains_key(&derived)
            {
                let mut at_tick = lane.points.values().filter(|p| p.tick == tick);
                match (at_tick.next(), at_tick.next()) {
                    (Some(only), None) => only.id,
                    _ => derived,
                }
            } else {
                derived
            }
        }
    };
    // ISS-MYCAG9VP-3CCD3A: only an omitted `curve` inherits the existing
    // point's curve (or Linear for a new point); an explicit `null` is a
    // type error and must reject loudly via `parse_curve`, never fake-succeed.
    let curve = match object.get("curve") {
        Some(raw) => parse_curve(Some(raw), "point")?,
        None => existing_lane
            .and_then(|lane| lane.points.get(&point_id))
            .map_or(CurveType::Linear, |point| point.curve),
    };
    Ok((
        point_id,
        AutomationPoint {
            id: point_id,
            tick,
            value,
            curve,
        },
    ))
}

/// `serde` 派生名（`project.json` 里的写法），失败时给 `"unknown"`（绝不 panic）。
fn serde_name<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// 工程内容摘要（与 `Domain::project_digest` 同口径：规范化 JSON 的 SHA-256，流式零大缓冲分配）。
fn digest_of(project: &YebanProjectV1) -> Result<String, Fault> {
    super::store::digest_of_project(project)
}

/// **施加**一次自动化编辑：提交那一条 op（若有），并校验预测与真实结果一致。
pub fn apply(
    domain: &mut super::Domain,
    edit: &AutomationEdit,
) -> Result<crate::tools::ToolResponse, Fault> {
    let mut committed_digest: Option<String> = None;
    if !edit.writes.is_empty() {
        let now_ms = domain.now_ms();
        let ops: Vec<Op> = edit.writes.iter().map(|w| w.op.clone()).collect();
        let message = if edit.writes.len() == 1 {
            let write = &edit.writes[0];
            format!(
                "edit_automation {} tick {} = {}",
                edit.target_label, write.tick, write.value
            )
        } else {
            format!(
                "edit_automation {} batch {} points",
                edit.target_label,
                edit.writes.len()
            )
        };
        let commit = {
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
                    message,
                    ops,
                },
            )
            .map_err(super::undo_refusal_to_fault)?
        };
        // Compute the post-commit digest ONCE and cache it in `active.cached_digest`.
        let actual = domain
            .project_digest()
            .ok_or_else(super::no_active_project)?;
        if let Some(predicted_digest) = edit.digest_after.as_deref()
            && predicted_digest != actual.as_str()
        {
            return Err(
                fault_json!(conflict, "自动化写入后的工程摘要与只读规划的预测不一致 (预览会撒谎)", "predicted": predicted_digest,
                    "actual": actual,
                    "commit": commit.to_canonical_string(),),
            );
        }
        committed_digest = Some(actual);
        if let Some(predicted) = &edit.values_after {
            let project = domain
                .active_project()
                .ok_or_else(super::no_active_project)?;
            let mut actual_readings =
                AutomationReading::read_batch(project, &edit.target, &edit.read_ticks)?;
            if !edit.applied_in_offline_render {
                for reading in &mut actual_readings {
                    reading.disclose_static_wins();
                }
            }
            if &actual_readings != predicted {
                return Err(
                    fault_json!(conflict, "自动化写入后的读数与只读规划的预测不一致 (预览会撒谎)", "predicted": predicted.iter().map(|r| r.to_value()).collect::<Vec<_>>(),
                        "actual": actual_readings.iter().map(|r| r.to_value()).collect::<Vec<_>>(),
                        "commit": commit.to_canonical_string(),),
                );
            }
        }
    }
    let mut data = edit.data()?;
    if let Value::Object(map) = &mut data {
        if let Some(digest) = committed_digest {
            map.insert("projectDigestAfter".to_owned(), Value::from(digest));
        }
        map.insert("applied".to_owned(), Value::from(!edit.writes.is_empty()));
        map.insert("commitCount".to_owned(), Value::from(domain.commit_count()));
    }
    Ok(crate::tools::ToolResponse::success(data))
}

/// 一行自动化总览（只读）：一个泳道的**定位入口**与读数快照。
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationOverviewRow {
    /// 泳道所属音轨。
    pub track_id: EntityId,
    /// 泳道目标（唯一寻址）。
    pub target: AutomationTarget,
    /// 人读名：`<轨名> · <参数>`。
    pub label: String,
    /// 点数。
    pub point_count: usize,
    /// 有效取值域 `(min, max)`（泳道覆盖优先，否则目标固有值域）。
    pub domain: Option<(f32, f32)>,
    /// 采样点值的实际最小（没有点时为 `None`）。
    pub value_min: Option<f32>,
    /// 采样点值的实际最大（没有点时为 `None`）。
    pub value_max: Option<f32>,
    /// 查询 tick 上**唯一求值入口**的返回值；`None` = 本泳道无可用自动化值
    pub current_value: Option<f32>,
    /// 读开关。
    pub read_enabled: bool,
    /// 写模式名（`off` / `write` / `touch` / `latch`）。
    pub write_mode: &'static str,
}

impl AutomationOverviewRow {
    /// JSON 形态（键名与 MCP 回执同风格：camelCase）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("trackId".to_owned(), Value::from(self.track_id.to_string()));
        map.insert("label".to_owned(), Value::from(self.label.clone()));
        map.insert("pointCount".to_owned(), Value::from(self.point_count));
        map.insert(
            "domain".to_owned(),
            self.domain.map_or(
                Value::Null,
                |(min, max)| serde_json::json!({ "min": min, "max": max }),
            ),
        );
        map.insert(
            "valueMin".to_owned(),
            self.value_min.map_or(Value::Null, Value::from),
        );
        map.insert(
            "valueMax".to_owned(),
            self.value_max.map_or(Value::Null, Value::from),
        );
        map.insert(
            "currentValue".to_owned(),
            self.current_value.map_or(Value::Null, Value::from),
        );
        map.insert("readEnabled".to_owned(), Value::from(self.read_enabled));
        map.insert("writeMode".to_owned(), Value::from(self.write_mode));
        map.insert("lane".to_owned(), lane_handle(&self.target));
        Value::Object(map)
    }
}

/// 泳道的机器可读寻址形态（六类同一形状）—— 供"定位到对应泳道"。
fn lane_handle(target: &AutomationTarget) -> Value {
    match *target {
        AutomationTarget::TrackVolume { track_id } => serde_json::json!({
            "kind": "trackVolume", "trackId": track_id.to_string()
        }),
        AutomationTarget::TrackPan { track_id } => serde_json::json!({
            "kind": "trackPan", "trackId": track_id.to_string()
        }),
        AutomationTarget::SendGain { track_id, edge_id } => serde_json::json!({
            "kind": "sendGain", "trackId": track_id.to_string(), "edgeId": edge_id.to_string()
        }),
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } => serde_json::json!({
            "kind": "deviceParam", "trackId": track_id.to_string(),
            "slotIndex": slot_index, "paramIndex": param_index
        }),
        AutomationTarget::Macro {
            track_id,
            macro_index,
        } => serde_json::json!({
            "kind": "macro", "trackId": track_id.to_string(), "macroIndex": macro_index
        }),
        AutomationTarget::MidiCc {
            track_id,
            controller,
            channel,
        } => serde_json::json!({
            "kind": "midiCc", "trackId": track_id.to_string(), "controller": controller,
            "channel": channel
        }),
    }
}

/// 参数的人读名（不含轨名）。
fn target_parameter_label(target: &AutomationTarget) -> String {
    match *target {
        AutomationTarget::TrackVolume { .. } => "音量".to_owned(),
        AutomationTarget::TrackPan { .. } => "声相".to_owned(),
        AutomationTarget::SendGain { edge_id, .. } => {
            let mut short = edge_id.to_string();
            short.truncate(8);
            format!("发送增益 {short}")
        }
        AutomationTarget::DeviceParam {
            slot_index,
            param_index,
            ..
        } => format!("设备 {slot_index} 参数 {param_index}"),
        AutomationTarget::Macro { macro_index, .. } => format!("宏 {macro_index}"),
        AutomationTarget::MidiCc { controller, .. } => format!("MIDI CC {controller}"),
    }
}

/// 写模式名（`off` / `write` / `touch` / `latch`）。
fn write_mode_name(mode: yeban_model::AutomationWriteMode) -> &'static str {
    use yeban_model::AutomationWriteMode as Mode;
    match mode {
        Mode::Off => "off",
        Mode::Write => "write",
        Mode::Touch => "touch",
        Mode::Latch => "latch",
    }
}

/// **多泳道自动化总览**（只读）：按 `(轨身份, 目标)` 的文档顺序列出**全部**泳道。
pub fn automation_overview(
    project: &YebanProjectV1,
    tick: u64,
) -> Result<Vec<AutomationOverviewRow>, Fault> {
    let mut rows = Vec::new();
    for (track_id, track) in &project.tracks {
        for (target, lane) in &track.automation_lanes {
            let mut value_min: Option<f32> = None;
            let mut value_max: Option<f32> = None;
            for point in lane.points.values() {
                value_min = Some(value_min.map_or(point.value, |min| min.min(point.value)));
                value_max = Some(value_max.map_or(point.value, |max| max.max(point.value)));
            }
            let current_value = project
                .automation_value_at(target, tick)
                .map_err(|error| error::from_model("自动化求值", &error))?;
            let domain = lane
                .effective_domain()
                .map(|domain| (domain.min(), domain.max()));
            rows.push(AutomationOverviewRow {
                track_id: *track_id,
                target: *target,
                label: format!("{} · {}", track.name, target_parameter_label(target)),
                point_count: lane.points.len(),
                domain,
                value_min,
                value_max,
                current_value,
                read_enabled: lane.read_enabled,
                write_mode: write_mode_name(lane.write_mode),
            });
        }
    }
    Ok(rows)
}

/// 总览的 JSON 形态：`{ tick, count, empty, rows }`。
pub fn automation_overview_value(project: &YebanProjectV1, tick: u64) -> Result<Value, Fault> {
    let rows = automation_overview(project, tick)?;
    Ok(serde_json::json!({
        "tick": tick,
        "count": rows.len(),
        "empty": rows.is_empty(),
        "rows": rows.iter().map(AutomationOverviewRow::to_value).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod midi_cc_channel_tests {
    use super::*;

    fn midi_cc_args(channel: Option<u64>) -> Map<String, Value> {
        let mut args = Map::new();
        args.insert("lane".to_owned(), Value::from("MidiCc"));
        args.insert("controller".to_owned(), Value::from(64_u64));
        if let Some(channel) = channel {
            args.insert("channel".to_owned(), Value::from(channel));
        }
        args
    }

    /// `channel: 16` 越界：`invalid_param` + reason `invalidMidiChannel` 点名拒绝，
    /// 不得静默忽略落到 `channel: None`。
    #[test]
    fn midi_cc_channel_16_is_rejected_with_invalid_midi_channel_reason() {
        let Err(fault) = parse_target(EntityId::new(), &midi_cc_args(Some(16))) else {
            panic!("channel 16 必须被拒绝");
        };
        let Fault::Domain { data, .. } = fault else {
            panic!("应为领域失败");
        };
        let data = data.expect("拒绝须带结构化补充");
        assert_eq!(data["reason"], "invalidMidiChannel");
        assert_eq!(data["field"], "channel");
        assert_eq!(data["value"], 16);
    }

    /// `channel: 15` 接受并落到目标上；缺省仍为 `None`（旧行为不变）。
    #[test]
    fn midi_cc_channel_15_and_absent_are_accepted() {
        let (target, _, _) =
            parse_target(EntityId::new(), &midi_cc_args(Some(15))).expect("channel 15 应接受");
        assert!(matches!(
            target,
            AutomationTarget::MidiCc {
                channel: Some(15),
                ..
            }
        ));
        let (target, _, _) =
            parse_target(EntityId::new(), &midi_cc_args(None)).expect("缺省 channel 应接受");
        assert!(matches!(
            target,
            AutomationTarget::MidiCc { channel: None, .. }
        ));
    }
}

#[cfg(test)]
mod device_param_alias_tests {
    use super::device_param_name_matches;

    /// `ISS-MY0LGH8F`：设备里存规范名时，自动化按别名寻址必须命中同一字段；不同字段不得误配。
    #[test]
    fn vocal_rider_canonical_and_alias_names_resolve_as_same_param() {
        assert!(device_param_name_matches("vocal_rider_mix", "rider_mix"));
        assert!(device_param_name_matches("rider_mix", "vocal_rider_mix"));
        assert!(device_param_name_matches("VOCAL_RIDER_MIX", "Rider_Mix"));
        assert!(device_param_name_matches("delay_feedback", "delay_fb"));
        assert!(!device_param_name_matches(
            "vocal_rider_mix",
            "vocal_rider_target_db"
        ));
        assert!(!device_param_name_matches("vocal_rider_mix", "delay_mix"));
    }

    /// ISS-MY1FFS52-2E1545: omitting pointId updates a unique existing point at the
    /// same tick (e.g. an imported MidiCc point with a random ULID) instead of
    /// appending a duplicate point.
    #[test]
    fn omitted_point_id_reuses_unique_existing_point_at_same_tick() {
        use super::{AutomationLane, AutomationPoint, CurveType, EntityId, LaneKind, parse_point};
        use serde_json::json;
        let track_id = EntityId::new();
        let target = yeban_model::AutomationTarget::MidiCc {
            track_id,
            controller: 64,
            channel: Some(0),
        };
        let mut lane = AutomationLane::implicit(target);
        let imported_id = EntityId::new();
        lane.points.insert(
            imported_id,
            AutomationPoint {
                id: imported_id,
                tick: 960,
                value: 127.0,
                curve: CurveType::Step,
            },
        );
        let (resolved_id, updated) = parse_point(
            &serde_json::Map::new(),
            &json!({ "tick": 960, "value": 0.0 }),
            "midiCc:64",
            Some((0.0, 127.0)),
            "cc",
            LaneKind::MidiCc,
            Some(&lane),
            None,
        )
        .expect("parse_point should succeed");
        assert_eq!(resolved_id, imported_id);
        assert_eq!(updated.id, imported_id);
        assert_eq!(updated.value, 0.0);
        assert_eq!(updated.curve, CurveType::Step);
    }
}
