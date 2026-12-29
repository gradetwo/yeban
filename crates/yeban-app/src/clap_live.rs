//! ⭐ T-FIX-2005304：GUI 的 **CLAP 实时执行适配器**。

use std::path::Path;

use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::external::{ExternalEffect, ExternalEffectError};
use yeban_model::project::YebanProjectV1;
use yeban_plugin_host::clap::{ClapInstance, ClapModule};
use yeban_plugin_host::realtime::{DEFAULT_SLOTS, RealtimeBlock, RealtimeFault, RealtimeHost};
use yeban_plugin_host::{PluginInstance, PluginKind};

/// 实时回调中的 CLAP 隔离效果器适配器：通过共享内存环与独立子进程通信，
/// 插件崩溃/超时/故障时立即自动旁通该轨，保护主进程与工程不崩溃。
struct ClapLiveEffect {
    name: String,
    host: RealtimeHost,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    faulted: bool,
}

impl ExternalEffect for ClapLiveEffect {
    fn name(&self) -> &str {
        &self.name
    }

    #[allow(clippy::result_large_err)]
    fn process(
        &mut self,
        frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), ExternalEffectError> {
        let frames = frames.min(DEFAULT_BLOCK_FRAMES);
        if frames == 0 || frames > self.in_l.len() || frames > left.len() || frames > right.len() {
            return Ok(());
        }
        if self.faulted {
            return Ok(());
        }
        self.in_l[..frames].copy_from_slice(&left[..frames]);
        self.in_r[..frames].copy_from_slice(&right[..frames]);
        match self.host.process_audio(
            &self.in_l[..frames],
            &self.in_r[..frames],
            &mut self.out_l[..frames],
            &mut self.out_r[..frames],
        ) {
            RealtimeBlock::Ok => {
                left[..frames].copy_from_slice(&self.out_l[..frames]);
                right[..frames].copy_from_slice(&self.out_r[..frames]);
                Ok(())
            }
            RealtimeBlock::Underrun => {
                left[..frames].fill(0.0);
                right[..frames].fill(0.0);
                Ok(())
            }
            RealtimeBlock::Fault(fault) => {
                self.faulted = true;
                let kind = match fault {
                    RealtimeFault::Crashed => "CLAP isolated plugin crashed (auto-bypassed)",
                    RealtimeFault::TimedOut => "CLAP isolated plugin timed out (auto-bypassed)",
                    RealtimeFault::WorkerError | RealtimeFault::Protocol => {
                        "CLAP isolated plugin faulted (auto-bypassed)"
                    }
                };
                Err(ExternalEffectError::new(
                    yeban_engine::external::EXTERNAL_EFFECT_PROCESS_FAILED,
                    kind,
                ))
            }
        }
    }
}

fn live_clap_effect_shm_map() -> &'static std::sync::Mutex<
    std::collections::BTreeMap<yeban_model::EntityId, yeban_plugin_host::realtime::SharedRealtime>,
> {
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::BTreeMap<
                yeban_model::EntityId,
                yeban_plugin_host::realtime::SharedRealtime,
            >,
        >,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()))
}

fn register_live_clap_effect_shm(
    device_id: yeban_model::EntityId,
    shm: yeban_plugin_host::realtime::SharedRealtime,
) {
    if let Ok(mut map) = live_clap_effect_shm_map().lock() {
        map.insert(device_id, shm);
    }
}

/// Push a live parameter update directly into an active isolated CLAP effect's
/// lock-free shared-memory ring (zero teardown, zero mutex on RT thread).
#[must_use]
pub fn set_live_clap_effect_param(
    device_id: yeban_model::EntityId,
    param_id: u32,
    normalized: f64,
) -> bool {
    let shm = live_clap_effect_shm_map()
        .lock()
        .ok()
        .and_then(|map| map.get(&device_id).cloned());
    shm.is_some_and(|s| s.push_param_update(param_id, normalized))
}

