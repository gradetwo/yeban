//! 几百字节参数律音色建模（Heuristic Learning Timbre Laws）。
//!
//! 受启发式学习（*Heuristic Learning*）思想启发，将乐器物理建模参数与合成器立体声链路
//! 压缩为 **66–72 字节** 确定性 ASCII 参数律：
//! - [`ModalTimbreLaw`]（72 字节）：驱动 [`ModalInstrumentVoice`]，在 64 模态耦合共振器基础上
//!   集成动态张力起音弯音、带通机械瞬态激励（琴槌毛毡/指甲拨弦/松香弓噪）、速度耦合非对称
//!   桥码非线性泛音、三峰共鸣箱 + 三抽头木腔早期反射网络与三弦拍频立体声微空间；
//! - [`SynthTimbreGenome`]（66 字节）：确定性解码为 [`PolySynthParams`] 并驱动立体声
//!   [`SynthTimbreStage`]（模拟温暖饱和 + 空气高频架 + 双相 BBD 模拟合唱 + 三抽头立体声微空间）。
//!
//! 全部逐样本路径零堆分配、无锁、纯 `libm` 确定性浮点运算。

use crate::coupled_strings::CoupledGuzhengEngine;
use crate::coupled_western::{
    CoupledBronzeBellEngine, CoupledChamberCelloEngine, CoupledConcertGrandEngine,
    CoupledConcertTimpaniEngine, CoupledNylonGuitarEngine, CoupledRhodesTineEngine,
    CoupledRosewoodMarimbaEngine,
};
use crate::math::{fast_tanh_pade76, flush_denormal, sanitise_sample_rate};
use crate::modal::{ModalExcitation, ModalModel, ModalParams, ModalVoice};
use crate::oscillator::LfoWave;
use crate::polysynth::{LfoTarget, OscSettings, PolySynthParams};

/// `ModalTimbreLaw` 紧凑 ASCII 编码长度（字节）。
pub const MODAL_LAW_BYTES: usize = 72;

/// `SynthTimbreGenome` 紧凑 ASCII 编码长度（字节）。
pub const SYNTH_GENOME_BYTES: usize = 66;

/// URL/代码安全的 64 字符编码表（6 bit/字节）。
const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// 紧凑参数律解码错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimbreLawError {
    /// 长度与协议字节数不匹配。
    InvalidLength {
        /// 期望字节数。
        expected: usize,
        /// 实际字节数。
        actual: usize,
    },
    /// 魔数前缀不合法。
    InvalidHeader,
    /// 包含非 Base64-URL 字符。
    InvalidCharacter(u8),
    /// 枚举标记越界。
    InvalidTag(u8),
    /// 校验和不匹配。
    ChecksumMismatch,
}

#[inline]
fn encode_u6(v: u8) -> u8 {
    B64_ALPHABET[(v & 0x3F) as usize]
}

#[inline]
fn decode_u6(c: u8) -> Result<u8, TimbreLawError> {
    match c {
        b'A'..=b'Z' => Ok(c - b'A'),
        b'a'..=b'z' => Ok(c - b'a' + 26),
        b'0'..=b'9' => Ok(c - b'0' + 52),
        b'-' => Ok(62),
        b'_' => Ok(63),
        other => Err(TimbreLawError::InvalidCharacter(other)),
    }
}

