//! 零延迟非均匀分块卷积（Gardner/Wefers 多级 NUPC + `realfft`）—— 卷积混响的核。[ARCH-RT-001] [ARCH-PDC-001]
//!
//! 分级策略（每级起点均为本级块长 `B` 的整数倍，保证与直接时域卷积逐采样精确对齐、零额外延迟）：
//! - Stage 0：`B = 128`（1 块），至多 4 分区，覆盖 IR `[0, 512)`
//! - Stage 1：`B = 512`（4 块），至多 3 分区，覆盖 IR `[512, 2048)`
//! - Stage 2：`B = 2048`（16 块），至多 3 分区，覆盖 IR `[2048, 8192)`
//! - Stage 3：`B = 8192`（64 块），其余尾部，覆盖 IR `[8192, 480_000)`

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::{Arc, OnceLock};

/// 处理块长（帧）。与引擎的固定量子同值 [ARCH-DET-001]，因此逐块接口可以直通引擎。
pub const CONV_BLOCK_FRAMES: usize = 128;

/// Stage 0 的 FFT 长度。两个 128 点序列的线性卷积长 `2·128 − 1 = 255`，故取 256。
pub const CONV_FFT_FRAMES: usize = 2 * CONV_BLOCK_FRAMES;

/// Stage 0 实输入一侧谱的 bin 数（含 DC 与 Nyquist）：`256 / 2 + 1 = 129`。
pub const CONV_BINS: usize = CONV_FFT_FRAMES / 2 + 1;

/// 接受的脉冲响应长度上限（帧）。`480_000` 帧 @48 kHz = **10 秒**。
pub const CONV_MAX_IR_FRAMES: usize = 48_000 * 10;

/// 本器件引入的处理延迟（帧）。NUPC 的输出块与输入块严格对齐，因此是 **0**。
pub const CONV_LATENCY: usize = 0;

/// 各级 `(block_frames, ir_start, max_partitions)` 布局。
const STAGE_SPECS: [(usize, usize, usize); 4] = [
    (128, 0, 4),
    (512, 512, 3),
    (2048, 2048, 3),
    (8192, 8192, usize::MAX),
];

struct ConvFftPlan {
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    scratch_len: usize,
    inv_fft: f32,
}

fn cached_conv_fft(fft_len: usize) -> &'static ConvFftPlan {
    static P256: OnceLock<ConvFftPlan> = OnceLock::new();
    static P1024: OnceLock<ConvFftPlan> = OnceLock::new();
    static P4096: OnceLock<ConvFftPlan> = OnceLock::new();
    static P16384: OnceLock<ConvFftPlan> = OnceLock::new();
    let slot = match fft_len {
        256 => &P256,
        1024 => &P1024,
        4096 => &P4096,
        _ => &P16384,
    };
    slot.get_or_init(|| {
        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(fft_len);
        let c2r = planner.plan_fft_inverse(fft_len);
        let scratch_len = r2c.get_scratch_len().max(c2r.get_scratch_len());
        ConvFftPlan {
            r2c,
            c2r,
            scratch_len,
            inv_fft: 1.0 / fft_len as f32,
        }
    })
}

/// 单核频域复数乘加（无 unsafe，4-way 展开便于自动向量化）。
#[inline]
fn mac_bins_slice(acc: &mut [Complex<f32>], ir: &[Complex<f32>], hist: &[Complex<f32>]) {
    for ((a, &h), &x) in acc.iter_mut().zip(ir.iter()).zip(hist.iter()) {
        a.re += h.re * x.re - h.im * x.im;
        a.im += h.re * x.im + h.im * x.re;
    }
}

/// 双核共享同一输入频谱的复数乘加（真立体声减半 FDL 内存读取）。
#[inline]
fn mac_dual_bins_slice(
    acc_a: &mut [Complex<f32>],
    acc_b: &mut [Complex<f32>],
    ir_a: &[Complex<f32>],
    ir_b: &[Complex<f32>],
    hist: &[Complex<f32>],
) {
    for ((((aa, ab), &ha), &hb), &x) in acc_a
        .iter_mut()
        .zip(acc_b.iter_mut())
        .zip(ir_a.iter())
        .zip(ir_b.iter())
        .zip(hist.iter())
    {
        let xr = x.re;
        let xi = x.im;
        aa.re += ha.re * xr - ha.im * xi;
        aa.im += ha.re * xi + ha.im * xr;
        ab.re += hb.re * xr - hb.im * xi;
        ab.im += hb.re * xi + hb.im * xr;
    }
}

