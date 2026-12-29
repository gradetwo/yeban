//! 卷积混响**外壳**：把卷积核装配成一台可用的混响（预延迟 ＋ 湿干混合 ＋ IR 增益）。

use crate::convolution::{CONV_BLOCK_FRAMES, CONV_LATENCY, CONV_MAX_IR_FRAMES};
use crate::convolution_stereo::TrueStereoConvolution;
use crate::math::{db_to_gain, sanitise_sample_rate};
use crate::reverb::{REVERB_MAX_PREDELAY_S, predelay_capacity_frames, predelay_frames};

/// 预延迟的上限（秒）。`0.1 s` = `100 ms`，与 Freeverb 共用同一契约值。
pub const MAX_PRE_DELAY_SECONDS: f32 = REVERB_MAX_PREDELAY_S;

/// IR 增益的下限（dB）。`-60 dB` 在听感上已是静音，但仍是正常数（不是 0）。
pub const MIN_IR_GAIN_DB: f32 = -60.0;

/// IR 增益的上限（dB）。`+24 dB` 足够把一条录得很轻的 IR 抬起来。
pub const MAX_IR_GAIN_DB: f32 = 24.0;

/// 湿声微调增益下限（dB）。
pub const MIN_WET_TRIM_DB: f32 = -24.0;

/// 湿声微调增益上限（dB）。
pub const MAX_WET_TRIM_DB: f32 = 24.0;

/// "湿路可闻"的门限（线性）。小于它时 [`ConvolutionReverb::is_active`] 为假。
const WET_EPSILON: f32 = 1e-4;

/// 从未调用 [`ConvolutionReverb::set_sample_rate`] 时用的采样率（Hz）。
const DEFAULT_SAMPLE_RATE: f32 = crate::DEFAULT_SAMPLE_RATE_F32;

/// 卷积混响的三个电平/时间参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConvolutionReverbParams {
    /// 湿路径的预延迟（**秒**），钳到 `0.0 … MAX_PRE_DELAY_SECONDS`。
    pub pre_delay_s: f32,
    /// 干路径电平（**线性**），钳到 `0.0 … 1.0`。
    pub dry: f32,
    /// 湿路径电平（**线性**），钳到 `0.0 … 1.0`。
    pub wet: f32,
    /// 脉冲响应的增益（**dB**），钳到 `MIN_IR_GAIN_DB … MAX_IR_GAIN_DB`。
    pub ir_gain_db: f32,
    /// 湿声输出微调增益（**dB**，`-24..=+24`，缺省 `0 dB`），独立于 `wet` 线性比例。
    pub wet_trim_db: f32,
}

impl Default for ConvolutionReverbParams {
    /// 缺省：无预延迟、干路单位增益、湿路 `0.25`、IR 增益 `0 dB`、湿声微调 `0 dB`。
    fn default() -> Self {
        Self {
            pre_delay_s: 0.0,
            dry: 1.0,
            wet: 0.25,
            ir_gain_db: 0.0,
            wet_trim_db: 0.0,
        }
    }
}

/// 非有限值回落 + 钳制。返回的参数保证全部字段都是有限值且在值域内。
fn sanitise(params: ConvolutionReverbParams) -> ConvolutionReverbParams {
    let fallback = ConvolutionReverbParams::default();
    let finite = |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
    ConvolutionReverbParams {
        pre_delay_s: finite(params.pre_delay_s, fallback.pre_delay_s)
            .clamp(0.0, MAX_PRE_DELAY_SECONDS),
        dry: finite(params.dry, fallback.dry).clamp(0.0, 1.0),
        wet: finite(params.wet, fallback.wet).clamp(0.0, 1.0),
        ir_gain_db: finite(params.ir_gain_db, fallback.ir_gain_db)
            .clamp(MIN_IR_GAIN_DB, MAX_IR_GAIN_DB),
        wet_trim_db: finite(params.wet_trim_db, fallback.wet_trim_db)
            .clamp(MIN_WET_TRIM_DB, MAX_WET_TRIM_DB),
    }
}

