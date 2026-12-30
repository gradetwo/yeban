//! 民族拉弦与竹管吹奏乐器 72 字节参数律物理建模（`FolkTimbreLaw` + `FolkVoice`）。
//!
//! 面向采样库天然短板——依赖连续滑音、压揉/气震音、固定共鸣腔体与非线性激发耦合的
//! 四件核心民族独奏乐器：
//! - **二胡（`erhu_concert`）**：PolyBLEP Helmholtz 弓位梳状弦 + 压揉上偏揉弦 + 上滑音
//!   + 松香颗粒摩擦 + 蟒皮琴筒三峰固定共振腔；
//! - **马头琴（`morin_khuur`）**：低音区宽幅弓位弦 + 马尾粗砺擦弦噪 + 梯形木箱低中频共振腔
//!   + 草原宽幅滑音与深沉揉弦；
//! - **中国竹笛（`dizi_qudi`）**：气压耦合竹管驻波 + 清晰吐音气冲 + 阈值非线性**笛膜（Dimo）**
//!   高频共振泛音层 + 气震音；
//! - **洞箫（`xiao_bamboo`）**：深沉空灵基频与奇次谐波竹管 + U/V 吹口柔润边棱气声湍流
//!   （零笛膜）+ 细腻呼吸起伏与微滑音。
//!
//! 全部逐样本路径严格零堆分配、无锁、纯 `libm` 确定性浮点运算。

use crate::math::{fast_tanh_pade76, flush_denormal, sanitise_sample_rate};
use crate::timbre_law::TimbreLawError;

/// `FolkTimbreLaw` 紧凑 ASCII 编码长度（字节）。
pub const FOLK_LAW_BYTES: usize = 72;

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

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
    let q = (libm::roundf(clamped * 4095.0) as u32).min(4095);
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
    min_v * libm::powf(max_v / min_v, norm.clamp(0.0, 1.0))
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

/// 民族乐器连续激发物理族类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolkKind {
    /// 连续拉弦族（二胡、马头琴）：Helmholtz 弓位梳状弦 + 粘滑非线性 + 松香擦弦 + 共鸣腔体。
    Bowed,
    /// 竹管气鸣族（中国竹笛、洞箫）：气压耦合竹管驻波 + 边棱气声 + 阈值非线性笛膜共振。
    BambooWind,
}

/// 72 字节民族乐器参数律。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FolkTimbreLaw {
    /// 激发物理族类（拉弦 / 竹管气鸣）。
    pub kind: FolkKind,
    /// 起音弓速/气息渐入时间（ms，`10..=280`）。
    pub attack_ms: f32,
    /// 释音自然衰减时间（ms，`30..=450`）。
    pub release_ms: f32,
    /// 连奏滑音过渡时间（ms，`8..=220`）。
    pub portamento_ms: f32,
    /// 起音微滑音偏移量（音分，`-120..=80`；负值表示上滑进入目标音）。
    pub scoop_cents: f32,
    /// 起音微滑音回正时间常数（ms，`20..=220`）。
    pub scoop_ms: f32,
    /// 揉弦/气震音频率（Hz，`3.2..=7.5`）。
    pub vib_rate_hz: f32,
    /// 揉弦/气震音峰值音高深度（音分，`0..=65`）。
    pub vib_depth_cents: f32,
    /// 揉弦渐入延迟时间（ms，`30..=320`）。
    pub vib_delay_ms: f32,
    /// 揉弦上偏不对称度（`0.0..=1.0`；二胡压揉使音高向上偏移，管乐气震音对称）。
    pub vib_asym: f32,
    /// 同步气压/弓压振幅与明亮度调制深度（`0.0..=0.45`）。
    pub vib_amp_mod: f32,
    /// 拉弦为弓位比 β（`0.06..=0.45`，越近琴码越亮越粗砺）；竹管为偶次谐波与超吹明亮度。
    pub bow_or_jet_pos: f32,
    /// 高阶谐波滚降指数（`0.4..=2.6`，越大越温润柔和）。
    pub harmonic_rolloff: f32,
    /// 力度对高频泛音与亮度的动态耦合强度（`0.0..=1.5`）。
    pub vel_to_bright: f32,
    /// 粘滑非线性 / 气簧非线性饱和驱动（`0.05..=1.0`）。
    pub pressure_drive: f32,
    /// 马尾松香摩擦 / 吹口边棱气声混入比例（`0.01..=0.45`）。
    pub friction_mix: f32,
    /// 松香/气声带通中心频率（Hz，`700..=7500`）。
    pub friction_hz: f32,
    /// 松香/气声带通 Q 值（`0.4..=4.5`）。
    pub friction_q: f32,
    /// 非连奏起音咬弦擦音 / 吐音气冲瞬态比例（`0.0..=0.70`）。
    pub attack_transient: f32,
    /// 竹笛笛膜（Dimo）非线性共振强度（`0.0..=1.0`；洞箫为 `0.0`，拉弦作桥码高次泛音激励）。
    pub dimo_amount: f32,
    /// 笛膜/桥码高频共振中心频率（Hz，`1400..=4200`）。
    pub dimo_hz: f32,
    /// 腔体低切截止频率（Hz，`60..=420`）。
    pub cavity_hp_hz: f32,
    /// 固定共鸣腔体第一共振峰频率（Hz，`140..=950`）。
    pub body_f1_hz: f32,
    /// 第一共振峰 Q 值（`0.6..=7.0`）。
    pub body_q1: f32,
    /// 第一共振峰增益（dB，`-10..=16`）。
    pub body_g1_db: f32,
    /// 固定共鸣腔体第二共振峰频率（Hz，`450..=2600`）。
    pub body_f2_hz: f32,
    /// 第二共振峰 Q 值（`0.6..=7.0`）。
    pub body_q2: f32,
    /// 第二共振峰增益（dB，`-10..=16`）。
    pub body_g2_db: f32,
    /// 固定共鸣腔体第三共振峰频率（Hz，`1200..=5200`）。
    pub body_f3_hz: f32,
    /// 第三共振峰增益（dB，`-12..=14`）。
    pub body_g3_db: f32,
    /// 空气/木质高频架转折频率（Hz，`2200..=11000`）。
    pub high_shelf_hz: f32,
    /// 空气/木质高频架增益（dB，`-18..=8`）。
    pub high_shelf_db: f32,
    /// 三抽头腔体与厅堂早期反射立体声混入比例（`0.0..=0.65`）。
    pub room_air_mix: f32,
}

