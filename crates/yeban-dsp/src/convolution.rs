//! 均匀分块卷积（uniform-partitioned overlap-add）—— 卷积混响的核。[ARCH-RT-001] [ARCH-PDC-001]

/// 处理块长（帧）。与引擎的固定量子同值 [ARCH-DET-001]，因此逐块接口可以直通引擎。
pub const CONV_BLOCK_FRAMES: usize = 128;

/// FFT 长度。两个 128 点序列的线性卷积长 `2·128 − 1 = 255`，故取 256。
pub const CONV_FFT_FRAMES: usize = 2 * CONV_BLOCK_FRAMES;

/// 实输入一侧谱的 bin 数（含 DC 与 Nyquist）：`256 / 2 + 1 = 129`。
pub const CONV_BINS: usize = CONV_FFT_FRAMES / 2 + 1;

/// 接受的脉冲响应长度上限（帧）。`480_000` 帧 @48 kHz = **10 秒**。
pub const CONV_MAX_IR_FRAMES: usize = 48_000 * 10;

/// 本器件引入的处理延迟（帧）。UPOLA 的输出块与输入块对齐，因此是 **0**。
pub const CONV_LATENCY: usize = 0;

/// 原地基 2 复数变换（`f32`），旋转因子由调用方预计算。
fn fft_radix2(re: &mut [f32], im: &mut [f32], tw_re: &[f32], tw_im: &[f32], inverse: bool) {
    if inverse {
        fft_radix2_impl::<true>(re, im, tw_re, tw_im);
    } else {
        fft_radix2_impl::<false>(re, im, tw_re, tw_im);
    }
}

