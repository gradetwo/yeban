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

/// 腔体与厅堂立体声扩散环形缓冲长度（4096 样本，48 kHz 下 ~85.3 ms）。
const FOLK_ROOM_RING_LEN: usize = 4096;

/// 弹拨模态双极化耦合弦振子数量（对齐实测拟合平均 24 模态，覆盖完整木腔高频泛音）。
const FOLK_PLUCK_MODES: usize = 24;

/// 弹拨空弦交感共振器数量（模拟琴码耦合其余空弦产生的尾音非谐波共鸣峰）。
const FOLK_SYMP_STRINGS: usize = 4;

/// 金石钟磬模态振子数量（定长零分配）。
const FOLK_METAL_MODES: usize = 8;

#[inline]
fn smoothstep(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// 民族拉弦与竹管吹奏连续物理建模声部（零堆分配、无锁、纯 `libm`，支持 S 型滑音、有机压揉与 MIDI CC/键位技法）。
#[derive(Debug, Clone)]
pub struct FolkVoice {
    sr: f32,
    law: FolkTimbreLaw,
    active: bool,
    gate: bool,
    // 音高、S 型加减速滑音、每周期有机揉弦与演奏技法
    phase: f32,
    current_f0: f32,
    target_f0: f32,
    last_f0_hz: f32,
    slide_start_f0: f32,
    slide_elapsed_sec: f32,
    slide_dur_sec: f32,
    slide_hold_frac: f32,
    slide_active: bool,
    pending_grace: Option<(f32, f32)>,
    tap_active: bool,
    tap_semis: f32,
    tap_elapsed_sec: f32,
    tap_dur_sec: f32,
    turn_active: bool,
    turn_dip_semis: f32,
    turn_elapsed_sec: f32,
    turn_dur_sec: f32,
    note_drive: f32,
    note_age_sec: f32,
    is_legato_note: bool,
    bow_breath_lp: f32,
    porta_coeff: f32,
    scoop_env: f32,
    scoop_decay: f32,
    scoop_semis: f32,
    vib_phase: f32,
    vib_env: f32,
    vib_delay_samples: u32,
    vib_elapsed: u32,
    vib_cycle_depth_mul: f32,
    vib_cycle_rate_mul: f32,
    vib_depth_smooth: f32,
    vib_rate_smooth: f32,
    // 实时 MIDI CC 表达控制状态（CC1/CC5/CC11/CC20/CC68）
    expr_target: f32,
    expr_smooth: f32,
    vib_scale_target: f32,
    vib_scale_smooth: f32,
    porta_scale: f32,
    legato_pedal: bool,
    last_cc20_zone: u8,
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
    // 四抽头立体声木腔/厅堂扩散网络
    room_ring: [f32; FOLK_ROOM_RING_LEN],
    room_pos: usize,
    room_taps: [usize; 4],
    room_lp: [f32; 4],
    // 弹拨 16 模态双极化耦合丝弦/钢弦振子组（零堆分配定长状态）
    pluck_phase1: [f32; FOLK_PLUCK_MODES],
    pluck_phase2: [f32; FOLK_PLUCK_MODES],
    pluck_ratio: [f32; FOLK_PLUCK_MODES],
    pluck_beat_hz: [f32; FOLK_PLUCK_MODES],
    pluck_amp_fast: [f32; FOLK_PLUCK_MODES],
    pluck_amp_slow: [f32; FOLK_PLUCK_MODES],
    pluck_dec_fast: [f32; FOLK_PLUCK_MODES],
    pluck_dec_slow: [f32; FOLK_PLUCK_MODES],
    pluck_atk_env: [f32; FOLK_PLUCK_MODES],
    pluck_atk_coeff: [f32; FOLK_PLUCK_MODES],
    pluck_pitch_env: f32,
    pluck_pitch_decay: f32,
    pluck_energy: f32,
    pluck_bloom_env: f32,
    pluck_bloom_decay: f32,
    // 空弦交感共振器（桥码耦合，补齐纯模态尾音缺失的非谐波共鸣）
    symp_res_phase: [f32; FOLK_SYMP_STRINGS],
    symp_res_freq: [f32; FOLK_SYMP_STRINGS],
    symp_res_amp: [f32; FOLK_SYMP_STRINGS],
    symp_res_dec: [f32; FOLK_SYMP_STRINGS],
    // 金石钟磬 8 模态非谐振振子组
    metal_phase: [f32; FOLK_METAL_MODES],
    metal_amp: [f32; FOLK_METAL_MODES],
    metal_decay: [f32; FOLK_METAL_MODES],
    metal_ratio: [f32; FOLK_METAL_MODES],
    // 自由簧协鸣附加相位（芦笙五度/八度和声簧管）
    symp_phase: f32,
    // 9 大中国民族耦合声学物理建模声部（40 维 HL 标定：二胡/竹笛/洞箫/陶埙/唢呐/古琴/琵琶/三弦/古筝）
    coupled: Box<crate::coupled_folk_voice::CoupledFolkVoice>,
    coupled_active: bool,
    // 马头琴双段弓弦数字波导声部（二胡已升级至 coupled）
    erhu_dwg: crate::erhu_dwg::ErhuDwgVoice,
    erhu_dwg_active: bool,
    plucked_dwg: crate::plucked_dwg::PluckedDwgVoice,
    plucked_dwg_active: bool,
    wind_dwg: crate::wind_dwg::WindDwgVoice,
    wind_dwg_active: bool,
    reed_dwg: crate::reed_dwg::ReedDwgVoice,
    reed_dwg_active: bool,
    metal_modal: crate::metallophone_modal::MetallophoneModalVoice,
    metal_modal_active: bool,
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
            last_f0_hz: 0.0,
            slide_start_f0: 440.0,
            slide_elapsed_sec: 0.0,
            slide_dur_sec: 0.08,
            slide_hold_frac: 0.0,
            slide_active: false,
            pending_grace: None,
            tap_active: false,
            tap_semis: 2.0,
            tap_elapsed_sec: 0.0,
            tap_dur_sec: 0.045,
            turn_active: false,
            turn_dip_semis: -1.6,
            turn_elapsed_sec: 0.0,
            turn_dur_sec: 0.20,
            note_drive: 0.5,
            note_age_sec: 0.0,
            is_legato_note: false,
            bow_breath_lp: 0.0,
            porta_coeff: 0.01,
            scoop_env: 0.0,
            scoop_decay: 0.999,
            scoop_semis: 0.0,
            vib_phase: 0.0,
            vib_env: 0.0,
            vib_delay_samples: 4800,
            vib_elapsed: 0,
            vib_cycle_depth_mul: 1.0,
            vib_cycle_rate_mul: 1.0,
            vib_depth_smooth: 1.0,
            vib_rate_smooth: 1.0,
            expr_target: 1.0,
            expr_smooth: 1.0,
            vib_scale_target: 1.0,
            vib_scale_smooth: 1.0,
            porta_scale: 1.0,
            legato_pedal: false,
            last_cc20_zone: 0,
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
            room_taps: [293, 739, 1481, 2677],
            room_lp: [0.0; 4],
            pluck_phase1: [0.0; FOLK_PLUCK_MODES],
            pluck_phase2: [0.0; FOLK_PLUCK_MODES],
            pluck_ratio: [1.0; FOLK_PLUCK_MODES],
            pluck_beat_hz: [0.4; FOLK_PLUCK_MODES],
            pluck_amp_fast: [0.0; FOLK_PLUCK_MODES],
            pluck_amp_slow: [0.0; FOLK_PLUCK_MODES],
            pluck_dec_fast: [0.999; FOLK_PLUCK_MODES],
            pluck_dec_slow: [0.9995; FOLK_PLUCK_MODES],
            pluck_atk_env: [0.0; FOLK_PLUCK_MODES],
            pluck_atk_coeff: [0.02; FOLK_PLUCK_MODES],
            pluck_pitch_env: 0.0,
            pluck_pitch_decay: 0.999,
            pluck_energy: 0.0,
            pluck_bloom_env: 0.0,
            pluck_bloom_decay: 0.999,
            symp_res_phase: [0.0; FOLK_SYMP_STRINGS],
            symp_res_freq: [110.0, 146.832, 164.814, 220.0],
            symp_res_amp: [0.0; FOLK_SYMP_STRINGS],
            symp_res_dec: [0.9995; FOLK_SYMP_STRINGS],
            metal_phase: [0.0; FOLK_METAL_MODES],
            metal_amp: [0.0; FOLK_METAL_MODES],
            metal_decay: [0.999; FOLK_METAL_MODES],
            metal_ratio: [1.0; FOLK_METAL_MODES],
            symp_phase: 0.0,
            coupled: Box::new(crate::coupled_folk_voice::CoupledFolkVoice::new()),
            coupled_active: false,
            erhu_dwg: crate::erhu_dwg::ErhuDwgVoice::new(),
            erhu_dwg_active: false,
            plucked_dwg: crate::plucked_dwg::PluckedDwgVoice::new(),
            plucked_dwg_active: false,
            wind_dwg: crate::wind_dwg::WindDwgVoice::new(),
            wind_dwg_active: false,
            reed_dwg: crate::reed_dwg::ReedDwgVoice::new(),
            reed_dwg_active: false,
            metal_modal: crate::metallophone_modal::MetallophoneModalVoice::new(),
            metal_modal_active: false,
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
        // 收紧过宽的带通 Q（如二胡 0.40、马头琴 0.64、竹笛 0.58），防止摩擦声退化成全频白噪“沙沙”声
        let eff_friction_q = match law.kind {
            FolkKind::Bowed => law.friction_q.max(2.20),
            FolkKind::BambooWind | FolkKind::FreeReed => law.friction_q.max(1.10),
            FolkKind::Plucked | FolkKind::Metallophone => law.friction_q,
        };
        self.friction_bp
            .set_bandpass(sr, law.friction_hz, eff_friction_q);
        self.dimo_bp.set_bandpass(sr, law.dimo_hz, 2.1);
        self.dimo_post_bp
            .set_bandpass(sr, (law.dimo_hz * 1.12).min(sr * 0.42), 1.25);

        let is_erhu = law.kind == FolkKind::Bowed && law.cavity_hp_hz >= 190.0;
        self.cavity_hp.set_highpass(sr, law.cavity_hp_hz, 0.78);
        if is_erhu {
            // 二胡蟒皮六角琴筒固定共振峰：木腔底色(~520 Hz) + 歌唱喉音(~1280 Hz) + 琴码泛音(~2450 Hz)
            self.body_f1.set_peaking(sr, 520.0, 2.8, 6.5);
            self.body_f2.set_peaking(sr, 1280.0, 3.2, 8.5);
            self.body_f3.set_peaking(sr, 2450.0, 2.6, 4.0);
            self.high_shelf.set_high_shelf(sr, 3400.0, -6.5);
        } else {
            self.body_f1
                .set_peaking(sr, law.body_f1_hz, law.body_q1, law.body_g1_db);
            self.body_f2
                .set_peaking(sr, law.body_f2_hz, law.body_q2, law.body_g2_db);
            self.body_f3
                .set_peaking(sr, law.body_f3_hz, 2.1, law.body_g3_db);
            self.high_shelf
                .set_high_shelf(sr, law.high_shelf_hz, law.high_shelf_db);
        }

        self.room_taps = [
            ((293.0 * sr_scale) as usize).clamp(32, FOLK_ROOM_RING_LEN - 4),
            ((739.0 * sr_scale) as usize).clamp(64, FOLK_ROOM_RING_LEN - 4),
            ((1481.0 * sr_scale) as usize).clamp(128, FOLK_ROOM_RING_LEN - 4),
            ((2677.0 * sr_scale) as usize).clamp(256, FOLK_ROOM_RING_LEN - 4),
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
        let legato = legato || (self.legato_pedal && self.active);
        let f0 = f0_hz.clamp(45.0, self.sr * 0.22);
        self.vel_norm = (f32::from(velocity.clamp(1, 127)) / 127.0).clamp(0.05, 1.0);
        if let Some(coupled_inst) = crate::coupled_folk_voice::CoupledFolkInstrument::from_law(law)
        {
            self.erhu_dwg_active = false;
            self.erhu_dwg.reset();
            self.plucked_dwg_active = false;
            self.plucked_dwg.reset();
            self.wind_dwg_active = false;
            self.wind_dwg.reset();
            self.reed_dwg_active = false;
            self.reed_dwg.reset();
            self.metal_modal_active = false;
            self.metal_modal.reset();
            self.coupled.note_on_hz(
                self.sr,
                coupled_inst,
                f0,
                self.vel_norm,
                legato && self.coupled_active,
                law.portamento_ms,
                law.vib_rate_hz,
                law.vib_depth_cents,
                law.vib_delay_ms,
            );
            self.coupled_active = true;
            self.active = true;
            self.gate = true;
            self.env = self.vel_norm;
            return;
        }

        let bowed_profile = if law.kind == FolkKind::Bowed {
            Some(crate::erhu_dwg::BowedProfile::MorinKhuur)
        } else {
            None
        };
        let plucked_profile = if law.kind == FolkKind::Plucked {
            Some(crate::plucked_dwg::PluckedProfile::Zhongruan)
        } else {
            None
        };
        let wind_profile = if law.kind == FolkKind::BambooWind {
            Some(crate::wind_dwg::WindProfile::MiaoDatongxiao)
        } else {
            None
        };
        let reed_profile = if law.kind == FolkKind::FreeReed {
            if law.dimo_amount >= 0.30 {
                Some(crate::reed_dwg::ReedProfile::Lusheng)
            } else if law.cavity_hp_hz >= 170.0 {
                Some(crate::reed_dwg::ReedProfile::Hulusi)
            } else {
                Some(crate::reed_dwg::ReedProfile::Bawu)
            }
        } else {
            None
        };
        let metal_profile = if law.kind == FolkKind::Metallophone {
            if law.release_ms >= 300.0 || law.cavity_hp_hz < 130.0 {
                Some(crate::metallophone_modal::MetallophoneProfile::Bianzhong)
            } else {
                Some(crate::metallophone_modal::MetallophoneProfile::Bianqing)
            }
        } else {
            None
        };

        if let Some(b_prof) = bowed_profile {
            self.coupled_active = false;
            self.coupled.reset();
            self.plucked_dwg_active = false;
            self.plucked_dwg.reset();
            self.wind_dwg_active = false;
            self.wind_dwg.reset();
            self.reed_dwg_active = false;
            self.reed_dwg.reset();
            self.metal_modal_active = false;
            self.metal_modal.reset();
            self.erhu_dwg.set_profile(b_prof);
            self.erhu_dwg.note_on(
                self.sr,
                f0,
                velocity,
                legato && self.erhu_dwg_active,
                law.attack_ms,
                law.release_ms,
                law.portamento_ms,
                law.bow_or_jet_pos,
                law.vib_rate_hz,
                law.vib_depth_cents,
                law.vib_delay_ms,
            );
            self.erhu_dwg_active = true;
            self.active = true;
            self.gate = true;
            self.env = self.vel_norm;
            return;
        } else if let Some(p_prof) = plucked_profile {
            self.coupled_active = false;
            self.coupled.reset();
            self.erhu_dwg_active = false;
            self.erhu_dwg.reset();
            self.plucked_dwg.note_on_hz(
                self.sr,
                p_prof,
                f0,
                self.vel_norm,
                legato && self.plucked_dwg_active,
                law.portamento_ms,
                law.vib_rate_hz,
                law.vib_depth_cents,
                law.vib_delay_ms,
            );
            self.wind_dwg_active = false;
            self.wind_dwg.reset();
            self.reed_dwg_active = false;
            self.reed_dwg.reset();
            self.metal_modal_active = false;
            self.metal_modal.reset();
            self.plucked_dwg_active = true;
            self.active = true;
            self.gate = true;
            self.env = self.vel_norm;
            return;
        } else if let Some(w_prof) = wind_profile {
            self.coupled_active = false;
            self.coupled.reset();
            self.erhu_dwg_active = false;
            self.erhu_dwg.reset();
            self.plucked_dwg_active = false;
            self.plucked_dwg.reset();
            self.reed_dwg_active = false;
            self.reed_dwg.reset();
            self.metal_modal_active = false;
            self.metal_modal.reset();
            self.wind_dwg.set_profile(w_prof);
            self.wind_dwg.note_on_hz(
                self.sr,
                f0,
                self.vel_norm,
                legato && self.wind_dwg_active,
                law.portamento_ms,
                law.vib_rate_hz,
                law.vib_depth_cents,
                law.vib_delay_ms,
            );
            self.wind_dwg_active = true;
            self.active = true;
            self.gate = true;
            self.env = self.vel_norm;
            return;
        } else if let Some(r_prof) = reed_profile {
            self.coupled_active = false;
            self.coupled.reset();
            self.erhu_dwg_active = false;
            self.erhu_dwg.reset();
            self.plucked_dwg_active = false;
            self.plucked_dwg.reset();
            self.wind_dwg_active = false;
            self.wind_dwg.reset();
            self.metal_modal_active = false;
            self.metal_modal.reset();
            self.reed_dwg.set_profile(r_prof);
            self.reed_dwg.note_on_hz(
                self.sr,
                f0,
                self.vel_norm,
                legato && self.reed_dwg_active,
                law.portamento_ms,
                law.vib_rate_hz,
                law.vib_depth_cents,
                law.vib_delay_ms,
            );
            self.reed_dwg_active = true;
            self.active = true;
            self.gate = true;
            self.env = self.vel_norm;
            return;
        } else if let Some(m_prof) = metal_profile {
            self.coupled_active = false;
            self.coupled.reset();
            self.erhu_dwg_active = false;
            self.erhu_dwg.reset();
            self.plucked_dwg_active = false;
            self.plucked_dwg.reset();
            self.wind_dwg_active = false;
            self.wind_dwg.reset();
            self.reed_dwg_active = false;
            self.reed_dwg.reset();
            self.metal_modal.set_profile(m_prof);
            self.metal_modal
                .note_on_hz(self.sr, f0, self.vel_norm, law.release_ms);
            self.metal_modal_active = true;
            self.active = true;
            self.gate = true;
            self.env = self.vel_norm;
            return;
        } else {
            self.coupled_active = false;
            self.coupled.reset();
            self.erhu_dwg_active = false;
            self.erhu_dwg.reset();
            self.plucked_dwg_active = false;
            self.plucked_dwg.reset();
            self.wind_dwg_active = false;
            self.wind_dwg.reset();
            self.reed_dwg_active = false;
            self.reed_dwg.reset();
            self.metal_modal_active = false;
            self.metal_modal.reset();
        }
        let prev_f0 = self.last_f0_hz;
        self.last_f0_hz = f0;
        let grace = self.pending_grace.take();
        self.target_f0 = f0;
        self.note_age_sec = 0.0;
        self.tap_active = false;
        self.turn_active = false;
        self.breath_low_bp
            .set_bandpass(self.sr, (f0 * 1.15).clamp(120.0, 2400.0), 1.4);

        let pitch_step = if prev_f0 > 40.0 {
            12.0 * libm::log2f(f0 / prev_f0)
        } else {
            0.0
        };
        let high_reg = ((f0 - 220.0) / 260.0).clamp(0.0, 1.0);
        let step_bias = (pitch_step / 10.0).clamp(-0.35, 0.35);
        self.note_drive =
            ((self.vel_norm - 0.50) * 1.45 + step_bias + 0.16 * high_reg).clamp(0.0, 1.0);

        let scoop_tau = (law.scoop_ms * 0.001 * self.sr).max(32.0);
        self.scoop_decay = libm::expf(-1.0 / scoop_tau);
        self.scoop_semis = law.scoop_cents / 100.0;

        let r1 = self.next_noise();
        let r2 = self.next_noise();
        self.vib_cycle_depth_mul = (1.0 + 0.18 * r1).clamp(0.80, 1.18);
        self.vib_cycle_rate_mul = (1.0 + 0.12 * r2).clamp(0.87, 1.14);

        if !legato || !self.active || self.env < 0.05 {
            self.is_legato_note = false;
            self.vib_elapsed = 0;
            self.vib_env = 0.0;
            self.vib_depth_smooth = self.vib_cycle_depth_mul;
            self.vib_rate_smooth = self.vib_cycle_rate_mul;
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
                self.bow_breath_lp = 0.0;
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
                self.room_lp = [0.0; 4];
                self.rng = ((f0.to_bits() ^ (u32::from(velocity) << 16)) | 1)
                    .wrapping_mul(0x9E37_79B9)
                    | 1;
            }
            if let Some((g_semis, g_ms)) = grace {
                let start_f0 = (f0 * libm::powf(2.0, g_semis.clamp(-7.0, 7.0) / 12.0))
                    .clamp(45.0, self.sr * 0.22);
                self.current_f0 = start_f0;
                self.slide_start_f0 = start_f0;
                self.slide_elapsed_sec = 0.0;
                self.slide_dur_sec = (g_ms * 0.001 * self.porta_scale).clamp(0.035, 0.30);
                self.slide_hold_frac = if g_semis.abs() >= 1.5 { 0.13 } else { 0.05 };
                self.slide_active = true;
                self.scoop_env = 0.0;
            } else if law.kind == FolkKind::Bowed && pitch_step >= 4.0 && self.vel_norm >= 0.65 {
                // 马头琴上行强跳进自动触发细腻草原垫指上滑音
                let auto_semis = (-1.2 - 0.08 * (pitch_step - 4.0).min(5.0)).clamp(-1.8, -1.2);
                let start_f0 =
                    (f0 * libm::powf(2.0, auto_semis / 12.0)).clamp(45.0, self.sr * 0.22);
                self.current_f0 = start_f0;
                self.slide_start_f0 = start_f0;
                self.slide_elapsed_sec = 0.0;
                self.slide_dur_sec = (0.085 * self.porta_scale).clamp(0.05, 0.22);
                self.slide_hold_frac = 0.06;
                self.slide_active = true;
                self.scoop_env = 0.0;
            } else {
                self.current_f0 = f0;
                self.slide_start_f0 = f0;
                self.slide_active = false;
                self.scoop_env = 1.0;
            }
        } else {
            // 连奏：启用对数音高 S 型加减速滑音，滑行中暂停揉弦、落音后自然绽放
            self.is_legato_note = true;
            self.scoop_env = 0.0;
            self.vib_elapsed = 0;
            self.vib_env *= 0.30;
            self.trans_env = 0.14;
            if let Some((g_semis, g_ms)) = grace {
                let start_f0 = (f0 * libm::powf(2.0, g_semis.clamp(-7.0, 7.0) / 12.0))
                    .clamp(45.0, self.sr * 0.22);
                self.current_f0 = start_f0;
                self.slide_start_f0 = start_f0;
                self.slide_elapsed_sec = 0.0;
                self.slide_dur_sec = (g_ms * 0.001 * self.porta_scale).clamp(0.035, 0.30);
                self.slide_hold_frac = if g_semis.abs() >= 1.5 { 0.12 } else { 0.04 };
                self.slide_active = true;
            } else {
                let interval = (12.0 * libm::log2f(f0 / self.current_f0.max(40.0))).abs();
                if interval >= 0.05 {
                    self.slide_start_f0 = self.current_f0;
                    self.slide_elapsed_sec = 0.0;
                    let base_sec =
                        (law.portamento_ms.max(20.0) * 0.001 * self.porta_scale).clamp(0.024, 0.40);
                    let dist_scale = (0.78 + 0.11 * interval).clamp(0.80, 1.55);
                    self.slide_dur_sec = (base_sec * dist_scale).clamp(0.035, 0.42);
                    self.slide_hold_frac = 0.0;
                    self.slide_active = true;
                } else {
                    self.slide_active = false;
                }
            }
        }

        // 弹拨 16 模态双极化耦合弦：独立各次泛音衰减、真实弦刚性非谐度与槽腹木腔辐射加权
        if law.kind == FolkKind::Plucked && (!legato || !self.active || self.pluck_energy < 1e-3) {
            let beta = law.bow_or_jet_pos.clamp(0.06, 0.45);
            let roll = law.harmonic_rolloff.clamp(0.4, 2.6);
            let vel = self.vel_norm;
            let is_guqin = law.release_ms >= 350.0 && law.dimo_amount <= 0.16;
            let inharm_b = if f0 < 120.0 {
                0.00024_f32
            } else if is_guqin {
                0.00016_f32
            } else {
                0.00012_f32
            };
            let base_slow_tau = (law.release_ms * 0.0072).clamp(0.28, 3.0);
            let base_fast_tau = if is_guqin {
                0.26_f32
            } else {
                (0.09 + 0.09 * ((law.release_ms - 80.0) / 360.0).clamp(0.0, 1.0)).clamp(0.08, 0.19)
            };

            for m in 0..FOLK_PLUCK_MODES {
                let k = (m + 1) as f32;
                let ratio = k * libm::sqrtf(1.0 + inharm_b * k * k);
                let fk = f0 * ratio;
                self.pluck_ratio[m] = ratio;
                self.pluck_beat_hz[m] = if is_guqin {
                    // 异步极慢微拍频（0.20–0.90 Hz），让余音如丝弦空气般轻盈流动而非周期抽动
                    0.18 + 0.09 * (k % 5.0) + 0.04 * k
                } else {
                    0.28 + 0.14 * k
                };

                if fk >= self.sr * 0.42 {
                    self.pluck_amp_fast[m] = 0.0;
                    self.pluck_amp_slow[m] = 0.0;
                    self.pluck_dec_fast[m] = 0.99;
                    self.pluck_dec_slow[m] = 0.99;
                    self.pluck_atk_env[m] = 1.0;
                    self.pluck_atk_coeff[m] = 1.0;
                    continue;
                }

                // 拨位梳状包络：弱拨保留清晰节点凹陷，重拨部分填平梳状陷波（借鉴实测拨弦力度规律）
                let raw_sin = libm::sinf(k * core::f32::consts::PI * beta);
                let comb_raw = raw_sin.abs().max(0.08);
                let notch_fill = if is_guqin {
                    (0.22 * vel * vel * (0.50 + 0.50 * law.vel_to_bright)).clamp(0.0, 0.32)
                } else {
                    (0.38 * vel * vel * (0.55 + 0.45 * law.vel_to_bright)).clamp(0.0, 0.55)
                };
                let comb = lerp(comb_raw, 0.55 + 0.45 * comb_raw, notch_fill);
                let slope = if is_guqin {
                    // 托起 H4–H7 醇厚泛音平台，避免 4 阶以上急跌导致音色发单薄
                    if f0 < 125.0 { 0.74 } else { 0.76 }
                } else {
                    (0.48 + 0.32 * roll).clamp(0.52, 1.22)
                };
                let pluck_w = comb / libm::powf(k, slope);

                // 槽腹多模态木腔加权（30 个零污染孤立真琴单音拟合：统一木腔共振令中音区 H3/H4 与高音区 H2 自然突出）
                let body_w = if is_guqin {
                    // 饱满厚实木腔权重：巩固基频底盘与 340–660Hz 槽腹胸腔厚度，平滑衔接中高泛音
                    let g_lo =
                        0.98 * libm::expf(-0.5 * ((fk - 74.0) / 28.0) * ((fk - 74.0) / 28.0));
                    let g_cav =
                        0.56 * libm::expf(-0.5 * ((fk - 365.0) / 115.0) * ((fk - 365.0) / 115.0));
                    let g_air =
                        1.48 * libm::expf(-0.5 * ((fk - 560.0) / 195.0) * ((fk - 560.0) / 195.0));
                    let g_shimmer =
                        0.76 * libm::expf(-0.5 * ((fk - 940.0) / 280.0) * ((fk - 940.0) / 280.0));
                    let floor = 0.28 / (1.0 + libm::powf(fk / 3200.0, 1.55));
                    // 桥码对基频纵向耦合补偿：抵消靠岳山拨弦(beta≈0.095)在梳状因子上对 H1 的过度削弱，夯实中高音厚实底盘
                    let f0_anchor = if m == 0 {
                        if f0 >= 120.0 { 2.05 } else { 1.10 }
                    } else {
                        1.0
                    };
                    (g_lo + g_cav + g_air + g_shimmer + floor) * f0_anchor
                } else {
                    0.34 / (1.0 + libm::powf(fk / law.high_shelf_hz.clamp(2200.0, 7500.0), 1.6))
                };

                let vel_exp = if is_guqin { 0.011 } else { 0.06 };
                let vel_s = libm::powf(vel.max(0.05), 1.0 + vel_exp * k);
                let vel_f = libm::powf(vel.max(0.05), 1.02 + vel_exp * 0.8 * k);
                let prompt_extra = 0.06 / (1.0 + libm::powf(fk / 2200.0, 1.8));
                let scale = 0.58_f32;
                let (slow_gain, fast_gain) = if is_guqin {
                    (0.76_f32, 0.46_f32)
                } else {
                    (0.62_f32, 0.52_f32)
                };
                self.pluck_amp_slow[m] = pluck_w * body_w * vel_s * scale * slow_gain;
                self.pluck_amp_fast[m] =
                    pluck_w * (body_w * 0.65 + prompt_extra) * vel_f * scale * fast_gain;

                let tau_f = if is_guqin {
                    (base_fast_tau / (1.0 + 0.52 * (k - 1.0))).clamp(0.009, 0.24)
                } else {
                    (base_fast_tau / (1.0 + 0.28 * (k - 1.0))).clamp(0.014, 0.35)
                };
                let tau_s = if is_guqin {
                    // 30 个零污染孤立真琴单音拟合：低音弦 T60 长（基频可达 12–16s），中高音区随泛音阶数平滑缩短
                    let base_t60 = if f0 < 125.0 {
                        13.5
                    } else if f0 < 220.0 {
                        6.8
                    } else {
                        9.6
                    };
                    let t60 = (base_t60 / (1.0 + 0.13 * libm::powf((k - 1.0).max(0.0), 0.98)))
                        .clamp(1.2, 16.0);
                    (t60 / 6.9078).clamp(0.14, 2.8)
                } else {
                    (base_slow_tau
                        / (1.0 + (0.16 + 0.07 * roll) * libm::powf((k - 1.0).max(0.0), 1.15)))
                    .clamp(0.04, 3.8)
                };
                self.pluck_dec_fast[m] = libm::expf(-1.0 / (tau_f * self.sr));
                self.pluck_dec_slow[m] = libm::expf(-1.0 / (tau_s * self.sr));

                let atk_s = if is_guqin {
                    // 借鉴 ElectricPipa 相干短起振：基频温润绽放同时保留干脆的拨弦弹性与颗粒感
                    let base_atk = if f0 < 125.0 {
                        0.0080
                    } else if f0 < 220.0 {
                        0.0050
                    } else {
                        0.0038
                    };
                    (base_atk / (1.0 + 0.42 * (k - 1.0))).clamp(0.0010, 0.0090)
                } else {
                    (0.008 / (1.0 + 0.30 * (k - 1.0))).clamp(0.0015, 0.012)
                };
                self.pluck_atk_coeff[m] = 1.0 - libm::expf(-1.0 / (atk_s * self.sr));
                self.pluck_atk_env[m] = 0.0;

                // 物理拨弦边界初相：琵琶/钢弦保持高相干 0/π 击弦；古琴丝弦加入适度色散消除拨片脆击感
                let base_ph = if raw_sin >= 0.0 {
                    0.0_f32
                } else {
                    core::f32::consts::PI
                };
                let disp = if is_guqin {
                    // 高相干 0/π 击弦初相（借鉴 ElectricPipa 与琵琶听感）：消除模糊感，保留真实拨弦轮廓
                    (0.16 + 0.020 * k).min(0.48)
                } else {
                    (0.14 + 0.015 * k).min(0.42)
                };
                self.pluck_phase1[m] = base_ph + self.next_noise() * disp;
                self.pluck_phase2[m] = base_ph + self.next_noise() * (disp * 1.45) + 0.24;
            }

            // 力度张力调制音高上拉：琵琶重拨约 12-16 cents，古琴厚弦仅微涨 3-4 cents 且缓慢松弛
            if is_guqin {
                // 适度丝弦张力弹性（约 3-4 cents 轻盈回落）：既有真弦弹性又不产生皮鼓感
                self.pluck_pitch_env = 0.0020 * vel * vel * (0.60 + 0.40 * law.vel_to_bright);
                self.pluck_pitch_decay = libm::expf(-1.0 / (0.065 * self.sr));
            } else {
                self.pluck_pitch_env = 0.0085 * vel * vel * (0.60 + 0.50 * law.vel_to_bright);
                self.pluck_pitch_decay = libm::expf(-1.0 / (0.052 * self.sr));
            }
            self.pluck_energy = vel;
            self.pluck_bloom_env = 1.0;
            self.pluck_bloom_decay = libm::expf(-1.0 / (0.15 * self.sr));

            // 桥码耦合 4 路空弦交感共振器：古琴取正调其余空弦 (G2/A2/C3/D3)，其余弹拨取琵琶空弦 (A2/D3/E3/A3)
            let open_freqs: [f32; FOLK_SYMP_STRINGS] = if is_guqin {
                [98.00, 110.00, 196.00, 293.66]
            } else {
                [110.00, 146.832, 164.814, 220.00]
            };
            let symp_couple = if is_guqin { 0.0065 } else { 0.012 };
            for s in 0..FOLK_SYMP_STRINGS {
                let sf = open_freqs[s];
                self.symp_res_freq[s] = sf;
                // 若激发基频或其低次泛音靠近该空弦，桥码耦合更强
                let dist_min = {
                    let mut best = 100.0_f32;
                    for h in 1..=4 {
                        let r = (f0 * h as f32) / sf;
                        let d = (r - 1.0).abs();
                        if d < best {
                            best = d;
                        }
                    }
                    best
                };
                let near_boost = 1.0 + 1.35 * libm::expf(-dist_min * dist_min * 45.0);
                // 叠加保留旧余韵，防止连奏/连弹把空弦共振截断
                self.symp_res_amp[s] =
                    (self.symp_res_amp[s] * 0.72 + vel * symp_couple * near_boost).min(0.032);
                let symp_tau = if is_guqin {
                    2.15 + 0.25 * (3 - s) as f32
                } else {
                    1.45 + 0.20 * (3 - s) as f32
                };
                self.symp_res_dec[s] = libm::expf(-1.0 / (symp_tau * self.sr));
            }
            self.breath_low_bp
                .set_bandpass(self.sr, if is_guqin { 410.0 } else { 320.0 }, 1.2);
            self.string_lp1 = 0.0;
            self.string_lp2 = 0.0;
            self.string_lp3 = 0.0;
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

    /// 为下一次起音预置前倚音 / 垫指滑音 / 古琴绰注 / 琵琶推拉滑音（覆盖全部拉弦与弹拨乐器）。
    #[inline]
    pub fn set_grace_slide(&mut self, grace_semis: f32, grace_ms: f32) {
        let g_s = grace_semis.clamp(-7.0, 7.0);
        let g_ms = grace_ms.clamp(35.0, 260.0);
        self.pending_grace = Some((g_s, g_ms));
        self.coupled.set_grace_slide(g_s, g_ms);
        self.erhu_dwg.set_next_grace_slide(g_s, g_ms);
        self.plucked_dwg.set_next_grace_slide(g_s, g_ms);
        self.wind_dwg.set_next_grace_slide(g_s, g_ms);
        self.reed_dwg.set_next_grace_slide(g_s, g_ms);
    }

    /// 清除尚未触发的预置滑音装饰（供 Keyswitch `C0` 或 CC20 复位使用）。
    #[inline]
    pub fn clear_pending_ornament(&mut self) {
        self.pending_grace = None;
        self.coupled.clear_pending_ornament();
        self.plucked_dwg.clear_pending_ornament();
        self.wind_dwg.clear_pending_ornament();
        self.reed_dwg.clear_pending_ornament();
    }

    /// 在当前发声长音/余韵中触发一次左手打音 / 掐起 / 带起（覆盖全部拉弦、弹拨与吹管乐器）。
    #[inline]
    pub fn trigger_finger_tap(&mut self, semis: f32, dur_ms: f32) {
        if self.coupled_active {
            self.coupled.trigger_finger_tap(semis, dur_ms);
        } else if self.erhu_dwg_active {
            self.erhu_dwg.trigger_finger_tap(semis, dur_ms);
        } else if self.plucked_dwg_active {
            self.plucked_dwg.trigger_finger_tap(semis, dur_ms);
        } else if self.wind_dwg_active {
            self.wind_dwg.trigger_finger_tap(semis, dur_ms);
        } else if self.reed_dwg_active {
            self.reed_dwg.trigger_finger_tap(semis, dur_ms);
        } else if self.active {
            self.tap_semis = semis.clamp(0.5, 5.0);
            self.tap_dur_sec = (dur_ms * 0.001).clamp(0.025, 0.095);
            self.tap_elapsed_sec = 0.0;
            self.tap_active = true;
        }
    }

    /// 在当前乐句尾音触发一次克制悠扬的回滑音 / 退复 / 哭腔（覆盖全部拉弦、弹拨与吹管乐器）。
    #[inline]
    pub fn trigger_tail_turn(&mut self, dip_semis: f32, dur_ms: f32) {
        if self.coupled_active {
            self.coupled.trigger_tail_turn(dip_semis, dur_ms);
        } else if self.erhu_dwg_active {
            self.erhu_dwg.trigger_tail_turn(dip_semis, dur_ms);
        } else if self.plucked_dwg_active {
            self.plucked_dwg.trigger_tail_turn(dip_semis, dur_ms);
        } else if self.wind_dwg_active {
            self.wind_dwg.trigger_tail_turn(dip_semis, dur_ms);
        } else if self.reed_dwg_active {
            self.reed_dwg.trigger_tail_turn(dip_semis, dur_ms);
        } else if self.active {
            self.turn_dip_semis = if dip_semis.abs() < 0.2 {
                -1.6
            } else {
                dip_semis.clamp(-4.0, 4.0)
            };
            self.turn_dur_sec = (dur_ms * 0.001).clamp(0.09, 0.36);
            self.turn_elapsed_sec = 0.0;
            self.turn_active = true;
        }
    }

    /// 实时响应标准 MIDI CC 控制（零堆分配）：
    /// - `CC1`（Mod Wheel）：揉弦/气震深度倍率（`0` = 直音，`64` = `1.0x`，`127` = `1.85x`）
    /// - `CC2`（Breath Controller）：吹气气压/弓速/拨弦力度倍率（`0.25..1.18x`）
    /// - `CC5`（Portamento Time）：滑音时长倍率（`0` = `0.45x`，`64` = `1.0x`，`127` = `2.2x`）
    /// - `CC11`（Expression）：运弓/吹奏/拨弦动态表达倍率（`0` = `0.20x`，`100` ≈ `1.0x`，`127` = `1.22x`）
    /// - `CC20`（Articulation Trigger）：`0..=31` 复位，`32..=63` 预置垫指上滑音，`64..=95` 乐器专属技法（花舌/轮指/泛音/打音），`96..=127` 句尾回滑音/哭腔
    /// - `CC64`（Sustain Pedal）：延音踏板
    /// - `CC68`（Legato Footswitch）：`>= 64` 强制连奏滑音
    /// - `CC74`（Brightness / MPE Slide）：风门收紧度/口腔共振峰/俯仰吹/弓压明亮度/拨弦明亮度
    pub fn set_midi_cc(&mut self, cc: u8, value: u8) {
        self.coupled.set_midi_cc(cc, value);
        let v = f32::from(value.min(127));
        match cc & 0x7F {
            1 => {
                let scale = if v <= 64.0 {
                    v / 64.0
                } else {
                    1.0 + ((v - 64.0) / 63.0) * 0.85
                };
                self.vib_scale_target = scale;
                self.erhu_dwg.set_vibrato_scale(scale);
                self.plucked_dwg.set_vibrato_scale(scale);
                self.wind_dwg.set_vibrato_scale(scale);
                self.reed_dwg.set_vibrato_scale(scale);
            }
            5 => {
                let scale = if v <= 64.0 {
                    0.45 + (v / 64.0) * 0.55
                } else {
                    1.0 + ((v - 64.0) / 63.0) * 1.20
                };
                self.porta_scale = scale;
                self.erhu_dwg.set_portamento_scale(scale);
                self.plucked_dwg.set_portamento_scale(scale);
                self.wind_dwg.set_portamento_scale(scale);
                self.reed_dwg.set_portamento_scale(scale);
            }
            11 => {
                let scale = (0.20 + (v / 100.0) * 0.80).clamp(0.20, 1.22);
                self.expr_target = scale;
                self.erhu_dwg.set_expression(scale);
                self.plucked_dwg.set_expression(scale);
                self.wind_dwg.set_expression(scale);
                self.reed_dwg.set_expression(scale);
                self.metal_modal.set_expression(scale);
            }
            20 => {
                let zone = value / 32;
                if zone != self.last_cc20_zone {
                    self.last_cc20_zone = zone;
                    if !self.coupled_active {
                        match zone {
                            0 => self.clear_pending_ornament(),
                            1 => self.set_grace_slide(-2.0, 92.0),
                            2 => self.trigger_finger_tap(2.0, 46.0),
                            _ => self.trigger_tail_turn(-1.6, 200.0),
                        }
                    }
                }
            }
            68 => {
                self.legato_pedal = value >= 64;
            }
            _ => {}
        }
    }

    /// 设置实时/离线连续弯音偏移（单位：音分 `±4800`，零堆分配）。
    #[inline]
    pub fn set_pitch_bend_cents(&mut self, cents: f32) {
        self.coupled.set_pitch_bend_cents(cents);
    }

    /// 兼容别名：为下一次二胡起音预置前倚音或垫指滑音。
    #[inline]
    pub fn set_erhu_grace_slide(&mut self, grace_semis: f32, grace_ms: f32) {
        self.set_grace_slide(grace_semis, grace_ms);
    }

    /// 兼容别名：在当前发声的二胡长音中触发一次左手打音。
    #[inline]
    pub fn trigger_erhu_finger_tap(&mut self, semis: f32, dur_ms: f32) {
        self.trigger_finger_tap(semis, dur_ms);
    }

    /// 兼容别名：在当前二胡乐句尾音触发一次回滑音。
    #[inline]
    pub fn trigger_erhu_tail_turn(&mut self, dip_semis: f32, dur_ms: f32) {
        self.trigger_tail_turn(dip_semis, dur_ms);
    }

    /// 释放音符，平滑收弓/收气进入余韵。
    #[inline]
    pub fn note_off(&mut self) {
        self.gate = false;
        if self.coupled_active {
            self.coupled.note_off();
        }
        if self.erhu_dwg_active {
            self.erhu_dwg.note_off();
        }
        if self.plucked_dwg_active {
            self.plucked_dwg.note_off();
        }
        if self.wind_dwg_active {
            self.wind_dwg.note_off();
        }
        if self.reed_dwg_active {
            self.reed_dwg.note_off();
        }
        if self.metal_modal_active {
            self.metal_modal.note_off();
        }
    }

    /// 原地静音并复位发声状态（零堆分配，适用于实时线程 `silence()`）。
    pub fn reset(&mut self) {
        self.active = false;
        self.gate = false;
        self.env = 0.0;
        self.slide_active = false;
        self.tap_active = false;
        self.turn_active = false;
        self.pending_grace = None;
        self.coupled_active = false;
        self.coupled.reset();
        self.erhu_dwg_active = false;
        self.erhu_dwg.reset();
        self.plucked_dwg_active = false;
        self.plucked_dwg.reset();
        self.wind_dwg_active = false;
        self.wind_dwg.reset();
        self.reed_dwg_active = false;
        self.reed_dwg.reset();
        self.metal_modal_active = false;
        self.metal_modal.reset();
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
        if self.coupled_active {
            let out = self.coupled.process_stereo();
            if !self.coupled.is_active() {
                self.coupled_active = false;
                self.active = false;
            }
            return out;
        }
        if self.plucked_dwg_active {
            let out = self.plucked_dwg.process_stereo();
            if !self.plucked_dwg.is_active() {
                self.plucked_dwg_active = false;
                self.active = false;
            }
            return out;
        }
        if self.wind_dwg_active {
            let out = self.wind_dwg.process_stereo();
            if !self.wind_dwg.is_active() {
                self.wind_dwg_active = false;
                self.active = false;
            }
            return out;
        }
        if self.reed_dwg_active {
            let out = self.reed_dwg.process_stereo();
            if !self.reed_dwg.is_active() {
                self.reed_dwg_active = false;
                self.active = false;
            }
            return out;
        }
        if self.metal_modal_active {
            let out = self.metal_modal.process_stereo();
            if !self.metal_modal.is_active() {
                self.metal_modal_active = false;
                self.active = false;
            }
            return out;
        }
        if self.erhu_dwg_active {
            let s = {
                let out = self.erhu_dwg.process_sample();
                if !self.erhu_dwg.is_active() {
                    self.erhu_dwg_active = false;
                    self.active = false;
                }
                out
            };
            // 轻柔木腔/厅堂早反射立体声展宽（保持 YMR1 起音颗粒与残差清晰度）
            let p = self.room_pos;
            let tap = |offset: usize, pos: usize| -> usize {
                (pos + FOLK_ROOM_RING_LEN - offset) % FOLK_ROOM_RING_LEN
            };
            let t0 = self.room_ring[tap(self.room_taps[0], p)];
            let t1 = self.room_ring[tap(self.room_taps[1], p)];
            let t2 = self.room_ring[tap(self.room_taps[2], p)];
            let t3 = self.room_ring[tap(self.room_taps[3], p)];
            self.room_lp[0] = flush_denormal(self.room_lp[0] + (t0 - self.room_lp[0]) * 0.28);
            self.room_lp[1] = flush_denormal(self.room_lp[1] + (t1 - self.room_lp[1]) * 0.24);
            self.room_lp[2] = flush_denormal(self.room_lp[2] + (t2 - self.room_lp[2]) * 0.21);
            self.room_lp[3] = flush_denormal(self.room_lp[3] + (t3 - self.room_lp[3]) * 0.19);
            let fb = (self.room_lp[0] + self.room_lp[1] - self.room_lp[2] - self.room_lp[3]) * 0.14;
            self.room_ring[p] = flush_denormal(s + fb);
            self.room_pos = (p + 1) % FOLK_ROOM_RING_LEN;
            let wet_l = (self.room_lp[0] + self.room_lp[2]) * 0.10;
            let wet_r = (self.room_lp[1] + self.room_lp[3]) * 0.10;
            let out_l = (s + wet_l).clamp(-0.98, 0.98);
            let out_r = (s + wet_r).clamp(-0.98, 0.98);
            return (out_l, out_r);
        }

        let inv_sr = 1.0 / self.sr;
        self.note_age_sec += inv_sr;
        let cc_k = (26.0 * inv_sr).clamp(0.0002, 0.05);
        self.expr_smooth += (self.expr_target - self.expr_smooth) * cc_k;
        self.vib_scale_smooth += (self.vib_scale_target - self.vib_scale_smooth) * cc_k;

        let n_white = self.next_noise();
        self.drift_lp = flush_denormal(self.drift_lp + (n_white - self.drift_lp) * 0.0008);
        self.bow_breath_lp =
            flush_denormal(self.bow_breath_lp + (n_white - self.bow_breath_lp) * 0.00009);

        // 1. S 型加减速滑音 + 打音 + 句尾回滑音
        let mut slide_vel_env = 0.0_f32;
        if self.slide_active {
            self.slide_elapsed_sec += inv_sr;
            let raw_u = (self.slide_elapsed_sec / self.slide_dur_sec.max(0.01)).clamp(0.0, 1.0);
            let hold = self.slide_hold_frac.clamp(0.0, 0.35);
            let glide_u = if raw_u <= hold {
                0.0
            } else {
                ((raw_u - hold) / (1.0 - hold)).clamp(0.0, 1.0)
            };
            let s = smoothstep(glide_u);
            let ratio = (self.target_f0 / self.slide_start_f0.max(40.0)).clamp(0.25, 4.0);
            self.current_f0 = self.slide_start_f0 * libm::powf(ratio, s);
            slide_vel_env = 4.0 * glide_u * (1.0 - glide_u);
            if raw_u >= 1.0 {
                self.current_f0 = self.target_f0;
                self.slide_active = false;
            }
        } else {
            self.current_f0 = self.target_f0;
        }

        let mut tap_semis = 0.0_f32;
        let mut ornament_vib_duck = 1.0_f32;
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
            tap_semis = self.tap_semis * shape;
            ornament_vib_duck *= 1.0 - 0.85 * shape;
            if u >= 1.0 {
                self.tap_active = false;
            }
        }

        let mut turn_semis = 0.0_f32;
        let mut turn_bow_taper = 1.0_f32;
        if self.turn_active {
            self.turn_elapsed_sec += inv_sr;
            let u = (self.turn_elapsed_sec / self.turn_dur_sec.max(0.06)).clamp(0.0, 1.0);
            let shape = if u < 0.55 {
                smoothstep(u / 0.55)
            } else {
                1.0 - 0.42 * smoothstep((u - 0.55) / 0.45)
            };
            turn_semis = self.turn_dip_semis * shape;
            turn_bow_taper = 1.0 - 0.45 * smoothstep(u);
            ornament_vib_duck *= 1.0 - 0.78 * smoothstep(u);
            if u >= 1.0 {
                self.turn_active = false;
            }
        }

        // 2. 依音势而变的自然运弓/气压包络（拉弦如马头琴具备有机运弓起伏与滑音自动柔化弓压）
        let target_env = if self.gate {
            if self.law.kind == FolkKind::Bowed {
                let t = self.note_age_sec;
                let d = self.note_drive;
                let swell = if self.is_legato_note {
                    let base = 0.90 + 0.16 * d;
                    if d > 0.55 {
                        base * (1.0 + 0.10 * (1.0 - libm::expf(-t / 0.70)))
                    } else {
                        base * (0.70 + 0.30 * libm::expf(-(t - 0.40).max(0.0) / 1.0))
                    }
                } else {
                    let start_lvl = 0.38 + 0.22 * d;
                    let rise_tau = 0.30 - 0.14 * d;
                    let rise = 1.0 - libm::expf(-t / rise_tau);
                    let peak_lvl = 0.88 + 0.22 * d;
                    let hold_end = 0.55 + 0.55 * d;
                    let tail_floor = 0.40 + 0.40 * d;
                    let taper = tail_floor
                        + (1.0 - tail_floor) * libm::expf(-(t - hold_end).max(0.0) / 1.15);
                    (start_lvl + (peak_lvl - start_lvl) * rise) * taper
                };
                let slide_soften = 1.0 - 0.15 * slide_vel_env;
                (self.vel_norm
                    * swell
                    * (1.0 + self.bow_breath_lp * 0.12)
                    * slide_soften
                    * turn_bow_taper
                    * self.expr_smooth)
                    .clamp(0.04, 1.30)
            } else {
                (self.vel_norm * self.expr_smooth * turn_bow_taper).clamp(0.04, 1.30)
            }
        } else {
            0.0
        };
        let coeff = if self.gate {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env = flush_denormal(self.env + (target_env - self.env) * coeff);

        // 3. 起音微滑音 + 滑音中自动避让的每周期有机微抖动揉弦
        self.scoop_env = flush_denormal(self.scoop_env * self.scoop_decay);
        let vib_slide_gate = (1.0 - 0.90 * slide_vel_env) * ornament_vib_duck;

        if self.gate {
            if !self.slide_active {
                if self.vib_elapsed < self.vib_delay_samples {
                    self.vib_elapsed += 1;
                } else {
                    let vib_rise = 1.0 / (0.16 * self.sr).max(64.0);
                    self.vib_env = (self.vib_env + vib_rise).min(1.0);
                }
            } else {
                self.vib_env = flush_denormal(self.vib_env * (1.0 - 6.0 * inv_sr));
            }
        } else {
            self.vib_env = flush_denormal(self.vib_env * 0.9994);
        }

        let vib_k = (12.0 * inv_sr).clamp(0.0001, 0.05);
        self.vib_depth_smooth += (self.vib_cycle_depth_mul - self.vib_depth_smooth) * vib_k;
        self.vib_rate_smooth += (self.vib_cycle_rate_mul - self.vib_rate_smooth) * vib_k;

        self.vib_phase +=
            core::f32::consts::TAU * self.law.vib_rate_hz * self.vib_rate_smooth * inv_sr;
        if self.vib_phase >= core::f32::consts::TAU {
            self.vib_phase -= core::f32::consts::TAU;
            let rd = self.next_noise();
            let rr = self.next_noise();
            self.vib_cycle_depth_mul = (1.0 + 0.18 * rd).clamp(0.80, 1.18);
            self.vib_cycle_rate_mul = (1.0 + 0.12 * rr).clamp(0.87, 1.14);
        }
        let vib_sin = libm::sinf(self.vib_phase);
        // 压揉不对称：将正弦向正半周偏移（压弦使音高上移）
        let vib_shaped = vib_sin + self.law.vib_asym * (0.5 * (1.0 + vib_sin) - 0.5);
        let vib_semis = (self.law.vib_depth_cents / 100.0)
            * self.vib_env
            * vib_slide_gate
            * self.vib_depth_smooth
            * self.vib_scale_smooth
            * vib_shaped;

        // 管乐吹力微升音高（真笛/箫强吹时偏高 ~6–10 音分）
        let breath_pitch_semis = match self.law.kind {
            FolkKind::BambooWind => (self.env - 0.5) * 0.07,
            FolkKind::FreeReed => (self.env - 0.5) * 0.09,
            FolkKind::Bowed | FolkKind::Plucked | FolkKind::Metallophone => 0.0,
        };
        let total_semis = self.scoop_semis * self.scoop_env
            + vib_semis
            + tap_semis
            + turn_semis
            + breath_pitch_semis
            + self.drift_lp * 0.04;
        let f_inst =
            (self.current_f0 * libm::powf(2.0, total_semis / 12.0)).clamp(40.0, self.sr * 0.24);
        let dt = f_inst / self.sr;
        self.phase += dt;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }

        // 同步弓压 / 气压调制（气震音与运弓起伏）
        let dyn_mod = (1.0
            + self.law.vib_amp_mod
                * self.vib_env
                * vib_slide_gate
                * self.vib_depth_smooth
                * vib_sin)
            .clamp(0.45, 1.55);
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
                    (0.36 + pressure * (0.50 + self.law.vel_to_bright * 0.48)).clamp(0.22, 1.85);
                // 二胡保留 1.3kHz 歌唱喉音与 2.4–3.6kHz 琴码亮度；马头琴低音区维持温润上限
                let body_ceiling =
                    (self.law.high_shelf_hz * (0.86 - 0.30 * low_warm)).clamp(1150.0, 3600.0);
                let cutoff_hz = (f_inst
                    * (1.80
                        + (5.2 - 2.6 * low_warm) * bright / self.law.harmonic_rolloff.max(0.5)))
                .clamp(f_inst * 1.35, body_ceiling);
                let lp_a = (1.0 - libm::expf(-core::f32::consts::TAU * cutoff_hz / self.sr))
                    .clamp(0.015, 0.92);
                self.string_lp1 =
                    flush_denormal(self.string_lp1 + (excited - self.string_lp1) * lp_a);
                self.string_lp2 =
                    flush_denormal(self.string_lp2 + (self.string_lp1 - self.string_lp2) * lp_a);
                self.string_lp3 =
                    flush_denormal(self.string_lp3 + (self.string_lp2 - self.string_lp3) * lp_a);

                let bowed = self.string_lp3 * pressure * 1.22;

                // 松香咬弦质感严格限制在起音/换弓瞬态（彻底消除延音持续白噪“沙沙”声）
                let bite =
                    n_friction * self.law.attack_transient * self.trans_env * self.vel_norm * 0.32;
                // 可选桥码丝弦光泽（轻柔突出歌唱性泛音）
                let bridge_shimmer = if self.law.dimo_amount > 0.01 {
                    let m = self.dimo_bp.process(bowed);
                    fast_tanh_pade76(m * (1.10 + 0.70 * pressure)) * self.law.dimo_amount * 0.08
                } else {
                    0.0
                };
                bowed + bite + bridge_shimmer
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

                // 笛膜（Dimo）阈值非线性振动层：弱吹清甜、中强吹与气震音峰值触发丝滑清脆竹膜辉光
                // 对标真实曲笛清甜竹膜辉光：温和驱动防止笛膜削波成尖锐哨音
                let dimo_sig = if self.law.dimo_amount > 0.01 {
                    let over_thresh = (p_lin - 0.20).max(0.0);
                    let drive = 1.2 + 2.4 * over_thresh * self.law.dimo_amount;
                    let mem_in =
                        bore_sat + (0.18 * s3 + 0.12 * s4 + 0.08 * s5) * over_thresh * p_lin;
                    let mem_bp = self.dimo_bp.process(mem_in);
                    let buzz =
                        fast_tanh_pade76(mem_bp * drive + 0.18 * drive * mem_bp * mem_bp.abs())
                            - mem_bp * 0.22;
                    let hi_tame = 1.0 / (1.0 + (f_inst - 740.0).max(0.0) / 1350.0);
                    self.dimo_post_bp.process(buzz)
                        * self.law.dimo_amount
                        * (0.18 + 0.48 * over_thresh)
                        * 1.18
                        * hi_tame
                } else {
                    0.0
                };

                // 吹口边棱气声湍流与起音管腔气晕（洞箫温润呼吸感，竹笛紧致吐音与清亮空气感）
                let jet_mod = 0.74 + 0.26 * s1.abs();
                // 气声严格随气压 p_lin 衰减（消除松键后 0.26 常数沙沙尾噪），并收紧整体倍率
                let breath_hi = n_friction * self.law.friction_mix * p_lin * jet_mod * 0.36;
                let breath_lo = self.breath_low_bp.process(n_white)
                    * self.law.friction_mix
                    * (0.18 * p_lin + 0.55 * self.trans_env * self.vel_norm);
                let tongue =
                    n_friction * self.law.attack_transient * self.trans_env * self.vel_norm * 0.65;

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

                // 唢呐专用高亢锥管双簧路径（conical > 0.70 激活；葫芦丝/巴乌/芦笙 <= 0.62 完全不受影响）
                let suona_blend = ((conical - 0.68) / 0.18).clamp(0.0, 1.0);
                if suona_blend > 0.99 {
                    // 1) 圆锥管双簧全谐波压力波：纯 PolyBLEP 锯齿（1..N 全部偶/奇次谐波连续无梳状凹陷）
                    //    + 半波整流苇哨闭合峰，经非对称气簧阀曲线产生真实唢呐高密度谐波簇
                    let saw = blep_saw(self.phase, dt);
                    let reed_clap = (libm::sinf(ph) + 0.35 * libm::sinf(2.0 * ph)).max(0.0);
                    let raw_wave = saw * 0.72 + (reed_clap - 0.32) * 0.44;
                    let drv = 1.15 + self.law.pressure_drive * (0.95 + 1.25 * p_lin);
                    let reed_nl =
                        fast_tanh_pade76((raw_wave + 0.26 * raw_wave * raw_wave.abs()) * drv)
                            / (0.72 + 0.38 * drv);

                    // 2) 单极点空气吸收低通（随气压动态打开高次泛音）
                    let air_cut = (f_inst * (6.5 + 5.0 * p_bright / roll))
                        .clamp(3600.0, self.law.high_shelf_hz.clamp(5500.0, 10500.0));
                    let lp_a = (1.0 - libm::expf(-core::f32::consts::TAU * air_cut / self.sr))
                        .clamp(0.08, 0.95);
                    self.string_lp1 =
                        flush_denormal(self.string_lp1 + (reed_nl - self.string_lp1) * lp_a);

                    // 3) 铜碗号口辐射高通倾斜（真实喇叭口在 ~1.2 kHz 以下按 +6 dB/oct 弱化基频、凸显 H2~H6）
                    let rad_a = (1.0 - libm::expf(-core::f32::consts::TAU * 1550.0 / self.sr))
                        .clamp(0.04, 0.45);
                    self.string_lp2 = flush_denormal(
                        self.string_lp2 + (self.string_lp1 - self.string_lp2) * rad_a,
                    );
                    let bell_rad = self.string_lp1 - 0.84 * self.string_lp2;

                    // 4) 并联“哇/呐”鼻腔共振峰支路（由 dimo_hz ~ 1420 Hz 提供平滑人声鼻腔感，避免过载削波）
                    let nasal_res = if self.law.dimo_amount > 0.01 {
                        let bp = self.dimo_bp.process(bell_rad);
                        self.dimo_post_bp.process(bp) * self.law.dimo_amount * 0.52
                    } else {
                        0.0
                    };

                    // 苇哨微颤 + 吐音起音瞬态；合理增益分级（0.34）防止后级三段共振峰把末级 tanh 顶成方波失真
                    let reed_flutter = 1.0 + self.drift_lp * 0.13 + n_friction * 0.010;
                    let reed_snap = n_friction
                        * self.law.attack_transient
                        * self.trans_env
                        * self.vel_norm
                        * 0.35;
                    let reed_sizzle = n_friction * self.law.friction_mix * p_lin * 0.12;
                    ((bell_rad * 0.96 + nasal_res) * p_lin * reed_flutter) * 0.38
                        + reed_snap
                        + reed_sizzle
                } else {
                    // 2) 常规自由簧与轻锥管混合核（葫芦丝/巴乌/芦笙）
                    let mut ph2 = self.phase + 0.31;
                    if ph2 >= 1.0 {
                        ph2 -= 1.0;
                    }
                    let double_reed =
                        (blep_saw(self.phase, dt) - 0.38 * blep_saw(ph2, dt)) * 0.56 + s1 * 0.22;

                    // 协鸣副管（芦笙五度/八度竹管铜簧合唱，带 +3.5 音分自然手工调律微差，并汇入同一木腔低通）
                    self.symp_phase += dt * 1.501_34;
                    if self.symp_phase >= 1.0 {
                        self.symp_phase -= 1.0;
                    }
                    let symp_exc = if self.law.dimo_amount > 0.01 {
                        let sp = self.symp_phase * core::f32::consts::TAU;
                        let fifth_reed = (libm::sinf(sp)
                            + 0.22 * libm::sinf(2.0 * sp)
                            + 0.26 * libm::sinf(3.0 * sp))
                            * 0.24;
                        let oct_reed = (libm::sinf(2.0 * ph) + 0.18 * libm::sinf(4.0 * ph)) * 0.12;
                        (fifth_reed + oct_reed) * self.law.dimo_amount * 0.48
                    } else {
                        0.0
                    };

                    let reed_raw = lerp(odd_core, double_reed, conical) + symp_exc;
                    let drive = 1.0 + self.law.pressure_drive * (0.78 + 1.15 * p_lin);
                    let asym = reed_raw + 0.16 * conical * reed_raw * reed_raw.abs();
                    let reed_sat = fast_tanh_pade76(asym * drive) / (0.68 + 0.52 * drive);

                    // 三极点音高追踪低通消除锯齿刺耳感
                    let body_ceiling = self.law.high_shelf_hz.clamp(1600.0, 6200.0);
                    let cutoff_hz = (f_inst * (2.1 + (7.6 * conical + 3.2) * p_bright / roll))
                        .clamp(f_inst * 1.55, body_ceiling);
                    let lp_a = (1.0 - libm::expf(-core::f32::consts::TAU * cutoff_hz / self.sr))
                        .clamp(0.02, 0.94);
                    self.string_lp1 =
                        flush_denormal(self.string_lp1 + (reed_sat - self.string_lp1) * lp_a);
                    self.string_lp2 = flush_denormal(
                        self.string_lp2 + (self.string_lp1 - self.string_lp2) * lp_a,
                    );
                    self.string_lp3 = flush_denormal(
                        self.string_lp3 + (self.string_lp2 - self.string_lp3) * lp_a,
                    );

                    let main_reed = self.string_lp3 * p_lin * 1.28;
                    let reed_air = n_friction * self.law.friction_mix * p_lin * 0.22;
                    let breath_warm = self.breath_low_bp.process(n_white)
                        * self.law.friction_mix
                        * (0.12 * p_lin + 0.38 * self.trans_env * self.vel_norm);
                    let chuff = n_friction
                        * self.law.attack_transient
                        * self.trans_env
                        * self.vel_norm
                        * 1.18;
                    main_reed + reed_air + breath_warm + chuff
                }
            }
            FolkKind::Plucked => {
                // 16 模态双极化耦合弹拨弦（原生支持走手滑音、吟猱揉弦与槽腹木腔纯线性发声）
                self.pluck_pitch_env =
                    flush_denormal(self.pluck_pitch_env * self.pluck_pitch_decay);
                self.pluck_bloom_env =
                    flush_denormal(self.pluck_bloom_env * self.pluck_bloom_decay);
                let pitch_mult = 1.0 + self.pluck_pitch_env;
                let is_guqin_tail = self.law.release_ms >= 350.0 && self.law.dimo_amount <= 0.16;
                let rel_damp = if self.gate {
                    1.0
                } else if is_guqin_tail {
                    0.99993
                } else {
                    0.99968
                };
                let inv_sr_tau = core::f32::consts::TAU / self.sr;

                let mut sum = 0.0_f32;
                let mut max_amp = 0.0_f32;
                for m in 0..FOLK_PLUCK_MODES {
                    let af = self.pluck_amp_fast[m];
                    let a_s = self.pluck_amp_slow[m];
                    let tot_a = af + a_s;
                    if tot_a < 1e-6 {
                        continue;
                    }
                    let fk = f_inst * self.pluck_ratio[m] * pitch_mult;
                    if fk >= self.sr * 0.45 {
                        continue;
                    }
                    self.pluck_phase1[m] += fk * inv_sr_tau;
                    if self.pluck_phase1[m] >= core::f32::consts::TAU {
                        self.pluck_phase1[m] -= core::f32::consts::TAU;
                    }
                    self.pluck_phase2[m] += (fk + self.pluck_beat_hz[m]) * inv_sr_tau;
                    if self.pluck_phase2[m] >= core::f32::consts::TAU {
                        self.pluck_phase2[m] -= core::f32::consts::TAU;
                    }

                    let atk = self.pluck_atk_env[m]
                        + (1.0 - self.pluck_atk_env[m]) * self.pluck_atk_coeff[m];
                    self.pluck_atk_env[m] = atk;

                    let (w1, w2) = if self.law.release_ms >= 350.0 && self.law.dimo_amount <= 0.16 {
                        // 30 个零污染单音拟合：基频稳健，随音区/阶数渐变出自然双极化拍频起伏
                        if m == 0 {
                            (0.82_f32, 0.18_f32)
                        } else if m <= 4 {
                            (0.74_f32, 0.26_f32)
                        } else {
                            (0.70_f32, 0.30_f32)
                        }
                    } else {
                        (0.70_f32, 0.30_f32)
                    };
                    let wave = w1 * libm::sinf(self.pluck_phase1[m])
                        + w2 * libm::sinf(self.pluck_phase2[m]);
                    let fast_atk = if self.law.release_ms >= 350.0 && self.law.dimo_amount <= 0.16 {
                        if m >= 2 {
                            0.44 + 0.56 * atk
                        } else {
                            0.36 + 0.64 * atk
                        }
                    } else {
                        0.45 + 0.55 * atk
                    };
                    let partial = (af * fast_atk + a_s * atk) * wave;
                    sum += partial;

                    let next_af = flush_denormal(af * self.pluck_dec_fast[m] * rel_damp);
                    let next_as = flush_denormal(a_s * self.pluck_dec_slow[m] * rel_damp);
                    self.pluck_amp_fast[m] = next_af;
                    self.pluck_amp_slow[m] = next_as;
                    if next_af + next_as > max_amp {
                        max_amp = next_af + next_as;
                    }
                }
                self.pluck_energy = max_amp;

                // 4 路空弦交感共振（桥码驱动的尾音非谐波共鸣峰，独立长衰减）
                let mut symp_sum = 0.0_f32;
                for s in 0..FOLK_SYMP_STRINGS {
                    let sa = self.symp_res_amp[s];
                    if sa < 1e-6 {
                        continue;
                    }
                    self.symp_res_phase[s] += self.symp_res_freq[s] * inv_sr_tau;
                    if self.symp_res_phase[s] >= core::f32::consts::TAU {
                        self.symp_res_phase[s] -= core::f32::consts::TAU;
                    }
                    // 桥码传递存在物理建立时间：空弦交感随 (1 - bloom) 渐入，杜绝 t=0 瞬间“咚”声皮鼓感
                    let symp_in = 1.0 - self.pluck_bloom_env;
                    symp_sum += libm::sinf(self.symp_res_phase[s]) * sa * symp_in;
                    let next_sa = flush_denormal(sa * self.symp_res_dec[s] * rel_damp);
                    self.symp_res_amp[s] = next_sa;
                    if next_sa > max_amp {
                        max_amp = next_sa;
                    }
                }
                self.pluck_energy = max_amp;

                // 塑形触弦起音瞬态：古琴走轻柔指腹丝弦触感，琵琶/中阮/三弦保留清脆拨片/指甲击弦
                let is_guqin_rt = self.law.release_ms >= 350.0 && self.law.dimo_amount <= 0.16;
                let nail_env = if is_guqin_rt {
                    // 保留自然触弦瞬态包络（借鉴 ElectricPipa 宽带触弦层与琵琶起振质感）
                    self.trans_env * (1.0 - self.trans_env * 0.32)
                } else {
                    self.trans_env * (1.0 - self.trans_env * 0.28)
                };
                let pick_scale = if is_guqin_rt { 0.26 } else { 0.36 };
                let wood_scale = if is_guqin_rt { 0.042 } else { 0.09 };
                let pick = n_friction
                    * self.law.attack_transient
                    * nail_env
                    * self.vel_norm
                    * self.vel_norm
                    * pick_scale;
                let wood_tap = self.breath_low_bp.process(n_white)
                    * self.trans_env
                    * self.vel_norm
                    * wood_scale;

                // 可选面板/蟒皮弹性耦合层（三弦/琵琶）
                let plate_layer = if self.law.dimo_amount > 0.08 {
                    let bp = self.dimo_bp.process(sum);
                    if self.law.dimo_amount > 0.35 {
                        fast_tanh_pade76(bp * (1.1 + 0.9 * self.law.pressure_drive))
                            * self.law.dimo_amount
                            * (0.14 + 0.18 * self.pluck_bloom_env)
                    } else {
                        bp * self.law.dimo_amount * (0.10 + 0.18 * self.pluck_bloom_env)
                    }
                } else {
                    0.0
                };
                if is_guqin_rt {
                    // 轻量面板木质柔限幅：去除二次项浑浊感，保留相干拨弦动态与木腔呼吸
                    let driven = (sum + symp_sum) * 1.04;
                    let wood_glue = fast_tanh_pade76(driven) * 0.96;
                    wood_glue + pick + wood_tap + plate_layer
                } else {
                    sum + symp_sum + pick + wood_tap + plate_layer
                }
            }
            FolkKind::Metallophone => {
                // 8 模态非谐振青铜编钟 / 玉石编磬合成器（含青铜撞击音高微涨与木槌/钟体冲击温润层）
                let is_bell = self.law.bow_or_jet_pos >= 0.22;
                let strike_pitch = if is_bell {
                    1.0 + 0.004 * self.trans_env * self.vel_norm
                } else {
                    1.0
                };
                let rel_damp = if self.gate { 1.0 } else { 0.99945 };
                let mut sum = 0.0_f32;
                let mut max_amp = 0.0_f32;
                for m in 0..FOLK_METAL_MODES {
                    let a = self.metal_amp[m];
                    if a < 1e-6 {
                        continue;
                    }
                    let dph = core::f32::consts::TAU
                        * (f_inst * strike_pitch * self.metal_ratio[m])
                        / self.sr;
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
                    n_friction * self.law.attack_transient * self.trans_env * self.vel_norm * 0.92;
                let body_thud = if is_bell {
                    self.breath_low_bp.process(n_white) * self.trans_env * self.vel_norm * 0.58
                } else {
                    self.breath_low_bp.process(n_white) * self.trans_env * self.vel_norm * 0.22
                };
                sum * 1.24 + mallet + body_thud
            }
        };

        // 4. 固定频率共鸣腔体（蟒皮琴筒 / 马头琴梯形木箱 / 竹笛管腔 / 洞箫竹筒）
        let x = self.cavity_hp.process(raw_exc);
        let x = self.body_f1.process(x);
        let x = self.body_f2.process(x);
        let x = self.body_f3.process(x);
        let mono = self.high_shelf.process(x);

        // 5. 四抽头立体声木腔/音乐厅自然扩散混响（类自得琴社温润棚录空间）
        let mask = FOLK_ROOM_RING_LEN - 1;
        let t0 = self.room_ring[(self.room_pos + FOLK_ROOM_RING_LEN - self.room_taps[0]) & mask];
        let t1 = self.room_ring[(self.room_pos + FOLK_ROOM_RING_LEN - self.room_taps[1]) & mask];
        let t2 = self.room_ring[(self.room_pos + FOLK_ROOM_RING_LEN - self.room_taps[2]) & mask];
        let t3 = self.room_ring[(self.room_pos + FOLK_ROOM_RING_LEN - self.room_taps[3]) & mask];
        self.room_lp[0] = flush_denormal(self.room_lp[0] * 0.54 + t0 * 0.46);
        self.room_lp[1] = flush_denormal(self.room_lp[1] * 0.62 + t1 * 0.38);
        self.room_lp[2] = flush_denormal(self.room_lp[2] * 0.70 + t2 * 0.30);
        self.room_lp[3] = flush_denormal(self.room_lp[3] * 0.76 + t3 * 0.24);

        let is_guqin_room = self.law.kind == FolkKind::Plucked
            && self.law.release_ms >= 350.0
            && self.law.dimo_amount <= 0.16;
        let room_fb = if is_guqin_room { 0.235 } else { 0.215 };
        let fb = (self.room_lp[0] - self.room_lp[1] + self.room_lp[2] - self.room_lp[3]) * room_fb;
        self.room_ring[self.room_pos] = flush_denormal(mono + fb);
        self.room_pos = (self.room_pos + 1) & mask;

        let base_mix = self.law.room_air_mix.clamp(0.0, 0.65);
        let mix = if self.law.kind == FolkKind::Plucked
            && self.law.release_ms >= 350.0
            && self.law.dimo_amount <= 0.16
        {
            base_mix * 0.96
        } else {
            base_mix
        };
        let er_l = (self.room_lp[0] * 0.44 - self.room_lp[1] * 0.30 + self.room_lp[2] * 0.36
            - self.room_lp[3] * 0.28)
            * mix;
        let er_r = (-self.room_lp[0] * 0.32
            + self.room_lp[1] * 0.44
            + self.room_lp[2] * 0.28
            + self.room_lp[3] * 0.36)
            * mix;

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
        dimo_amount: 0.64,
        dimo_hz: 2720.0,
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
        room_air_mix: 0.38,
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
        friction_mix: 0.20,
        friction_hz: 1720.0,
        friction_q: 0.95,
        attack_transient: 0.22,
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
        room_air_mix: 0.44,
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
        attack_ms: 6.0,
        release_ms: 380.0,
        portamento_ms: 96.0,
        scoop_cents: -1.5,
        scoop_ms: 60.0,
        vib_rate_hz: 3.9,
        vib_depth_cents: 2.5,
        vib_delay_ms: 315.0,
        vib_asym: 0.08,
        vib_amp_mod: 0.015,
        bow_or_jet_pos: 0.095,
        harmonic_rolloff: 0.98,
        vel_to_bright: 0.88,
        pressure_drive: 0.12,
        friction_mix: 0.040,
        friction_hz: 2200.0,
        friction_q: 1.1,
        attack_transient: 0.30,
        dimo_amount: 0.13,
        dimo_hz: 2100.0,
        cavity_hp_hz: 38.0,
        body_f1_hz: 520.0,
        body_q1: 1.05,
        body_g1_db: 3.4,
        body_f2_hz: 860.0,
        body_q2: 1.15,
        body_g2_db: 2.8,
        body_f3_hz: 1680.0,
        body_g3_db: 2.4,
        high_shelf_hz: 5200.0,
        high_shelf_db: 0.2,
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

/// 唢呐声学先验（高亢锥管双簧窄脉冲哨片 + 410 Hz 弱基频高通 + 高 Q 鼻腔/铜碗双峰 + 戏曲压滑气颤）。
#[must_use]
pub fn default_suona_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::FreeReed,
        attack_ms: 11.0,
        release_ms: 52.0,
        portamento_ms: 24.0,
        scoop_cents: -58.0,
        scoop_ms: 34.0,
        vib_rate_hz: 6.1,
        vib_depth_cents: 34.0,
        vib_delay_ms: 95.0,
        vib_asym: 0.28,
        vib_amp_mod: 0.24,
        bow_or_jet_pos: 0.44,
        harmonic_rolloff: 0.62,
        vel_to_bright: 1.20,
        pressure_drive: 0.82,
        friction_mix: 0.045,
        friction_hz: 4200.0,
        friction_q: 1.6,
        attack_transient: 0.28,
        dimo_amount: 0.56,
        dimo_hz: 1420.0,
        cavity_hp_hz: 420.0,
        body_f1_hz: 920.0,
        body_q1: 2.1,
        body_g1_db: 6.5,
        body_f2_hz: 2520.0,
        body_q2: 2.4,
        body_g2_db: 8.6,
        body_f3_hz: 4200.0,
        body_g3_db: 4.5,
        high_shelf_hz: 7600.0,
        high_shelf_db: -3.5,
        room_air_mix: 0.26,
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

/// 古筝声学先验（参考自得琴社：桐木共鸣箱澄澈温润泛音 + 清亮义甲拨弦 + 悠扬左手按音颤音）。
#[must_use]
pub fn default_guzheng_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 10.0,
        release_ms: 365.0,
        portamento_ms: 34.0,
        scoop_cents: -12.0,
        scoop_ms: 48.0,
        vib_rate_hz: 5.0,
        vib_depth_cents: 15.0,
        vib_delay_ms: 125.0,
        vib_asym: 0.48,
        vib_amp_mod: 0.05,
        bow_or_jet_pos: 0.16,
        harmonic_rolloff: 1.08,
        vel_to_bright: 0.96,
        pressure_drive: 0.22,
        friction_mix: 0.04,
        friction_hz: 3200.0,
        friction_q: 1.4,
        attack_transient: 0.28,
        dimo_amount: 0.22,
        dimo_hz: 2450.0,
        cavity_hp_hz: 82.0,
        body_f1_hz: 260.0,
        body_q1: 2.0,
        body_g1_db: 6.2,
        body_f2_hz: 820.0,
        body_q2: 1.9,
        body_g2_db: 5.4,
        body_f3_hz: 2350.0,
        body_g3_db: 3.6,
        high_shelf_hz: 5600.0,
        high_shelf_db: -1.2,
        room_air_mix: 0.40,
    }
}

