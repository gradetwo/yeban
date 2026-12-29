//! 真立体声（四通路）卷积混响 —— [`Convolution`] 的上下层装配。[ARCH-RT-001] [ARCH-PDC-001]

use crate::convolution::{CONV_BLOCK_FRAMES, CONV_LATENCY, CONV_MAX_IR_FRAMES, Convolution};

/// 通路的条数：`2` 个输入声道 × `2` 个输出声道。单位：**条**。
pub const TRUE_STEREO_PATHS: usize = 4;

/// 真立体声卷积：四条 [`Convolution`] 按 2×2 矩阵装配。
pub struct TrueStereoConvolution {
    /// `kernels[输入声道][输出声道]`。见类型注释。
    kernels: [[Convolution; 2]; 2],
    /// 两条**输入**声道的定长 scratch：`in_scratch[声道]`，声道 `0` = `L`、`1` = `R`。
    in_scratch: [[f32; CONV_BLOCK_FRAMES]; 2],
    /// 四条通路的**输出** scratch，布局与 [`Self::kernels`] 相同：
    out_scratch: [[[f32; CONV_BLOCK_FRAMES]; 2]; 2],
    /// 接受的 IR 帧数（四条相同）；`0` = 未配置。
    ir_frames: usize,
    /// 是否已配置（四个切片等长且非空）。
    configured: bool,
    /// 是否经单声道 IR 配置（`h_ll == h_rr` 且交叉通路为零），单声道处理只需跑 1 条核。
    mono_ir: bool,
}

