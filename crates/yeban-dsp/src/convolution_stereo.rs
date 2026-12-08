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

        for (channel, scratch) in self.in_scratch.iter_mut().enumerate() {
            for i in 0..frames {
                scratch[i] = crate::math::finite_or_zero(block[2 * i + channel]);
            }
        }

        for channel in 0..2 {
            let mut copy = [0.0f32; CONV_BLOCK_FRAMES];
            copy[..frames].copy_from_slice(&self.in_scratch[channel][..frames]);
            self.kernels[channel][1].process(&mut copy[..frames]);
            self.out_scratch[channel][1][..frames].copy_from_slice(&copy[..frames]);
            let mut original = [0.0f32; CONV_BLOCK_FRAMES];
            core::mem::swap(&mut original, &mut self.in_scratch[channel]);
            self.kernels[channel][0].process(&mut original[..frames]);
            self.out_scratch[channel][0][..frames].copy_from_slice(&original[..frames]);
        }

        for i in 0..frames {
            block[2 * i] = self.out_scratch[0][0][i] + self.out_scratch[1][0][i];
            block[2 * i + 1] = self.out_scratch[0][1][i] + self.out_scratch[1][1][i];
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