/// 真立体声卷积混响：四条通路卷积 ＋ 预延迟 ＋ 湿干混合 ＋ IR 增益。
pub struct ConvolutionReverb {
    /// 四条卷积核（真立体声装配）。
    kernels: TrueStereoConvolution,
    /// 两条声道的定容环形预延迟线：`pre[0]` = `L`、`pre[1]` = `R`。
    pre: [Vec<f32>; 2],
    /// 当前目标预延迟（帧）。`0` = 无延迟（直读刚写入的当前样本）。
    pre_len: usize,
    /// 上一次预延迟（帧），用于 `pre_delay_s` 实时变动时的无爆音交叉淡化。
    prev_pre_len: usize,
    /// 预延迟交叉淡化当前位置（`>= pre_xfade_len` 表示已稳定）。
    pre_xfade_pos: usize,
    /// 预延迟交叉淡化总帧数（约 4 ms，钳在 32..=256 帧）。
    pre_xfade_len: usize,
    /// 环形预延迟线连续写指针（单调循环，变动 `pre_delay_s` 时绝不清零历史）。
    pre_write: usize,
    /// 是否已经处理过至少一帧音频（首次 `process` 前参数直接吸附，之后实时变化平滑过渡）。
    has_processed: bool,
    /// 连续写入预延迟线的全零帧计数（达到环形缓冲容量且 `kernels.is_idle_silent()` 时允许整块跳过）。
    pre_silent_frames: usize,
    /// 采样率（Hz），用于"秒 → 帧"与平滑系数换算。
    sample_rate: f32,
    /// 当前参数（已净化）。
    params: ConvolutionReverbParams,
    /// `params.ir_gain_db + params.wet_trim_db` 折算出的线性增益。
    ir_gain: f32,
    /// 干路平滑当前值（实时变化 5 ms 一阶平滑，防拉链声）。
    dry_cur: f32,
    /// 湿路总增益平滑当前值（`wet * ir_gain`，实时变化 5 ms 一阶平滑）。
    wet_gain_cur: f32,
    /// 干/湿增益一阶平滑系数 `exp(-1 / (0.005 * fs))`。
    gain_smooth_alpha: f32,
    /// 卷积的湿输入 scratch（交错立体声，`2 · CONV_BLOCK_FRAMES` 个 `f32`）。
    wet_scratch: [f32; 2 * CONV_BLOCK_FRAMES],
    /// 干路输出累计能量平方和（REQ-12 实测湿/干能量比，零分配）。
    dry_energy_sum: f64,
    /// 湿路输出累计能量平方和（REQ-12 实测湿/干能量比，零分配）。
    wet_energy_sum: f64,
    /// 累计参与能量计量的样本数（立体声 L+R 样本计数，用于计算干/湿 RMS dBFS）。
    energy_samples: u64,
}