/// 唐代四弦曲项琵琶声学先验（短阔深梨大共鸣箱 93×33×21 cm + 粗蚕丝弦 + 横抱大拨子批伏）。
#[must_use]
pub fn default_tang_quxiang_pipa_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 11.0,
        release_ms: 235.0,
        portamento_ms: 30.0,
        scoop_cents: -12.0,
        scoop_ms: 46.0,
        vib_rate_hz: 4.9,
        vib_depth_cents: 8.0,
        vib_delay_ms: 155.0,
        vib_asym: 0.20,
        vib_amp_mod: 0.04,
        bow_or_jet_pos: 0.16,
        harmonic_rolloff: 1.38,
        vel_to_bright: 0.88,
        pressure_drive: 0.28,
        friction_mix: 0.05,
        friction_hz: 2400.0,
        friction_q: 1.4,
        attack_transient: 0.36,
        dimo_amount: 0.14,
        dimo_hz: 2100.0,
        cavity_hp_hz: 118.0,
        body_f1_hz: 165.0,
        body_q1: 2.0,
        body_g1_db: 7.5,
        body_f2_hz: 940.0,
        body_q2: 2.0,
        body_g2_db: 5.4,
        body_f3_hz: 2150.0,
        body_g3_db: 1.2,
        high_shelf_hz: 4600.0,
        high_shelf_db: -3.6,
        room_air_mix: 0.34,
    }
}

