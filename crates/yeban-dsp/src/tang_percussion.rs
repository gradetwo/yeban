//! 唐代燕乐木击节拍乐器物理建模（零堆分配、纯 `libm`）：
//!
//! 1. [`TangPaibanEngine`]（唐代拍板 / 六板・九板檀木拍板）：多片厚硬紫檀/花梨木板丝绳串连双手合击，
//!    含多板极短时差微复击簇（1–2.5 ms）与 6 阶硬木自由条弯曲模态（~1.08–4.9 kHz），清脆厚实、木韵饱满。
//! 2. [`TangGebanEngine`]（唐代歌板 / 手持檀板・牙板）：2–3 片轻薄小巧硬木/象牙板单手执击为歌者打节，
//!    音高更高、余韵更短促玲珑（~1.68–6.8 kHz），支持单击与清巧花板双点。

const TWO_PI: f32 = core::f32::consts::TAU;

/// 零堆分配二阶阻尼木板模态振子（共振带通型，保证无源稳定 `r < 1`）。
#[derive(Clone, Copy)]
struct WoodModalResonator {
    b0: f32,
    a1: f32,
    a2: f32,
    y1: f32,
    y2: f32,
}

impl WoodModalResonator {
    fn new(freq_hz: f32, tau_s: f32, gain: f32, fs: f32) -> Self {
        let f = freq_hz.clamp(80.0, fs * 0.44);
        let r = libm::expf(-1.0 / (tau_s.max(0.002) * fs)).clamp(0.0, 0.9995);
        let w = TWO_PI * (f / fs);
        let b0 = gain * (1.0 - r);
        Self {
            b0,
            a1: -2.0 * r * libm::cosf(w),
            a2: r * r,
            y1: 0.0,
            y2: 0.0,
        }
    }

