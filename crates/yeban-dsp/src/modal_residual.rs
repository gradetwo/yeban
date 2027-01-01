//! # 实测模态包络 + 音高对齐残差层合成器（`YMR1` 格式）
//!
//! 复现 ElectricPipa 的核心混合合成架构：
//! - 每条锚点音包含最多 28 个实测正弦模态（含独立初始相位与分段线性振幅包络），
//!   使用正交旋转振子 `(cos, sin)` 零分配推进；
//! - 叠加音高对齐的宽带瞬态/琴体残差层（`recording - modal_reconstruction`），
//!   补齐纯解析正弦合成难以还原的指甲/丝弦触感与木腔辐射空气感；
//! - 全部数据以紧凑 `YMR1` 小端二进制静态嵌入，运行时零堆分配、纯 `libm`、无 `unsafe`。

/// `YMR1` 文件头魔数。
const YMR1_MAGIC: &[u8; 4] = b"YMR1";
/// `YMR1` 文件头字节长度。
const YMR1_HEADER_BYTES: usize = 16;
/// 模态参考时间轴采样率（Hz，与 ElectricPipa `clean.json` 对齐）。
const REF_SAMPLE_RATE: f64 = 48_000.0;
/// 单个声部允许的最大正弦模态数。
pub const MR_MAX_MODES: usize = 28;
/// 声部默认最大生命周期（参考帧数，8 秒 @ 48 kHz）。
const MAX_LIFE_FRAMES: f64 = 384_000.0;
/// 末尾淡出起始参考帧（384_000 - 2_400）。
const TAIL_FADE_START: f64 = 381_600.0;
/// 末尾淡出长度（参考帧）。
const TAIL_FADE_LEN: f64 = 2_400.0;

/// 琵琶实测 `YMR1` 锚点包（来自 ElectricPipa 10 个全音域实测锚点，32 kHz 残差）。
pub static PIPA_YMR1: &[u8] = include_bytes!("data/pipa_ymr1.bin");

/// 古琴实测 `YMR1` 锚点包（从真实古琴丝弦拨音提取的 28 模态 + 宽带残差）。
pub static GUQIN_YMR1: &[u8] = include_bytes!("data/guqin_ymr1.bin");

