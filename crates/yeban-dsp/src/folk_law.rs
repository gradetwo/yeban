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

/// 民族乐器连续/弹拨/金石激发物理族类（五族统一编码进 72 字节 `F2<kind>0...`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolkKind {
    /// 连续拉弦族（二胡、马头琴）：Helmholtz 弓位梳状弦 + 粘滑非线性 + 松香擦弦 + 共鸣腔体。
    Bowed,
    /// 竹管与陶腔气鸣族（中国竹笛、洞箫、陶埙、苗族大筒箫）：气压耦合驻波 + 边棱气声 + 笛膜共振。
    BambooWind,
    /// 自由簧与双簧管族（唢呐、芦笙、葫芦丝、巴乌）：非对称簧片非线性激励 + 葫芦/竹管/铜碗共振峰。
    FreeReed,
    /// 民族弹拨丝弦族（古琴、琵琶、中阮、三弦）：Karplus-Strong 分数延迟波导弦 + 拨位梳状 + 走手滑音 + 蟒皮/木腔共振。
    Plucked,
    /// 金石钟磬模态族（编钟、编磬）：8 模态非谐振青铜钟/玉石磬振子组 + 击槌瞬态 + 双模拍频余韵。
    Metallophone,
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
            FolkKind::FreeReed => b'R',
            FolkKind::Plucked => b'P',
            FolkKind::Metallophone => b'M',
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
            b'R' => FolkKind::FreeReed,
            b'P' => FolkKind::Plucked,
            b'M' => FolkKind::Metallophone,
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

/// 弹拨波导弦定长环形延迟线（1536 样本，48 kHz 下覆盖低至 ~31 Hz，96 kHz 下覆盖古琴一弦 C2）。
const FOLK_PLUCK_RING_LEN: usize = 1536;

