//! 逐音符 EQ 粒度：只在指定音符区间内对一个峰值频段做增益（P2-1，vocaledit Phase 2 第 6 项）。

use crate::MIN_SAMPLE_RATE;
use crate::math::finite_or_zero;
use crate::shaping::Biquad;
use crate::vocal_refine::RefinedNote;

/// 默认过渡淡入淡出时长（秒）：5 ms，与 P1-1 的过渡淡入淡出同口径，
pub const DEFAULT_FADE_S: f32 = 0.005;
/// 过渡淡入淡出时长上限（秒）：超过此值构造时拒绝。
pub const MAX_FADE_S: f32 = 0.1;

/// 逐音符 EQ 的配置：全部阈值与开关均可配置，默认值钉死。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PerNoteEqConfig {
    /// 区间两端升余弦过渡时长（秒）。默认 `0.005`（5 ms）。
    pub fade_s: f32,
}

impl Default for PerNoteEqConfig {
    fn default() -> Self {
        Self {
            fade_s: DEFAULT_FADE_S,
        }
    }
}

impl PerNoteEqConfig {
    /// 校验配置：非法值直接 panic（调用方错误，大声失败）。
    pub fn validate(&self) {
        assert!(
            self.fade_s.is_finite(),
            "fade_s 必须有限，实得 {}",
            self.fade_s
        );
        assert!(
            self.fade_s >= 0.0 && self.fade_s <= MAX_FADE_S,
            "fade_s 必须在 [0, {MAX_FADE_S}] 秒内，实得 {}",
            self.fade_s
        );
    }
}

/// 一条逐音符 EQ：一个音符区间里的一个峰值频段。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteEqBand {
    /// 目标音符在 `notes` 切片里的下标。
    pub note_index: usize,
    /// 峰值中心频率（Hz），必须在 `(0, sample_rate / 2)` 内。
    pub center_hz: f32,
    /// 增益（dB）。`0.0` 表示本条无操作（构造时跳过，记进收据）。
    pub gain_db: f32,
    /// Q 值（带宽），必须 `> 0`。
    pub q: f32,
}

/// 构造收据：实际建好的 EQ 条目数与跳过的零增益条目数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerNoteEqReceipt {
    /// 实际建好的 EQ 条目数。
    pub applied: usize,
    /// 增益为 `0.0 dB` 而跳过的条目数。
    pub skipped_zero_gain: usize,
}

/// 一条已建好的 EQ：采样点区间＋过渡长度＋滤波器实例。
struct Entry {
    /// 区间起点（采样点，含）。
    start: u64,
    /// 区间终点（采样点，不含）。
    end: u64,
    /// 两端过渡长度（采样点），不超过区间长度的一半。
    fade: usize,
    /// RBJ 峰值 biquad（连续运转，状态不随区间开关复位）。
    filter: Biquad,
}

/// 逐音符 EQ 处理器：构造时建好全部滤波器与区间，`process` 零分配。
pub struct PerNoteEq {
    /// 采样率（Hz）。
    sample_rate: u32,
    /// 已建好的 EQ 条目（按表内顺序串联）。
    entries: Vec<Entry>,
    /// 构造期预分配的活跃条目下标缓存（`process` 零分配）。
    active_indices: Vec<usize>,
    /// 已处理采样数（位置，跨调用连续；`reset` 后归零）。
    position: u64,
    /// 累计处理采样数（覆盖度自检用；`reset` **不**清零 —— 累计口径）。
    processed_samples: u64,
    /// 构造收据。
    receipt: PerNoteEqReceipt,
}