    #[inline(always)]
    fn reset(&mut self) {
        self.y1 = 0.0;
        self.y2 = 0.0;
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x - self.a1 * self.y1 - self.a2 * self.y2;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// 一阶隔直器（零堆分配）。
#[derive(Clone, Copy)]
struct DcBlock {
    x1: f32,
    y1: f32,
}

impl DcBlock {
    const fn new() -> Self {
        Self { x1: 0.0, y1: 0.0 }
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + 0.995 * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

/// 确定性极轻 LCG 噪声源（用于模拟硬木板面合击瞬间约 0.5 ms 接触微粗糙感）。
#[derive(Clone, Copy)]
struct WoodRng {
    state: u32,
}

impl WoodRng {
    const fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    #[inline(always)]
    fn next_bipolar(&mut self) -> f32 {
        self.state = self
            .state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let bits = (self.state >> 9) | 0x3F80_0000;
        (f32::from_bits(bits) - 1.5) * 2.0
    }
}

/// 多片木板微复击触发队列（最多 3 个亚毫秒/毫秒级延时副击，零堆分配）。
#[derive(Clone, Copy)]
struct ClapperBurstQueue {
    rem_samples: [u32; 3],
    amps: [f32; 3],
    active: [bool; 3],
}

impl ClapperBurstQueue {
    const fn new() -> Self {
        Self {
            rem_samples: [0; 3],
            amps: [0.0; 3],
            active: [false; 3],
        }
    }

    fn schedule(&mut self, slot: usize, delay_samples: u32, amp: f32) {
        if slot < 3 {
            self.rem_samples[slot] = delay_samples;
            self.amps[slot] = amp;
            self.active[slot] = true;
        }
    }

    #[inline(always)]
    fn tick(&mut self) -> f32 {
        let mut out = 0.0_f32;
        for i in 0..3 {
            if self.active[i] {
                if self.rem_samples[i] == 0 {
                    out += self.amps[i];
                    self.active[i] = false;
                } else {
                    self.rem_samples[i] -= 1;
                }
            }
        }
        out
    }
}

/// 唐代燕乐拍板物理建模引擎（6–9 片硬质紫檀/花梨木板双手合击，零堆分配）。
#[derive(Clone)]
pub struct TangPaibanEngine {
    modes: [WoodModalResonator; 6],
    queue: ClapperBurstQueue,
    exc_env: f32,
    exc_decay: f32,
    exc_lp: f32,
    brightness: f32,
    rng: WoodRng,
    dc_l: DcBlock,
    dc_r: DcBlock,
    fs: f32,
    hl_hi_scale: f32,
    hl_lp_scale: f32,
    hl_noise_scale: f32,
    hl_drive: f32,
}

impl TangPaibanEngine {
    /// 以指定采样率构造唐代檀木拍板引擎。
    pub fn new(fs: f32) -> Self {
        let sr = fs.max(8_000.0);
        // 6 阶紫檀厚板弯曲模态（含低中频浑厚木板基频 780/1085 Hz 与清脆上泛音）
        let modes = [
            WoodModalResonator::new(780.0, 0.018, 0.85, sr),
            WoodModalResonator::new(1085.0, 0.022, 1.35, sr),
            WoodModalResonator::new(1490.0, 0.019, 1.10, sr),
            WoodModalResonator::new(2065.0, 0.014, 0.92, sr),
            WoodModalResonator::new(2810.0, 0.010, 0.65, sr),
            WoodModalResonator::new(3740.0, 0.007, 0.42, sr),
        ];
        let mut eng = Self {
            modes,
            queue: ClapperBurstQueue::new(),
            exc_env: 0.0,
            exc_decay: libm::expf(-1.0 / (0.00045 * sr)),
            exc_lp: 0.0,
            brightness: 0.7,
            rng: WoodRng::new(0x5041_4942),
            dc_l: DcBlock::new(),
            dc_r: DcBlock::new(),
            fs: sr,
            hl_hi_scale: 1.0,
            hl_lp_scale: 1.0,
            hl_noise_scale: 1.0,
            hl_drive: 3.6,
        };
        // 40 维 HL 标定参数（厚实紫檀木韵、动态 23.6 dB、零削波）
        eng.set_hl_scales(1.50554, 1.04157, 1.27119, 0.97765, 1.28203, 1.43163);
        eng
    }

    /// 40 维 HL 物理声学缩放接口（调整木板衰减时间、高频模态、激励低通、接触噪声与输出驱动）。
    pub fn set_hl_scales(
        &mut self,
        tau_scale: f32,
        hi_scale: f32,
        lp_scale: f32,
        noise_scale: f32,
        drive_scale: f32,
        lo_gain_scale: f32,
    ) {
        let sr = self.fs;
        let ts = tau_scale.clamp(0.55, 1.85);
        let lg = lo_gain_scale.clamp(0.55, 1.75);
        self.modes = [
            WoodModalResonator::new(780.0, 0.018 * ts, 0.85 * lg, sr),
            WoodModalResonator::new(1085.0, 0.022 * ts, 1.35 * lg, sr),
            WoodModalResonator::new(1490.0, 0.019 * ts, 1.10, sr),
            WoodModalResonator::new(2065.0, 0.014 * ts, 0.92, sr),
            WoodModalResonator::new(2810.0, 0.010 * ts, 0.65, sr),
            WoodModalResonator::new(3740.0, 0.007 * ts, 0.42, sr),
        ];
        self.hl_hi_scale = hi_scale.clamp(0.50, 1.85);
        self.hl_lp_scale = lp_scale.clamp(0.55, 1.75);
        self.hl_noise_scale = noise_scale.clamp(0.40, 1.80);
        self.hl_drive = (3.6 * drive_scale).clamp(1.6, 6.2);
    }

    /// 复位共振器状态。
    pub fn reset(&mut self) {
        for m in &mut self.modes {
            m.reset();
        }
        self.queue = ClapperBurstQueue::new();
        self.exc_env = 0.0;
        self.exc_lp = 0.0;
    }

    /// 常规双手合击（`velocity`: `0.05..1.4`）。
    pub fn strike(&mut self, velocity: f32) {
        self.strike_accent(velocity, true);
    }

    /// 区分正板（`is_ban_beat = true`，多片合拢更厚实）与眼拍/轻击（`false`，略轻巧干脆）。
    pub fn strike_accent(&mut self, velocity: f32, is_ban_beat: bool) {
        let v = velocity.clamp(0.05, 1.4);
        self.brightness = (0.35 + 0.65 * v).clamp(0.30, 1.15);
        // 主板合击 + 两片副板极短微时差叠合（1.1 ms / 2.3 ms），形成拍板标志性厚实木簇感
        self.queue.schedule(0, 0, v);
        if is_ban_beat {
            let d1 = (0.0011 * self.fs) as u32;
            let d2 = (0.0023 * self.fs) as u32;
            self.queue.schedule(1, d1, v * 0.42);
            self.queue.schedule(2, d2, v * 0.22);
        } else {
            let d1 = (0.0009 * self.fs) as u32;
            self.queue.schedule(1, d1, v * 0.26);
        }
    }

    /// 渲染单采样立体声输出（零堆分配）。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let trig = self.queue.tick();
        if trig > 0.0 {
            self.exc_env = (self.exc_env + trig * 1.4).min(2.2);
        }
        let noise = self.rng.next_bipolar();
        // 平滑硬木撞击脉冲：冲击波 + 极短宽带木纹接触噪声
        let raw_exc = trig * 1.8 + self.exc_env * (0.45 + 0.55 * self.hl_noise_scale * noise);
        self.exc_env *= self.exc_decay;
        let lp_a = ((0.28 + 0.34 * self.brightness) * self.hl_lp_scale).clamp(0.20, 0.85);
        self.exc_lp += lp_a * (raw_exc - self.exc_lp);

        let mut sum_l = 0.0_f32;
        let mut sum_r = 0.0_f32;
        for (i, m) in self.modes.iter_mut().enumerate() {
            let hi_scale = if i >= 3 {
                self.brightness * self.hl_hi_scale
            } else {
                1.0
            };
            let y = m.process(self.exc_lp) * hi_scale;
            if i % 2 == 0 {
                sum_l += y;
                sum_r += y * 0.90;
            } else {
                sum_l += y * 0.90;
                sum_r += y;
            }
        }
        let sat_l = 0.90 * libm::tanhf((sum_l * self.hl_drive) / 0.90);
        let sat_r = 0.90 * libm::tanhf((sum_r * self.hl_drive) / 0.90);
        (self.dc_l.process(sat_l), self.dc_r.process(sat_r))
    }
}

/// 唐代手持歌板物理建模引擎（2–3 片轻薄紫檀/牙板单手执击，清脆秀雅，零堆分配）。
#[derive(Clone)]
pub struct TangGebanEngine {
    modes: [WoodModalResonator; 6],
    queue: ClapperBurstQueue,
    exc_env: f32,
    exc_decay: f32,
    exc_lp: f32,
    brightness: f32,
    rng: WoodRng,
    dc_l: DcBlock,
    dc_r: DcBlock,
    fs: f32,
    hl_hi_scale: f32,
    hl_lp_scale: f32,
    hl_noise_scale: f32,
    hl_drive: f32,
}

impl TangGebanEngine {
    /// 以指定采样率构造唐代歌板引擎。
    pub fn new(fs: f32) -> Self {
        let sr = fs.max(8_000.0);
        // 6 阶薄硬木/牙板高频清脆模态（1.68 kHz 起跳，余韵更短促玲珑）
        let modes = [
            WoodModalResonator::new(1680.0, 0.011, 1.15, sr),
            WoodModalResonator::new(2320.0, 0.013, 1.30, sr),
            WoodModalResonator::new(3140.0, 0.010, 0.95, sr),
            WoodModalResonator::new(4120.0, 0.0075, 0.72, sr),
            WoodModalResonator::new(5380.0, 0.0055, 0.48, sr),
            WoodModalResonator::new(6850.0, 0.0040, 0.28, sr),
        ];
        let mut eng = Self {
            modes,
            queue: ClapperBurstQueue::new(),
            exc_env: 0.0,
            exc_decay: libm::expf(-1.0 / (0.00028 * sr)),
            exc_lp: 0.0,
            brightness: 0.85,
            rng: WoodRng::new(0x4745_4241),
            dc_l: DcBlock::new(),
            dc_r: DcBlock::new(),
            fs: sr,
            hl_hi_scale: 1.0,
            hl_lp_scale: 1.0,
            hl_noise_scale: 1.0,
            hl_drive: 3.2,
        };
        // 40 维 HL 标定参数（清脆玲珑歌板、消除弱击哑音、零削波）
        eng.set_hl_scales(0.85171, 0.85942, 1.17533, 1.29743, 1.53386, 1.47278);
        eng
    }

    /// 40 维 HL 物理声学缩放接口（调整歌板衰减时间、高频模态、激励低通、接触噪声与输出驱动）。
    pub fn set_hl_scales(
        &mut self,
        tau_scale: f32,
        hi_scale: f32,
        lp_scale: f32,
        noise_scale: f32,
        drive_scale: f32,
        lo_gain_scale: f32,
    ) {
        let sr = self.fs;
        let ts = tau_scale.clamp(0.55, 1.85);
        let lg = lo_gain_scale.clamp(0.55, 1.75);
        self.modes = [
            WoodModalResonator::new(1680.0, 0.011 * ts, 1.15 * lg, sr),
            WoodModalResonator::new(2320.0, 0.013 * ts, 1.30 * lg, sr),
            WoodModalResonator::new(3140.0, 0.010 * ts, 0.95, sr),
            WoodModalResonator::new(4120.0, 0.0075 * ts, 0.72, sr),
            WoodModalResonator::new(5380.0, 0.0055 * ts, 0.48, sr),
            WoodModalResonator::new(6850.0, 0.0040 * ts, 0.28, sr),
        ];
        self.hl_hi_scale = hi_scale.clamp(0.50, 1.85);
        self.hl_lp_scale = lp_scale.clamp(0.55, 1.75);
        self.hl_noise_scale = noise_scale.clamp(0.40, 1.80);
        self.hl_drive = (3.2 * drive_scale).clamp(1.5, 5.8);
    }

    /// 复位共振器状态。
    pub fn reset(&mut self) {
        for m in &mut self.modes {
            m.reset();
        }
        self.queue = ClapperBurstQueue::new();
        self.exc_env = 0.0;
        self.exc_lp = 0.0;
    }

    /// 单手执板轻击（清脆利落）。
    pub fn strike(&mut self, velocity: f32) {
        let v = velocity.clamp(0.05, 1.4);
        self.brightness = (0.45 + 0.60 * v).clamp(0.40, 1.20);
        self.queue.schedule(0, 0, v);
        // 极轻微的 0.65 ms 双片轻合回弹
        let d1 = (0.00065 * self.fs) as u32;
        self.queue.schedule(1, d1, v * 0.18);
    }

    /// 歌板装饰性“双点/花板”击节（间隔约 42 ms 的轻重双击）。
    pub fn strike_double(&mut self, velocity: f32) {
        let v = velocity.clamp(0.05, 1.4);
        self.brightness = (0.45 + 0.60 * v).clamp(0.40, 1.20);
        self.queue.schedule(0, 0, v * 0.62);
        let d_second = (0.042 * self.fs) as u32;
        self.queue.schedule(1, d_second, v);
    }

    /// 渲染单采样立体声输出（零堆分配）。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let trig = self.queue.tick();
        if trig > 0.0 {
            self.exc_env = (self.exc_env + trig * 1.25).min(2.0);
        }
        let noise = self.rng.next_bipolar();
        let raw_exc = trig * 1.65 + self.exc_env * (0.40 + 0.60 * self.hl_noise_scale * noise);
        self.exc_env *= self.exc_decay;
        let lp_a = ((0.42 + 0.34 * self.brightness) * self.hl_lp_scale).clamp(0.30, 0.90);
        self.exc_lp += lp_a * (raw_exc - self.exc_lp);

        let mut sum_l = 0.0_f32;
        let mut sum_r = 0.0_f32;
        for (i, m) in self.modes.iter_mut().enumerate() {
            let hi_scale = if i >= 3 {
                self.brightness * self.hl_hi_scale
            } else {
                1.0
            };
            let y = m.process(self.exc_lp) * hi_scale;
            if i % 2 == 0 {
                sum_l += y;
                sum_r += y * 0.92;
            } else {
                sum_l += y * 0.92;
                sum_r += y;
            }
        }
        let sat_l = 0.90 * libm::tanhf((sum_l * self.hl_drive) / 0.90);
        let sat_r = 0.90 * libm::tanhf((sum_r * self.hl_drive) / 0.90);
        (self.dc_l.process(sat_l), self.dc_r.process(sat_r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tang_paiban_and_geban_render_clean_distinct_wood_transients() {
        let fs = 48_000.0_f32;
        let mut pb = TangPaibanEngine::new(fs);
        let mut gb = TangGebanEngine::new(fs);

        pb.strike_accent(1.0, true);
        gb.strike(1.0);

        let mut pb_pk = 0.0_f32;
        let mut gb_pk = 0.0_f32;
        let mut pb_zc = 0usize;
        let mut gb_zc = 0usize;
        let mut pb_prev = 0.0_f32;
        let mut gb_prev = 0.0_f32;

        for _ in 0..4800 {
            let (pl, pr) = pb.process_sample();
            let (gl, gr) = gb.process_sample();
            assert!(pl.is_finite() && pr.is_finite() && gl.is_finite() && gr.is_finite());
            let pm = 0.5 * (pl + pr);
            let gm = 0.5 * (gl + gr);
            pb_pk = pb_pk.max(pm.abs());
            gb_pk = gb_pk.max(gm.abs());
            if (pm >= 0.0 && pb_prev < 0.0) || (pm < 0.0 && pb_prev >= 0.0) {
                pb_zc += 1;
            }
            if (gm >= 0.0 && gb_prev < 0.0) || (gm < 0.0 && gb_prev >= 0.0) {
                gb_zc += 1;
            }
            pb_prev = pm;
            gb_prev = gm;
        }
        assert!(pb_pk > 0.15 && pb_pk < 0.98, "Paiban peak={pb_pk}");
        assert!(gb_pk > 0.15 && gb_pk < 0.98, "Geban peak={gb_pk}");
        // 歌板音高应明显高于拍板
        assert!(
            gb_zc > pb_zc,
            "Expected Geban ZCR ({gb_zc}) > Paiban ZCR ({pb_zc})"
        );
    }
}