/// 金石钟磬模态振子数量（定长零分配）。
const FOLK_METAL_MODES: usize = 8;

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
    // 弹拨波导弦（Karplus-Strong 零分配定长状态）
    pluck_ring: [f32; FOLK_PLUCK_RING_LEN],
    pluck_pos: usize,
    pluck_lp: f32,
    pluck_dc_x: f32,
    pluck_dc_y: f32,
    pluck_energy: f32,
    // 金石钟磬 8 模态非谐振振子组
    metal_phase: [f32; FOLK_METAL_MODES],
    metal_amp: [f32; FOLK_METAL_MODES],
    metal_decay: [f32; FOLK_METAL_MODES],
    metal_ratio: [f32; FOLK_METAL_MODES],
    // 自由簧协鸣附加相位（芦笙五度/八度和声簧管）
    symp_phase: f32,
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
            pluck_ring: [0.0; FOLK_PLUCK_RING_LEN],
            pluck_pos: 0,
            pluck_lp: 0.0,
            pluck_dc_x: 0.0,
            pluck_dc_y: 0.0,
            pluck_energy: 0.0,
            metal_phase: [0.0; FOLK_METAL_MODES],
            metal_amp: [0.0; FOLK_METAL_MODES],
            metal_decay: [0.999; FOLK_METAL_MODES],
            metal_ratio: [1.0; FOLK_METAL_MODES],
            symp_phase: 0.0,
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
                FolkKind::FreeReed => 14.0,
                FolkKind::Plucked => 9.0,
                FolkKind::Metallophone => 6.0,
            };
            self.trans_decay = libm::expf(-1.0 / (trans_ms * 0.001 * self.sr).max(12.0));
            if !self.active {
                self.phase = 0.0;
                self.vib_phase = 0.0;
                self.symp_phase = 0.0;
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

        // 弹拨波导弦：非连奏时注入拨位梳状激励；连奏时保留弦能量实现古琴走手音/琵琶推拉音
        if law.kind == FolkKind::Plucked && (!legato || !self.active || self.pluck_energy < 1e-3) {
            let period = (self.sr / f0).clamp(16.0, (FOLK_PLUCK_RING_LEN - 4) as f32) as usize;
            let beta = law.bow_or_jet_pos.clamp(0.06, 0.45);
            let comb_off =
                ((period as f32 * beta) as usize).clamp(1, period.saturating_sub(1).max(1));
            self.pluck_ring.fill(0.0);
            self.pluck_pos = period % FOLK_PLUCK_RING_LEN;
            self.pluck_lp = 0.0;
            self.pluck_dc_x = 0.0;
            self.pluck_dc_y = 0.0;
            let mut raw_buf = [0.0_f32; FOLK_PLUCK_RING_LEN];
            let mut lp = 0.0_f32;
            let bright_a = (0.16
                + (1.0 - (law.harmonic_rolloff - 0.4) / 2.2).clamp(0.0, 1.0) * 0.72
                + self.vel_norm * 0.14 * law.vel_to_bright)
                .clamp(0.14, 0.94);
            let mut mean = 0.0_f32;
            for item in raw_buf.iter_mut().take(period) {
                let wn = self.next_noise();
                lp += (wn - lp) * bright_a;
                *item = lp;
                mean += lp;
            }
            mean /= period.max(1) as f32;
            let amp = 0.55 + 0.55 * self.vel_norm;
            let fund_seed =
                (0.16 + 0.24 * ((law.harmonic_rolloff - 0.8) / 1.8).clamp(0.0, 1.0)) * amp;
            for i in 0..period {
                let delayed = raw_buf[(i + period - comb_off) % period] - mean;
                let comb = (raw_buf[i] - mean) - 0.72 * delayed;
                let sin_seed =
                    libm::sinf(core::f32::consts::TAU * i as f32 / period as f32) * fund_seed;
                self.pluck_ring[i] = (comb * 0.72 * amp + sin_seed).clamp(-1.4, 1.4);
            }
            self.pluck_energy = amp;
        }

        // 金石钟磬：非谐振 8 模态敲击激发（编钟 vs 编磬）
        if law.kind == FolkKind::Metallophone {
            let is_bell = law.bow_or_jet_pos >= 0.22;
            let ratios: [f32; FOLK_METAL_MODES] = if is_bell {
                // 曾侯乙青铜编钟椭圆钟体双模与高次泛音比
                [1.0, 1.0024, 2.004, 2.42, 3.01, 4.18, 5.42, 6.75]
            } else {
                // 玉石/石灰岩编磬 L 形石板洁净基频与稀疏高 Q 石质泛音比
                [1.0, 1.0012, 2.756, 2.762, 5.404, 4.12, 6.85, 8.93]
            };
            let base_amps: [f32; FOLK_METAL_MODES] = if is_bell {
                [
                    1.00,
                    0.52 * law.dimo_amount.max(0.18),
                    0.56,
                    0.34,
                    0.26,
                    0.16,
                    0.10,
                    0.06,
                ]
            } else {
                [
                    1.00,
                    0.26 * law.dimo_amount.max(0.10),
                    0.28,
                    0.12,
                    0.11,
                    0.06,
                    0.04,
                    0.025,
                ]
            };
            let roll = law.harmonic_rolloff.max(0.5);
            let t60_base = (law.release_ms * 0.0085).clamp(0.45, 4.2);
            let vel_bright = 0.55 + 0.55 * self.vel_norm * (0.6 + 0.4 * law.vel_to_bright);
            for m in 0..FOLK_METAL_MODES {
                self.metal_ratio[m] = ratios[m];
                let freq_m = f0 * ratios[m];
                if freq_m >= self.sr * 0.43 {
                    self.metal_amp[m] = 0.0;
                    self.metal_decay[m] = 0.99;
                    continue;
                }
                let hi_scale = if m <= 1 {
                    1.0
                } else {
                    vel_bright / libm::powf(ratios[m], roll * 0.48)
                };
                self.metal_amp[m] = base_amps[m] * hi_scale * self.vel_norm * 0.52;
                let mode_t60 = (t60_base
                    / libm::powf(ratios[m], if is_bell { 0.72 } else { 0.95 }))
                .clamp(0.06, 4.5);
                self.metal_decay[m] = libm::expf(-6.9078 / (mode_t60 * self.sr));
                if !legato || !self.active {
                    self.metal_phase[m] = 0.0;
                }
            }
            self.env = self.vel_norm;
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
            FolkKind::FreeReed => (self.env - 0.5) * 0.09,
            FolkKind::Bowed | FolkKind::Plucked | FolkKind::Metallophone => 0.0,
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
            FolkKind::FreeReed => {
                // 自由簧（葫芦丝/巴乌/芦笙）与锥管双簧（唢呐）连续非线性激发器
                let ph = self.phase * core::f32::consts::TAU;
                let p_lin = pressure.clamp(0.0, 1.35);
                let conical = ((self.law.bow_or_jet_pos - 0.06) / 0.39).clamp(0.0, 1.0);
                let roll = self.law.harmonic_rolloff.max(0.45);
                let p_bright =
                    libm::powf(p_lin.max(1e-4), 1.15) * (0.62 + self.law.vel_to_bright * 0.50);

                // 1) 奇次主导自由簧核（葫芦丝/巴乌丝滑单簧质感）
                let s1 = libm::sinf(ph);
                let s2 = libm::sinf(2.0 * ph);
                let s3 = libm::sinf(3.0 * ph);
                let s5 = libm::sinf(5.0 * ph);
                let s7 = libm::sinf(7.0 * ph);
                let odd_core = (s1
                    + (0.06 + 0.24 * conical) * p_bright * s2 / libm::powf(2.0, roll * 0.40)
                    + (0.34 * p_bright / libm::powf(3.0, roll * 0.45)) * s3
                    + (0.18 * p_bright / libm::powf(5.0, roll * 0.58)) * s5
                    + (0.09 * p_bright / libm::powf(7.0, roll * 0.72)) * s7)
                    * 0.66;

                // 2) 锥管双簧脉冲核（唢呐高亢鼻音与亮泽铜碗泛音）
                let mut ph2 = self.phase + 0.31;
                if ph2 >= 1.0 {
                    ph2 -= 1.0;
                }
                let double_reed =
                    (blep_saw(self.phase, dt) - 0.38 * blep_saw(ph2, dt)) * 0.56 + s1 * 0.22;

                let reed_raw = lerp(odd_core, double_reed, conical);
                let drive = 1.0 + self.law.pressure_drive * (0.85 + 1.35 * p_lin);
                let asym = reed_raw + 0.22 * conical * reed_raw * reed_raw.abs();
                let reed_sat = fast_tanh_pade76(asym * drive) / (0.65 + 0.55 * drive);

                // 三极点音高追踪低通消除锯齿刺耳感
                let body_ceiling = self.law.high_shelf_hz.clamp(1600.0, 6800.0);
                let cutoff_hz = (f_inst * (2.2 + (8.5 * conical + 3.4) * p_bright / roll))
                    .clamp(f_inst * 1.6, body_ceiling);
                let lp_a = (1.0 - libm::expf(-core::f32::consts::TAU * cutoff_hz / self.sr))
                    .clamp(0.02, 0.94);
                self.string_lp1 =
                    flush_denormal(self.string_lp1 + (reed_sat - self.string_lp1) * lp_a);
                self.string_lp2 =
                    flush_denormal(self.string_lp2 + (self.string_lp1 - self.string_lp2) * lp_a);
                self.string_lp3 =
                    flush_denormal(self.string_lp3 + (self.string_lp2 - self.string_lp3) * lp_a);

                let main_reed = self.string_lp3 * p_lin * 1.28;

                // 协鸣副管（芦笙五度/八度和声竹管、葫芦丝微弱附管和声泛音）
                self.symp_phase += dt * 1.498_307; // 纯五度 2^(7/12)
                if self.symp_phase >= 1.0 {
                    self.symp_phase -= 1.0;
                }
                let symp_sig = if self.law.dimo_amount > 0.01 {
                    let sp = self.symp_phase * core::f32::consts::TAU;
                    let fifth_tube = (libm::sinf(sp) + 0.28 * libm::sinf(3.0 * sp)) * 0.28;
                    let oct_tube = libm::sinf(2.0 * ph) * 0.14;
                    (fifth_tube + oct_tube) * self.law.dimo_amount * p_lin * 0.72
                } else {
                    0.0
                };

                let reed_air = n_friction * self.law.friction_mix * p_lin * 1.15;
                let chuff =
                    n_friction * self.law.attack_transient * self.trans_env * self.vel_norm * 1.35;
                main_reed + symp_sig + reed_air + chuff
            }
            FolkKind::Plucked => {
                // Karplus-Strong 分数延迟波导弦（支持古琴走手滑音、琵琶/三弦推拉音与蟒皮/木腔共振）
                // 弦阻尼低通：rolloff 越大越温润（古琴/中阮），越小越清脆（琵琶/三弦）
                let damp = (0.07
                    + 0.36 * ((self.law.harmonic_rolloff - 0.4) / 2.2).clamp(0.0, 1.0))
                .clamp(0.06, 0.46);
                let lp_delay = damp / (1.0 - damp);
                let delay =
                    (self.sr / f_inst - lp_delay).clamp(4.0, (FOLK_PLUCK_RING_LEN - 4) as f32);
                let d_int = delay as usize;
                let d_frac = delay - d_int as f32;
                let idx0 = (self.pluck_pos + FOLK_PLUCK_RING_LEN - d_int) % FOLK_PLUCK_RING_LEN;
                let idx1 = (self.pluck_pos + FOLK_PLUCK_RING_LEN - d_int - 1) % FOLK_PLUCK_RING_LEN;
                let delayed =
                    self.pluck_ring[idx0] * (1.0 - d_frac) + self.pluck_ring[idx1] * d_frac;
                self.pluck_lp =
                    flush_denormal(self.pluck_lp + (delayed - self.pluck_lp) * (1.0 - damp));

                // 自然余韵 T60（release_ms 映射到 0.28s..=4.6s）；松键后适度加快止音
                let t60 = (self.law.release_ms * 0.0095).clamp(0.28, 4.6);
                let gate_mult = if self.gate { 1.0 } else { 2.4 };
                let loop_gain =
                    libm::expf(-6.9078 * gate_mult / (t60 * f_inst.max(45.0))).clamp(0.92, 0.9994);
                let next_sample = flush_denormal(self.pluck_lp * loop_gain);
                self.pluck_ring[self.pluck_pos] = next_sample;
                self.pluck_pos = (self.pluck_pos + 1) % FOLK_PLUCK_RING_LEN;

                // DC 阻塞器防止波导漂移
                let dc_out = next_sample - self.pluck_dc_x + 0.996 * self.pluck_dc_y;
                self.pluck_dc_x = next_sample;
                self.pluck_dc_y = flush_denormal(dc_out);
                self.pluck_energy =
                    flush_denormal(self.pluck_energy * 0.9985 + dc_out.abs() * 0.0015);

                // 拨片/指甲/指肉触弦瞬态 + 三弦蟒皮/琵琶面板非线性弹脆层
                let pick =
                    n_friction * self.law.attack_transient * self.trans_env * self.vel_norm * 1.15;
                let skin_twang = if self.law.dimo_amount > 0.01 {
                    let bp = self.dimo_bp.process(dc_out);
                    fast_tanh_pade76(bp * (1.6 + 2.4 * self.law.pressure_drive))
                        * self.law.dimo_amount
                        * 0.34
                } else {
                    0.0
                };
                dc_out * 1.18 + pick + skin_twang
            }
            FolkKind::Metallophone => {
                // 8 模态非谐振青铜编钟 / 玉石编磬合成器
                let rel_damp = if self.gate { 1.0 } else { 0.99935 };
                let mut sum = 0.0_f32;
                let mut max_amp = 0.0_f32;
                for m in 0..FOLK_METAL_MODES {
                    let a = self.metal_amp[m];
                    if a < 1e-6 {
                        continue;
                    }
                    let dph = core::f32::consts::TAU * (f_inst * self.metal_ratio[m]) / self.sr;
                    self.metal_phase[m] += dph;
                    if self.metal_phase[m] >= core::f32::consts::TAU {
                        self.metal_phase[m] -= core::f32::consts::TAU;
                    }
                    sum += libm::sinf(self.metal_phase[m]) * a;
                    let next_a = flush_denormal(a * self.metal_decay[m] * rel_damp);
                    self.metal_amp[m] = next_a;
                    if next_a > max_amp {
                        max_amp = next_a;
                    }
                }
                self.pluck_energy = max_amp;
                let mallet =
                    n_friction * self.law.attack_transient * self.trans_env * self.vel_norm * 1.05;
                sum * 1.25 + mallet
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

        let tail_silent = match self.law.kind {
            FolkKind::Plucked | FolkKind::Metallophone => self.pluck_energy < 2e-5,
            _ => self.env < 1e-4,
        };
        if !self.gate && tail_silent && out_l.abs() < 1e-5 && out_r.abs() < 1e-5 {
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

/// 陶埙声学先验（亥姆霍兹闭口陶腔纯净基频 + 柔润陶壁气声 + 古朴苍茫低中频共振）。
#[must_use]
pub fn default_taoxun_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::BambooWind,
        attack_ms: 82.0,
        release_ms: 190.0,
        portamento_ms: 52.0,
        scoop_cents: -26.0,
        scoop_ms: 88.0,
        vib_rate_hz: 4.5,
        vib_depth_cents: 12.0,
        vib_delay_ms: 175.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.14,
        bow_or_jet_pos: 0.07,
        harmonic_rolloff: 2.45,
        vel_to_bright: 0.32,
        pressure_drive: 0.12,
        friction_mix: 0.13,
        friction_hz: 1650.0,
        friction_q: 0.85,
        attack_transient: 0.12,
        dimo_amount: 0.0,
        dimo_hz: 2200.0,
        cavity_hp_hz: 160.0,
        body_f1_hz: 430.0,
        body_q1: 2.2,
        body_g1_db: 7.2,
        body_f2_hz: 890.0,
        body_q2: 1.8,
        body_g2_db: 2.2,
        body_f3_hz: 1850.0,
        body_g3_db: -6.5,
        high_shelf_hz: 3200.0,
        high_shelf_db: -12.5,
        room_air_mix: 0.42,
    }
}

/// 古琴声学先验（丝弦/钢尼龙弦柔和指肉拨弦 + 漫长古木槽腹共鸣 + 走手滑音）。
#[must_use]
pub fn default_guqin_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 14.0,
        release_ms: 390.0,
        portamento_ms: 85.0,
        scoop_cents: -18.0,
        scoop_ms: 95.0,
        vib_rate_hz: 4.2,
        vib_depth_cents: 9.0,
        vib_delay_ms: 210.0,
        vib_asym: 0.15,
        vib_amp_mod: 0.04,
        bow_or_jet_pos: 0.28,
        harmonic_rolloff: 1.82,
        vel_to_bright: 0.65,
        pressure_drive: 0.18,
        friction_mix: 0.04,
        friction_hz: 1400.0,
        friction_q: 1.2,
        attack_transient: 0.14,
        dimo_amount: 0.08,
        dimo_hz: 1650.0,
        cavity_hp_hz: 72.0,
        body_f1_hz: 195.0,
        body_q1: 2.0,
        body_g1_db: 6.5,
        body_f2_hz: 520.0,
        body_q2: 1.7,
        body_g2_db: 4.2,
        body_f3_hz: 1380.0,
        body_g3_db: 1.5,
        high_shelf_hz: 4200.0,
        high_shelf_db: -5.5,
        room_air_mix: 0.38,
    }
}