/// 唐代五弦直项琵琶声学先验（正仓院螺钿紫檀瘦长薄腔 108×31×9 cm + 五根蚕丝弦 + 徒手指弹柔美长韵）。
#[must_use]
pub fn default_tang_wuxian_pipa_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 12.0,
        release_ms: 310.0,
        portamento_ms: 32.0,
        scoop_cents: -10.0,
        scoop_ms: 48.0,
        vib_rate_hz: 5.0,
        vib_depth_cents: 10.0,
        vib_delay_ms: 150.0,
        vib_asym: 0.22,
        vib_amp_mod: 0.04,
        bow_or_jet_pos: 0.18,
        harmonic_rolloff: 1.28,
        vel_to_bright: 0.82,
        pressure_drive: 0.20,
        friction_mix: 0.04,
        friction_hz: 2600.0,
        friction_q: 1.4,
        attack_transient: 0.16,
        dimo_amount: 0.08,
        dimo_hz: 2250.0,
        cavity_hp_hz: 138.0,
        body_f1_hz: 290.0,
        body_q1: 2.0,
        body_g1_db: 6.0,
        body_f2_hz: 1120.0,
        body_q2: 2.0,
        body_g2_db: 5.2,
        body_f3_hz: 2450.0,
        body_g3_db: 2.0,
        high_shelf_hz: 5200.0,
        high_shelf_db: -2.6,
        room_air_mix: 0.38,
    }
}