struct ConvStage {
    block_frames: usize,
    fft_len: usize,
    bins: usize,
    ratio: usize,
    partitions: usize,
    ir_spec: Vec<Complex<f32>>,
    hist_spec: Vec<Complex<f32>>,
    ir_nonzero: Vec<bool>,
    hist_nonzero: Vec<bool>,
    work_time: Vec<f32>,
    acc_spec: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// 延迟级输入攒批缓冲（`block_frames` 帧；Stage 0 不使用）。
    in_buf: Vec<f32>,
    /// 延迟级输出播放缓冲（`block_frames` 帧；Stage 0 不使用）。
    out_buf: Vec<f32>,
    /// 重叠相加尾（`block_frames` 帧）。
    ola: Vec<f32>,
    head: usize,
    sub_pos: usize,
    silent_blocks: usize,
    all_zero: bool,
}

impl ConvStage {
    fn new(block_frames: usize, partitions: usize) -> Self {
        let fft_len = block_frames * 2;
        let bins = block_frames + 1;
        let ratio = block_frames / CONV_BLOCK_FRAMES;
        let plan = cached_conv_fft(fft_len);
        let span = partitions * bins;
        let is_delayed = ratio > 1;
        Self {
            block_frames,
            fft_len,
            bins,
            ratio,
            partitions,
            ir_spec: vec![Complex::new(0.0, 0.0); span],
            hist_spec: vec![Complex::new(0.0, 0.0); span],
            ir_nonzero: vec![false; partitions],
            hist_nonzero: vec![false; partitions],
            work_time: vec![0.0; fft_len],
            acc_spec: vec![Complex::new(0.0, 0.0); bins],
            scratch: vec![Complex::new(0.0, 0.0); plan.scratch_len],
            in_buf: if is_delayed {
                vec![0.0; block_frames]
            } else {
                Vec::new()
            },
            out_buf: if is_delayed {
                vec![0.0; block_frames]
            } else {
                Vec::new()
            },
            ola: vec![0.0; block_frames],
            head: 0,
            sub_pos: 0,
            silent_blocks: usize::MAX,
            all_zero: true,
        }
    }

    fn reset(&mut self) {
        self.hist_spec.fill(Complex::new(0.0, 0.0));
        self.hist_nonzero.fill(false);
        self.in_buf.fill(0.0);
        self.out_buf.fill(0.0);
        self.ola.fill(0.0);
        self.head = 0;
        self.sub_pos = 0;
        self.silent_blocks = usize::MAX;
    }

    fn load_ir(&mut self, slice: &[f32]) -> Result<(), ()> {
        let plan = cached_conv_fft(self.fft_len);
        let mut any_nz = false;
        for p in 0..self.partitions {
            let start = p * self.block_frames;
            let end = (start + self.block_frames).min(slice.len());
            let slot = p * self.bins;
            if start >= slice.len() {
                self.ir_spec[slot..slot + self.bins].fill(Complex::new(0.0, 0.0));
                self.ir_nonzero[p] = false;
                continue;
            }
            let seg = &slice[start..end];
            if seg.iter().all(|&v| v == 0.0) {
                self.ir_spec[slot..slot + self.bins].fill(Complex::new(0.0, 0.0));
                self.ir_nonzero[p] = false;
                continue;
            }
            if !seg.iter().all(|v| v.is_finite()) {
                return Err(());
            }
            self.work_time.fill(0.0);
            self.work_time[..seg.len()].copy_from_slice(seg);
            plan.r2c
                .process_with_scratch(
                    &mut self.work_time,
                    &mut self.ir_spec[slot..slot + self.bins],
                    &mut self.scratch,
                )
                .map_err(|_| ())?;
            let spec = &self.ir_spec[slot..slot + self.bins];
            if !spec.iter().all(|c| c.re.is_finite() && c.im.is_finite()) {
                return Err(());
            }
            let nz = spec.iter().any(|c| c.re != 0.0 || c.im != 0.0);
            self.ir_nonzero[p] = nz;
            any_nz |= nz;
        }
        self.all_zero = !any_nz;
        self.reset();
        Ok(())
    }

    fn clone_ir_from(&mut self, src: &Self) {
        self.ir_spec.copy_from_slice(&src.ir_spec);
        self.ir_nonzero.copy_from_slice(&src.ir_nonzero);
        self.all_zero = src.all_zero;
        self.reset();
    }

    #[inline]
    fn is_idle_silent(&self) -> bool {
        self.all_zero || self.silent_blocks > self.partitions + 1
    }