#[inline]
fn read_u16_le(data: &[u8], off: usize) -> Option<u16> {
    let b = data.get(off..off + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

#[inline]
fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    let b = data.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[inline]
fn read_f32_le(data: &[u8], off: usize) -> Option<f32> {
    let b = data.get(off..off + 4)?;
    Some(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[inline]
fn read_i16_le(data: &[u8], off: usize) -> i16 {
    if off + 2 <= data.len() {
        i16::from_le_bytes([data[off], data[off + 1]])
    } else {
        0
    }
}

/// 解析后的 `YMR1` 头部摘要。
#[derive(Debug, Clone, Copy)]
struct YmrHeader {
    num_anchors: usize,
    residual_sr: f64,
    total_res_samples: usize,
    res_pool_off: usize,
}

/// 遍历锚点元数据时的单个锚点位置描述。
#[derive(Debug, Clone, Copy)]
struct AnchorSpan {
    f0_hz: f32,
    gain: f32,
    res_scale: f32,
    res_offset: usize,
    res_len: usize,
    num_modes: usize,
    modes_off: usize,
}

fn parse_header_and_pool(data: &[u8]) -> Option<YmrHeader> {
    if data.len() < YMR1_HEADER_BYTES || &data[0..4] != YMR1_MAGIC {
        return None;
    }
    let num_anchors = usize::from(read_u16_le(data, 4)?);
    let residual_sr = f64::from(read_u16_le(data, 6)?);
    let total_res_samples = read_u32_le(data, 8)? as usize;
    let res_bytes = total_res_samples.checked_mul(2)?;
    if data.len() < YMR1_HEADER_BYTES + res_bytes || num_anchors == 0 || residual_sr <= 0.0 {
        return None;
    }
    let res_pool_off = data.len() - res_bytes;
    Some(YmrHeader {
        num_anchors,
        residual_sr,
        total_res_samples,
        res_pool_off,
    })
}

fn find_nearest_anchor(data: &[u8], header: &YmrHeader, target_hz: f32) -> Option<AnchorSpan> {
    let mut off = YMR1_HEADER_BYTES;
    let mut best: Option<(f32, AnchorSpan)> = None;
    let safe_hz = target_hz.max(20.0);
    let ln_target = libm::logf(safe_hz);

    for _ in 0..header.num_anchors {
        let f0_hz = read_f32_le(data, off)?;
        let gain = read_f32_le(data, off + 4)?;
        let res_scale = read_f32_le(data, off + 8)?;
        let res_offset = read_u32_le(data, off + 12)? as usize;
        let res_len = read_u32_le(data, off + 16)? as usize;
        let num_modes = usize::from(read_u16_le(data, off + 20)?);
        let modes_off = off + 24;
        if res_offset.saturating_add(res_len) > header.total_res_samples {
            return None;
        }
        let mut cursor = modes_off;
        for _ in 0..num_modes {
            let num_points = usize::from(read_u16_le(data, cursor + 8)?);
            cursor = cursor
                .checked_add(12)?
                .checked_add(num_points.checked_mul(8)?)?;
        }
        if cursor > header.res_pool_off {
            return None;
        }
        let span = AnchorSpan {
            f0_hz,
            gain,
            res_scale,
            res_offset,
            res_len,
            num_modes,
            modes_off,
        };
        let dist = (ln_target - libm::logf(f0_hz.max(20.0))).abs();
        match best {
            Some((best_d, _)) if dist >= best_d => {}
            _ => best = Some((dist, span)),
        }
        off = cursor;
    }

    best.map(|(_, span)| span)
}

#[inline]
fn smoothstep(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// 零堆分配的实测模态 + 音高对齐残差单声部（支持琵琶推拉弦、打音、回滑音与每周期有机揉弦）。
#[derive(Debug, Clone)]
pub struct ModalResidualVoice {
    pack: &'static [u8],
    active: bool,
    releasing: bool,
    sample_rate: f64,
    pos: f64,
    pos_step: f64,
    res_pool_off: usize,
    res_offset: usize,
    res_len: usize,
    res_pos: f64,
    res_step: f64,
    res_scale: f32,
    modal_gain: f32,
    vel: f32,
    damp: f32,
    damp_coeff: f32,
    mode_count: usize,
    osc_x: [f32; MR_MAX_MODES],
    osc_y: [f32; MR_MAX_MODES],
    base_omega: [f32; MR_MAX_MODES],
    cos_step: [f32; MR_MAX_MODES],
    sin_step: [f32; MR_MAX_MODES],
    pts_off: [usize; MR_MAX_MODES],
    pts_len: [u16; MR_MAX_MODES],
    seg_idx: [u16; MR_MAX_MODES],
    mode_active: [bool; MR_MAX_MODES],
    // 琵琶推拉弦 / 倚音 / 打音 / 回滑音 / 每周期有机揉弦与 CC 表达
    pending_grace: Option<(f32, f32)>,
    grace_active: bool,
    grace_start_semis: f32,
    grace_elapsed_sec: f32,
    grace_dur_sec: f32,
    grace_hold_frac: f32,
    tap_active: bool,
    tap_semis: f32,
    tap_elapsed_sec: f32,
    tap_dur_sec: f32,
    turn_active: bool,
    turn_dip_semis: f32,
    turn_elapsed_sec: f32,
    turn_dur_sec: f32,
    note_age_sec: f32,
    vib_phase: f32,
    vib_rate_hz: f32,
    vib_depth_semi: f32,
    vib_cycle_depth_mul: f32,
    vib_cycle_rate_mul: f32,
    vib_depth_smooth: f32,
    vib_rate_smooth: f32,
    expr_target: f32,
    expr_smooth: f32,
    vib_scale_target: f32,
    vib_scale_smooth: f32,
    porta_scale: f32,
    ctrl_countdown: u8,
    last_pitch_ratio: f32,
    rng: u32,
    last_out: f32,
    declick_offset: f32,
    declick_coeff: f32,
}

impl Default for ModalResidualVoice {
    fn default() -> Self {
        Self::new()
    }
}

impl ModalResidualVoice {
    /// 构造空闲声部。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pack: &[],
            active: false,
            releasing: false,
            sample_rate: 48_000.0,
            pos: 0.0,
            pos_step: 1.0,
            res_pool_off: 0,
            res_offset: 0,
            res_len: 0,
            res_pos: 0.0,
            res_step: 1.0,
            res_scale: 0.0,
            modal_gain: 1.0,
            vel: 0.0,
            damp: 1.0,
            damp_coeff: 0.999,
            mode_count: 0,
            osc_x: [0.0; MR_MAX_MODES],
            osc_y: [0.0; MR_MAX_MODES],
            base_omega: [0.0; MR_MAX_MODES],
            cos_step: [1.0; MR_MAX_MODES],
            sin_step: [0.0; MR_MAX_MODES],
            pts_off: [0; MR_MAX_MODES],
            pts_len: [0; MR_MAX_MODES],
            seg_idx: [0; MR_MAX_MODES],
            mode_active: [false; MR_MAX_MODES],
            pending_grace: None,
            grace_active: false,
            grace_start_semis: 0.0,
            grace_elapsed_sec: 0.0,
            grace_dur_sec: 0.08,
            grace_hold_frac: 0.08,
            tap_active: false,
            tap_semis: 2.0,
            tap_elapsed_sec: 0.0,
            tap_dur_sec: 0.045,
            turn_active: false,
            turn_dip_semis: -1.5,
            turn_elapsed_sec: 0.0,
            turn_dur_sec: 0.18,
            note_age_sec: 0.0,
            vib_phase: 0.0,
            vib_rate_hz: 5.0,
            vib_depth_semi: 0.14,
            vib_cycle_depth_mul: 1.0,
            vib_cycle_rate_mul: 1.0,
            vib_depth_smooth: 1.0,
            vib_rate_smooth: 1.0,
            expr_target: 1.0,
            expr_smooth: 1.0,
            vib_scale_target: 1.0,
            vib_scale_smooth: 1.0,
            porta_scale: 1.0,
            ctrl_countdown: 0,
            last_pitch_ratio: 1.0,
            rng: 0x6C8E_9CF5,
            last_out: 0.0,
            declick_offset: 0.0,
            declick_coeff: 0.988,
        }
    }

    /// 触发一个指定 `YMR1` 锚点包的音符（零堆分配）。
    pub fn trigger(
        &mut self,
        pack: &'static [u8],
        sample_rate: f32,
        target_hz: f32,
        velocity_norm: f32,
        damp_sec: f32,
    ) -> bool {
        let Some(header) = parse_header_and_pool(pack) else {
            self.active = false;
            return false;
        };
        let Some(anchor) = find_nearest_anchor(pack, &header, target_hz) else {
            self.active = false;
            return false;
        };

        let sr = f64::from(sample_rate.max(crate::MIN_SAMPLE_RATE));
        let ratio =
            (f64::from(target_hz.max(20.0)) / f64::from(anchor.f0_hz.max(20.0))).clamp(0.25, 4.0);

        self.pack = pack;
        self.active = true;
        self.releasing = false;
        self.sample_rate = sr;
        self.pos = 0.0;
        self.pos_step = REF_SAMPLE_RATE / sr;
        self.res_pool_off = header.res_pool_off;
        self.res_offset = anchor.res_offset;
        self.res_len = anchor.res_len;
        if self.active && self.last_out.abs() > 1e-5 {
            self.declick_offset = self.last_out;
            self.declick_coeff = libm::exp(-1.0 / (sr * 0.0020)) as f32;
        }
        self.res_pos = 0.0;
        self.res_step = (header.residual_sr / sr) * ratio;
        self.res_scale = anchor.res_scale;
        self.modal_gain = anchor.gain;
        self.vel = velocity_norm.clamp(0.0, 1.0);
        self.damp = 1.0;
        let damp_s = f64::from(damp_sec.clamp(0.002, 2.0));
        self.damp_coeff = libm::exp(-1.0 / (sr * damp_s)) as f32;

        let count = anchor.num_modes.min(MR_MAX_MODES);
        self.mode_count = count;
        let mut cursor = anchor.modes_off;
        let nyquist_guard = sr * 0.46;

        for m in 0..count {
            let Some(hz) = read_f32_le(pack, cursor) else {
                self.mode_active[m] = false;
                continue;
            };
            let Some(phase) = read_f32_le(pack, cursor + 4) else {
                self.mode_active[m] = false;
                continue;
            };
            let Some(num_pts) = read_u16_le(pack, cursor + 8) else {
                self.mode_active[m] = false;
                continue;
            };
            let pts_start = cursor + 12;
            cursor = pts_start + usize::from(num_pts) * 8;

            let shifted_hz = f64::from(hz) * ratio;
            if shifted_hz <= 0.0 || shifted_hz >= nyquist_guard || num_pts == 0 {
                self.mode_active[m] = false;
                self.pts_off[m] = pts_start;
                self.pts_len[m] = num_pts;
                self.seg_idx[m] = 0;
                continue;
            }
            let omega = core::f64::consts::TAU * shifted_hz / sr;
            let ph = f64::from(phase);
            self.osc_x[m] = libm::cos(ph) as f32;
            self.osc_y[m] = libm::sin(ph) as f32;
            self.base_omega[m] = omega as f32;
            self.cos_step[m] = libm::cos(omega) as f32;
            self.sin_step[m] = libm::sin(omega) as f32;
            self.pts_off[m] = pts_start;
            self.pts_len[m] = num_pts;
            self.seg_idx[m] = 0;
            self.mode_active[m] = true;
        }
        self.note_age_sec = 0.0;
        self.vib_phase = 0.0;
        self.tap_active = false;
        self.turn_active = false;
        self.ctrl_countdown = 0;
        self.last_pitch_ratio = 1.0;
        let r1 = self.next_noise();
        let r2 = self.next_noise();
        self.vib_cycle_depth_mul = (1.0 + 0.18 * r1).clamp(0.80, 1.18);
        self.vib_cycle_rate_mul = (1.0 + 0.12 * r2).clamp(0.87, 1.14);
        self.vib_depth_smooth = self.vib_cycle_depth_mul;
        self.vib_rate_smooth = self.vib_cycle_rate_mul;
        if let Some((g_semis, g_ms)) = self.pending_grace.take() {
            self.grace_start_semis = g_semis.clamp(-5.0, 5.0);
            self.grace_dur_sec = (g_ms * 0.001 * self.porta_scale).clamp(0.035, 0.28);
            self.grace_hold_frac = if g_semis.abs() >= 1.5 { 0.12 } else { 0.04 };
            self.grace_elapsed_sec = 0.0;
            self.grace_active = true;
        } else {
            self.grace_active = false;
        }
        true
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        ((x >> 8) as f32) * (1.0 / 8_388_608.0) - 1.0
    }

    /// 为下一次拨弦预置琵琶推拉弦/前倚音滑音（`grace_semis` 为半音偏移，`grace_ms` 为滑行时长）。
    #[inline]
    pub fn set_next_grace_slide(&mut self, grace_semis: f32, grace_ms: f32) {
        self.pending_grace = Some((grace_semis.clamp(-5.0, 5.0), grace_ms.clamp(35.0, 240.0)));
    }

    /// 在当前琵琶余韵中触发左手“打音/带起”。
    #[inline]
    pub fn trigger_finger_tap(&mut self, semis: f32, dur_ms: f32) {
        if !self.active {
            return;
        }
        self.tap_semis = semis.clamp(0.5, 4.0);
        self.tap_dur_sec = (dur_ms * 0.001).clamp(0.025, 0.095);
        self.tap_elapsed_sec = 0.0;
        self.tap_active = true;
    }

    /// 在当前琵琶尾段触发克制回滑音/推拉叹息。
    #[inline]
    pub fn trigger_tail_turn(&mut self, dip_semis: f32, dur_ms: f32) {
        if !self.active {
            return;
        }
        self.turn_dip_semis = if dip_semis.abs() < 0.2 {
            -1.4
        } else {
            dip_semis.clamp(-3.5, 3.5)
        };
        self.turn_dur_sec = (dur_ms * 0.001).clamp(0.09, 0.34);
        self.turn_elapsed_sec = 0.0;
        self.turn_active = true;
    }

    /// 实时调节表达动态倍率（MIDI CC11 映射）。
    #[inline]
    pub fn set_expression(&mut self, scale: f32) {
        self.expr_target = scale.clamp(0.20, 1.30);
    }

    /// 实时调节琵琶揉弦深度倍率（MIDI CC1 映射）。
    #[inline]
    pub fn set_vibrato_scale(&mut self, scale: f32) {
        self.vib_scale_target = scale.clamp(0.0, 2.0);
    }

    /// 实时调节推拉滑音时长倍率（MIDI CC5 映射）。
    #[inline]
    pub fn set_portamento_scale(&mut self, scale: f32) {
        self.porta_scale = scale.clamp(0.40, 2.40);
    }

    /// 触发平滑止音释放。
    #[inline]
    pub fn note_off(&mut self) {
        self.releasing = true;
    }

    /// 立即清空声部状态。
    #[inline]
    pub fn reset(&mut self) {
        self.active = false;
        self.releasing = false;
        self.mode_count = 0;
    }

    /// 当前声部是否仍在发声。
    #[inline]
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    fn sample_mode_env(&mut self, m: usize, pos_f: f64) -> f32 {
        let len = usize::from(self.pts_len[m]);
        if len == 0 {
            return 0.0;
        }
        let base = self.pts_off[m];
        let mut idx = usize::from(self.seg_idx[m]);
        while idx + 1 < len {
            let next_frame = read_u32_le(self.pack, base + (idx + 1) * 8).unwrap_or(u32::MAX);
            if pos_f >= f64::from(next_frame) {
                idx += 1;
            } else {
                break;
            }
        }
        self.seg_idx[m] = idx as u16;
        let f0 = f64::from(read_u32_le(self.pack, base + idx * 8).unwrap_or(0));
        let l0 = read_f32_le(self.pack, base + idx * 8 + 4).unwrap_or(0.0);
        if idx + 1 >= len {
            return 0.0;
        }
        let f1 = f64::from(read_u32_le(self.pack, base + (idx + 1) * 8).unwrap_or(0));
        let l1 = read_f32_le(self.pack, base + (idx + 1) * 8 + 4).unwrap_or(0.0);
        let span = f1 - f0;
        if span <= 1e-6 {
            return l1;
        }
        let t = ((pos_f - f0) / span).clamp(0.0, 1.0) as f32;
        l0 + (l1 - l0) * t
    }

    /// 逐样本生成单声道浮点输出（零分配）。
    #[inline]
    pub fn next_sample(&mut self) -> f32 {
        if !self.active {
            return 0.0;
        }
        let pos = self.pos;
        if pos >= MAX_LIFE_FRAMES {
            self.active = false;
            return 0.0;
        }

        // 0. 实时琵琶推拉弦 / 打音 / 回滑音 / 每周期有机揉弦与 CC 表达（每 16 样本更新一次模态角频率）
        let inv_sr = (1.0 / self.sample_rate) as f32;
        self.note_age_sec += inv_sr;
        let cc_k = (26.0 * inv_sr).clamp(0.0002, 0.05);
        self.expr_smooth += (self.expr_target - self.expr_smooth) * cc_k;
        self.vib_scale_smooth += (self.vib_scale_target - self.vib_scale_smooth) * cc_k;

        let mut mod_semis = 0.0_f32;
        let mut vib_duck = 1.0_f32;
        if self.grace_active {
            self.grace_elapsed_sec += inv_sr;
            let raw_u = (self.grace_elapsed_sec / self.grace_dur_sec.max(0.01)).clamp(0.0, 1.0);
            let hold = self.grace_hold_frac.clamp(0.0, 0.30);
            let glide_u = if raw_u <= hold {
                0.0
            } else {
                ((raw_u - hold) / (1.0 - hold)).clamp(0.0, 1.0)
            };
            mod_semis += self.grace_start_semis * (1.0 - smoothstep(glide_u));
            vib_duck *= 1.0 - 0.90 * (4.0 * glide_u * (1.0 - glide_u));
            if raw_u >= 1.0 {
                self.grace_active = false;
            }
        }
        if self.tap_active {
            self.tap_elapsed_sec += inv_sr;
            let u = (self.tap_elapsed_sec / self.tap_dur_sec.max(0.015)).clamp(0.0, 1.0);
            let shape = if u < 0.22 {
                smoothstep(u / 0.22)
            } else if u < 0.48 {
                1.0
            } else {
                1.0 - smoothstep((u - 0.48) / 0.52)
            };
            mod_semis += self.tap_semis * shape;
            vib_duck *= 1.0 - 0.85 * shape;
            if u >= 1.0 {
                self.tap_active = false;
            }
        }
        if self.turn_active {
            self.turn_elapsed_sec += inv_sr;
            let u = (self.turn_elapsed_sec / self.turn_dur_sec.max(0.06)).clamp(0.0, 1.0);
            let shape = if u < 0.55 {
                smoothstep(u / 0.55)
            } else {
                1.0 - 0.45 * smoothstep((u - 0.55) / 0.45)
            };
            mod_semis += self.turn_dip_semis * shape;
            vib_duck *= 1.0 - 0.78 * smoothstep(u);
            if u >= 1.0 {
                self.turn_active = false;
            }
        }
        // 琵琶仅在延音超过 0.18s 且 CC1 激活时施加柔和揉弦（默认 CC1=64 -> 细腻微揉）
        if self.note_age_sec > 0.18 && self.vib_scale_smooth > 0.02 {
            let vib_k = (12.0 * inv_sr).clamp(0.0001, 0.05);
            self.vib_depth_smooth += (self.vib_cycle_depth_mul - self.vib_depth_smooth) * vib_k;
            self.vib_rate_smooth += (self.vib_cycle_rate_mul - self.vib_rate_smooth) * vib_k;
            self.vib_phase +=
                core::f32::consts::TAU * self.vib_rate_hz * self.vib_rate_smooth * inv_sr;
            if self.vib_phase >= core::f32::consts::TAU {
                self.vib_phase -= core::f32::consts::TAU;
                let rd = self.next_noise();
                let rr = self.next_noise();
                self.vib_cycle_depth_mul = (1.0 + 0.18 * rd).clamp(0.80, 1.18);
                self.vib_cycle_rate_mul = (1.0 + 0.12 * rr).clamp(0.87, 1.14);
            }
            let ramp = smoothstep(((self.note_age_sec - 0.18) / 0.25).min(1.0));
            let s = libm::sinf(self.vib_phase);
            mod_semis += self.vib_depth_semi
                * ramp
                * vib_duck
                * self.vib_depth_smooth
                * self.vib_scale_smooth
                * (s + 0.25 * (0.5 * (1.0 + s) - 0.5));
        }

        if self.ctrl_countdown == 0 {
            self.ctrl_countdown = 15;
            let ratio = if mod_semis.abs() > 1e-4 {
                libm::powf(2.0, mod_semis / 12.0).clamp(0.5, 2.0)
            } else {
                1.0
            };
            if (ratio - self.last_pitch_ratio).abs() > 1e-4 {
                self.last_pitch_ratio = ratio;
                let nyq = (core::f32::consts::PI * 0.92).min(3.0);
                for m in 0..self.mode_count {
                    if !self.mode_active[m] {
                        continue;
                    }
                    let w = (self.base_omega[m] * ratio).min(nyq);
                    self.cos_step[m] = libm::cosf(w);
                    self.sin_step[m] = libm::sinf(w);
                }
            }
        } else {
            self.ctrl_countdown -= 1;
        }

        // 1. 模态正交振子组求和（严格复现 ElectricPipa 推进方式）
        let mut modal_sum = 0.0_f32;
        for m in 0..self.mode_count {
            if !self.mode_active[m] {
                continue;
            }
            let x = self.osc_x[m];
            let y = self.osc_y[m];
            let env = self.sample_mode_env(m, pos);
            modal_sum += x * env;
            let cs = self.cos_step[m];
            let sn = self.sin_step[m];
            self.osc_x[m] = x * cs - y * sn;
            self.osc_y[m] = x * sn + y * cs;
        }

        // 2. 起音淡入（线性 96 帧 + sin^2 96 帧）与 8 秒末尾淡出
        let mut env_gate = 1.0_f32;
        if pos < 96.0 {
            env_gate = (pos / 95.0) as f32;
        } else if pos < 192.0 {
            let s = libm::sin(pos * core::f64::consts::PI / 382.0) as f32;
            env_gate = s * s;
        }
        if pos >= TAIL_FADE_START {
            env_gate *= ((MAX_LIFE_FRAMES - pos) / TAIL_FADE_LEN).max(0.0) as f32;
        }

        // 3. 音高对齐残差层线性插值读取
        let mut res_sample = 0.0_f32;
        if self.res_len > 1 && self.res_pos < (self.res_len - 1) as f64 {
            let i0 = self.res_pos as usize;
            let frac = (self.res_pos - i0 as f64) as f32;
            let b0 = self.res_pool_off + (self.res_offset + i0) * 2;
            let s0 = f32::from(read_i16_le(self.pack, b0));
            let s1 = f32::from(read_i16_le(self.pack, b0 + 2));
            res_sample = (s0 + (s1 - s0) * frac) * self.res_scale;
            self.res_pos += self.res_step;
        }

        if self.releasing {
            self.damp *= self.damp_coeff;
            if self.damp < 1e-4 {
                self.active = false;
            }
        }

        self.pos += self.pos_step;
        let out = (modal_sum * self.modal_gain * env_gate + res_sample)
            * self.vel
            * self.damp
            * self.expr_smooth;
        let mut y = out;
        if self.declick_offset.abs() > 1e-6 {
            y += self.declick_offset;
            self.declick_offset *= self.declick_coeff;
        } else {
            self.declick_offset = 0.0;
        }
        // 奇对称柔和饱和替换硬 clamp(-1, 1)
        let sat = 0.98 * libm::tanhf(y / 0.98);
        self.last_out = sat;
        sat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipa_pack_parses_and_renders_energy() {
        let mut v = ModalResidualVoice::new();
        assert!(v.trigger(PIPA_YMR1, 48_000.0, 220.0, 0.9, 0.008));
        let mut peak = 0.0_f32;
        let mut rms_sq = 0.0_f32;
        let n = 48_000;
        for _ in 0..n {
            let s = v.next_sample();
            assert!(s.is_finite());
            peak = peak.max(s.abs());
            rms_sq += s * s;
        }
        let rms = (rms_sq / n as f32).sqrt();
        assert!(peak > 0.1, "pipa peak too low: {peak}");
        assert!(rms > 0.02, "pipa rms too low: {rms}");
    }

    #[test]
    fn guqin_pack_parses_and_renders_energy() {
        let mut v = ModalResidualVoice::new();
        assert!(v.trigger(GUQIN_YMR1, 48_000.0, 146.83, 0.9, 0.18));
        let mut peak = 0.0_f32;
        let mut rms_sq = 0.0_f32;
        let n = 48_000;
        for _ in 0..n {
            let s = v.next_sample();
            assert!(s.is_finite());
            peak = peak.max(s.abs());
            rms_sq += s * s;
        }
        let rms = (rms_sq / n as f32).sqrt();
        assert!(peak > 0.1, "guqin peak too low: {peak}");
        assert!(rms > 0.02, "guqin rms too low: {rms}");
    }

    #[test]
    fn pitch_shifting_and_release_terminate_cleanly() {
        let mut v = ModalResidualVoice::new();
        assert!(v.trigger(PIPA_YMR1, 48_000.0, 440.0, 0.8, 0.006));
        for _ in 0..4800 {
            let _ = v.next_sample();
        }
        v.note_off();
        for _ in 0..48_000 {
            let _ = v.next_sample();
            if !v.is_active() {
                break;
            }
        }
        assert!(!v.is_active());
    }

    #[test]
    fn modal_residual_pipa_repluck_zero_step_click_and_soft_sat() {
        let mut v = ModalResidualVoice::new();
        assert!(v.trigger(PIPA_YMR1, 48_000.0, 220.0, 1.0, 0.25));
        let mut prev = 0.0_f32;
        let mut boundary_jump = 0.0_f32;
        let mut peak = 0.0_f32;
        for i in 0..8000 {
            if i == 2400 {
                assert!(v.trigger(PIPA_YMR1, 48_000.0, 329.63, 1.0, 0.25));
            }
            let y = v.next_sample();
            peak = peak.max(y.abs());
            if i == 2400 {
                boundary_jump = (y - prev).abs();
            }
            prev = y;
        }
        assert!(
            peak < 0.98,
            "ElectricPipa clipped at 0.98 ceiling: peak={peak}"
        );
        assert!(
            boundary_jump < 0.12,
            "ElectricPipa active re-pluck step click too large: |dx|={boundary_jump:.4}"
        );
    }
}