/// 唐代横笛声学先验（无笛膜粗竹横吹，温润清朗古朴气韵）。
#[must_use]
pub fn default_tang_hengdi_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::BambooWind,
        attack_ms: 34.0,
        release_ms: 135.0,
        portamento_ms: 36.0,
        scoop_cents: -14.0,
        scoop_ms: 52.0,
        vib_rate_hz: 5.3,
        vib_depth_cents: 18.0,
        vib_delay_ms: 125.0,
        vib_asym: 0.04,
        vib_amp_mod: 0.20,
        bow_or_jet_pos: 0.24,
        harmonic_rolloff: 1.32,
        vel_to_bright: 0.84,
        pressure_drive: 0.30,
        friction_mix: 0.12,
        friction_hz: 2450.0,
        friction_q: 1.15,
        attack_transient: 0.26,
        dimo_amount: 0.0,
        dimo_hz: 2100.0,
        cavity_hp_hz: 250.0,
        body_f1_hz: 560.0,
        body_q1: 1.9,
        body_g1_db: 5.2,
        body_f2_hz: 1420.0,
        body_q2: 2.0,
        body_g2_db: 4.6,
        body_f3_hz: 2650.0,
        body_g3_db: 1.5,
        high_shelf_hz: 5400.0,
        high_shelf_db: -4.2,
        room_air_mix: 0.40,
    }
}

