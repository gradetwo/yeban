//! SFZ 效果总线运行态 `BusBank` 与效果处理器。

use yeban_dsp::delay::{Delay, DelayParams};
use yeban_dsp::modulation::{Modulation, ModulationKind, ModulationParams};
use yeban_dsp::reverb::{Reverb, ReverbParams};

use super::{BUS_COUNT, BusKind, BusSend, BusTone};

/// 每条总线在本块的**运行态**（`ADR-0077` D5/D8）。
pub(crate) struct BusBank {
    /// 缓冲块长（本块更短 ⇒ 只用前 `len` 帧）。
    pub(super) frames: usize,
    /// 四条总线的干声累积。
    dry: [Vec<f32>; BUS_COUNT],
    /// 混响的第二声道输入（同一份干声，取 `(L+R)/2` 回单声道）。
    wet: [Vec<f32>; BUS_COUNT],
    /// 每台器件。
    processors: [Option<BusProcessor>; BUS_COUNT],
    /// 每条器件种类。
    pub(super) kinds: [Option<BusKind>; BUS_COUNT],
    /// 每条的 `dsp_order`（升序执行；`None` ⇒ 无器件）。
    pub(super) orders: [Option<u8>; BUS_COUNT],
    /// 每条的三个旋钮（`size/damp/predelay`；`None` ＝ 缺省）。重建判据连它一起比。
    pub(super) tone: [Option<BusTone>; BUS_COUNT],
    /// 每条的旋钮基址（运行期 CC 热改用）。
    offsets: [Option<u16>; BUS_COUNT],
    /// 当前**已应用**的三旋钮（迟滞比较用；`None` ＝ 该总线没有器件）。
    applied: [Option<BusTone>; BUS_COUNT],
    /// 运行期真正写过多少次 `set_params`（判据：迟滞有效则抖动不增长）。
    pub(super) tune_writes: u64,
}

impl core::fmt::Debug for BusBank {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("BusBank")
            .field("frames", &self.frames)
            .field(
                "active",
                &self.orders.iter().filter(|order| order.is_some()).count(),
            )
            .finish()
    }
}

enum BusProcessor {
    Reverb(Box<Reverb>),
    Chorus(Box<Modulation>),
    Delay(Box<Delay>, DelayParams),
}

impl BusProcessor {
    pub(super) fn new(kind: BusKind, tone: BusTone, sample_hz: f32) -> (Self, BusTone) {
        match kind {
            BusKind::Reverb => {
                let mut reverb = Box::new(Reverb::new());
                reverb.set_sample_rate(sample_hz);
                let defaults = ReverbParams::default();
                let size = tone.0.unwrap_or(defaults.size);
                let damp = tone.1.unwrap_or(defaults.damp);
                let predelay = tone.2.map_or(defaults.predelay, |p| p * 0.1);
                reverb.set_params(ReverbParams {
                    mix: 1.0,
                    size,
                    damp,
                    predelay,
                    ..defaults
                });
                (
                    Self::Reverb(reverb),
                    (Some(size), Some(damp), Some(predelay)),
                )
            }
            BusKind::Chorus => {
                let mut chorus = Box::new(Modulation::new(sample_hz));
                let defaults = ModulationParams::for_kind(ModulationKind::Chorus);
                let rate_norm = tone.0.unwrap_or((defaults.rate_hz - 0.05) / 4.95);
                let depth_norm = tone.1.unwrap_or((defaults.depth_ms - 0.5) / 19.5);
                let fb_norm = tone.2.unwrap_or(defaults.feedback / 0.7);
                chorus.set_params(ModulationParams {
                    kind: ModulationKind::Chorus,
                    rate_hz: 0.05 + rate_norm.clamp(0.0, 1.0) * 4.95,
                    depth_ms: 0.5 + depth_norm.clamp(0.0, 1.0) * 19.5,
                    feedback: fb_norm.clamp(0.0, 1.0) * 0.7,
                    mix: 1.0,
                    ..defaults
                });
                (
                    Self::Chorus(chorus),
                    (Some(rate_norm), Some(depth_norm), Some(fb_norm * 0.1)),
                )
            }
            BusKind::Delay => {
                let mut delay = Box::new(Delay::new());
                delay.configure(sample_hz);
                let defaults = DelayParams::default();
                let time_norm = tone.0.unwrap_or((defaults.time_s - 0.02) / 1.48);
                let fb_norm = tone.1.unwrap_or(defaults.feedback / 0.85);
                let damp_norm = tone.2.unwrap_or(defaults.damp);
                let params = DelayParams {
                    time_s: 0.02 + time_norm.clamp(0.0, 1.0) * 1.48,
                    feedback: fb_norm.clamp(0.0, 1.0) * 0.85,
                    mix: 1.0,
                    damp: damp_norm.clamp(0.0, 1.0),
                    ping_pong: false,
                    output_db: defaults.output_db,
                    ceiling_db: defaults.ceiling_db,
                };
                (
                    Self::Delay(delay, params),
                    (Some(time_norm), Some(fb_norm), Some(damp_norm * 0.1)),
                )
            }
        }
    }

