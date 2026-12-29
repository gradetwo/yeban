//! 离线渲染的插件宿主装配（`plugin_hosting`）：乐器的 **首台胜出**、效果的

use yeban_model::{
    AutomationTarget, CompiledAutomationLane, DeviceKind, EntityId, PluginBinding, TrackV3,
    YebanProjectV1,
};
use yeban_plugin_host::isolated::{load_effect_isolated, load_isolated};
use yeban_plugin_host::{Host, PluginInstance, PluginState};

/// 一期插件块上限（`setupProcessing` 的块大小；调用方保证 ≥ 渲染计划的块大小，
pub const PLUGIN_MAX_BLOCK: usize = 8192;

/// 首个非旁通、带插件绑定的外置乐器设备下标（`None` = 本轨没有已装载的乐器）。
#[must_use]
pub fn hosted_instrument_index(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::ExternalInstrument && device.plugin.is_some()
    })
}

/// 首个非旁通、带插件绑定的外置效果器设备下标（`None` = 本轨没有已装载的效果器）。
#[must_use]
pub fn hosted_effect_index(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::ExternalEffect && device.plugin.is_some()
    })
}

/// 本轨全部非旁通、带插件绑定的外置效果器下标（按设备表顺序）。
#[must_use]
pub fn hosted_effect_indices(track: &TrackV3) -> Vec<usize> {
    track
        .devices
        .iter()
        .enumerate()
        .filter_map(|(index, device)| {
            (!device.bypassed
                && device.kind == DeviceKind::ExternalEffect
                && device.plugin.is_some())
            .then_some(index)
        })
        .collect()
}

/// 一台没有被宿主的外置设备（进未执行收据）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnhostedExternal {
    /// 设备在 `track.devices` 里的下标。
    pub index: usize,
    /// 设备种类（只会是 `ExternalInstrument` / `ExternalEffect`）。
    pub kind: DeviceKind,
    /// 设备名（收据用）。
    pub name: String,
    /// 未执行的原因（固定词，见 [`unhosted_external_devices`]）。
    pub reason: &'static str,
}

/// 本轨全部**未被宿主**的非旁通外置设备（按设备表顺序；旧 first-source 口径）。
#[must_use]
pub fn unhosted_external_devices(track: &TrackV3) -> Vec<UnhostedExternal> {
    unhosted_external_devices_impl(track, false)
}

/// 本轨全部**未被宿主**的非旁通外置设备（GUI 全链口径，按设备表顺序）。
#[must_use]
pub fn unhosted_external_devices_for_chain(track: &TrackV3) -> Vec<UnhostedExternal> {
    unhosted_external_devices_impl(track, true)
}

fn unhosted_external_devices_impl(
    track: &TrackV3,
    full_effect_chain: bool,
) -> Vec<UnhostedExternal> {
    let hosted_instrument = hosted_instrument_index(track);
    let hosted_effect = hosted_effect_index(track);
    track
        .devices
        .iter()
        .enumerate()
        .filter_map(|(index, device)| {
            if device.bypassed {
                return None;
            }
            let hosted = match device.kind {
                DeviceKind::ExternalInstrument => hosted_instrument,
                DeviceKind::ExternalEffect if full_effect_chain && device.plugin.is_some() => {
                    Some(index)
                }
                DeviceKind::ExternalEffect => hosted_effect,
                _ => return None,
            };
            if Some(index) == hosted {
                return None;
            }
            Some(UnhostedExternal {
                index,
                kind: device.kind,
                name: device.name.clone(),
                reason: if device.plugin.is_some() {
                    "第二台绑定设备，首台胜出"
                } else {
                    "未绑定插件"
                },
            })
        })
        .collect()
}

/// 已执行插件的收据行：`"轨名: 设备名 [乐器|效果器]"`。
#[must_use]
pub fn executed_label(track_name: &str, device_name: &str, kind: DeviceKind) -> String {
    format!("{track_name}: {device_name} [{}]", kind_label(kind))
}

/// 未执行插件的收据行：`"轨名: 设备名 [乐器|效果器] (未执行: 原因)"`。
#[must_use]
pub fn not_executed_label(
    track_name: &str,
    device_name: &str,
    kind: DeviceKind,
    reason: &str,
) -> String {
    format!(
        "{track_name}: {device_name} [{}] (未执行: {reason})",
        kind_label(kind)
    )
}

/// 主总线轨上未执行的外置插件收据行（与 `render_master` 同一口径/原因）。
#[must_use]
pub fn unexecuted_master_bus_labels(track: &TrackV3) -> Vec<String> {
    track
        .devices
        .iter()
        .filter(|device| {
            !device.bypassed
                && matches!(
                    device.kind,
                    DeviceKind::ExternalInstrument | DeviceKind::ExternalEffect
                )
        })
        .map(|device| {
            not_executed_label(
                &track.name,
                &device.name,
                device.kind,
                "master-bus-external-plugin-unhosted",
            )
        })
        .collect()
}