impl ConvolutionReverb {
    /// 构造一个**未配置**的实例（直通）。不分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            kernels: TrueStereoConvolution::new(),
            pre: [Vec::new(), Vec::new()],
            pre_len: 0,
            prev_pre_len: 0,
            pre_xfade_pos: 192,
            pre_xfade_len: 192,
            pre_write: 0,
            has_processed: false,
            pre_silent_frames: usize::MAX,
            sample_rate: DEFAULT_SAMPLE_RATE,
            params: ConvolutionReverbParams {
                pre_delay_s: 0.0,
                dry: 1.0,
                wet: 0.25,
                ir_gain_db: 0.0,
                wet_trim_db: 0.0,
            },
            ir_gain: 1.0,
            dry_cur: 1.0,
            wet_gain_cur: 0.25,
            gain_smooth_alpha: 0.0,
            wet_scratch: [0.0; 2 * CONV_BLOCK_FRAMES],
            dry_energy_sum: 0.0,
            wet_energy_sum: 0.0,
            energy_samples: 0,
        }
    }

    /// 设定采样率（Hz）。**这是分配入口之一**（建两条预延迟线），必须在音频回调
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sanitise_sample_rate(sample_rate);
        self.retune_pre_delay();
    }

    /// 设定四条脉冲响应：`h_ll` / `h_lr` / `h_rl` / `h_rr`。
    pub fn set_impulse_response(
        &mut self,
        h_ll: &[f32],
        h_lr: &[f32],
        h_rl: &[f32],
        h_rr: &[f32],
    ) -> usize {
        self.retune_pre_delay();
        self.kernels.set_impulse_response(h_ll, h_lr, h_rl, h_rr)
    }

    /// 设定普通立体声的两条脉冲响应：`h_l`（`L → L`）与 `h_r`（`R → R`）。
    pub fn set_stereo_impulse_response(&mut self, h_l: &[f32], h_r: &[f32]) -> usize {
        self.retune_pre_delay();
        let frames = h_l.len().min(CONV_MAX_IR_FRAMES);
        if h_l.len() != h_r.len() || frames == 0 {
            return self.kernels.set_impulse_response(&[], &[], &[], &[]);
        }
        self.kernels
            .set_stereo_impulse_response(&h_l[..frames], &h_r[..frames])
    }

    /// 设定一条单声道脉冲响应，喂给**两个输出声道**（`h_LL = h_RR = ir`，两条交叉
    pub fn set_mono_impulse_response(&mut self, ir: &[f32]) -> usize {
        self.retune_pre_delay();
        let frames = ir.len().min(CONV_MAX_IR_FRAMES);
        if frames == 0 {
            return self.kernels.set_impulse_response(&[], &[], &[], &[]);
        }
        self.kernels.set_mono_impulse_response(&ir[..frames])
    }

    /// 设定参数（**零分配**，未变化时直接返回，仅重算受影响字段）。
    pub fn set_params(&mut self, params: ConvolutionReverbParams) {
        let next = sanitise(params);
        if next == self.params {
            return;
        }
        let prev = self.params;
        self.params = next;
        if next.ir_gain_db != prev.ir_gain_db || next.wet_trim_db != prev.wet_trim_db {
            self.ir_gain = db_to_gain(next.ir_gain_db + next.wet_trim_db);
        }
        if !self.has_processed {
            self.dry_cur = next.dry;
            self.wet_gain_cur = next.wet * self.ir_gain;
        }
        if next.pre_delay_s != prev.pre_delay_s {
            self.retune_pre_delay();
        }
    }

    /// 当前参数（已净化）。
    #[must_use]
    pub const fn params(&self) -> ConvolutionReverbParams {
        self.params
    }

    /// `ir_gain_db` 折算出的线性增益。
    #[must_use]
    pub const fn ir_gain(&self) -> f32 {
        self.ir_gain
    }

    /// 是否已配置：四条 IR 曾按等长非空被接受，且预延迟线已建好。
    #[must_use]
    pub fn is_configured(&self) -> bool {
        self.kernels.is_configured() && !self.pre[0].is_empty()
    }

    /// 接受的 IR 帧数（四条相同；`0` = 未配置）。
    #[must_use]
    pub const fn ir_frames(&self) -> usize {
        self.kernels.ir_frames()
    }

    /// 当前实际预延迟（帧）。单位：帧。
    #[must_use]
    pub const fn pre_delay_frames(&self) -> usize {
        self.pre_len
    }

    /// 本器件引入的**处理延迟**（帧），恒为 [`CONV_LATENCY`] = `0` [ARCH-PDC-001]。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        CONV_LATENCY
    }

    /// 湿信号是否可闻（已配置且 `wet > WET_EPSILON`）。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.is_configured() && self.params.wet > WET_EPSILON
    }

    /// 清空四条卷积核的历史（频域延迟线 ＋ 重叠相加尾）与两条预延迟线。
    pub fn reset(&mut self) {
        self.kernels.reset();
        for line in &mut self.pre {
            line.fill(0.0);
        }
        self.pre_write = 0;
        self.prev_pre_len = self.pre_len;
        self.pre_xfade_pos = self.pre_xfade_len;
        self.has_processed = false;
        self.pre_silent_frames = usize::MAX;
        self.dry_cur = self.params.dry;
        self.wet_gain_cur = self.params.wet * self.ir_gain;
        self.dry_energy_sum = 0.0;
        self.wet_energy_sum = 0.0;
        self.energy_samples = 0;
    }

    /// 累计干路输出能量平方和（REQ-12）。
    #[must_use]
    pub const fn dry_energy_sum(&self) -> f64 {
        self.dry_energy_sum
    }

    /// 累计湿路输出能量平方和（REQ-12）。
    #[must_use]
    pub const fn wet_energy_sum(&self) -> f64 {
        self.wet_energy_sum
    }

    /// 实测干路输出 RMS（dBFS，REQ-12）；无能量时返回 `None`。
    #[must_use]
    pub fn dry_rms_db(&self) -> Option<f64> {
        if self.energy_samples > 0 && self.dry_energy_sum > 1.0e-18 {
            Some(10.0 * libm::log10(self.dry_energy_sum / self.energy_samples as f64))
        } else {
            None
        }
    }

    /// 实测湿路输出 RMS（dBFS，REQ-12；纯湿 Aux 混响总线也可观测）；无能量时返回 `None`。
    #[must_use]
    pub fn wet_rms_db(&self) -> Option<f64> {
        if self.energy_samples > 0 && self.wet_energy_sum > 1.0e-18 {
            Some(10.0 * libm::log10(self.wet_energy_sum / self.energy_samples as f64))
        } else {
            None
        }
    }

    /// 实测湿/干能量比（dB，REQ-12）；干或湿能量几乎为零时返回 `None`。
    #[must_use]
    pub fn measured_wet_dry_ratio_db(&self) -> Option<f64> {
        if self.dry_energy_sum > 1.0e-18 && self.wet_energy_sum > 1.0e-18 {
            Some(10.0 * libm::log10(self.wet_energy_sum / self.dry_energy_sum))
        } else {
            None
        }
    }

    /// 原地处理一个**交错立体声**块（`[L, R, L, R, …]`），返回处理的**帧**数。
    pub fn process(&mut self, block: &mut [f32]) -> usize {
        let frames = block.len() / 2;
        if frames == 0 {
            return 0;
        }
        if !self.is_configured() {
            return frames;
        }
        let mut done = 0;
        while done < frames {
            let chunk_frames = (frames - done).min(CONV_BLOCK_FRAMES);
            let chunk = &mut block[2 * done..2 * (done + chunk_frames)];
            self.process_chunk(chunk, chunk_frames);
            done += chunk_frames;
        }
        frames
    }

    /// 处理一个**至多** [`CONV_BLOCK_FRAMES`] 帧的子块（`chunk.len() == 2 · frames`）。
    fn process_chunk(&mut self, chunk: &mut [f32], frames: usize) {
        self.has_processed = true;
        let capacity = self.pre[0].len();
        let all_zero = chunk[..2 * frames].iter().all(|&s| s.to_bits() == 0);
        if all_zero
            && self.kernels.is_idle_silent()
            && self.pre_silent_frames >= capacity
            && self.pre_xfade_pos >= self.pre_xfade_len
        {
            self.pre_write = (self.pre_write + frames) % capacity;
            return;
        }
        if all_zero {
            self.pre_silent_frames = self.pre_silent_frames.saturating_add(frames);
        } else {
            self.pre_silent_frames = 0;
        }
        let samples = 2 * frames;
        for sample in &mut chunk[..samples] {
            *sample = crate::math::finite_or_zero(*sample);
        }

        // 始终向定容环形缓冲写入当前输入，读取偏移为 pre_len（变动时与 prev_pre_len 平滑交叉淡化），
        // 彻底避免 pre_delay_s 自动化时清空历史导致的湿声静音或爆音。
        let [pre_l, pre_r] = &mut self.pre;
        let mut w_idx = self.pre_write;
        let cur_delay = self.pre_len.min(capacity.saturating_sub(1));
        if self.pre_xfade_pos >= self.pre_xfade_len {
            for i in 0..frames {
                pre_l[w_idx] = chunk[2 * i];
                pre_r[w_idx] = chunk[2 * i + 1];
                let r_idx = if w_idx >= cur_delay {
                    w_idx - cur_delay
                } else {
                    w_idx + capacity - cur_delay
                };
                self.wet_scratch[2 * i] = pre_l[r_idx];
                self.wet_scratch[2 * i + 1] = pre_r[r_idx];
                w_idx += 1;
                if w_idx >= capacity {
                    w_idx = 0;
                }
            }
        } else {
            let old_delay = self.prev_pre_len.min(capacity.saturating_sub(1));
            let xlen = self.pre_xfade_len.max(1);
            let inv_xlen = 1.0 / (xlen as f32);
            let mut xpos = self.pre_xfade_pos;
            for i in 0..frames {
                pre_l[w_idx] = chunk[2 * i];
                pre_r[w_idx] = chunk[2 * i + 1];
                let r_new = if w_idx >= cur_delay {
                    w_idx - cur_delay
                } else {
                    w_idx + capacity - cur_delay
                };
                let (wl, wr) = if xpos < xlen {
                    let r_old = if w_idx >= old_delay {
                        w_idx - old_delay
                    } else {
                        w_idx + capacity - old_delay
                    };
                    xpos += 1;
                    let t = (xpos as f32) * inv_xlen;
                    let w = 0.5 - 0.5 * libm::cosf(t * core::f32::consts::PI);
                    let w_old = 1.0 - w;
                    (
                        pre_l[r_old] * w_old + pre_l[r_new] * w,
                        pre_r[r_old] * w_old + pre_r[r_new] * w,
                    )
                } else {
                    (pre_l[r_new], pre_r[r_new])
                };
                self.wet_scratch[2 * i] = wl;
                self.wet_scratch[2 * i + 1] = wr;
                w_idx += 1;
                if w_idx >= capacity {
                    w_idx = 0;
                }
            }
            self.pre_xfade_pos = xpos;
        }
        self.pre_write = w_idx;

        self.kernels.process(&mut self.wet_scratch[..samples]);

        let dry_target = self.params.dry;
        let wet_target = self.params.wet * self.ir_gain;
        let one_minus_a = 1.0 - self.gain_smooth_alpha;
        let settled = (self.dry_cur - dry_target).abs() <= 1e-6
            && (self.wet_gain_cur - wet_target).abs() <= 1e-6;
        if settled {
            self.dry_cur = dry_target;
            self.wet_gain_cur = wet_target;
            for (dst, &w) in chunk[..samples]
                .iter_mut()
                .zip(self.wet_scratch[..samples].iter())
            {
                let dry_out = *dst * dry_target;
                let wet_out = w * wet_target;
                let d64 = f64::from(dry_out);
                let w64 = f64::from(wet_out);
                self.dry_energy_sum += d64 * d64;
                self.wet_energy_sum += w64 * w64;
                *dst = dry_out + wet_out;
            }
        } else {
            let mut dry = self.dry_cur;
            let mut wet = self.wet_gain_cur;
            for i in 0..frames {
                dry += one_minus_a * (dry_target - dry);
                wet += one_minus_a * (wet_target - wet);
                for ch in 0..2 {
                    let idx = 2 * i + ch;
                    let dry_out = chunk[idx] * dry;
                    let wet_out = self.wet_scratch[idx] * wet;
                    let d64 = f64::from(dry_out);
                    let w64 = f64::from(wet_out);
                    self.dry_energy_sum += d64 * d64;
                    self.wet_energy_sum += w64 * w64;
                    chunk[idx] = dry_out + wet_out;
                }
            }
            if (dry - dry_target).abs() <= 1e-6 {
                dry = dry_target;
            }
            if (wet - wet_target).abs() <= 1e-6 {
                wet = wet_target;
            }
            self.dry_cur = dry;
            self.wet_gain_cur = wet;
        }
        self.energy_samples = self.energy_samples.saturating_add(samples as u64);
    }

    /// 原地处理一个**单声道**块（零分配，复用 `pre[0]` 与单核卷积快路径），返回处理的帧数。
    pub fn process_mono(&mut self, block: &mut [f32]) -> usize {
        let frames = block.len();
        if frames == 0 {
            return 0;
        }
        if !self.is_configured() {
            return frames;
        }
        let mut done = 0;
        while done < frames {
            let chunk_frames = (frames - done).min(CONV_BLOCK_FRAMES);
            let chunk = &mut block[done..done + chunk_frames];
            self.process_mono_chunk(chunk, chunk_frames);
            done += chunk_frames;
        }
        frames
    }

    /// 处理一个**至多** [`CONV_BLOCK_FRAMES`] 帧的单声道子块。
    fn process_mono_chunk(&mut self, chunk: &mut [f32], frames: usize) {
        self.has_processed = true;
        let capacity = self.pre[0].len();
        let all_zero = chunk[..frames].iter().all(|&s| s.to_bits() == 0);
        if all_zero
            && self.kernels.is_idle_silent()
            && self.pre_silent_frames >= capacity
            && self.pre_xfade_pos >= self.pre_xfade_len
        {
            self.pre_write = (self.pre_write + frames) % capacity;
            return;
        }
        if all_zero {
            self.pre_silent_frames = self.pre_silent_frames.saturating_add(frames);
        } else {
            self.pre_silent_frames = 0;
        }
        for sample in &mut chunk[..frames] {
            *sample = crate::math::finite_or_zero(*sample);
        }

        let pre_l = &mut self.pre[0];
        let mut w_idx = self.pre_write;
        let cur_delay = self.pre_len.min(capacity.saturating_sub(1));
        if self.pre_xfade_pos >= self.pre_xfade_len {
            for i in 0..frames {
                pre_l[w_idx] = chunk[i];
                let r_idx = if w_idx >= cur_delay {
                    w_idx - cur_delay
                } else {
                    w_idx + capacity - cur_delay
                };
                self.wet_scratch[i] = pre_l[r_idx];
                w_idx += 1;
                if w_idx >= capacity {
                    w_idx = 0;
                }
            }
        } else {
            let old_delay = self.prev_pre_len.min(capacity.saturating_sub(1));
            let xlen = self.pre_xfade_len.max(1);
            let inv_xlen = 1.0 / (xlen as f32);
            let mut xpos = self.pre_xfade_pos;
            for i in 0..frames {
                pre_l[w_idx] = chunk[i];
                let r_new = if w_idx >= cur_delay {
                    w_idx - cur_delay
                } else {
                    w_idx + capacity - cur_delay
                };
                let wl = if xpos < xlen {
                    let r_old = if w_idx >= old_delay {
                        w_idx - old_delay
                    } else {
                        w_idx + capacity - old_delay
                    };
                    xpos += 1;
                    let t = (xpos as f32) * inv_xlen;
                    let w = 0.5 - 0.5 * libm::cosf(t * core::f32::consts::PI);
                    pre_l[r_old] * (1.0 - w) + pre_l[r_new] * w
                } else {
                    pre_l[r_new]
                };
                self.wet_scratch[i] = wl;
                w_idx += 1;
                if w_idx >= capacity {
                    w_idx = 0;
                }
            }
            self.pre_xfade_pos = xpos;
        }
        self.pre_write = w_idx;

        self.kernels.process_mono(&mut self.wet_scratch[..frames]);

        let dry_target = self.params.dry;
        let wet_target = self.params.wet * self.ir_gain;
        let one_minus_a = 1.0 - self.gain_smooth_alpha;
        let settled = (self.dry_cur - dry_target).abs() <= 1e-6
            && (self.wet_gain_cur - wet_target).abs() <= 1e-6;
        if settled {
            self.dry_cur = dry_target;
            self.wet_gain_cur = wet_target;
            for (dst, &w) in chunk[..frames]
                .iter_mut()
                .zip(self.wet_scratch[..frames].iter())
            {
                let dry_out = *dst * dry_target;
                let wet_out = w * wet_target;
                let d64 = f64::from(dry_out);
                let w64 = f64::from(wet_out);
                self.dry_energy_sum += d64 * d64;
                self.wet_energy_sum += w64 * w64;
                *dst = dry_out + wet_out;
            }
        } else {
            let mut dry = self.dry_cur;
            let mut wet = self.wet_gain_cur;
            for i in 0..frames {
                dry += one_minus_a * (dry_target - dry);
                wet += one_minus_a * (wet_target - wet);
                let dry_out = chunk[i] * dry;
                let wet_out = self.wet_scratch[i] * wet;
                let d64 = f64::from(dry_out);
                let w64 = f64::from(wet_out);
                self.dry_energy_sum += d64 * d64;
                self.wet_energy_sum += w64 * w64;
                chunk[i] = dry_out + wet_out;
            }
            if (dry - dry_target).abs() <= 1e-6 {
                dry = dry_target;
            }
            if (wet - wet_target).abs() <= 1e-6 {
                wet = wet_target;
            }
            self.dry_cur = dry;
            self.wet_gain_cur = wet;
        }
        self.energy_samples = self.energy_samples.saturating_add(frames as u64);
    }

    /// 按当前参数保证两条预延迟线已就绪，并处理**长度变更**（不清空环形历史）。
    fn retune_pre_delay(&mut self) {
        // 容量只随采样率走（与 Freeverb 共用 predelay_capacity_frames）：
        // 仅首次初始化或采样率变更时重新分配，set_params 同采样率下零分配，
        // process 热路径从不触碰容量。192 kHz → 19_201 帧，装得下 0.1 s。
        let capacity = predelay_capacity_frames(self.sample_rate) + 1;
        self.pre_xfade_len = (self.sample_rate * 0.004).round().clamp(32.0, 256.0) as usize;
        self.gain_smooth_alpha = libm::expf(-1.0 / (0.005 * self.sample_rate));
        if self.pre[0].len() != capacity {
            self.pre = [vec![0.0; capacity], vec![0.0; capacity]];
            self.pre_write = 0;
            self.pre_silent_frames = usize::MAX;
            self.has_processed = false;
            self.dry_cur = self.params.dry;
            self.wet_gain_cur = self.params.wet * self.ir_gain;
        }
        let wanted = predelay_frames(self.params.pre_delay_s, self.sample_rate);
        if wanted != self.pre_len {
            if self.has_processed {
                self.prev_pre_len = self.pre_len;
                self.pre_len = wanted;
                self.pre_xfade_pos = 0;
            } else {
                self.pre_len = wanted;
                self.prev_pre_len = wanted;
                self.pre_xfade_pos = self.pre_xfade_len;
            }
        } else if !self.has_processed {
            self.prev_pre_len = wanted;
            self.pre_xfade_pos = self.pre_xfade_len;
        }
    }
}