#[inline]
fn encode_u12(norm: f32) -> [u8; 2] {
    let clamped = if norm.is_finite() {
        norm.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let q = libm::roundf(clamped * 4095.0) as u32;
    let q = q.min(4095);
    [encode_u6((q >> 6) as u8), encode_u6((q & 0x3F) as u8)]
}

#[inline]
fn decode_u12(hi: u8, lo: u8) -> Result<f32, TimbreLawError> {
    let h = u32::from(decode_u6(hi)?);
    let l = u32::from(decode_u6(lo)?);
    Ok(((h << 6) | l) as f32 / 4095.0)
}

#[inline]
fn fnv1a_24(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for &b in bytes {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h & 0x00FF_FFFF
}

#[inline]
fn encode_checksum(bytes: &[u8]) -> [u8; 4] {
    let h = fnv1a_24(bytes);
    [
        encode_u6(((h >> 18) & 0x3F) as u8),
        encode_u6(((h >> 12) & 0x3F) as u8),
        encode_u6(((h >> 6) & 0x3F) as u8),
        encode_u6((h & 0x3F) as u8),
    ]
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn log_map(norm: f32, min_v: f32, max_v: f32) -> f32 {
    let n = norm.clamp(0.0, 1.0);
    min_v * libm::powf(max_v / min_v, n)
}

#[inline]
fn log_unmap(val: f32, min_v: f32, max_v: f32) -> f32 {
    let v = val.clamp(min_v, max_v);
    (libm::logf(v / min_v) / libm::logf(max_v / min_v)).clamp(0.0, 1.0)
}

#[inline]
fn lin_map(norm: f32, min_v: f32, max_v: f32) -> f32 {
    min_v + (max_v - min_v) * norm.clamp(0.0, 1.0)
}

#[inline]
fn lin_unmap(val: f32, min_v: f32, max_v: f32) -> f32 {
    ((val - min_v) / (max_v - min_v)).clamp(0.0, 1.0)
}

#[inline]
fn log_lerp(a: f32, b: f32, t: f32) -> f32 {
    let a = a.max(1.0e-6);
    let b = b.max(1.0e-6);
    a * libm::powf(b / a, t.clamp(0.0, 1.0))
}

#[inline]
fn read_frac_ring<const N: usize>(ring: &[f32; N], write_pos: usize, delay: f32) -> f32 {
    let mask = N - 1;
    let d = delay.clamp(1.0, (N - 3) as f32);
    let di = d as usize;
    let frac = d - di as f32;
    let i0 = (write_pos + N - di) & mask;
    let i1 = (write_pos + N - di - 1) & mask;
    ring[i0] + (ring[i1] - ring[i0]) * frac
}

/// 72 字节物理建模乐器参数律。
///
/// 在 64 模态耦合共振器基础上显式编码七类真实声学律：
/// 1. 音区衰减律：`ζ(f₀) = ζ₀ · (f₀ / C4)^γ`（高音比低音自然收得更快）；
/// 2. 力度→亮度与力度→硬度律（轻奏温润、强奏清亮）；
/// 3. 真实起音张力微弯音包络（拨弦/定音鼓起音瞬间偏高并自然回落）；
/// 4. 带通机械瞬态层（琴槌毛毡敲击 / 指甲拨弦 / 弓毛松香噪）；
/// 5. 速度耦合非对称桥码非线性泛音（电钢 bark / 钢琴强奏金属感 / 提琴松香颗粒）；
/// 6. 固定频率三峰共鸣箱 + 三抽头木腔/空气早期反射网络；
/// 7. 三弦拍频与立体声共鸣体微展宽。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModalTimbreLaw {
    /// 模态几何模型（弦 / 梁 / 膜 / 板）。
    pub model: ModalModel,
    /// 激励器类型（噪声拨弦 / 槌击 / 连续弓弦）。
    pub exciter: ModalExcitation,
    /// 中央 C 参考基础阻尼比 ζ₀（`0.0002..=0.08`）。
    pub damping_base: f32,
    /// 高阶模态阻尼斜率 ζ₁（`0.00005..=0.06`）。
    pub damping_slope: f32,
    /// 音区阻尼指数 γ（`0.0..=1.5`；`0` 为全音区等阻尼，`0.6..=1.1` 贴近真琴）。
    pub register_decay_exp: f32,
    /// 归一化形状参数（`0..=1`；弦=刚度，梁=混合比，膜/板=长宽比）。
    pub shape_param: f32,
    /// 一维或二维 X 激励位置（`0.03..=0.50`）。
    pub excitation_x: f32,
    /// 一维或二维 X 拾音位置（`0.05..=0.50`）。
    pub pickup_x: f32,
    /// 二维 Y 激励位置（`0.05..=0.50`）。
    pub excitation_y: f32,
    /// 二维 Y 拾音位置（`0.05..=0.50`）。
    pub pickup_y: f32,
    /// 基准泛音频谱倾斜指数 α（`0.15..=2.60`，越大越温暖柔和）。
    pub spectral_tilt: f32,
    /// 力度对频谱倾斜的调制量（`0.0..=1.40`，强奏降低倾斜、提亮泛音）。
    pub vel_to_tilt: f32,
    /// 激励脉宽（以 48 kHz 计的帧数，`8..=1200`）。
    pub exciter_frames: f32,
    /// 基准激励硬度或噪声衰减度（`0.02..=0.98`）。
    pub exciter_hardness: f32,
    /// 力度对激励硬度的调制量（`0.0..=0.85`）。
    pub vel_to_hardness: f32,
    /// 双共振器耦合强度（`0.0..=0.20`）。
    pub coupling: f32,
    /// 第二共振器频率比（`0.5..=4.0`）。
    pub coupling_ratio: f32,
    /// 共鸣箱主共振峰频率（Hz，`80..=1200`）。
    pub body_f1_hz: f32,
    /// 共鸣箱主共振峰 Q 值（`0.5..=8.0`）。
    pub body_q1: f32,
    /// 共鸣箱主共振峰增益（dB，`-12..=14`）。
    pub body_g1_db: f32,
    /// 共鸣箱次共振峰频率（Hz，`400..=5500`）。
    pub body_f2_hz: f32,
    /// 共鸣箱次共振峰 Q 值（`0.5..=8.0`）。
    pub body_q2: f32,
    /// 共鸣箱次共振峰增益（dB，`-12..=14`）。
    pub body_g2_db: f32,
    /// 空气/毛毡高频架转折频率（Hz，`1200..=12000`）。
    pub high_shelf_hz: f32,
    /// 空气/毛毡高频架增益（dB，`-18..=6`）。
    pub high_shelf_db: f32,
    /// 立体声共鸣体微展宽（`0.0..=1.0`）。
    pub stereo_width: f32,
    /// 输出响度微调（dB，`-12..=12`）。
    pub output_trim_db: f32,
    /// 起音张力弯音幅度（音分，`-40..=80`；起音瞬间偏高并在 ~28 ms 内平滑回落）。
    pub attack_pitch_cents: f32,
    /// 机械瞬态层混入比例（`0.0..=0.85`；琴槌敲击/拨片刮擦/弓毛松香）。
    pub transient_mix: f32,
    /// 机械瞬态带通中心频率（Hz，`250..=7500`）。
    pub transient_hz: f32,
    /// 速度耦合非对称桥码/音叉非线性驱动（`0.0..=1.0`）。
    pub bark_drive: f32,
    /// 三抽头木腔/空气早期反射混入比例（`0.0..=0.75`）。
    pub body_air_mix: f32,
    /// 三弦拍频与立体声微和声深度（`0.0..=1.0`）。
    pub unison_shimmer: f32,
    /// 共鸣箱第三高频木质/金属明亮度共振峰频率（Hz，`1500..=7500`）。
    pub body_f3_hz: f32,
}

impl ModalTimbreLaw {
    /// 将参数律编码为固定 72 字节确定性 ASCII 串（含 4 字节校验和）。
    #[must_use]
    pub fn encode_ascii(&self) -> [u8; MODAL_LAW_BYTES] {
        let mut out = [0u8; MODAL_LAW_BYTES];
        out[0] = b'M';
        out[1] = b'2';
        out[2] = match self.model {
            ModalModel::String => b'S',
            ModalModel::Beam => b'B',
            ModalModel::Membrane => b'M',
            ModalModel::Plate => b'P',
        };
        out[3] = match self.exciter {
            ModalExcitation::NoiseBurst => b'N',
            ModalExcitation::Mallet => b'M',
            ModalExcitation::Bowed => b'B',
        };

        let norms: [f32; 32] = [
            log_unmap(self.damping_base, 0.0002, 0.08),
            log_unmap(self.damping_slope, 0.00005, 0.06),
            lin_unmap(self.register_decay_exp, 0.0, 1.5),
            self.shape_param.clamp(0.0, 1.0),
            lin_unmap(self.excitation_x, 0.03, 0.50),
            lin_unmap(self.pickup_x, 0.05, 0.50),
            lin_unmap(self.excitation_y, 0.05, 0.50),
            lin_unmap(self.pickup_y, 0.05, 0.50),
            lin_unmap(self.spectral_tilt, 0.15, 2.60),
            lin_unmap(self.vel_to_tilt, 0.0, 1.40),
            log_unmap(self.exciter_frames, 8.0, 1200.0),
            lin_unmap(self.exciter_hardness, 0.02, 0.98),
            lin_unmap(self.vel_to_hardness, 0.0, 0.85),
            lin_unmap(self.coupling, 0.0, 0.20),
            log_unmap(self.coupling_ratio, 0.5, 4.0),
            log_unmap(self.body_f1_hz, 80.0, 1200.0),
            lin_unmap(self.body_q1, 0.5, 8.0),
            lin_unmap(self.body_g1_db, -12.0, 14.0),
            log_unmap(self.body_f2_hz, 400.0, 5500.0),
            lin_unmap(self.body_q2, 0.5, 8.0),
            lin_unmap(self.body_g2_db, -12.0, 14.0),
            log_unmap(self.high_shelf_hz, 1200.0, 12000.0),
            lin_unmap(self.high_shelf_db, -18.0, 6.0),
            self.stereo_width.clamp(0.0, 1.0),
            lin_unmap(self.output_trim_db, -12.0, 12.0),
            lin_unmap(self.attack_pitch_cents, -40.0, 80.0),
            lin_unmap(self.transient_mix, 0.0, 0.85),
            log_unmap(self.transient_hz, 250.0, 7500.0),
            self.bark_drive.clamp(0.0, 1.0),
            lin_unmap(self.body_air_mix, 0.0, 0.75),
            self.unison_shimmer.clamp(0.0, 1.0),
            log_unmap(self.body_f3_hz, 1500.0, 7500.0),
        ];

        for (i, &n) in norms.iter().enumerate() {
            let pair = encode_u12(n);
            out[4 + i * 2] = pair[0];
            out[5 + i * 2] = pair[1];
        }
        let csum = encode_checksum(&out[..68]);
        out[68..72].copy_from_slice(&csum);
        out
    }

    /// 编码为 ASCII `String`（离线保存/展示用，不在实时路径调用）。
    #[must_use]
    pub fn encode_string(&self) -> String {
        let bytes = self.encode_ascii();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// 从 72 字节 ASCII 串确定性解码参数律并验证校验和。
    pub fn decode_ascii(code: &str) -> Result<Self, TimbreLawError> {
        let b = code.as_bytes();
        if b.len() != MODAL_LAW_BYTES {
            return Err(TimbreLawError::InvalidLength {
                expected: MODAL_LAW_BYTES,
                actual: b.len(),
            });
        }
        if b[0] != b'M' || b[1] != b'2' {
            return Err(TimbreLawError::InvalidHeader);
        }
        let expected_csum = encode_checksum(&b[..68]);
        if b[68..72] != expected_csum {
            return Err(TimbreLawError::ChecksumMismatch);
        }
        let model = match b[2] {
            b'S' => ModalModel::String,
            b'B' => ModalModel::Beam,
            b'M' => ModalModel::Membrane,
            b'P' => ModalModel::Plate,
            other => return Err(TimbreLawError::InvalidTag(other)),
        };
        let exciter = match b[3] {
            b'N' => ModalExcitation::NoiseBurst,
            b'M' => ModalExcitation::Mallet,
            b'B' => ModalExcitation::Bowed,
            other => return Err(TimbreLawError::InvalidTag(other)),
        };

        let mut n = [0.0_f32; 32];
        for (i, dst) in n.iter_mut().enumerate() {
            *dst = decode_u12(b[4 + i * 2], b[5 + i * 2])?;
        }

        Ok(Self {
            model,
            exciter,
            damping_base: log_map(n[0], 0.0002, 0.08),
            damping_slope: log_map(n[1], 0.00005, 0.06),
            register_decay_exp: lin_map(n[2], 0.0, 1.5),
            shape_param: n[3],
            excitation_x: lin_map(n[4], 0.03, 0.50),
            pickup_x: lin_map(n[5], 0.05, 0.50),
            excitation_y: lin_map(n[6], 0.05, 0.50),
            pickup_y: lin_map(n[7], 0.05, 0.50),
            spectral_tilt: lin_map(n[8], 0.15, 2.60),
            vel_to_tilt: lin_map(n[9], 0.0, 1.40),
            exciter_frames: log_map(n[10], 8.0, 1200.0),
            exciter_hardness: lin_map(n[11], 0.02, 0.98),
            vel_to_hardness: lin_map(n[12], 0.0, 0.85),
            coupling: lin_map(n[13], 0.0, 0.20),
            coupling_ratio: log_map(n[14], 0.5, 4.0),
            body_f1_hz: log_map(n[15], 80.0, 1200.0),
            body_q1: lin_map(n[16], 0.5, 8.0),
            body_g1_db: lin_map(n[17], -12.0, 14.0),
            body_f2_hz: log_map(n[18], 400.0, 5500.0),
            body_q2: lin_map(n[19], 0.5, 8.0),
            body_g2_db: lin_map(n[20], -12.0, 14.0),
            high_shelf_hz: log_map(n[21], 1200.0, 12000.0),
            high_shelf_db: lin_map(n[22], -18.0, 6.0),
            stereo_width: n[23],
            output_trim_db: lin_map(n[24], -12.0, 12.0),
            attack_pitch_cents: lin_map(n[25], -40.0, 80.0),
            transient_mix: lin_map(n[26], 0.0, 0.85),
            transient_hz: log_map(n[27], 250.0, 7500.0),
            bark_drive: n[28],
            body_air_mix: lin_map(n[29], 0.0, 0.75),
            unison_shimmer: n[30],
            body_f3_hz: log_map(n[31], 1500.0, 7500.0),
        })
    }

    /// 4 维感知宏快调（零分配，`< 1 µs`）：无需理解 32 个物理参数即可直观塑形。
    ///
    /// 每个宏范围为 `-1.0..=1.0`（`0.0` 保持原音色）：
    /// - `brightness`：整体明亮度（协同调整频谱倾斜、高频架与高频阻尼斜率）；
    /// - `warmth`：共鸣箱暖度、木腔空气感与非对称温暖泛音；
    /// - `hardness`：起音硬度、机械瞬态清晰度与桥码颗粒感；
    /// - `decay`：余振长短与腔体空间尾韵。
    #[must_use]
    pub fn adapt_macros(&self, brightness: f32, warmth: f32, hardness: f32, decay: f32) -> Self {
        let br = brightness.clamp(-1.0, 1.0);
        let wa = warmth.clamp(-1.0, 1.0);
        let ha = hardness.clamp(-1.0, 1.0);
        let de = decay.clamp(-1.0, 1.0);

        let mut out = *self;
        out.spectral_tilt = (out.spectral_tilt - br * 0.55 + wa * 0.20).clamp(0.15, 2.60);
        out.high_shelf_db = (out.high_shelf_db + br * 6.0 - wa * 2.0).clamp(-18.0, 6.0);
        out.damping_slope =
            (out.damping_slope * libm::powf(2.0, -br * 0.7 - de * 0.8)).clamp(0.00005, 0.06);
        out.damping_base = (out.damping_base * libm::powf(2.2, -de)).clamp(0.0002, 0.08);
        out.body_g1_db = (out.body_g1_db + wa * 4.5).clamp(-12.0, 14.0);
        out.body_air_mix = (out.body_air_mix + wa * 0.16 + de * 0.14).clamp(0.0, 0.75);
        out.exciter_hardness = (out.exciter_hardness + ha * 0.35 - wa * 0.12).clamp(0.02, 0.98);
        out.exciter_frames = (out.exciter_frames * libm::powf(2.0, -ha * 0.65)).clamp(8.0, 1200.0);
        out.transient_mix = (out.transient_mix + ha * 0.22).clamp(0.0, 0.85);
        out.bark_drive = (out.bark_drive + ha * 0.20 + wa * 0.12).clamp(0.0, 1.0);
        out
    }

    /// 在两种物理建模乐器之间连续变形（`t = 0.0` 为 `a`，`t = 1.0` 为 `b`）。
    #[must_use]
    pub fn morph(a: &Self, b: &Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            model: if t < 0.5 { a.model } else { b.model },
            exciter: if t < 0.5 { a.exciter } else { b.exciter },
            damping_base: log_lerp(a.damping_base, b.damping_base, t),
            damping_slope: log_lerp(a.damping_slope, b.damping_slope, t),
            register_decay_exp: lerp(a.register_decay_exp, b.register_decay_exp, t),
            shape_param: lerp(a.shape_param, b.shape_param, t),
            excitation_x: lerp(a.excitation_x, b.excitation_x, t),
            pickup_x: lerp(a.pickup_x, b.pickup_x, t),
            excitation_y: lerp(a.excitation_y, b.excitation_y, t),
            pickup_y: lerp(a.pickup_y, b.pickup_y, t),
            spectral_tilt: lerp(a.spectral_tilt, b.spectral_tilt, t),
            vel_to_tilt: lerp(a.vel_to_tilt, b.vel_to_tilt, t),
            exciter_frames: log_lerp(a.exciter_frames, b.exciter_frames, t),
            exciter_hardness: lerp(a.exciter_hardness, b.exciter_hardness, t),
            vel_to_hardness: lerp(a.vel_to_hardness, b.vel_to_hardness, t),
            coupling: lerp(a.coupling, b.coupling, t),
            coupling_ratio: log_lerp(a.coupling_ratio, b.coupling_ratio, t),
            body_f1_hz: log_lerp(a.body_f1_hz, b.body_f1_hz, t),
            body_q1: lerp(a.body_q1, b.body_q1, t),
            body_g1_db: lerp(a.body_g1_db, b.body_g1_db, t),
            body_f2_hz: log_lerp(a.body_f2_hz, b.body_f2_hz, t),
            body_q2: lerp(a.body_q2, b.body_q2, t),
            body_g2_db: lerp(a.body_g2_db, b.body_g2_db, t),
            high_shelf_hz: log_lerp(a.high_shelf_hz, b.high_shelf_hz, t),
            high_shelf_db: lerp(a.high_shelf_db, b.high_shelf_db, t),
            stereo_width: lerp(a.stereo_width, b.stereo_width, t),
            output_trim_db: lerp(a.output_trim_db, b.output_trim_db, t),
            attack_pitch_cents: lerp(a.attack_pitch_cents, b.attack_pitch_cents, t),
            transient_mix: lerp(a.transient_mix, b.transient_mix, t),
            transient_hz: log_lerp(a.transient_hz, b.transient_hz, t),
            bark_drive: lerp(a.bark_drive, b.bark_drive, t),
            body_air_mix: lerp(a.body_air_mix, b.body_air_mix, t),
            unison_shimmer: lerp(a.unison_shimmer, b.unison_shimmer, t),
            body_f3_hz: log_lerp(a.body_f3_hz, b.body_f3_hz, t),
        }
    }

    /// 按音高与力度导出当次触发的底层 [`ModalParams`] 与频谱倾斜指数。
    #[must_use]
    pub fn resolve_note_params(&self, f0_hz: f32, velocity: u8) -> (ModalParams, f32) {
        let vel_norm = (f32::from(velocity.clamp(1, 127)) / 127.0).clamp(0.0, 1.0);
        // 音区阻尼律：围绕中央 C (261.63 Hz) 按 f0^gamma 缩放，高音收尾更利落。
        let f_ratio = (f0_hz.max(20.0) / 261.6256).clamp(0.125, 16.0);
        let reg_scale = libm::powf(f_ratio, self.register_decay_exp);
        let damping = (self.damping_base * reg_scale).clamp(0.0001, 0.25);
        let damping_slope = (self.damping_slope * libm::sqrtf(reg_scale)).clamp(0.00002, 0.20);

        let stiffness = if self.model == ModalModel::String {
            if self.shape_param <= 0.01 {
                0.0
            } else {
                libm::powf(10.0, -5.0 + 3.0 * self.shape_param)
            }
        } else {
            0.0
        };
        let mix = if self.model == ModalModel::Beam {
            self.shape_param.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let aspect = if matches!(self.model, ModalModel::Membrane | ModalModel::Plate) {
            0.4 + 2.6 * self.shape_param.clamp(0.0, 1.0)
        } else {
            1.0
        };

        // 力度→亮度律：vel=0.5 附近取基准 tilt，强奏压低 tilt 释放高频泛音。
        let eff_tilt = (self.spectral_tilt + (0.65 - vel_norm) * self.vel_to_tilt).clamp(0.1, 3.0);

        let params = ModalParams {
            damping,
            damping_slope,
            stiffness,
            mix,
            aspect,
            excitation_x: self.excitation_x.clamp(0.03, 0.50),
            pickup_x: self.pickup_x.clamp(0.05, 0.50),
            excitation_y: self.excitation_y.clamp(0.05, 0.50),
            pickup_y: self.pickup_y.clamp(0.05, 0.50),
            coupling: self.coupling.clamp(0.0, 0.20),
            coupling_ratio: self.coupling_ratio.clamp(0.5, 4.0),
        };
        (params, eff_tilt)
    }
}

/// 轻量二阶滤波器（RBJ Peaking / Bandpass / High-Shelf / Low-Shelf / High-Pass，转置直接 II 型）。
#[derive(Debug, Clone, Copy)]
struct BodyBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl BodyBiquad {
    const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    fn set_peaking(&mut self, sr: f32, freq_hz: f32, q: f32, gain_db: f32) {
        if gain_db.abs() < 0.05 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let f = freq_hz.clamp(20.0, sr * 0.45);
        let q = q.clamp(0.3, 12.0);
        let a = libm::powf(10.0, gain_db.clamp(-18.0, 18.0) / 40.0);
        let w0 = core::f32::consts::TAU * (f / sr);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q);
        let inv_a0 = 1.0 / (1.0 + alpha / a);
        self.b0 = (1.0 + alpha * a) * inv_a0;
        self.b1 = (-2.0 * cos) * inv_a0;
        self.b2 = (1.0 - alpha * a) * inv_a0;
        self.a1 = (-2.0 * cos) * inv_a0;
        self.a2 = (1.0 - alpha / a) * inv_a0;
    }

    fn set_bandpass(&mut self, sr: f32, freq_hz: f32, q: f32) {
        let f = freq_hz.clamp(40.0, sr * 0.44);
        let q = q.clamp(0.5, 10.0);
        let w0 = core::f32::consts::TAU * (f / sr);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q);
        let inv_a0 = 1.0 / (1.0 + alpha);
        self.b0 = alpha * inv_a0;
        self.b1 = 0.0;
        self.b2 = -alpha * inv_a0;
        self.a1 = (-2.0 * cos) * inv_a0;
        self.a2 = (1.0 - alpha) * inv_a0;
    }

    fn set_high_shelf(&mut self, sr: f32, freq_hz: f32, gain_db: f32) {
        if gain_db.abs() < 0.05 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let f = freq_hz.clamp(200.0, sr * 0.45);
        let a = libm::powf(10.0, gain_db.clamp(-24.0, 12.0) / 40.0);
        let w0 = core::f32::consts::TAU * (f / sr);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin * 0.5 * libm::sqrtf(2.0);
        let two_sqrt_a_alpha = 2.0 * libm::sqrtf(a) * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cos + two_sqrt_a_alpha;
        let inv_a0 = 1.0 / a0;
        self.b0 = a * ((a + 1.0) + (a - 1.0) * cos + two_sqrt_a_alpha) * inv_a0;
        self.b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos) * inv_a0;
        self.b2 = a * ((a + 1.0) + (a - 1.0) * cos - two_sqrt_a_alpha) * inv_a0;
        self.a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos) * inv_a0;
        self.a2 = ((a + 1.0) - (a - 1.0) * cos - two_sqrt_a_alpha) * inv_a0;
    }

    fn set_low_shelf(&mut self, sr: f32, freq_hz: f32, gain_db: f32) {
        if gain_db.abs() < 0.05 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let f = freq_hz.clamp(30.0, sr * 0.25);
        let a = libm::powf(10.0, gain_db.clamp(-18.0, 12.0) / 40.0);
        let w0 = core::f32::consts::TAU * (f / sr);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin * 0.5 * libm::sqrtf(2.0);
        let two_sqrt_a_alpha = 2.0 * libm::sqrtf(a) * alpha;
        let a0 = (a + 1.0) + (a - 1.0) * cos + two_sqrt_a_alpha;
        let inv_a0 = 1.0 / a0;
        self.b0 = a * ((a + 1.0) - (a - 1.0) * cos + two_sqrt_a_alpha) * inv_a0;
        self.b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos) * inv_a0;
        self.b2 = a * ((a + 1.0) - (a - 1.0) * cos - two_sqrt_a_alpha) * inv_a0;
        self.a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos) * inv_a0;
        self.a2 = ((a + 1.0) + (a - 1.0) * cos - two_sqrt_a_alpha) * inv_a0;
    }

    fn set_highpass(&mut self, sr: f32, freq_hz: f32) {
        let f = freq_hz.clamp(10.0, sr * 0.2);
        let w0 = core::f32::consts::TAU * (f / sr);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin * 0.5 * libm::sqrtf(2.0);
        let inv_a0 = 1.0 / (1.0 + alpha);
        self.b0 = ((1.0 + cos) * 0.5) * inv_a0;
        self.b1 = -(1.0 + cos) * inv_a0;
        self.b2 = ((1.0 + cos) * 0.5) * inv_a0;
        self.a1 = (-2.0 * cos) * inv_a0;
        self.a2 = (1.0 - alpha) * inv_a0;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = flush_denormal(self.b1 * x - self.a1 * y + self.z2);
        self.z2 = flush_denormal(self.b2 * x - self.a2 * y);
        y
    }
}