/// 唐代拍板声学先验（六板/九板紫檀厚木双手合击，多片微复击簇与浑厚木板弯曲模态）。
#[must_use]
pub fn default_tang_paiban_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 10.0,
        release_ms: 95.0,
        portamento_ms: 10.0,
        scoop_cents: 0.0,
        scoop_ms: 20.0,
        vib_rate_hz: 3.5,
        vib_depth_cents: 0.0,
        vib_delay_ms: 300.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.25,
        harmonic_rolloff: 1.30,
        vel_to_bright: 0.90,
        pressure_drive: 0.30,
        friction_mix: 0.08,
        friction_hz: 1850.0,
        friction_q: 1.8,
        attack_transient: 0.55,
        dimo_amount: 0.20,
        dimo_hz: 1900.0,
        cavity_hp_hz: 320.0,
        body_f1_hz: 860.0,
        body_q1: 2.2,
        body_g1_db: 6.2,
        body_f2_hz: 1720.0,
        body_q2: 2.1,
        body_g2_db: 5.0,
        body_f3_hz: 3200.0,
        body_g3_db: 2.0,
        high_shelf_hz: 5600.0,
        high_shelf_db: -3.0,
        room_air_mix: 0.24,
    }
}

/// 唐代歌板声学先验（手持薄片紫檀/牙板单手执击，清脆玲珑高木频与花板双点）。
#[must_use]
pub fn default_tang_geban_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 10.0,
        release_ms: 60.0,
        portamento_ms: 10.0,
        scoop_cents: 0.0,
        scoop_ms: 20.0,
        vib_rate_hz: 3.5,
        vib_depth_cents: 0.0,
        vib_delay_ms: 300.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.18,
        harmonic_rolloff: 1.10,
        vel_to_bright: 0.95,
        pressure_drive: 0.35,
        friction_mix: 0.09,
        friction_hz: 3400.0,
        friction_q: 2.2,
        attack_transient: 0.62,
        dimo_amount: 0.24,
        dimo_hz: 3300.0,
        cavity_hp_hz: 620.0,
        body_f1_hz: 1680.0,
        body_q1: 2.4,
        body_g1_db: 6.0,
        body_f2_hz: 3300.0,
        body_q2: 2.3,
        body_g2_db: 5.5,
        body_f3_hz: 5200.0,
        body_g3_db: 2.5,
        high_shelf_hz: 7200.0,
        high_shelf_db: -1.0,
        room_air_mix: 0.22,
    }
}