impl FolkTimbreLaw {
    /// 将参数律编码为固定 72 字节确定性 ASCII 串（前缀 `F2` + 4 字节校验和）。
    #[must_use]
    pub fn encode_ascii(&self) -> [u8; FOLK_LAW_BYTES] {
        let mut out = [0u8; FOLK_LAW_BYTES];
        out[0] = b'F';
        out[1] = b'2';
        out[2] = match self.kind {
            FolkKind::Bowed => b'B',
            FolkKind::BambooWind => b'W',
        };
        out[3] = b'0';

        let norms: [f32; 32] = [
            log_unmap(self.attack_ms, 10.0, 280.0),
            log_unmap(self.release_ms, 30.0, 450.0),
            log_unmap(self.portamento_ms, 8.0, 220.0),
            lin_unmap(self.scoop_cents, -120.0, 80.0),
            log_unmap(self.scoop_ms, 20.0, 220.0),
            lin_unmap(self.vib_rate_hz, 3.2, 7.5),
            lin_unmap(self.vib_depth_cents, 0.0, 65.0),
            log_unmap(self.vib_delay_ms, 30.0, 320.0),
            self.vib_asym.clamp(0.0, 1.0),
            lin_unmap(self.vib_amp_mod, 0.0, 0.45),
            lin_unmap(self.bow_or_jet_pos, 0.06, 0.45),
            lin_unmap(self.harmonic_rolloff, 0.4, 2.6),
            lin_unmap(self.vel_to_bright, 0.0, 1.5),
            lin_unmap(self.pressure_drive, 0.05, 1.0),
            lin_unmap(self.friction_mix, 0.01, 0.45),
            log_unmap(self.friction_hz, 700.0, 7500.0),
            log_unmap(self.friction_q, 0.4, 4.5),
            lin_unmap(self.attack_transient, 0.0, 0.70),
            self.dimo_amount.clamp(0.0, 1.0),
            log_unmap(self.dimo_hz, 1400.0, 4200.0),
            log_unmap(self.cavity_hp_hz, 60.0, 420.0),
            log_unmap(self.body_f1_hz, 140.0, 950.0),
            log_unmap(self.body_q1, 0.6, 7.0),
            lin_unmap(self.body_g1_db, -10.0, 16.0),
            log_unmap(self.body_f2_hz, 450.0, 2600.0),
            log_unmap(self.body_q2, 0.6, 7.0),
            lin_unmap(self.body_g2_db, -10.0, 16.0),
            log_unmap(self.body_f3_hz, 1200.0, 5200.0),
            lin_unmap(self.body_g3_db, -12.0, 14.0),
            log_unmap(self.high_shelf_hz, 2200.0, 11000.0),
            lin_unmap(self.high_shelf_db, -18.0, 8.0),
            lin_unmap(self.room_air_mix, 0.0, 0.65),
        ];

        for (i, &n) in norms.iter().enumerate() {
            let pair = encode_u12(n);
            out[4 + i * 2] = pair[0];
            out[4 + i * 2 + 1] = pair[1];
        }
        let csum = encode_checksum(&out[..68]);
        out[68..72].copy_from_slice(&csum);
        out
    }

    /// 编码为 UTF-8 字符串。
    #[must_use]
    pub fn encode_string(&self) -> String {
        let bytes = self.encode_ascii();
        String::from_utf8(bytes.to_vec()).unwrap_or_default()
    }

    /// 从 72 字节 ASCII 串解码并校验。
    pub fn decode_ascii(code: &str) -> Result<Self, TimbreLawError> {
        let b = code.as_bytes();
        if b.len() != FOLK_LAW_BYTES {
            return Err(TimbreLawError::InvalidLength {
                expected: FOLK_LAW_BYTES,
                actual: b.len(),
            });
        }
        if b[0] != b'F' || b[1] != b'2' || b[3] != b'0' {
            return Err(TimbreLawError::InvalidHeader);
        }
        if encode_checksum(&b[..68]) != b[68..72] {
            return Err(TimbreLawError::ChecksumMismatch);
        }
        let kind = match b[2] {
            b'B' => FolkKind::Bowed,
            b'W' => FolkKind::BambooWind,
            other => return Err(TimbreLawError::InvalidTag(other)),
        };

        let mut n = [0.0_f32; 32];
        for i in 0..32 {
            n[i] = decode_u12(b[4 + i * 2], b[4 + i * 2 + 1])?;
        }

        Ok(Self {
            kind,
            attack_ms: log_map(n[0], 10.0, 280.0),
            release_ms: log_map(n[1], 30.0, 450.0),
            portamento_ms: log_map(n[2], 8.0, 220.0),
            scoop_cents: lin_map(n[3], -120.0, 80.0),
            scoop_ms: log_map(n[4], 20.0, 220.0),
            vib_rate_hz: lin_map(n[5], 3.2, 7.5),
            vib_depth_cents: lin_map(n[6], 0.0, 65.0),
            vib_delay_ms: log_map(n[7], 30.0, 320.0),
            vib_asym: n[8],
            vib_amp_mod: lin_map(n[9], 0.0, 0.45),
            bow_or_jet_pos: lin_map(n[10], 0.06, 0.45),
            harmonic_rolloff: lin_map(n[11], 0.4, 2.6),
            vel_to_bright: lin_map(n[12], 0.0, 1.5),
            pressure_drive: lin_map(n[13], 0.05, 1.0),
            friction_mix: lin_map(n[14], 0.01, 0.45),
            friction_hz: log_map(n[15], 700.0, 7500.0),
            friction_q: log_map(n[16], 0.4, 4.5),
            attack_transient: lin_map(n[17], 0.0, 0.70),
            dimo_amount: n[18],
            dimo_hz: log_map(n[19], 1400.0, 4200.0),
            cavity_hp_hz: log_map(n[20], 60.0, 420.0),
            body_f1_hz: log_map(n[21], 140.0, 950.0),
            body_q1: log_map(n[22], 0.6, 7.0),
            body_g1_db: lin_map(n[23], -10.0, 16.0),
            body_f2_hz: log_map(n[24], 450.0, 2600.0),
            body_q2: log_map(n[25], 0.6, 7.0),
            body_g2_db: lin_map(n[26], -10.0, 16.0),
            body_f3_hz: log_map(n[27], 1200.0, 5200.0),
            body_g3_db: lin_map(n[28], -12.0, 14.0),
            high_shelf_hz: log_map(n[29], 2200.0, 11000.0),
            high_shelf_db: lin_map(n[30], -18.0, 8.0),
            room_air_mix: lin_map(n[31], 0.0, 0.65),
        })
    }

