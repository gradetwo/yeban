//! 插件轨音源（`PluginTrackSource`）：轨 MIDI → 宿主乐器 → 音频。

use yeban_engine::synth::NoteSchedule;
use yeban_model::{EntityId, YebanProjectV1};
use yeban_plugin_host::{MidiEvent, MidiEventKind, PluginInstance};

use crate::automation::CcProbe;
use crate::render::{AudioSource, BlockContext, RenderError};

/// 插件轨音源。
pub struct PluginTrackSource {
    /// 本源负责的轨道。
    track: EntityId,
    /// 该轨的调度表（`None` ⇒ 该轨静音，但仍推进播放头）。
    schedule: Option<NoteSchedule>,
    /// 已激活的插件实例（构造期激活，见 [`Self::new`]）。
    plugin: Box<dyn PluginInstance>,
    /// 轨声相（`(左, 右)`；默认 `(1.0, 1.0)`＝居中，与引擎源同款）。
    pan: (f32, f32),
    /// 本源播放头（绝对帧；与 `BlockContext::first_frame` 对齐）。
    position: u64,
    /// 下一个待发 on 的调度下标。
    cursor: usize,
    /// 待发 off 的音符（`(end_sample, note_id, pitch)`；关音带原音高，
    active: Vec<(u64, i32, u8)>,
    /// 左声道暂存（插件输出）。
    left: Vec<f32>,
    /// 右声道暂存（插件输出）。
    right: Vec<f32>,
    /// 块内事件暂存（复用，⛔ 不每块分配新 `Vec` 的容量，只复用同一块缓冲）。
    events: Vec<MidiEvent>,
    /// 本轨的离线 MIDI CC 探针（由 [`Self::with_cc`] 挂载；`None` = 无 CC 泳道）。
    cc: Option<CcProbe>,
    /// 上一次向插件发送的各控制器值，避免重复发送未变化的 CC 事件。
    prev_cc: [Option<u8>; 128],
}

impl PluginTrackSource {
    /// 构造并激活插件源。
    pub fn new(
        mut plugin: Box<dyn PluginInstance>,
        track: EntityId,
        schedule: Option<NoteSchedule>,
        sample_rate: f64,
        max_block: usize,
        pan: (f32, f32),
    ) -> Result<Self, RenderError> {
        plugin
            .activate(sample_rate, max_block)
            .map_err(|error| RenderError::Source {
                node: track,
                message: format!("插件激活失败: {error}"),
            })?;
        Ok(Self {
            track,
            schedule,
            plugin,
            pan,
            position: 0,
            cursor: 0,
            active: Vec::new(),
            left: Vec::new(),
            right: Vec::new(),
            events: Vec::new(),
            cc: None,
            prev_cc: [None; 128],
        })
    }

    /// 写入轨声相（`(左, 右)`；构造期一次，与引擎源同款）。
    #[must_use]
    pub const fn with_pan(mut self, pan: (f32, f32)) -> Self {
        self.pan = pan;
        self
    }

    /// 把本轨的 `MidiCc` 自动化泳道接成离线 CC 探针，按 32 帧子块精度发射
    /// `MidiEventKind::ControlChange` 给宿主插件。
    #[must_use]
    pub fn with_cc(mut self, project: &YebanProjectV1, sample_rate: u32) -> Self {
        let probe = CcProbe::new(project, self.track, sample_rate);
        self.cc = (!probe.is_empty()).then_some(probe);
        self.prev_cc = [None; 128];
        self
    }

    /// 本源负责的轨道 ID。
    #[must_use]
    pub const fn track(&self) -> EntityId {
        self.track
    }

    /// 从调度表来的已排程音符数（`sources[].notes` 的插件分支来源）。
    #[must_use]
    pub fn scheduled_notes(&self) -> usize {
        self.schedule.as_ref().map_or(0, NoteSchedule::len)
    }

    /// 本源播放头（绝对帧；判据用它证明“每块恰好推进一次”）。
    #[must_use]
    pub const fn position(&self) -> u64 {
        self.position
    }