/// 唐代二十五弦古瑟声学先验（宽长深厚桐梓木共鸣箱 + 较粗蚕丝弦 + 徒指拨奏与双手八度撮音）。
#[must_use]
pub fn default_tang_se_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 14.0,
        release_ms: 460.0,
        portamento_ms: 36.0,
        scoop_cents: -8.0,
        scoop_ms: 52.0,
        vib_rate_hz: 4.5,
        vib_depth_cents: 9.0,
        vib_delay_ms: 180.0,
        vib_asym: 0.18,
        vib_amp_mod: 0.04,
        bow_or_jet_pos: 0.21,
        harmonic_rolloff: 1.48,
        vel_to_bright: 0.78,
        pressure_drive: 0.22,
        friction_mix: 0.03,
        friction_hz: 1900.0,
        friction_q: 1.3,
        attack_transient: 0.18,
        dimo_amount: 0.06,
        dimo_hz: 1800.0,
        cavity_hp_hz: 80.0,
        body_f1_hz: 155.0,
        body_q1: 2.1,
        body_g1_db: 7.2,
        body_f2_hz: 520.0,
        body_q2: 1.9,
        body_g2_db: 5.0,
        body_f3_hz: 1680.0,
        body_g3_db: 0.8,
        high_shelf_hz: 3600.0,
        high_shelf_db: -4.2,
        room_air_mix: 0.42,
    }
}

/// 唐代竖箜篌声学先验（正仓院/敦煌曲木窄共鸣槽 + 无码丝弦 + 徒指清澈空灵拨奏）。
#[must_use]
pub fn default_tang_konghou_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 11.0,
        release_ms: 410.0,
        portamento_ms: 28.0,
        scoop_cents: -6.0,
        scoop_ms: 40.0,
        vib_rate_hz: 5.1,
        vib_depth_cents: 8.0,
        vib_delay_ms: 160.0,
        vib_asym: 0.15,
        vib_amp_mod: 0.03,
        bow_or_jet_pos: 0.26,
        harmonic_rolloff: 1.18,
        vel_to_bright: 0.86,
        pressure_drive: 0.18,
        friction_mix: 0.03,
        friction_hz: 2800.0,
        friction_q: 1.4,
        attack_transient: 0.16,
        dimo_amount: 0.05,
        dimo_hz: 2400.0,
        cavity_hp_hz: 165.0,
        body_f1_hz: 240.0,
        body_q1: 1.9,
        body_g1_db: 4.5,
        body_f2_hz: 880.0,
        body_q2: 2.0,
        body_g2_db: 5.4,
        body_f3_hz: 2250.0,
        body_g3_db: 2.6,
        high_shelf_hz: 5800.0,
        high_shelf_db: -1.8,
        room_air_mix: 0.44,
    }
}