/// 设备种类的收据词：外置乐器 ⇒ `乐器`，外置效果器 ⇒ `效果器`。
const fn kind_label(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::ExternalInstrument => "乐器",
        DeviceKind::ExternalEffect => "效果器",
        _ => "设备",
    }
}

/// 恢复一条绑定里的状态快照（与 MCP `restore_binding_state` 同一条纪律）。
pub fn restore_binding_state(
    instance: &mut dyn PluginInstance,
    binding: &PluginBinding,
) -> Result<(), String> {
    if binding.state.is_empty() {
        return Ok(());
    }
    let state = PluginState::decode(&binding.state)
        .map_err(|error| format!("插件状态损坏，拒绝按默认状态渲染: {error}"))?;
    instance
        .restore_state(&state)
        .map_err(|error| format!("插件状态恢复失败，拒绝按默认状态渲染: {error}"))
}

fn apply_device_params(
    instance: &mut dyn PluginInstance,
    params: &[yeban_model::project::ParameterValue],
) {
    if params.is_empty() {
        return;
    }
    let catalog = instance.parameters().unwrap_or_default();
    for param in params {
        if !param.value.is_finite() {
            continue;
        }
        let resolved_id = param.param_id.or_else(|| {
            catalog
                .iter()
                .find(|info| info.title == param.name || info.short_title == param.name)
                .map(|info| info.id)
        });
        if let Some(id) = resolved_id
            && let Err(err) = instance.set_parameter(id, f64::from(param.value.clamp(0.0, 1.0)))
        {
            eprintln!(
                "[yeban-render] 插件参数写入失败 name={} id={id}: {err}",
                param.name
            );
        }
    }
}

/// 加载一条已装载乐器绑定的实例（路径白名单 → `Host::load` → 状态恢复）。
pub fn load_hosted_instrument(
    track: &TrackV3,
    index: usize,
) -> Result<Box<dyn PluginInstance>, String> {
    let device = &track.devices[index];
    let binding = device
        .plugin
        .as_ref()
        .expect("hosted_instrument_index 只指向带绑定的设备");
    Host::validate_plugin_path(&binding.path).map_err(|error| format!("插件装载失败: {error}"))?;
    let mut instance = load_isolated(&binding.path, binding.class.as_deref())
        .map_err(|error| format!("插件装载失败（进程外隔离，未回退进程内）: {error}"))?;
    restore_binding_state(instance.as_mut(), binding)?;
    apply_device_params(instance.as_mut(), &device.params);
    Ok(instance)
}

/// 加载一条已装载效果器绑定的实例（路径白名单 → `Host::load_effect` → 状态恢复）。
pub fn load_hosted_effect(
    track: &TrackV3,
    index: usize,
) -> Result<Box<dyn PluginInstance>, String> {
    let device = &track.devices[index];
    let binding = device
        .plugin
        .as_ref()
        .expect("hosted_effect_index 只指向带绑定的设备");
    Host::validate_plugin_path(&binding.path)
        .map_err(|error| format!("效果器装载失败: {error}"))?;
    let mut instance = load_effect_isolated(&binding.path, binding.class.as_deref())
        .map_err(|error| format!("效果器装载失败（进程外隔离，未回退进程内）: {error}"))?;
    restore_binding_state(instance.as_mut(), binding)?;
    apply_device_params(instance.as_mut(), &device.params);
    Ok(instance)
}

/// 为指定轨上的外置效果器槽收集全部可求值的参数自动化泳道（含直接泳道与宏级联）。
#[must_use]
pub fn collect_external_plugin_param_lanes(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    sample_rate: u32,
    instance: &mut dyn PluginInstance,
) -> Vec<crate::plugin_effect::ExternalPluginParamLane> {
    let Some(track) = project.tracks.get(&track_id) else {
        return Vec::new();
    };
    let Some(device) = track.devices.get(slot_index) else {
        return Vec::new();
    };
    if device.bypassed || device.params.is_empty() {
        return Vec::new();
    }
    let catalog = instance.parameters().unwrap_or_default();
    let mut lanes = Vec::new();
    for (param_index, param) in device.params.iter().enumerate() {
        let resolved_id = param.param_id.or_else(|| {
            catalog
                .iter()
                .find(|info| info.title == param.name || info.short_title == param.name)
                .map(|info| info.id)
        });
        let Some(param_id) = resolved_id else {
            continue;
        };
        let target = AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        };
        let has_lane = project
            .automation_lane(&target)
            .is_some_and(|lane| lane.read_enabled && !lane.points.is_empty());
        let cascade = crate::automation::MacroCascade::for_target(project, &target);
        if !has_lane && !cascade.has_sources() {
            continue;
        }
        let compiled = CompiledAutomationLane::from_project(project, &target);
        lanes.push(crate::plugin_effect::ExternalPluginParamLane::new(
            param_id,
            param.name.clone(),
            compiled,
            cascade,
            if param.value.is_finite() {
                param.value.clamp(0.0, 1.0)
            } else {
                0.0
            },
            project.tempo(),
            sample_rate,
        ));
    }
    lanes
}