impl PerNoteEq {
    /// 构造：校验采样率、配置与每条 EQ，建好滤波器与区间。
    pub fn new(
        sample_rate: u32,
        notes: &[RefinedNote],
        bands: &[NoteEqBand],
        config: PerNoteEqConfig,
    ) -> Self {
        assert!(
            sample_rate >= MIN_SAMPLE_RATE as u32,
            "sample_rate {sample_rate} is below {}",
            MIN_SAMPLE_RATE as u32
        );
        config.validate();
        let sr_f64 = f64::from(sample_rate);
        let fade_samples = (f64::from(config.fade_s) * sr_f64).round().max(0.0) as usize;
        let mut entries = Vec::new();
        let mut applied = 0usize;
        let mut skipped_zero_gain = 0usize;
        for band in bands {
            assert!(
                band.note_index < notes.len(),
                "note_index {} 越界（notes 只有 {} 条）",
                band.note_index,
                notes.len()
            );
            let note = &notes[band.note_index];
            assert!(
                note.anchored,
                "note_index {} 的音符未锚定 —— 调用方必须先排除未锚定音符",
                band.note_index
            );
            assert!(
                band.center_hz.is_finite()
                    && band.center_hz > 0.0
                    && band.center_hz < sample_rate as f32 / 2.0,
                "center_hz 必须在 (0, {}) 内，实得 {}",
                sample_rate as f32 / 2.0,
                band.center_hz
            );
            assert!(
                band.q.is_finite() && band.q > 0.0,
                "q 必须有限且 > 0，实得 {}",
                band.q
            );
            assert!(
                band.gain_db.is_finite(),
                "gain_db 必须有限，实得 {}",
                band.gain_db
            );
            if band.gain_db == 0.0 {
                skipped_zero_gain += 1;
                continue;
            }
            let start = (note.pre_s * sr_f64).round().max(0.0) as u64;
            let end = (note.off_s * sr_f64).round().max(0.0) as u64;
            assert!(
                end > start,
                "note_index {} 的区间为空（pre_s {} / off_s {}）",
                band.note_index,
                note.pre_s,
                note.off_s
            );
            let len = (end - start) as usize;
            let fade = fade_samples.min(len / 2);
            let mut filter = Biquad::identity();
            filter.peaking(sample_rate as f32, band.center_hz, band.q, band.gain_db);
            entries.push(Entry {
                start,
                end,
                fade,
                filter,
            });
            applied += 1;
        }
        let active_indices = Vec::with_capacity(entries.len());
        Self {
            sample_rate,
            entries,
            active_indices,
            position: 0,
            processed_samples: 0,
            receipt: PerNoteEqReceipt {
                applied,
                skipped_zero_gain,
            },
        }
    }