/// 唐代觱篥声学先验（圆柱竹/硬木闭管奇次泛音 + 宽厚芦哨双簧 + 塩梅大幅唇压滑音）。
#[must_use]
pub fn default_tang_bili_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::FreeReed,
        attack_ms: 30.0,
        release_ms: 120.0,
        portamento_ms: 48.0,
        scoop_cents: -26.0,
        scoop_ms: 68.0,
        vib_rate_hz: 5.2,
        vib_depth_cents: 22.0,
        vib_delay_ms: 130.0,
        vib_asym: 0.12,
        vib_amp_mod: 0.18,
        bow_or_jet_pos: 0.22,
        harmonic_rolloff: 1.48,
        vel_to_bright: 0.88,
        pressure_drive: 0.42,
        friction_mix: 0.06,
        friction_hz: 1850.0,
        friction_q: 1.6,
        attack_transient: 0.24,
        dimo_amount: 0.18,
        dimo_hz: 1650.0,
        cavity_hp_hz: 185.0,
        body_f1_hz: 820.0,
        body_q1: 2.1,
        body_g1_db: 7.4,
        body_f2_hz: 1650.0,
        body_q2: 2.2,
        body_g2_db: 6.2,
        body_f3_hz: 2950.0,
        body_g3_db: 1.4,
        high_shelf_hz: 4200.0,
        high_shelf_db: -4.8,
        room_air_mix: 0.36,
    }
}

/// 唐代双管羌笛声学先验（并列双圆柱竹管轻薄单簧 + 约 7.5 音分天然拍音颤韵）。
#[must_use]
pub fn default_tang_qiangdi_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::FreeReed,
        attack_ms: 28.0,
        release_ms: 125.0,
        portamento_ms: 40.0,
        scoop_cents: -18.0,
        scoop_ms: 58.0,
        vib_rate_hz: 4.8,
        vib_depth_cents: 16.0,
        vib_delay_ms: 115.0,
        vib_asym: 0.08,
        vib_amp_mod: 0.22,
        bow_or_jet_pos: 0.24,
        harmonic_rolloff: 1.36,
        vel_to_bright: 0.84,
        pressure_drive: 0.34,
        friction_mix: 0.08,
        friction_hz: 2250.0,
        friction_q: 1.5,
        attack_transient: 0.22,
        dimo_amount: 0.14,
        dimo_hz: 1920.0,
        cavity_hp_hz: 250.0,
        body_f1_hz: 880.0,
        body_q1: 1.9,
        body_g1_db: 6.2,
        body_f2_hz: 1920.0,
        body_q2: 2.0,
        body_g2_db: 5.4,
        body_f3_hz: 3250.0,
        body_g3_db: 1.2,
        high_shelf_hz: 4600.0,
        high_shelf_db: -3.8,
        room_air_mix: 0.38,
    }
}

/// 唐代十七簧笙（P0）默认参数律（紫竹自由铜簧 + 铜笙斗共鸣，支持多音合竹）。
#[must_use]
pub fn default_tang_sheng_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::FreeReed,
        attack_ms: 24.0,
        release_ms: 135.0,
        portamento_ms: 16.0,
        scoop_cents: -4.0,
        scoop_ms: 32.0,
        vib_rate_hz: 5.0,
        vib_depth_cents: 8.0,
        vib_delay_ms: 150.0,
        vib_asym: 0.05,
        vib_amp_mod: 0.14,
        bow_or_jet_pos: 0.28,
        harmonic_rolloff: 1.15,
        vel_to_bright: 0.88,
        pressure_drive: 0.30,
        friction_mix: 0.05,
        friction_hz: 2850.0,
        friction_q: 1.6,
        attack_transient: 0.18,
        dimo_amount: 0.08,
        dimo_hz: 2680.0,
        cavity_hp_hz: 235.0,
        body_f1_hz: 620.0,
        body_q1: 1.8,
        body_g1_db: 5.0,
        body_f2_hz: 1680.0,
        body_q2: 1.9,
        body_g2_db: 5.8,
        body_f3_hz: 3850.0,
        body_g3_db: 3.4,
        high_shelf_hz: 6200.0,
        high_shelf_db: -1.8,
        room_air_mix: 0.34,
    }
}

/// 唐代方响（P0，16 枚长方铁板体鸣）默认参数律。
#[must_use]
pub fn default_tang_fangxiang_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 10.0,
        release_ms: 235.0,
        portamento_ms: 8.0,
        scoop_cents: 0.0,
        scoop_ms: 20.0,
        vib_rate_hz: 4.5,
        vib_depth_cents: 0.0,
        vib_delay_ms: 200.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.30,
        harmonic_rolloff: 0.92,
        vel_to_bright: 1.05,
        pressure_drive: 0.28,
        friction_mix: 0.06,
        friction_hz: 3800.0,
        friction_q: 1.8,
        attack_transient: 0.56,
        dimo_amount: 0.08,
        dimo_hz: 2800.0,
        cavity_hp_hz: 210.0,
        body_f1_hz: 580.0,
        body_q1: 2.4,
        body_g1_db: 4.8,
        body_f2_hz: 1920.0,
        body_q2: 2.8,
        body_g2_db: 6.2,
        body_f3_hz: 3950.0,
        body_g3_db: 3.8,
        high_shelf_hz: 7200.0,
        high_shelf_db: -1.5,
        room_air_mix: 0.36,
    }
}

/// 唐代羯鼓（P0，细腰双面漆木鼓、两杖击）默认参数律。
#[must_use]
pub fn default_tang_jiegu_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 10.0,
        release_ms: 120.0,
        portamento_ms: 8.0,
        scoop_cents: 22.0,
        scoop_ms: 24.0,
        vib_rate_hz: 4.5,
        vib_depth_cents: 0.0,
        vib_delay_ms: 200.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.34,
        harmonic_rolloff: 1.42,
        vel_to_bright: 1.15,
        pressure_drive: 0.42,
        friction_mix: 0.14,
        friction_hz: 2100.0,
        friction_q: 1.4,
        attack_transient: 0.62,
        dimo_amount: 0.65,
        dimo_hz: 1850.0,
        cavity_hp_hz: 85.0,
        body_f1_hz: 265.0,
        body_q1: 2.2,
        body_g1_db: 6.5,
        body_f2_hz: 760.0,
        body_q2: 1.8,
        body_g2_db: 3.8,
        body_f3_hz: 2250.0,
        body_g3_db: 1.6,
        high_shelf_hz: 4800.0,
        high_shelf_db: -3.5,
        room_air_mix: 0.28,
    }
}

/// 唐代十三弦筝（P1）默认参数律。
#[must_use]
pub fn default_tang_zheng_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 12.0,
        release_ms: 390.0,
        portamento_ms: 24.0,
        scoop_cents: -10.0,
        scoop_ms: 48.0,
        vib_rate_hz: 4.8,
        vib_depth_cents: 14.0,
        vib_delay_ms: 120.0,
        vib_asym: 0.35,
        vib_amp_mod: 0.08,
        bow_or_jet_pos: 0.19,
        harmonic_rolloff: 1.38,
        vel_to_bright: 0.92,
        pressure_drive: 0.24,
        friction_mix: 0.06,
        friction_hz: 2200.0,
        friction_q: 1.4,
        attack_transient: 0.34,
        dimo_amount: 0.32,
        dimo_hz: 2100.0,
        cavity_hp_hz: 105.0,
        body_f1_hz: 230.0,
        body_q1: 2.0,
        body_g1_db: 5.5,
        body_f2_hz: 1120.0,
        body_q2: 1.8,
        body_g2_db: 4.2,
        body_f3_hz: 2850.0,
        body_g3_db: 0.8,
        high_shelf_hz: 4600.0,
        high_shelf_db: -3.6,
        room_air_mix: 0.36,
    }
}

/// 唐代阮咸（P1，正仓院式圆形直项四丝弦）默认参数律。
#[must_use]
pub fn default_tang_ruanxian_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Plucked,
        attack_ms: 11.0,
        release_ms: 245.0,
        portamento_ms: 20.0,
        scoop_cents: -6.0,
        scoop_ms: 36.0,
        vib_rate_hz: 4.6,
        vib_depth_cents: 10.0,
        vib_delay_ms: 130.0,
        vib_asym: 0.22,
        vib_amp_mod: 0.06,
        bow_or_jet_pos: 0.22,
        harmonic_rolloff: 1.45,
        vel_to_bright: 0.88,
        pressure_drive: 0.26,
        friction_mix: 0.08,
        friction_hz: 1950.0,
        friction_q: 1.4,
        attack_transient: 0.38,
        dimo_amount: 0.14,
        dimo_hz: 1850.0,
        cavity_hp_hz: 98.0,
        body_f1_hz: 215.0,
        body_q1: 2.1,
        body_g1_db: 5.8,
        body_f2_hz: 800.0,
        body_q2: 1.8,
        body_g2_db: 4.4,
        body_f3_hz: 2450.0,
        body_g3_db: 0.4,
        high_shelf_hz: 4200.0,
        high_shelf_db: -4.2,
        room_air_mix: 0.32,
    }
}

/// 唐代排箫（P1，闭底竹管排箫）默认参数律。
#[must_use]
pub fn default_tang_paixiao_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::BambooWind,
        attack_ms: 32.0,
        release_ms: 145.0,
        portamento_ms: 14.0,
        scoop_cents: -6.0,
        scoop_ms: 36.0,
        vib_rate_hz: 5.1,
        vib_depth_cents: 10.0,
        vib_delay_ms: 140.0,
        vib_asym: 0.05,
        vib_amp_mod: 0.16,
        bow_or_jet_pos: 0.24,
        harmonic_rolloff: 1.48,
        vel_to_bright: 0.72,
        pressure_drive: 0.24,
        friction_mix: 0.14,
        friction_hz: 3100.0,
        friction_q: 1.4,
        attack_transient: 0.24,
        dimo_amount: 0.04,
        dimo_hz: 2600.0,
        cavity_hp_hz: 285.0,
        body_f1_hz: 680.0,
        body_q1: 1.6,
        body_g1_db: 3.6,
        body_f2_hz: 2050.0,
        body_q2: 1.7,
        body_g2_db: 4.0,
        body_f3_hz: 3650.0,
        body_g3_db: 1.8,
        high_shelf_hz: 5600.0,
        high_shelf_db: -2.8,
        room_air_mix: 0.40,
    }
}

/// 唐代洞箫 / 尺八（P1，唐制厚壁六孔竹箫）默认参数律。
#[must_use]
pub fn default_tang_dongxiao_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::BambooWind,
        attack_ms: 42.0,
        release_ms: 175.0,
        portamento_ms: 38.0,
        scoop_cents: -16.0,
        scoop_ms: 68.0,
        vib_rate_hz: 4.6,
        vib_depth_cents: 14.0,
        vib_delay_ms: 160.0,
        vib_asym: 0.08,
        vib_amp_mod: 0.18,
        bow_or_jet_pos: 0.20,
        harmonic_rolloff: 1.82,
        vel_to_bright: 0.68,
        pressure_drive: 0.26,
        friction_mix: 0.16,
        friction_hz: 2150.0,
        friction_q: 1.3,
        attack_transient: 0.22,
        dimo_amount: 0.05,
        dimo_hz: 1950.0,
        cavity_hp_hz: 132.0,
        body_f1_hz: 380.0,
        body_q1: 1.8,
        body_g1_db: 4.8,
        body_f2_hz: 1180.0,
        body_q2: 1.6,
        body_g2_db: 3.4,
        body_f3_hz: 2550.0,
        body_g3_db: 0.2,
        high_shelf_hz: 4200.0,
        high_shelf_db: -4.8,
        room_air_mix: 0.42,
    }
}

/// 唐代铜钹（P1，龟兹/西凉青铜圆钹）默认参数律。
#[must_use]
pub fn default_tang_tongbo_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 10.0,
        release_ms: 260.0,
        portamento_ms: 8.0,
        scoop_cents: 0.0,
        scoop_ms: 20.0,
        vib_rate_hz: 4.5,
        vib_depth_cents: 0.0,
        vib_delay_ms: 200.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.36,
        harmonic_rolloff: 0.62,
        vel_to_bright: 1.25,
        pressure_drive: 0.38,
        friction_mix: 0.28,
        friction_hz: 5200.0,
        friction_q: 1.1,
        attack_transient: 0.66,
        dimo_amount: 0.28,
        dimo_hz: 3600.0,
        cavity_hp_hz: 280.0,
        body_f1_hz: 620.0,
        body_q1: 1.4,
        body_g1_db: 2.0,
        body_f2_hz: 2250.0,
        body_q2: 1.5,
        body_g2_db: 6.5,
        body_f3_hz: 4600.0,
        body_g3_db: 5.8,
        high_shelf_hz: 8200.0,
        high_shelf_db: 1.5,
        room_air_mix: 0.34,
    }
}

/// 唐代毛员鼓（P1，大型深腔双面腰鼓）默认参数律。
#[must_use]
pub fn default_tang_maoyuangu_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 12.0,
        release_ms: 210.0,
        portamento_ms: 8.0,
        scoop_cents: 16.0,
        scoop_ms: 36.0,
        vib_rate_hz: 4.2,
        vib_depth_cents: 0.0,
        vib_delay_ms: 200.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.18,
        harmonic_rolloff: 1.85,
        vel_to_bright: 0.95,
        pressure_drive: 0.44,
        friction_mix: 0.08,
        friction_hz: 1250.0,
        friction_q: 1.3,
        attack_transient: 0.48,
        dimo_amount: 0.65,
        dimo_hz: 1550.0,
        cavity_hp_hz: 65.0,
        body_f1_hz: 155.0,
        body_q1: 2.5,
        body_g1_db: 8.2,
        body_f2_hz: 520.0,
        body_q2: 1.6,
        body_g2_db: 2.8,
        body_f3_hz: 1650.0,
        body_g3_db: -1.5,
        high_shelf_hz: 3200.0,
        high_shelf_db: -6.5,
        room_air_mix: 0.32,
    }
}

/// 唐代都昙鼓（P1，小细腰鼓）默认参数律。
#[must_use]
pub fn default_tang_dutangu_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 10.0,
        release_ms: 100.0,
        portamento_ms: 8.0,
        scoop_cents: 24.0,
        scoop_ms: 20.0,
        vib_rate_hz: 4.5,
        vib_depth_cents: 0.0,
        vib_delay_ms: 200.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.40,
        harmonic_rolloff: 1.32,
        vel_to_bright: 1.18,
        pressure_drive: 0.40,
        friction_mix: 0.16,
        friction_hz: 2450.0,
        friction_q: 1.5,
        attack_transient: 0.64,
        dimo_amount: 0.65,
        dimo_hz: 2150.0,
        cavity_hp_hz: 105.0,
        body_f1_hz: 335.0,
        body_q1: 2.1,
        body_g1_db: 5.8,
        body_f2_hz: 960.0,
        body_q2: 1.8,
        body_g2_db: 4.2,
        body_f3_hz: 2650.0,
        body_g3_db: 2.0,
        high_shelf_hz: 5200.0,
        high_shelf_db: -2.8,
        room_air_mix: 0.26,
    }
}