    fn update_params(&mut self, next: BusTone) {
        match self {
            Self::Reverb(verb) => {
                let defaults = ReverbParams::default();
                verb.set_params(ReverbParams {
                    mix: 1.0,
                    size: next.0.unwrap_or(defaults.size),
                    damp: next.1.unwrap_or(defaults.damp),
                    predelay: next.2.unwrap_or(defaults.predelay),
                    ..defaults
                });
            }
            Self::Chorus(chorus) => {
                let defaults = ModulationParams::for_kind(ModulationKind::Chorus);
                chorus.set_params(ModulationParams {
                    kind: ModulationKind::Chorus,
                    rate_hz: 0.05 + next.0.unwrap_or(0.1).clamp(0.0, 1.0) * 4.95,
                    depth_ms: 0.5 + next.1.unwrap_or(0.4).clamp(0.0, 1.0) * 19.5,
                    feedback: (next.2.unwrap_or(0.0) * 10.0).clamp(0.0, 1.0) * 0.7,
                    mix: 1.0,
                    ..defaults
                });
            }
            Self::Delay(_, params) => {
                params.time_s = 0.02 + next.0.unwrap_or(0.2).clamp(0.0, 1.0) * 1.48;
                params.feedback = next.1.unwrap_or(0.35).clamp(0.0, 1.0) * 0.85;
                params.damp = (next.2.unwrap_or(0.0) * 10.0).clamp(0.0, 1.0);
                params.mix = 1.0;
            }
        }
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        match self {
            Self::Reverb(verb) => verb.process(left, right),
            Self::Chorus(chorus) => chorus.process_stereo(left, right),
            Self::Delay(delay, params) => delay.process(*params, left, right),
        }
    }
}

impl BusBank {
    pub(super) fn new(
        kinds: [Option<BusKind>; BUS_COUNT],
        orders: [Option<u8>; BUS_COUNT],
        tone: [Option<BusTone>; BUS_COUNT],
        offsets: [Option<u16>; BUS_COUNT],
        frames: usize,
        sample_hz: f32,
    ) -> Self {
        let frames = frames.max(1);
        let mut processors: [Option<BusProcessor>; BUS_COUNT] = Default::default();
        let mut applied: [Option<BusTone>; BUS_COUNT] = [None; BUS_COUNT];
        for index in 0..BUS_COUNT {
            let (Some(kind), Some(_)) = (kinds[index], orders[index]) else {
                continue;
            };
            let (proc, initial_tone) =
                BusProcessor::new(kind, tone[index].unwrap_or((None, None, None)), sample_hz);
            processors[index] = Some(proc);
            applied[index] = Some(initial_tone);
        }
        Self {
            frames,
            dry: std::array::from_fn(|_| vec![0.0; frames]),
            wet: std::array::from_fn(|_| vec![0.0; frames]),
            processors,
            kinds,
            orders,
            tone,
            offsets,
            applied,
            tune_writes: 0,
        }
    }

