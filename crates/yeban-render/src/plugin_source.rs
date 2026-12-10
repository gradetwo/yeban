//! 插件轨音源（`PluginTrackSource`）：轨 MIDI → 宿主乐器 → 音频。

use yeban_engine::synth::NoteSchedule;
use yeban_model::EntityId;
use yeban_plugin_host::{MidiEvent, MidiEventKind, PluginInstance};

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
        })
    }

    /// 写入轨声相（`(左, 右)`；构造期一次，与引擎源同款）。
    #[must_use]
    pub const fn with_pan(mut self, pan: (f32, f32)) -> Self {
        self.pan = pan;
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
                    MidiEventKind::NoteOn { .. } => 1,
                    MidiEventKind::PitchBend { .. } => 2,
                    MidiEventKind::ControlChange { .. } => 3,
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