/// 起音张力弯音延迟线长度（256 样本）。
const PITCH_BEND_RING_LEN: usize = 256;
/// 木腔/空气三抽头早期反射环形缓冲长度（1024 样本，覆盖 48 kHz 下 ~21 ms）。
const BODY_CAVITY_RING_LEN: usize = 1024;
/// 三弦拍频与立体声微空间环形缓冲长度（512 样本，覆盖 48 kHz 下 ~10.6 ms）。
const UNISON_RING_LEN: usize = 512;

/// 8 件工厂物理建模乐器的耦合声学路由标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoupledModalInstrument {
    /// 音乐会大钢琴（三弦同音合唱 + 频散钢弦 + 12 模态云杉音板）。
    ConcertGrand,
    /// 尼龙古典吉他（双极化尼龙弦波导 + 10 模态古典箱体）。
    NylonGuitar,
    /// 古筝（直接复用已标定 `CoupledGuzhengEngine` 双极化丝弦 + 36 模态桐木箱）。
    GuzhengSilk,
    /// 紫檀马林巴（拱切紫檀木条 + 铝制共鸣管）。
    RosewoodMarimba,
    /// Rhodes 电钢琴（音叉钢条 + 偏心电磁拾音器非线性吠音）。
    RhodesTine,
    /// 室内乐大提琴（Helmholtz 粘滑弓弦波导 + F 孔 A0/B1/琴码峰腔体）。
    ChamberCello,
    /// 西洋青铜钟（16 模态钟琴小三度泛音列 + 双峰拍频）。
    BronzeBell,
    /// 音乐会定音鼓（12 模态圆形鼓膜 + 封闭铜锅空气负载）。
    ConcertTimpani,
}

/// 识别工厂 8 件 [`ModalTimbreLaw`]（对 `adapt_macros` 4 维宏微调免疫）。
#[must_use]
pub fn identify_coupled_modal(law: &ModalTimbreLaw) -> Option<CoupledModalInstrument> {
    const TABLE: &[(
        ModalModel,
        ModalExcitation,
        f32,
        f32,
        CoupledModalInstrument,
    )] = &[
        (
            ModalModel::String,
            ModalExcitation::Mallet,
            132.94,
            1275.70,
            CoupledModalInstrument::ConcertGrand,
        ),
        (
            ModalModel::String,
            ModalExcitation::NoiseBurst,
            87.36,
            530.45,
            CoupledModalInstrument::NylonGuitar,
        ),
        (
            ModalModel::String,
            ModalExcitation::NoiseBurst,
            600.85,
            2504.57,
            CoupledModalInstrument::GuzhengSilk,
        ),
        (
            ModalModel::Beam,
            ModalExcitation::Mallet,
            255.35,
            1354.81,
            CoupledModalInstrument::RosewoodMarimba,
        ),
        (
            ModalModel::Beam,
            ModalExcitation::Mallet,
            211.06,
            1824.47,
            CoupledModalInstrument::RhodesTine,
        ),
        (
            ModalModel::String,
            ModalExcitation::Bowed,
            159.67,
            1634.27,
            CoupledModalInstrument::ChamberCello,
        ),
        (
            ModalModel::Plate,
            ModalExcitation::Mallet,
            564.64,
            4600.53,
            CoupledModalInstrument::BronzeBell,
        ),
        (
            ModalModel::Membrane,
            ModalExcitation::Mallet,
            114.18,
            444.27,
            CoupledModalInstrument::ConcertTimpani,
        ),
    ];
    for &(m, e, f1, f2, inst) in TABLE {
        if law.model == m
            && law.exciter == e
            && (law.body_f1_hz - f1).abs() < 1.5
            && (law.body_f2_hz - f2).abs() < 3.0
        {
            return Some(inst);
        }
    }
    None
}

// Inline engines keep audio-thread voices preallocated without heap indirection.
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
enum CoupledModalSlot {
    None,
    ConcertGrand(CoupledConcertGrandEngine),
    NylonGuitar(CoupledNylonGuitarEngine),
    GuzhengSilk(CoupledGuzhengEngine),
    RosewoodMarimba(CoupledRosewoodMarimbaEngine),
    RhodesTine(CoupledRhodesTineEngine),
    ChamberCello(CoupledChamberCelloEngine),
    BronzeBell(CoupledBronzeBellEngine),
    ConcertTimpani(CoupledConcertTimpaniEngine),
}

impl core::fmt::Debug for CoupledModalSlot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::None => f.write_str("CoupledModalSlot::None"),
            Self::ConcertGrand(_) => f.write_str("CoupledModalSlot::ConcertGrand"),
            Self::NylonGuitar(_) => f.write_str("CoupledModalSlot::NylonGuitar"),
            Self::GuzhengSilk(_) => f.write_str("CoupledModalSlot::GuzhengSilk"),
            Self::RosewoodMarimba(_) => f.write_str("CoupledModalSlot::RosewoodMarimba"),
            Self::RhodesTine(_) => f.write_str("CoupledModalSlot::RhodesTine"),
            Self::ChamberCello(_) => f.write_str("CoupledModalSlot::ChamberCello"),
            Self::BronzeBell(_) => f.write_str("CoupledModalSlot::BronzeBell"),
            Self::ConcertTimpani(_) => f.write_str("CoupledModalSlot::ConcertTimpani"),
        }
    }
}

impl CoupledModalSlot {
    fn matches(&self, inst: CoupledModalInstrument) -> bool {
        matches!(
            (self, inst),
            (Self::ConcertGrand(_), CoupledModalInstrument::ConcertGrand)
                | (Self::NylonGuitar(_), CoupledModalInstrument::NylonGuitar)
                | (Self::GuzhengSilk(_), CoupledModalInstrument::GuzhengSilk)
                | (
                    Self::RosewoodMarimba(_),
                    CoupledModalInstrument::RosewoodMarimba
                )
                | (Self::RhodesTine(_), CoupledModalInstrument::RhodesTine)
                | (Self::ChamberCello(_), CoupledModalInstrument::ChamberCello)
                | (Self::BronzeBell(_), CoupledModalInstrument::BronzeBell)
                | (
                    Self::ConcertTimpani(_),
                    CoupledModalInstrument::ConcertTimpani
                )
        )
    }

    fn new_for(inst: CoupledModalInstrument, sr: f32) -> Self {
        match inst {
            CoupledModalInstrument::ConcertGrand => {
                Self::ConcertGrand(CoupledConcertGrandEngine::new(sr))
            }
            CoupledModalInstrument::NylonGuitar => {
                Self::NylonGuitar(CoupledNylonGuitarEngine::new(sr))
            }
            CoupledModalInstrument::GuzhengSilk => Self::GuzhengSilk(CoupledGuzhengEngine::new(sr)),
            CoupledModalInstrument::RosewoodMarimba => {
                Self::RosewoodMarimba(CoupledRosewoodMarimbaEngine::new(sr))
            }
            CoupledModalInstrument::RhodesTine => {
                Self::RhodesTine(CoupledRhodesTineEngine::new(sr))
            }
            CoupledModalInstrument::ChamberCello => {
                Self::ChamberCello(CoupledChamberCelloEngine::new(sr))
            }
            CoupledModalInstrument::BronzeBell => {
                Self::BronzeBell(CoupledBronzeBellEngine::new(sr))
            }
            CoupledModalInstrument::ConcertTimpani => {
                Self::ConcertTimpani(CoupledConcertTimpaniEngine::new(sr))
            }
        }
    }

    fn note_on(&mut self, f0_hz: f32, vel_norm: f32) {
        match self {
            Self::None => {}
            Self::ConcertGrand(e) => e.note_on(f0_hz, vel_norm),
            Self::NylonGuitar(e) => e.pluck(f0_hz, vel_norm),
            Self::GuzhengSilk(e) => e.pluck(f0_hz, vel_norm),
            Self::RosewoodMarimba(e) => e.strike(f0_hz, vel_norm),
            Self::RhodesTine(e) => e.note_on(f0_hz, vel_norm),
            Self::ChamberCello(e) => {
                e.set_target_note(f0_hz, 0.015);
                e.set_bow(0.32 + 0.50 * vel_norm, 0.25 + 0.36 * vel_norm);
            }
            Self::BronzeBell(e) => e.strike(f0_hz, vel_norm),
            Self::ConcertTimpani(e) => e.strike(f0_hz, vel_norm),
        }
    }

    fn note_off(&mut self) {
        match self {
            Self::ConcertGrand(e) => e.note_off_all(),
            Self::RhodesTine(e) => e.note_off_all(),
            Self::ChamberCello(e) => e.set_bow(0.0, 0.0),
            _ => {}
        }
    }