    /// 本块的事件发射（窗口 `[window_start, window_end)`；调用方保证块连续）。
    fn emit_events(&mut self, window_start: u64, window_end: u64) {
        self.events.clear();
        if let Some(cc_probe) = self.cc.as_mut() {
            const CC_STEP: u64 = 32;
            let mut active = [0u8; 128];
            let mut active_len = 0usize;
            for ctrl in cc_probe.active_controllers() {
                if active_len < active.len() {
                    active[active_len] = ctrl;
                    active_len += 1;
                }
            }
            let mut frame = window_start;
            while frame < window_end {
                let eval_frame = frame
                    .saturating_add(CC_STEP.saturating_sub(1))
                    .min(window_end.saturating_sub(1));
                if let Some(table) = cc_probe.table_at(eval_frame) {
                    let offset = frame.saturating_sub(window_start) as u32;
                    for &controller in &active[..active_len] {
                        let new = table[usize::from(controller)];
                        let cached = &mut self.prev_cc[usize::from(controller)];
                        if *cached != Some(new) {
                            *cached = Some(new);
                            self.events.push(MidiEvent {
                                sample_offset: offset,
                                kind: MidiEventKind::ControlChange {
                                    channel: 0,
                                    controller,
                                    value: new,
                                },
                            });
                        }
                    }
                }
                frame = frame.saturating_add(CC_STEP);
            }
        }
        let schedule = some_or_return!(&self.schedule);
        let notes = schedule.notes();
        let mut kept: Vec<(u64, i32, u8)> = Vec::with_capacity(self.active.len());
        for (end, note_id, pitch) in self.active.drain(..) {
            if end < window_end {
                let offset = end.saturating_sub(window_start);
                self.events.push(MidiEvent {
                    sample_offset: offset as u32,
                    kind: MidiEventKind::NoteOff {
                        channel: 0,
                        pitch,
                        velocity: 0.0,
                        note_id,
                    },
                });
            } else {
                kept.push((end, note_id, pitch));
            }
        }
        self.active = kept;
        while self.cursor < notes.len() {
            let note = &notes[self.cursor];
            if note.start_sample() >= window_end {
                break;
            }
            let offset = note.start_sample().saturating_sub(window_start);
            let note_id = self.cursor as i32;
            self.events.push(MidiEvent {
                sample_offset: offset as u32,
                kind: MidiEventKind::NoteOn {
                    channel: 0,
                    pitch: note.pitch(),
                    velocity: f32::from(note.velocity()) / 127.0,
                    note_id,
                },
            });
            self.active.push((note.end_sample(), note_id, note.pitch()));
            self.cursor += 1;
        }
        self.events.sort_by_key(|event| {
            (
                event.sample_offset,
                match event.kind {
                    MidiEventKind::NoteOff { .. } => 0,
                    MidiEventKind::ControlChange { .. } => 1,
                    MidiEventKind::PitchBend { .. } => 2,
                    MidiEventKind::NoteOn { .. } => 3,
                },
            )
        });
    }
}

