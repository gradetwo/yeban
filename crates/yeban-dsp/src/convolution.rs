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
        // 本卷积器只消费实部 `re`（对称共轭频谱的实信号 IFFT），省去 256 次死虚部缩放。
        let scale = 1.0 / n as f32;
        for value in re.iter_mut() {
            *value *= scale;
        }
    }
}

/// 单核频域复数乘加（无 unsafe，定长切片便于自动向量化）。
#[inline]
fn mac_bins(
    acc_re: &mut [f32; CONV_BINS],
    acc_im: &mut [f32; CONV_BINS],
    ir_re: &[f32],
    ir_im: &[f32],
    hist_re: &[f32],
    hist_im: &[f32],
) {
    let ir_re = &ir_re[..CONV_BINS];
    let ir_im = &ir_im[..CONV_BINS];
    let hist_re = &hist_re[..CONV_BINS];
    let hist_im = &hist_im[..CONV_BINS];
    let n4 = CONV_BINS & !3;
    let mut k = 0;
    while k < n4 {
        for j in 0..4 {
            let idx = k + j;
            let hr = ir_re[idx];
            let hi = ir_im[idx];
            let xr = hist_re[idx];
            let xi = hist_im[idx];
            acc_re[idx] += hr * xr - hi * xi;
            acc_im[idx] += hr * xi + hi * xr;
        }
        k += 4;
    }
    while k < CONV_BINS {
        let hr = ir_re[k];
        let hi = ir_im[k];
        let xr = hist_re[k];
        let xi = hist_im[k];
        acc_re[k] += hr * xr - hi * xi;
        acc_im[k] += hr * xi + hi * xr;
        k += 1;
    }
}