    #[inline]
    fn finish_ifft_and_ola(&mut self, any_mac: bool, out: &mut [f32], n: usize, next_head: usize) {
        if !any_mac {
            out[..n].copy_from_slice(&self.ola[..n]);
            self.ola.fill(0.0);
            self.head = next_head;
            return;
        }
        let plan = cached_conv_fft(self.fft_len);
        self.acc_spec[0].im = 0.0;
        self.acc_spec[self.bins - 1].im = 0.0;
        plan.c2r
            .process_with_scratch(&mut self.acc_spec, &mut self.work_time, &mut self.scratch)
            .expect("realfft inverse length matches plan");
        let scale = plan.inv_fft;
        for (i, dst) in out[..n].iter_mut().enumerate() {
            *dst = self.work_time[i] * scale + self.ola[i];
        }
        for (dst, &tail) in self
            .ola
            .iter_mut()
            .zip(&self.work_time[self.block_frames..self.fft_len])
        {
            *dst = tail * scale;
        }
        self.head = next_head;
    }

    fn run_partition_block(&mut self, input: &[f32], out: &mut [f32], n: usize, all_zero_in: bool) {
        let plan = cached_conv_fft(self.fft_len);
        let slot = self.head;
        let partitions = self.partitions;
        let bins = self.bins;
        let next_head = if slot + 1 == partitions { 0 } else { slot + 1 };

        if all_zero_in {
            if self.silent_blocks > partitions + 1 {
                out[..n].fill(0.0);
                self.head = next_head;
                return;
            }
            self.silent_blocks = self.silent_blocks.saturating_add(1);
            self.hist_nonzero[slot] = false;
        } else {
            self.silent_blocks = 0;
            self.work_time.fill(0.0);
            self.work_time[..n].copy_from_slice(&input[..n]);
            let base = slot * bins;
            plan.r2c
                .process_with_scratch(
                    &mut self.work_time,
                    &mut self.hist_spec[base..base + bins],
                    &mut self.scratch,
                )
                .expect("realfft forward length matches plan");
            self.hist_nonzero[slot] = true;
        }

        self.acc_spec.fill(Complex::new(0.0, 0.0));
        let mut any_mac = false;
        for p in 0..=slot {
            let past = slot - p;
            if self.hist_nonzero[past] && self.ir_nonzero[p] {
                any_mac = true;
                mac_bins_slice(
                    &mut self.acc_spec,
                    &self.ir_spec[p * bins..(p + 1) * bins],
                    &self.hist_spec[past * bins..(past + 1) * bins],
                );
            }
        }
        for p in (slot + 1)..partitions {
            let past = partitions + slot - p;
            if self.hist_nonzero[past] && self.ir_nonzero[p] {
                any_mac = true;
                mac_bins_slice(
                    &mut self.acc_spec,
                    &self.ir_spec[p * bins..(p + 1) * bins],
                    &self.hist_spec[past * bins..(past + 1) * bins],
                );
            }
        }
        self.finish_ifft_and_ola(any_mac, out, n, next_head);
    }