impl AudioSource for PluginTrackSource {
    /// ⭐ 第五份报告 B-1：冷启动定位 —— 播放头跳到目标帧，调度游标
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.position = frame;
        self.active.clear();
        self.events.clear();
        self.prev_cc = [None; 128];
        if let Some(schedule) = &self.schedule {
            let notes = schedule.notes();
            self.cursor = 0;
            while self.cursor < notes.len() && notes[self.cursor].start_sample() < frame {
                self.cursor += 1;
            }
        } else {
            self.cursor = 0;
        }
        Ok(())
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        if context.first_frame != self.position {
            return Err(RenderError::Source {
                node: self.track,
                message: format!(
                    "插件音源的推进契约被违反: `first_frame` = {}，播放头 = {} \
                     （调用方必须从第 0 帧起按连续升序的块渲染，每块恰好一次）",
                    context.first_frame, self.position
                ),
            });
        }
        let channels = context.channels.max(1);
        let frames = context.frames.min(out.len() / channels);
        if self.left.len() < frames {
            self.left.resize(frames, 0.0);
            self.right.resize(frames, 0.0);
        }
        let gain = match &self.schedule {
            None => {
                out.fill(0.0);
                self.position += frames as u64;
                return Ok(());
            }
            Some(schedule) => schedule.track_gain(),
        };
        self.emit_events(context.first_frame, context.first_frame + frames as u64);
        self.plugin
            .process(
                &self.events,
                frames,
                &mut self.left[..frames],
                &mut self.right[..frames],
            )
            .map_err(|error| RenderError::Source {
                node: self.track,
                message: format!("插件渲染失败: {error}"),
            })?;
        self.position += frames as u64;
        out.fill(0.0);
        let (gain_l, gain_r) = self.pan;
        if channels == 1 {
            for (sample, (left, right)) in out
                .iter_mut()
                .zip(self.left.iter().zip(self.right.iter()))
                .take(frames)
            {
                *sample = (left + right) * 0.5 * gain;
            }
        } else {
            for index in 0..frames {
                let base = index * channels;
                out[base] = self.left[index] * gain * gain_l;
                out[base + 1] = self.right[index] * gain * gain_r;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod cc_tests {
    use std::sync::{Arc, Mutex};

    use yeban_engine::synth::{NoteSchedule, ScheduledNote};
    use yeban_model::music::CurveType;
    use yeban_model::{AutomationLane, AutomationPoint, AutomationTarget, EntityId};
    use yeban_plugin_host::{
        HostError, MidiEvent, MidiEventKind, ParamInfo, PluginInstance, PluginState,
    };

    use super::PluginTrackSource;
    use crate::render::{AudioSource, BlockContext};

    struct RecordingPlugin {
        log: Arc<Mutex<Vec<MidiEvent>>>,
        active: bool,
    }

    impl PluginInstance for RecordingPlugin {
        fn name(&self) -> &str {
            "RecordingPlugin"
        }
        fn activate(&mut self, _sample_rate: f64, _max_frames: usize) -> Result<(), HostError> {
            self.active = true;
            Ok(())
        }
        fn deactivate(&mut self) {
            self.active = false;
        }
        fn is_active(&self) -> bool {
            self.active
        }
        fn process(
            &mut self,
            midi_events: &[MidiEvent],
            frames: usize,
            out_l: &mut [f32],
            out_r: &mut [f32],
        ) -> Result<(), HostError> {
            self.log.lock().unwrap().extend_from_slice(midi_events);
            out_l[..frames].fill(0.0);
            out_r[..frames].fill(0.0);
            Ok(())
        }
        fn parameters(&mut self) -> Result<Vec<ParamInfo>, HostError> {
            Ok(Vec::new())
        }
        fn parameter_value(&mut self, _id: u32) -> Option<f64> {
            None
        }
        fn set_parameter(&mut self, _id: u32, _value: f64) -> Result<(), HostError> {
            Ok(())
        }
        fn save_state(&mut self) -> Result<PluginState, HostError> {
            Ok(PluginState {
                processor: Vec::new(),
                controller: Vec::new(),
            })
        }
        fn restore_state(&mut self, _state: &PluginState) -> Result<(), HostError> {
            Ok(())
        }
        fn latency_samples(&self) -> u32 {
            0
        }
    }

    #[test]
    fn plugin_source_with_cc_emits_subblock_control_change_events_before_note_on() {
        let mut project = yeban_model::samples::demo_project();
        let master = project.master_bus_track_id;
        let track_id = *project
            .tracks
            .keys()
            .find(|&&id| id != master)
            .expect("midi track");
        let target = AutomationTarget::MidiCc {
            track_id,
            controller: 11,
            channel: Some(0),
        };
        let mut lane = AutomationLane::implicit(target);
        let p0 = EntityId::new();
        lane.points.insert(
            p0,
            AutomationPoint {
                id: p0,
                tick: 0,
                value: 10.0,
                curve: CurveType::Linear,
            },
        );
        let p1 = EntityId::new();
        lane.points.insert(
            p1,
            AutomationPoint {
                id: p1,
                tick: 960,
                value: 127.0,
                curve: CurveType::Linear,
            },
        );
        project
            .tracks
            .get_mut(&track_id)
            .expect("track")
            .automation_lanes
            .insert(target, lane);

        let log = Arc::new(Mutex::new(Vec::new()));
        let plugin = Box::new(RecordingPlugin {
            log: Arc::clone(&log),
            active: false,
        });
        let note = ScheduledNote::new(0, 4800, 60, 100, 261.625_55, 0.8, 48_000.0);
        let schedule = NoteSchedule::from_sorted(vec![note]);
        let mut src =
            PluginTrackSource::new(plugin, track_id, Some(schedule), 48_000.0, 256, (1.0, 1.0))
                .expect("activate")
                .with_cc(&project, 48_000);

        let mut out = vec![0.0_f32; 256 * 2];
        src.render_block(
            BlockContext {
                block_index: 0,
                first_frame: 0,
                frames: 256,
                channels: 2,
                sample_rate: 48_000,
                seed: 0,
                bpm: 120.0,
            },
            &mut out,
        )
        .expect("render");

        let events = log.lock().unwrap();
        let cc_events: Vec<&MidiEvent> = events
            .iter()
            .filter(|e| matches!(e.kind, MidiEventKind::ControlChange { controller: 11, .. }))
            .collect();
        assert!(
            !cc_events.is_empty(),
            "expected ControlChange events for CC11"
        );
        let first_cc_idx = events
            .iter()
            .position(|e| matches!(e.kind, MidiEventKind::ControlChange { controller: 11, .. }))
            .unwrap();
        let first_note_idx = events
            .iter()
            .position(|e| matches!(e.kind, MidiEventKind::NoteOn { .. }))
            .unwrap();
        assert!(
            first_cc_idx < first_note_idx,
            "CC at offset 0 must precede NoteOn at offset 0: {events:?}"
        );
    }
}
