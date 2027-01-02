//! 工程兼容性迁移（`AuxReturn -> AuxReturn` `TrackToBus` 边合并）与工程级扩展配置
//! （导出终点、SFZ 默认力度曲线、母带前级余量、补偿设备清单）。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::ids::EntityId;
use crate::project::{RoutingEdge, RoutingKind, TrackKind, YebanProjectV1};

/// 针对 `RoutingEdgeKindMismatch` 给出确定性的修复建议（供 CLI / MCP / 错误详情复用）。
#[must_use]
pub const fn suggested_fix_for_routing_mismatch(
    kind: RoutingKind,
    source_kind: TrackKind,
    destination_kind: TrackKind,
) -> &'static str {
    match (kind, source_kind, destination_kind) {
        (RoutingKind::TrackToBus, TrackKind::AuxReturn, TrackKind::AuxReturn) => {
            "合并两条 Aux 总线（将目的总线设备串接到源总线尾并转发其出边），或将目的总线改为 BusToMaster 接入 Master"
        }
        (RoutingKind::TrackToBus, TrackKind::AuxReturn, TrackKind::Master) => {
            "将 AuxReturn → Master 的 TrackToBus 边改为 BusToMaster"
        }
        (RoutingKind::BusToMaster, _, _) => {
            "BusToMaster 仅允许 AuxReturn → Master；音轨直连请使用 TrackToBus"
        }
        (RoutingKind::SendToAux, _, _) => {
            "SendToAux 仅允许 Midi/Audio → AuxReturn；总线汇流请使用 BusToMaster"
        }
        _ => {
            "按路由端点矩阵调整边的 kind 或目标轨类型（Midi/Audio → AuxReturn/Master 用 TrackToBus，AuxReturn → Master 用 BusToMaster）"
        }
    }
}

/// 迁移删除目的 Aux 总线时会随之丢弃的非默认状态字段名（逐项对账，⛔ 不静默丢）。
fn destination_lost_state_fields(track: &crate::project::TrackV3) -> Vec<String> {
    let mut fields = Vec::new();
    if track.volume_db != 0.0 {
        fields.push("volumeDb".to_owned());
    }
    if track.pan != 0.0 {
        fields.push("pan".to_owned());
    }
    if track.mute {
        fields.push("mute".to_owned());
    }
    if track.solo {
        fields.push("solo".to_owned());
    }
    if track.solo_safe {
        fields.push("soloSafe".to_owned());
    }
    if track.delay_samples.unwrap_or(0) != 0 {
        fields.push("delaySamples".to_owned());
    }
    if track.invert_polarity.unwrap_or(false) {
        fields.push("invertPolarity".to_owned());
    }
    if track.tune_offset_cents.unwrap_or(0.0) != 0.0 {
        fields.push("tuneOffsetCents".to_owned());
    }
    if track.armed.unwrap_or(false) {
        fields.push("armed".to_owned());
    }
    if track.frozen.unwrap_or(false) {
        fields.push("frozen".to_owned());
    }
    if track.folder_id.is_some() {
        fields.push("folderId".to_owned());
    }
    if track.color.is_some() {
        fields.push("color".to_owned());
    }
    if !track.automation_lanes.is_empty() {
        fields.push("automationLanes".to_owned());
    }
    if !track.macros.is_empty() {
        fields.push("macros".to_owned());
    }
    if !track.lane_chains.is_empty() {
        fields.push("laneChains".to_owned());
    }
    if !track.name.is_empty() {
        fields.push("name".to_owned());
    }
    fields
}

