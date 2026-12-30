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

/// 零堆分配的实测模态 + 音高对齐残差单声部。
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
    cos_step: [f32; MR_MAX_MODES],
    sin_step: [f32; MR_MAX_MODES],
    pts_off: [usize; MR_MAX_MODES],
    pts_len: [u16; MR_MAX_MODES],
    seg_idx: [u16; MR_MAX_MODES],
    mode_active: [bool; MR_MAX_MODES],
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
            cos_step: [1.0; MR_MAX_MODES],
            sin_step: [0.0; MR_MAX_MODES],
            pts_off: [0; MR_MAX_MODES],
            pts_len: [0; MR_MAX_MODES],
            seg_idx: [0; MR_MAX_MODES],
            mode_active: [false; MR_MAX_MODES],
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
            self.cos_step[m] = libm::cos(omega) as f32;
            self.sin_step[m] = libm::sin(omega) as f32;
            self.pts_off[m] = pts_start;
            self.pts_len[m] = num_pts;
            self.seg_idx[m] = 0;
            self.mode_active[m] = true;
        }
        true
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
        let out = (modal_sum * self.modal_gain * env_gate + res_sample) * self.vel * self.damp;
        out.clamp(-1.0, 1.0)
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
}