    fn run_partition_block_pair(
        primary: &mut Self,
        secondary: &mut Self,
        input: &[f32],
        out_a: &mut [f32],
        out_b: &mut [f32],
        n: usize,
        all_zero_in: bool,
    ) {
        let plan = cached_conv_fft(primary.fft_len);
        let slot = primary.head;
        let partitions = primary.partitions;
        let bins = primary.bins;
        let next_head = if slot + 1 == partitions { 0 } else { slot + 1 };

        if all_zero_in {
            if primary.silent_blocks > partitions + 1 {
                out_a[..n].fill(0.0);
                out_b[..n].fill(0.0);
                primary.head = next_head;
                secondary.head = next_head;
                return;
            }
            primary.silent_blocks = primary.silent_blocks.saturating_add(1);
            secondary.silent_blocks = primary.silent_blocks;
            primary.hist_nonzero[slot] = false;
        } else {
            primary.silent_blocks = 0;
            secondary.silent_blocks = 0;
            primary.work_time.fill(0.0);
            primary.work_time[..n].copy_from_slice(&input[..n]);
            let base = slot * bins;
            plan.r2c
                .process_with_scratch(
                    &mut primary.work_time,
                    &mut primary.hist_spec[base..base + bins],
                    &mut primary.scratch,
                )
                .expect("realfft forward length matches plan");
            primary.hist_nonzero[slot] = true;
        }

        primary.acc_spec.fill(Complex::new(0.0, 0.0));
        secondary.acc_spec.fill(Complex::new(0.0, 0.0));
        let mut any_a = false;
        let mut any_b = false;

        for p in 0..=slot {
            let past = slot - p;
            if primary.hist_nonzero[past] {
                let hist = &primary.hist_spec[past * bins..(past + 1) * bins];
                let h = p * bins;
                let do_a = primary.ir_nonzero[p];
                let do_b = secondary.ir_nonzero[p];
                if do_a && do_b {
                    any_a = true;
                    any_b = true;
                    mac_dual_bins_slice(
                        &mut primary.acc_spec,
                        &mut secondary.acc_spec,
                        &primary.ir_spec[h..h + bins],
                        &secondary.ir_spec[h..h + bins],
                        hist,
                    );
                } else if do_a {
                    any_a = true;
                    mac_bins_slice(&mut primary.acc_spec, &primary.ir_spec[h..h + bins], hist);
                } else if do_b {
                    any_b = true;
                    mac_bins_slice(
                        &mut secondary.acc_spec,
                        &secondary.ir_spec[h..h + bins],
                        hist,
                    );
                }
            }
        }
        for p in (slot + 1)..partitions {
            let past = partitions + slot - p;
            if primary.hist_nonzero[past] {
                let hist = &primary.hist_spec[past * bins..(past + 1) * bins];
                let h = p * bins;
                let do_a = primary.ir_nonzero[p];
                let do_b = secondary.ir_nonzero[p];
                if do_a && do_b {
                    any_a = true;
                    any_b = true;
                    mac_dual_bins_slice(
                        &mut primary.acc_spec,
                        &mut secondary.acc_spec,
                        &primary.ir_spec[h..h + bins],
                        &secondary.ir_spec[h..h + bins],
                        hist,
                    );
                } else if do_a {
                    any_a = true;
                    mac_bins_slice(&mut primary.acc_spec, &primary.ir_spec[h..h + bins], hist);
                } else if do_b {
                    any_b = true;
                    mac_bins_slice(
                        &mut secondary.acc_spec,
                        &secondary.ir_spec[h..h + bins],
                        hist,
                    );
                }
            }
        }

        primary.finish_ifft_and_ola(any_a, out_a, n, next_head);
        secondary.finish_ifft_and_ola(any_b, out_b, n, next_head);
    }

    /// 延迟级单步推进：发出预计算输出段，攒齐 `block_frames` 后立刻触发一次本级卷积。
    #[inline]
    fn process_delayed(&mut self, clean_in: &[f32], n: usize, out_acc: &mut [f32]) {
        let sub_off = self.sub_pos * CONV_BLOCK_FRAMES;
        if !self.all_zero && self.silent_blocks <= self.partitions + 1 {
            for (dst, &s) in out_acc[..n]
                .iter_mut()
                .zip(&self.out_buf[sub_off..sub_off + n])
            {
                *dst += s;
            }
        }
        self.in_buf[sub_off..sub_off + n].copy_from_slice(&clean_in[..n]);
        if n < CONV_BLOCK_FRAMES {
            self.in_buf[sub_off + n..sub_off + CONV_BLOCK_FRAMES].fill(0.0);
        }
        self.sub_pos += 1;
        if self.sub_pos == self.ratio {
            self.sub_pos = 0;
            if !self.all_zero {
                let all_zero_in = self.in_buf.iter().all(|&v| v == 0.0);
                // Temporarily swap `in_buf` and `out_buf` out via raw split-free move? We keep safe Rust:
                // run FFT straight into `hist_spec` using `in_buf` as read-only? Even simpler: copy `in_buf`
                // directly into `work_time` inside `run_partition_delayed` to avoid borrowing self twice.
                let bf = self.block_frames;
                let plan = cached_conv_fft(self.fft_len);
                let slot = self.head;
                let partitions = self.partitions;
                let bins = self.bins;
                let next_head = if slot + 1 == partitions { 0 } else { slot + 1 };

                if all_zero_in {
                    if self.silent_blocks > partitions + 1 {
                        self.out_buf.fill(0.0);
                        self.head = next_head;
                        return;
                    }
                    self.silent_blocks = self.silent_blocks.saturating_add(1);
                    self.hist_nonzero[slot] = false;
                } else {
                    self.silent_blocks = 0;
                    self.work_time[..bf].copy_from_slice(&self.in_buf[..bf]);
                    self.work_time[bf..].fill(0.0);
                    let base = slot * bins;
                    plan.r2c
                        .process_with_scratch(
                            &mut self.work_time,
                            &mut self.hist_spec[base..base + bins],
                            &mut self.scratch,
                        )
                        .expect("realfft forward length matches plan");
                    self.hist_nonzero[slot] = true;
                }

                self.acc_spec.fill(Complex::new(0.0, 0.0));
                let mut any_mac = false;
                for p in 0..=slot {
                    let past = slot - p;
                    if self.hist_nonzero[past] && self.ir_nonzero[p] {
                        any_mac = true;
                        mac_bins_slice(
                            &mut self.acc_spec,
                            &self.ir_spec[p * bins..(p + 1) * bins],
                            &self.hist_spec[past * bins..(past + 1) * bins],
                        );
                    }
                }
                for p in (slot + 1)..partitions {
                    let past = partitions + slot - p;
                    if self.hist_nonzero[past] && self.ir_nonzero[p] {
                        any_mac = true;
                        mac_bins_slice(
                            &mut self.acc_spec,
                            &self.ir_spec[p * bins..(p + 1) * bins],
                            &self.hist_spec[past * bins..(past + 1) * bins],
                        );
                    }
                }
                if !any_mac {
                    self.out_buf.copy_from_slice(&self.ola);
                    self.ola.fill(0.0);
                    self.head = next_head;
                } else {
                    self.acc_spec[0].im = 0.0;
                    self.acc_spec[bins - 1].im = 0.0;
                    plan.c2r
                        .process_with_scratch(
                            &mut self.acc_spec,
                            &mut self.work_time,
                            &mut self.scratch,
                        )
                        .expect("realfft inverse length matches plan");
                    let scale = plan.inv_fft;
                    for (i, dst) in self.out_buf.iter_mut().enumerate() {
                        *dst = self.work_time[i] * scale + self.ola[i];
                    }
                    for (dst, &tail) in self.ola.iter_mut().zip(&self.work_time[bf..self.fft_len]) {
                        *dst = tail * scale;
                    }
                    self.head = next_head;
                }
            }
        }
    }