impl Default for ConvolutionReverb {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for ConvolutionReverb {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ConvolutionReverb")
            .field("configured", &self.is_configured())
            .field("ir_frames", &self.ir_frames())
            .field("pre_delay_frames", &self.pre_len)
            .field("sample_rate", &self.sample_rate)
            .field("params", &self.params)
            .field("ir_gain", &self.ir_gain)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T-FIX-2017036 (ruling 4293): pre-delay = 0.1 s must realise the full
    /// 0.1 s at every sample rate, including 192 kHz (19_200 frames), not
    /// silently cap at the old 9_600-frame buffer.
    #[test]
    fn pre_delay_full_tenth_second_at_192k_96k_48k() {
        for (sample_rate, expected_frames) in [
            (192_000.0_f32, 19_200_usize),
            (96_000.0, 9_600),
            (48_000.0, 4_800),
        ] {
            let mut reverb = ConvolutionReverb::new();
            reverb.set_sample_rate(sample_rate);
            reverb.set_params(ConvolutionReverbParams {
                pre_delay_s: MAX_PRE_DELAY_SECONDS,
                ..ConvolutionReverbParams::default()
            });
            assert_eq!(
                reverb.pre_delay_frames(),
                expected_frames,
                "pre-delay frames at {sample_rate} Hz"
            );
            assert!(
                reverb.pre[0].len() >= expected_frames && reverb.pre[1].len() >= expected_frames,
                "pre-delay buffer too small at {sample_rate} Hz: {}",
                reverb.pre[0].len()
            );
        }
    }

