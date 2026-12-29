//! 插件效果器包装源（`PluginEffectSource`）：内层源 → 宿主效果器 → 输出。

use yeban_model::{CompiledAutomationLane, EntityId, TempoMap};
use yeban_plugin_host::PluginInstance;

use crate::automation::MacroCascade;
use crate::render::{AudioSource, BlockContext, LaneKeyRoute, RenderError};
use yeban_model::PPQ;

/// 一条绑定到外置 VST3/CLAP 效果器的块级参数自动化泳道（含 5 ms 一阶防拉链平滑）。
#[derive(Clone, Debug)]
pub struct ExternalPluginParamLane {
    /// 目标插件参数 ID（已解析为宿主 `ParamId`）。
    pub param_id: u32,
    /// 参数名（仅诊断日志用）。
    pub param_name: String,
    /// 预编译自动化曲线。
    compiled_lane: CompiledAutomationLane,
    /// 映射到本参数的宏级联。
    macro_cascade: MacroCascade,
    /// 静态默认值（`0.0..=1.0`）。
    static_value: f32,
    /// 工程速度表。
    tempo: TempoMap,
    /// 采样率（Hz）。
    sample_rate: u32,
    /// 5 ms 平滑时间常数（采样点数）。
    smooth_tau_samples: f32,
    /// 上一次写入的平滑值。
    last_value: Option<f32>,
    /// 上一次求值起始帧。
    last_frame: Option<u64>,
}

impl ExternalPluginParamLane {
    /// 构造一条外置插件参数自动化泳道。
    #[must_use]
    pub fn new(
        param_id: u32,
        param_name: String,
        compiled_lane: CompiledAutomationLane,
        macro_cascade: MacroCascade,
        static_value: f32,
        tempo: TempoMap,
        sample_rate: u32,
    ) -> Self {
        Self {
            param_id,
            param_name,
            compiled_lane,
            macro_cascade,
            static_value,
            tempo,
            sample_rate,
            smooth_tau_samples: (0.005 * (sample_rate.max(1) as f32)).max(1.0),
            last_value: None,
            last_frame: None,
        }
    }

    /// 定位/重新渲染时复位状态。
    pub fn reset(&mut self) {
        self.compiled_lane.reset();
        self.macro_cascade.reset();
        self.last_value = None;
        self.last_frame = None;
    }

    /// 块边界求值并施加 5 ms 一阶平滑；仅当输出比特变化时返回 `Some(value)`。
    pub fn value_changed_at_block(&mut self, first_frame: u64) -> Option<f32> {
        let tick = self
            .tempo
            .ticks_at_frame(first_frame, PPQ, self.sample_rate)
            .unwrap_or(0);
        let mut raw = match self.compiled_lane.value_at(tick) {
            Some(v) if v.is_finite() => v,
            _ => self.static_value,
        };
        raw += self.macro_cascade.offset_at(tick);
        if !raw.is_finite() {
            raw = self.static_value;
        }
        let target = raw.clamp(0.0, 1.0);
        let prev = self.last_value;
        let smoothed = if let (Some(prev_val), Some(prev_frame)) = (prev, self.last_frame) {
            if first_frame < prev_frame {
                target
            } else {
                let dt = first_frame - prev_frame;
                if dt == 0 {
                    prev_val
                } else {
                    let alpha = libm::expf(-(dt as f32) / self.smooth_tau_samples);
                    let next = target + alpha * (prev_val - target);
                    if (next - target).abs() <= 1e-5 {
                        target
                    } else {
                        next
                    }
                }
            }
        } else {
            target
        };
        self.last_frame = Some(first_frame);
        self.last_value = Some(smoothed);
        if prev.map(f32::to_bits) == Some(smoothed.to_bits()) {
            None
        } else {
            Some(smoothed)
        }
    }
}

/// 插件效果器包装源。
pub struct PluginEffectSource {
    /// 内层源（轨的复合源）。
    inner: Box<dyn AudioSource>,
    /// 已激活的效果器实例（构造期激活，见 [`Self::new`]）。
    plugin: Box<dyn PluginInstance>,
    /// 本源负责的轨道（仅错误报文用）。
    track: EntityId,
    /// 本源播放头（绝对帧；与 `BlockContext::first_frame` 对齐）。
    position: u64,
    /// 内层输出暂存（交错缓冲；调用方保证 `out` 已清零，但内层源是累加语义，
    tmp: Vec<f32>,
    /// 左声道暂存（拆交错 → 效果器输入；复用，⛔ 不每块重分容量）。
    in_l: Vec<f32>,
    /// 右声道暂存。
    in_r: Vec<f32>,
    /// 左声道暂存（效果器输出 → 合成交错）。
    out_l: Vec<f32>,
    /// 右声道暂存。
    out_r: Vec<f32>,
    /// 绑定到本外置效果器的参数自动化泳道（每块渲染前按 5 ms 平滑下发 `set_parameter`）。
    param_lanes: Vec<ExternalPluginParamLane>,
}

