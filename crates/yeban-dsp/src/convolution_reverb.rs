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
    /// 两条声道的预延迟线：`pre[0]` = `L`、`pre[1]` = `R`。
    pre: [Vec<f32>; 2],
    /// 实际预延迟（帧）。`0` = 不延迟（此时不读延迟线）。
    pre_len: usize,
    /// 预延迟线的写/读头。
    pre_index: usize,
    /// 连续写入预延迟线的全零帧计数（达到 `pre_len` 且 `kernels.is_idle_silent()` 时允许整块跳过）。
    pre_silent_frames: usize,
    /// 采样率（Hz），只用于"秒 → 帧"换算。
    sample_rate: f32,
    /// 当前参数（已净化）。
    params: ConvolutionReverbParams,
    /// `params.ir_gain_db` 折算出的线性增益。
    ir_gain: f32,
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
            pre_index: 0,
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
        self.pre_index = 0;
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
        let all_zero = chunk[..2 * frames].iter().all(|&s| s.to_bits() == 0);
        if all_zero
            && self.kernels.is_idle_silent()
            && (self.pre_len == 0 || self.pre_silent_frames >= self.pre_len)
        {
            if self.pre_len == 0 {
                self.pre[0][0] = 0.0;
                self.pre[1][0] = 0.0;
                self.pre_index = 0;
            } else {
                self.pre_index = (self.pre_index + frames) % self.pre_len;
            }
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
        let wet = self.params.wet;
        let dry = self.params.dry;
        let gain = self.ir_gain;

        if self.pre_len == 0 {
            self.wet_scratch[..samples].copy_from_slice(&chunk[..samples]);
            self.pre[0][0] = chunk[samples - 2];
            self.pre[1][0] = chunk[samples - 1];
            self.pre_index = 0;
        } else {
            let modulus = self.pre_len;
            let [pre_l_buf, pre_r_buf] = &mut self.pre;
            let pre_l = &mut pre_l_buf[..modulus];
            let pre_r = &mut pre_r_buf[..modulus];
            let mut idx = self.pre_index;
            for i in 0..frames {
                let left = chunk[2 * i];
                let right = chunk[2 * i + 1];
                let wet_left = pre_l[idx];
                let wet_right = pre_r[idx];
                pre_l[idx] = left;
                pre_r[idx] = right;
                idx += 1;
                if idx >= modulus {
                    idx = 0;
                }
                self.wet_scratch[2 * i] = wet_left;
                self.wet_scratch[2 * i + 1] = wet_right;
            }
            self.pre_index = idx;
        }

        self.kernels.process(&mut self.wet_scratch[..samples]);

        for (dst, &w) in chunk[..samples]
            .iter_mut()
            .zip(self.wet_scratch[..samples].iter())
        {
            let dry_out = *dst * dry;
            let wet_out = w * gain * wet;
            let d64 = f64::from(dry_out);
            let w64 = f64::from(wet_out);
            self.dry_energy_sum += d64 * d64;
            self.wet_energy_sum += w64 * w64;
            *dst = dry_out + wet_out;
        }
        self.energy_samples = self.energy_samples.saturating_add(samples as u64);
    }

    /// 按当前参数保证两条预延迟线已就绪，并处理**长度变更**。
    fn retune_pre_delay(&mut self) {
        // 容量只随采样率走（与 Freeverb 共用 predelay_capacity_frames）：
        // 仅首次初始化或采样率变更时重新分配，set_params 同采样率下零分配，
        // process 热路径从不触碰容量。192 kHz → 19_201 帧，装得下 0.1 s。
        let capacity = predelay_capacity_frames(self.sample_rate);
        if self.pre[0].len() != capacity {
            self.pre = [vec![0.0; capacity], vec![0.0; capacity]];
            self.pre_index = 0;
        }
        let wanted = predelay_frames(self.params.pre_delay_s, self.sample_rate);
        if wanted != self.pre_len {
            for line in &mut self.pre {
                line.fill(0.0);
            }
            self.pre_index = 0;
            self.pre_len = wanted;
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
}