impl TrueStereoConvolution {
    /// 构造一个**未配置**的实例（直通）。不分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            kernels: [
                [Convolution::new(), Convolution::new()],
                [Convolution::new(), Convolution::new()],
            ],
            in_scratch: [[0.0; CONV_BLOCK_FRAMES]; 2],
            out_scratch: [[[0.0; CONV_BLOCK_FRAMES]; 2]; 2],
            ir_frames: 0,
            configured: false,
            mono_ir: false,
        }
    }

    /// 一次配置四条脉冲响应：`h_ll` / `h_lr` / `h_rl` / `h_rr`。
    pub fn set_impulse_response(
        &mut self,
        h_ll: &[f32],
        h_lr: &[f32],
        h_rl: &[f32],
        h_rr: &[f32],
    ) -> usize {
        if h_ll.len() != h_lr.len() || h_ll.len() != h_rl.len() || h_ll.len() != h_rr.len() {
            self.reject();
            return 0;
        }
        let frames = h_ll.len().min(CONV_MAX_IR_FRAMES);
        if frames == 0 {
            self.reject();
            return 0;
        }

        let accepted_ll = self.kernels[0][0].set_impulse_response(&h_ll[..frames]);
        let accepted_lr = self.kernels[0][1].set_impulse_response(&h_lr[..frames]);
        let accepted_rl = self.kernels[1][0].set_impulse_response(&h_rl[..frames]);
        let accepted_rr = self.kernels[1][1].set_impulse_response(&h_rr[..frames]);
        if accepted_ll != frames
            || accepted_lr != frames
            || accepted_rl != frames
            || accepted_rr != frames
        {
            self.reject();
            return 0;
        }

        self.ir_frames = frames;
        self.configured = true;
        self.mono_ir = false;
        frames
    }

    /// 普通立体声快速配置（`h_lr` 与 `h_rl` 恒为零，免分配临时静音切片与零谱缓冲）。
    pub(crate) fn set_stereo_impulse_response(&mut self, h_l: &[f32], h_r: &[f32]) -> usize {
        if h_l.len() != h_r.len() {
            self.reject();
            return 0;
        }
        let frames = h_l.len().min(CONV_MAX_IR_FRAMES);
        if frames == 0 {
            self.reject();
            return 0;
        }
        let accepted_ll = self.kernels[0][0].set_impulse_response(&h_l[..frames]);
        let accepted_rr = self.kernels[1][1].set_impulse_response(&h_r[..frames]);
        if accepted_ll != frames || accepted_rr != frames {
            self.reject();
            return 0;
        }
        self.kernels[0][1].set_silent_impulse_response(frames);
        self.kernels[1][0].set_silent_impulse_response(frames);
        self.ir_frames = frames;
        self.configured = true;
        self.mono_ir = false;
        frames
    }

    /// 单声道快速配置（`h_ll == h_rr == ir`，复用预计算 IR 频谱免重复 FFT，交叉通路恒为零）。
    pub(crate) fn set_mono_impulse_response(&mut self, ir: &[f32]) -> usize {
        let frames = ir.len().min(CONV_MAX_IR_FRAMES);
        if frames == 0 {
            self.reject();
            return 0;
        }
        let accepted_ll = self.kernels[0][0].set_impulse_response(&ir[..frames]);
        if accepted_ll != frames {
            self.reject();
            return 0;
        }
        let [row0, row1] = &mut self.kernels;
        let accepted_rr = row1[1].clone_ir_from(&row0[0]);
        if accepted_rr != frames {
            self.reject();
            return 0;
        }
        row0[1].set_silent_impulse_response(frames);
        row1[0].set_silent_impulse_response(frames);
        self.ir_frames = frames;
        self.configured = true;
        self.mono_ir = true;
        frames
    }

    /// 拒绝一次配置：置回未配置的**直通**，并把四条核的 IR 频谱与历史都清空。
    fn reject(&mut self) {
        for row in &mut self.kernels {
            for kernel in row {
                kernel.set_impulse_response(&[]);
            }
        }
        self.ir_frames = 0;
        self.configured = false;
        self.mono_ir = false;
    }

    /// 是否已配置（四个等长且非空的切片曾经被接受）。
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.configured
    }

    /// 接受的 IR 帧数（四条相同；`0` = 未配置）。
    #[must_use]
    pub const fn ir_frames(&self) -> usize {
        self.ir_frames
    }

    /// 本器件引入的处理延迟（帧），恒为 [`CONV_LATENCY`] = 0 [ARCH-PDC-001]。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        CONV_LATENCY
    }

    /// 清空四条通路的频域延迟线与重叠相加尾（零分配）。
    pub fn reset(&mut self) {
        for row in &mut self.kernels {
            for kernel in row {
                kernel.reset();
            }
        }
    }

    /// 四条卷积核是否全部处于静音静止态。
    #[inline]
    pub(crate) fn is_idle_silent(&self) -> bool {
        self.kernels[0][0].is_idle_silent()
            && self.kernels[0][1].is_idle_silent()
            && self.kernels[1][0].is_idle_silent()
            && self.kernels[1][1].is_idle_silent()
    }

    /// 原地处理一个**交错立体声**块（`[L, R, L, R, …]`），返回处理的**帧**数。
    pub fn process(&mut self, block: &mut [f32]) -> usize {
        let frames = (block.len() / 2).min(CONV_BLOCK_FRAMES);
        if !self.configured || frames == 0 {
            return frames;
        }
        if self.is_idle_silent() && block[..2 * frames].iter().all(|&s| s.to_bits() == 0) {
            return frames;
        }

        let [in_l, in_r] = &mut self.in_scratch;
        for i in 0..frames {
            in_l[i] = crate::math::finite_or_zero(block[2 * i]);
            in_r[i] = crate::math::finite_or_zero(block[2 * i + 1]);
        }

        // 普通立体声/单声道快路径：交叉通路全零，原地处理主通路，免多余复制与交叉核调用。
        if self.kernels[0][1].is_ir_all_zero() && self.kernels[1][0].is_ir_all_zero() {
            self.kernels[0][0].process(&mut self.in_scratch[0][..frames]);
            self.kernels[1][1].process(&mut self.in_scratch[1][..frames]);
            let [out_l, out_r] = &self.in_scratch;
            for i in 0..frames {
                // 加 `+ 0.0` 保持与 `out[0][0] + 0.0` 逐位一致（消除 `-0.0` 差异）。
                block[2 * i] = out_l[i] + 0.0;
                block[2 * i + 1] = out_r[i] + 0.0;
            }
            return frames;
        }

        // 真立体声路径：每个输入声道共享一次正向 FFT 与频域延迟线。
        for channel in 0..2 {
            let [k0, k1] = &mut self.kernels[channel];
            let [out0, out1] = &mut self.out_scratch[channel];
            let input = &self.in_scratch[channel][..frames];
            if k0.is_ir_all_zero() && k1.is_ir_all_zero() {
                out0[..frames].fill(0.0);
                out1[..frames].fill(0.0);
            } else if k1.is_ir_all_zero() {
                out0[..frames].copy_from_slice(input);
                k0.process(&mut out0[..frames]);
                out1[..frames].fill(0.0);
            } else if k0.is_ir_all_zero() {
                out0[..frames].fill(0.0);
                out1[..frames].copy_from_slice(input);
                k1.process(&mut out1[..frames]);
            } else {
                Convolution::process_pair(k0, k1, input, &mut out0[..frames], &mut out1[..frames]);
            }
        }

        let out_ll = &self.out_scratch[0][0];
        let out_lr = &self.out_scratch[0][1];
        let out_rl = &self.out_scratch[1][0];
        let out_rr = &self.out_scratch[1][1];
        for i in 0..frames {
            block[2 * i] = out_ll[i] + out_rl[i];
            block[2 * i + 1] = out_lr[i] + out_rr[i];
        }
        frames
    }

    /// 原地处理一个**单声道**块（等价于扩立体声 `(x, x)` → [`Self::process`] → `(L + R) * 0.5`，
    /// 但对单声道 IR 只跑 1 条卷积核，免双倍 FFT 与交错/下混搬运）。
    pub fn process_mono(&mut self, block: &mut [f32]) -> usize {
        let frames = block.len().min(CONV_BLOCK_FRAMES);
        if !self.configured || frames == 0 {
            return frames;
        }
        if self.is_idle_silent() && block[..frames].iter().all(|&s| s.to_bits() == 0) {
            return frames;
        }
        for sample in &mut block[..frames] {
            *sample = crate::math::finite_or_zero(*sample);
        }

        // 单声道 IR 最快路径：h_ll == h_rr 且交叉全零 ⇒ 直接原地单核卷积（算力减半）。
        if self.mono_ir {
            self.kernels[0][0].process(&mut block[..frames]);
            return frames;
        }

        // 普通立体声 IR 快路径：交叉通路全零，分别跑 LL 与 RR 后取平均。
        if self.kernels[0][1].is_ir_all_zero() && self.kernels[1][0].is_ir_all_zero() {
            self.in_scratch[1][..frames].copy_from_slice(&block[..frames]);
            self.kernels[0][0].process(&mut block[..frames]);
            self.kernels[1][1].process(&mut self.in_scratch[1][..frames]);
            let out_r = &self.in_scratch[1];
            for i in 0..frames {
                block[i] = (block[i] + out_r[i]) * 0.5;
            }
            return frames;
        }

        // 真立体声四通路 IR：L=R=mono，合并输出 (LL+RL+LR+RR) * 0.5。
        self.in_scratch[0][..frames].copy_from_slice(&block[..frames]);
        for channel in 0..2 {
            let [k0, k1] = &mut self.kernels[channel];
            let [out0, out1] = &mut self.out_scratch[channel];
            let input = &self.in_scratch[0][..frames];
            if k0.is_ir_all_zero() && k1.is_ir_all_zero() {
                out0[..frames].fill(0.0);
                out1[..frames].fill(0.0);
            } else if k1.is_ir_all_zero() {
                out0[..frames].copy_from_slice(input);
                k0.process(&mut out0[..frames]);
                out1[..frames].fill(0.0);
            } else if k0.is_ir_all_zero() {
                out0[..frames].fill(0.0);
                out1[..frames].copy_from_slice(input);
                k1.process(&mut out1[..frames]);
            } else {
                Convolution::process_pair(k0, k1, input, &mut out0[..frames], &mut out1[..frames]);
            }
        }
        let out_ll = &self.out_scratch[0][0];
        let out_lr = &self.out_scratch[0][1];
        let out_rl = &self.out_scratch[1][0];
        let out_rr = &self.out_scratch[1][1];
        for i in 0..frames {
            block[i] = ((out_ll[i] + out_rl[i]) + (out_lr[i] + out_rr[i])) * 0.5;
        }
        frames
    }
}

impl Default for TrueStereoConvolution {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for TrueStereoConvolution {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TrueStereoConvolution")
            .field("configured", &self.configured)
            .field("ir_frames", &self.ir_frames)
            .field("paths", &TRUE_STEREO_PATHS)
            .field("latency_samples", &CONV_LATENCY)
            .finish()
    }
}