/// 单条 `AuxReturn -> AuxReturn` `TrackToBus` 边的迁移步骤预览/记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuxChainMigrationStep {
    /// 被移除的非法 `TrackToBus` 边 ID。
    pub edge_id: EntityId,
    /// 保留的源 Aux 总线 ID。
    pub source_id: EntityId,
    /// 源 Aux 总线名称。
    pub source_name: String,
    /// 被并入的目的 Aux 总线 ID。
    pub destination_id: EntityId,
    /// 目的 Aux 总线名称。
    pub destination_name: String,
    /// 按处理顺序串接到源总线设备链尾的设备名列表。
    pub appended_device_names: Vec<String>,
    /// 从目的总线改挂到源总线的出边 ID 列表。
    pub rewired_outgoing_edges: Vec<EntityId>,
    /// 目的总线在无其他入边后是否会被删除。
    pub destination_removed: bool,
    /// 目的总线被删除时随之丢弃的非默认状态字段（含 name/volumeDb/pan/mute/solo/自动化等；空 = 无额外丢弃）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped_destination_state: Vec<String>,
}

/// `AuxReturn -> AuxReturn` 路由迁移预演计划（`dryRun`）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuxChainMigrationPlan {
    /// 是否检测到需要迁移的 `AuxReturn -> AuxReturn` `TrackToBus` 边。
    pub migration_required: bool,
    /// 逐条迁移步骤。
    pub steps: Vec<AuxChainMigrationStep>,
}

impl AuxChainMigrationPlan {
    /// 是否存在待执行的迁移步骤。
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.migration_required && !self.steps.is_empty()
    }
}

/// 执行 `AuxReturn -> AuxReturn` 路由迁移后的变更报告。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuxChainMigrationReport {
    /// 是否实际修改了工程。
    pub migrated: bool,
    /// 执行的迁移步骤。
    pub steps: Vec<AuxChainMigrationStep>,
    /// 被删除的冗余 Aux 总线 ID 列表。
    pub removed_track_ids: Vec<EntityId>,
}

/// `autoHeadroomPeakDb` / `masterAutoHeadroomPeakDb` 的统一合法下限（dBFS）。
pub const MASTER_AUTO_HEADROOM_MIN_DB: f64 = -24.0;
/// `autoHeadroomPeakDb` / `masterAutoHeadroomPeakDb` 的统一合法上限（dBFS）。
pub const MASTER_AUTO_HEADROOM_MAX_DB: f64 = 12.0;

/// 工程级导出终点模式（REQ-03）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExportEndMode {
    /// 按最后一个音符/片段自然长度加尾音（默认）。
    #[default]
    LastNote,
    /// 裁切到指定标记点或段落末端。
    Marker,
    /// 裁切到固定总秒数。
    FixedDuration,
}

/// 工程级导出终点与尾音裁切配置（REQ-03，持久化于顶层 `"exportEnd"`）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportEndConfig {
    /// 导出终点模式。
    #[serde(default)]
    pub end_mode: ExportEndMode,
    /// `lastNote` 模式下的尾音填充秒数（非负有限值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_padding_seconds: Option<f64>,
    /// `fixedDuration` 模式下的目标总秒数（正有限值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_duration_seconds: Option<f64>,
    /// `marker` 模式下的目标标记点或段落名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_marker_name: Option<String>,
}

/// 工程级导出终点解析结果（GUI 导出对话框与 MCP `render_master` 共用同一口径）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportEndPlan {
    /// 应用 `exportEnd` 后（含 `endPaddingSeconds`）的总帧数。
    pub frames: u64,
    /// 时长来源（与 MCP `durationSource` 同值）。
    pub duration_source: &'static str,
    /// `marker` 模式找不到目标时的标记名（调用方须响亮披露回退）。
    pub marker_fallback: Option<String>,
    /// `fixedDuration` 换算不足 1 帧而被抬到 1 帧（调用方须披露）。
    pub fixed_duration_min_frame: bool,
    /// 自然末端帧数（仅当 `exportEnd` 截短内容时为 `Some`，调用方须披露截断）。
    pub truncated_from: Option<u64>,
}

/// 顶层扩展 JSON 键常量。
const KEY_EXPORT_END: &str = "exportEnd";
const KEY_SFZ_DEFAULT_AMP_VELTRACK: &str = "sfzDefaultAmpVeltrack";
const KEY_MASTER_INPUT_TRIM_DB: &str = "masterInputTrimDb";
const KEY_MASTER_AUTO_HEADROOM_PEAK_DB: &str = "masterAutoHeadroomPeakDb";
const KEY_CORRECTION_DEVICES: &str = "correctionDevices";