    #[inline]
    fn set_pitch_ratio(&mut self, ratio: f32) {
        match self {
            Self::None => {}
            Self::ConcertGrand(e) => e.set_pitch_ratio(ratio),
            Self::NylonGuitar(e) => e.set_pitch_ratio(ratio),
            Self::GuzhengSilk(e) => e.set_pitch_ratio(ratio),
            Self::RosewoodMarimba(e) => e.set_pitch_ratio(ratio),
            Self::RhodesTine(e) => e.set_pitch_ratio(ratio),
            Self::ChamberCello(e) => e.set_pitch_ratio(ratio),
            Self::BronzeBell(e) => e.set_pitch_ratio(ratio),
            Self::ConcertTimpani(e) => e.set_pitch_ratio(ratio),
        }
    }

    #[inline]
    fn process_sample(&mut self) -> (f32, f32) {
        match self {
            Self::None => (0.0, 0.0),
            Self::ConcertGrand(e) => e.process_sample(),
            Self::NylonGuitar(e) => e.process_sample(),
            Self::GuzhengSilk(e) => {
                let (l, r) = e.process_sample();
                (l * 0.065, r * 0.065)
            }
            Self::RosewoodMarimba(e) => e.process_sample(),
            Self::RhodesTine(e) => e.process_sample(),
            Self::ChamberCello(e) => e.process_sample(),
            Self::BronzeBell(e) => e.process_sample(),
            Self::ConcertTimpani(e) => e.process_sample(),
        }
    }
}

/// 完整物理建模乐器声部：
/// 64 模态耦合共振器 + 动态起音张力弯音 + 带通机械瞬态层 + 速度耦合非对称桥码泛音
/// + 三峰共鸣箱 + 三抽头木腔早期反射 + 三弦拍频立体声微空间。
///
/// 逐样本路径 100% 零堆分配、无锁、纯 `libm`。
#[derive(Debug, Clone)]
pub struct ModalInstrumentVoice {
    voice: ModalVoice,
    // 动态起音张力弯音
    pitch_ring: [f32; PITCH_BEND_RING_LEN],
    pitch_pos: usize,
    pitch_env: f32,
    pitch_env_decay: f32,
    pitch_bend_span: f32,
    pitch_bend_positive: bool,
    // 带通机械瞬态激励层（敲击/拨片/松香）
    transient_bp: BodyBiquad,
    transient_rng: u32,
    transient_env: f32,
    transient_decay: f32,
    transient_gain: f32,
    bow_rosin_gain: f32,
    bow_held: bool,
    // 速度耦合非对称桥码非线性泛音
    bark_drive_eff: f32,
    bark_env: f32,
    bark_decay: f32,
    // 固定频率三峰共鸣箱 + 空气架
    dc_hp: BodyBiquad,
    body_f1: BodyBiquad,
    body_f2: BodyBiquad,
    body_f3: BodyBiquad,
    high_shelf: BodyBiquad,
    // 三抽头木腔早期反射网络（独立低通木质吸声反馈）
    cav_ring: [f32; BODY_CAVITY_RING_LEN],
    cav_pos: usize,
    cav_taps: [usize; 3],
    cav_lp: [f32; 3],
    body_air_mix: f32,
    // 三弦拍频微和声 + 立体声展宽
    uni_ring: [f32; UNISON_RING_LEN],
    uni_pos: usize,
    uni_lfo_phase: f32,
    uni_lfo_inc: f32,
    uni_base_l: f32,
    uni_base_r: f32,
    uni_mod_depth: f32,
    unison_shimmer: f32,
    stereo_width: f32,
    side_delay: usize,
    output_gain: f32,
    // 8 件工厂乐器耦合声学物理建模路由槽位
    coupled: Box<CoupledModalSlot>,
    coupled_sr: f32,
    coupled_active: bool,
}