    /// 连续 Morph 插值两套民族乐器参数律（如 二胡↔马头琴、洞箫↔竹笛）。
    #[must_use]
    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            kind: if t < 0.5 { self.kind } else { other.kind },
            attack_ms: log_lerp(self.attack_ms, other.attack_ms, t),
            release_ms: log_lerp(self.release_ms, other.release_ms, t),
            portamento_ms: log_lerp(self.portamento_ms, other.portamento_ms, t),
            scoop_cents: lerp(self.scoop_cents, other.scoop_cents, t),
            scoop_ms: log_lerp(self.scoop_ms, other.scoop_ms, t),
            vib_rate_hz: lerp(self.vib_rate_hz, other.vib_rate_hz, t),
            vib_depth_cents: lerp(self.vib_depth_cents, other.vib_depth_cents, t),
            vib_delay_ms: log_lerp(self.vib_delay_ms, other.vib_delay_ms, t),
            vib_asym: lerp(self.vib_asym, other.vib_asym, t),
            vib_amp_mod: lerp(self.vib_amp_mod, other.vib_amp_mod, t),
            bow_or_jet_pos: lerp(self.bow_or_jet_pos, other.bow_or_jet_pos, t),
            harmonic_rolloff: lerp(self.harmonic_rolloff, other.harmonic_rolloff, t),
            vel_to_bright: lerp(self.vel_to_bright, other.vel_to_bright, t),
            pressure_drive: lerp(self.pressure_drive, other.pressure_drive, t),
            friction_mix: lerp(self.friction_mix, other.friction_mix, t),
            friction_hz: log_lerp(self.friction_hz, other.friction_hz, t),
            friction_q: log_lerp(self.friction_q, other.friction_q, t),
            attack_transient: lerp(self.attack_transient, other.attack_transient, t),
            dimo_amount: lerp(self.dimo_amount, other.dimo_amount, t),
            dimo_hz: log_lerp(self.dimo_hz, other.dimo_hz, t),
            cavity_hp_hz: log_lerp(self.cavity_hp_hz, other.cavity_hp_hz, t),
            body_f1_hz: log_lerp(self.body_f1_hz, other.body_f1_hz, t),
            body_q1: log_lerp(self.body_q1, other.body_q1, t),
            body_g1_db: lerp(self.body_g1_db, other.body_g1_db, t),
            body_f2_hz: log_lerp(self.body_f2_hz, other.body_f2_hz, t),
            body_q2: log_lerp(self.body_q2, other.body_q2, t),
            body_g2_db: lerp(self.body_g2_db, other.body_g2_db, t),
            body_f3_hz: log_lerp(self.body_f3_hz, other.body_f3_hz, t),
            body_g3_db: lerp(self.body_g3_db, other.body_g3_db, t),
            high_shelf_hz: log_lerp(self.high_shelf_hz, other.high_shelf_hz, t),
            high_shelf_db: lerp(self.high_shelf_db, other.high_shelf_db, t),
            room_air_mix: lerp(self.room_air_mix, other.room_air_mix, t),
        }
    }

    /// 4 宏旋钮音色塑形（各宏取值 `-1.0..=1.0`，`0.0` 为原始出厂律）。
    ///
    /// - `brightness`：明亮度（谐波滚降 + 高频架 + 笛膜/共鸣峰亮度）；
    /// - `warmth`：温润度（低中频木腔/蟒皮共振体厚度）；
    /// - `expressiveness`：表现力（揉弦深度 + 起音滑音幅度 + 力度动态）；
    /// - `air_or_rosin`：松香/气声/笛膜质感浓度。
    #[must_use]
    pub fn adapt_macros(
        &self,
        brightness: f32,
        warmth: f32,
        expressiveness: f32,
        air_or_rosin: f32,
    ) -> Self {
        let br = brightness.clamp(-1.0, 1.0);
        let wm = warmth.clamp(-1.0, 1.0);
        let ex = expressiveness.clamp(-1.0, 1.0);
        let ar = air_or_rosin.clamp(-1.0, 1.0);
        let mut out = *self;
        out.harmonic_rolloff = (out.harmonic_rolloff - br * 0.45).clamp(0.4, 2.6);
        out.high_shelf_db = (out.high_shelf_db + br * 5.0).clamp(-18.0, 8.0);
        out.body_g3_db = (out.body_g3_db + br * 3.0).clamp(-12.0, 14.0);
        out.body_g1_db = (out.body_g1_db + wm * 4.5).clamp(-10.0, 16.0);
        out.cavity_hp_hz = (out.cavity_hp_hz * libm::powf(0.80, wm)).clamp(60.0, 420.0);
        out.vib_depth_cents = (out.vib_depth_cents * (1.0 + ex * 0.60)).clamp(0.0, 65.0);
        out.scoop_cents = (out.scoop_cents * (1.0 + ex * 0.50)).clamp(-120.0, 80.0);
        out.vib_amp_mod = (out.vib_amp_mod * (1.0 + ex * 0.40)).clamp(0.0, 0.45);
        out.friction_mix = (out.friction_mix * libm::powf(1.8, ar)).clamp(0.01, 0.45);
        if out.dimo_amount > 0.01 {
            out.dimo_amount = (out.dimo_amount + ar * 0.28 + br * 0.14).clamp(0.0, 1.0);
        }
        out
    }
}