    #[inline]
    fn process_delayed_pair(
        primary: &mut Self,
        secondary: &mut Self,
        clean_in: &[f32],
        n: usize,
        out_a: &mut [f32],
        out_b: &mut [f32],
    ) {
        let sub_off = primary.sub_pos * CONV_BLOCK_FRAMES;
        if !primary.all_zero && primary.silent_blocks <= primary.partitions + 1 {
            for (dst, &s) in out_a[..n]
                .iter_mut()
                .zip(&primary.out_buf[sub_off..sub_off + n])
            {
                *dst += s;
            }
        }
        if !secondary.all_zero && secondary.silent_blocks <= secondary.partitions + 1 {
            for (dst, &s) in out_b[..n]
                .iter_mut()
                .zip(&secondary.out_buf[sub_off..sub_off + n])
            {
                *dst += s;
            }
        }
        primary.in_buf[sub_off..sub_off + n].copy_from_slice(&clean_in[..n]);
        if n < CONV_BLOCK_FRAMES {
            primary.in_buf[sub_off + n..sub_off + CONV_BLOCK_FRAMES].fill(0.0);
        }
        primary.sub_pos += 1;
        secondary.sub_pos = primary.sub_pos;
        if primary.sub_pos == primary.ratio {
            primary.sub_pos = 0;
            secondary.sub_pos = 0;
            let bf = primary.block_frames;
            let plan = cached_conv_fft(primary.fft_len);
            let slot = primary.head;
            let partitions = primary.partitions;
            let bins = primary.bins;
            let next_head = if slot + 1 == partitions { 0 } else { slot + 1 };
            let all_zero_in = primary.in_buf.iter().all(|&v| v == 0.0);

            if all_zero_in {
                if primary.silent_blocks > partitions + 1 {
                    primary.out_buf.fill(0.0);
                    secondary.out_buf.fill(0.0);
                    primary.head = next_head;
                    secondary.head = next_head;
                    return;
                }
                primary.silent_blocks = primary.silent_blocks.saturating_add(1);
                secondary.silent_blocks = primary.silent_blocks;
                primary.hist_nonzero[slot] = false;
            } else {
                primary.silent_blocks = 0;
                secondary.silent_blocks = 0;
                primary.work_time[..bf].copy_from_slice(&primary.in_buf[..bf]);
                primary.work_time[bf..].fill(0.0);
                let base = slot * bins;
                plan.r2c
                    .process_with_scratch(
                        &mut primary.work_time,
                        &mut primary.hist_spec[base..base + bins],
                        &mut primary.scratch,
                    )
                    .expect("realfft forward length matches plan");
                primary.hist_nonzero[slot] = true;
            }

            primary.acc_spec.fill(Complex::new(0.0, 0.0));
            secondary.acc_spec.fill(Complex::new(0.0, 0.0));
            let mut any_a = false;
            let mut any_b = false;
            for p in 0..=slot {
                let past = slot - p;
                if primary.hist_nonzero[past] {
                    let hist = &primary.hist_spec[past * bins..(past + 1) * bins];
                    let h = p * bins;
                    let do_a = primary.ir_nonzero[p];
                    let do_b = secondary.ir_nonzero[p];
                    if do_a && do_b {
                        any_a = true;
                        any_b = true;
                        mac_dual_bins_slice(
                            &mut primary.acc_spec,
                            &mut secondary.acc_spec,
                            &primary.ir_spec[h..h + bins],
                            &secondary.ir_spec[h..h + bins],
                            hist,
                        );
                    } else if do_a {
                        any_a = true;
                        mac_bins_slice(&mut primary.acc_spec, &primary.ir_spec[h..h + bins], hist);
                    } else if do_b {
                        any_b = true;
                        mac_bins_slice(
                            &mut secondary.acc_spec,
                            &secondary.ir_spec[h..h + bins],
                            hist,
                        );
                    }
                }
            }
            for p in (slot + 1)..partitions {
                let past = partitions + slot - p;
                if primary.hist_nonzero[past] {
                    let hist = &primary.hist_spec[past * bins..(past + 1) * bins];
                    let h = p * bins;
                    let do_a = primary.ir_nonzero[p];
                    let do_b = secondary.ir_nonzero[p];
                    if do_a && do_b {
                        any_a = true;
                        any_b = true;
                        mac_dual_bins_slice(
                            &mut primary.acc_spec,
                            &mut secondary.acc_spec,
                            &primary.ir_spec[h..h + bins],
                            &secondary.ir_spec[h..h + bins],
                            hist,
                        );
                    } else if do_a {
                        any_a = true;
                        mac_bins_slice(&mut primary.acc_spec, &primary.ir_spec[h..h + bins], hist);
                    } else if do_b {
                        any_b = true;
                        mac_bins_slice(
                            &mut secondary.acc_spec,
                            &secondary.ir_spec[h..h + bins],
                            hist,
                        );
                    }
                }
            }

            if !any_a {
                primary.out_buf.copy_from_slice(&primary.ola);
                primary.ola.fill(0.0);
            } else {
                primary.acc_spec[0].im = 0.0;
                primary.acc_spec[bins - 1].im = 0.0;
                plan.c2r
                    .process_with_scratch(
                        &mut primary.acc_spec,
                        &mut primary.work_time,
                        &mut primary.scratch,
                    )
                    .expect("realfft inverse length matches plan");
                let scale = plan.inv_fft;
                for (i, dst) in primary.out_buf.iter_mut().enumerate() {
                    *dst = primary.work_time[i] * scale + primary.ola[i];
                }
                for (dst, &tail) in primary
                    .ola
                    .iter_mut()
                    .zip(&primary.work_time[bf..primary.fft_len])
                {
                    *dst = tail * scale;
                }
            }
            if !any_b {
                secondary.out_buf.copy_from_slice(&secondary.ola);
                secondary.ola.fill(0.0);
            } else {
                secondary.acc_spec[0].im = 0.0;
                secondary.acc_spec[bins - 1].im = 0.0;
                plan.c2r
                    .process_with_scratch(
                        &mut secondary.acc_spec,
                        &mut secondary.work_time,
                        &mut secondary.scratch,
                    )
                    .expect("realfft inverse length matches plan");
                let scale = plan.inv_fft;
                for (i, dst) in secondary.out_buf.iter_mut().enumerate() {
                    *dst = secondary.work_time[i] * scale + secondary.ola[i];
                }
                for (dst, &tail) in secondary
                    .ola
                    .iter_mut()
                    .zip(&secondary.work_time[bf..secondary.fft_len])
                {
                    *dst = tail * scale;
                }
            }
            primary.head = next_head;
            secondary.head = next_head;
        }
    }
}

