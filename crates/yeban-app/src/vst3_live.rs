//! ⭐ T-FIX-2012319：GUI 的 **VST3 实时执行适配器**。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::external::{ExternalEffect, ExternalEffectError};
use yeban_model::project::YebanProjectV1;
use yeban_plugin_host::realtime::{DEFAULT_SLOTS, RealtimeBlock, RealtimeHost};
use yeban_plugin_host::{PluginKind, PluginState};

/// 子进程状态（只给控制面读；实时回调只做 `store`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vst3LiveStatus {
    /// 正常。
    #[default]
    Healthy,
    /// 子进程崩溃。
    Crashed,
    /// 子进程处理超时。
    TimedOut,
    /// 子进程协议错误或插件处理错误。
    WorkerError,
}

impl Vst3LiveStatus {
    fn code(self) -> u8 {
        match self {
            Self::Healthy => 0,
            Self::Crashed => 1,
            Self::TimedOut => 2,
            Self::WorkerError => 3,
        }
    }

    fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Crashed,
            2 => Self::TimedOut,
            3 => Self::WorkerError,
            _ => Self::Healthy,
        }
    }

    /// 响亮的用户文案（控制面/心跳用，⛔ 音频线程不调用）。
    #[must_use]
    pub const fn notice(self) -> Option<&'static str> {
        match self {
            Self::Healthy => None,
            Self::Crashed => Some("VST3 实时插件崩溃，已旁通该轨；请检查插件或替换版本"),
            Self::TimedOut => Some("VST3 实时插件处理超时，已旁通该轨；请检查插件是否挂死"),
            Self::WorkerError => Some("VST3 实时插件处理失败，已旁通该轨；请检查插件日志"),
        }
    }
}

/// 控制面可读的故障标记（音频线程只写一个原子）。
#[derive(Default)]
pub struct Vst3LiveMonitor {
    code: AtomicU8,
}

impl Vst3LiveMonitor {
    /// 当前状态。
    #[must_use]
    pub fn status(&self) -> Vst3LiveStatus {
        Vst3LiveStatus::from_code(self.code.load(Ordering::Acquire))
    }
}

/// 实时回调中的 VST3 适配器。
pub struct Vst3LiveEffect {
    name: String,
    host: RealtimeHost,
    /// 预分配输入/输出平面（与 `DEFAULT_BLOCK_FRAMES` 等长，实时路径不复用 `Vec`）。
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    faulted: bool,
    monitor: Arc<Vst3LiveMonitor>,
}

impl Vst3LiveEffect {
    /// 插件自报延迟 + 一块传输延迟（PDC 的可见总延迟）。
    #[must_use]
    pub fn latency_samples(&self) -> u32 {
        self.host.latency().total_samples
    }
}

impl ExternalEffect for Vst3LiveEffect {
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
        let total = frames.min(left.len()).min(right.len());
        if total == 0 || self.in_l.is_empty() {
            return Ok(());
        }
        let max_chunk = DEFAULT_BLOCK_FRAMES.min(self.in_l.len());
        let mut offset = 0;
        while offset < total {
            let chunk = (total - offset).min(max_chunk);
            self.in_l[..chunk].copy_from_slice(&left[offset..offset + chunk]);
            self.in_r[..chunk].copy_from_slice(&right[offset..offset + chunk]);
            match self.host.process_audio(
                &self.in_l[..chunk],
                &self.in_r[..chunk],
                &mut self.out_l[..chunk],
                &mut self.out_r[..chunk],
            ) {
                RealtimeBlock::Ok => {
                    left[offset..offset + chunk].copy_from_slice(&self.out_l[..chunk]);
                    right[offset..offset + chunk].copy_from_slice(&self.out_r[..chunk]);
                }
                RealtimeBlock::Underrun => {
                    left[offset..offset + chunk].fill(0.0);
                    right[offset..offset + chunk].fill(0.0);
                }
                RealtimeBlock::Fault(fault) => {
                    self.faulted = true;
                    let status = match fault {
                        yeban_plugin_host::realtime::RealtimeFault::Crashed => {
                            Vst3LiveStatus::Crashed
                        }
                        yeban_plugin_host::realtime::RealtimeFault::TimedOut => {
                            Vst3LiveStatus::TimedOut
                        }
                        _ => Vst3LiveStatus::WorkerError,
                    };
                    self.monitor.code.store(status.code(), Ordering::Release);
                    return Ok(());
                }
            }
            offset += chunk;
        }
        Ok(())
    }
}