/// 轻量二阶双二阶滤波器（纯 `libm`、零分配）。
#[derive(Debug, Clone, Copy)]
struct FolkBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl FolkBiquad {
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
        let f = freq_hz.clamp(20.0, sr * 0.45);
        let q = q.clamp(0.3, 12.0);
        let a = libm::powf(10.0, gain_db.clamp(-24.0, 24.0) / 40.0);
        let w0 = core::f32::consts::TAU * f / sr;
        let cos = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * q);
        let inv_a0 = 1.0 / (1.0 + alpha / a);
        self.b0 = (1.0 + alpha * a) * inv_a0;
        self.b1 = (-2.0 * cos) * inv_a0;
        self.b2 = (1.0 - alpha * a) * inv_a0;
        self.a1 = (-2.0 * cos) * inv_a0;
        self.a2 = (1.0 - alpha / a) * inv_a0;
    }

    fn set_high_shelf(&mut self, sr: f32, freq_hz: f32, gain_db: f32) {
        let f = freq_hz.clamp(200.0, sr * 0.45);
        let a = libm::powf(10.0, gain_db.clamp(-24.0, 12.0) / 40.0);
        let w0 = core::f32::consts::TAU * f / sr;
        let cos = libm::cosf(w0);
        let alpha = libm::sinf(w0) * 0.5 * libm::sqrtf(2.0);
        let two_sqrt_a_alpha = 2.0 * libm::sqrtf(a) * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cos + two_sqrt_a_alpha;
        let inv_a0 = 1.0 / a0;
        self.b0 = (a * ((a + 1.0) + (a - 1.0) * cos + two_sqrt_a_alpha)) * inv_a0;
        self.b1 = (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos)) * inv_a0;
        self.b2 = (a * ((a + 1.0) + (a - 1.0) * cos - two_sqrt_a_alpha)) * inv_a0;
        self.a1 = (2.0 * ((a - 1.0) - (a + 1.0) * cos)) * inv_a0;
        self.a2 = ((a + 1.0) - (a - 1.0) * cos - two_sqrt_a_alpha) * inv_a0;
    }

    fn set_bandpass(&mut self, sr: f32, freq_hz: f32, q: f32) {
        let f = freq_hz.clamp(60.0, sr * 0.45);
        let q = q.clamp(0.3, 12.0);
        let w0 = core::f32::consts::TAU * f / sr;
        let cos = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * q);
        let inv_a0 = 1.0 / (1.0 + alpha);
        self.b0 = alpha * inv_a0;
        self.b1 = 0.0;
        self.b2 = -alpha * inv_a0;
        self.a1 = (-2.0 * cos) * inv_a0;
        self.a2 = (1.0 - alpha) * inv_a0;
    }

    fn set_highpass(&mut self, sr: f32, freq_hz: f32, q: f32) {
        let f = freq_hz.clamp(16.0, sr * 0.35);
        let q = q.clamp(0.4, 2.5);
        let w0 = core::f32::consts::TAU * f / sr;
        let cos = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * q);
        let inv_a0 = 1.0 / (1.0 + alpha);
        self.b0 = 0.5 * (1.0 + cos) * inv_a0;
        self.b1 = -(1.0 + cos) * inv_a0;
        self.b2 = 0.5 * (1.0 + cos) * inv_a0;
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

#[inline]
fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

#[inline]
fn blep_saw(phase: f32, dt: f32) -> f32 {
    let mut s = 2.0 * phase - 1.0;
    s -= poly_blep(phase, dt);
    s
}

/// 腔体与厅堂早期反射环形缓冲长度（2048 样本，48 kHz 下 ~42.6 ms）。
const FOLK_ROOM_RING_LEN: usize = 2048;

/// 民族拉弦与竹管吹奏连续物理建模声部（零堆分配、无锁、纯 `libm`）。
#[derive(Debug, Clone)]
pub struct FolkVoice {
    sr: f32,
    law: FolkTimbreLaw,
    active: bool,
    gate: bool,
    // 音高、滑音、揉弦
    phase: f32,
    current_f0: f32,
    target_f0: f32,
    porta_coeff: f32,
    scoop_env: f32,
    scoop_decay: f32,
    scoop_semis: f32,
    vib_phase: f32,
    vib_env: f32,
    vib_delay_samples: u32,
    vib_elapsed: u32,
    // 弓压 / 气压包络与瞬态
    env: f32,
    attack_coeff: f32,
    release_coeff: f32,
    vel_norm: f32,
    trans_env: f32,
    trans_decay: f32,
    // 有机微抖动与摩擦/气声噪声
    rng: u32,
    drift_lp: f32,
    friction_bp: FolkBiquad,
    breath_low_bp: FolkBiquad,
    // 三极点弦阻尼与木腔/蟒皮辐射上限低通、笛膜非线性共振器
    string_lp1: f32,
    string_lp2: f32,
    string_lp3: f32,
    dimo_bp: FolkBiquad,
    dimo_post_bp: FolkBiquad,
    // 四级固定频率共鸣腔体
    cavity_hp: FolkBiquad,
    body_f1: FolkBiquad,
    body_f2: FolkBiquad,
    body_f3: FolkBiquad,
    high_shelf: FolkBiquad,
    // 三抽头立体声木腔/厅堂早期反射
    room_ring: [f32; FOLK_ROOM_RING_LEN],
    room_pos: usize,
    room_taps: [usize; 3],
    room_lp: [f32; 3],
}

impl FolkVoice {
    /// 构造空闲民族乐器声部。
    #[must_use]
    pub fn new() -> Self {
        Self {
            sr: 48_000.0,
            law: default_erhu_law(),
            active: false,
            gate: false,
            phase: 0.0,
            current_f0: 440.0,
            target_f0: 440.0,
            porta_coeff: 0.01,
            scoop_env: 0.0,
            scoop_decay: 0.999,
            scoop_semis: 0.0,
            vib_phase: 0.0,
            vib_env: 0.0,
            vib_delay_samples: 4800,
            vib_elapsed: 0,
            env: 0.0,
            attack_coeff: 0.002,
            release_coeff: 0.001,
            vel_norm: 0.8,
            trans_env: 0.0,
            trans_decay: 0.99,
            rng: 0x2468_ACE1,
            drift_lp: 0.0,
            friction_bp: FolkBiquad::identity(),
            breath_low_bp: FolkBiquad::identity(),
            string_lp1: 0.0,
            string_lp2: 0.0,
            string_lp3: 0.0,
            dimo_bp: FolkBiquad::identity(),
            dimo_post_bp: FolkBiquad::identity(),
            cavity_hp: FolkBiquad::identity(),
            body_f1: FolkBiquad::identity(),
            body_f2: FolkBiquad::identity(),
            body_f3: FolkBiquad::identity(),
            high_shelf: FolkBiquad::identity(),
            room_ring: [0.0; FOLK_ROOM_RING_LEN],
            room_pos: 0,
            room_taps: [173, 419, 887],
            room_lp: [0.0; 3],
        }
    }