/// 本构建认识、经  flatten 持久化的顶层扩展键全集。
/// 它们是合法工程配置（ 等），装载说明不得把它们误报为
/// 未知顶层字段（T-FIX-2020814）；新增扩展键时必须同步登记到这里。
pub(crate) const KNOWN_TOP_LEVEL_EXTENSION_KEYS: [&str; 5] = [
    KEY_EXPORT_END,
    KEY_SFZ_DEFAULT_AMP_VELTRACK,
    KEY_MASTER_INPUT_TRIM_DB,
    KEY_MASTER_AUTO_HEADROOM_PEAK_DB,
    KEY_CORRECTION_DEVICES,
];

impl YebanProjectV1 {
    /// 扫描工程中所有 `AuxReturn -> AuxReturn` 的 `TrackToBus` 边并生成无副作用迁移计划（REQ-01）。
    #[must_use]
    pub fn plan_aux_to_aux_migration(&self) -> AuxChainMigrationPlan {
        let mut steps = Vec::new();
        for edge in self.routing_graph.edges.values() {
            if !matches!(edge.kind, RoutingKind::TrackToBus | RoutingKind::SendToAux) {
                continue;
            }
            let (Some(src), Some(dst)) = (
                self.tracks.get(&edge.source_node),
                self.tracks.get(&edge.destination_node),
            ) else {
                continue;
            };
            if src.kind != TrackKind::AuxReturn || dst.kind != TrackKind::AuxReturn {
                continue;
            }
            let other_incoming = self
                .routing_graph
                .edges
                .values()
                .any(|other| other.id != edge.id && other.destination_node == dst.id);
            let rewired_outgoing_edges: Vec<EntityId> = self
                .routing_graph
                .edges
                .values()
                .filter(|other| other.source_node == dst.id)
                .map(|other| other.id)
                .collect();
            let appended_device_names: Vec<String> =
                dst.devices.iter().map(|dev| dev.name.clone()).collect();
            let destination_removed = !other_incoming;
            let dropped_destination_state = if destination_removed {
                destination_lost_state_fields(dst)
            } else {
                Vec::new()
            };
            steps.push(AuxChainMigrationStep {
                edge_id: edge.id,
                source_id: src.id,
                source_name: src.name.clone(),
                destination_id: dst.id,
                destination_name: dst.name.clone(),
                appended_device_names,
                rewired_outgoing_edges,
                destination_removed,
                dropped_destination_state,
            });
        }
        AuxChainMigrationPlan {
            migration_required: !steps.is_empty(),
            steps,
        }
    }