/// 扫描到的一台 VST3 效果器（轨、设备身份、设备下标、路径、类、状态字节）。
pub type Vst3EffectScan = (
    yeban_model::EntityId,
    yeban_model::EntityId,
    usize,
    String,
    Option<String>,
    Vec<u8>,
);

fn live_vst3_effect_shm_map() -> &'static std::sync::Mutex<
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

fn register_live_vst3_effect_shm(
    device_id: yeban_model::EntityId,
    shm: yeban_plugin_host::realtime::SharedRealtime,
) {
    if let Ok(mut map) = live_vst3_effect_shm_map().lock() {
        map.insert(device_id, shm);
    }
}

/// Push a live parameter update directly into an active isolated VST3 effect's
/// lock-free shared-memory ring (zero teardown, zero mutex on RT thread).
#[must_use]
pub fn set_live_vst3_effect_param(
    device_id: yeban_model::EntityId,
    param_id: u32,
    normalized: f64,
) -> bool {
    let shm = live_vst3_effect_shm_map()
        .lock()
        .ok()
        .and_then(|map| map.get(&device_id).cloned());
    shm.is_some_and(|s| s.push_param_update(param_id, normalized))
}

/// Replay saved `device.params` onto every currently registered live VST3 effect.
pub fn sync_live_vst3_params_from_project(project: &YebanProjectV1) {
    for track in project.tracks.values() {
        for device in &track.devices {
            if !matches!(device.kind, yeban_model::DeviceKind::ExternalEffect) {
                continue;
            }
            for param in &device.params {
                if let Some(pid) = param.param_id
                    && param.value.is_finite()
                    && !set_live_vst3_effect_param(
                        device.id,
                        pid,
                        f64::from(param.value.clamp(0.0, 1.0)),
                    )
                {
                    eprintln!(
                        "[yeban-app::vst3_live] 插件参数同步未生效 device={} param_id={pid}",
                        device.id
                    );
                }
            }
        }
    }
}

/// 扫描工程里**全部**非旁通的 `.vst3` 效果器（按轨、按设备顺序，供多槽位实时宿主使用）。
#[must_use]
pub fn all_vst3_effects(project: &YebanProjectV1) -> Vec<Vst3EffectScan> {
    let mut out = Vec::new();
    for (track_id, track) in &project.tracks {
        for (device_index, device) in track.devices.iter().enumerate() {
            if device.bypassed || !matches!(device.kind, yeban_model::DeviceKind::ExternalEffect) {
                continue;
            }
            let Some(binding) = &device.plugin else {
                continue;
            };
            if !binding.path.to_ascii_lowercase().ends_with(".vst3") {
                continue;
            }
            out.push((
                *track_id,
                device.id,
                device_index,
                binding.path.clone(),
                binding.class.clone(),
                binding.state.clone(),
            ));
        }
    }
    out
}

/// 工程里**首台**非旁通的 `.vst3` 效果器（按轨、按设备顺序）。
#[must_use]
pub fn first_vst3_effect(project: &YebanProjectV1) -> Option<Vst3EffectScan> {
    for (track_id, track) in &project.tracks {
        for (device_index, device) in track.devices.iter().enumerate() {
            if device.bypassed || !matches!(device.kind, yeban_model::DeviceKind::ExternalEffect) {
                continue;
            }
            let binding = some_or_continue!(&device.plugin);
            if !binding.path.to_ascii_lowercase().ends_with(".vst3") {
                continue;
            }
            return Some((
                *track_id,
                device.id,
                device_index,
                binding.path.clone(),
                binding.class.clone(),
                binding.state.clone(),
            ));
        }
    }
    None
}

/// 已激活的 VST3 实例（缓存键 + 效果槽 + 控制面监视器）。
pub type LiveVst3 = (
    String,
    Arc<yeban_engine::external::ExternalEffectSlot>,
    Arc<Vst3LiveMonitor>,
    u32,
);