    /// 按参数律配置共鸣腔体与滤波器（零分配；可在音符间调用，保留连奏相位）。
    pub fn configure(&mut self, sample_rate: f32, law: &FolkTimbreLaw) {
        let sr = sanitise_sample_rate(sample_rate);
        let sr_scale = sr / 48_000.0;
        self.sr = sr;
        self.law = *law;

        let atk_samples = (law.attack_ms * 0.001 * sr).max(16.0);
        let rel_samples = (law.release_ms * 0.001 * sr).max(32.0);
        let porta_samples = (law.portamento_ms * 0.001 * sr).max(16.0);
        self.attack_coeff = 1.0 - libm::expf(-2.6 / atk_samples);
        self.release_coeff = 1.0 - libm::expf(-3.2 / rel_samples);
        self.porta_coeff = 1.0 - libm::expf(-3.0 / porta_samples);

        self.vib_delay_samples = (law.vib_delay_ms * 0.001 * sr).max(32.0) as u32;
        self.friction_bp
            .set_bandpass(sr, law.friction_hz, law.friction_q);
        self.dimo_bp.set_bandpass(sr, law.dimo_hz, 2.2);
        self.dimo_post_bp
            .set_bandpass(sr, (law.dimo_hz * 1.18).min(sr * 0.42), 1.05);

        self.cavity_hp.set_highpass(sr, law.cavity_hp_hz, 0.78);
        self.body_f1
            .set_peaking(sr, law.body_f1_hz, law.body_q1, law.body_g1_db);
        self.body_f2
            .set_peaking(sr, law.body_f2_hz, law.body_q2, law.body_g2_db);
        self.body_f3
            .set_peaking(sr, law.body_f3_hz, 2.1, law.body_g3_db);
        self.high_shelf
            .set_high_shelf(sr, law.high_shelf_hz, law.high_shelf_db);

        self.room_taps = [
            ((173.0 * sr_scale) as usize).clamp(32, FOLK_ROOM_RING_LEN - 4),
            ((419.0 * sr_scale) as usize).clamp(64, FOLK_ROOM_RING_LEN - 4),
            ((887.0 * sr_scale) as usize).clamp(128, FOLK_ROOM_RING_LEN - 4),
        ];
    }

    /// 触发 MIDI 音符（`legato = true` 时保持弓/气息连贯，平滑滑音过渡）。
    pub fn note_on(
        &mut self,
        sample_rate: f32,
        law: &FolkTimbreLaw,
        midi_note: u8,
        velocity: u8,
        legato: bool,
    ) {
        let semitones = i32::from(midi_note) - 69;
        let f0 = 440.0 * libm::powf(2.0, semitones as f32 / 12.0);
        self.note_on_hz(sample_rate, law, f0, velocity, legato);
    }

    /// 以基频触发音符（零堆分配）。
    pub fn note_on_hz(
        &mut self,
        sample_rate: f32,
        law: &FolkTimbreLaw,
        f0_hz: f32,
        velocity: u8,
        legato: bool,
    ) {
        self.configure(sample_rate, law);
        let f0 = f0_hz.clamp(45.0, self.sr * 0.22);
        self.vel_norm = (f32::from(velocity.clamp(1, 127)) / 127.0).clamp(0.05, 1.0);
        self.target_f0 = f0;
        self.breath_low_bp
            .set_bandpass(self.sr, (f0 * 1.15).clamp(120.0, 2400.0), 1.4);

        let scoop_tau = (law.scoop_ms * 0.001 * self.sr).max(32.0);
        self.scoop_decay = libm::expf(-1.0 / scoop_tau);
        self.scoop_semis = law.scoop_cents / 100.0;

        if !legato || !self.active || self.env < 0.05 {
            self.current_f0 = f0;
            self.scoop_env = 1.0;
            self.vib_elapsed = 0;
            self.vib_env = 0.0;
            self.trans_env = 1.0;
            let trans_ms = match law.kind {
                FolkKind::Bowed => 22.0,
                FolkKind::BambooWind => 16.0,
            };
            self.trans_decay = libm::expf(-1.0 / (trans_ms * 0.001 * self.sr).max(16.0));
            if !self.active {
                self.phase = 0.0;
                self.vib_phase = 0.0;
                self.string_lp1 = 0.0;
                self.string_lp2 = 0.0;
                self.string_lp3 = 0.0;
                self.drift_lp = 0.0;
                self.friction_bp.reset();
                self.breath_low_bp.reset();
                self.dimo_bp.reset();
                self.dimo_post_bp.reset();
                self.cavity_hp.reset();
                self.body_f1.reset();
                self.body_f2.reset();
                self.body_f3.reset();
                self.high_shelf.reset();
                self.room_ring.fill(0.0);
                self.room_lp = [0.0; 3];
                self.rng = ((f0.to_bits() ^ (u32::from(velocity) << 16)) | 1)
                    .wrapping_mul(0x9E37_79B9)
                    | 1;
            }
        } else {
            // 连奏：保留当前基频平滑滑音，轻微回落揉弦后自然重新绽放。
            self.scoop_env = 0.25;
            self.vib_elapsed = self.vib_delay_samples / 2;
            self.vib_env *= 0.35;
            self.trans_env = 0.20;
        }

        self.active = true;
        self.gate = true;
    }

    /// 释放音符，平滑收弓/收气进入余韵。
    #[inline]
    pub fn note_off(&mut self) {
        self.gate = false;
    }

    /// 当前声部是否仍在发声或余韵衰减中。
    #[inline]
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active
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

