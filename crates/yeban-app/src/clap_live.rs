//! ⭐ T-FIX-2005304：GUI 的 **CLAP 实时执行适配器**。
//!
//! 本模块只做三件事：从工程的设备链找**首台**非旁通的 `.clap` 效果器、在控制线程
//! 装载并激活、把它包成 `yeban_engine::external::ExternalEffect` 交给快照。
//! CLAP 只接 GUI：MCP / TUI 不引用本模块。

use std::path::Path;

use yeban_engine::external::{ExternalEffect, ExternalEffectError};
use yeban_model::project::YebanProjectV1;
use yeban_plugin_host::clap::{ClapInstance, ClapModule};
use yeban_plugin_host::{PluginInstance, PluginKind};

/// `ClapInstance` 的实时适配器（音频线程只调 `process_audio_in_place`）。
struct ClapLiveEffect {
    name: String,
    instance: ClapInstance,
}

impl ExternalEffect for ClapLiveEffect {
    fn name(&self) -> &str {
        &self.name
    }

    // 同 trait 方法的豁免理由（见 external.rs）：适配器在音频线程返回该错误。
    #[allow(clippy::result_large_err)]
    fn process(
        &mut self,
        _frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), ExternalEffectError> {
        // ⛔ 音频线程不做格式化分配：错误码 + 详情进内联固定缓冲（零分配），完整消息
        // 由控制线程在 ExternalEffectSlot::last_error 里格式化。
        self.instance
            .process_audio_in_place(left, right)
            .map_err(|error| {
                ExternalEffectError::from_display(
                    yeban_engine::external::EXTERNAL_EFFECT_PROCESS_FAILED,
                    "CLAP 实时处理失败",
                    &error,
                )
            })
    }
}

/// 工程里**首台**可实时执行的 CLAP 效果器（按轨、按设备顺序）。
#[must_use]
pub fn first_clap_effect(
    project: &YebanProjectV1,
) -> Option<(yeban_model::EntityId, String, Option<String>, bool)> {
    for (track_id, track) in &project.tracks {
        for device in &track.devices {
            if !matches!(device.kind, yeban_model::DeviceKind::ExternalEffect) {
                continue;
            }
            let Some(binding) = &device.plugin else {
                continue;
            };
            if !binding.path.to_ascii_lowercase().ends_with(".clap") {
                continue;
            }
            return Some((
                *track_id,
                binding.path.clone(),
                binding.class.clone(),
                device.bypassed,
            ));
        }
    }
    None
}

/// 已激活的 CLAP 实例（缓存键 + 效果槽），供增量发布复用。
pub type LiveClap = (
    String,
    std::sync::Arc<yeban_engine::external::ExternalEffectSlot>,
);

/// 装载并激活首台 CLAP 效果器；失败返回**响亮**错误原文（⛔ 不静默跳过）。
pub fn arm_first_clap_effect(
    project: &YebanProjectV1,
    snapshot: yeban_engine::snapshot::EngineSnapshot,
    cached: Option<&LiveClap>,
) -> Result<(yeban_engine::snapshot::EngineSnapshot, Option<LiveClap>), String> {
    let Some((track, path, class, bypassed)) = first_clap_effect(project) else {
        return Ok((snapshot, None));
    };
    let key = format!("{path}|{}", class.as_deref().unwrap_or(""));
    if let Some((cached_key, slot)) = cached
        && cached_key == &key
        && slot.track() == track
    {
        let slot = std::sync::Arc::clone(slot);
        return Ok((
            snapshot.with_external_effect_slot(std::sync::Arc::clone(&slot)),
            Some((key, slot)),
        ));
    }
    if !Path::new(&path).is_file() {
        return Err(format!("CLAP 插件路径不存在：{path}"));
    }
    let module =
        ClapModule::load(&path).map_err(|error| format!("CLAP 模块装载失败（{path}）：{error}"))?;
    let mut instance = ClapInstance::open(&module, class.as_deref(), PluginKind::Effect)
        .map_err(|error| format!("CLAP 插件实例化失败（{path}）：{error}"))?;
    let sample_rate = f64::from(snapshot.sample_rate());
    instance
        .activate(sample_rate, yeban_engine::block::DEFAULT_BLOCK_FRAMES)
        .map_err(|error| format!("CLAP 插件激活失败（{path}）：{error}"))?;
    let name = instance.name().to_owned();
    let slot = std::sync::Arc::new(yeban_engine::external::ExternalEffectSlot::new(
        track,
        Box::new(ClapLiveEffect { name, instance }),
        bypassed,
    ));
    Ok((
        snapshot.with_external_effect_slot(std::sync::Arc::clone(&slot)),
        Some((key, slot)),
    ))
}