/// 唐代答腊鼓（P1，阔面扁圆龟兹鼓）默认参数律。
#[must_use]
pub fn default_tang_dalagu_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 10.0,
        release_ms: 165.0,
        portamento_ms: 8.0,
        scoop_cents: 14.0,
        scoop_ms: 28.0,
        vib_rate_hz: 4.5,
        vib_depth_cents: 0.0,
        vib_delay_ms: 200.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.44,
        harmonic_rolloff: 1.48,
        vel_to_bright: 1.10,
        pressure_drive: 0.42,
        friction_mix: 0.14,
        friction_hz: 1850.0,
        friction_q: 1.4,
        attack_transient: 0.58,
        dimo_amount: 0.65,
        dimo_hz: 1750.0,
        cavity_hp_hz: 75.0,
        body_f1_hz: 205.0,
        body_q1: 2.2,
        body_g1_db: 7.0,
        body_f2_hz: 680.0,
        body_q2: 1.7,
        body_g2_db: 4.0,
        body_f3_hz: 2050.0,
        body_g3_db: 1.2,
        high_shelf_hz: 4400.0,
        high_shelf_db: -4.0,
        room_air_mix: 0.30,
    }
}

/// 唐代鸡娄鼓（P1，腋夹小高音鼓）默认参数律。
#[must_use]
pub fn default_tang_jilougu_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::Metallophone,
        attack_ms: 10.0,
        release_ms: 85.0,
        portamento_ms: 8.0,
        scoop_cents: 28.0,
        scoop_ms: 18.0,
        vib_rate_hz: 4.5,
        vib_depth_cents: 0.0,
        vib_delay_ms: 200.0,
        vib_asym: 0.0,
        vib_amp_mod: 0.0,
        bow_or_jet_pos: 0.44,
        harmonic_rolloff: 1.22,
        vel_to_bright: 1.22,
        pressure_drive: 0.42,
        friction_mix: 0.18,
        friction_hz: 2800.0,
        friction_q: 1.6,
        attack_transient: 0.66,
        dimo_amount: 0.65,
        dimo_hz: 2400.0,
        cavity_hp_hz: 130.0,
        body_f1_hz: 415.0,
        body_q1: 2.0,
        body_g1_db: 5.5,
        body_f2_hz: 1180.0,
        body_q2: 1.8,
        body_g2_db: 4.5,
        body_f3_hz: 3100.0,
        body_g3_db: 2.4,
        high_shelf_hz: 5800.0,
        high_shelf_db: -2.2,
        room_air_mix: 0.24,
    }
}

/// 唐代贝 / 法螺（P1，天竺乐系唇振海螺号角）默认参数律。
#[must_use]
pub fn default_tang_bei_law() -> FolkTimbreLaw {
    FolkTimbreLaw {
        kind: FolkKind::FreeReed,
        attack_ms: 68.0,
        release_ms: 215.0,
        portamento_ms: 52.0,
        scoop_cents: -24.0,
        scoop_ms: 90.0,
        vib_rate_hz: 4.2,
        vib_depth_cents: 12.0,
        vib_delay_ms: 180.0,
        vib_asym: 0.10,
        vib_amp_mod: 0.16,
        bow_or_jet_pos: 0.22,
        harmonic_rolloff: 1.68,
        vel_to_bright: 0.78,
        pressure_drive: 0.42,
        friction_mix: 0.08,
        friction_hz: 1450.0,
        friction_q: 1.6,
        attack_transient: 0.16,
        dimo_amount: 0.06,
        dimo_hz: 1650.0,
        cavity_hp_hz: 115.0,
        body_f1_hz: 440.0,
        body_q1: 2.3,
        body_g1_db: 7.4,
        body_f2_hz: 1120.0,
        body_q2: 1.9,
        body_g2_db: 4.8,
        body_f3_hz: 2150.0,
        body_g3_db: -0.5,
        high_shelf_hz: 3200.0,
        high_shelf_db: -6.2,
        room_air_mix: 0.46,
    }
}

/// 39 套内置民族乐器 72 字节参数律库（含 17 套传统民乐与 22 套唐代古乐）。
pub const FOLK_TIMBRE_LIBRARY: [(&str, &str); 39] = [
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
        "F2W0YmfwaxhRXXkdVqjIDNiItnN2xsl4bGiAJwkqvUjG7nzXe8iswoKsxrlp2twEg_pG_L9t",
    ),
    (
        "xiao_bamboo",
        "F2W0rPrnmQeFmnVlPwvrAAZmAAvrmIKvmubyjjVBAAOpkIxHdwfin6suiuVmqJkMOCmgUQYv",
    ),
    (
        "taoxun_vessel",
        "F2W0oarnkJeFniTWL0vrAAT6Cb4UL_E7PPWtdBUEAAaVh7hcVe__cfYLeHKKMlc2AAsYw_Gv",
    ),
    (
        "guqin_silk",
        "F2P0AA7_v-l6dUKbCe_kFICJL0SChRCBCMdpVcUHCkCDBFgTSDXYFSSDZ2AArEDd2pbklz6V",
    ),
    (
        "pipa_lute",
        "F2P0AAlOWwh6TzgvH4ppTNHHJ2PIszUNHRsMi8oOPXlKfNfkgojsmJh2n4lwn4mjv_bk10wP",
    ),
    (
        "suona_shawm",
        "F2R0B1NAVNT1OKrKhefKR7iI-WGazMz3FGwWkpZmj1A1__-6goon-2kHty2ronxSjsZm-Z89",
    ),
    (
        "zhongruan_lute",
        "F2P0Dgzeb8jMXXX0H4tQJmFsb5fahRLdF0e5fKV8GaQPPHStgoqVRJeBkbS5gfcdh-fgEF1_",
    ),
    (
        "sanxian_lute",
        "F2P0AAgXeFdcWOdxL0leQAIiNIS6oic-IumWmQr4j1TTYJtHkHpWp7jAonlwjsiNmJXoaKCj",
    ),
    (
        "miao_datongxiao",
        "F2W0ncsOimeulqR3OxuFAAZmAAsoqsOhosY1Zla1AAaVbVAAirrresUYv4Ejc-hZP1pJiQoL",
    ),
    (
        "lusheng_reedpipe",
        "F2R0NUVqKzj1I_ayD8wcAAOOnYFjq7J7ZenTsEMPc_pkhLx0aiaSsDtFlixzl9Ykv8oIzaa_",
    ),
    (
        "hulusi_gourd",
        "F2R0eIjieFfXgqfQRunpAAWwJbrHdzSobgZWYAAAQZbByg1OlFx-k0Utomb2XLhGQenAtv_v",
    ),
    (
        "bawu_reedpipe",
        "F2R0gYmCg6dci6ayUrppDNZmNIxmUqIlXRcLgPK-AAHyjylDayzVrKAAtsXPaPYiNCitsCBm",
    ),
    (
        "bianzhong_bell",
        "F2M0AA6uEUmZAAEeAA-PAAAAthfgjVIqAAqICxsPosi0aablQroXnFXjexn4j9uW_C2Jtqd5",
    ),
    (
        "bianqing_chime",
        "F2M0AAykEUmZAAEeAA-PAAAAC7YupfFdLLynr_xhR4v0mDqwgpWcuvhugs391Fvq8kwU8KSN",
    ),
    (
        "guzheng_silk",
        "F2P0AA7Cb8ijXXayOxmleuHHQaTyo9LdEXpAhIZmOFgmKRUsfXn4V5eBl6dVmZlJpWnYAf9A",
    ),
    (
        "tang_quxiang_pipa",
        "F2P0B1wpZhijWOZTH4sZMzFsQacgliPfF0hQhIg6I9XnWPFffXrEa4fXl6ZdgfdVjchen8vx",
    ),
    (
        "tang_wuxian_pipa",
        "F2P0Dg3LaxjMXXayJ2rgOFFsTsZmi_KHEXjahIOoFIbpbZYVfXnYhRfXlafJidiNl6latRd5",
    ),
    (
        "tang_hengdi",
        "F2W0XgjidCh6ZgfQRumlCkccdiawj1Q2QAhzb7XxAAXnu7uVeBlap7fXj8ikhOjth-nYbajq",
    ),
    (
        "tang_paiban",
        "F2M0AAbPEUmZAAEeAA-PAAAAfLaLmZQ2KLaOnxySMzRy3D8qh2n4w6gok7qzidlJk7XoPz0Q",
    ),
    (
        "tang_geban",
        "F2M0AAQYEUmZAAEeAA-PAAAATsUXoiUNLpqptE4rPXx8____kHnY__jAmJ__jsvJp2Vq8Fsd",
    ),
    (
        "tang_se",
        "F2P0Gd__dCj1ZgTWI3wcLhFsYnfahRLdC6a8fKQdD2OpJdDagoqVFSeBk7OsfgTlh-pWRj5F",
    ),
    (
        "tang_konghou",
        "F2P0B19yYMkeSgcRH4tQJmERg0WsksIwC6lahIOoDNfZhRSBeBjsYefXl6bbj8mjn4rUVXM7",
    ),
    (
        "tang_bili",
        "F2R0VGgwimeFgqdxVqnpHrZmaQfaliY7HRaOkpV8LhJklC7Egoq1vZh2n4nQg_Ztgfjcacyx",
    ),
    (
        "tang_qiangdi",
        "F2R0TxhufFgocaX0PwkVFIfSdib7j1TiKLfgi8UHI9SZu79beBn407fXl6regfdVi9la-6f1",
    ),
    (
        "tang_sheng",
        "F2R0Q0jiNYlHMjayH4rgDNT6kGV0liQ2F0l4kpQdFIl0s5xucnk7wDeBm5y4l6pMn4he5zt6",
    ),
    (
        "tang_fangxiang",
        "F2M0AAwpAAmZAATWAAzSAAAAnYPIszPfHRtpnxzMFIoYpMvgkHkb07oIn4z_m5vJonjcRgnV",
    ),
    (
        "tang_jiegu",
        "F2M0AAgwAAtbE3TWAAzSAAAAt8drxEY7S6dphI4rpmQPLdVVh2onTIcnh-bbhefBjsbkRW0C",
    ),
    (
        "tang_zheng",
        "F2P0Dg8nVNjMXXX0NyleWZLYVVcgnQMzHRe5hIfFUeXnSaQmfXmJhRcni9lwfgdVjcjc29b-",
    ),
    (
        "tang_ruanxian",
        "F2P0B1xoRskePsU1J2npOFIiaQeiliOJKLbphIivI9QPQIOVgom5U_cnjcfJehZth-fg4t2O",
    ),
    (
        "tang_paixiao",
        "F2W0WVlOKzkePscRJ2ppDNWwdifaeuMzS6oJhIV8CkkDzP00Zjhe3UbIidwjh-lJlanYjUPX",
    ),
    (
        "tang_dongxiao",
        "F2W0bkpreFhRgqU1NytQFIZmW-pTdAOJV0eSfKUHDNTTZ7hXcnkbjLZjg_g5eCZtgfpW3SFf",
    ),
    (
        "tang_tongbo",
        "F2M0AAzBAAmZAATWAAzSAAAAxOGa1VWOnR2Haw8VR73AyqxuWEdi6tX3on6pr00Uv_heSLpN",
    ),
    (
        "tang_maoyuangu",
        "F2M0Dgt_AArhPsO4AAzSAAAATsqLoiaRKLPpfKr4pmF7CoDalLszFSZjfgN5Z2O5cTfgDVp7",
    ),
    (
        "tang_dutangu",
        "F2M0AAcdAAuEAATWAAzSAAAA3yawyVXlV0hzi86gpmY_SadKgom5bpcni9ikidiNlaZmBuMB",
    ),
    (
        "tang_dalagu",
        "F2M0AAoSAAq4I_TWAAzSAAAA-Wfau7Y7S6aOhI1BpmNAHWMwh2p2PEbIidXYgfbkiddiUTqM",
    ),
    (
        "tang_jilougu",
        "F2M0AAYnAAvWAATWAAzSAAAA-WX20DY7Yulakp8VpmfZZbkUfXmJjLcnjspajcmjm5Xo5CEa",
    ),
    (
        "tang_bei",
        "F2R0k0uikJeuoJO4L0wcGaWwaQlPhRY7KLTpkpOoD2JkVZmRjAq1hReBkbZdcTO5dDtSFY2Q",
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
        "guzheng_silk" => Some(default_guzheng_law()),
        "tang_quxiang_pipa" => Some(default_tang_quxiang_pipa_law()),
        "tang_wuxian_pipa" => Some(default_tang_wuxian_pipa_law()),
        "tang_hengdi" => Some(default_tang_hengdi_law()),
        "tang_paiban" => Some(default_tang_paiban_law()),
        "tang_geban" => Some(default_tang_geban_law()),
        "tang_se" => Some(default_tang_se_law()),
        "tang_konghou" => Some(default_tang_konghou_law()),
        "tang_bili" => Some(default_tang_bili_law()),
        "tang_qiangdi" => Some(default_tang_qiangdi_law()),
        "tang_sheng" => Some(default_tang_sheng_law()),
        "tang_fangxiang" => Some(default_tang_fangxiang_law()),
        "tang_jiegu" => Some(default_tang_jiegu_law()),
        "tang_zheng" => Some(default_tang_zheng_law()),
        "tang_ruanxian" => Some(default_tang_ruanxian_law()),
        "tang_paixiao" => Some(default_tang_paixiao_law()),
        "tang_dongxiao" => Some(default_tang_dongxiao_law()),
        "tang_tongbo" => Some(default_tang_tongbo_law()),
        "tang_maoyuangu" => Some(default_tang_maoyuangu_law()),
        "tang_dutangu" => Some(default_tang_dutangu_law()),
        "tang_dalagu" => Some(default_tang_dalagu_law()),
        "tang_jilougu" => Some(default_tang_jilougu_law()),
        "tang_bei" => Some(default_tang_bei_law()),
        _ => None,
    }
}

/// 按序号（`0..39`）查找内置民族乐器参数律。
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
            ("guzheng_silk", 62u8, 69u8),
            ("tang_quxiang_pipa", 57u8, 64u8),
            ("tang_wuxian_pipa", 57u8, 64u8),
            ("tang_hengdi", 74u8, 79u8),
            ("tang_paiban", 60u8, 64u8),
            ("tang_geban", 67u8, 72u8),
            ("tang_se", 48u8, 55u8),
            ("tang_konghou", 60u8, 67u8),
            ("tang_bili", 62u8, 69u8),
            ("tang_qiangdi", 62u8, 69u8),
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