    /// 逐样本立体声物理建模合成（零分配、无锁、纯 `libm`）。
    #[inline]
    pub fn process_stereo(&mut self) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }

        // 1. 弓压 / 气压平滑包络
        let target_env = if self.gate { self.vel_norm } else { 0.0 };
        let coeff = if self.gate {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env = flush_denormal(self.env + (target_env - self.env) * coeff);

        // 2. 连奏滑音 + 起音微滑音 + 延迟渐入揉弦（含二胡压揉上偏不对称）
        self.current_f0 += (self.target_f0 - self.current_f0) * self.porta_coeff;
        self.scoop_env = flush_denormal(self.scoop_env * self.scoop_decay);

        if self.gate {
            if self.vib_elapsed < self.vib_delay_samples {
                self.vib_elapsed += 1;
            } else {
                let vib_rise = 1.0 / (0.14 * self.sr).max(64.0);
                self.vib_env = (self.vib_env + vib_rise).min(1.0);
            }
        } else {
            self.vib_env = flush_denormal(self.vib_env * 0.9994);
        }

        let n_white = self.next_noise();
        self.drift_lp = flush_denormal(self.drift_lp + (n_white - self.drift_lp) * 0.0008);

        self.vib_phase += core::f32::consts::TAU * self.law.vib_rate_hz / self.sr;
        if self.vib_phase >= core::f32::consts::TAU {
            self.vib_phase -= core::f32::consts::TAU;
        }
        let vib_sin = libm::sinf(self.vib_phase);
        // 压揉不对称：将正弦向正半周偏移（压弦使音高上移）
        let vib_shaped = vib_sin + self.law.vib_asym * (0.5 * (1.0 + vib_sin) - 0.5);
        let vib_semis = (self.law.vib_depth_cents / 100.0) * self.vib_env * vib_shaped;

        // 管乐吹力微升音高（真笛/箫强吹时偏高 ~6–10 音分）
        let breath_pitch_semis = match self.law.kind {
            FolkKind::BambooWind => (self.env - 0.5) * 0.07,
            FolkKind::Bowed => 0.0,
        };
        let total_semis = self.scoop_semis * self.scoop_env
            + vib_semis
            + breath_pitch_semis
            + self.drift_lp * 0.06;
        let f_inst =
            (self.current_f0 * libm::powf(2.0, total_semis / 12.0)).clamp(40.0, self.sr * 0.24);
        let dt = f_inst / self.sr;
        self.phase += dt;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }

        // 同步弓压 / 气压调制（气震音与运弓起伏）
        let dyn_mod = (1.0 + self.law.vib_amp_mod * self.vib_env * vib_sin).clamp(0.45, 1.55);
        let pressure = (self.env * dyn_mod).clamp(0.0, 1.35);

        self.trans_env = flush_denormal(self.trans_env * self.trans_decay);
        let n_friction = self.friction_bp.process(n_white);

        // 3. 物理激发器核心
        let raw_exc = match self.law.kind {
            FolkKind::Bowed => {
                // 解析 Helmholtz 弓位梳状波：saw(φ) - saw(φ + β) 精确复现 sin(k π β) 谐波包络
                let beta = self.law.bow_or_jet_pos.clamp(0.06, 0.45);
                let mut ph2 = self.phase + beta;
                if ph2 >= 1.0 {
                    ph2 -= 1.0;
                }
                // 低音区（马头琴 <240 Hz）自动增加温润基频辐射权重并收柔高次锯齿谐波，二胡 (>=293 Hz) 保持 0 偏移
                let low_warm = ((240.0 - f_inst) / 140.0).clamp(0.0, 1.0);
                let fund = libm::sinf(self.phase * core::f32::consts::TAU);
                let comb_w = 0.48 - 0.12 * low_warm;
                let fund_w = 0.24 + 0.18 * low_warm;
                let helmholtz =
                    (blep_saw(self.phase, dt) - blep_saw(ph2, dt)) * comb_w + fund * fund_w;

                // 弓毛接触点温和粘滑非线性（置于弦阻尼与木腔辐射低通之前，彻底消除锯齿毛刺）
                let drive = 1.0 + self.law.pressure_drive * (0.55 + 0.65 * pressure);
                let asym = helmholtz + 0.14 * self.law.pressure_drive * helmholtz * helmholtz.abs();
                let excited = fast_tanh_pade76(asym * drive) / drive;

                // 音高追踪弦阻尼 + 木箱/蟒皮辐射上限三极点低通（-18 dB/oct 丝滑滚降）
                let bright =
                    (0.32 + pressure * (0.48 + self.law.vel_to_bright * 0.50)).clamp(0.2, 1.85);
                let body_ceiling =
                    (self.law.high_shelf_hz * (0.72 - 0.18 * low_warm)).clamp(1150.0, 4200.0);
                let cutoff_hz = (f_inst
                    * (1.7 + (5.8 - 2.2 * low_warm) * bright / self.law.harmonic_rolloff.max(0.5)))
                .clamp(f_inst * 1.30, body_ceiling);
                let lp_a = (1.0 - libm::expf(-core::f32::consts::TAU * cutoff_hz / self.sr))
                    .clamp(0.015, 0.92);
                self.string_lp1 =
                    flush_denormal(self.string_lp1 + (excited - self.string_lp1) * lp_a);
                self.string_lp2 =
                    flush_denormal(self.string_lp2 + (self.string_lp1 - self.string_lp2) * lp_a);
                self.string_lp3 =
                    flush_denormal(self.string_lp3 + (self.string_lp2 - self.string_lp3) * lp_a);

                let bowed = self.string_lp3 * pressure * 1.18;

                // 马尾松香颗粒摩擦（置于低通之后，独立模拟真实弓毛在琴码处的空气擦弦质感）
                let rosin_mod = 0.58 + 0.42 * self.string_lp3.abs().min(1.0);
                let rosin = n_friction * self.law.friction_mix * pressure * rosin_mod * 1.35;
                // 起音咬弦瞬态
                let bite =
                    n_friction * self.law.attack_transient * self.trans_env * self.vel_norm * 1.05;
                // 可选桥码丝弦光泽（轻柔无毛刺）
                let bridge_shimmer = if self.law.dimo_amount > 0.01 {
                    let m = self.dimo_bp.process(bowed);
                    fast_tanh_pade76(m * (1.2 + 1.1 * pressure)) * self.law.dimo_amount * 0.14
                } else {
                    0.0
                };
                bowed + rosin + bite + bridge_shimmer
            }
            FolkKind::BambooWind => {
                // 竹管气鸣驻波（基频 + 气压非线性耦合 2~5 次谐波，零混叠）
                let ph = self.phase * core::f32::consts::TAU;
                let p_lin = pressure.clamp(0.0, 1.3);
                let p_bright =
                    libm::powf(p_lin.max(1e-4), 1.35) * (0.65 + self.law.vel_to_bright * 0.55);
                let even_bal = ((self.law.bow_or_jet_pos - 0.06) / 0.39).clamp(0.0, 1.0);
                let roll = self.law.harmonic_rolloff.max(0.4);

                let s1 = libm::sinf(ph);
                let s2 = libm::sinf(2.0 * ph);
                let s3 = libm::sinf(3.0 * ph);
                let s4 = libm::sinf(4.0 * ph);
                let s5 = libm::sinf(5.0 * ph);

                let h2 = (0.14 + 0.44 * even_bal) * p_bright / libm::powf(2.0, roll * 0.45);
                let h3 = (0.16 + 0.22 * (1.0 - 0.4 * even_bal)) * p_bright
                    / libm::powf(3.0, roll * 0.55);
                let h4 = (0.04 + 0.16 * even_bal) * p_bright / libm::powf(4.0, roll * 0.70);
                let h5 = (0.03 + 0.12 * even_bal) * p_bright / libm::powf(5.0, roll * 0.80);

                // 气流微扰令长音如真人气息般呼吸起伏
                let breath_jitter = 1.0 + self.drift_lp * 0.08;
                let bore =
                    (s1 + h2 * s2 + h3 * s3 + h4 * s4 + h5 * s5) * p_lin * breath_jitter * 0.72;
                let bore_sat = fast_tanh_pade76(bore * (1.0 + self.law.pressure_drive * 1.1))
                    / (1.0 + self.law.pressure_drive * 0.85);

                // 笛膜（Dimo）阈值非线性振动层：弱吹清甜、中强吹与气震音峰值触发脆亮竹膜共振
                let dimo_sig = if self.law.dimo_amount > 0.01 {
                    let over_thresh = (p_lin - 0.16).max(0.0);
                    let drive = 2.0 + 6.5 * over_thresh * self.law.dimo_amount;
                    // 将竹管声压与高阶微谐波注入膜孔共振器
                    let mem_in =
                        bore_sat + (0.28 * s3 + 0.20 * s4 + 0.14 * s5) * over_thresh * p_lin;
                    let mem_bp = self.dimo_bp.process(mem_in);
                    let buzz =
                        fast_tanh_pade76(mem_bp * drive + 0.65 * drive * mem_bp * mem_bp.abs())
                            - mem_bp * 0.30;
                    let hi_tame = 1.0 / (1.0 + (f_inst - 720.0).max(0.0) / 1450.0);
                    self.dimo_post_bp.process(buzz)
                        * self.law.dimo_amount
                        * (0.35 + 1.10 * over_thresh)
                        * 1.32
                        * hi_tame
                } else {
                    0.0
                };

                // 吹口边棱气声湍流（洞箫凸显温润气声，竹笛凸显紧致吐音与高频空气感）
                let jet_mod = 0.72 + 0.28 * s1.abs();
                let breath_hi =
                    n_friction * self.law.friction_mix * (0.30 + 0.70 * p_lin) * jet_mod * 1.40;
                let breath_lo =
                    self.breath_low_bp.process(n_white) * self.law.friction_mix * p_lin * 0.55;
                let tongue =
                    n_friction * self.law.attack_transient * self.trans_env * self.vel_norm * 1.65;

                bore_sat + dimo_sig + breath_hi + breath_lo + tongue
            }
        };

        // 4. 固定频率共鸣腔体（蟒皮琴筒 / 马头琴梯形木箱 / 竹笛管腔 / 洞箫竹筒）
        let x = self.cavity_hp.process(raw_exc);
        let x = self.body_f1.process(x);
        let x = self.body_f2.process(x);
        let x = self.body_f3.process(x);
        let mono = self.high_shelf.process(x);

        // 5. 三抽头立体声木腔/厅堂早期反射
        let mask = FOLK_ROOM_RING_LEN - 1;
        let t0 = self.room_ring[(self.room_pos + FOLK_ROOM_RING_LEN - self.room_taps[0]) & mask];
        let t1 = self.room_ring[(self.room_pos + FOLK_ROOM_RING_LEN - self.room_taps[1]) & mask];
        let t2 = self.room_ring[(self.room_pos + FOLK_ROOM_RING_LEN - self.room_taps[2]) & mask];
        self.room_lp[0] = flush_denormal(self.room_lp[0] * 0.52 + t0 * 0.48);
        self.room_lp[1] = flush_denormal(self.room_lp[1] * 0.58 + t1 * 0.42);
        self.room_lp[2] = flush_denormal(self.room_lp[2] * 0.64 + t2 * 0.36);

        let fb = (self.room_lp[0] - self.room_lp[1] + self.room_lp[2]) * 0.24;
        self.room_ring[self.room_pos] = flush_denormal(mono + fb);
        self.room_pos = (self.room_pos + 1) & mask;

        let mix = self.law.room_air_mix.clamp(0.0, 0.65);
        let er_l = (self.room_lp[0] * 0.58 - self.room_lp[1] * 0.36 + self.room_lp[2] * 0.44) * mix;
        let er_r =
            (-self.room_lp[0] * 0.42 + self.room_lp[1] * 0.56 + self.room_lp[2] * 0.40) * mix;

        let out_l = fast_tanh_pade76((mono + er_l) * 0.92);
        let out_r = fast_tanh_pade76((mono + er_r) * 0.92);

        if !self.gate && self.env < 1e-4 && out_l.abs() < 1e-5 && out_r.abs() < 1e-5 {
            self.active = false;
        }
        (out_l, out_r)
    }
}