impl ModalInstrumentVoice {
    /// 构造空闲乐器声部（配置期调用，不产生音频输出直到 `note_on`）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            voice: ModalVoice::idle(ModalExcitation::Mallet),
            pitch_ring: [0.0; PITCH_BEND_RING_LEN],
            pitch_pos: 0,
            pitch_env: 0.0,
            pitch_env_decay: 0.999,
            pitch_bend_span: 0.0,
            pitch_bend_positive: true,
            transient_bp: BodyBiquad::identity(),
            transient_rng: 0x1357_9BDF,
            transient_env: 0.0,
            transient_decay: 0.99,
            transient_gain: 0.0,
            bow_rosin_gain: 0.0,
            bow_held: false,
            bark_drive_eff: 0.0,
            bark_env: 0.0,
            bark_decay: 0.9995,
            dc_hp: BodyBiquad::identity(),
            body_f1: BodyBiquad::identity(),
            body_f2: BodyBiquad::identity(),
            body_f3: BodyBiquad::identity(),
            high_shelf: BodyBiquad::identity(),
            cav_ring: [0.0; BODY_CAVITY_RING_LEN],
            cav_pos: 0,
            cav_taps: [139, 317, 619],
            cav_lp: [0.0; 3],
            body_air_mix: 0.0,
            uni_ring: [0.0; UNISON_RING_LEN],
            uni_pos: 0,
            uni_lfo_phase: 0.0,
            uni_lfo_inc: 0.0001,
            uni_base_l: 168.0,
            uni_base_r: 252.0,
            uni_mod_depth: 18.0,
            unison_shimmer: 0.0,
            stereo_width: 0.25,
            side_delay: 24,
            output_gain: 1.0,
            coupled: Box::new(CoupledModalSlot::None),
            coupled_sr: 48_000.0,
            coupled_active: false,
        }
    }

    /// Reset all voice state in-place while reusing the pre-allocated coupled slot buffer (RT zero-alloc).
    pub fn reset(&mut self) {
        self.voice = ModalVoice::idle(ModalExcitation::Mallet);
        self.pitch_ring.fill(0.0);
        self.pitch_pos = 0;
        self.pitch_env = 0.0;
        self.pitch_env_decay = 0.999;
        self.pitch_bend_span = 0.0;
        self.pitch_bend_positive = true;
        self.transient_bp = BodyBiquad::identity();
        self.transient_rng = 0x1357_9BDF;
        self.transient_env = 0.0;
        self.transient_decay = 0.99;
        self.transient_gain = 0.0;
        self.bow_rosin_gain = 0.0;
        self.bow_held = false;
        self.bark_drive_eff = 0.0;
        self.bark_env = 0.0;
        self.bark_decay = 0.9995;
        self.dc_hp = BodyBiquad::identity();
        self.body_f1 = BodyBiquad::identity();
        self.body_f2 = BodyBiquad::identity();
        self.body_f3 = BodyBiquad::identity();
        self.high_shelf = BodyBiquad::identity();
        self.cav_ring.fill(0.0);
        self.cav_pos = 0;
        self.cav_taps = [139, 317, 619];
        self.cav_lp = [0.0; 3];
        self.body_air_mix = 0.0;
        self.uni_ring.fill(0.0);
        self.uni_pos = 0;
        self.uni_lfo_phase = 0.0;
        self.uni_lfo_inc = 0.0001;
        self.uni_base_l = 168.0;
        self.uni_base_r = 252.0;
        self.uni_mod_depth = 18.0;
        self.unison_shimmer = 0.0;
        self.stereo_width = 0.25;
        self.side_delay = 24;
        self.output_gain = 1.0;
        *self.coupled = CoupledModalSlot::None;
        self.coupled_sr = 48_000.0;
        self.coupled_active = false;
    }

    /// 以指定的 [`ModalTimbreLaw`] 触发 MIDI 音符（零堆分配）。
    pub fn note_on(&mut self, sample_rate: f32, law: &ModalTimbreLaw, midi_note: u8, velocity: u8) {
        let semitones = i32::from(midi_note) - 69;
        let f0 = 440.0 * libm::powf(2.0, semitones as f32 / 12.0);
        self.note_on_hz(sample_rate, law, f0, velocity);
    }

    /// 以指定的 [`ModalTimbreLaw`] 与基频触发音符（工厂 8 件自动路由至耦合声学引擎）。
    pub fn note_on_hz(&mut self, sample_rate: f32, law: &ModalTimbreLaw, f0_hz: f32, velocity: u8) {
        if let Some(inst) = identify_coupled_modal(law) {
            let sr = sanitise_sample_rate(sample_rate);
            let vel_norm = (f32::from(velocity.clamp(1, 127)) / 127.0).clamp(0.0, 1.0);
            let f0_eff = f0_hz.max(16.0);
            if !self.coupled.matches(inst) || (self.coupled_sr - sr).abs() > 1.0 {
                *self.coupled = CoupledModalSlot::new_for(inst, sr);
                self.coupled_sr = sr;
            }
            self.coupled.note_on(f0_eff, vel_norm);
            self.coupled_active = true;
            return;
        }
        self.coupled_active = false;
        self.note_on_hz_legacy(sample_rate, law, f0_hz, velocity);
    }

    /// 强制走旧版 64 模态 [`ModalVoice`] 路径触发音符（用于 A/B 对比与自定义变形参数律）。
    pub fn note_on_hz_legacy(
        &mut self,
        sample_rate: f32,
        law: &ModalTimbreLaw,
        f0_hz: f32,
        velocity: u8,
    ) {
        let sr = sanitise_sample_rate(sample_rate);
        let sr_scale = sr / 48_000.0;
        let vel_norm = (f32::from(velocity.clamp(1, 127)) / 127.0).clamp(0.0, 1.0);
        let f0_eff = f0_hz.max(16.0);

        let (params, eff_tilt) = law.resolve_note_params(f0_eff, velocity);

        // 依据采样率与力度自适应激励器形态。
        let eff_hardness =
            (law.exciter_hardness + (vel_norm - 0.5) * law.vel_to_hardness).clamp(0.02, 0.98);
        let frames_f = (law.exciter_frames * sr_scale * (1.25 - 0.5 * vel_norm)).clamp(4.0, 4096.0);
        let frames = frames_f as usize;
        let noise_decay = libm::powf(
            0.04 + 0.25 * (1.0 - eff_hardness),
            1.0 / frames.max(1) as f32,
        );

        self.voice.set_excitation(law.exciter);
        self.voice.set_noise_shape(frames, noise_decay);
        self.voice.set_mallet_shape(frames, eff_hardness);
        self.voice
            .note_on_hz_tilted(sr, law.model, f0_eff, velocity, &params, eff_tilt);

        // 1. 动态起音张力弯音：延迟指针以指数包络平滑回落，实现真实拨弦/定音鼓张力降音。
        self.pitch_ring.fill(0.0);
        self.pitch_pos = 0;
        let cents_eff = law.attack_pitch_cents * (0.25 + 0.75 * vel_norm);
        let tau_s = 0.026_f32;
        let tau_samples = (tau_s * sr).max(64.0);
        let ratio_delta = libm::powf(2.0, cents_eff.abs() / 1200.0) - 1.0;
        self.pitch_bend_span = (ratio_delta * tau_samples).min(160.0);
        self.pitch_bend_positive = cents_eff >= 0.0;
        self.pitch_env = if self.pitch_bend_span > 0.15 {
            1.0
        } else {
            0.0
        };
        self.pitch_env_decay = libm::expf(-1.0 / tau_samples);

        // 2. 带通机械瞬态激励层（琴槌敲击/拨弦指尖/弓毛松香）。
        let trans_hz = (law.transient_hz * (0.75 + 0.55 * vel_norm)).clamp(200.0, sr * 0.42);
        self.transient_bp.set_bandpass(sr, trans_hz, 2.0);
        self.transient_bp.reset();
        // 按基频与力度确定性播种噪声状态，确保相同音符比特级可复现。
        self.transient_rng =
            ((f0_eff.to_bits() ^ (u32::from(velocity) << 16)) | 1).wrapping_mul(0x9E37_79B9) | 1;
        let trans_tau_s = (0.004 + 0.014 * (1.0 - eff_hardness)).clamp(0.003, 0.022);
        self.transient_decay = libm::expf(-1.0 / (trans_tau_s * sr).max(16.0));
        self.transient_env = 1.0;
        self.transient_gain = law.transient_mix.clamp(0.0, 0.85) * vel_norm * 0.55;
        self.bow_held = law.exciter == ModalExcitation::Bowed;
        self.bow_rosin_gain = if self.bow_held {
            law.transient_mix.clamp(0.0, 0.85) * vel_norm * 0.065
        } else {
            0.0
        };

        // 3. 速度耦合非对称桥码/音叉非线性泛音。
        self.bark_drive_eff = law.bark_drive.clamp(0.0, 1.0) * (0.25 + 0.75 * vel_norm);
        self.bark_env = 1.0;
        self.bark_decay = libm::expf(-1.0 / (0.095 * sr).max(64.0));

        // 4. 固定频率三峰共鸣箱滤波链（不随音高移动，形成真实乐器腔体特征）。
        self.dc_hp.set_highpass(sr, 24.0);
        self.dc_hp.reset();
        self.body_f1
            .set_peaking(sr, law.body_f1_hz, law.body_q1, law.body_g1_db);
        self.body_f1.reset();
        self.body_f2
            .set_peaking(sr, law.body_f2_hz, law.body_q2, law.body_g2_db);
        self.body_f2.reset();
        let f3_gain = 2.0 + 3.5 * law.body_air_mix.clamp(0.0, 0.75);
        self.body_f3.set_peaking(sr, law.body_f3_hz, 2.4, f3_gain);
        self.body_f3.reset();
        self.high_shelf
            .set_high_shelf(sr, law.high_shelf_hz, law.high_shelf_db);
        self.high_shelf.reset();

        // 5. 三抽头木腔/空气早期反射网络（质数长度避免金属梳状周期）。
        self.cav_ring.fill(0.0);
        self.cav_pos = 0;
        self.cav_lp = [0.0; 3];
        self.cav_taps = [
            ((139.0 * sr_scale) as usize).clamp(32, BODY_CAVITY_RING_LEN - 4),
            ((317.0 * sr_scale) as usize).clamp(64, BODY_CAVITY_RING_LEN - 4),
            ((619.0 * sr_scale) as usize).clamp(128, BODY_CAVITY_RING_LEN - 4),
        ];
        self.body_air_mix = law.body_air_mix.clamp(0.0, 0.75);

        // 6. 三弦拍频与立体声共鸣体微空间。
        self.uni_ring.fill(0.0);
        self.uni_pos = 0;
        self.uni_lfo_phase = 0.0;
        self.uni_lfo_inc = core::f32::consts::TAU * 0.72 / sr;
        self.uni_base_l = (156.0 * sr_scale).clamp(24.0, (UNISON_RING_LEN - 48) as f32);
        self.uni_base_r = (238.0 * sr_scale).clamp(36.0, (UNISON_RING_LEN - 48) as f32);
        self.uni_mod_depth = (18.0 * sr_scale).clamp(2.0, 32.0);
        self.unison_shimmer = law.unison_shimmer.clamp(0.0, 1.0);
        self.stereo_width = law.stereo_width.clamp(0.0, 1.0);
        self.side_delay = ((12.0 + 38.0 * self.stereo_width) * sr_scale) as usize;
        self.side_delay = self.side_delay.clamp(4, UNISON_RING_LEN - 4);
        self.output_gain = libm::powf(10.0, law.output_trim_db.clamp(-12.0, 12.0) / 20.0);
    }

    /// 设置实时/离线连续弯音偏移（单位：音分 `±4800`，零堆分配）。
    #[inline]
    pub fn set_pitch_bend_cents(&mut self, cents: f32) {
        if self.coupled_active {
            let ratio = if cents.is_finite() && cents.abs() > 1e-4 {
                libm::powf(2.0, cents.clamp(-4800.0, 4800.0) / 1200.0)
            } else {
                1.0
            };
            self.coupled.set_pitch_ratio(ratio);
        } else {
            self.voice.set_pitch_bend_cents(cents);
        }
    }

    /// 释放连续激励或制音器（对耦合钢琴/电钢/大提琴平滑进入余振）。
    #[inline]
    pub fn note_off(&mut self) {
        if self.coupled_active {
            self.coupled.note_off();
            return;
        }
        self.note_off_legacy();
    }

    /// 强制释放旧版 `ModalVoice` 连续激励（用于 A/B 对比）。
    #[inline]
    pub fn note_off_legacy(&mut self) {
        self.bow_held = false;
        self.voice.note_off();
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        let mut x = self.transient_rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.transient_rng = x;
        ((x >> 8) as f32) * (1.0 / 8_388_608.0) - 1.0
    }

    /// 逐样本立体声处理（零分配、无锁、软限幅保护）。
    #[inline]
    pub fn process_stereo(&mut self) -> (f32, f32) {
        if self.coupled_active {
            let (l, r) = self.coupled.process_sample();
            return (
                if l.is_finite() { l } else { 0.0 },
                if r.is_finite() { r } else { 0.0 },
            );
        }
        self.process_stereo_legacy()
    }

    /// 强制走旧版 64 模态路径的逐样本立体声处理（用于 A/B 对比）。
    #[inline]
    pub fn process_stereo_legacy(&mut self) -> (f32, f32) {
        let raw_modal = self.voice.process();

        // 1. 动态起音张力弯音（写入延迟线并以指数回落偏移读取）。
        self.pitch_ring[self.pitch_pos] = raw_modal;
        let pitched = if self.pitch_bend_span > 0.15 {
            let d = if self.pitch_bend_positive {
                8.0 + self.pitch_bend_span * self.pitch_env
            } else {
                8.0 + self.pitch_bend_span * (1.0 - self.pitch_env)
            };
            self.pitch_env = flush_denormal(self.pitch_env * self.pitch_env_decay);
            read_frac_ring(&self.pitch_ring, self.pitch_pos, d)
        } else {
            raw_modal
        };
        self.pitch_pos = (self.pitch_pos + 1) & (PITCH_BEND_RING_LEN - 1);

        // 2. 机械瞬态层（敲击/拨弦/弓毛松香）注入共鸣箱前级。
        let trans_amp = self.transient_gain * self.transient_env
            + if self.bow_held {
                self.bow_rosin_gain
            } else {
                0.0
            };
        let trans = if trans_amp > 1e-6 {
            let n = self.next_noise();
            self.transient_bp.process(n) * trans_amp
        } else {
            0.0
        };
        self.transient_env = flush_denormal(self.transient_env * self.transient_decay);

        let mut x = pitched + trans;

        // 3. 速度耦合非对称桥码/音叉非线性泛音（生成偶次+奇次谐波，随后经 DC 高通去偏置）。
        if self.bark_drive_eff > 1e-4 {
            let d = self.bark_drive_eff * (0.28 + 0.72 * self.bark_env);
            let asym = x + 0.42 * d * x * x.abs();
            let drive = 1.0 + 1.9 * d;
            x = fast_tanh_pade76(asym * drive) / drive;
            self.bark_env = flush_denormal(self.bark_env * self.bark_decay);
        }

        // 4. 固定频率三峰共鸣箱 + 高频架。
        let x = self.dc_hp.process(x);
        let x = self.body_f1.process(x);
        let x = self.body_f2.process(x);
        let x = self.body_f3.process(x);
        let mono = self.high_shelf.process(x) * self.output_gain;

        // 5. 三抽头木腔/空气早期反射网络（立体声去相关反馈）。
        let mut cav_l = 0.0_f32;
        let mut cav_r = 0.0_f32;
        if self.body_air_mix > 1e-4 {
            let mask = BODY_CAVITY_RING_LEN - 1;
            let t0 = self.cav_ring[(self.cav_pos + BODY_CAVITY_RING_LEN - self.cav_taps[0]) & mask];
            let t1 = self.cav_ring[(self.cav_pos + BODY_CAVITY_RING_LEN - self.cav_taps[1]) & mask];
            let t2 = self.cav_ring[(self.cav_pos + BODY_CAVITY_RING_LEN - self.cav_taps[2]) & mask];
            // 1-pole 木质吸声低通
            self.cav_lp[0] = flush_denormal(self.cav_lp[0] + 0.34 * (t0 - self.cav_lp[0]));
            self.cav_lp[1] = flush_denormal(self.cav_lp[1] + 0.28 * (t1 - self.cav_lp[1]));
            self.cav_lp[2] = flush_denormal(self.cav_lp[2] + 0.22 * (t2 - self.cav_lp[2]));
            let fb = (self.cav_lp[0] - self.cav_lp[1] + self.cav_lp[2]) * 0.21;
            self.cav_ring[self.cav_pos] = flush_denormal(mono + fb);
            cav_l = (self.cav_lp[0] * 0.62 - self.cav_lp[1] * 0.45 + self.cav_lp[2] * 0.38)
                * self.body_air_mix;
            cav_r = (-self.cav_lp[0] * 0.48 + self.cav_lp[1] * 0.62 + self.cav_lp[2] * 0.42)
                * self.body_air_mix;
        } else {
            self.cav_ring[self.cav_pos] = mono;
        }
        self.cav_pos = (self.cav_pos + 1) & (BODY_CAVITY_RING_LEN - 1);

        // 6. 三弦拍频与立体声微空间。
        self.uni_ring[self.uni_pos] = mono;
        let side_delayed = self.uni_ring
            [(self.uni_pos + UNISON_RING_LEN - self.side_delay) & (UNISON_RING_LEN - 1)];
        let side = (mono - side_delayed) * (0.28 * self.stereo_width);

        let (uni_l, uni_r) = if self.unison_shimmer > 1e-4 {
            let (s, c) = libm::sincosf(self.uni_lfo_phase);
            self.uni_lfo_phase += self.uni_lfo_inc;
            if self.uni_lfo_phase >= core::f32::consts::TAU {
                self.uni_lfo_phase -= core::f32::consts::TAU;
            }
            let dl = self.uni_base_l + self.uni_mod_depth * s;
            let dr = self.uni_base_r + self.uni_mod_depth * c;
            let ul = read_frac_ring(&self.uni_ring, self.uni_pos, dl);
            let ur = read_frac_ring(&self.uni_ring, self.uni_pos, dr);
            let g = 0.24 * self.unison_shimmer;
            (ul * g, ur * g)
        } else {
            (0.0, 0.0)
        };
        self.uni_pos = (self.uni_pos + 1) & (UNISON_RING_LEN - 1);

        let l_pre = mono + side + cav_l + uni_l;
        let r_pre = mono - side + cav_r + uni_r;
        let l = fast_tanh_pade76(l_pre * 0.94) / 0.94;
        let r = fast_tanh_pade76(r_pre * 0.94) / 0.94;
        (
            if l.is_finite() { l } else { 0.0 },
            if r.is_finite() { r } else { 0.0 },
        )
    }

    /// 块级立体声累加（零分配，返回本块峰值绝对值）。
    pub fn process_block_stereo_add(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        gain: f32,
    ) -> f32 {
        let n = left.len().min(right.len());
        let mut peak = 0.0_f32;
        for i in 0..n {
            let (l, r) = self.process_stereo();
            let lg = l * gain;
            let rg = r * gain;
            left[i] += lg;
            right[i] += rg;
            let p = lg.abs().max(rg.abs());
            if p > peak {
                peak = p;
            }
        }
        peak
    }
}

impl Default for ModalInstrumentVoice {
    fn default() -> Self {
        Self::new()
    }
}

/// 66 字节合成器音色基因组（确定性映射到 [`PolySynthParams`] + [`SynthTimbreStage`] 立体声后级）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SynthTimbreGenome {
    /// 振荡器 1 波表下标（`0..=8`，对应 `FACTORY_RECIPES`）。
    pub osc1_table: u8,
    /// 振荡器 2 波表下标（`0..=8`，对应 `FACTORY_RECIPES`）。
    pub osc2_table: u8,
    /// LFO 波形。
    pub lfo_wave: LfoWave,
    /// LFO 调制目标。
    pub lfo_target: LfoTarget,
    /// 滤波器是否旁通。
    pub filter_bypass: bool,
    /// 振荡器 1 电平（`0..=1`）。
    pub osc1_level: f32,
    /// 振荡器 2 电平（`0..=1`）。
    pub osc2_level: f32,
    /// 振荡器 2 失谐（音分，`-2400..=2400`）。
    pub osc2_detune_cents: f32,
    /// 梯形低通截止频率（Hz，`40..=18000`）。
    pub cutoff_hz: f32,
    /// 共振度（`0..=0.92`）。
    pub resonance: f32,
    /// 模拟饱和驱动（`0..=1`）。
    pub drive: f32,
    /// 振幅起音（秒，`0.001..=2.5`）。
    pub attack_s: f32,
    /// 振幅衰减（秒，`0.01..=3.0`）。
    pub decay_s: f32,
    /// 振幅延音（`0..=1`）。
    pub sustain: f32,
    /// 振幅释放（秒，`0.015..=4.0`）。
    pub release_s: f32,
    /// 滤波包络起音（秒，`0.001..=2.0`）。
    pub filter_env_attack_s: f32,
    /// 滤波包络衰减（秒，`0.01..=3.0`）。
    pub filter_env_decay_s: f32,
    /// 滤波包络延音（`0..=1`）。
    pub filter_env_sustain: f32,
    /// 滤波包络释放（秒，`0.015..=3.0`）。
    pub filter_env_release_s: f32,
    /// 滤波包络深度（八度，`0..=4.0`）。
    pub filter_env_depth: f32,
    /// LFO 速率（Hz，`0.1..=18.0`）。
    pub lfo_rate_hz: f32,
    /// 归一化 LFO 深度（`0..=1`；按目标映射到音分/幅度/八度）。
    pub lfo_depth_norm: f32,
    /// FM 调制深度（rad，`0..=6.0`）。
    pub fm_amount: f32,
    /// FM 调制频率比（`0.5..=8.0`）。
    pub fm_ratio: f32,
    /// 力度→截止频率深度（八度，`0..=3.5`）。
    pub vel_to_cutoff: f32,
    /// 键位追踪（`0..=1`）。
    pub key_track: f32,
    /// 滑音时间（秒，`0..=0.4`）。
    pub glide_s: f32,
    /// 立体声 BBD 模拟合唱干湿比（`0..=0.85`）。
    pub chorus_mix: f32,
    /// 立体声 BBD 合唱速率（Hz，`0.15..=4.5`）。
    pub chorus_rate_hz: f32,
    /// 立体声 BBD 合唱深度（`0..=1.0`）。
    pub chorus_depth: f32,
    /// 模拟控台/磁带温暖饱和驱动（`0..=1.0`）。
    pub warmth_drive: f32,
    /// 空气感高频架增益（dB，`-8..=10`）。
    pub air_db: f32,
    /// 三抽头立体声早期空间混入比（`0..=0.65`）。
    pub space_mix: f32,
}