/// 待后台装载的首台 VST3 效果器规格（纯数据，`Send`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vst3EffectSpec {
    /// 目标轨。
    pub track: yeban_model::EntityId,
    /// 设备身份（缓存键含此项：同插件两台不串位）。
    pub device_id: yeban_model::EntityId,
    /// 设备在轨设备链中的下标。
    pub device_index: usize,
    /// 是否旁通（规格只收非旁通台，恒 `false`；缓存复用时仍回写，
    /// 与其余三路同口径，清掉旧槽残留旁通位）。
    pub bypassed: bool,
    /// 缓存键（`device_id|path|class|state_len`）。
    pub key: String,
    /// `.vst3` 路径。
    pub path: String,
    /// 可选插件类 ID。
    pub class: Option<String>,
    /// 插件原始状态字节。
    pub state_bytes: Vec<u8>,
}

/// 提取工程中首台可实时执行的 VST3 效果器规格（纯内存计算，无子进程/磁盘 I/O）。
pub fn first_vst3_effect_spec(project: &YebanProjectV1) -> Result<Option<Vst3EffectSpec>, String> {
    let Some((track, device_id, device_index, path, class, state_bytes)) =
        first_vst3_effect(project)
    else {
        return Ok(None);
    };
    let state = if state_bytes.is_empty() {
        None
    } else {
        Some(
            PluginState::decode(&state_bytes)
                .map_err(|error| format!("VST3 插件状态解码失败（{path}）：{error}"))?,
        )
    };
    let key = format!(
        "{device_id}|{path}|{}|{}",
        class.as_deref().unwrap_or(""),
        state
            .as_ref()
            .map_or(0, |state| state.processor.len() + state.controller.len())
    );
    Ok(Some(Vst3EffectSpec {
        track,
        device_id,
        device_index,
        bypassed: false,
        key,
        path,
        class,
        state_bytes,
    }))
}

/// 在后台线程启动 VST3 实时宿主进程并构造可复用的 [`LiveVst3`]。
pub fn load_vst3_effect(spec: &Vst3EffectSpec, sample_rate: u32) -> Result<LiveVst3, String> {
    let plugin_path = Path::new(&spec.path);
    if !plugin_path.is_file() && !plugin_path.is_dir() {
        return Err(format!("VST3 插件路径不存在：{}", spec.path));
    }
    let state = if spec.state_bytes.is_empty() {
        None
    } else {
        Some(
            PluginState::decode(&spec.state_bytes)
                .map_err(|error| format!("VST3 插件状态解码失败（{}）：{error}", spec.path))?,
        )
    };
    let host = RealtimeHost::spawn_with_state_and_rate(
        &spec.path,
        spec.class.as_deref(),
        PluginKind::Effect,
        DEFAULT_BLOCK_FRAMES,
        DEFAULT_SLOTS,
        state.as_ref(),
        f64::from(sample_rate),
    )
    .map_err(|error| format!("VST3 实时宿主启动失败（{}）：{error}", spec.path))?;
    register_live_vst3_effect_shm(spec.device_id, host.shared());
    let latency = host.latency().total_samples;
    let monitor = Arc::new(Vst3LiveMonitor::default());
    let effect = Vst3LiveEffect {
        name: format!(
            "VST3 {}",
            Path::new(&spec.path).file_name().map_or_else(
                || spec.path.clone(),
                |name| name.to_string_lossy().into_owned()
            )
        ),
        host,
        in_l: vec![0.0; DEFAULT_BLOCK_FRAMES],
        in_r: vec![0.0; DEFAULT_BLOCK_FRAMES],
        out_l: vec![0.0; DEFAULT_BLOCK_FRAMES],
        out_r: vec![0.0; DEFAULT_BLOCK_FRAMES],
        faulted: false,
        monitor: Arc::clone(&monitor),
    };
    let slot = Arc::new(yeban_engine::external::ExternalEffectSlot::new(
        spec.track,
        Box::new(effect),
        spec.bypassed,
    ));
    Ok((spec.key.clone(), slot, monitor, latency))
}