/// 双核共享输入频谱的复数乘加：一次加载 `hist_re/im`，同时累加两条输出通路。
#[inline]
#[allow(clippy::too_many_arguments)]
fn mac_dual_bins(
    acc_a_re: &mut [f32; CONV_BINS],
    acc_a_im: &mut [f32; CONV_BINS],
    acc_b_re: &mut [f32; CONV_BINS],
    acc_b_im: &mut [f32; CONV_BINS],
    ir_a_re: &[f32],
    ir_a_im: &[f32],
    ir_b_re: &[f32],
    ir_b_im: &[f32],
    hist_re: &[f32],
    hist_im: &[f32],
) {
    let ir_a_re = &ir_a_re[..CONV_BINS];
    let ir_a_im = &ir_a_im[..CONV_BINS];
    let ir_b_re = &ir_b_re[..CONV_BINS];
    let ir_b_im = &ir_b_im[..CONV_BINS];
    let hist_re = &hist_re[..CONV_BINS];
    let hist_im = &hist_im[..CONV_BINS];
    for k in 0..CONV_BINS {
        let xr = hist_re[k];
        let xi = hist_im[k];
        let har = ir_a_re[k];
        let hai = ir_a_im[k];
        acc_a_re[k] += har * xr - hai * xi;
        acc_a_im[k] += har * xi + hai * xr;
        let hbr = ir_b_re[k];
        let hbi = ir_b_im[k];
        acc_b_re[k] += hbr * xr - hbi * xi;
        acc_b_im[k] += hbr * xi + hbi * xr;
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
    /// 整条 IR 是否全为零（配置期预计算；为真时 `process` 直接输出零，免 FFT 与 MAC）。
    ir_all_zero: bool,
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
            ir_all_zero: true,
            silent_blocks: usize::MAX,
            ir_nonzero: Vec::new(),
            hist_nonzero: Vec::new(),
        }
    }

    /// 按目标分区数预分配全部内部缓冲（同长度重复调用时零分配）。
    fn ensure_buffers(&mut self, partitions: usize) {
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
        if self.ir_nonzero.len() < partitions {
            self.ir_nonzero.resize(partitions, false);
        }
        if self.hist_nonzero.len() < partitions {
            self.hist_nonzero.resize(partitions, false);
        }
    }

    /// 设定脉冲响应。**这是本类型唯一的分配入口**，必须在音频回调之外调用。
    pub fn set_impulse_response(&mut self, ir: &[f32]) -> usize {
        let frames = ir.len().min(CONV_MAX_IR_FRAMES);
        if frames == 0 {
            return self.reject_impulse_response();
        }

        let partitions = frames.div_ceil(CONV_BLOCK_FRAMES);
        // 即便整条 IR 全为零（例如引擎预建卷积池时的全零占位预热），也要把内部缓冲预分配到位，
        // 保证后续实时线程首次切入同长度非零 IR 时零分配。
        self.ensure_buffers(partitions);

        if ir[..frames].iter().all(|&v| v == 0.0) {
            return self.set_silent_impulse_response(frames);
        }

        let mut any_ir_nonzero = false;
        for p in 0..partitions {
            let start = p * CONV_BLOCK_FRAMES;
            let end = (start + CONV_BLOCK_FRAMES).min(frames);
            let seg = &ir[start..end];
            let slot = p * CONV_BINS;
            if seg.iter().all(|&v| v == 0.0) {
                self.ir_re[slot..slot + CONV_BINS].fill(0.0);
                self.ir_im[slot..slot + CONV_BINS].fill(0.0);
                self.ir_nonzero[p] = false;
                continue;
            }
            if !seg.iter().all(|v| v.is_finite()) {
                return self.reject_impulse_response();
            }
            self.work_re.fill(0.0);
            self.work_im.fill(0.0);
            self.work_re[..end - start].copy_from_slice(seg);
            fft_radix2(
                &mut self.work_re,
                &mut self.work_im,
                &self.tw_re,
                &self.tw_im,
                false,
            );
            let spec_re = &self.work_re[..CONV_BINS];
            let spec_im = &self.work_im[..CONV_BINS];
            if !spec_re.iter().all(|v| v.is_finite()) || !spec_im.iter().all(|v| v.is_finite()) {
                return self.reject_impulse_response();
            }
            self.ir_re[slot..slot + CONV_BINS].copy_from_slice(spec_re);
            self.ir_im[slot..slot + CONV_BINS].copy_from_slice(spec_im);
            let nz = spec_re.iter().any(|&v| v != 0.0) || spec_im.iter().any(|&v| v != 0.0);
            self.ir_nonzero[p] = nz;
            any_ir_nonzero |= nz;
        }

        self.partitions = partitions;
        self.ir_frames = frames;
        self.configured = true;
        self.ir_all_zero = !any_ir_nonzero;
        self.reset();
        frames
    }

    /// 配置一条全零脉冲响应（免分配频谱缓冲与免跑 FFT）。
    pub(crate) fn set_silent_impulse_response(&mut self, frames: usize) -> usize {
        let frames = frames.min(CONV_MAX_IR_FRAMES);
        if frames == 0 {
            return self.reject_impulse_response();
        }
        self.partitions = frames.div_ceil(CONV_BLOCK_FRAMES);
        self.ir_frames = frames;
        self.configured = true;
        self.ir_all_zero = true;
        self.ir_nonzero.fill(false);
        self.reset();
        frames
    }

    /// 从另一条已配置好的卷积核直接克隆预计算 IR 频谱（供单声道混响复用 `L`/`R` 核，免重复 FFT）。
    pub(crate) fn clone_ir_from(&mut self, src: &Self) -> usize {
        if !src.configured || src.partitions == 0 {
            return self.reject_impulse_response();
        }
        if src.ir_all_zero {
            return self.set_silent_impulse_response(src.ir_frames);
        }
        let partitions = src.partitions;
        let span = partitions * CONV_BINS;
        if self.ir_re.len() != span {
            self.ir_re = vec![0.0; span];
            self.ir_im = vec![0.0; span];
        }
        self.ir_re[..span].copy_from_slice(&src.ir_re[..span]);
        self.ir_im[..span].copy_from_slice(&src.ir_im[..span]);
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
        if self.tw_re.len() != src.tw_re.len() {
            self.tw_re = src.tw_re.clone();
            self.tw_im = src.tw_im.clone();
        }
        if self.ir_nonzero.len() < partitions {
            self.ir_nonzero.resize(partitions, false);
        }
        self.ir_nonzero[..partitions].copy_from_slice(&src.ir_nonzero[..partitions]);
        if self.hist_nonzero.len() < partitions {
            self.hist_nonzero.resize(partitions, false);
        }
        self.partitions = partitions;
        self.ir_frames = src.ir_frames;
        self.configured = true;
        self.ir_all_zero = false;
        self.reset();
        src.ir_frames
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

    /// 整条 IR 是否全为零（已配置但输出恒零）。
    #[inline]
    pub(crate) const fn is_ir_all_zero(&self) -> bool {
        self.ir_all_zero
    }

    /// 延迟线尾巴与重叠区是否均已归零（静音块可直接跳过）。
    #[inline]
    pub(crate) fn is_idle_silent(&self) -> bool {
        self.ir_all_zero || self.silent_blocks > self.partitions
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
        self.ir_all_zero = true;
        self.ir_re.fill(0.0);
        self.ir_im.fill(0.0);
        self.ir_nonzero.fill(false);
        self.reset();
        0
    }

    /// 把频域累加结果做共轭对称还原、逆 FFT 并与 OLA 尾叠加写出到 `out[..n]`。
    #[inline]
    fn finish_ifft_and_ola(
        &mut self,
        acc_re: &[f32; CONV_BINS],
        acc_im: &[f32; CONV_BINS],
        any_mac: bool,
        out: &mut [f32],
        n: usize,
        next_head: usize,
    ) {
        if !any_mac {
            out[..n].copy_from_slice(&self.ola[..n]);
            self.ola.fill(0.0);
            self.head = next_head;
            return;
        }

        self.work_re[..CONV_BINS].copy_from_slice(acc_re);
        self.work_im[..CONV_BINS].copy_from_slice(acc_im);
        for k in CONV_BINS..CONV_FFT_FRAMES {
            let mirror = CONV_FFT_FRAMES - k;
            self.work_re[k] = acc_re[mirror];
            self.work_im[k] = -acc_im[mirror];
        }

        fft_radix2(
            &mut self.work_re,
            &mut self.work_im,
            &self.tw_re,
            &self.tw_im,
            true,
        );

        for (i, dst) in out[..n].iter_mut().enumerate() {
            *dst = self.work_re[i] + self.ola[i];
        }
        self.ola
            .copy_from_slice(&self.work_re[CONV_BLOCK_FRAMES..CONV_FFT_FRAMES]);
        self.head = next_head;
    }

    /// 原地处理一个块，返回处理的帧数。
    pub fn process(&mut self, block: &mut [f32]) -> usize {
        let n = block.len().min(CONV_BLOCK_FRAMES);
        if !self.configured || self.partitions == 0 {
            return n;
        }
        if self.ir_all_zero {
            block[..n].fill(0.0);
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
        let partitions = self.partitions;
        let next_head = if slot + 1 == partitions { 0 } else { slot + 1 };
        let base = slot * CONV_BINS;
        if all_zero {
            if self.silent_blocks > partitions {
                block[..n].fill(0.0);
                self.head = next_head;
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

        let mut acc_re = [0.0f32; CONV_BINS];
        let mut acc_im = [0.0f32; CONV_BINS];
        let mut any_mac = false;

        for p in 0..=slot {
            let past = slot - p;
            if self.hist_nonzero[past] && self.ir_nonzero[p] {
                any_mac = true;
                let h = p * CONV_BINS;
                let x = past * CONV_BINS;
                mac_bins(
                    &mut acc_re,
                    &mut acc_im,
                    &self.ir_re[h..h + CONV_BINS],
                    &self.ir_im[h..h + CONV_BINS],
                    &self.hist_re[x..x + CONV_BINS],
                    &self.hist_im[x..x + CONV_BINS],
                );
            }
        }
        for p in (slot + 1)..partitions {
            let past = partitions + slot - p;
            if self.hist_nonzero[past] && self.ir_nonzero[p] {
                any_mac = true;
                let h = p * CONV_BINS;
                let x = past * CONV_BINS;
                mac_bins(
                    &mut acc_re,
                    &mut acc_im,
                    &self.ir_re[h..h + CONV_BINS],
                    &self.ir_im[h..h + CONV_BINS],
                    &self.hist_re[x..x + CONV_BINS],
                    &self.hist_im[x..x + CONV_BINS],
                );
            }
        }

        self.finish_ifft_and_ola(&acc_re, &acc_im, any_mac, block, n, next_head);
        n
    }

    /// 共享同一输入声道的双核并行频域卷积（供真立体声复用正向 FFT 与频域延迟线，100% 逐位一致）。
    ///
    /// 调用前提：`primary` 与 `secondary` 同步配置/重置（`partitions` 与 `head` 恒相等）且均非全零 IR。
    pub(crate) fn process_pair(
        primary: &mut Self,
        secondary: &mut Self,
        input: &[f32],
        out_primary: &mut [f32],
        out_secondary: &mut [f32],
    ) -> usize {
        let n = input.len().min(CONV_BLOCK_FRAMES);
        let partitions = primary.partitions;
        let slot = primary.head;
        let next_head = if slot + 1 == partitions { 0 } else { slot + 1 };

        let mut all_zero = true;
        for &src in &input[..n] {
            if crate::math::finite_or_zero(src) != 0.0 {
                all_zero = false;
                break;
            }
        }

        if all_zero {
            if primary.silent_blocks > partitions {
                out_primary[..n].fill(0.0);
                out_secondary[..n].fill(0.0);
                primary.head = next_head;
                secondary.head = next_head;
                return n;
            }
            primary.silent_blocks = primary.silent_blocks.saturating_add(1);
            secondary.silent_blocks = primary.silent_blocks;
            primary.hist_nonzero[slot] = false;
        } else {
            primary.silent_blocks = 0;
            secondary.silent_blocks = 0;
            primary.work_re.fill(0.0);
            primary.work_im.fill(0.0);
            for (dst, &src) in primary.work_re[..n].iter_mut().zip(input[..n].iter()) {
                *dst = crate::math::finite_or_zero(src);
            }
            fft_radix2(
                &mut primary.work_re,
                &mut primary.work_im,
                &primary.tw_re,
                &primary.tw_im,
                false,
            );
            let base = slot * CONV_BINS;
            primary.hist_re[base..base + CONV_BINS].copy_from_slice(&primary.work_re[..CONV_BINS]);
            primary.hist_im[base..base + CONV_BINS].copy_from_slice(&primary.work_im[..CONV_BINS]);
            primary.hist_nonzero[slot] = true;
        }

        let mut acc_a_re = [0.0f32; CONV_BINS];
        let mut acc_a_im = [0.0f32; CONV_BINS];
        let mut acc_b_re = [0.0f32; CONV_BINS];
        let mut acc_b_im = [0.0f32; CONV_BINS];
        let mut any_mac_a = false;
        let mut any_mac_b = false;

        for p in 0..=slot {
            let past = slot - p;
            if primary.hist_nonzero[past] {
                let x = past * CONV_BINS;
                let hist_re = &primary.hist_re[x..x + CONV_BINS];
                let hist_im = &primary.hist_im[x..x + CONV_BINS];
                let h = p * CONV_BINS;
                let do_a = primary.ir_nonzero[p];
                let do_b = secondary.ir_nonzero[p];
                if do_a && do_b {
                    any_mac_a = true;
                    any_mac_b = true;
                    mac_dual_bins(
                        &mut acc_a_re,
                        &mut acc_a_im,
                        &mut acc_b_re,
                        &mut acc_b_im,
                        &primary.ir_re[h..h + CONV_BINS],
                        &primary.ir_im[h..h + CONV_BINS],
                        &secondary.ir_re[h..h + CONV_BINS],
                        &secondary.ir_im[h..h + CONV_BINS],
                        hist_re,
                        hist_im,
                    );
                } else if do_a {
                    any_mac_a = true;
                    mac_bins(
                        &mut acc_a_re,
                        &mut acc_a_im,
                        &primary.ir_re[h..h + CONV_BINS],
                        &primary.ir_im[h..h + CONV_BINS],
                        hist_re,
                        hist_im,
                    );
                } else if do_b {
                    any_mac_b = true;
                    mac_bins(
                        &mut acc_b_re,
                        &mut acc_b_im,
                        &secondary.ir_re[h..h + CONV_BINS],
                        &secondary.ir_im[h..h + CONV_BINS],
                        hist_re,
                        hist_im,
                    );
                }
            }
        }
        for p in (slot + 1)..partitions {
            let past = partitions + slot - p;
            if primary.hist_nonzero[past] {
                let x = past * CONV_BINS;
                let hist_re = &primary.hist_re[x..x + CONV_BINS];
                let hist_im = &primary.hist_im[x..x + CONV_BINS];
                let h = p * CONV_BINS;
                let do_a = primary.ir_nonzero[p];
                let do_b = secondary.ir_nonzero[p];
                if do_a && do_b {
                    any_mac_a = true;
                    any_mac_b = true;
                    mac_dual_bins(
                        &mut acc_a_re,
                        &mut acc_a_im,
                        &mut acc_b_re,
                        &mut acc_b_im,
                        &primary.ir_re[h..h + CONV_BINS],
                        &primary.ir_im[h..h + CONV_BINS],
                        &secondary.ir_re[h..h + CONV_BINS],
                        &secondary.ir_im[h..h + CONV_BINS],
                        hist_re,
                        hist_im,
                    );
                } else if do_a {
                    any_mac_a = true;
                    mac_bins(
                        &mut acc_a_re,
                        &mut acc_a_im,
                        &primary.ir_re[h..h + CONV_BINS],
                        &primary.ir_im[h..h + CONV_BINS],
                        hist_re,
                        hist_im,
                    );
                } else if do_b {
                    any_mac_b = true;
                    mac_bins(
                        &mut acc_b_re,
                        &mut acc_b_im,
                        &secondary.ir_re[h..h + CONV_BINS],
                        &secondary.ir_im[h..h + CONV_BINS],
                        hist_re,
                        hist_im,
                    );
                }
            }
        }

        primary.finish_ifft_and_ola(&acc_a_re, &acc_a_im, any_mac_a, out_primary, n, next_head);
        secondary.finish_ifft_and_ola(&acc_b_re, &acc_b_im, any_mac_b, out_secondary, n, next_head);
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