    /// 运行期按 CC **热改**三旋钮（⛔ 不重建总线、⛔ 不碰缓冲）。
    /// 判据 A01（ADR-0077 §7.4.9）：运行期推 CC 尾巴可听地变、零重建；
    /// 读数钳到 127（A05：CC=255 ⇒ 归一 1.0，输出全有限）。
    /// 判据 A04（同节）：逐总线按各自基址读 `offset+槽`，`fx1` 基址 0、
    /// `fx2` 基址 4 时只动 CC4 只落到 `fx2` 的 0 号槽，`fx1` 不受影响。
    pub(super) fn tune(&mut self, cc: Option<&dyn Fn(u8) -> u8>) {
        let cc = some_or_return!(cc);
        for index in 0..BUS_COUNT {
            let (Some(proc), Some(offset), Some(applied)) = (
                self.processors[index].as_mut(),
                self.offsets[index],
                self.applied[index],
            ) else {
                continue;
            };
            let read = |slot: u16| {
                let index = u8::try_from(offset.saturating_add(slot)).unwrap_or(127);
                f32::from(cc(index).min(127)) / 127.0
            };
            let next: BusTone = (Some(read(0)), Some(read(1)), Some(read(3) * 0.1));
            let changed = |a: Option<f32>, b: Option<f32>| match (a, b) {
                (Some(a), Some(b)) => (a - b).abs() > 1.0 / 127.0,
                _ => false,
            };
            if !(changed(applied.0, next.0)
                || changed(applied.1, next.1)
                || changed(applied.2, next.2))
            {
                continue;
            }
            proc.update_params(next);
            self.applied[index] = Some(next);
            self.tune_writes = self.tune_writes.saturating_add(1);
        }
    }

    /// 每块清零（不清 ⇒ 上一块尾巴会被再混一遍，判据 SFX-6）。
    pub(super) fn clear(&mut self, len: usize) {
        let len = len.min(self.frames);
        for bus in &mut self.dry {
            bus[..len].fill(0.0);
        }
        for bus in &mut self.wet {
            bus[..len].fill(0.0);
        }
    }

    /// 给一个声部造发送目标；全 0 ⇒ `None`（逐位不变）。
    /// 判据 S-bus-0 / SFX-1（ADR-0077 D5/D7）：`sends` 全 0 时不进总线
    /// 拷贝，输出与无 `<effect>` 逐样本 `to_bits` 全等。
    pub(super) fn send_for<'b>(&'b mut self, sends: [f32; 4], len: usize) -> Option<BusSend<'b>> {
        self.send_for_scaled(sends, len, 1.0)
    }

    /// 同 [`Self::send_for`]，但整体再乘一个 `scale`（立体声腿用：两声道各送一半）。
    pub(super) fn send_for_scaled<'b>(
        &'b mut self,
        sends: [f32; 4],
        len: usize,
        scale: f32,
    ) -> Option<BusSend<'b>> {
        self.send_for_slice(sends, 0, len, scale)
    }

    /// 按块内偏移 `offset..offset+len` 借出发送切片（立体声分块渲染用，避免后续块折回 `[0..len]`）。
    pub(super) fn send_for_slice<'b>(
        &'b mut self,
        sends: [f32; 4],
        offset: usize,
        len: usize,
        scale: f32,
    ) -> Option<BusSend<'b>> {
        let start = offset.min(self.frames);
        let end = offset.saturating_add(len).min(self.frames);
        let scaled: [f32; BUS_COUNT] = std::array::from_fn(|index| sends[index] / 100.0 * scale);
        if scaled.iter().all(|send| *send == 0.0) {
            return None;
        }
        let [d0, d1, d2, d3] = &mut self.dry;
        Some(BusSend {
            targets: [
                &mut d0[start..end],
                &mut d1[start..end],
                &mut d2[start..end],
                &mut d3[start..end],
            ],
            sends: scaled,
        })
    }

    /// 块末：按 `dsp_order` 升序跑器件，湿声加回 `out`（离线/实时共用这一份）。
    /// 判据 SFX-2（ADR-0077）：`send=100` 的脉冲在 note 结束后仍有湿声拖尾。
    pub(super) fn apply(&mut self, out: &mut [f32]) {
        let len = out.len().min(self.frames);
        let mut ordered: [usize; BUS_COUNT] = std::array::from_fn(|index| index);
        ordered.sort_by_key(|index| self.orders[*index]);
        for index in ordered {
            let proc = some_or_continue!(self.processors[index].as_mut());
            let dry = &mut self.dry[index];
            let wet = &mut self.wet[index];
            wet[..len].copy_from_slice(&dry[..len]);
            proc.process(&mut dry[..len], &mut wet[..len]);
            for (frame, out_slot) in out[..len].iter_mut().enumerate() {
                *out_slot += (dry[frame] + wet[frame]) * 0.5;
            }
        }
    }

    /// 立体声腿的落点（`ADR-0077` D6 的修订，判据 SFX-8）：把 **同一份**单声道湿声
    pub(super) fn apply_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        let len = left.len().min(right.len()).min(self.frames);
        let mut ordered: [usize; BUS_COUNT] = std::array::from_fn(|index| index);
        ordered.sort_by_key(|index| self.orders[*index]);
        for index in ordered {
            let proc = some_or_continue!(self.processors[index].as_mut());
            let dry = &mut self.dry[index];
            let wet = &mut self.wet[index];
            wet[..len].copy_from_slice(&dry[..len]);
            proc.process(&mut dry[..len], &mut wet[..len]);
            for frame in 0..len {
                let tail = (dry[frame] + wet[frame]) * 0.5;
                left[frame] += tail;
                right[frame] += tail;
            }
        }
    }
}