/// 琵琶声学先验（假指甲/拨片清脆靠码弹拨 + 梨木音箱明亮中高音 + 干脆利落颗粒感）。
#[must_use]
pub fn default_pipa_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 10.0,
        release_ms: 145.0,
        portamento_ms: 26.0,
        scoop_cents: -14.0,
        scoop_ms: 42.0,
        vib_rate_hz: 5.4,
        vib_depth_cents: 8.0,
        vib_delay_ms: 140.0,
        vib_asym: 0.30,
        vib_amp_mod: 0.05,
        bow_or_jet_pos: 0.12,
        harmonic_rolloff: 0.92,
        vel_to_bright: 1.05,
        pressure_drive: 0.35,
        friction_mix: 0.06,
        friction_hz: 3600.0,
        friction_q: 1.5,
        attack_transient: 0.44,
        dimo_amount: 0.24,
        dimo_hz: 2650.0,
        cavity_hp_hz: 155.0,
        body_f1_hz: 360.0,
        body_q1: 2.1,
        body_g1_db: 4.5,
        body_f2_hz: 1280.0,
        body_q2: 2.2,
        body_g2_db: 6.2,
        body_f3_hz: 2850.0,
        body_g3_db: 4.2,
        high_shelf_hz: 5800.0,
        high_shelf_db: 1.5,
        room_air_mix: 0.28,
    }
}