    /// Audio-level proof at 192 kHz: a unit impulse through a delta IR with
    /// dry = 0 must first appear exactly 19_200 frames later.
    #[test]
    fn pre_delay_impulse_onset_at_192k_is_19200_frames() {
        let mut reverb = ConvolutionReverb::new();
        reverb.set_sample_rate(192_000.0);
        reverb.set_mono_impulse_response(&[1.0]);
        reverb.set_params(ConvolutionReverbParams {
            pre_delay_s: MAX_PRE_DELAY_SECONDS,
            dry: 0.0,
            wet: 1.0,
            ir_gain_db: 0.0,
            ..Default::default()
        });
        assert!(reverb.is_configured());
        let frames = 19_200 + 64;
        let mut block = vec![0.0_f32; frames * 2];
        block[0] = 1.0;
        reverb.process(&mut block);
        let onset = (0..frames).find(|&i| block[2 * i].abs() > 0.5);
        assert_eq!(onset, Some(19_200), "wet impulse onset frame at 192 kHz");
    }

    /// Regression test: live pre_delay_s automation (updated every 256 frames)
    /// must preserve the wet reverb signal continuously without wiping the delay
    /// buffer to silence or introducing step clicks.
    #[test]
    fn convolution_reverb_live_predelay_sweep_preserves_wet_tail_without_clicks() {
        let sr = 48_000.0;
        let mut reverb = ConvolutionReverb::new();
        reverb.set_sample_rate(sr);
        let ir_len = 2048usize;
        let ir: Vec<f32> = (0..ir_len)
            .map(|i| libm::expf(-(i as f32) / 400.0) * 0.15)
            .collect();
        reverb.set_mono_impulse_response(&ir);
        reverb.set_params(ConvolutionReverbParams {
            pre_delay_s: 0.010,
            dry: 0.0,
            wet: 1.0,
            ir_gain_db: 0.0,
            wet_trim_db: 0.0,
        });

        let total_frames = 24_000usize;
        let block_frames = 256usize;
        let mut out = Vec::with_capacity(total_frames * 2);
        let mut frame = 0usize;
        while frame < total_frames {
            let n = (total_frames - frame).min(block_frames);
            let frac = frame as f32 / total_frames as f32;
            reverb.set_params(ConvolutionReverbParams {
                pre_delay_s: 0.010 + 0.035 * frac,
                dry: 0.0,
                wet: 1.0,
                ir_gain_db: 0.0,
                wet_trim_db: 0.0,
            });
            let mut blk = vec![0.0f32; n * 2];
            for i in 0..n {
                let s =
                    libm::sinf(core::f32::consts::TAU * 220.0 * ((frame + i) as f32) / sr) * 0.3;
                blk[2 * i] = s;
                blk[2 * i + 1] = s;
            }
            reverb.process(&mut blk);
            out.extend_from_slice(&blk);
            frame += n;
        }

        // After initial 15 ms pre-delay + IR buildup, wet RMS must be strongly non-zero.
        let tail = &out[4096 * 2..];
        let rms = (tail
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum::<f64>()
            / tail.len() as f64)
            .sqrt();
        assert!(
            rms > 0.05,
            "live pre_delay_s sweep must preserve wet reverb signal, got RMS={rms:.6}"
        );
        // Check second-difference continuity across the entire swept wet output.
        let mut max_d2 = 0.0f32;
        for i in 1..(total_frames - 1) {
            let d2 = (out[2 * (i + 1)] - 2.0 * out[2 * i] + out[2 * (i - 1)]).abs();
            if d2 > max_d2 {
                max_d2 = d2;
            }
        }
        assert!(
            max_d2 < 0.05,
            "live pre_delay_s sweep must remain click-free, got max_d2={max_d2:.4}"
        );
    }