/// 零延迟非均匀分块卷积核（堆上按需建级，结构体紧凑，实时回调零分配）。
pub struct Convolution {
    stages: Vec<ConvStage>,
    /// 复用缓冲：保存本块消毒后的输入，供多级共享且免栈/堆分配。
    clean_in: [f32; CONV_BLOCK_FRAMES],
    ir_frames: usize,
    configured: bool,
    ir_all_zero: bool,
}

impl Convolution {
    /// 构造一个**未配置**的实例（直通）。全部缓冲区为空，`new` 不分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            stages: Vec::new(),
            clean_in: [0.0; CONV_BLOCK_FRAMES],
            ir_frames: 0,
            configured: false,
            ir_all_zero: true,
        }
    }

    fn ensure_stages(&mut self, frames: usize) {
        let mut needed = [(0usize, 0usize); STAGE_SPECS.len()];
        let mut needed_len = 0usize;
        for &(block_frames, ir_start, max_parts) in &STAGE_SPECS {
            if frames <= ir_start {
                break;
            }
            let rem = frames - ir_start;
            let parts = rem.div_ceil(block_frames).min(max_parts);
            if parts > 0 {
                needed[needed_len] = (block_frames, parts);
                needed_len += 1;
            }
        }
        let needed = &needed[..needed_len];
        let matches = self.stages.len() == needed.len()
            && self
                .stages
                .iter()
                .zip(needed)
                .all(|(s, &(bf, p))| s.block_frames == bf && s.partitions == p);
        if !matches {
            self.stages = needed
                .iter()
                .map(|&(bf, p)| ConvStage::new(bf, p))
                .collect();
        }
    }

    /// 设定脉冲响应。**这是本类型唯一的分配入口**，必须在音频回调之外调用。
    pub fn set_impulse_response(&mut self, ir: &[f32]) -> usize {
        let frames = ir.len().min(CONV_MAX_IR_FRAMES);
        if frames == 0 {
            return self.reject_impulse_response();
        }

        // 即便整条 IR 全为零（例如引擎预建卷积池时的占位预热），也把多级缓冲预分配到位。
        self.ensure_stages(frames);

        if ir[..frames].iter().all(|&v| v == 0.0) {
            return self.set_silent_impulse_response(frames);
        }

        let mut any_nz = false;
        for (stage, &(_, ir_start, _)) in self.stages.iter_mut().zip(&STAGE_SPECS) {
            let end = (ir_start + stage.partitions * stage.block_frames).min(frames);
            let slice = if ir_start < end {
                &ir[ir_start..end]
            } else {
                &[]
            };
            if stage.load_ir(slice).is_err() {
                return self.reject_impulse_response();
            }
            any_nz |= !stage.all_zero;
        }

        self.ir_frames = frames;
        self.configured = true;
        self.ir_all_zero = !any_nz;
        self.reset();
        frames
    }

    /// 把本卷积核配置为"已知全零的 `frames` 帧 IR"（免 FFT 预计算，实时期直接输出零）。
    pub(crate) fn set_silent_impulse_response(&mut self, frames: usize) -> usize {
        let frames = frames.min(CONV_MAX_IR_FRAMES);
        if frames == 0 {
            return self.reject_impulse_response();
        }
        self.ir_frames = frames;
        self.configured = true;
        self.ir_all_zero = true;
        for stage in &mut self.stages {
            stage.all_zero = true;
            stage.ir_nonzero.fill(false);
        }
        self.reset();
        frames
    }

    /// 从另一条已配置好的卷积核直接克隆预计算 IR 频谱（供单声道混响复用 `L`/`R` 核，免重复 FFT）。
    pub(crate) fn clone_ir_from(&mut self, src: &Self) -> usize {
        if !src.configured || src.ir_frames == 0 {
            return self.reject_impulse_response();
        }
        if src.ir_all_zero {
            return self.set_silent_impulse_response(src.ir_frames);
        }
        self.ensure_stages(src.ir_frames);
        for (dst, s) in self.stages.iter_mut().zip(&src.stages) {
            dst.clone_ir_from(s);
        }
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

    /// 等效 128 帧分区数（`0` = 未配置）。
    #[must_use]
    pub const fn partitions(&self) -> usize {
        self.ir_frames.div_ceil(CONV_BLOCK_FRAMES)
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

    /// 所有活跃级延迟线与 OLA 尾是否均已归零（静音块可直接跳过）。
    #[inline]
    pub(crate) fn is_idle_silent(&self) -> bool {
        self.ir_all_zero || self.stages.iter().all(ConvStage::is_idle_silent)
    }

    /// 清空全部级的频域延迟线、攒批缓冲与 OLA 尾（零分配）。
    pub fn reset(&mut self) {
        for stage in &mut self.stages {
            stage.reset();
        }
        self.clean_in.fill(0.0);
    }

    /// 拒绝一次配置：清掉 IR 频谱与全部历史，置回**未配置的直通**状态，返回 `0`。
    fn reject_impulse_response(&mut self) -> usize {
        self.configured = false;
        self.ir_frames = 0;
        self.ir_all_zero = true;
        for stage in &mut self.stages {
            stage.ir_spec.fill(Complex::new(0.0, 0.0));
            stage.ir_nonzero.fill(false);
            stage.all_zero = true;
        }
        self.reset();
        0
    }

    /// 原地处理一个块，返回处理的帧数。
    pub fn process(&mut self, block: &mut [f32]) -> usize {
        let n = block.len().min(CONV_BLOCK_FRAMES);
        if !self.configured || self.ir_frames == 0 || self.stages.is_empty() {
            return n;
        }
        if self.ir_all_zero {
            block[..n].fill(0.0);
            return n;
        }

        let mut all_zero = true;
        for (dst, &src) in self.clean_in[..n].iter_mut().zip(&block[..n]) {
            let v = crate::math::finite_or_zero(src);
            *dst = v;
            if v != 0.0 {
                all_zero = false;
            }
        }

        // Stage 0 (zero latency, B = 128) writes directly into `block[..n]`.
        if self.stages[0].all_zero {
            block[..n].fill(0.0);
        } else {
            self.stages[0].run_partition_block(&self.clean_in, block, n, all_zero);
        }

        // Delayed stages (B = 512, 2048, 8192) add their precomputed aligned output into `block[..n]`.
        for stage in &mut self.stages[1..] {
            stage.process_delayed(&self.clean_in, n, block);
        }
        n
    }

    /// 共享同一输入声道的双核并行频域卷积（供真立体声复用正向 FFT 与频域延迟线）。
    ///
    /// 调用前提：`primary` 与 `secondary` 同步配置/重置（`ir_frames` 与各级布局恒相等）且均非全零 IR。
    pub(crate) fn process_pair(
        primary: &mut Self,
        secondary: &mut Self,
        input: &[f32],
        out_primary: &mut [f32],
        out_secondary: &mut [f32],
    ) -> usize {
        let n = input.len().min(CONV_BLOCK_FRAMES);
        let mut all_zero = true;
        for (dst, &src) in primary.clean_in[..n].iter_mut().zip(&input[..n]) {
            let v = crate::math::finite_or_zero(src);
            *dst = v;
            if v != 0.0 {
                all_zero = false;
            }
        }

        ConvStage::run_partition_block_pair(
            &mut primary.stages[0],
            &mut secondary.stages[0],
            &primary.clean_in,
            out_primary,
            out_secondary,
            n,
            all_zero,
        );

        for (s0, s1) in primary.stages[1..]
            .iter_mut()
            .zip(secondary.stages[1..].iter_mut())
        {
            ConvStage::process_delayed_pair(
                s0,
                s1,
                &primary.clean_in,
                n,
                out_primary,
                out_secondary,
            );
        }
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
            .field("partitions", &self.partitions())
            .field("stages", &self.stages.len())
            .field("latency_samples", &CONV_LATENCY)
            .finish()
    }
}

#[cfg(test)]
mod nupc_alignment_tests {
    use super::*;

    fn direct_convolve(x: &[f32], h: &[f32]) -> Vec<f32> {
        let mut y = vec![0.0f32; x.len()];
        for (n, dst) in y.iter_mut().enumerate() {
            let mut sum = 0.0f32;
            let k_max = n.min(h.len() - 1);
            for k in 0..=k_max {
                sum += x[n - k] * h[k];
            }
            *dst = sum;
        }
        y
    }

    #[test]
    fn nupc_matches_direct_convolution_across_stage_boundaries() {
        let ir_lens = [64usize, 512, 513, 2048, 2049, 8192, 8193, 24000];
        let total = 26_624usize;
        let mut seed = 0x1234_5678u32;
        let mut next_f = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 9) as f32 / (1u32 << 23) as f32) * 2.0 - 1.0
        };
        let input: Vec<f32> = (0..total).map(|_| next_f() * 0.25).collect();

        for &ir_len in &ir_lens {
            let h: Vec<f32> = (0..ir_len)
                .map(|i| next_f() * libm::expf(-(i as f32) / (ir_len as f32 * 0.35)) * 0.2)
                .collect();
            let mut conv = Convolution::new();
            assert_eq!(conv.set_impulse_response(&h), ir_len);

            let mut out = input.clone();
            for chunk in out.chunks_mut(CONV_BLOCK_FRAMES) {
                conv.process(chunk);
            }
            // Compare only first 16384 samples for fast test runtime on long IRs.
            let check_len = total.min(16_384.max(ir_len + 256).min(total));
            let expected = direct_convolve(&input[..check_len], &h);
            let mut max_err = 0.0f32;
            for (i, (&got, &exp)) in out[..check_len].iter().zip(&expected).enumerate() {
                let err = (got - exp).abs();
                if err > max_err {
                    max_err = err;
                }
                assert!(
                    err < 2e-4,
                    "ir_len={ir_len} sample={i} got={got} exp={exp} err={err}"
                );
            }
            assert!(max_err < 2e-4);
        }
    }
}