/// 唢呐声学先验（高亢锥管双簧哨片 + 铜碗穿透性鼻音共振峰 + 浓郁戏曲滑音与气颤）。
#[must_use]
pub fn default_suona_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::FreeReed,
        attack_ms: 24.0,
        release_ms: 85.0,
        portamento_ms: 36.0,
        scoop_cents: -52.0,
        scoop_ms: 58.0,
        vib_rate_hz: 6.1,
        vib_depth_cents: 26.0,
        vib_delay_ms: 95.0,
        vib_asym: 0.25,
        vib_amp_mod: 0.20,
        bow_or_jet_pos: 0.42,
        harmonic_rolloff: 0.78,
        vel_to_bright: 1.15,
        pressure_drive: 0.78,
        friction_mix: 0.08,
        friction_hz: 3400.0,
        friction_q: 1.6,
        attack_transient: 0.30,
        dimo_amount: 0.0,
        dimo_hz: 2800.0,
        cavity_hp_hz: 280.0,
        body_f1_hz: 940.0,
        body_q1: 2.6,
        body_g1_db: 9.5,
        body_f2_hz: 2150.0,
        body_q2: 2.4,
        body_g2_db: 8.8,
        body_f3_hz: 3650.0,
        body_g3_db: 5.5,
        high_shelf_hz: 5200.0,
        high_shelf_db: -3.5,
        room_air_mix: 0.30,
    }
}