impl SynthTimbreGenome {
    /// 编码为 66 字节确定性 ASCII 基因组（含 4 字节校验和）。
    #[must_use]
    pub fn encode_ascii(&self) -> [u8; SYNTH_GENOME_BYTES] {
        let mut out = [0u8; SYNTH_GENOME_BYTES];
        out[0] = b'S';
        out[1] = b'2';
        out[2] = encode_u6(self.osc1_table.min(8));
        out[3] = encode_u6(self.osc2_table.min(8));
        let wave_idx: u8 = match self.lfo_wave {
            LfoWave::Sine => 0,
            LfoWave::Triangle => 1,
            LfoWave::Square => 2,
            LfoWave::Saw => 3,
        };
        let tgt_idx: u8 = match self.lfo_target {
            LfoTarget::Pitch => 0,
            LfoTarget::Amplitude => 1,
            LfoTarget::Cutoff => 2,
        };
        out[4] = encode_u6(wave_idx * 3 + tgt_idx);
        out[5] = if self.filter_bypass { b'1' } else { b'0' };

        let norms: [f32; 28] = [
            self.osc1_level.clamp(0.0, 1.0),
            self.osc2_level.clamp(0.0, 1.0),
            lin_unmap(self.osc2_detune_cents, -2400.0, 2400.0),
            log_unmap(self.cutoff_hz, 40.0, 18000.0),
            lin_unmap(self.resonance, 0.0, 0.92),
            self.drive.clamp(0.0, 1.0),
            log_unmap(self.attack_s, 0.001, 2.5),
            log_unmap(self.decay_s, 0.01, 3.0),
            self.sustain.clamp(0.0, 1.0),
            log_unmap(self.release_s, 0.015, 4.0),
            log_unmap(self.filter_env_attack_s, 0.001, 2.0),
            log_unmap(self.filter_env_decay_s, 0.01, 3.0),
            self.filter_env_sustain.clamp(0.0, 1.0),
            log_unmap(self.filter_env_release_s, 0.015, 3.0),
            lin_unmap(self.filter_env_depth, 0.0, 4.0),
            log_unmap(self.lfo_rate_hz, 0.1, 18.0),
            self.lfo_depth_norm.clamp(0.0, 1.0),
            lin_unmap(self.fm_amount, 0.0, 6.0),
            lin_unmap(self.fm_ratio, 0.5, 8.0),
            lin_unmap(self.vel_to_cutoff, 0.0, 3.5),
            self.key_track.clamp(0.0, 1.0),
            lin_unmap(self.glide_s, 0.0, 0.4),
            lin_unmap(self.chorus_mix, 0.0, 0.85),
            log_unmap(self.chorus_rate_hz, 0.15, 4.5),
            self.chorus_depth.clamp(0.0, 1.0),
            self.warmth_drive.clamp(0.0, 1.0),
            lin_unmap(self.air_db, -8.0, 10.0),
            lin_unmap(self.space_mix, 0.0, 0.65),
        ];

        for (i, &n) in norms.iter().enumerate() {
            let pair = encode_u12(n);
            out[6 + i * 2] = pair[0];
            out[7 + i * 2] = pair[1];
        }
        let csum = encode_checksum(&out[..62]);
        out[62..66].copy_from_slice(&csum);
        out
    }

    /// 编码为 ASCII `String`（离线保存/展示用）。
    #[must_use]
    pub fn encode_string(&self) -> String {
        let bytes = self.encode_ascii();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// 从 66 字节 ASCII 基因组解码并校验完整性。
    pub fn decode_ascii(code: &str) -> Result<Self, TimbreLawError> {
        let b = code.as_bytes();
        if b.len() != SYNTH_GENOME_BYTES {
            return Err(TimbreLawError::InvalidLength {
                expected: SYNTH_GENOME_BYTES,
                actual: b.len(),
            });
        }
        if b[0] != b'S' || b[1] != b'2' {
            return Err(TimbreLawError::InvalidHeader);
        }
        let expected_csum = encode_checksum(&b[..62]);
        if b[62..66] != expected_csum {
            return Err(TimbreLawError::ChecksumMismatch);
        }
        let osc1_table = decode_u6(b[2])?.min(8);
        let osc2_table = decode_u6(b[3])?.min(8);
        let wt = decode_u6(b[4])?;
        if wt >= 12 {
            return Err(TimbreLawError::InvalidTag(b[4]));
        }
        let lfo_wave = LfoWave::from_index(wt / 3);
        let lfo_target = LfoTarget::from_index(wt % 3);
        let filter_bypass = match b[5] {
            b'0' => false,
            b'1' => true,
            other => return Err(TimbreLawError::InvalidTag(other)),
        };

        let mut n = [0.0_f32; 28];
        for (i, dst) in n.iter_mut().enumerate() {
            *dst = decode_u12(b[6 + i * 2], b[7 + i * 2])?;
        }

        Ok(Self {
            osc1_table,
            osc2_table,
            lfo_wave,
            lfo_target,
            filter_bypass,
            osc1_level: n[0],
            osc2_level: n[1],
            osc2_detune_cents: lin_map(n[2], -2400.0, 2400.0),
            cutoff_hz: log_map(n[3], 40.0, 18000.0),
            resonance: lin_map(n[4], 0.0, 0.92),
            drive: n[5],
            attack_s: log_map(n[6], 0.001, 2.5),
            decay_s: log_map(n[7], 0.01, 3.0),
            sustain: n[8],
            release_s: log_map(n[9], 0.015, 4.0),
            filter_env_attack_s: log_map(n[10], 0.001, 2.0),
            filter_env_decay_s: log_map(n[11], 0.01, 3.0),
            filter_env_sustain: n[12],
            filter_env_release_s: log_map(n[13], 0.015, 3.0),
            filter_env_depth: lin_map(n[14], 0.0, 4.0),
            lfo_rate_hz: log_map(n[15], 0.1, 18.0),
            lfo_depth_norm: n[16],
            fm_amount: lin_map(n[17], 0.0, 6.0),
            fm_ratio: lin_map(n[18], 0.5, 8.0),
            vel_to_cutoff: lin_map(n[19], 0.0, 3.5),
            key_track: n[20],
            glide_s: lin_map(n[21], 0.0, 0.4),
            chorus_mix: lin_map(n[22], 0.0, 0.85),
            chorus_rate_hz: log_map(n[23], 0.15, 4.5),
            chorus_depth: n[24],
            warmth_drive: n[25],
            air_db: lin_map(n[26], -8.0, 10.0),
            space_mix: lin_map(n[27], 0.0, 0.65),
        })
    }

    /// 零分配转换为可直接喂给 `PolySynth::set_params` 的 [`PolySynthParams`]。
    #[must_use]
    pub fn to_polysynth_params(&self) -> PolySynthParams {
        let lfo_depth = match self.lfo_target {
            LfoTarget::Pitch => self.lfo_depth_norm.clamp(0.0, 1.0) * 55.0,
            LfoTarget::Amplitude => self.lfo_depth_norm.clamp(0.0, 1.0) * 0.75,
            LfoTarget::Cutoff => self.lfo_depth_norm.clamp(0.0, 1.0) * 2.4,
        };
        PolySynthParams::new()
            .with_oscillators(
                OscSettings::new(usize::from(self.osc1_table), self.osc1_level, 0.0),
                OscSettings::new(
                    usize::from(self.osc2_table),
                    self.osc2_level,
                    self.osc2_detune_cents,
                ),
            )
            .with_filter(
                self.cutoff_hz,
                self.resonance,
                self.drive,
                self.filter_bypass,
            )
            .with_envelope(self.attack_s, self.decay_s, self.sustain, self.release_s)
            .with_lfo(self.lfo_wave, self.lfo_rate_hz, lfo_depth, self.lfo_target)
            .with_filter_env(
                self.filter_env_attack_s,
                self.filter_env_decay_s,
                self.filter_env_sustain,
                self.filter_env_release_s,
                self.filter_env_depth,
            )
            .with_glide(self.glide_s)
            .with_fm(self.fm_amount, self.fm_ratio)
            .with_filter_tracking(self.vel_to_cutoff, self.key_track)
    }

    /// 4 维感知宏快调（零分配，`< 500 ns`）：`brightness / warmth / punch / motion ∈ [-1, 1]`。
    #[must_use]
    pub fn adapt_macros(&self, brightness: f32, warmth: f32, punch: f32, motion: f32) -> Self {
        let br = brightness.clamp(-1.0, 1.0);
        let wa = warmth.clamp(-1.0, 1.0);
        let pu = punch.clamp(-1.0, 1.0);
        let mo = motion.clamp(-1.0, 1.0);

        let mut out = *self;
        out.cutoff_hz =
            (out.cutoff_hz * libm::powf(2.0, br * 1.6 - wa * 0.45)).clamp(40.0, 18000.0);
        out.drive = (out.drive + wa * 0.28).clamp(0.0, 1.0);
        out.warmth_drive = (out.warmth_drive + wa * 0.35).clamp(0.0, 1.0);
        out.air_db = (out.air_db + br * 4.5 - wa * 1.5).clamp(-8.0, 10.0);
        out.resonance = (out.resonance + br * 0.15 - wa * 0.10).clamp(0.0, 0.92);
        out.filter_env_depth = (out.filter_env_depth + pu * 1.3).clamp(0.0, 4.0);
        out.attack_s = (out.attack_s * libm::powf(2.0, -pu * 1.1)).clamp(0.001, 2.5);
        out.filter_env_decay_s =
            (out.filter_env_decay_s * libm::powf(2.0, -pu * 0.7)).clamp(0.01, 3.0);
        out.lfo_depth_norm = (out.lfo_depth_norm + mo * 0.32).clamp(0.0, 1.0);
        out.lfo_rate_hz = (out.lfo_rate_hz * libm::powf(2.0, mo * 0.55)).clamp(0.1, 18.0);
        out.chorus_mix = (out.chorus_mix + mo * 0.24).clamp(0.0, 0.85);
        out.space_mix = (out.space_mix + mo * 0.16 - pu * 0.10).clamp(0.0, 0.65);
        out
    }

    /// 在两种合成器基因组之间连续变形（`t = 0.0` 为 `a`，`t = 1.0` 为 `b`）。
    #[must_use]
    pub fn morph(a: &Self, b: &Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            osc1_table: if t < 0.5 { a.osc1_table } else { b.osc1_table },
            osc2_table: if t < 0.5 { a.osc2_table } else { b.osc2_table },
            lfo_wave: if t < 0.5 { a.lfo_wave } else { b.lfo_wave },
            lfo_target: if t < 0.5 { a.lfo_target } else { b.lfo_target },
            filter_bypass: if t < 0.5 {
                a.filter_bypass
            } else {
                b.filter_bypass
            },
            osc1_level: lerp(a.osc1_level, b.osc1_level, t),
            osc2_level: lerp(a.osc2_level, b.osc2_level, t),
            osc2_detune_cents: lerp(a.osc2_detune_cents, b.osc2_detune_cents, t),
            cutoff_hz: log_lerp(a.cutoff_hz, b.cutoff_hz, t),
            resonance: lerp(a.resonance, b.resonance, t),
            drive: lerp(a.drive, b.drive, t),
            attack_s: log_lerp(a.attack_s, b.attack_s, t),
            decay_s: log_lerp(a.decay_s, b.decay_s, t),
            sustain: lerp(a.sustain, b.sustain, t),
            release_s: log_lerp(a.release_s, b.release_s, t),
            filter_env_attack_s: log_lerp(a.filter_env_attack_s, b.filter_env_attack_s, t),
            filter_env_decay_s: log_lerp(a.filter_env_decay_s, b.filter_env_decay_s, t),
            filter_env_sustain: lerp(a.filter_env_sustain, b.filter_env_sustain, t),
            filter_env_release_s: log_lerp(a.filter_env_release_s, b.filter_env_release_s, t),
            filter_env_depth: lerp(a.filter_env_depth, b.filter_env_depth, t),
            lfo_rate_hz: log_lerp(a.lfo_rate_hz, b.lfo_rate_hz, t),
            lfo_depth_norm: lerp(a.lfo_depth_norm, b.lfo_depth_norm, t),
            fm_amount: lerp(a.fm_amount, b.fm_amount, t),
            fm_ratio: lerp(a.fm_ratio, b.fm_ratio, t),
            vel_to_cutoff: lerp(a.vel_to_cutoff, b.vel_to_cutoff, t),
            key_track: lerp(a.key_track, b.key_track, t),
            glide_s: lerp(a.glide_s, b.glide_s, t),
            chorus_mix: lerp(a.chorus_mix, b.chorus_mix, t),
            chorus_rate_hz: log_lerp(a.chorus_rate_hz, b.chorus_rate_hz, t),
            chorus_depth: lerp(a.chorus_depth, b.chorus_depth, t),
            warmth_drive: lerp(a.warmth_drive, b.warmth_drive, t),
            air_db: lerp(a.air_db, b.air_db, t),
            space_mix: lerp(a.space_mix, b.space_mix, t),
        }
    }
}