/// 装载首台 VST3 效果器并交给快照；命中 `cached` 时 O(1) 复用，坏路径/装载失败 ⇒ 响亮错误。
pub fn arm_first_vst3_effect(
    project: &YebanProjectV1,
    snapshot: yeban_engine::snapshot::EngineSnapshot,
    cached: Option<&LiveVst3>,
) -> Result<(yeban_engine::snapshot::EngineSnapshot, Option<LiveVst3>), String> {
    let Some(spec) = first_vst3_effect_spec(project)? else {
        return Ok((snapshot, None));
    };
    if let Some((cached_key, slot, monitor, latency)) = cached
        && cached_key == &spec.key
        && slot.track() == spec.track
    {
        slot.set_bypassed(spec.bypassed);
        let snapshot = snapshot
            .with_external_effect_slot_and_latency(Arc::clone(slot), DEFAULT_BLOCK_FRAMES as u32)
            .map_err(|error| format!("VST3 实时 PDC 重算失败（{}）：{error}", spec.path))?;
        return Ok((
            snapshot,
            Some((spec.key, Arc::clone(slot), Arc::clone(monitor), *latency)),
        ));
    }
    let (key, slot, monitor, latency) = load_vst3_effect(&spec, snapshot.sample_rate())?;
    let snapshot = snapshot
        .with_external_effect_slot_and_latency(Arc::clone(&slot), DEFAULT_BLOCK_FRAMES as u32)
        .map_err(|error| format!("VST3 实时 PDC 重算失败（{}）：{error}", spec.path))?;
    Ok((snapshot, Some((key, slot, monitor, latency))))
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;

    fn effect_from_stub(scenario: &str) -> (Vst3LiveEffect, Arc<Vst3LiveMonitor>) {
        let host = RealtimeHost::spawn_stub(scenario, DEFAULT_BLOCK_FRAMES, DEFAULT_SLOTS)
            .expect("实时桩宿主");
        let monitor = Arc::new(Vst3LiveMonitor::default());
        let effect = Vst3LiveEffect {
            name: "stub".into(),
            host,
            in_l: vec![0.0; DEFAULT_BLOCK_FRAMES],
            in_r: vec![0.0; DEFAULT_BLOCK_FRAMES],
            out_l: vec![0.0; DEFAULT_BLOCK_FRAMES],
            out_r: vec![0.0; DEFAULT_BLOCK_FRAMES],
            faulted: false,
            monitor: Arc::clone(&monitor),
        };
        (effect, monitor)
    }

    #[test]
    fn crash_bypasses_the_track_without_taking_down_the_host() {
        let candidates = [
            std::env::var("YEBAN_PLUGIN_PROBE_BIN")
                .map(std::path::PathBuf::from)
                .ok(),
            Some(
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/debug/yeban-plugin-probe"),
            ),
            std::env::current_exe().ok().and_then(|path| {
                path.ancestors()
                    .find(|ancestor| ancestor.file_name() == Some(std::ffi::OsStr::new("debug")))
                    .map(|debug| debug.join("yeban-plugin-probe"))
            }),
        ];
        let Some(probe) = candidates.into_iter().flatten().find(|path| path.is_file()) else {
            eprintln!("skip: 未构建 yeban-plugin-probe");
            return;
        };
        // SAFETY: 本测试二进制只在本测试里写这个进程级 env。
        unsafe {
            std::env::set_var(yeban_plugin_host::probe::PROBE_BIN_ENV, &probe);
            std::env::set_var("YEBAN_RT_PLUGIN_TIMEOUT_MS", "500");
        }
        let (mut effect, monitor) = effect_from_stub("crash");
        let mut left = [0.25_f32; DEFAULT_BLOCK_FRAMES];
        let mut right = [0.25_f32; DEFAULT_BLOCK_FRAMES];
        assert!(
            effect
                .process(DEFAULT_BLOCK_FRAMES, &mut left, &mut right)
                .is_ok()
        );
        let mut crashed = false;
        for _ in 0..80 {
            if monitor.status() == Vst3LiveStatus::Crashed {
                crashed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            let _ = effect.process(DEFAULT_BLOCK_FRAMES, &mut left, &mut right);
        }
        assert!(crashed, "看门狗必须把崩溃上报到控制面");
        left.fill(0.25);
        right.fill(0.25);
        assert!(
            effect
                .process(DEFAULT_BLOCK_FRAMES, &mut left, &mut right)
                .is_ok()
        );
        assert!(left.iter().all(|v| *v == 0.25), "故障后必须原样旁通");
        assert!(right.iter().all(|v| *v == 0.25));
        assert_eq!(
            monitor.status().notice(),
            Some("VST3 实时插件崩溃，已旁通该轨；请检查插件或替换版本")
        );
    }

    #[test]
    fn realtime_callback_has_no_allocation_lock_or_blocking_io() {
        let source = include_str!("vst3_live.rs").replace("\r\n", "\n");
        let start = source.find("    fn process(").expect("process 入口");
        let end = source[start..].find("\n    }\n").expect("process 结束") + start + 6;
        let body = &source[start..end];
        for forbidden in [
            "Vec::new",
            "vec![",
            "format!",
            ".lock()",
            "Mutex::lock",
            "thread::sleep",
            "std::io::",
            "write_all",
            "try_recv",
        ] {
            assert!(!body.contains(forbidden), "实时回调不得出现 {forbidden}");
        }
        assert!(body.contains("copy_from_slice"), "必须走预分配平面拷贝");
    }

    #[test]
    fn vst3_spec_keys_include_device_id_and_index() {
        use yeban_model::{DeviceDefinition, DeviceKind, EntityId, PluginBinding, TrackV3};
        let track_id = EntityId::new();
        let first_id = EntityId::new();
        let second_id = EntityId::new();
        let device = |id: EntityId, kind: DeviceKind, bypassed: bool| DeviceDefinition {
            id,
            name: "same".to_owned(),
            kind,
            bypassed,
            params: Vec::new(),
            latency_samples: 0,
            plugin: Some(PluginBinding {
                path: "/tmp/same.vst3".to_owned(),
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
                devices: vec![
                    device(first_id, DeviceKind::ExternalInstrument, true),
                    device(second_id, DeviceKind::ExternalInstrument, false),
                ],
                ..TrackV3::default()
            },
        );
        let specs = all_vst3_instrument_specs(&project);
        assert_eq!(specs.len(), 2);
        assert_ne!(specs[0].key, specs[1].key, "同插件两台缓存键不得相同");
        assert!(specs[0].key.contains(&first_id.to_string()));
        assert!(specs[1].key.contains(&second_id.to_string()));
        assert_eq!((specs[0].device_index, specs[0].bypassed), (0, true));
        assert_eq!((specs[1].device_index, specs[1].bypassed), (1, false));

        let mut project = YebanProjectV1::default();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                devices: vec![
                    device(first_id, DeviceKind::ExternalEffect, false),
                    device(second_id, DeviceKind::ExternalEffect, false),
                ],
                ..TrackV3::default()
            },
        );
        let specs = all_vst3_effect_specs(&project).expect("specs");
        assert_eq!(specs.len(), 2);
        assert_ne!(specs[0].key, specs[1].key);
        assert!(specs[0].key.contains(&first_id.to_string()));
        assert!(specs[1].key.contains(&second_id.to_string()));
        assert!(!specs[0].bypassed && !specs[1].bypassed);
    }
}