/// 中阮声学先验（圆形满月木腔丰润温厚中音 + 柔和拨片颗粒 + 似大提琴与古典吉他般歌唱余韵）。
#[must_use]
pub fn default_zhongruan_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 12.0,
        release_ms: 265.0,
        portamento_ms: 34.0,
        scoop_cents: -10.0,
        scoop_ms: 48.0,
        vib_rate_hz: 4.8,
        vib_depth_cents: 8.0,
        vib_delay_ms: 160.0,
        vib_asym: 0.15,
        vib_amp_mod: 0.04,
        bow_or_jet_pos: 0.23,
        harmonic_rolloff: 1.48,
        vel_to_bright: 0.78,
        pressure_drive: 0.22,
        friction_mix: 0.05,
        friction_hz: 2200.0,
        friction_q: 1.3,
        attack_transient: 0.24,
        dimo_amount: 0.10,
        dimo_hz: 1850.0,
        cavity_hp_hz: 95.0,
        body_f1_hz: 245.0,
        body_q1: 2.1,
        body_g1_db: 7.2,
        body_f2_hz: 720.0,
        body_q2: 1.9,
        body_g2_db: 4.8,
        body_f3_hz: 1850.0,
        body_g3_db: 1.2,
        high_shelf_hz: 4500.0,
        high_shelf_db: -4.2,
        room_air_mix: 0.32,
    }
}