    /// 显式执行 `AuxReturn -> AuxReturn` `TrackToBus` 边迁移（REQ-01）：
    /// 将目的 Aux 总线的设备串接到源 Aux 总线链尾、将目的总线的出边改由源总线发出、
    /// 并在目的总线无其他入边时移除该冗余总线。
    pub fn migrate_aux_to_aux_edges(&mut self) -> AuxChainMigrationReport {
        let mut report = AuxChainMigrationReport::default();
        // 迭代处理以兼容多级链式 AuxA -> AuxB -> AuxC。
        loop {
            let candidate = self
                .routing_graph
                .edges
                .values()
                .find(|edge| {
                    if !matches!(edge.kind, RoutingKind::TrackToBus | RoutingKind::SendToAux) {
                        return false;
                    }
                    matches!(
                        (
                            self.tracks.get(&edge.source_node).map(|t| t.kind),
                            self.tracks.get(&edge.destination_node).map(|t| t.kind),
                        ),
                        (Some(TrackKind::AuxReturn), Some(TrackKind::AuxReturn))
                    )
                })
                .cloned();
            let Some(edge) = candidate else {
                break;
            };
            let src_id = edge.source_node;
            let dst_id = edge.destination_node;
            let src_name = self
                .tracks
                .get(&src_id)
                .map(|t| t.name.clone())
                .unwrap_or_default();
            let dst_name = self
                .tracks
                .get(&dst_id)
                .map(|t| t.name.clone())
                .unwrap_or_default();

            // 1. 移除非法 Aux -> Aux TrackToBus 边。
            self.routing_graph.edges.remove(&edge.id);

            // 2. 将目的总线设备按原顺序串接到源总线设备链尾。
            let dst_devices = self
                .tracks
                .get(&dst_id)
                .map(|t| t.devices.clone())
                .unwrap_or_default();
            let appended_device_names: Vec<String> =
                dst_devices.iter().map(|d| d.name.clone()).collect();
            if let Some(src_track) = self.tracks.get_mut(&src_id) {
                src_track.devices.extend(dst_devices);
            }

            // 3. 将目的总线的出边改由源总线发出（避免产生自环或重复边）。
            let existing_keys: Vec<(EntityId, EntityId, RoutingKind)> = self
                .routing_graph
                .edges
                .values()
                .map(|e| (e.source_node, e.destination_node, e.kind))
                .collect();
            let mut rewired_outgoing_edges = Vec::new();
            let mut edges_to_remove = Vec::new();
            let mut updated_edges: BTreeMap<EntityId, RoutingEdge> = BTreeMap::new();
            for (eid, existing) in &self.routing_graph.edges {
                if existing.source_node != dst_id {
                    continue;
                }
                if existing.destination_node == src_id
                    || existing_keys.contains(&(src_id, existing.destination_node, existing.kind))
                {
                    edges_to_remove.push(*eid);
                    continue;
                }
                let mut cloned = *existing;
                cloned.source_node = src_id;
                rewired_outgoing_edges.push(*eid);
                updated_edges.insert(*eid, cloned);
            }
            for eid in edges_to_remove {
                self.routing_graph.edges.remove(&eid);
            }
            for (eid, updated) in updated_edges {
                self.routing_graph.edges.insert(eid, updated);
            }

            // 4. 若目的总线无其他入边（且不是主总线），移除冗余总线。
            let has_other_incoming = self
                .routing_graph
                .edges
                .values()
                .any(|other| other.destination_node == dst_id);
            let destination_removed = !has_other_incoming && dst_id != self.master_bus_track_id;
            let dropped_destination_state = if destination_removed {
                self.tracks
                    .get(&dst_id)
                    .map(destination_lost_state_fields)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if destination_removed {
                self.tracks.remove(&dst_id);
                self.track_order.retain(|id| *id != dst_id);
                self.routing_graph.nodes.retain(|id| *id != dst_id);
                report.removed_track_ids.push(dst_id);
            }

            report.migrated = true;
            report.steps.push(AuxChainMigrationStep {
                edge_id: edge.id,
                source_id: src_id,
                source_name: src_name,
                destination_id: dst_id,
                destination_name: dst_name,
                appended_device_names,
                rewired_outgoing_edges,
                destination_removed,
                dropped_destination_state,
            });
        }
        report
    }

    /// 解析 `exportEnd.endMode=marker` 的目标 tick：先查播放标记（label 或 id），
    /// 再查曲式段落（name 或 id，取段落末端 `end_tick`）。
    #[must_use]
    pub fn export_end_marker_tick(&self, name: &str) -> Option<u64> {
        if let Some(marker) = self
            .markers
            .iter()
            .find(|m| m.label == name || m.id.to_canonical_string() == name)
        {
            return Some(marker.tick);
        }
        self.sections
            .values()
            .find(|section| section.name == name || section.id.to_canonical_string() == name)
            .map(|section| section.end_tick)
    }

    /// 读取工程级导出终点配置（REQ-03）。
    #[must_use]
    pub fn export_end_config(&self) -> Option<ExportEndConfig> {
        self.unknown_fields
            .get(KEY_EXPORT_END)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    /// 按工程 `exportEnd` 配置解析导出总帧数；未配置返回 `None`（调用方沿用自然末端）。
    /// `natural_frames` 为自然末端帧数（最后音符/片段可闻结尾），三档口径与 MCP
    /// `resolve_export_duration` 完全一致：fixedDuration 叠加 padding 且至少 1 帧，
    /// marker 按播放标记/曲式段落末端叠加 padding，lastNote 仅叠加 padding。
    #[must_use]
    pub fn resolve_export_end_plan(
        &self,
        sample_rate_hz: u32,
        natural_frames: u64,
    ) -> Option<ExportEndPlan> {
        let cfg = self.export_end_config()?;
        let pad_frames = (cfg.end_padding_seconds.unwrap_or(0.0).max(0.0)
            * f64::from(sample_rate_hz))
        .round() as u64;
        let mut fixed_duration_min_frame = false;
        let mut marker_fallback = None;
        let (frames, duration_source) = match cfg.end_mode {
            ExportEndMode::FixedDuration => {
                if let Some(secs) = cfg
                    .end_duration_seconds
                    .filter(|s| s.is_finite() && *s > 0.0)
                {
                    let derived_frames = (secs * f64::from(sample_rate_hz)).round();
                    fixed_duration_min_frame = derived_frames < 1.0;
                    (
                        (derived_frames as u64).max(1).saturating_add(pad_frames),
                        "project.exportEnd.fixedDuration",
                    )
                } else {
                    (
                        natural_frames.saturating_add(pad_frames),
                        "project.exportEnd.lastNote",
                    )
                }
            }
            ExportEndMode::Marker => match cfg
                .end_marker_name
                .as_deref()
                .and_then(|name| self.export_end_marker_tick(name))
            {
                Some(tick) => (
                    self.tempo()
                        .frames_at_tick(tick, crate::ids::PPQ, sample_rate_hz)
                        .unwrap_or(0)
                        .saturating_add(pad_frames)
                        .max(1),
                    "project.exportEnd.marker",
                ),
                None => {
                    marker_fallback = cfg.end_marker_name;
                    (
                        natural_frames.saturating_add(pad_frames),
                        "project.exportEnd.lastNote",
                    )
                }
            },
            ExportEndMode::LastNote => (
                natural_frames.saturating_add(pad_frames),
                "project.exportEnd.lastNote",
            ),
        };
        let truncated_from =
            (natural_frames > 0 && frames < natural_frames).then_some(natural_frames);
        Some(ExportEndPlan {
            frames,
            duration_source,
            marker_fallback,
            fixed_duration_min_frame,
            truncated_from,
        })
    }

    /// 写入或清除工程级导出终点配置（REQ-03）。
    pub fn set_export_end_config(&mut self, config: Option<ExportEndConfig>) {
        match config {
            Some(cfg) => {
                if let Ok(val) = serde_json::to_value(cfg) {
                    self.unknown_fields.insert(KEY_EXPORT_END.to_owned(), val);
                }
            }
            None => {
                self.unknown_fields.remove(KEY_EXPORT_END);
            }
        }
    }

    /// 读取工程级 SFZ 默认 `amp_veltrack`（REQ-04，`None` = 规范默认 100.0；`Some(50.0)` = 线性）。
    #[must_use]
    pub fn sfz_default_amp_veltrack(&self) -> Option<f32> {
        self.unknown_fields
            .get(KEY_SFZ_DEFAULT_AMP_VELTRACK)
            .and_then(serde_json::Value::as_f64)
            .map(|v| (v as f32).clamp(-100.0, 100.0))
    }

    /// 写入或清除工程级 SFZ 默认 `amp_veltrack`（REQ-04）。
    pub fn set_sfz_default_amp_veltrack(&mut self, value: Option<f32>) {
        match value {
            Some(v) if v.is_finite() => {
                let clamped = v.clamp(-100.0, 100.0);
                self.unknown_fields.insert(
                    KEY_SFZ_DEFAULT_AMP_VELTRACK.to_owned(),
                    serde_json::Value::from(f64::from(clamped)),
                );
            }
            _ => {
                self.unknown_fields.remove(KEY_SFZ_DEFAULT_AMP_VELTRACK);
            }
        }
    }

    /// 读取项目级母带前级固定修剪增益（REQ-11，dB）。
    #[must_use]
    pub fn master_input_trim_db(&self) -> Option<f32> {
        self.unknown_fields
            .get(KEY_MASTER_INPUT_TRIM_DB)
            .and_then(serde_json::Value::as_f64)
            .map(|v| (v as f32).clamp(-60.0, 36.0))
    }

    /// 写入或清除项目级母带前级固定修剪增益（REQ-11，dB）。
    pub fn set_master_input_trim_db(&mut self, value: Option<f32>) {
        match value {
            Some(v) if v.is_finite() => {
                let clamped = v.clamp(-60.0, 36.0);
                self.unknown_fields.insert(
                    KEY_MASTER_INPUT_TRIM_DB.to_owned(),
                    serde_json::Value::from(f64::from(clamped)),
                );
            }
            _ => {
                self.unknown_fields.remove(KEY_MASTER_INPUT_TRIM_DB);
            }
        }
    }

    /// 读取项目级母带前级自动 headroom 目标峰值（REQ-11，dBFS）。
    #[must_use]
    pub fn master_auto_headroom_peak_db(&self) -> Option<f32> {
        self.unknown_fields
            .get(KEY_MASTER_AUTO_HEADROOM_PEAK_DB)
            .and_then(serde_json::Value::as_f64)
            .map(|v| {
                (v as f32).clamp(
                    MASTER_AUTO_HEADROOM_MIN_DB as f32,
                    MASTER_AUTO_HEADROOM_MAX_DB as f32,
                )
            })
    }

    /// 写入或清除项目级母带前级自动 headroom 目标峰值（REQ-11，dBFS）。
    pub fn set_master_auto_headroom_peak_db(&mut self, value: Option<f32>) {
        match value {
            Some(v) if v.is_finite() => {
                let clamped = v.clamp(
                    MASTER_AUTO_HEADROOM_MIN_DB as f32,
                    MASTER_AUTO_HEADROOM_MAX_DB as f32,
                );
                self.unknown_fields.insert(
                    KEY_MASTER_AUTO_HEADROOM_PEAK_DB.to_owned(),
                    serde_json::Value::from(f64::from(clamped)),
                );
            }
            _ => {
                self.unknown_fields.remove(KEY_MASTER_AUTO_HEADROOM_PEAK_DB);
            }
        }
    }

    /// 读取显式登记的补偿设备 ID 集合（REQ-14）。
    #[must_use]
    pub fn correction_device_ids(&self) -> BTreeSet<EntityId> {
        let Some(arr) = self
            .unknown_fields
            .get(KEY_CORRECTION_DEVICES)
            .and_then(serde_json::Value::as_array)
        else {
            return BTreeSet::new();
        };
        arr.iter()
            .filter_map(serde_json::Value::as_str)
            .filter_map(|s| s.parse::<EntityId>().ok())
            .collect()
    }

    /// 写入显式补偿设备 ID 列表（REQ-14；空列表时清除该键以保持 JSON 洁净）。
    pub fn set_correction_device_ids(&mut self, ids: &[EntityId]) {
        if ids.is_empty() {
            self.unknown_fields.remove(KEY_CORRECTION_DEVICES);
        } else {
            let values: Vec<serde_json::Value> = ids
                .iter()
                .map(|id| serde_json::Value::String(id.to_canonical_string()))
                .collect();
            self.unknown_fields.insert(
                KEY_CORRECTION_DEVICES.to_owned(),
                serde_json::Value::Array(values),
            );
        }
    }

    /// 判断某台设备是否为补偿性设备（REQ-14：显式登记于 `correctionDevices` 或设备名含“校声”/“校正”）。
    #[must_use]
    pub fn is_correction_device(&self, device_id: EntityId, device_name: &str) -> bool {
        let lower = device_name.to_ascii_lowercase();
        self.correction_device_ids().contains(&device_id)
            || device_name.contains("校声")
            || device_name.contains("校正")
            || lower.contains("correction")
            || lower.contains("calibration")
    }

    /// 校正判定来源（供报告显式披露启发式，避免同名设备静默漏判）。
    #[must_use]
    pub fn correction_device_match_source(
        &self,
        device_id: EntityId,
        device_name: &str,
    ) -> Option<&'static str> {
        if self.correction_device_ids().contains(&device_id) {
            Some("registered")
        } else if self.is_correction_device(device_id, device_name) {
            Some("nameHeuristic")
        } else {
            None
        }
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;
    use crate::project::{DeviceDefinition, DeviceKind, TrackV3};

    #[test]
    fn aux_to_aux_migration_merges_devices_and_rewires_master() {
        let mut project = YebanProjectV1::default();
        let master_id = EntityId::new();
        let aux_a = EntityId::new();
        let aux_b = EntityId::new();
        let midi_id = EntityId::new();
        project.master_bus_track_id = master_id;

        let mut master = TrackV3::default();
        master.id = master_id;
        master.kind = TrackKind::Master;
        master.name = "Master".to_owned();

        let mut track_a = TrackV3::default();
        track_a.id = aux_a;
        track_a.kind = TrackKind::AuxReturn;
        track_a.name = "贝斯·处理总线".to_owned();
        track_a.devices.push(DeviceDefinition {
            id: EntityId::new(),
            name: "EQ-A".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        });

        let mut track_b = TrackV3::default();
        track_b.id = aux_b;
        track_b.kind = TrackKind::AuxReturn;
        track_b.name = "贝斯·闪避总线".to_owned();
        track_b.devices.push(DeviceDefinition {
            id: EntityId::new(),
            name: "Duck-B".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        });

        let mut midi = TrackV3::default();
        midi.id = midi_id;
        midi.kind = TrackKind::Midi;
        midi.name = "Bass".to_owned();

        project.tracks.insert(master_id, master);
        project.tracks.insert(aux_a, track_a);
        project.tracks.insert(aux_b, track_b);
        project.tracks.insert(midi_id, midi);
        project.track_order = vec![midi_id, aux_a, aux_b];
        project.routing_graph.nodes = vec![midi_id, aux_a, aux_b, master_id];

        let e1 = EntityId::new();
        let e2 = EntityId::new();
        let e3 = EntityId::new();
        project.routing_graph.edges.insert(
            e1,
            RoutingEdge {
                id: e1,
                source_node: midi_id,
                destination_node: aux_a,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        project.routing_graph.edges.insert(
            e2,
            RoutingEdge {
                id: e2,
                source_node: aux_a,
                destination_node: aux_b,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        project.routing_graph.edges.insert(
            e3,
            RoutingEdge {
                id: e3,
                source_node: aux_b,
                destination_node: master_id,
                kind: RoutingKind::BusToMaster,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );

        assert!(project.validate().is_err());
        let plan = project.plan_aux_to_aux_migration();
        assert!(plan.has_changes());
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].appended_device_names, vec!["Duck-B"]);
        assert!(plan.steps[0].destination_removed);

        let report = project.migrate_aux_to_aux_edges();
        assert!(report.migrated);
        assert_eq!(report.removed_track_ids, vec![aux_b]);
        assert!(!project.tracks.contains_key(&aux_b));
        let dev_names: Vec<&str> = project.tracks[&aux_a]
            .devices
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(dev_names, vec!["EQ-A", "Duck-B"]);
        assert!(project.validate().is_ok());
    }

    #[test]
    fn extension_configs_round_trip_and_stay_empty_by_default() {
        let mut project = YebanProjectV1::default();
        assert!(project.unknown_fields.is_empty());

        project.set_export_end_config(Some(ExportEndConfig {
            end_mode: ExportEndMode::FixedDuration,
            end_padding_seconds: None,
            end_duration_seconds: Some(222.67),
            end_marker_name: None,
        }));
        project.set_sfz_default_amp_veltrack(Some(50.0));
        project.set_master_auto_headroom_peak_db(Some(7.0));
        let corr_id = EntityId::new();
        project.set_correction_device_ids(&[corr_id]);

        let json = serde_json::to_string(&project).expect("serialize");
        let parsed: YebanProjectV1 = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(
            parsed
                .export_end_config()
                .and_then(|c| c.end_duration_seconds),
            Some(222.67)
        );
        assert_eq!(parsed.sfz_default_amp_veltrack(), Some(50.0));
        assert_eq!(parsed.master_auto_headroom_peak_db(), Some(7.0));
        assert!(parsed.is_correction_device(corr_id, "EQ"));
        assert!(parsed.is_correction_device(EntityId::new(), "母带·校声"));
    }

    #[test]
    fn export_end_plan_fixed_duration_matches_render_master_frames() {
        let mut project = YebanProjectV1::default();
        project.set_export_end_config(Some(ExportEndConfig {
            end_mode: ExportEndMode::FixedDuration,
            end_padding_seconds: None,
            end_duration_seconds: Some(1.0),
            end_marker_name: None,
        }));
        let plan = project
            .resolve_export_end_plan(48_000, 240_000)
            .expect("fixedDuration plan");
        assert_eq!(plan.frames, 48_000);
        assert_eq!(plan.duration_source, "project.exportEnd.fixedDuration");
        assert_eq!(plan.truncated_from, Some(240_000));
        assert!(!plan.fixed_duration_min_frame);
        assert!(plan.marker_fallback.is_none());
    }

    #[test]
    fn export_end_plan_padding_last_note_marker_fallback_and_min_frame() {
        let mut project = YebanProjectV1::default();
        project.set_export_end_config(Some(ExportEndConfig {
            end_mode: ExportEndMode::FixedDuration,
            end_padding_seconds: Some(0.25),
            end_duration_seconds: Some(1.0),
            end_marker_name: None,
        }));
        let padded = project.resolve_export_end_plan(48_000, 240_000).unwrap();
        assert_eq!(padded.frames, 60_000);
        assert_eq!(padded.truncated_from, Some(240_000));

        project.set_export_end_config(Some(ExportEndConfig {
            end_mode: ExportEndMode::FixedDuration,
            end_padding_seconds: None,
            end_duration_seconds: Some(0.000_001),
            end_marker_name: None,
        }));
        let tiny = project.resolve_export_end_plan(48_000, 240_000).unwrap();
        assert_eq!(tiny.frames, 1);
        assert!(tiny.fixed_duration_min_frame);

        project.set_export_end_config(Some(ExportEndConfig {
            end_mode: ExportEndMode::Marker,
            end_padding_seconds: None,
            end_duration_seconds: None,
            end_marker_name: Some("不存在的标记".to_owned()),
        }));
        let missing = project.resolve_export_end_plan(48_000, 120_000).unwrap();
        assert_eq!(missing.frames, 120_000);
        assert_eq!(missing.duration_source, "project.exportEnd.lastNote");
        assert_eq!(missing.marker_fallback.as_deref(), Some("不存在的标记"));
        assert!(missing.truncated_from.is_none());

        project.set_export_end_config(Some(ExportEndConfig {
            end_mode: ExportEndMode::LastNote,
            end_padding_seconds: Some(0.5),
            end_duration_seconds: None,
            end_marker_name: None,
        }));
        let tail = project.resolve_export_end_plan(48_000, 120_000).unwrap();
        assert_eq!(tail.frames, 144_000);
        assert_eq!(tail.duration_source, "project.exportEnd.lastNote");
        assert!(tail.truncated_from.is_none());
    }
}

#[cfg(test)]
mod correction_device_regression_tests {
    use super::*;

    #[test]
    fn english_correction_names_and_match_source_are_explicit() {
        let mut project = YebanProjectV1::default();
        let id = EntityId::new();
        assert!(project.is_correction_device(id, "Room Correction"));
        assert!(project.is_correction_device(id, "Speaker Calibration"));
        assert_eq!(
            project.correction_device_match_source(id, "Room Correction"),
            Some("nameHeuristic")
        );
        project.set_correction_device_ids(&[id]);
        assert_eq!(
            project.correction_device_match_source(id, "Anything"),
            Some("registered")
        );
        assert_eq!(
            project.correction_device_match_source(EntityId::new(), "EQ"),
            None
        );
    }
}