/// 提取工程中全部可实时执行的 VST3 效果器规格列表（多槽并行挂载用，纯内存计算）。
pub fn all_vst3_effect_specs(project: &YebanProjectV1) -> Result<Vec<Vst3EffectSpec>, String> {
    let mut out = Vec::new();
    for (track, device_id, device_index, path, class, state_bytes) in all_vst3_effects(project) {
        let state = if state_bytes.is_empty() {
            None
        } else {
            Some(
                PluginState::decode(&state_bytes)
                    .map_err(|error| format!("VST3 插件状态解码失败（{path}）：{error}"))?,
            )
        };
        let key = format!(
            "{device_id}|{path}|{}|{}",
            class.as_deref().unwrap_or(""),
            state
                .as_ref()
                .map_or(0, |state| state.processor.len() + state.controller.len())
        );
        out.push(Vst3EffectSpec {
            track,
            device_id,
            device_index,
            bypassed: false,
            key,
            path,
            class,
            state_bytes,
        });
    }
    Ok(out)
}

/// 装载并激活工程中全部 VST3 效果器；命中 `cached` 时 O(1) 复用，失败返回响亮错误。
pub fn arm_all_vst3_effects(
    project: &YebanProjectV1,
    mut snapshot: yeban_engine::snapshot::EngineSnapshot,
    cached: &[LiveVst3],
) -> Result<(yeban_engine::snapshot::EngineSnapshot, Vec<LiveVst3>), String> {
    let specs = all_vst3_effect_specs(project)?;
    let mut armed = Vec::with_capacity(specs.len());
    let mut used = vec![false; cached.len()];
    for spec in specs {
        if let Some((idx, (_, slot, monitor, latency))) = cached
            .iter()
            .enumerate()
            .find(|(i, (k, s, _, _))| !used[*i] && k == &spec.key && s.track() == spec.track)
        {
            used[idx] = true;
            slot.set_bypassed(spec.bypassed);
            snapshot = snapshot
                .with_additional_external_effect_slot_and_latency(
                    Arc::clone(slot),
                    DEFAULT_BLOCK_FRAMES as u32,
                )
                .map_err(|error| format!("VST3 实时 PDC 重算失败（{}）：{error}", spec.path))?;
            armed.push((spec.key, Arc::clone(slot), Arc::clone(monitor), *latency));
            continue;
        }
        let (key, slot, monitor, latency) = load_vst3_effect(&spec, snapshot.sample_rate())?;
        snapshot = snapshot
            .with_additional_external_effect_slot_and_latency(
                Arc::clone(&slot),
                DEFAULT_BLOCK_FRAMES as u32,
            )
            .map_err(|error| format!("VST3 实时 PDC 重算失败（{}）：{error}", spec.path))?;
        armed.push((key, slot, monitor, latency));
    }
    Ok((snapshot, armed))
}