impl Default for FolkVoice {
    fn default() -> Self {
        Self::new()
    }
}

/// 默认二胡初始声学先验（将由多帧 MFCC + Log-Mel 启发式精炼更新为最终 72 字节库）。
#[must_use]
pub fn default_erhu_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Bowed,
        attack_ms: 72.0,
        release_ms: 145.0,
        portamento_ms: 68.0,
        scoop_cents: -42.0,
        scoop_ms: 82.0,
        vib_rate_hz: 5.35,
        vib_depth_cents: 26.0,
        vib_delay_ms: 125.0,
        vib_asym: 0.62,
        vib_amp_mod: 0.16,
        bow_or_jet_pos: 0.145,
        harmonic_rolloff: 1.25,
        vel_to_bright: 0.88,
        pressure_drive: 0.34,
        friction_mix: 0.068,
        friction_hz: 2900.0,
        friction_q: 1.55,
        attack_transient: 0.18,
        dimo_amount: 0.08,
        dimo_hz: 2500.0,
        cavity_hp_hz: 235.0,
        body_f1_hz: 550.0,
        body_q1: 2.7,
        body_g1_db: 10.0,
        body_f2_hz: 1300.0,
        body_q2: 2.8,
        body_g2_db: 8.0,
        body_f3_hz: 2700.0,
        body_g3_db: 3.8,
        high_shelf_hz: 4500.0,
        high_shelf_db: -8.5,
        room_air_mix: 0.28,
    }
}

/// 默认马头琴初始声学先验。
#[must_use]
pub fn default_morin_khuur_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Bowed,
        attack_ms: 56.0,
        release_ms: 165.0,
        portamento_ms: 88.0,
        scoop_cents: -54.0,
        scoop_ms: 95.0,
        vib_rate_hz: 4.45,
        vib_depth_cents: 30.0,
        vib_delay_ms: 145.0,
        vib_asym: 0.35,
        vib_amp_mod: 0.18,
        bow_or_jet_pos: 0.165,
        harmonic_rolloff: 1.55,
        vel_to_bright: 0.72,
        pressure_drive: 0.32,
        friction_mix: 0.135,
        friction_hz: 2450.0,
        friction_q: 1.05,
        attack_transient: 0.26,
        dimo_amount: 0.03,
        dimo_hz: 1950.0,
        cavity_hp_hz: 88.0,
        body_f1_hz: 245.0,
        body_q1: 2.2,
        body_g1_db: 11.5,
        body_f2_hz: 760.0,
        body_q2: 2.2,
        body_g2_db: 6.0,
        body_f3_hz: 1420.0,
        body_g3_db: 3.2,
        high_shelf_hz: 3600.0,
        high_shelf_db: -7.5,
        room_air_mix: 0.34,
    }
}