#[cfg(test)]
mod sfz_effect_bus_chorus_delay_tests {
    use super::*;
    use crate::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument};
    use yeban_sfz::parser::ParseLimits;

    #[test]
    fn chorus_and_delay_fx_buses_parse_and_render_wet_signal() {
        let sfz = "
<global>
effect1=100
effect2=100
<region>
sample=test.wav
lokey=60
hikey=60
pitch_keycenter=60
<effect>
bus=fx1
type=chorus
<effect>
bus=fx2
type=delay
";
        let inst = SfzInstrument::load(sfz.to_owned(), &ParseLimits::default()).expect("parse sfz");
        let parsed_warnings = inst
            .with_instrument(|p| p.warnings().to_vec())
            .expect("warnings");
        assert!(
            parsed_warnings.is_empty(),
            "chorus/delay on fx1-fx2 should not emit EffectNotProcessed: {parsed_warnings:?}"
        );
        let sample = InMemorySample::sine(440.0, 48_000.0, 512);
        let prepared = PreparedSfz::prepare(&inst, &sample, 48_000.0).expect("prepare");
        assert_eq!(
            prepared.bus_effect(0).map(|b| b.kind()),
            Some(BusKind::Chorus)
        );
        assert_eq!(
            prepared.bus_effect(1).map(|b| b.kind()),
            Some(BusKind::Delay)
        );

        let mut out = vec![0.0_f32; 1024];
        let written = prepared.render_block_into(60, 100, &mut out);
        assert!(written > 0);
        let energy: f32 = out.iter().map(|s| s * s).sum();
        assert!(
            energy > 0.0,
            "rendered audio with chorus+delay buses should be non-silent"
        );
    }

    #[test]
    fn stereo_bus_send_block_larger_than_chunk_matches_chunked_rendering() {
        use crate::sfz_instrument::{STEREO_CHUNK_FRAMES, SfzVoicePool};

        let sfz = "
<global>
effect1=100
<region>
sample=test.wav
lokey=60
hikey=60
pitch_keycenter=60
<effect>
bus=fx1
type=reverb
";
        let inst = SfzInstrument::load(sfz.to_owned(), &ParseLimits::default()).expect("parse sfz");
        let sample = InMemorySample::sine(440.0, 48_000.0, 4096);
        let prepared = PreparedSfz::prepare(&inst, &sample, 48_000.0).expect("prepare");

        let total = STEREO_CHUNK_FRAMES * 16; // 2048 frames

        let render_with_block = |block: usize| -> (Vec<f32>, Vec<f32>) {
            let mut pool = SfzVoicePool::new(48_000.0);
            pool.trigger_note(&prepared, 60, 110, 0, 1.0, None);
            let mut out_l = vec![0.0_f32; total];
            let mut out_r = vec![0.0_f32; total];
            let mut pos = 0usize;
            while pos < total {
                let len = (total - pos).min(block);
                pool.render_into_stereo_with_probes(
                    &prepared,
                    pos as u64,
                    &mut out_l[pos..pos + len],
                    &mut out_r[pos..pos + len],
                    None,
                    None,
                );
                pos += len;
            }
            (out_l, out_r)
        };

        let (chunked_l, chunked_r) = render_with_block(STEREO_CHUNK_FRAMES);
        let (large_l, large_r) = render_with_block(STEREO_CHUNK_FRAMES * 4);

        let max_diff_l = chunked_l
            .iter()
            .zip(large_l.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        let max_diff_r = chunked_r
            .iter()
            .zip(large_r.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_diff_l < 1e-4 && max_diff_r < 1e-4,
            "stereo bus sends for blocks > STEREO_CHUNK_FRAMES must match chunked rendering              (max_diff_l={max_diff_l}, max_diff_r={max_diff_r})"
        );
    }
}