    /// 处理一程：`input` 与 `output` 取较短长度，返回处理采样数。
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> usize {
        const SUB_BLOCK: usize = 4096;
        let n = input.len().min(output.len());
        if n == 0 {
            return 0;
        }
        if self.entries.is_empty() {
            output[..n].copy_from_slice(&input[..n]);
            self.position += n as u64;
            self.processed_samples += n as u64;
            return n;
        }
        let preroll = u64::from(self.sample_rate);
        let mut offset = 0usize;
        while offset < n {
            let chunk = (n - offset).min(SUB_BLOCK);
            let sub_start = self.position + offset as u64;
            let sub_end = sub_start + chunk as u64;
            self.active_indices.clear();
            for (idx, entry) in self.entries.iter().enumerate() {
                if sub_start < entry.end && sub_end.saturating_add(preroll) > entry.start {
                    self.active_indices.push(idx);
                }
            }
            output[offset..offset + chunk].copy_from_slice(&input[offset..offset + chunk]);
            if !self.active_indices.is_empty() {
                let slice = &mut output[offset..offset + chunk];
                for &idx in &self.active_indices {
                    let entry = &mut self.entries[idx];
                    let active_start = entry.start.saturating_sub(preroll);
                    let active_end = entry.end;
                    if sub_end <= active_start || sub_start >= active_end {
                        continue;
                    }
                    let clamp_local = |abs_pos: u64| -> usize {
                        abs_pos.clamp(sub_start, sub_end).saturating_sub(sub_start) as usize
                    };
                    // 1) 预热区 [active_start, entry.start)：只推进滤波器状态（env == 0），不写回。
                    let pre_lo = clamp_local(active_start);
                    let pre_hi = clamp_local(entry.start);
                    for &sample in &slice[pre_lo..pre_hi] {
                        let _ = entry.filter.process_sample(finite_or_zero(sample));
                    }
                    let len = entry.end.saturating_sub(entry.start);
                    let fade_u64 = entry.fade as u64;
                    let fade_in_end = entry.start.saturating_add(fade_u64);
                    let steady_end = entry.start.saturating_add(len.saturating_sub(fade_u64));

                    // 2) 淡入区 [entry.start, fade_in_end)：升余弦 0 -> 1（Chebyshev 余弦递推，免逐样本 libm::cos）。
                    let fi_lo = clamp_local(entry.start);
                    let fi_hi = clamp_local(fade_in_end);
                    if fi_lo < fi_hi && entry.fade > 0 {
                        let step = std::f64::consts::PI / entry.fade as f64;
                        let two_cos_step = 2.0 * libm::cos(step);
                        let p0 = (sub_start + fi_lo as u64 - entry.start) as f64;
                        let mut c_curr = libm::cos(step * p0);
                        let mut c_next = libm::cos(step * (p0 + 1.0));
                        for sample in &mut slice[fi_lo..fi_hi] {
                            let y = *sample;
                            let wet = entry.filter.process_sample(finite_or_zero(y));
                            let env = (0.5 - 0.5 * c_curr) as f32;
                            *sample = if env == 0.0 {
                                y
                            } else if env == 1.0 {
                                wet
                            } else {
                                y * (1.0 - env) + wet * env
                            };
                            let next = two_cos_step * c_next - c_curr;
                            c_curr = c_next;
                            c_next = next;
                        }
                    }

                    // 3) 稳态区 [fade_in_end, steady_end)：env 恒为 1.0，免逐样本包络计算与范围分支。
                    let st_lo = clamp_local(fade_in_end);
                    let st_hi = clamp_local(steady_end);
                    for sample in &mut slice[st_lo..st_hi] {
                        *sample = entry.filter.process_sample(finite_or_zero(*sample));
                    }

                    // 4) 淡出区 [steady_end, entry.end)：升余弦 1 -> 0（Chebyshev 余弦递推，免逐样本 libm::cos）。
                    let fo_lo = clamp_local(steady_end);
                    let fo_hi = clamp_local(entry.end);
                    if fo_lo < fo_hi && entry.fade > 0 {
                        let step = std::f64::consts::PI / entry.fade as f64;
                        let two_cos_step = 2.0 * libm::cos(step);
                        let p0 = (sub_start + fo_lo as u64 - steady_end) as f64;
                        let mut c_curr = libm::cos(step * p0);
                        let mut c_next = libm::cos(step * (p0 + 1.0));
                        for sample in &mut slice[fo_lo..fo_hi] {
                            let y = *sample;
                            let wet = entry.filter.process_sample(finite_or_zero(y));
                            let env = (0.5 + 0.5 * c_curr) as f32;
                            *sample = if env == 0.0 {
                                y
                            } else if env == 1.0 {
                                wet
                            } else {
                                y * (1.0 - env) + wet * env
                            };
                            let next = two_cos_step * c_next - c_curr;
                            c_curr = c_next;
                            c_next = next;
                        }
                    }
                }
            }
            offset += chunk;
        }
        self.position += n as u64;
        self.processed_samples += n as u64;
        n
    }

    /// 复位：位置归零，全部滤波器状态清零（系数保留）。
    pub fn reset(&mut self) {
        for entry in &mut self.entries {
            entry.filter.clear_state();
        }
        self.position = 0;
    }

    /// 采样率（Hz）。
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 当前位置（已处理采样数，自构造或 `reset` 以来）。
    pub fn position(&self) -> u64 {
        self.position
    }

    /// 累计处理采样数（覆盖度自检用；`reset` 不清零）。
    pub fn processed_samples(&self) -> u64 {
        self.processed_samples
    }

    /// 构造收据（实际建好的条目数／跳过的零增益条目数）。
    pub fn receipt(&self) -> PerNoteEqReceipt {
        self.receipt
    }
}

/// 离线入口：对整段 take 施加逐音符 EQ，返回处理后的全新缓冲与收据。
pub fn apply_per_note_eq(
    source: &[f32],
    sample_rate: u32,
    notes: &[RefinedNote],
    bands: &[NoteEqBand],
    config: PerNoteEqConfig,
) -> (Vec<f32>, PerNoteEqReceipt) {
    let mut processor = PerNoteEq::new(sample_rate, notes, bands, config);
    let mut out = vec![0.0_f32; source.len()];
    let processed = processor.process(source, &mut out);
    debug_assert_eq!(processed, source.len());
    (out, processor.receipt())
}