impl PluginEffectSource {
    /// 构造并激活效果器源。
    pub fn new(
        mut plugin: Box<dyn PluginInstance>,
        inner: Box<dyn AudioSource>,
        track: EntityId,
        sample_rate: f64,
        max_block: usize,
    ) -> Result<Self, RenderError> {
        plugin
            .activate(sample_rate, max_block)
            .map_err(|error| RenderError::Source {
                node: track,
                message: format!("效果器激活失败: {error}"),
            })?;
        Ok(Self {
            inner,
            plugin,
            track,
            position: 0,
            tmp: Vec::new(),
            in_l: Vec::new(),
            in_r: Vec::new(),
            out_l: Vec::new(),
            out_r: Vec::new(),
            param_lanes: Vec::new(),
        })
    }

    /// 挂载外置插件参数自动化泳道列表（每块自动调用 `PluginInstance::set_parameter`）。
    #[must_use]
    pub fn with_param_lanes(mut self, param_lanes: Vec<ExternalPluginParamLane>) -> Self {
        self.param_lanes = param_lanes;
        self
    }

    /// 本源负责的轨道 ID。
    #[must_use]
    pub const fn track(&self) -> EntityId {
        self.track
    }

    /// 本源播放头（绝对帧；判据用它证明“每块恰好推进一次”）。
    #[must_use]
    pub const fn position(&self) -> u64 {
        self.position
    }
}