/// 三弦声学先验（无品蟒皮鼓箱干脆弹性震音 + 鲜明中高频鼻腔韵味 + 灵动滑音）。
#[must_use]
pub fn default_sanxian_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 10.0,
        release_ms: 118.0,
        portamento_ms: 38.0,
        scoop_cents: -28.0,
        scoop_ms: 46.0,
        vib_rate_hz: 5.2,
        vib_depth_cents: 12.0,
        vib_delay_ms: 120.0,
        vib_asym: 0.25,
        vib_amp_mod: 0.06,
        bow_or_jet_pos: 0.14,
        harmonic_rolloff: 1.05,
        vel_to_bright: 0.95,
        pressure_drive: 0.48,
        friction_mix: 0.07,
        friction_hz: 2900.0,
        friction_q: 1.7,
        attack_transient: 0.48,
        dimo_amount: 0.56,
        dimo_hz: 1950.0,
        cavity_hp_hz: 125.0,
        body_f1_hz: 540.0,
        body_q1: 2.4,
        body_g1_db: 6.8,
        body_f2_hz: 1420.0,
        body_q2: 2.3,
        body_g2_db: 6.5,
        body_f3_hz: 2850.0,
        body_g3_db: 2.5,
        high_shelf_hz: 5200.0,
        high_shelf_db: -2.5,
        room_air_mix: 0.24,
    }
}

/// 苗族大筒箫声学先验（粗径巨竹筒低沉浑厚竹腔 + 浓郁低中频山野气息湍流 + 温暖中空奇次泛音）。
#[must_use]
pub fn default_miao_datongxiao_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::BambooWind,
        attack_ms: 78.0,
        release_ms: 195.0,
        portamento_ms: 48.0,
        scoop_cents: -24.0,
        scoop_ms: 82.0,
        vib_rate_hz: 4.4,
        vib_depth_cents: 15.0,
        vib_delay_ms: 165.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.18,
        bow_or_jet_pos: 0.16,
        harmonic_rolloff: 1.78,
        vel_to_bright: 0.58,
        pressure_drive: 0.22,
        friction_mix: 0.22,
        friction_hz: 1450.0,
        friction_q: 0.80,
        attack_transient: 0.24,
        dimo_amount: 0.0,
        dimo_hz: 2200.0,
        cavity_hp_hz: 110.0,
        body_f1_hz: 270.0,
        body_q1: 2.1,
        body_g1_db: 7.4,
        body_f2_hz: 840.0,
        body_q2: 1.9,
        body_g2_db: 4.2,
        body_f3_hz: 1950.0,
        body_g3_db: -3.5,
        high_shelf_hz: 3800.0,
        high_shelf_db: -8.8,
        room_air_mix: 0.40,
    }
}

/// 芦笙声学先验（苗族自由铜簧竹管口琴 + 清亮五度/八度和声共鸣管 + 欢快干脆吐音）。
#[must_use]
pub fn default_lusheng_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::FreeReed,
        attack_ms: 20.0,
        release_ms: 75.0,
        portamento_ms: 14.0,
        scoop_cents: -8.0,
        scoop_ms: 28.0,
        vib_rate_hz: 5.0,
        vib_depth_cents: 4.0,
        vib_delay_ms: 180.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.10,
        bow_or_jet_pos: 0.24,
        harmonic_rolloff: 1.12,
        vel_to_bright: 0.72,
        pressure_drive: 0.44,
        friction_mix: 0.07,
        friction_hz: 2600.0,
        friction_q: 1.3,
        attack_transient: 0.22,
        dimo_amount: 0.46,
        dimo_hz: 2400.0,
        cavity_hp_hz: 175.0,
        body_f1_hz: 620.0,
        body_q1: 2.1,
        body_g1_db: 6.2,
        body_f2_hz: 1580.0,
        body_q2: 2.2,
        body_g2_db: 5.8,
        body_f3_hz: 3100.0,
        body_g3_db: 2.2,
        high_shelf_hz: 5200.0,
        high_shelf_db: -2.0,
        room_air_mix: 0.32,
    }
}