/// 合成器立体声 BBD 合唱环形缓冲长度（2048 样本，48 kHz 下 ~42.6 ms）。
const SYNTH_CHORUS_RING_LEN: usize = 2048;
/// 合成器三抽头立体声微空间缓冲长度（2048 样本）。
const SYNTH_SPACE_RING_LEN: usize = 2048;

/// 零分配立体声合成器母带级润色后级（受 [`SynthTimbreGenome`] 驱动）：
/// 模拟温暖饱和 → DC 隔离 → 低频厚重架 + 空气高频架 → 双相立体声 BBD 模拟合唱 → 三抽头立体声早期空间。
#[derive(Debug, Clone)]
pub struct SynthTimbreStage {
    dc_hp: BodyBiquad,
    low_shelf: BodyBiquad,
    air_shelf: BodyBiquad,
    chorus_ring: [f32; SYNTH_CHORUS_RING_LEN],
    chorus_pos: usize,
    chorus_phase: f32,
    chorus_inc: f32,
    chorus_base_l: f32,
    chorus_base_r: f32,
    chorus_mod_samples: f32,
    chorus_mix: f32,
    warmth_drive: f32,
    space_ring: [f32; SYNTH_SPACE_RING_LEN],
    space_pos: usize,
    space_taps: [usize; 3],
    space_lp: [f32; 3],
    space_mix: f32,
}

impl SynthTimbreStage {
    /// 构造默认空闲立体声合成器润色级。
    #[must_use]
    pub fn new() -> Self {
        Self {
            dc_hp: BodyBiquad::identity(),
            low_shelf: BodyBiquad::identity(),
            air_shelf: BodyBiquad::identity(),
            chorus_ring: [0.0; SYNTH_CHORUS_RING_LEN],
            chorus_pos: 0,
            chorus_phase: 0.0,
            chorus_inc: 0.0001,
            chorus_base_l: 408.0,
            chorus_base_r: 552.0,
            chorus_mod_samples: 96.0,
            chorus_mix: 0.0,
            warmth_drive: 0.0,
            space_ring: [0.0; SYNTH_SPACE_RING_LEN],
            space_pos: 0,
            space_taps: [521, 907, 1487],
            space_lp: [0.0; 3],
            space_mix: 0.0,
        }
    }

    /// 按 [`SynthTimbreGenome`] 配置立体声后级参数（零堆分配）。
    pub fn configure(&mut self, sample_rate: f32, genome: &SynthTimbreGenome) {
        let sr = sanitise_sample_rate(sample_rate);
        let sr_scale = sr / 48_000.0;
        self.warmth_drive = genome.warmth_drive.clamp(0.0, 1.0);
        self.dc_hp.set_highpass(sr, 22.0);
        self.low_shelf
            .set_low_shelf(sr, 95.0, self.warmth_drive * 3.8);
        self.air_shelf
            .set_high_shelf(sr, 5500.0, genome.air_db.clamp(-8.0, 10.0));

        self.chorus_mix = genome.chorus_mix.clamp(0.0, 0.85);
        self.chorus_inc = core::f32::consts::TAU * genome.chorus_rate_hz.clamp(0.15, 4.5) / sr;
        self.chorus_base_l = (408.0 * sr_scale).clamp(64.0, (SYNTH_CHORUS_RING_LEN - 256) as f32);
        self.chorus_base_r = (564.0 * sr_scale).clamp(96.0, (SYNTH_CHORUS_RING_LEN - 256) as f32);
        self.chorus_mod_samples =
            (130.0 * sr_scale * genome.chorus_depth.clamp(0.0, 1.0)).clamp(2.0, 220.0);

        self.space_mix = genome.space_mix.clamp(0.0, 0.65);
        self.space_taps = [
            ((521.0 * sr_scale) as usize).clamp(64, SYNTH_SPACE_RING_LEN - 4),
            ((907.0 * sr_scale) as usize).clamp(128, SYNTH_SPACE_RING_LEN - 4),
            ((1487.0 * sr_scale) as usize).clamp(256, SYNTH_SPACE_RING_LEN - 4),
        ];
    }

    /// 重置全部内部滤波与延迟线状态（切换音色或重新渲染前调用）。
    pub fn reset(&mut self) {
        self.dc_hp.reset();
        self.low_shelf.reset();
        self.air_shelf.reset();
        self.chorus_ring.fill(0.0);
        self.chorus_pos = 0;
        self.chorus_phase = 0.0;
        self.space_ring.fill(0.0);
        self.space_pos = 0;
        self.space_lp = [0.0; 3];
    }

    /// 将单声道 `PolySynth` 样本处理为立体声母带级输出（零分配）。
    #[inline]
    pub fn process_mono_to_stereo(&mut self, mono_in: f32) -> (f32, f32) {
        let mut x = mono_in;
        if self.warmth_drive > 1e-4 {
            let d = self.warmth_drive;
            let asym = x + 0.28 * d * x * x.abs();
            let drive = 1.0 + 1.6 * d;
            x = fast_tanh_pade76(asym * drive) / drive;
        }
        let x = self.dc_hp.process(x);
        let x = self.low_shelf.process(x);
        let core_mono = self.air_shelf.process(x);

        // 双相立体声 BBD 模拟合唱
        self.chorus_ring[self.chorus_pos] = core_mono;
        let (mut l, mut r) = if self.chorus_mix > 1e-4 {
            let (s, c) = libm::sincosf(self.chorus_phase);
            self.chorus_phase += self.chorus_inc;
            if self.chorus_phase >= core::f32::consts::TAU {
                self.chorus_phase -= core::f32::consts::TAU;
            }
            let dl = self.chorus_base_l + self.chorus_mod_samples * s;
            let dr = self.chorus_base_r + self.chorus_mod_samples * c;
            let wet_l = read_frac_ring(&self.chorus_ring, self.chorus_pos, dl);
            let wet_r = read_frac_ring(&self.chorus_ring, self.chorus_pos, dr);
            let dry = 1.0 - 0.35 * self.chorus_mix;
            let wet = 0.65 * self.chorus_mix;
            (core_mono * dry + wet_l * wet, core_mono * dry + wet_r * wet)
        } else {
            (core_mono, core_mono)
        };
        self.chorus_pos = (self.chorus_pos + 1) & (SYNTH_CHORUS_RING_LEN - 1);

        // 三抽头立体声微空间扩散（柔和阻尼高频，保持中低频清晰）
        if self.space_mix > 1e-4 {
            let mask = SYNTH_SPACE_RING_LEN - 1;
            let t0 = self.space_ring
                [(self.space_pos + SYNTH_SPACE_RING_LEN - self.space_taps[0]) & mask];
            let t1 = self.space_ring
                [(self.space_pos + SYNTH_SPACE_RING_LEN - self.space_taps[1]) & mask];
            let t2 = self.space_ring
                [(self.space_pos + SYNTH_SPACE_RING_LEN - self.space_taps[2]) & mask];
            self.space_lp[0] = flush_denormal(self.space_lp[0] + 0.30 * (t0 - self.space_lp[0]));
            self.space_lp[1] = flush_denormal(self.space_lp[1] + 0.24 * (t1 - self.space_lp[1]));
            self.space_lp[2] = flush_denormal(self.space_lp[2] + 0.18 * (t2 - self.space_lp[2]));
            let fb = (self.space_lp[0] - self.space_lp[1] + self.space_lp[2]) * 0.26;
            self.space_ring[self.space_pos] = flush_denormal(0.5 * (l + r) + fb);
            l += (self.space_lp[0] * 0.58 - self.space_lp[1] * 0.42 + self.space_lp[2] * 0.40)
                * self.space_mix;
            r += (-self.space_lp[0] * 0.44 + self.space_lp[1] * 0.58 + self.space_lp[2] * 0.42)
                * self.space_mix;
        } else {
            self.space_ring[self.space_pos] = 0.5 * (l + r);
        }
        self.space_pos = (self.space_pos + 1) & (SYNTH_SPACE_RING_LEN - 1);

        let ol = fast_tanh_pade76(l * 0.94) / 0.94;
        let or = fast_tanh_pade76(r * 0.94) / 0.94;
        (
            if ol.is_finite() { ol } else { 0.0 },
            if or.is_finite() { or } else { 0.0 },
        )
    }

    /// 块级单声道转立体声处理（零分配）。
    pub fn process_block_mono_to_stereo(
        &mut self,
        mono_in: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let n = mono_in.len().min(out_l.len()).min(out_r.len());
        for i in 0..n {
            let (l, r) = self.process_mono_to_stereo(mono_in[i]);
            out_l[i] = l;
            out_r[i] = r;
        }
    }
}

impl Default for SynthTimbreStage {
    fn default() -> Self {
        Self::new()
    }
}

/// 工厂物理建模乐器目录（每件乐器仅占 72 字节，由离线启发式搜索收敛并实耳验证）。
pub const MODAL_TIMBRE_LIBRARY: &[(&str, &str)] = &[
    (
        "concert_grand",
        "M2SMHRXMBoAARNP2ccjjBu1PSAOt__GtVbMATrh2cUF4ljMcpCeuqOlbaqYCsm__OVbWSoeJ",
    ),
    (
        "nylon_guitar",
        "M2SNGZeYIlIbtNk1ccjjLLsVuRs6u0uRqqCF2EurG5FMRtUDQOa4olgyqUwdg6MpVdrAjxKY",
    ),
    (
        "guzheng_silk",
        "M2SNCZMhkYJjDpEsccjjd3PGWJ7P1Dj1VfvpX1sTsyPzk73kwejM1_1DPS6MlS__lwN9tmO4",
    ),
    (
        "rosewood_marimba",
        "M2BMnNy7BCyc____ccjjXpMwc282AA__qqbbGG7DdyJRzwPaREYU3_ZbtHLboEAVpY8GBQzL",
    ),
    (
        "rhodes_tine",
        "M2BMCjq8q5Ep__--ccjjgO2Ne9C9WlAAquW7KScrlDSVs9Tqx5lHjoXGRi2119AAsqlIWtZY",
    ),
    (
        "chamber_cello",
        "M2SBi2gPK0aFJyHgccjjDH4AfkjwF9JTVdQViovRiXII4HVhepczudhPW1xsaoQ7ke-7_87p",
    ),
    (
        "bronze_bell",
        "M2PMBVe3OQssrOPqYLtg4Q__Zd7TB5__hxuLa0gw7oMqiQmxhIrhakdaAww2Xx7S2E7NwdZY",
    ),
    (
        "concert_timpani",
        "M2MMkLuXkCMCFx04d3pPu54rfZ3jqLAAhzIaMvnOCkEDlRIPSJZmjstMr_JXTBlnEcVJ0h4g",
    ),
];

/// 按名称查找内置物理建模参数律（忽略大小写与前后空白）。
#[must_use]
pub fn modal_timbre_by_name(name: &str) -> Option<ModalTimbreLaw> {
    let key = name.trim();
    for &(id, code) in MODAL_TIMBRE_LIBRARY {
        if id.eq_ignore_ascii_case(key) {
            return ModalTimbreLaw::decode_ascii(code).ok();
        }
    }
    None
}