/// 实时回调中的 VST3 外部乐器适配器（MIDI 事件 → 立体声输出，预分配 256 事件槽零 RT 分配）。
pub struct Vst3LiveInstrument {
    name: String,
    instance: Box<dyn yeban_plugin_host::PluginInstance>,
    midi_buf: Vec<yeban_plugin_host::MidiEvent>,
}

impl yeban_engine::external::ExternalInstrument for Vst3LiveInstrument {
    fn name(&self) -> &str {
        &self.name
    }

    #[allow(clippy::result_large_err)]
    fn process_instrument(
        &mut self,
        frames: usize,
        events: &[yeban_engine::external::ExternalMidiEvent],
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), ExternalEffectError> {
        let total = frames.min(left.len()).min(right.len());
        if total == 0 {
            return Ok(());
        }
        let limit = self.midi_buf.capacity();
        let mut offset = 0;
        while offset < total {
            let chunk = (total - offset).min(DEFAULT_BLOCK_FRAMES);
            let offset_u32 = offset as u32;
            let end_u32 = (offset + chunk) as u32;
            self.midi_buf.clear();
            for ev in events.iter() {
                let sample_offset = ev.sample_offset;
                if sample_offset < offset_u32 || sample_offset >= end_u32 {
                    continue;
                }
                if self.midi_buf.len() >= limit {
                    break;
                }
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
                    sample_offset: sample_offset - offset_u32,
                    kind,
                });
            }
            self.instance
                .process(
                    &self.midi_buf,
                    chunk,
                    &mut left[offset..offset + chunk],
                    &mut right[offset..offset + chunk],
                )
                .map_err(|error| {
                    ExternalEffectError::from_display(
                        yeban_engine::external::EXTERNAL_EFFECT_PROCESS_FAILED,
                        "VST3 实时乐器处理失败",
                        &error,
                    )
                })?;
            offset += chunk;
        }
        Ok(())
    }
}

/// 工程中一台待武装的 VST3 外部乐器规格（纯内存扫描）。
#[derive(Clone, Debug)]
pub struct Vst3InstrumentSpec {
    /// 所属轨道 ID。
    pub track: yeban_model::EntityId,
    /// 设备身份（缓存键含此项：同插件两台不串位）。
    pub device_id: yeban_model::EntityId,
    /// 设备在轨设备链中的下标（首台非旁通排序键）。
    pub device_index: usize,
    /// 缓存复用键（`device_id|path|class|state_len`）。
    pub key: String,
    /// 插件包/动态库路径。
    pub path: String,
    /// 可选类标识。
    pub class: Option<String>,
    /// 可选恢复状态块。
    pub state_bytes: Vec<u8>,
    /// 旁通标志。
    pub bypassed: bool,
}

/// 已激活的 VST3 乐器实例（缓存键 + 乐器槽），供增量发布复用。
pub type LiveVst3Instrument = (String, Arc<yeban_engine::external::ExternalInstrumentSlot>);