    #[test]
    fn process_mono_matches_stereo_upmix_downmix() {
        let mut mono_rev = ConvolutionReverb::new();
        let mut stereo_rev = ConvolutionReverb::new();
        mono_rev.set_sample_rate(48_000.0);
        stereo_rev.set_sample_rate(48_000.0);
        let ir: Vec<f32> = (0..512)
            .map(|i| libm::expf(-(i as f32) / 96.0) * if i % 2 == 0 { 0.4 } else { -0.25 })
            .collect();
        mono_rev.set_mono_impulse_response(&ir);
        stereo_rev.set_mono_impulse_response(&ir);
        let params = ConvolutionReverbParams {
            pre_delay_s: 0.012,
            dry: 0.7,
            wet: 0.5,
            ir_gain_db: -3.0,
            wet_trim_db: 1.5,
        };
        mono_rev.set_params(params);
        stereo_rev.set_params(params);

        let frames = 1024;
        let mut mono_buf: Vec<f32> = (0..frames)
            .map(|i| libm::sinf(i as f32 * 0.08) * 0.5)
            .collect();
        let mut stereo_buf = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            stereo_buf[2 * i] = mono_buf[i];
            stereo_buf[2 * i + 1] = mono_buf[i];
        }
        mono_rev.process_mono(&mut mono_buf);
        stereo_rev.process(&mut stereo_buf);

        for i in 0..frames {
            let downmix = (stereo_buf[2 * i] + stereo_buf[2 * i + 1]) * 0.5;
            assert!(
                (mono_buf[i] - downmix).abs() < 1e-5,
                "frame {i}: mono={} downmix={downmix}",
                mono_buf[i]
            );
        }
    }
}