/// 默认中国曲笛初始声学先验（含显著笛膜非线性共振）。
#[must_use]
pub fn default_dizi_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::BambooWind,
        attack_ms: 36.0,
        release_ms: 115.0,
        portamento_ms: 32.0,
        scoop_cents: -16.0,
        scoop_ms: 48.0,
        vib_rate_hz: 5.65,
        vib_depth_cents: 22.0,
        vib_delay_ms: 110.0,
        vib_asym: 0.05,
        vib_amp_mod: 0.24,
        bow_or_jet_pos: 0.32,
        harmonic_rolloff: 0.95,
        vel_to_bright: 1.05,
        pressure_drive: 0.38,
        friction_mix: 0.11,
        friction_hz: 3600.0,
        friction_q: 1.35,
        attack_transient: 0.36,
        dimo_amount: 0.72,
        dimo_hz: 2550.0,
        cavity_hp_hz: 310.0,
        body_f1_hz: 620.0,
        body_q1: 1.8,
        body_g1_db: 4.5,
        body_f2_hz: 1650.0,
        body_q2: 2.1,
        body_g2_db: 5.8,
        body_f3_hz: 3150.0,
        body_g3_db: 6.2,
        high_shelf_hz: 6800.0,
        high_shelf_db: -2.0,
        room_air_mix: 0.30,
    }
}

/// 默认洞箫初始声学先验（零笛膜、深沉竹筒与柔润边棱气声）。
#[must_use]
pub fn default_xiao_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::BambooWind,
        attack_ms: 95.0,
        release_ms: 190.0,
        portamento_ms: 58.0,
        scoop_cents: -26.0,
        scoop_ms: 85.0,
        vib_rate_hz: 4.65,
        vib_depth_cents: 16.0,
        vib_delay_ms: 175.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.18,
        bow_or_jet_pos: 0.11,
        harmonic_rolloff: 1.85,
        vel_to_bright: 0.62,
        pressure_drive: 0.22,
        friction_mix: 0.24,
        friction_hz: 1850.0,
        friction_q: 0.92,
        attack_transient: 0.26,
        dimo_amount: 0.0,
        dimo_hz: 1800.0,
        cavity_hp_hz: 180.0,
        body_f1_hz: 480.0,
        body_q1: 1.9,
        body_g1_db: 6.5,
        body_f2_hz: 1180.0,
        body_q2: 1.8,
        body_g2_db: 3.8,
        body_f3_hz: 2350.0,
        body_g3_db: -2.5,
        high_shelf_hz: 4200.0,
        high_shelf_db: -8.5,
        room_air_mix: 0.36,
    }
}

/// 4 套内置民族乐器 72 字节参数律库（多帧 MFCC + 24 频带 Log-Mel 启发式精炼）。
pub const FOLK_TIMBRE_LIBRARY: [(&str, &str); 4] = [
    (
        "erhu_concert",
        "F2B0l6lOpUY9lqf_ZmmlnrWwCps2nwhLbGgBAARjKEjc3CrxxfrdqstZzQj3w5mZcdgiD5od",
    ),
    (
        "morin_khuur",
        "F2B0hFoSuTVHplSmdiqmWZZma3ooZ6RSlDiPMkQKEMF7BPa7qIqzjYVTmpKbqMRUlZS-n6PN",
    ),
    (
        "dizi_qudi",
        "F2W0YmfwaxhRXXkdVqjIDNiIbTRemsSQYer3f0bo-6m-vLyWBokIpffJrjzM3bxUg6W_KhMO",
    ),
    (
        "xiao_bamboo",
        "F2W0rPrnmQeFmnVlPwvrAAZmNUjCU6Q5mwYxXvRBAAOpn3xYdandq2WRyuYtfJhAL4lSc_0V",
    ),
];

/// 按名称查找内置民族乐器 72 字节参数律（若尚未嵌入精炼串则回退到声学先验）。
#[must_use]
pub fn lookup_folk_law(name: &str) -> Option<FolkTimbreLaw> {
    if let Some((_, code)) = FOLK_TIMBRE_LIBRARY.iter().find(|&&(n, _)| n == name)
        && let Ok(law) = FolkTimbreLaw::decode_ascii(code)
    {
        return Some(law);
    }
    match name {
        "erhu_concert" => Some(default_erhu_law()),
        "morin_khuur" => Some(default_morin_khuur_law()),
        "dizi_qudi" => Some(default_dizi_law()),
        "xiao_bamboo" => Some(default_xiao_law()),
        _ => None,
    }
}

/// 按序号（`0..4`）查找内置民族乐器参数律。
#[must_use]
pub fn folk_law_by_index(index: usize) -> Option<FolkTimbreLaw> {
    let &(name, _) = FOLK_TIMBRE_LIBRARY.get(index)?;
    lookup_folk_law(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folk_law_ascii_roundtrip_and_checksum() {
        for law in [
            default_erhu_law(),
            default_morin_khuur_law(),
            default_dizi_law(),
            default_xiao_law(),
        ] {
            let code = law.encode_string();
            assert_eq!(code.len(), FOLK_LAW_BYTES);
            let decoded = FolkTimbreLaw::decode_ascii(&code).expect("decode folk law");
            assert_eq!(decoded.kind, law.kind);
            assert!((decoded.body_f1_hz - law.body_f1_hz).abs() < 2.0);
            assert!((decoded.dimo_amount - law.dimo_amount).abs() < 0.002);

            let mut corrupted = code.into_bytes();
            corrupted[10] = if corrupted[10] == b'A' { b'B' } else { b'A' };
            let corrupted = String::from_utf8(corrupted).unwrap();
            assert_eq!(
                FolkTimbreLaw::decode_ascii(&corrupted),
                Err(TimbreLawError::ChecksumMismatch)
            );
        }
    }

    #[test]
    fn all_four_folk_instruments_render_finite_stereo_with_legato() {
        let presets = [
            ("erhu_concert", 62u8, 69u8),
            ("morin_khuur", 46u8, 53u8),
            ("dizi_qudi", 74u8, 79u8),
            ("xiao_bamboo", 62u8, 67u8),
        ];
        for (name, n1, n2) in presets {
            let law = lookup_folk_law(name).expect("preset");
            let mut voice = FolkVoice::new();
            voice.note_on(48_000.0, &law, n1, 100, false);
            let mut peak = 0.0_f32;
            let mut diff = 0.0_f32;
            for i in 0..24_000 {
                if i == 12_000 {
                    voice.note_on(48_000.0, &law, n2, 108, true);
                }
                let (l, r) = voice.process_stereo();
                assert!(l.is_finite() && r.is_finite(), "{name} non-finite");
                peak = peak.max(l.abs().max(r.abs()));
                diff = diff.max((l - r).abs());
            }
            assert!(peak > 0.05, "{name} too quiet: {peak}");
            assert!(diff > 0.002, "{name} not stereo: {diff}");
        }
    }
}