/// 工厂合成器音色基因组目录（每件音色仅占 66 字节，由离线启发式搜索收敛并实耳验证）。
pub const SYNTH_GENOME_LIBRARY: &[(&str, &str)] = &[
    (
        "warm_analog_brass",
        "S2GGA0m0uzgJajJpdGbDnwzCkjhvoSs8h-p9pQNvAAMzQrnTDNmZeOetvwgfnK0ZIO",
    ),
    (
        "glass_fm_pluck",
        "S2FEE026VXv_m0EiUhH-isFdjJF1lrA2kLp5nHAERbVVYnZOAApAb4lRQ58cwtqRHv",
    ),
    (
        "velvet_sub_bass",
        "S2IGC0q9SyQAZPM6iLODgE2VZfLrqFYwZHfPP2CfAAMzJJBKGZaPPQiYwJUOKb6Nb9",
    ),
    (
        "cinematic_choir_pad",
        "S2CGC038a1gLlGZVQfsruwXIthvc0Co-uaWqQzSmAAMzKgBuAA7tTPuhO1kNrqFkAS",
    ),
    (
        "neo_soul_keys",
        "S2ABB06gb4gFbhNfZuLysrVkimJQnGV9h-gnwVPWNIMzXeVyAAo9mwe8pskBfL_h61",
    ),
    (
        "liquid_acid_lead",
        "S2GHF0ucY5gFdCd8nnHqercEdjJQfObba-y2rhTpAAMzTxTvJmIFocQcejj8Sd5lEB",
    ),
    (
        "dream_tape_arp",
        "S2HIA0xWeDwFe0nEMnLCo6LbknLrjNGngciamhHhAAMzVOQCAAtNna0BW7ekfvCEMu",
    ),
    (
        "crystal_shimmer_pad",
        "S2EDC0_mVRwEndXoJJqWtk3lo9uJxXQ7vQhsU_AqUNMzx6alAAyuWqVkIUrV65ndKh",
    ),
];

/// 按名称查找内置合成器音色基因组（忽略大小写与前后空白）。
#[must_use]
pub fn synth_genome_by_name(name: &str) -> Option<SynthTimbreGenome> {
    let key = name.trim();
    for &(id, code) in SYNTH_GENOME_LIBRARY {
        if id.eq_ignore_ascii_case(key) {
            return SynthTimbreGenome::decode_ascii(code).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_modal_law() -> ModalTimbreLaw {
        ModalTimbreLaw {
            model: ModalModel::String,
            exciter: ModalExcitation::Mallet,
            damping_base: 0.0012,
            damping_slope: 0.0018,
            register_decay_exp: 0.72,
            shape_param: 0.35,
            excitation_x: 0.13,
            pickup_x: 0.24,
            excitation_y: 0.25,
            pickup_y: 0.31,
            spectral_tilt: 1.05,
            vel_to_tilt: 0.65,
            exciter_frames: 72.0,
            exciter_hardness: 0.48,
            vel_to_hardness: 0.42,
            coupling: 0.06,
            coupling_ratio: 1.003,
            body_f1_hz: 240.0,
            body_q1: 2.2,
            body_g1_db: 5.5,
            body_f2_hz: 1350.0,
            body_q2: 2.6,
            body_g2_db: 3.0,
            high_shelf_hz: 4500.0,
            high_shelf_db: -4.5,
            stereo_width: 0.45,
            output_trim_db: 0.0,
            attack_pitch_cents: 12.0,
            transient_mix: 0.32,
            transient_hz: 1800.0,
            bark_drive: 0.28,
            body_air_mix: 0.35,
            unison_shimmer: 0.38,
            body_f3_hz: 3200.0,
        }
    }

    fn sample_synth_genome() -> SynthTimbreGenome {
        SynthTimbreGenome {
            osc1_table: 6,
            osc2_table: 7,
            lfo_wave: LfoWave::Sine,
            lfo_target: LfoTarget::Cutoff,
            filter_bypass: false,
            osc1_level: 0.85,
            osc2_level: 0.60,
            osc2_detune_cents: 12.0,
            cutoff_hz: 1100.0,
            resonance: 0.28,
            drive: 0.35,
            attack_s: 0.04,
            decay_s: 0.45,
            sustain: 0.72,
            release_s: 0.35,
            filter_env_attack_s: 0.05,
            filter_env_decay_s: 0.55,
            filter_env_sustain: 0.40,
            filter_env_release_s: 0.30,
            filter_env_depth: 1.9,
            lfo_rate_hz: 1.4,
            lfo_depth_norm: 0.18,
            fm_amount: 0.4,
            fm_ratio: 2.0,
            vel_to_cutoff: 1.2,
            key_track: 0.45,
            glide_s: 0.02,
            chorus_mix: 0.42,
            chorus_rate_hz: 0.75,
            chorus_depth: 0.55,
            warmth_drive: 0.32,
            air_db: 2.5,
            space_mix: 0.28,
        }
    }

    #[test]
    fn modal_law_ascii_roundtrip_and_checksum() {
        let law = sample_modal_law();
        let encoded = law.encode_string();
        assert_eq!(encoded.len(), MODAL_LAW_BYTES);
        let decoded = ModalTimbreLaw::decode_ascii(&encoded).expect("valid modal law");
        assert_eq!(decoded.model, law.model);
        assert_eq!(decoded.exciter, law.exciter);
        assert!((decoded.damping_base - law.damping_base).abs() < 1e-4);
        assert!((decoded.body_f1_hz - law.body_f1_hz).abs() < 2.0);
        assert!((decoded.transient_mix - law.transient_mix).abs() < 1e-3);
        assert!((decoded.body_air_mix - law.body_air_mix).abs() < 1e-3);

        let mut corrupted = encoded.into_bytes();
        corrupted[10] = if corrupted[10] == b'A' { b'B' } else { b'A' };
        assert_eq!(
            ModalTimbreLaw::decode_ascii(&String::from_utf8(corrupted).unwrap()),
            Err(TimbreLawError::ChecksumMismatch)
        );
    }

    #[test]
    fn synth_genome_ascii_roundtrip_and_stage_stereo() {
        let g = sample_synth_genome();
        let encoded = g.encode_string();
        assert_eq!(encoded.len(), SYNTH_GENOME_BYTES);
        let decoded = SynthTimbreGenome::decode_ascii(&encoded).expect("valid synth genome");
        assert_eq!(decoded.osc1_table, g.osc1_table);
        assert_eq!(decoded.osc2_table, g.osc2_table);
        assert!((decoded.chorus_mix - g.chorus_mix).abs() < 1e-3);
        assert!((decoded.space_mix - g.space_mix).abs() < 1e-3);

        let params = decoded.to_polysynth_params();
        assert_eq!(params.osc1().table(), 6);
        assert_eq!(params.osc2().table(), 7);

        let mut stage = SynthTimbreStage::new();
        stage.configure(48_000.0, &decoded);
        let mut diff_energy = 0.0_f64;
        for i in 0..4096 {
            let s = libm::sinf(i as f32 * 0.04) * 0.4;
            let (l, r) = stage.process_mono_to_stereo(s);
            assert!(l.is_finite() && r.is_finite());
            diff_energy += f64::from((l - r) * (l - r));
        }
        assert!(
            diff_energy > 1e-3,
            "expected stereo spread from chorus/space"
        );
    }

    #[test]
    fn modal_instrument_voice_produces_finite_stereo_with_register_and_velocity_contrast() {
        let law = sample_modal_law();
        let mut voice = ModalInstrumentVoice::new();
        let sr = 48_000.0;

        let render_energy = |v: &mut ModalInstrumentVoice, note: u8, vel: u8| -> (f32, f32) {
            v.note_on(sr, &law, note, vel);
            let mut e_early = 0.0_f64;
            let mut e_late = 0.0_f64;
            for i in 0..48_000 {
                let (l, r) = v.process_stereo();
                assert!(l.is_finite() && r.is_finite());
                let p = f64::from(l * l + r * r) * 0.5;
                if i < 4_800 {
                    e_early += p;
                } else if i >= 24_000 {
                    e_late += p;
                }
            }
            (e_early as f32, e_late as f32)
        };

        let (e_c3_early, e_c3_late) = render_energy(&mut voice, 48, 100);
        let (e_c5_early, e_c5_late) = render_energy(&mut voice, 72, 100);
        assert!(e_c3_early > 1e-4 && e_c5_early > 1e-4);
        let c3_tail_ratio = e_c3_late / e_c3_early;
        let c5_tail_ratio = e_c5_late / e_c5_early;
        assert!(
            c5_tail_ratio < c3_tail_ratio,
            "expected C5 tail ratio ({c5_tail_ratio}) < C3 tail ratio ({c3_tail_ratio})"
        );
    }

    #[test]
    fn factory_libraries_decode_and_render_cleanly() {
        assert_eq!(MODAL_TIMBRE_LIBRARY.len(), 8);
        assert_eq!(SYNTH_GENOME_LIBRARY.len(), 8);

        let sr = 48_000.0;
        let mut voice = ModalInstrumentVoice::new();
        let mut decoded_modals = Vec::with_capacity(MODAL_TIMBRE_LIBRARY.len());

        for &(name, code) in MODAL_TIMBRE_LIBRARY {
            assert_eq!(code.len(), MODAL_LAW_BYTES, "modal code length for {name}");
            let law = modal_timbre_by_name(name).expect("modal library lookup");
            let tweaked = law.adapt_macros(0.25, 0.2, -0.15, 0.3);
            voice.note_on(sr, &tweaked, 60, 104);
            let mut energy = 0.0_f64;
            for _ in 0..4_800 {
                let (l, r) = voice.process_stereo();
                assert!(
                    l.is_finite() && r.is_finite(),
                    "non-finite modal sample for {name}"
                );
                energy += f64::from(l * l + r * r);
            }
            assert!(energy > 1e-4, "silent modal instrument: {name}");
            decoded_modals.push(law);
        }

        let morphed_modal = ModalTimbreLaw::morph(&decoded_modals[0], &decoded_modals[1], 0.5);
        assert_eq!(morphed_modal.encode_string().len(), MODAL_LAW_BYTES);

        let recipes: Vec<crate::oscillator::WaveRecipe> = crate::oscillator::FACTORY_RECIPES
            .iter()
            .map(|(_, r)| *r)
            .collect();
        let tables = crate::polysynth::PolySynthTables::from_recipes(&recipes);
        let mut stage = SynthTimbreStage::new();
        let mut mono_buf = vec![0.0_f32; 512];
        let mut out_l = vec![0.0_f32; 512];
        let mut out_r = vec![0.0_f32; 512];
        let mut decoded_synths = Vec::with_capacity(SYNTH_GENOME_LIBRARY.len());

        for &(name, code) in SYNTH_GENOME_LIBRARY {
            assert_eq!(
                code.len(),
                SYNTH_GENOME_BYTES,
                "synth code length for {name}"
            );
            let g = synth_genome_by_name(name).expect("synth library lookup");
            let tweaked = g.adapt_macros(0.2, 0.15, 0.1, 0.25);
            let mut synth = crate::polysynth::PolySynth::<8>::new(48_000);
            synth.set_params(tweaked.to_polysynth_params(), &tables);
            synth.note_on(
                crate::polysynth::NoteEvent::new(0, 4_800, 261.63, 0.85),
                &tables,
            );
            stage.configure(sr, &tweaked);
            stage.reset();

            let mut energy = 0.0_f64;
            let mut pos = 0_u64;
            for _ in 0..10 {
                mono_buf.fill(0.0);
                synth.render(&tables, pos, &mut mono_buf);
                pos += 512;
                stage.process_block_mono_to_stereo(&mono_buf, &mut out_l, &mut out_r);
                for i in 0..512 {
                    assert!(
                        out_l[i].is_finite() && out_r[i].is_finite(),
                        "non-finite synth sample for {name}"
                    );
                    energy += f64::from(out_l[i] * out_l[i] + out_r[i] * out_r[i]);
                }
            }
            assert!(energy > 1e-4, "silent synth genome: {name}");
            decoded_synths.push(g);
        }

        let morphed_synth = SynthTimbreGenome::morph(&decoded_synths[0], &decoded_synths[1], 0.5);
        assert_eq!(morphed_synth.encode_string().len(), SYNTH_GENOME_BYTES);
    }

    #[test]
    fn all_eight_modal_factory_presets_route_to_coupled_engines() {
        let mut seen = Vec::new();
        for &(name, _) in MODAL_TIMBRE_LIBRARY {
            let law = modal_timbre_by_name(name).expect("factory modal");
            let id = identify_coupled_modal(&law)
                .unwrap_or_else(|| panic!("factory modal {name} did not route to coupled engine"));
            let tweaked = law.adapt_macros(0.35, -0.25, 0.4, -0.3);
            assert_eq!(
                identify_coupled_modal(&tweaked),
                Some(id),
                "macro-tweaked {name} lost coupled routing"
            );
            assert!(!seen.contains(&id), "duplicate coupled routing for {name}");
            seen.push(id);
        }
        assert_eq!(seen.len(), 8);
        assert_eq!(identify_coupled_modal(&sample_modal_law()), None);
    }
}