/// 葫芦丝声学先验（云南傣族温润甜美单簧自由簧 + 葫芦腔甜糯中频 + 丝滑歌唱气震音与轻柔副管）。
#[must_use]
pub fn default_hulusi_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::FreeReed,
        attack_ms: 48.0,
        release_ms: 135.0,
        portamento_ms: 38.0,
        scoop_cents: -22.0,
        scoop_ms: 68.0,
        vib_rate_hz: 5.3,
        vib_depth_cents: 18.0,
        vib_delay_ms: 130.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.16,
        bow_or_jet_pos: 0.09,
        harmonic_rolloff: 1.88,
        vel_to_bright: 0.48,
        pressure_drive: 0.26,
        friction_mix: 0.05,
        friction_hz: 1850.0,
        friction_q: 1.1,
        attack_transient: 0.12,
        dimo_amount: 0.12,
        dimo_hz: 1600.0,
        cavity_hp_hz: 195.0,
        body_f1_hz: 540.0,
        body_q1: 2.2,
        body_g1_db: 7.5,
        body_f2_hz: 1180.0,
        body_q2: 2.0,
        body_g2_db: 4.5,
        body_f3_hz: 2450.0,
        body_g3_db: -3.8,
        high_shelf_hz: 3800.0,
        high_shelf_db: -9.0,
        room_air_mix: 0.34,
    }
}

/// 巴乌声学先验（横吹竹管自由簧 + 比葫芦丝更深沉醇厚木质低中频 + 悠扬缠绵颤音）。
#[must_use]
pub fn default_bawu_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::FreeReed,
        attack_ms: 54.0,
        release_ms: 150.0,
        portamento_ms: 44.0,
        scoop_cents: -28.0,
        scoop_ms: 74.0,
        vib_rate_hz: 5.0,
        vib_depth_cents: 21.0,
        vib_delay_ms: 140.0,
        vib_asym: 0.05,
        vib_amp_mod: 0.18,
        bow_or_jet_pos: 0.11,
        harmonic_rolloff: 2.08,
        vel_to_bright: 0.45,
        pressure_drive: 0.28,
        friction_mix: 0.06,
        friction_hz: 1550.0,
        friction_q: 1.0,
        attack_transient: 0.14,
        dimo_amount: 0.0,
        dimo_hz: 1600.0,
        cavity_hp_hz: 145.0,
        body_f1_hz: 380.0,
        body_q1: 2.2,
        body_g1_db: 8.2,
        body_f2_hz: 960.0,
        body_q2: 2.0,
        body_g2_db: 4.2,
        body_f3_hz: 2150.0,
        body_g3_db: -5.2,
        high_shelf_hz: 3400.0,
        high_shelf_db: -10.5,
        room_air_mix: 0.36,
    }
}

/// 编钟声学先验（曾侯乙青铜椭圆钟体非谐振泛音列 + 双模拍频辉光 + 庄严宏大余韵）。
#[must_use]
pub fn default_bianzhong_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 10.0,
        release_ms: 360.0,
        portamento_ms: 10.0,
        scoop_cents: 0.0,
        scoop_ms: 20.0,
        vib_rate_hz: 3.5,
        vib_depth_cents: 0.0,
        vib_delay_ms: 300.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.32,
        harmonic_rolloff: 1.15,
        vel_to_bright: 0.95,
        pressure_drive: 0.25,
        friction_mix: 0.04,
        friction_hz: 2400.0,
        friction_q: 1.8,
        attack_transient: 0.36,
        dimo_amount: 0.62,
        dimo_hz: 2400.0,
        cavity_hp_hz: 85.0,
        body_f1_hz: 320.0,
        body_q1: 1.6,
        body_g1_db: 4.8,
        body_f2_hz: 1180.0,
        body_q2: 1.8,
        body_g2_db: 4.2,
        body_f3_hz: 2950.0,
        body_g3_db: 2.8,
        high_shelf_hz: 6200.0,
        high_shelf_db: -1.5,
        room_air_mix: 0.48,
    }
}

/// 编磬声学先验（玉石/青石 L 形特磬澄澈晶莹基频 + 稀疏高 Q 石质泛音 + 清越礼乐余韵）。
#[must_use]
pub fn default_bianqing_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 10.0,
        release_ms: 255.0,
        portamento_ms: 10.0,
        scoop_cents: 0.0,
        scoop_ms: 20.0,
        vib_rate_hz: 3.5,
        vib_depth_cents: 0.0,
        vib_delay_ms: 300.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.12,
        harmonic_rolloff: 1.55,
        vel_to_bright: 0.85,
        pressure_drive: 0.15,
        friction_mix: 0.03,
        friction_hz: 4200.0,
        friction_q: 2.4,
        attack_transient: 0.34,
        dimo_amount: 0.25,
        dimo_hz: 3400.0,
        cavity_hp_hz: 180.0,
        body_f1_hz: 520.0,
        body_q1: 1.5,
        body_g1_db: 2.8,
        body_f2_hz: 1650.0,
        body_q2: 1.8,
        body_g2_db: 4.5,
        body_f3_hz: 3800.0,
        body_g3_db: 3.2,
        high_shelf_hz: 7500.0,
        high_shelf_db: 1.0,
        room_air_mix: 0.44,
    }
}