/// 提取工程中全部可实时执行的 `.vst3` 外部乐器规格列表（纯内存扫描）。
#[must_use]
pub fn all_vst3_instrument_specs(project: &YebanProjectV1) -> Vec<Vst3InstrumentSpec> {
    let mut out = Vec::new();
    for (track_id, track) in &project.tracks {
        for (device_index, device) in track.devices.iter().enumerate() {
            if !matches!(device.kind, yeban_model::DeviceKind::ExternalInstrument) {
                continue;
            }
            let Some(binding) = &device.plugin else {
                continue;
            };
            if !binding.path.to_ascii_lowercase().ends_with(".vst3")
                && !binding.path.starts_with("stub:")
            {
                continue;
            }
            let state_bytes = binding.state.clone();
            let key = format!(
                "{}|{}|{}|{}",
                device.id,
                binding.path,
                binding.class.as_deref().unwrap_or(""),
                state_bytes.len()
            );
            out.push(Vst3InstrumentSpec {
                track: *track_id,
                device_id: device.id,
                device_index,
                key,
                path: binding.path.clone(),
                class: binding.class.clone(),
                state_bytes,
                bypassed: device.bypassed,
            });
        }
    }
    out
}

/// 在后台/控制线程装载并激活单台 VST3 外部乐器。
pub fn load_vst3_instrument(
    spec: &Vst3InstrumentSpec,
    sample_rate: u32,
) -> Result<LiveVst3Instrument, String> {
    if !spec.path.starts_with("stub:") && !Path::new(&spec.path).exists() {
        return Err(format!("VST3 乐器插件路径不存在：{}", spec.path));
    }
    let mut instance = yeban_plugin_host::Host::load(&spec.path, spec.class.as_deref())
        .map_err(|error| format!("VST3 乐器装载失败（{}）：{error}", spec.path))?;
    if !spec.state_bytes.is_empty() {
        let state = PluginState::decode(&spec.state_bytes).map_err(|error| {
            format!(
                "VST3 instrument state decode failed ({}): {error}",
                spec.path
            )
        })?;
        instance.restore_state(&state).map_err(|error| {
            format!(
                "VST3 instrument state restore failed ({}): {error}",
                spec.path
            )
        })?;
    }
    instance
        .activate(f64::from(sample_rate), DEFAULT_BLOCK_FRAMES)
        .map_err(|error| format!("VST3 乐器激活失败（{}）：{error}", spec.path))?;
    let name = instance.name().to_owned();
    let slot = Arc::new(yeban_engine::external::ExternalInstrumentSlot::new(
        spec.track,
        Box::new(Vst3LiveInstrument {
            name,
            instance,
            midi_buf: Vec::with_capacity(256),
        }),
        spec.bypassed,
    ));
    Ok((spec.key.clone(), slot))
}

/// 装载并激活工程中全部 VST3 外部乐器；命中 `cached` 时 O(1) 复用并同步旁通标志。
pub fn arm_all_vst3_instruments(
    project: &YebanProjectV1,
    mut snapshot: yeban_engine::snapshot::EngineSnapshot,
    cached: &[LiveVst3Instrument],
) -> Result<
    (
        yeban_engine::snapshot::EngineSnapshot,
        Vec<LiveVst3Instrument>,
    ),
    String,
> {
    let specs = all_vst3_instrument_specs(project);
    let mut armed = Vec::with_capacity(specs.len());
    let mut used = vec![false; cached.len()];
    for spec in specs {
        if let Some((idx, (_, slot))) = cached
            .iter()
            .enumerate()
            .find(|(i, (k, s))| !used[*i] && k == &spec.key && s.track() == spec.track)
        {
            used[idx] = true;
            let slot = Arc::clone(slot);
            slot.set_bypassed(spec.bypassed);
            slot.set_device_order(spec.device_index);
            snapshot = snapshot.with_additional_external_instrument_slot(Arc::clone(&slot));
            armed.push((spec.key, slot));
            continue;
        }
        let (key, slot) = load_vst3_instrument(&spec, snapshot.sample_rate())?;
        slot.set_device_order(spec.device_index);
        snapshot = snapshot.with_additional_external_instrument_slot(Arc::clone(&slot));
        armed.push((key, slot));
    }
    Ok((snapshot, armed))
}
