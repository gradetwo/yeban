//! 活插件实例登记表 ＋ 工程保存前的**状态重抓钩子**（T-FIX-534）。

use std::cell::RefCell;
use std::collections::BTreeMap;

use yeban_model::{EntityId, YebanProjectV1};
use yeban_plugin_host::PluginInstance;

/// 登记键：`(track_id, device_id)` 的 canonical 字符串对 —— 与工程里
type LiveKey = (String, String);

thread_local! {
    /// 活插件实例登记表：**编辑器将来持有活实例时的唯一写点**（今天恒空）。
    static LIVE_INSTANCES: RefCell<BTreeMap<LiveKey, Box<dyn PluginInstance>>> =
        RefCell::new(BTreeMap::new());
}

/// 登记一台活实例（编辑器持有活实例后的**登记入口**；键重复 ⇒ 覆盖旧实例）。
pub fn register_live_instance(
    track_id: &EntityId,
    device_id: &EntityId,
    instance: Box<dyn PluginInstance>,
) {
    LIVE_INSTANCES.with(|slot| {
        slot.borrow_mut().insert(
            (
                track_id.to_canonical_string(),
                device_id.to_canonical_string(),
            ),
            instance,
        );
    });
}

/// 取下一台活实例（编辑器关闭 / 设备删除时的**取走入口**；取走即注销）。
pub fn unregister_live_instance(
    track_id: &EntityId,
    device_id: &EntityId,
) -> Option<Box<dyn PluginInstance>> {
    LIVE_INSTANCES.with(|slot| {
        slot.borrow_mut().remove(&(
            track_id.to_canonical_string(),
            device_id.to_canonical_string(),
        ))
    })
}

/// 登记表当前是否有活实例（保存钩子的**空转判据**；测试与诊断用）。
#[must_use]
pub fn has_live_instances() -> bool {
    LIVE_INSTANCES.with(|slot| !slot.borrow().is_empty())
}

/// 一次重抓的报告：成功台数 ＋ 逐台失败（设备名 ＋ 错误原文）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RefreshReport {
    /// `save_state` 成功并已写进 `PluginBinding::state` 的台数。
    pub refreshed: usize,
    /// 失败的台（**保留旧快照**继续保存）：`(设备名, 错误原文)`。
    pub failures: Vec<(String, String)>,
}

/// 工程保存前的**插件状态重抓钩子**（GUI 保存流程在构造 `SaveRequest` 之前调用）。
#[must_use]
pub fn refresh_plugin_states_before_save(project: &mut YebanProjectV1) -> RefreshReport {
    let mut report = RefreshReport::default();
    if !has_live_instances() {
        return report;
    }
    let mut keys: Vec<(String, String, String)> = Vec::new();
    for (track_id, track) in project.tracks.iter() {
        for device in &track.devices {
            if device.plugin.is_some() {
                keys.push((
                    track_id.to_canonical_string(),
                    device.id.to_canonical_string(),
                    device.name.clone(),
                ));
            }
        }
    }
    for (track_key, device_key, device_name) in keys {
        let captured = LIVE_INSTANCES.with(|slot| {
            slot.borrow_mut()
                .get_mut(&(track_key.clone(), device_key.clone()))
                .map(|instance| instance.save_state())
        });
        let Some(result) = captured else {
            continue;
        };
        match result {
            Ok(state) => {
                let encoded = state.encode();
                if let Some((_, track)) = project
                    .tracks
                    .iter_mut()
                    .find(|(id, _)| id.to_canonical_string() == track_key)
                    && let Some(device) = track
                        .devices
                        .iter_mut()
                        .find(|d| d.id.to_canonical_string() == device_key)
                    && let Some(binding) = device.plugin.as_mut()
                {
                    binding.state = encoded;
                    report.refreshed += 1;
                }
            }
            Err(error) => {
                report.failures.push((device_name, error.to_string()));
            }
        }
    }
    report
}