impl AudioSource for PluginEffectSource {
    /// ⭐ 第五份报告 B-1：定位转发给内层源并对齐播放头。效果插件自身
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)?;
        self.position = frame;
        for lane in &mut self.param_lanes {
            lane.reset();
        }
        Ok(())
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：lane 键路由转发给内层源。
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        self.inner.attach_lane_keys(routes)
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        if context.first_frame != self.position {
            return Err(RenderError::Source {
                node: self.track,
                message: format!(
                    "效果器包装源的推进契约被违反: `first_frame` = {}，播放头 = {} \
                     （调用方必须从第 0 帧起按连续升序的块渲染，每块恰好一次）",
                    context.first_frame, self.position
                ),
            });
        }
        let channels = context.channels.max(1);
        let frames = context.frames.min(out.len() / channels);
        let width = frames * channels;
        if self.tmp.len() < width {
            self.tmp.resize(width, 0.0);
        }
        if self.in_l.len() < frames {
            self.in_l.resize(frames, 0.0);
            self.in_r.resize(frames, 0.0);
            self.out_l.resize(frames, 0.0);
            self.out_r.resize(frames, 0.0);
        }
        self.tmp[..width].fill(0.0);
        self.inner.render_block(context, &mut self.tmp[..width])?;
        if channels == 1 {
            for (index, sample) in self.tmp[..frames].iter().enumerate() {
                self.in_l[index] = *sample;
                self.in_r[index] = *sample;
            }
        } else {
            for (index, frame) in self.tmp[..width].chunks_exact(channels).enumerate() {
                self.in_l[index] = frame[0];
                self.in_r[index] = frame[1];
            }
        }
        for lane in &mut self.param_lanes {
            if let Some(value) = lane.value_changed_at_block(context.first_frame)
                && let Err(err) = self.plugin.set_parameter(lane.param_id, f64::from(value))
            {
                eprintln!(
                    "[yeban-render] 插件自动化参数写入失败 track={} name={} id={}: {err}",
                    self.track, lane.param_name, lane.param_id
                );
            }
        }
        self.plugin
            .process_audio(
                &[],
                &self.in_l[..frames],
                &self.in_r[..frames],
                &mut self.out_l[..frames],
                &mut self.out_r[..frames],
            )
            .map_err(|error| RenderError::Source {
                node: self.track,
                message: format!("效果器渲染失败: {error}"),
            })?;
        self.position += frames as u64;
        out.fill(0.0);
        if channels == 1 {
            for (index, sample) in out.iter_mut().take(frames).enumerate() {
                *sample = (self.out_l[index] + self.out_r[index]) * 0.5;
            }
        } else {
            for (index, frame) in out[..width].chunks_exact_mut(channels).enumerate() {
                frame[0] = self.out_l[index];
                frame[1] = self.out_r[index];
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use yeban_model::{
        AutomationLane, AutomationPoint, AutomationTarget, CompiledAutomationLane, CurveType,
        EntityId, TempoMap,
    };
    use yeban_plugin_host::{HostError, MidiEvent, ParamInfo, PluginInstance, PluginState};

    use super::*;
    struct ZeroSource;
    impl AudioSource for ZeroSource {
        fn render_block(
            &mut self,
            _context: BlockContext,
            out: &mut [f32],
        ) -> Result<(), RenderError> {
            out.fill(0.0);
            Ok(())
        }
    }

    struct RecordingGainPlugin {
        active: bool,
        gain: f64,
        recorded: Arc<Mutex<Vec<(u32, f64)>>>,
    }

    impl PluginInstance for RecordingGainPlugin {
        fn name(&self) -> &str {
            "mock-gain"
        }
        fn is_active(&self) -> bool {
            self.active
        }
        fn activate(&mut self, _sample_rate: f64, _max_block: usize) -> Result<(), HostError> {
            self.active = true;
            Ok(())
        }
        fn deactivate(&mut self) {
            self.active = false;
        }
        fn latency_samples(&self) -> u32 {
            0
        }
        fn parameters(&mut self) -> Result<Vec<ParamInfo>, HostError> {
            Ok(Vec::new())
        }
        fn parameter_value(&mut self, _id: u32) -> Option<f64> {
            Some(self.gain)
        }
        fn set_parameter(&mut self, id: u32, value: f64) -> Result<(), HostError> {
            self.gain = value;
            self.recorded.lock().unwrap().push((id, value));
            Ok(())
        }
        fn save_state(&mut self) -> Result<PluginState, HostError> {
            Ok(PluginState::default())
        }
        fn restore_state(&mut self, _state: &PluginState) -> Result<(), HostError> {
            Ok(())
        }
        fn process(
            &mut self,
            _events: &[MidiEvent],
            _frames: usize,
            out_l: &mut [f32],
            out_r: &mut [f32],
        ) -> Result<(), HostError> {
            out_l.fill(0.0);
            out_r.fill(0.0);
            Ok(())
        }
        fn process_audio(
            &mut self,
            _events: &[MidiEvent],
            in_l: &[f32],
            in_r: &[f32],
            out_l: &mut [f32],
            out_r: &mut [f32],
        ) -> Result<(), HostError> {
            let g = self.gain as f32;
            for i in 0..in_l.len() {
                out_l[i] = in_l[i] * g;
                out_r[i] = in_r[i] * g;
            }
            Ok(())
        }
    }

    #[test]
    fn plugin_effect_applies_smoothed_automation_per_block() {
        let track = EntityId::new();
        let target = AutomationTarget::DeviceParam {
            track_id: track,
            slot_index: 0,
            param_index: 0,
        };
        let mut lane = AutomationLane::implicit(target);
        let p0 = AutomationPoint {
            id: EntityId::new(),
            tick: 0,
            value: 0.2,
            curve: CurveType::Step,
        };
        let p1 = AutomationPoint {
            id: EntityId::new(),
            tick: 480,
            value: 0.9,
            curve: CurveType::Step,
        };
        lane.points.insert(p0.id, p0);
        lane.points.insert(p1.id, p1);
        let compiled = CompiledAutomationLane::from_lane(&lane);
        let param_lane = ExternalPluginParamLane::new(
            7,
            "Drive".to_owned(),
            compiled,
            MacroCascade::default(),
            0.2,
            TempoMap::constant(120.0),
            48_000,
        );
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let plugin = Box::new(RecordingGainPlugin {
            active: false,
            gain: 0.2,
            recorded: Arc::clone(&recorded),
        });
        let mut src = PluginEffectSource::new(plugin, Box::new(ZeroSource), track, 48_000.0, 256)
            .expect("activate")
            .with_param_lanes(vec![param_lane]);

        let mut out = vec![0.0_f32; 256 * 2];
        // Render 250 blocks (~1.33 s at 48 kHz; tick 480 at 120 BPM is 0.5 s = 24_000 frames)
        for blk in 0..250_u64 {
            src.render_block(
                BlockContext {
                    block_index: blk,
                    first_frame: blk * 256,
                    frames: 256,
                    channels: 2,
                    sample_rate: 48_000,
                    bpm: 120.0,
                    seed: 0,
                },
                &mut out,
            )
            .expect("render_block");
        }
        let log = recorded.lock().unwrap();
        // Should snap to 0.2 on first block, then glide smoothly across multiple blocks toward 0.9
        assert!(
            log.len() >= 4,
            "expected smooth multi-block ramp, got {:?}",
            *log
        );
        assert_eq!(log[0].0, 7);
        assert!((log[0].1 - 0.2).abs() < 1e-5);
        assert!((log.last().unwrap().1 - 0.9).abs() < 1e-4);
        // Intermediate values strictly monotonic between 0.2 and 0.9
        for pair in log.windows(2) {
            assert!(pair[1].1 >= pair[0].1, "non-monotonic ramp: {:?}", *log);
        }
    }
}