/// Replay saved `device.params` onto every currently registered live CLAP effect.
pub fn sync_live_clap_params_from_project(project: &YebanProjectV1) {
    for track in project.tracks.values() {
        for device in &track.devices {
            if !matches!(device.kind, yeban_model::DeviceKind::ExternalEffect) {
                continue;
            }
            for param in &device.params {
                if let Some(pid) = param.param_id
                    && param.value.is_finite()
                    && !set_live_clap_effect_param(
                        device.id,
                        pid,
                        f64::from(param.value.clamp(0.0, 1.0)),
                    )
                {
                    eprintln!(
                        "[yeban-app::clap_live] 插件参数同步未生效 device={} param_id={pid}",
                        device.id
                    );
                }
            }
        }
    }
}

/// 扫描工程里**全部**可实时执行的 CLAP 效果器（按轨、按设备顺序，供多槽位实时宿主使用）。
#[must_use]
pub fn all_clap_effects(
    project: &YebanProjectV1,
) -> Vec<(
    yeban_model::EntityId,
    yeban_model::EntityId,
    usize,
    String,
    Option<String>,
    bool,
)> {
    let mut out = Vec::new();
    for (track_id, track) in &project.tracks {
        for (device_index, device) in track.devices.iter().enumerate() {
            if !matches!(device.kind, yeban_model::DeviceKind::ExternalEffect) {
                continue;
            }
            let Some(binding) = &device.plugin else {
                continue;
            };
            if !binding.path.to_ascii_lowercase().ends_with(".clap") {
                continue;
            }
            out.push((
                *track_id,
                device.id,
                device_index,
                binding.path.clone(),
                binding.class.clone(),
                device.bypassed,
            ));
        }
    }
    out
}