fn fft_radix2_impl<const INVERSE: bool>(
    re: &mut [f32],
    im: &mut [f32],
    tw_re: &[f32],
    tw_im: &[f32],
) {
    let n = re.len();
    if im.len() != n
        || tw_re.len() != n / 2
        || tw_im.len() != n / 2
        || n < 2
        || !n.is_power_of_two()
    {
        return;
    }

    let shift = usize::BITS - n.trailing_zeros();
    for i in 1..n {
        let j = i.reverse_bits() >> shift;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    for (r, i) in re
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(im.as_chunks_mut::<2>().0.iter_mut())
    {
        let (ar, br) = (r[0], r[1]);
        let (ai, bi) = (i[0], i[1]);
        r[0] = ar + br;
        r[1] = ar - br;
        i[0] = ai + bi;
        i[1] = ai - bi;
    }

    if n >= 4 {
        for (r, i) in re
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(im.as_chunks_mut::<4>().0.iter_mut())
        {
            let (ar0, br0) = (r[0], r[2]);
            let (ai0, bi0) = (i[0], i[2]);
            r[0] = ar0 + br0;
            r[2] = ar0 - br0;
            i[0] = ai0 + bi0;
            i[2] = ai0 - bi0;

            let (ar1, br1) = (r[1], r[3]);
            let (ai1, bi1) = (i[1], i[3]);
            let (vr, vi) = if INVERSE { (-bi1, br1) } else { (bi1, -br1) };
            r[1] = ar1 + vr;
            r[3] = ar1 - vr;
            i[1] = ai1 + vi;
            i[3] = ai1 - vi;
        }
    }

    let mut stage_wr = [0.0f32; 64];
    let mut stage_wi = [0.0f32; 64];
    let mut half = 4usize;
    while half < n {
        let span = half * 2;
        let stride = n / span;
        if stride == 1 {
            let (lo_r, hi_r) = re.split_at_mut(half);
            let (lo_i, hi_i) = im.split_at_mut(half);
            let wrs = &tw_re[..half];
            let wis = &tw_im[..half];
            for k in 0..half {
                let wr = wrs[k];
                let wi = if INVERSE { -wis[k] } else { wis[k] };
                let (ar, ai) = (lo_r[k], lo_i[k]);
                let (br, bi) = (hi_r[k], hi_i[k]);
                let (vr, vi) = (br * wr - bi * wi, br * wi + bi * wr);
                lo_r[k] = ar + vr;
                lo_i[k] = ai + vi;
                hi_r[k] = ar - vr;
                hi_i[k] = ai - vi;
            }
        } else if half <= stage_wr.len() {
            for k in 0..half {
                let table = k * stride;
                stage_wr[k] = tw_re[table];
                stage_wi[k] = if INVERSE { -tw_im[table] } else { tw_im[table] };
            }
            let wrs = &stage_wr[..half];
            let wis = &stage_wi[..half];
            for (r, i) in re.chunks_exact_mut(span).zip(im.chunks_exact_mut(span)) {
                let (lo_r, hi_r) = r.split_at_mut(half);
                let (lo_i, hi_i) = i.split_at_mut(half);
                for k in 0..half {
                    let wr = wrs[k];
                    let wi = wis[k];
                    let (ar, ai) = (lo_r[k], lo_i[k]);
                    let (br, bi) = (hi_r[k], hi_i[k]);
                    let (vr, vi) = (br * wr - bi * wi, br * wi + bi * wr);
                    lo_r[k] = ar + vr;
                    lo_i[k] = ai + vi;
                    hi_r[k] = ar - vr;
                    hi_i[k] = ai - vi;
                }
            }
        } else {
            for (r, i) in re.chunks_exact_mut(span).zip(im.chunks_exact_mut(span)) {
                let (lo_r, hi_r) = r.split_at_mut(half);
                let (lo_i, hi_i) = i.split_at_mut(half);
                for k in 0..half {
                    let table = k * stride;
                    let wr = tw_re[table];
                    let wi = if INVERSE { -tw_im[table] } else { tw_im[table] };
                    let (ar, ai) = (lo_r[k], lo_i[k]);
                    let (br, bi) = (hi_r[k], hi_i[k]);
                    let (vr, vi) = (br * wr - bi * wi, br * wi + bi * wr);
                    lo_r[k] = ar + vr;
                    lo_i[k] = ai + vi;
                    hi_r[k] = ar - vr;
                    hi_i[k] = ai - vi;
                }
            }
        }
        half = span;
    }

    if INVERSE {
        let scale = 1.0 / n as f32;
        for value in re.iter_mut() {
            *value *= scale;
        }
        for value in im.iter_mut() {
            *value *= scale;
        }
    }
}

/// 单声道的均匀分块卷积器。
pub struct Convolution {
    /// 预计算的 IR 分区频谱，`partitions · CONV_BINS` 个 `f32`（实部）。
    ir_re: Vec<f32>,
    /// 同上（虚部）。
    ir_im: Vec<f32>,
    /// 输入块频谱的环形历史（频域延迟线），布局同 `ir_re`。
    hist_re: Vec<f32>,
    /// 同上（虚部）。
    hist_im: Vec<f32>,
    /// `CONV_FFT_FRAMES` 长的实部工作缓冲：输入补零 → 频谱 → 累加 → 逆变换结果。
    work_re: Vec<f32>,
    /// 同上（虚部）。
    work_im: Vec<f32>,
    /// 旋转因子表，`CONV_FFT_FRAMES / 2` 项，构造期建好后只读。
    tw_re: Vec<f32>,
    /// 同上（虚部）。
    tw_im: Vec<f32>,
    /// 重叠相加尾，`CONV_BLOCK_FRAMES` 帧。
    ola: Vec<f32>,
    /// 频域延迟线的写头（下一个输入块写入的槽位）。
    head: usize,
    /// 活跃分区数（= 接受帧数除块长向上取整）。
    partitions: usize,
    /// 接受的 IR 帧数。
    ir_frames: usize,
    /// 是否已配置。未配置时 [`Self::process`] 是直通。
    configured: bool,
    /// 连续零输入块计数；超过 `partitions` 时频域延迟线与 OLA 尾均为精确零，可跳过 FFT 与全部分区乘加。
    silent_blocks: usize,
    /// 各 IR 分区频谱是否非零（配置期预计算，全零分区跳过复数乘加）。
    ir_nonzero: Vec<bool>,
    /// 频域延迟线各槽位是否非零（零输入块免写清零且跳过复数乘加）。
    hist_nonzero: Vec<bool>,
}

impl Convolution {
    /// 构造一个**未配置**的实例（直通）。全部缓冲区为空，`new` 不分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            ir_re: Vec::new(),
            ir_im: Vec::new(),
            hist_re: Vec::new(),
            hist_im: Vec::new(),
            work_re: Vec::new(),
            work_im: Vec::new(),
            tw_re: Vec::new(),
            tw_im: Vec::new(),
            ola: Vec::new(),
            head: 0,
            partitions: 0,
            ir_frames: 0,
            configured: false,
            silent_blocks: usize::MAX,
            ir_nonzero: Vec::new(),
            hist_nonzero: Vec::new(),
        }
    }

    /// 设定脉冲响应。**这是本类型唯一的分配入口**，必须在音频回调之外调用。
    pub fn set_impulse_response(&mut self, ir: &[f32]) -> usize {
        let frames = ir.len().min(CONV_MAX_IR_FRAMES);
        if frames == 0 {
            return self.reject_impulse_response();
        }

        let partitions = frames.div_ceil(CONV_BLOCK_FRAMES);
        let span = partitions * CONV_BINS;
        if self.ir_re.len() != span {
            self.ir_re = vec![0.0; span];
            self.ir_im = vec![0.0; span];
        }
        if self.hist_re.len() != span {
            self.hist_re = vec![0.0; span];
            self.hist_im = vec![0.0; span];
        }
        if self.work_re.len() != CONV_FFT_FRAMES {
            self.work_re = vec![0.0; CONV_FFT_FRAMES];
            self.work_im = vec![0.0; CONV_FFT_FRAMES];
        }
        if self.ola.len() != CONV_BLOCK_FRAMES {
            self.ola = vec![0.0; CONV_BLOCK_FRAMES];
        }
        if self.tw_re.len() != CONV_FFT_FRAMES / 2 {
            let half = CONV_FFT_FRAMES / 2;
            self.tw_re = Vec::with_capacity(half);
            self.tw_im = Vec::with_capacity(half);
            for k in 0..half {
                let angle = -core::f32::consts::TAU * k as f32 / CONV_FFT_FRAMES as f32;
                self.tw_re.push(libm::cosf(angle));
                self.tw_im.push(libm::sinf(angle));
            }
        }

        for p in 0..partitions {
            let start = p * CONV_BLOCK_FRAMES;
            let end = (start + CONV_BLOCK_FRAMES).min(frames);
            self.work_re.fill(0.0);
            self.work_im.fill(0.0);
            self.work_re[..end - start].copy_from_slice(&ir[start..end]);
            fft_radix2(
                &mut self.work_re,
                &mut self.work_im,
                &self.tw_re,
                &self.tw_im,
                false,
            );
            let slot = p * CONV_BINS;
            self.ir_re[slot..slot + CONV_BINS].copy_from_slice(&self.work_re[..CONV_BINS]);
            self.ir_im[slot..slot + CONV_BINS].copy_from_slice(&self.work_im[..CONV_BINS]);
        }

        if !self.ir_re[..span].iter().all(|v| v.is_finite())
            || !self.ir_im[..span].iter().all(|v| v.is_finite())
        {
            return self.reject_impulse_response();
        }

        if self.ir_nonzero.len() < partitions {
            self.ir_nonzero.resize(partitions, false);
        }
        if self.hist_nonzero.len() < partitions {
            self.hist_nonzero.resize(partitions, false);
        }
        for p in 0..partitions {
            let h = p * CONV_BINS;
            self.ir_nonzero[p] = self.ir_re[h..h + CONV_BINS].iter().any(|&v| v != 0.0)
                || self.ir_im[h..h + CONV_BINS].iter().any(|&v| v != 0.0);
        }
        self.partitions = partitions;
        self.ir_frames = frames;
        self.configured = true;
        self.reset();
        frames
    }

    /// 是否已经过 [`Self::set_impulse_response`]（且 IR 非空）。
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.configured
    }

    /// 接受的 IR 帧数（`0` = 未配置）。
    #[must_use]
    pub const fn ir_frames(&self) -> usize {
        self.ir_frames
    }

    /// 活跃分区数（`0` = 未配置）。
    #[must_use]
    pub const fn partitions(&self) -> usize {
        self.partitions
    }

    /// 本器件引入的处理延迟（帧），恒为 [`CONV_LATENCY`] = 0 [ARCH-PDC-001]。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        CONV_LATENCY
    }

    /// 延迟线尾巴与重叠区是否均已归零（静音块可直接跳过）。
    #[inline]
    pub(crate) fn is_idle_silent(&self) -> bool {
        self.silent_blocks > self.partitions
    }

    /// 清空频域延迟线与重叠相加尾（零分配）。下一个块与刚配置完时逐位相同。
    pub fn reset(&mut self) {
        self.hist_re.fill(0.0);
        self.hist_im.fill(0.0);
        self.hist_nonzero.fill(false);
        self.ola.fill(0.0);
        self.head = 0;
        self.silent_blocks = usize::MAX;
    }

    /// 拒绝一次配置：清掉 IR 频谱与全部历史，置回**未配置的直通**状态，返回 `0`。
    fn reject_impulse_response(&mut self) -> usize {
        self.configured = false;
        self.partitions = 0;
        self.ir_frames = 0;
        self.ir_re.fill(0.0);
        self.ir_im.fill(0.0);
        self.ir_nonzero.fill(false);
        self.reset();
        0
    }

    /// 原地处理一个块，返回处理的帧数。
    pub fn process(&mut self, block: &mut [f32]) -> usize {
        let n = block.len().min(CONV_BLOCK_FRAMES);
        if !self.configured || self.partitions == 0 {
            return n;
        }

        let mut all_zero = true;
        for &src in &block[..n] {
            if crate::math::finite_or_zero(src) != 0.0 {
                all_zero = false;
                break;
            }
        }
        let slot = self.head;
        let base = slot * CONV_BINS;
        if all_zero {
            if self.silent_blocks > self.partitions {
                block[..n].fill(0.0);
                self.head = if slot + 1 == self.partitions {
                    0
                } else {
                    slot + 1
                };
                return n;
            }
            self.silent_blocks = self.silent_blocks.saturating_add(1);
            self.hist_nonzero[slot] = false;
        } else {
            self.silent_blocks = 0;
            self.work_re.fill(0.0);
            self.work_im.fill(0.0);
            for (dst, src) in self.work_re[..n].iter_mut().zip(block[..n].iter()) {
                *dst = crate::math::finite_or_zero(*src);
            }
            fft_radix2(
                &mut self.work_re,
                &mut self.work_im,
                &self.tw_re,
                &self.tw_im,
                false,
            );
            self.hist_re[base..base + CONV_BINS].copy_from_slice(&self.work_re[..CONV_BINS]);
            self.hist_im[base..base + CONV_BINS].copy_from_slice(&self.work_im[..CONV_BINS]);
            self.hist_nonzero[slot] = true;
        }

        let work_re = &mut self.work_re[..CONV_BINS];
        let work_im = &mut self.work_im[..CONV_BINS];
        work_re.fill(0.0);
        work_im.fill(0.0);
        let partitions = self.partitions;
        let mut past = slot;
        let mut any_mac = false;
        for p in 0..partitions {
            if self.hist_nonzero[past] && self.ir_nonzero[p] {
                any_mac = true;
                let h = p * CONV_BINS;
                let x = past * CONV_BINS;
                let ir_re = &self.ir_re[h..h + CONV_BINS];
                let ir_im = &self.ir_im[h..h + CONV_BINS];
                let hist_re = &self.hist_re[x..x + CONV_BINS];
                let hist_im = &self.hist_im[x..x + CONV_BINS];
                // 4 路分块展开（无 unsafe），便于编译器自动向量化生成 AVX2/NEON FMA
                let mut w_re_chunks = work_re.chunks_exact_mut(4);
                let mut w_im_chunks = work_im.chunks_exact_mut(4);
                let mut ir_re_chunks = ir_re.chunks_exact(4);
                let mut ir_im_chunks = ir_im.chunks_exact(4);
                let mut h_re_chunks = hist_re.chunks_exact(4);
                let mut h_im_chunks = hist_im.chunks_exact(4);
                for (((((wr, wi), hrc), hic), xrc), xic) in (&mut w_re_chunks)
                    .zip(&mut w_im_chunks)
                    .zip(&mut ir_re_chunks)
                    .zip(&mut ir_im_chunks)
                    .zip(&mut h_re_chunks)
                    .zip(&mut h_im_chunks)
                {
                    wr[0] += hrc[0] * xrc[0] - hic[0] * xic[0];
                    wi[0] += hrc[0] * xic[0] + hic[0] * xrc[0];
                    wr[1] += hrc[1] * xrc[1] - hic[1] * xic[1];
                    wi[1] += hrc[1] * xic[1] + hic[1] * xrc[1];
                    wr[2] += hrc[2] * xrc[2] - hic[2] * xic[2];
                    wi[2] += hrc[2] * xic[2] + hic[2] * xrc[2];
                    wr[3] += hrc[3] * xrc[3] - hic[3] * xic[3];
                    wi[3] += hrc[3] * xic[3] + hic[3] * xrc[3];
                }
                for (((((wr, wi), &hr), &hi), &xr), &xi) in w_re_chunks
                    .into_remainder()
                    .iter_mut()
                    .zip(w_im_chunks.into_remainder().iter_mut())
                    .zip(ir_re_chunks.remainder())
                    .zip(ir_im_chunks.remainder())
                    .zip(h_re_chunks.remainder())
                    .zip(h_im_chunks.remainder())
                {
                    *wr += hr * xr - hi * xi;
                    *wi += hr * xi + hi * xr;
                }
            }
            past = if past == 0 { partitions - 1 } else { past - 1 };
        }
        if !any_mac {
            block[..n].copy_from_slice(&self.ola[..n]);
            self.ola.fill(0.0);
            self.head = if slot + 1 == self.partitions {
                0
            } else {
                slot + 1
            };
            return n;
        }

        for k in CONV_BINS..CONV_FFT_FRAMES {
            let mirror = CONV_FFT_FRAMES - k;
            self.work_re[k] = self.work_re[mirror];
            self.work_im[k] = -self.work_im[mirror];
        }

        fft_radix2(
            &mut self.work_re,
            &mut self.work_im,
            &self.tw_re,
            &self.tw_im,
            true,
        );

        for (i, out) in block[..n].iter_mut().enumerate() {
            *out = self.work_re[i] + self.ola[i];
        }
        self.ola
            .copy_from_slice(&self.work_re[CONV_BLOCK_FRAMES..CONV_FFT_FRAMES]);
        self.head = (slot + 1) % self.partitions;
        n
    }
}

impl Default for Convolution {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for Convolution {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Convolution")
            .field("configured", &self.configured)
            .field("ir_frames", &self.ir_frames)
            .field("partitions", &self.partitions)
            .field("latency_samples", &CONV_LATENCY)
            .finish()
    }
}