/// 16 套内置民族乐器 72 字节参数律库（多帧 MFCC + 24 频带 Log-Mel 启发式精炼）。
pub const FOLK_TIMBRE_LIBRARY: [(&str, &str); 16] = [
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
    (
        "taoxun_vessel",
        "F2W0oarnkJeFniTWL0vrAAT6E33kS6IaSceYq1JzAAaVhLgcg1zbd9YxmjWbPlbWB6qtIk1C",
    ),
    (
        "guqin_silk",
        "F2P0Gd8ntogoplO4I30mJmFsk2hdX9ChEDAAc4MzJ2AAHICZEaakBrkRdOCcZMce2fla-8PJ",
    ),
    (
        "pipa_lute",
        "F2P0AAlOWwh6TzgvH4ppTNHHLiJUr3TQMJsldzexQEhEgEgLnSjstGWskUih13bM__hO69fU",
    ),
    (
        "suona_shawm",
        "F2R0Q0YndCVwcarKZmfKQAcczwEX2NukZWrVfci-AAoY1V_qyAuD4sqH56wWqkmjziXDNp8X",
    ),
    (
        "zhongruan_lute",
        "F2P0Dgzeb8jMXXX0H4tQJmFsneYuhSZZF0fLMyUcFuT3HnXJkeiaVAk9egNiYvWT4Qex_Gmb",
    ),
    (
        "sanxian_lute",
        "F2P0AAgXeFdcWOdxL0leQAIiSmJUqScFA9kgfHvXdySxMHuOhwrLougdhWiRjkkS99VkHLSI",
    ),
    (
        "miao_datongxiao",
        "F2W0ncsOimeulqR3OxuFAAZmW8p0bPIQryUvTHTzAAaVg7AAkvlQkrnjkPQOo-ixJ_o7ZVH-",
    ),
    (
        "lusheng_reedpipe",
        "F2R0NUVqKzj1I_ayD8wcAAOOnYUdjtQeVum1L5TOjgcCn22UqApVyme52tmYsQnslQb6mCqS",
    ),
    (
        "hulusi_gourd",
        "F2R0eIjieFfXgqfQRunpAAWwJ1omZGPCWSXuM-AAKeAFkE34VDr6krAXuGj1UudeUfZDvMM6",
    ),
    (
        "bawu_reedpipe",
        "F2R0gYmCg6dci6ayUrppDNZmGPswWoNEWdWtetMsAAHykhqCoFq_aGYch3VooOWLRyo2zVkR",
    ),
    (
        "bianzhong_bell",
        "F2M0AA6uEUmZAAEeAA-PAAAAxcOMsxXuJAg1mUoLsidBJfc8AA6aUGl4pElwe_nBtk10fGGw",
    ),
    (
        "bianqing_chime",
        "F2M0AAykEUmZAAEeAA-PAAAAEbYutPPfAAwzmVeGVdxLjNtOX3nQ0MWkl5ux_1tL9xzLlZrg",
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
        "taoxun_vessel" => Some(default_taoxun_law()),
        "guqin_silk" => Some(default_guqin_law()),
        "pipa_lute" => Some(default_pipa_law()),
        "suona_shawm" => Some(default_suona_law()),
        "zhongruan_lute" => Some(default_zhongruan_law()),
        "sanxian_lute" => Some(default_sanxian_law()),
        "miao_datongxiao" => Some(default_miao_datongxiao_law()),
        "lusheng_reedpipe" => Some(default_lusheng_law()),
        "hulusi_gourd" => Some(default_hulusi_law()),
        "bawu_reedpipe" => Some(default_bawu_law()),
        "bianzhong_bell" => Some(default_bianzhong_law()),
        "bianqing_chime" => Some(default_bianqing_law()),
        _ => None,
    }
}

/// 按序号（`0..16`）查找内置民族乐器参数律。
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
            ("taoxun_vessel", 60u8, 67u8),
            ("guqin_silk", 43u8, 50u8),
            ("pipa_lute", 57u8, 64u8),
            ("suona_shawm", 67u8, 74u8),
            ("zhongruan_lute", 50u8, 57u8),
            ("sanxian_lute", 50u8, 57u8),
            ("miao_datongxiao", 55u8, 62u8),
            ("lusheng_reedpipe", 62u8, 69u8),
            ("hulusi_gourd", 62u8, 67u8),
            ("bawu_reedpipe", 55u8, 60u8),
            ("bianzhong_bell", 55u8, 60u8),
            ("bianqing_chime", 67u8, 72u8),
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