/// 工程里**首台**可实时执行的 CLAP 效果器（按轨、按设备顺序）。
#[must_use]
pub fn first_clap_effect(
    project: &YebanProjectV1,
) -> Option<(
    yeban_model::EntityId,
    yeban_model::EntityId,
    usize,
    String,
    Option<String>,
    bool,
)> {
    for (track_id, track) in &project.tracks {
        for (device_index, device) in track.devices.iter().enumerate() {
            if !matches!(device.kind, yeban_model::DeviceKind::ExternalEffect) {
                continue;
            }
            let binding = some_or_continue!(&device.plugin);
            if !binding.path.to_ascii_lowercase().ends_with(".clap") {
                continue;
            }
            return Some((
                *track_id,
                device.id,
                device_index,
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

/// 待后台装载的首台 CLAP 效果器规格（纯数据，`Send`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClapEffectSpec {
    /// 目标轨。
    pub track: yeban_model::EntityId,
    /// 设备身份（缓存键含此项：同插件两台不串位）。
    pub device_id: yeban_model::EntityId,
    /// 设备在轨设备链中的下标（首台非旁通排序键）。
    pub device_index: usize,
    /// 缓存键（`device_id|path|class`）。
    pub key: String,
    /// `.clap` 文件路径。
    pub path: String,
    /// 可选插件类 ID。
    pub class: Option<String>,
    /// 是否旁通。
    pub bypassed: bool,
}

/// 提取工程中首台可实时执行的 CLAP 效果器规格（纯内存扫描，无 I/O）。
#[must_use]
pub fn first_clap_effect_spec(project: &YebanProjectV1) -> Option<ClapEffectSpec> {
    let (track, device_id, device_index, path, class, bypassed) = first_clap_effect(project)?;
    let key = format!("{device_id}|{path}|{}", class.as_deref().unwrap_or(""));
    Some(ClapEffectSpec {
        track,
        device_id,
        device_index,
        key,
        path,
        class,
        bypassed,
    })
}

/// 在后台线程启动 CLAP 独立子进程隔离宿主并激活，返回可复用的 [`LiveClap`]。
pub fn load_clap_effect(spec: &ClapEffectSpec, sample_rate: u32) -> Result<LiveClap, String> {
    if !Path::new(&spec.path).is_file() {
        return Err(format!("CLAP 插件路径不存在：{}", spec.path));
    }
    let mut host = RealtimeHost::spawn_with_state_and_rate(
        &spec.path,
        spec.class.as_deref(),
        PluginKind::Effect,
        DEFAULT_BLOCK_FRAMES,
        DEFAULT_SLOTS,
        None,
        f64::from(sample_rate),
    )
    .map_err(|error| format!("CLAP 隔离宿主启动失败（{}）：{error}", spec.path))?;
    host.activate(f64::from(sample_rate), DEFAULT_BLOCK_FRAMES)
        .map_err(|error| format!("CLAP 隔离宿主激活失败（{}）：{error}", spec.path))?;
    register_live_clap_effect_shm(spec.device_id, host.shared());
    let name = format!(
        "CLAP {}",
        Path::new(&spec.path).file_name().map_or_else(
            || spec.path.clone(),
            |name| name.to_string_lossy().into_owned(),
        )
    );
    let slot = std::sync::Arc::new(yeban_engine::external::ExternalEffectSlot::new(
        spec.track,
        Box::new(ClapLiveEffect {
            name,
            host,
            in_l: vec![0.0; DEFAULT_BLOCK_FRAMES],
            in_r: vec![0.0; DEFAULT_BLOCK_FRAMES],
            out_l: vec![0.0; DEFAULT_BLOCK_FRAMES],
            out_r: vec![0.0; DEFAULT_BLOCK_FRAMES],
            faulted: false,
        }),
        spec.bypassed,
    ));
    Ok((spec.key.clone(), slot))
}

/// 装载并激活首台 CLAP 效果器；命中 `cached` 时 O(1) 复用，失败返回**响亮**错误原文（⛔ 不静默跳过）。
pub fn arm_first_clap_effect(
    project: &YebanProjectV1,
    snapshot: yeban_engine::snapshot::EngineSnapshot,
    cached: Option<&LiveClap>,
) -> Result<(yeban_engine::snapshot::EngineSnapshot, Option<LiveClap>), String> {
    let Some(spec) = first_clap_effect_spec(project) else {
        return Ok((snapshot, None));
    };
    if let Some((cached_key, slot)) = cached
        && cached_key == &spec.key
        && slot.track() == spec.track
    {
        let slot = std::sync::Arc::clone(slot);
        slot.set_bypassed(spec.bypassed);
        return Ok((
            snapshot.with_external_effect_slot(std::sync::Arc::clone(&slot)),
            Some((spec.key, slot)),
        ));
    }
    let (key, slot) = load_clap_effect(&spec, snapshot.sample_rate())?;
    Ok((
        snapshot.with_external_effect_slot(std::sync::Arc::clone(&slot)),
        Some((key, slot)),
    ))
}

/// 提取工程中全部可实时执行的 CLAP 效果器规格列表（多槽并行挂载用，纯内存计算）。
#[must_use]
pub fn all_clap_effect_specs(project: &YebanProjectV1) -> Vec<ClapEffectSpec> {
    all_clap_effects(project)
        .into_iter()
        .map(|(track, device_id, device_index, path, class, bypassed)| {
            let key = format!("{device_id}|{path}|{}", class.as_deref().unwrap_or(""));
            ClapEffectSpec {
                track,
                device_id,
                device_index,
                key,
                path,
                class,
                bypassed,
            }
        })
        .collect()
}

/// 装载并激活工程中全部 CLAP 效果器；命中 `cached` 时 O(1) 复用，失败返回响亮错误。
pub fn arm_all_clap_effects(
    project: &YebanProjectV1,
    mut snapshot: yeban_engine::snapshot::EngineSnapshot,
    cached: &[LiveClap],
) -> Result<(yeban_engine::snapshot::EngineSnapshot, Vec<LiveClap>), String> {
    let specs = all_clap_effect_specs(project);
    let mut armed = Vec::with_capacity(specs.len());
    let mut used = vec![false; cached.len()];
    for spec in specs {
        if let Some((idx, (_, slot))) = cached
            .iter()
            .enumerate()
            .find(|(i, (k, s))| !used[*i] && k == &spec.key && s.track() == spec.track)
        {
            used[idx] = true;
            let slot = std::sync::Arc::clone(slot);
            slot.set_bypassed(spec.bypassed);
            snapshot = snapshot.with_additional_external_effect_slot(std::sync::Arc::clone(&slot));
            armed.push((spec.key, slot));
            continue;
        }
        let (key, slot) = load_clap_effect(&spec, snapshot.sample_rate())?;
        snapshot = snapshot.with_additional_external_effect_slot(std::sync::Arc::clone(&slot));
        armed.push((key, slot));
    }
    Ok((snapshot, armed))
}

/// `ClapInstance` 的实时乐器适配器（预分配 MIDI 事件缓冲，音频线程零分配）。
struct ClapLiveInstrument {
    name: String,
    instance: ClapInstance,
    midi_buf: Vec<yeban_plugin_host::MidiEvent>,
}

impl yeban_engine::external::ExternalInstrument for ClapLiveInstrument {
    fn name(&self) -> &str {
        &self.name
    }

    #[allow(clippy::result_large_err)]
    fn process_instrument(
        &mut self,
        _frames: usize,
        events: &[yeban_engine::external::ExternalMidiEvent],
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), ExternalEffectError> {
        self.midi_buf.clear();
        let limit = self.midi_buf.capacity();
        for ev in events.iter().take(limit) {
            let kind = match ev.kind {
                yeban_engine::external::ExternalMidiKind::NoteOn => {
                    yeban_plugin_host::MidiEventKind::NoteOn {
                        channel: ev.channel,
                        pitch: ev.pitch,
                        velocity: ev.velocity,
                        note_id: -1,
                    }
                }
                yeban_engine::external::ExternalMidiKind::NoteOff => {
                    yeban_plugin_host::MidiEventKind::NoteOff {
                        channel: ev.channel,
                        pitch: ev.pitch,
                        velocity: ev.velocity,
                        note_id: -1,
                    }
                }
                yeban_engine::external::ExternalMidiKind::ControlChange => {
                    yeban_plugin_host::MidiEventKind::ControlChange {
                        channel: ev.channel,
                        controller: ev.pitch & 0x7F,
                        value: (ev.velocity.clamp(0.0, 1.0) * 127.0).round() as u8,
                    }
                }
                yeban_engine::external::ExternalMidiKind::PitchBend => {
                    yeban_plugin_host::MidiEventKind::PitchBend {
                        channel: ev.channel,
                        value: f64::from(ev.velocity.clamp(0.0, 1.0)),
                    }
                }
            };
            self.midi_buf.push(yeban_plugin_host::MidiEvent {
                sample_offset: ev.sample_offset,
                kind,
            });
        }
        self.instance
            .process_instrument_with_events(&self.midi_buf, left, right)
            .map_err(|error| {
                ExternalEffectError::from_display(
                    yeban_engine::external::EXTERNAL_EFFECT_PROCESS_FAILED,
                    "CLAP 实时乐器处理失败",
                    &error,
                )
            })
    }
}

/// 已激活的 CLAP 乐器实例（缓存键 + 乐器槽），供增量发布复用。
pub type LiveClapInstrument = (
    String,
    std::sync::Arc<yeban_engine::external::ExternalInstrumentSlot>,
);

/// 提取工程中全部可实时执行的 CLAP 乐器规格列表（纯内存扫描）。
#[must_use]
pub fn all_clap_instrument_specs(project: &YebanProjectV1) -> Vec<ClapEffectSpec> {
    let mut out = Vec::new();
    for (track_id, track) in &project.tracks {
        for (device_index, device) in track.devices.iter().enumerate() {
            if !matches!(device.kind, yeban_model::DeviceKind::ExternalInstrument) {
                continue;
            }
            let Some(binding) = &device.plugin else {
                continue;
            };
            if !binding.path.to_ascii_lowercase().ends_with(".clap") {
                continue;
            }
            let key = format!(
                "{}|{}|{}",
                device.id,
                binding.path,
                binding.class.as_deref().unwrap_or("")
            );
            out.push(ClapEffectSpec {
                track: *track_id,
                device_id: device.id,
                device_index,
                key,
                path: binding.path.clone(),
                class: binding.class.clone(),
                bypassed: device.bypassed,
            });
        }
    }
    out
}

/// 在后台/控制线程装载并激活单台 CLAP 乐器。
pub fn load_clap_instrument(
    spec: &ClapEffectSpec,
    sample_rate: u32,
) -> Result<LiveClapInstrument, String> {
    if !Path::new(&spec.path).is_file() {
        return Err(format!("CLAP 乐器插件路径不存在：{}", spec.path));
    }
    let module = ClapModule::load(&spec.path)
        .map_err(|error| format!("CLAP 乐器模块装载失败（{}）：{error}", spec.path))?;
    let mut instance = ClapInstance::open(&module, spec.class.as_deref(), PluginKind::Instrument)
        .map_err(|error| format!("CLAP 乐器实例化失败（{}）：{error}", spec.path))?;
    instance
        .activate(
            f64::from(sample_rate),
            yeban_engine::block::DEFAULT_BLOCK_FRAMES,
        )
        .map_err(|error| format!("CLAP 乐器激活失败（{}）：{error}", spec.path))?;
    let name = instance.name().to_owned();
    let slot = std::sync::Arc::new(yeban_engine::external::ExternalInstrumentSlot::new(
        spec.track,
        Box::new(ClapLiveInstrument {
            name,
            instance,
            midi_buf: Vec::with_capacity(256),
        }),
        spec.bypassed,
    ));
    Ok((spec.key.clone(), slot))
}

/// 装载并激活工程中全部 CLAP 乐器；命中 `cached` 时 O(1) 复用。
pub fn arm_all_clap_instruments(
    project: &YebanProjectV1,
    mut snapshot: yeban_engine::snapshot::EngineSnapshot,
    cached: &[LiveClapInstrument],
) -> Result<
    (
        yeban_engine::snapshot::EngineSnapshot,
        Vec<LiveClapInstrument>,
    ),
    String,
> {
    let specs = all_clap_instrument_specs(project);
    let mut armed = Vec::with_capacity(specs.len());
    let mut used = vec![false; cached.len()];
    for spec in specs {
        if let Some((idx, (_, slot))) = cached
            .iter()
            .enumerate()
            .find(|(i, (k, s))| !used[*i] && k == &spec.key && s.track() == spec.track)
        {
            used[idx] = true;
            let slot = std::sync::Arc::clone(slot);
            slot.set_bypassed(spec.bypassed);
            slot.set_device_order(spec.device_index);
            snapshot =
                snapshot.with_additional_external_instrument_slot(std::sync::Arc::clone(&slot));
            armed.push((spec.key, slot));
            continue;
        }
        let (key, slot) = load_clap_instrument(&spec, snapshot.sample_rate())?;
        slot.set_device_order(spec.device_index);
        snapshot = snapshot.with_additional_external_instrument_slot(std::sync::Arc::clone(&slot));
        armed.push((key, slot));
    }
    Ok((snapshot, armed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::{DeviceDefinition, DeviceKind, EntityId, PluginBinding, TrackV3};

    fn project_with_two_same_plugin(
        kind: DeviceKind,
        path: &str,
    ) -> (YebanProjectV1, EntityId, EntityId) {
        let track_id = EntityId::new();
        let first_id = EntityId::new();
        let second_id = EntityId::new();
        let device = |id: EntityId, bypassed: bool| DeviceDefinition {
            id,
            name: "same".to_owned(),
            kind,
            bypassed,
            params: Vec::new(),
            latency_samples: 0,
            plugin: Some(PluginBinding {
                path: path.to_owned(),
                class: Some("cls".to_owned()),
                state: Vec::new(),
            }),
            ir_asset: None,
        };
        let mut project = YebanProjectV1::default();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                devices: vec![device(first_id, true), device(second_id, false)],
                ..TrackV3::default()
            },
        );
        (project, first_id, second_id)
    }

    #[test]
    fn clap_spec_keys_include_device_id_and_index() {
        let (project, first_id, second_id) =
            project_with_two_same_plugin(DeviceKind::ExternalInstrument, "/tmp/same.clap");
        let specs = all_clap_instrument_specs(&project);
        assert_eq!(specs.len(), 2);
        assert_ne!(specs[0].key, specs[1].key, "同插件两台缓存键不得相同");
        assert!(specs[0].key.contains(&first_id.to_string()));
        assert!(specs[1].key.contains(&second_id.to_string()));
        assert_eq!((specs[0].device_index, specs[0].bypassed), (0, true));
        assert_eq!((specs[1].device_index, specs[1].bypassed), (1, false));

        let (project, first_id, second_id) =
            project_with_two_same_plugin(DeviceKind::ExternalEffect, "/tmp/same.clap");
        let specs = all_clap_effect_specs(&project);
        assert_eq!(specs.len(), 2);
        assert_ne!(specs[0].key, specs[1].key);
        assert!(specs[0].key.contains(&first_id.to_string()));
        assert!(specs[1].key.contains(&second_id.to_string()));
    }
}
