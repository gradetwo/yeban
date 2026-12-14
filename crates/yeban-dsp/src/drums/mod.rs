//! 鼓机（经典音色的**合成配方**）[ARCH-RT-001, ARCH-RT-004, ARCH-DSP-001, ARCH-DET-001]。

use crate::envelope::STEAL_RELEASE_SECONDS;
use crate::math::sanitise_sample_rate;

mod anatomy;
mod voice;

pub use anatomy::{
    ANATOMY_BASE_PITCH_MAX_HZ, ANATOMY_BASE_PITCH_MIN_HZ, ANATOMY_KICK_PRESETS, ANATOMY_VOLUME_MAX,
    AnatomyKickCategory, AnatomyKickParams, AnatomyKickPreset, KickStyle,
};

use voice::Generator;

/// 一个器件实例的**槽位容量**（同时发声的鼓击上限），定长数组的长度。
pub const DRUM_SLOTS: usize = 16;

/// 一个音色同时占用一个槽位；槽位号与音色号是**两件事**（同音色可以重叠）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum DrumVoice {
    /// 底鼓（下滑正弦）。
    Kick = 0,
    /// 军鼓（双音调 + 带通噪声）。
    Snare = 1,
    /// 闭镲（6 条非谐方波 → 带通 → 快衰减）。
    ClosedHat = 2,
    /// 开镲（同闭镲配方，衰减更长）。
    OpenHat = 3,
    /// 拍手（带通噪声 × 多次 onset + 长尾巴）。
    Clap = 4,
    /// 低桶鼓（下滑正弦，`TomParams::tune_hz × TOM_LOW_RATIO`）。
    TomLow = 5,
    /// 中桶鼓（下滑正弦，`TomParams::tune_hz` 本值）。
    TomMid = 6,
    /// 高桶鼓（下滑正弦，`TomParams::tune_hz × TOM_HIGH_RATIO`）。
    TomHigh = 7,
    /// 边击（高音调正弦 + 带通噪声咔哒，极短衰减）。
    Rimshot = 8,
    /// 沙锤（带通噪声 × 慢起振包络）。
    Shaker = 9,
    /// 牛铃（双方波 → 带通 → 中长衰减）。
    Cowbell = 10,
    /// 碎镲（6 条非谐方波 → 带通 → 长衰减）。
    Crash = 11,
    /// 叮叮镲（6 条非谐方波 → 更高带通 → 长衰减）。
    Ride = 12,
    /// 独立 808 低音（下滑正弦、长衰减；逐件＋侧链期 4 追加，
    Bass808 = 13,
}

impl DrumVoice {
    /// 全部音色（顺序 = 判别值顺序），供 UI/MCP 枚举与判据遍历。
    pub const ALL: [Self; 14] = [
        Self::Kick,
        Self::Snare,
        Self::ClosedHat,
        Self::OpenHat,
        Self::Clap,
        Self::TomLow,
        Self::TomMid,
        Self::TomHigh,
        Self::Rimshot,
        Self::Shaker,
        Self::Cowbell,
        Self::Crash,
        Self::Ride,
        Self::Bass808,
    ];

    /// 判别值（与 [`Generator`] 内的 `u8` 同口径）。
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// 短名（诊断与读数用；不是本地化文案）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Kick => "kick",
            Self::Snare => "snare",
            Self::ClosedHat => "closed_hat",
            Self::OpenHat => "open_hat",
            Self::Clap => "clap",
            Self::TomLow => "tom_low",
            Self::TomMid => "tom_mid",
            Self::TomHigh => "tom_high",
            Self::Rimshot => "rimshot",
            Self::Shaker => "shaker",
            Self::Cowbell => "cowbell",
            Self::Crash => "crash",
            Self::Ride => "ride",
            Self::Bass808 => "bass808",
        }
    }

    /// 从判别值还原；越界返回 `None`（不 panic、不钳位）。
    #[must_use]
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Kick),
            1 => Some(Self::Snare),
            2 => Some(Self::ClosedHat),
            3 => Some(Self::OpenHat),
            4 => Some(Self::Clap),
            5 => Some(Self::TomLow),
            6 => Some(Self::TomMid),
            7 => Some(Self::TomHigh),
            8 => Some(Self::Rimshot),
            9 => Some(Self::Shaker),
            10 => Some(Self::Cowbell),
            11 => Some(Self::Crash),
            12 => Some(Self::Ride),
            13 => Some(Self::Bass808),
            _ => None,
        }
    }
}

/// [`Generator`] 内部用的判别值常量（与 [`DrumVoice`] 的 `repr(u8)` 一致）。
pub(crate) const VOICE_KICK: u8 = DrumVoice::Kick as u8;
/// 军鼓的判别值。
pub(crate) const VOICE_SNARE: u8 = DrumVoice::Snare as u8;
/// 闭镲的判别值。
pub(crate) const VOICE_CLOSED_HAT: u8 = DrumVoice::ClosedHat as u8;
/// 开镲的判别值。
pub(crate) const VOICE_OPEN_HAT: u8 = DrumVoice::OpenHat as u8;
/// 拍手的判别值。
pub(crate) const VOICE_CLAP: u8 = DrumVoice::Clap as u8;
/// 低桶鼓的判别值。
pub(crate) const VOICE_TOM_LOW: u8 = DrumVoice::TomLow as u8;
/// 中桶鼓的判别值。
pub(crate) const VOICE_TOM_MID: u8 = DrumVoice::TomMid as u8;
/// 高桶鼓的判别值。
pub(crate) const VOICE_TOM_HIGH: u8 = DrumVoice::TomHigh as u8;
/// 边击的判别值。
pub(crate) const VOICE_RIMSHOT: u8 = DrumVoice::Rimshot as u8;
/// 沙锤的判别值。
pub(crate) const VOICE_SHAKER: u8 = DrumVoice::Shaker as u8;
/// 牛铃的判别值。
pub(crate) const VOICE_COWBELL: u8 = DrumVoice::Cowbell as u8;
/// 碎镲的判别值。
pub(crate) const VOICE_CRASH: u8 = DrumVoice::Crash as u8;
/// 叮叮镲的判别值。
pub(crate) const VOICE_RIDE: u8 = DrumVoice::Ride as u8;
/// 独立 808 低音的判别值。
pub(crate) const VOICE_BASS808: u8 = DrumVoice::Bass808 as u8;

/// 低桶鼓相对 `TomParams::tune_hz` 的音高比（本模块选定：约 −4 半音）。
pub const TOM_LOW_RATIO: f32 = 0.79;
/// 高桶鼓相对 `TomParams::tune_hz` 的音高比（本模块选定：约 +4 半音）。
pub const TOM_HIGH_RATIO: f32 = 1.26;

/// 频率合法域下界（Hz）。
pub const MIN_FREQ_HZ: f32 = 20.0;
/// 频率合法域上界（Hz）。
pub const MAX_FREQ_HZ: f32 = 18_000.0;
/// 时间合法域下界（秒）。
pub const MIN_TIME_S: f32 = 1.0e-4;
/// 时间合法域上界（秒）。8 s 远长于任何鼓件的尾巴。
pub const MAX_TIME_S: f32 = 8.0;
/// 包络时间（`glide_s` / 各 `decay_s`）的合法域下界（秒）。
pub const MIN_ENVELOPE_S: f32 = MIN_TIME_S;
/// 比值（`tone_ratio`）合法域下界。
pub const MIN_RATIO: f32 = 0.25;
/// 比值（`tone_ratio`）合法域上界。8× 已经越过 3 个八度。
pub const MAX_RATIO: f32 = 8.0;
/// clap 的 onset 个数合法域下界。
pub const MIN_BURSTS: u32 = 1;
/// clap 的 onset 个数合法域上界。8 个 onset 在 10 ms 间隔下是 80 ms 的"串"。
pub const MAX_BURSTS: u32 = 8;
/// clap 的 onset 间隔合法域下界（秒）。
pub const MIN_BURST_SPACING_S: f32 = 1.0e-3;
/// clap 的 onset 间隔合法域上界（秒）。
pub const MAX_BURST_SPACING_S: f32 = 0.2;
/// 带通两端的最小比值（`hi / lo`）。
pub const MIN_BAND_RATIO: f32 = 1.05;

/// 底鼓参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KickParams {
    /// **尾巴**基频（Hz），即音高包络走完后的静止频率。默认 `55.0`
    pub tune_hz: f32,
    /// **起始**基频（Hz），即音高包络 = 1 时的频率。默认 `120.0`
    pub glide_hz: f32,
    /// 音高包络的时间（秒，一极点、6 个时间常数口径）。默认 `0.035`
    pub glide_s: f32,
    /// 起振时间（秒）。默认 `0.0005`（0.5 ms ⇒ 24 帧 @48 kHz）。
    pub attack_s: f32,
    /// 幅度包络的时间（秒，6 个时间常数口径）。默认 `0.40`
    pub decay_s: f32,
    /// 音色电平（`0..=1`）。默认 `1.0`。
    pub level: f32,
    /// 逐件声像（`−1..=1`，0 = 正中）。只被 [`DrumMachine::render_stereo`]
    pub pan: f32,
}

impl KickParams {
    /// 默认参数（每个字段的理由见字段注释）。
    pub const DEFAULT: Self = Self {
        tune_hz: 55.0,
        glide_hz: 120.0,
        glide_s: 0.035,
        attack_s: 0.0005,
        decay_s: 0.40,
        level: 1.0,
        pan: 0.0,
    };

    /// 把所有字段钳到合法域后的副本。**全定义**：任何输入（含 `NaN`/`∞`）都有返回。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            tune_hz: clamp_freq(self.tune_hz),
            glide_hz: clamp_freq(self.glide_hz),
            glide_s: clamp_envelope(self.glide_s),
            attack_s: clamp_time(self.attack_s),
            decay_s: clamp_time(self.decay_s),
            level: clamp_gain(self.level),
            pan: clamp_pan(self.pan),
        }
    }
}

impl Default for KickParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 独立 808 低音参数（逐件＋侧链期 4）。与 [`KickParams`] 同形
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bass808Params {
    /// **尾巴**基频（Hz），音高包络走完后的静止频率。默认 `49.0`（G1）。
    pub tune_hz: f32,
    /// **起始**基频（Hz），音高包络 = 1 时的频率。默认 `110.0`（A2）。
    pub glide_hz: f32,
    /// 音高包络时间（秒）。默认 `0.06`。
    pub glide_s: f32,
    /// 起振时间（秒）。默认 `0.002`（比底鼓略软，低音不需要咔哒起振）。
    pub attack_s: f32,
    /// 幅度包络时间（秒，6 个时间常数口径）。默认 `1.4`。
    pub decay_s: f32,
    /// 音色电平（`0..=1`）。默认 `0.95`。
    pub level: f32,
    /// 软饱和驱动量（`0..=1`）。默认 `0.0`。
    pub drive: f32,
    /// 逐件声像（`−1..=1`，0 = 正中）。默认 `0.0`。
    pub pan: f32,
    /// 木质打击感 FM 调制深度（`0..=1`，0 = 纯正弦 808，0.45..0.65 = Amapiano Log Drum）。默认 `0.0`。
    pub fm: f32,
    /// 音符间原生滑音时间（秒，`0..=0.5`，0 = 关闭，仅保留重叠滑音）。默认 `0.0`。
    pub portamento_s: f32,
}

impl Bass808Params {
    /// 默认参数（每个字段的理由见字段注释）。
    pub const DEFAULT: Self = Self {
        tune_hz: 49.0,
        glide_hz: 110.0,
        glide_s: 0.06,
        attack_s: 0.002,
        decay_s: 1.4,
        level: 0.95,
        drive: 0.0,
        pan: 0.0,
        fm: 0.0,
        portamento_s: 0.0,
    };

    /// 把所有字段钳到合法域后的副本（合法域与 [`KickParams::sanitised`]
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            tune_hz: clamp_freq(self.tune_hz),
            glide_hz: clamp_freq(self.glide_hz),
            glide_s: clamp_envelope(self.glide_s),
            attack_s: clamp_time(self.attack_s),
            decay_s: clamp_time(self.decay_s),
            level: clamp_gain(self.level),
            drive: clamp_gain(self.drive),
            pan: clamp_pan(self.pan),
            fm: clamp_gain(self.fm),
            portamento_s: if self.portamento_s.is_finite() {
                self.portamento_s.clamp(0.0, 0.5)
            } else {
                0.0
            },
        }
    }
}

impl Default for Bass808Params {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 军鼓参数。默认值理由见字段注释；⚠ 数字**没有外部出处**（模块文档 §1）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnareParams {
    /// 第一个音调分量的频率（Hz）。默认 `185.0`（鼓皮的低声共振模式落点）。
    pub tone_hz: f32,
    /// 第二个音调分量相对第一个的比值。默认 `1.784`（≈ 330/185：
    pub tone_ratio: f32,
    /// 音调分量的包络时间（秒，6 个时间常数口径）。默认 `0.12`。
    pub tone_decay_s: f32,
    /// 音调分量的电平（`0..=1`）。默认 `0.5`。
    pub tone_level: f32,
    /// 噪声**高通**的拐点（Hz）。默认 `3_000.0`。
    pub noise_highpass_hz: f32,
    /// 噪声**低通**的拐点（Hz）。默认 `10_000.0`。
    pub noise_lowpass_hz: f32,
    /// 噪声分量的包络时间（秒）。默认 `0.10`
    pub noise_decay_s: f32,
    /// 噪声分量的电平（`0..=1`）。默认 `1.0`。
    pub noise_level: f32,
    /// 起振时间（秒）。默认 `0.0005`（理由同 [`KickParams::attack_s`]）。
    pub attack_s: f32,
    /// 音色电平（`0..=1`）。默认 `1.0`。
    pub level: f32,
    /// 逐件声像（`−1..=1`，0 = 正中；只被 `render_stereo` 消费）。默认 `0.0`。
    pub pan: f32,
    /// 碎拍房间/镲片串音粘连度（`0..=1`，0 = 关闭；DnB/Jungle Amen-style 自截断空气尾）。默认 `0.0`。
    pub bleed: f32,
}

impl SnareParams {
    /// 默认参数（每个字段的理由见字段注释）。
    pub const DEFAULT: Self = Self {
        tone_hz: 185.0,
        tone_ratio: 1.784,
        tone_decay_s: 0.12,
        tone_level: 0.5,
        noise_highpass_hz: 3_000.0,
        noise_lowpass_hz: 10_000.0,
        noise_decay_s: 0.10,
        noise_level: 1.0,
        attack_s: 0.0005,
        level: 1.0,
        pan: 0.0,
        bleed: 0.0,
    };

    /// 把所有字段钳到合法域后的副本。**全定义**（`NaN` 归下界，理由同
    #[must_use]
    pub fn sanitised(self) -> Self {
        let (noise_highpass_hz, noise_lowpass_hz) =
            sanitise_band(self.noise_highpass_hz, self.noise_lowpass_hz);
        Self {
            tone_hz: clamp_freq(self.tone_hz),
            tone_ratio: clamp_ratio(self.tone_ratio, 1.0),
            tone_decay_s: clamp_time(self.tone_decay_s),
            tone_level: clamp_gain(self.tone_level),
            noise_highpass_hz,
            noise_lowpass_hz,
            noise_decay_s: clamp_time(self.noise_decay_s),
            noise_level: clamp_gain(self.noise_level),
            attack_s: clamp_time(self.attack_s),
            level: clamp_gain(self.level),
            pan: clamp_pan(self.pan),
            bleed: clamp_gain(self.bleed),
        }
    }
}

impl Default for SnareParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 踩镲参数（闭镲与开镲共用；只有衰减时间不同）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HiHatParams {
    /// 6 条方波的**基频**（Hz）；第 `k` 条的频率是 `base_hz × HAT_RATIOS[k]`。
    pub base_hz: f32,
    /// **高通**的拐点（Hz）。默认 `6_000.0`。
    pub highpass_hz: f32,
    /// **低通**的拐点（Hz）。默认 `14_000.0`。
    pub lowpass_hz: f32,
    /// 起振时间（秒）。默认 `0.0005`（理由同 [`KickParams::attack_s`]；
    pub attack_s: f32,
    /// 闭镲的幅度包络时间（秒）。默认 `0.045`（−60 dB 落在约 52 ms）。
    pub closed_decay_s: f32,
    /// 开镲的幅度包络时间（秒）。默认 `0.32`（−60 dB 落在约 0.37 s）。
    pub open_decay_s: f32,
    /// 音色电平（`0..=1`）。默认 `0.7`（踩镲在鼓组里通常比底鼓轻）。
    pub level: f32,
    /// 逐件声像（`−1..=1`，0 = 正中；只被 `render_stereo` 消费）。默认 `0.0`。
    pub pan: f32,
}

impl HiHatParams {
    /// 默认参数（每个字段的理由见字段注释）。
    pub const DEFAULT: Self = Self {
        base_hz: 320.0,
        highpass_hz: 6_000.0,
        lowpass_hz: 14_000.0,
        attack_s: 0.0005,
        closed_decay_s: 0.045,
        open_decay_s: 0.32,
        level: 0.7,
        pan: 0.0,
    };

    /// 把所有字段钳到合法域后的副本。**全定义**（`NaN` 归下界，理由同
    #[must_use]
    pub fn sanitised(self) -> Self {
        let (highpass_hz, lowpass_hz) = sanitise_band(self.highpass_hz, self.lowpass_hz);
        Self {
            base_hz: clamp_freq(self.base_hz),
            highpass_hz,
            lowpass_hz,
            attack_s: clamp_time(self.attack_s),
            closed_decay_s: clamp_time(self.closed_decay_s),
            open_decay_s: clamp_time(self.open_decay_s),
            level: clamp_gain(self.level),
            pan: clamp_pan(self.pan),
        }
    }
}

impl Default for HiHatParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 拍手参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClapParams {
    /// **高通**的拐点（Hz）。默认 `2_000.0`。
    pub highpass_hz: f32,
    /// **低通**的拐点（Hz）。默认 `5_000.0`。
    pub lowpass_hz: f32,
    /// **onset 个数**（`1..=8`）。默认 `4` = 3 次短促 + 1 次带长尾巴。
    pub bursts: u32,
    /// 短促 onset 的包络时间（秒，6 个时间常数口径）。默认 `0.012`。
    pub burst_decay_s: f32,
    /// onset 之间的间隔（秒）。默认 `0.010`（10 ms：多只手落下的错开量）。
    pub burst_spacing_s: f32,
    /// 起振时间（秒）。默认 `0.0005`（理由同 [`KickParams::attack_s`]）。
    pub attack_s: f32,
    /// **最后一个 onset** 的长尾巴包络时间（秒）。默认 `0.22`。
    pub decay_s: f32,
    /// 音色电平（`0..=1`）。默认 `0.8`。
    pub level: f32,
    /// 逐件声像（`−1..=1`，0 = 正中；只被 `render_stereo` 消费）。默认 `0.0`。
    pub pan: f32,
}

impl ClapParams {
    /// 默认参数（每个字段的理由见字段注释）。
    pub const DEFAULT: Self = Self {
        highpass_hz: 2_000.0,
        lowpass_hz: 5_000.0,
        bursts: 4,
        burst_decay_s: 0.012,
        burst_spacing_s: 0.010,
        attack_s: 0.0005,
        decay_s: 0.22,
        level: 0.8,
        pan: 0.0,
    };

    /// 把所有字段钳到合法域后的副本。**全定义**（`NaN` 归下界，理由同
    #[must_use]
    pub fn sanitised(self) -> Self {
        let (highpass_hz, lowpass_hz) = sanitise_band(self.highpass_hz, self.lowpass_hz);
        Self {
            highpass_hz,
            lowpass_hz,
            bursts: self.bursts.clamp(MIN_BURSTS, MAX_BURSTS),
            burst_decay_s: clamp_time(self.burst_decay_s),
            burst_spacing_s: clamp_spacing(self.burst_spacing_s),
            attack_s: clamp_time(self.attack_s),
            decay_s: clamp_time(self.decay_s),
            level: clamp_gain(self.level),
            pan: clamp_pan(self.pan),
        }
    }
}

impl Default for ClapParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 桶鼓参数（低/中/高三件共用；音高由 [`TOM_LOW_RATIO`] / 本值 /
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TomParams {
    /// **中桶鼓**尾巴基频（Hz）。默认 `100.0`。
    pub tune_hz: f32,
    /// 起始基频（Hz）。默认 `150.0`（下滑量比底鼓小：桶鼓的音高弯折更 subtle）。
    pub glide_hz: f32,
    /// 音高包络时间（秒）。默认 `0.03`。
    pub glide_s: f32,
    /// 起振时间（秒）。默认 `0.0005`。
    pub attack_s: f32,
    /// 幅度包络时间（秒）。默认 `0.28`。
    pub decay_s: f32,
    /// 音色电平（`0..=1`）。默认 `0.9`。
    pub level: f32,
    /// 逐件声像（`−1..=1`）。默认 `0.0`（预置按左→右排开三件桶鼓）。
    pub pan: f32,
    /// 说话鼓/Tamborzão 弯音表现度（`0..=1`，0 = 常规桶鼓）。默认 `0.0`。
    pub talking: f32,
}

impl TomParams {
    /// 默认参数。
    pub const DEFAULT: Self = Self {
        tune_hz: 100.0,
        glide_hz: 150.0,
        glide_s: 0.03,
        attack_s: 0.0005,
        decay_s: 0.28,
        level: 0.9,
        pan: 0.0,
        talking: 0.0,
    };

    /// 把所有字段钳到合法域后的副本（`NaN` 归下界，口径同 [`KickParams::sanitised`]）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            tune_hz: clamp_freq(self.tune_hz),
            glide_hz: clamp_freq(self.glide_hz),
            glide_s: clamp_envelope(self.glide_s),
            attack_s: clamp_time(self.attack_s),
            decay_s: clamp_time(self.decay_s),
            level: clamp_gain(self.level),
            pan: clamp_pan(self.pan),
            talking: clamp_gain(self.talking),
        }
    }
}

impl Default for TomParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 边击参数：高音调正弦（鼓圈共振）+ 带通噪声咔哒，两者同走极短衰减。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RimParams {
    /// 音调分量频率（Hz）。默认 `1700.0`（边击的金属敲击点）。
    pub tone_hz: f32,
    /// 噪声**高通**拐点（Hz，补形式口径同 [`SnareParams::noise_highpass_hz`]）。默认 `1_200.0`。
    pub noise_highpass_hz: f32,
    /// 噪声**低通**拐点（Hz）。默认 `6_000.0`。
    pub noise_lowpass_hz: f32,
    /// 包络时间（秒，音调与噪声共用；噪声尾取其 0.6 倍，见 `voice.rs`）。默认 `0.05`。
    pub decay_s: f32,
    /// 起振时间（秒）。默认 `0.0005`。
    pub attack_s: f32,
    /// 音色电平（`0..=1`）。默认 `0.8`。
    pub level: f32,
    /// 逐件声像（`−1..=1`）。默认 `0.0`。
    pub pan: f32,
    /// 音高滑移共振吱呀量（`0..=1`，0 = 常规木质边击，>0 = Jersey Club Bed-Squeak/Chirp 合成）。默认 `0.0`。
    pub squeak: f32,
}

impl RimParams {
    /// 默认参数。
    pub const DEFAULT: Self = Self {
        tone_hz: 1_700.0,
        noise_highpass_hz: 1_200.0,
        noise_lowpass_hz: 6_000.0,
        decay_s: 0.05,
        attack_s: 0.0005,
        level: 0.8,
        pan: 0.0,
        squeak: 0.0,
    };

    /// 把所有字段钳到合法域后的副本（带通两端口径同 [`SnareParams::sanitised`]）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let (noise_highpass_hz, noise_lowpass_hz) =
            sanitise_band(self.noise_highpass_hz, self.noise_lowpass_hz);
        Self {
            tone_hz: clamp_freq(self.tone_hz),
            noise_highpass_hz,
            noise_lowpass_hz,
            decay_s: clamp_time(self.decay_s),
            attack_s: clamp_time(self.attack_s),
            level: clamp_gain(self.level),
            pan: clamp_pan(self.pan),
            squeak: clamp_gain(self.squeak),
        }
    }
}

impl Default for RimParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 沙锤参数：带通白噪声 × 一次完整的起振/衰减包络（"嚓——"的颗粒感
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShakerParams {
    /// **高通**拐点（Hz，补形式口径同上）。默认 `5_000.0`。
    pub highpass_hz: f32,
    /// **低通**拐点（Hz）。默认 `12_000.0`。
    pub lowpass_hz: f32,
    /// 起振时间（秒）。默认 `0.008`（沙粒被摇起来的过程，比其它鼓件慢）。
    pub attack_s: f32,
    /// 衰减时间（秒）。默认 `0.14`。
    pub decay_s: f32,
    /// 音色电平（`0..=1`）。默认 `0.6`。
    pub level: f32,
    /// 逐件声像（`−1..=1`）。默认 `0.0`。
    pub pan: f32,
}

impl ShakerParams {
    /// 默认参数。
    pub const DEFAULT: Self = Self {
        highpass_hz: 5_000.0,
        lowpass_hz: 12_000.0,
        attack_s: 0.008,
        decay_s: 0.14,
        level: 0.6,
        pan: 0.0,
    };

    /// 把所有字段钳到合法域后的副本。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let (highpass_hz, lowpass_hz) = sanitise_band(self.highpass_hz, self.lowpass_hz);
        Self {
            highpass_hz,
            lowpass_hz,
            attack_s: clamp_time(self.attack_s),
            decay_s: clamp_time(self.decay_s),
            level: clamp_gain(self.level),
            pan: clamp_pan(self.pan),
        }
    }
}

impl Default for ShakerParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 牛铃参数：两条方波（不成整数比 ⇒ 金属感）→ 带通 → 中长衰减。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CowbellParams {
    /// 第一条方波频率（Hz）。默认 `540.0`。
    pub freq_a_hz: f32,
    /// 第二条方波频率（Hz）。默认 `845.0`。
    pub freq_b_hz: f32,
    /// **高通**拐点（Hz，补形式口径同上）。默认 `500.0`。
    pub highpass_hz: f32,
    /// **低通**拐点（Hz）。默认 `4_500.0`。
    pub lowpass_hz: f32,
    /// 起振时间（秒）。默认 `0.0005`。
    pub attack_s: f32,
    /// 衰减时间（秒）。默认 `0.30`。
    pub decay_s: f32,
    /// 音色电平（`0..=1`）。默认 `0.7`。
    pub level: f32,
    /// 逐件声像（`−1..=1`）。默认 `0.0`。
    pub pan: f32,
    /// Phonk 旋律化 808 牛铃增强（`0..=1`，0 = 经典牛铃）。默认 `0.0`。
    pub phonk: f32,
}

impl CowbellParams {
    /// 默认参数。
    pub const DEFAULT: Self = Self {
        freq_a_hz: 540.0,
        freq_b_hz: 845.0,
        highpass_hz: 500.0,
        lowpass_hz: 4_500.0,
        attack_s: 0.0005,
        decay_s: 0.30,
        level: 0.7,
        pan: 0.0,
        phonk: 0.0,
    };

    /// 把所有字段钳到合法域后的副本。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let (highpass_hz, lowpass_hz) = sanitise_band(self.highpass_hz, self.lowpass_hz);
        Self {
            freq_a_hz: clamp_freq(self.freq_a_hz),
            freq_b_hz: clamp_freq(self.freq_b_hz),
            highpass_hz,
            lowpass_hz,
            attack_s: clamp_time(self.attack_s),
            decay_s: clamp_time(self.decay_s),
            level: clamp_gain(self.level),
            pan: clamp_pan(self.pan),
            phonk: clamp_gain(self.phonk),
        }
    }
}

impl Default for CowbellParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 碎镲参数：与踩镲同构（6 条非谐方波 → 带通 → 包络），差别只在
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrashParams {
    /// 6 条方波的基频（Hz）。默认 `300.0`。
    pub base_hz: f32,
    /// **高通**拐点（Hz，补形式口径同上）。默认 `5_000.0`。
    pub highpass_hz: f32,
    /// **低通**拐点（Hz）。默认 `15_000.0`。
    pub lowpass_hz: f32,
    /// 起振时间（秒）。默认 `0.0005`。
    pub attack_s: f32,
    /// 衰减时间（秒）。默认 `1.6`。
    pub decay_s: f32,
    /// 音色电平（`0..=1`）。默认 `0.8`。
    pub level: f32,
    /// 逐件声像（`−1..=1`）。默认 `0.0`。
    pub pan: f32,
}

impl CrashParams {
    /// 默认参数。
    pub const DEFAULT: Self = Self {
        base_hz: 300.0,
        highpass_hz: 5_000.0,
        lowpass_hz: 15_000.0,
        attack_s: 0.0005,
        decay_s: 1.6,
        level: 0.8,
        pan: 0.0,
    };

    /// 把所有字段钳到合法域后的副本。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let (highpass_hz, lowpass_hz) = sanitise_band(self.highpass_hz, self.lowpass_hz);
        Self {
            base_hz: clamp_freq(self.base_hz),
            highpass_hz,
            lowpass_hz,
            attack_s: clamp_time(self.attack_s),
            decay_s: clamp_time(self.decay_s),
            level: clamp_gain(self.level),
            pan: clamp_pan(self.pan),
        }
    }
}

impl Default for CrashParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 叮叮镲参数：与碎镲同构，基频更高、带通更靠上、衰减略短
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RideParams {
    /// 6 条方波的基频（Hz）。默认 `420.0`。
    pub base_hz: f32,
    /// **高通**拐点（Hz，补形式口径同上）。默认 `7_000.0`。
    pub highpass_hz: f32,
    /// **低通**拐点（Hz）。默认 `16_000.0`。
    pub lowpass_hz: f32,
    /// 起振时间（秒）。默认 `0.0005`。
    pub attack_s: f32,
    /// 衰减时间（秒）。默认 `1.1`。
    pub decay_s: f32,
    /// 音色电平（`0..=1`）。默认 `0.7`。
    pub level: f32,
    /// 逐件声像（`−1..=1`）。默认 `0.0`。
    pub pan: f32,
}

impl RideParams {
    /// 默认参数。
    pub const DEFAULT: Self = Self {
        base_hz: 420.0,
        highpass_hz: 7_000.0,
        lowpass_hz: 16_000.0,
        attack_s: 0.0005,
        decay_s: 1.1,
        level: 0.7,
        pan: 0.0,
    };

    /// 把所有字段钳到合法域后的副本。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let (highpass_hz, lowpass_hz) = sanitise_band(self.highpass_hz, self.lowpass_hz);
        Self {
            base_hz: clamp_freq(self.base_hz),
            highpass_hz,
            lowpass_hz,
            attack_s: clamp_time(self.attack_s),
            decay_s: clamp_time(self.decay_s),
            level: clamp_gain(self.level),
            pan: clamp_pan(self.pan),
        }
    }
}

impl Default for RideParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 整套鼓组的参数（10 个音色组 + 总线电平）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrumKitParams {
    /// 底鼓。
    pub kick: KickParams,
    /// 底鼓声部的选择（`Classic` = 既有的 808 式下滑正弦，
    pub kick_style: KickStyle,
    /// Anatomy 底鼓参数（只在 `kick_style == KickStyle::Anatomy` 时消费）。
    pub anatomy: AnatomyKickParams,
    /// 军鼓。
    pub snare: SnareParams,
    /// 踩镲（闭镲与开镲）。
    pub hihat: HiHatParams,
    /// 拍手。
    pub clap: ClapParams,
    /// 桶鼓（低/中/高共用）。
    pub tom: TomParams,
    /// 边击。
    pub rim: RimParams,
    /// 沙锤。
    pub shaker: ShakerParams,
    /// 牛铃。
    pub cowbell: CowbellParams,
    /// 碎镲。
    pub crash: CrashParams,
    /// 叮叮镲。
    pub ride: RideParams,
    /// 独立 808 低音（逐件＋侧链期 4）。
    pub bass808: Bass808Params,
    /// 总线电平（`0..=1`）。默认 `1.0`。
    pub master_level: f32,
    /// 通用哑音组表（下标 = `DrumVoice` 判别值；`0` = 无额外哑音组，`1..=15` = 同组互切）。
    pub choke_groups: [u8; DrumVoice::ALL.len()],
}

impl DrumKitParams {
    /// 默认鼓组（= 各音色各自的 [`Default`]）。配方性格 = 808 系
    pub const DEFAULT: Self = Self {
        kick: KickParams::DEFAULT,
        kick_style: KickStyle::Classic,
        anatomy: AnatomyKickParams::DEFAULT,
        snare: SnareParams::DEFAULT,
        hihat: HiHatParams::DEFAULT,
        clap: ClapParams::DEFAULT,
        tom: TomParams::DEFAULT,
        rim: RimParams::DEFAULT,
        shaker: ShakerParams::DEFAULT,
        cowbell: CowbellParams::DEFAULT,
        crash: CrashParams::DEFAULT,
        ride: RideParams::DEFAULT,
        bass808: Bass808Params::DEFAULT,
        master_level: 1.0,
        choke_groups: [0; DrumVoice::ALL.len()],
    };

    /// **909 式配方**（参数级配方，⛔ 不是 909 电路建模，见模块文档
    pub const RECIPE_909: Self = Self {
        kick: KickParams {
            tune_hz: 50.0,
            glide_hz: 160.0,
            glide_s: 0.02,
            attack_s: 0.0005,
            decay_s: 0.30,
            level: 1.0,
            pan: 0.0,
        },
        kick_style: KickStyle::Classic,
        anatomy: AnatomyKickParams::DEFAULT,
        snare: SnareParams {
            tone_hz: 190.0,
            tone_ratio: 1.784,
            tone_decay_s: 0.10,
            tone_level: 0.5,
            noise_highpass_hz: 1_800.0,
            noise_lowpass_hz: 12_000.0,
            noise_decay_s: 0.09,
            noise_level: 1.0,
            attack_s: 0.0005,
            level: 1.0,
            pan: 0.0,
            bleed: 0.0,
        },
        hihat: HiHatParams {
            base_hz: 340.0,
            highpass_hz: 7_000.0,
            lowpass_hz: 15_000.0,
            attack_s: 0.0005,
            closed_decay_s: 0.05,
            open_decay_s: 0.40,
            level: 0.7,
            pan: 0.0,
        },
        clap: ClapParams {
            highpass_hz: 1_500.0,
            lowpass_hz: 6_000.0,
            bursts: 4,
            burst_decay_s: 0.012,
            burst_spacing_s: 0.010,
            attack_s: 0.0005,
            decay_s: 0.25,
            level: 0.8,
            pan: 0.0,
        },
        tom: TomParams::DEFAULT,
        rim: RimParams::DEFAULT,
        shaker: ShakerParams::DEFAULT,
        cowbell: CowbellParams::DEFAULT,
        crash: CrashParams::DEFAULT,
        ride: RideParams::DEFAULT,
        bass808: Bass808Params::DEFAULT,
        master_level: 1.0,
        choke_groups: [0; DrumVoice::ALL.len()],
    };

    /// 把全部音色与总线电平钳到合法域后的副本（`NaN` 归下界）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            kick: self.kick.sanitised(),
            kick_style: self.kick_style,
            anatomy: self.anatomy.sanitised(),
            snare: self.snare.sanitised(),
            hihat: self.hihat.sanitised(),
            clap: self.clap.sanitised(),
            tom: self.tom.sanitised(),
            rim: self.rim.sanitised(),
            shaker: self.shaker.sanitised(),
            cowbell: self.cowbell.sanitised(),
            crash: self.crash.sanitised(),
            ride: self.ride.sanitised(),
            bass808: self.bass808.sanitised(),
            master_level: clamp_gain(self.master_level),
            choke_groups: self.choke_groups.map(|g| g.min(15)),
        }
    }

    /// 逐音色的立体声声像增益表（下标 = [`DrumVoice`] 判别值）：
    #[must_use]
    pub fn pan_table(&self) -> [(f32, f32); DrumVoice::ALL.len()] {
        let mut table = [(1.0f32, 1.0f32); DrumVoice::ALL.len()];
        for voice in DrumVoice::ALL {
            let pan = match voice {
                DrumVoice::Kick => self.kick.pan,
                DrumVoice::Snare => self.snare.pan,
                DrumVoice::ClosedHat | DrumVoice::OpenHat => self.hihat.pan,
                DrumVoice::Clap => self.clap.pan,
                DrumVoice::TomLow | DrumVoice::TomMid | DrumVoice::TomHigh => self.tom.pan,
                DrumVoice::Rimshot => self.rim.pan,
                DrumVoice::Shaker => self.shaker.pan,
                DrumVoice::Cowbell => self.cowbell.pan,
                DrumVoice::Crash => self.crash.pan,
                DrumVoice::Ride => self.ride.pan,
                DrumVoice::Bass808 => self.bass808.pan,
            };
            table[voice as usize] = pan_gains(pan);
        }
        table
    }
}

/// 声像增益对：等功率律（`cos/sin`）× √2 归一到中心 = 1。
#[must_use]
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let pan = clamp_pan(pan);
    if pan == 0.0 {
        return (1.0, 1.0);
    }
    let angle = (pan + 1.0) * core::f32::consts::FRAC_PI_4;
    (
        libm::cosf(angle) * core::f32::consts::SQRT_2,
        libm::sinf(angle) * core::f32::consts::SQRT_2,
    )
}

impl Default for DrumKitParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 频率钳制：`NaN` ⇒ 下界。
#[must_use]
fn clamp_freq(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_FREQ_HZ, MAX_FREQ_HZ)
    } else {
        MIN_FREQ_HZ
    }
}

/// 时间钳制：`NaN` ⇒ 下界。
#[must_use]
fn clamp_time(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_TIME_S, MAX_TIME_S)
    } else {
        MIN_TIME_S
    }
}

/// 包络时间钳制：`NaN` ⇒ 下界。
#[must_use]
fn clamp_envelope(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_ENVELOPE_S, MAX_TIME_S)
    } else {
        MIN_ENVELOPE_S
    }
}

/// onset 间隔钳制：`NaN` ⇒ 下界。
#[must_use]
fn clamp_spacing(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_BURST_SPACING_S, MAX_BURST_SPACING_S)
    } else {
        MIN_BURST_SPACING_S
    }
}

/// 增益钳制：`NaN` ⇒ `0`（静音，最保守）。
#[must_use]
fn clamp_gain(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// 声像钳制：合法域 `[−1, 1]`；`NaN` ⇒ `0`（正中，不偏向任何一边）。
#[must_use]
fn clamp_pan(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// 比值钳制：`NaN` ⇒ `nan_fallback`（调用方给出该字段的中性值）。
#[must_use]
fn clamp_ratio(value: f32, nan_fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_RATIO, MAX_RATIO)
    } else {
        nan_fallback
    }
}

/// 带通两端：各自钳到频率域，排序，再保证 `hi ≥ lo × MIN_BAND_RATIO`。
#[must_use]
fn sanitise_band(first: f32, second: f32) -> (f32, f32) {
    let a = clamp_freq(first);
    let b = clamp_freq(second);
    let (low, high) = if a <= b { (a, b) } else { (b, a) };
    let high = if high >= low * MIN_BAND_RATIO {
        high
    } else {
        (low * MIN_BAND_RATIO).min(MAX_FREQ_HZ)
    };
    (low, high)
}

/// 窃取淡出的帧数：`STEAL_RELEASE_SECONDS`（3 ms）× 采样率。
#[must_use]
pub fn steal_fade_frames_for(sample_rate: f32) -> u32 {
    let frames = STEAL_RELEASE_SECONDS * sanitise_sample_rate(sample_rate);
    if !frames.is_finite() {
        return 1;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let clamped = frames.round().clamp(1.0, 24_000.0) as u32;
    clamped
}

/// 一次**鼓击触发请求**（控制侧组装；实时侧只读）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrumHit {
    /// 音色身份。
    voice: DrumVoice,
    /// 起始的绝对样本位置（支持提前排程）。
    start_sample: u64,
    /// 这一击的增益（`0..=1`，构造期钳制；非有限 ⇒ `0`）。
    gain: f32,
    /// 这一击的**音高比率**（逐拍音高，T-DRUM-15）：只对基频为逐击
    pitch_ratio: f32,
}

impl DrumHit {
    /// 构造。`gain` 非有限 ⇒ `0`（静音），越界 ⇒ 钳到 `[0, 1]`。
    #[must_use]
    pub fn new(voice: DrumVoice, start_sample: u64, gain: f32) -> Self {
        Self {
            voice,
            start_sample,
            gain: clamp_gain(gain),
            pitch_ratio: 1.0,
        }
    }

    /// 给这一击带上音高比率（逐拍音高；链式构造期调用）。
    #[must_use]
    pub fn with_pitch_ratio(mut self, pitch_ratio: f32) -> Self {
        self.pitch_ratio = clamp_pitch_ratio(pitch_ratio);
        self
    }

    /// 音色身份。
    #[must_use]
    pub const fn voice(&self) -> DrumVoice {
        self.voice
    }

    /// 起始绝对样本位置。
    #[must_use]
    pub const fn start_sample(&self) -> u64 {
        self.start_sample
    }

    /// 这一击的增益（`0..=1`）。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// 这一击的音高比率（`1.0` = 不移调；钳制见
    #[must_use]
    pub const fn pitch_ratio(&self) -> f32 {
        self.pitch_ratio
    }
}

/// 音高比率的构造期钳制（见 [`DrumHit::with_pitch_ratio`]）。
fn clamp_pitch_ratio(value: f32) -> f32 {
    if !value.is_finite() || value <= 0.0 {
        1.0
    } else {
        value.clamp(0.25, 4.0)
    }
}

/// `u32` 采样率 → 钳好的 `f32` 采样率（Hz）。
#[must_use]
fn sample_rate_from_u32(sample_rate: u32) -> f32 {
    sanitise_sample_rate(sample_rate as f32)
}

/// 一个槽位的调度状态。
#[derive(Clone, Copy, Debug)]
struct Slot {
    /// 是否被占用（占用中但 `now < start_sample` 表示还没开始发声）。
    active: bool,
    /// 这一击的增益。
    gain: f32,
    /// 起始绝对样本位置。
    start_sample: u64,
    /// 还剩多少帧的窃取/闭镲淡出（`> 0` 表示正在淡出）。
    fade_remaining: u32,
    /// 淡出走完后立刻接管的新一击（`None` = 淡出完就回收）。
    pending: Option<PendingHit>,
    /// 信号发生器。
    generator: Generator,
}

/// 淡出期间**挂起**的一击（[ARCH-RT-004] 的"旧声部淡出、新声部起音"两件事
#[derive(Clone, Copy, Debug)]
struct PendingHit {
    generator: Generator,
    gain: f32,
    start_sample: u64,
}

impl Slot {
    /// 空槽位。
    const IDLE: Self = Self {
        active: false,
        gain: 0.0,
        start_sample: 0,
        fade_remaining: 0,
        pending: None,
        generator: Generator::IDLE,
    };

    /// 让这一击占用本槽位（不改 `fade_remaining` 的调用点语义：调用方先清零）。
    fn arm(&mut self, pending: PendingHit) {
        self.active = true;
        self.gain = pending.gain;
        self.start_sample = pending.start_sample;
        self.fade_remaining = 0;
        self.pending = None;
        self.generator = pending.generator;
    }
}

/// 窃取优先级的第一级：`0` = 已经低于 −60 dBFS，`1` = 仍在响。
#[must_use]
fn steal_priority(slot: &Slot) -> u8 {
    if slot.generator.level() < 0.001 { 0 } else { 1 }
}

/// 4 音色鼓机：**定容预分配槽位池** + 确定性窃取 + 3 ms 指数淡出。
#[derive(Clone, Copy, Debug)]
pub struct DrumMachine<const SLOTS: usize = DRUM_SLOTS> {
    slots: [Slot; SLOTS],
    params: DrumKitParams,
    /// 缓存 13 个鼓件的等功率声像表（只在 `new`/`set_params` 更新，免每块跑 26 次 `cosf`/`sinf`）。
    pan_table: [(f32, f32); DrumVoice::ALL.len()],
    sample_rate: f32,
    /// 窃取淡出帧数（默认 3 ms ⇒ @48 kHz = 144 帧）。判据可覆盖成 0（硬窃取）。
    steal_fade_frames: u32,
    /// 白噪声播种计数（每触发一次 +1；与音色号混合成种子）。
    trigger_seed: u32,
    triggers: u64,
    voice_steals: u64,
    hat_chokes: u64,
    /// 累计的**发声槽位帧**（一个槽位渲染出一个非零样本记 1）。
    sounding_slot_frames: u64,
    /// 上一次 808 音符的目标相位增量（用于 `bass808.portamento_s > 0` 音符间原生滑音）。
    last_808_inc: Option<f32>,
}

impl<const SLOTS: usize> DrumMachine<SLOTS> {
    /// 构造：默认鼓组、默认 3 ms 淡出、槽位全部空闲。
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate = sample_rate_from_u32(sample_rate);
        let params = DrumKitParams::DEFAULT;
        let pan_table = params.pan_table();
        Self {
            slots: [Slot::IDLE; SLOTS],
            params,
            pan_table,
            sample_rate,
            steal_fade_frames: steal_fade_frames_for(sample_rate),
            trigger_seed: 0,
            triggers: 0,
            voice_steals: 0,
            hat_chokes: 0,
            sounding_slot_frames: 0,
            last_808_inc: None,
        }
    }

    /// 当前采样率（Hz）。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 槽位容量（同时发声的鼓击上限）。
    #[must_use]
    pub const fn slots(&self) -> usize {
        SLOTS
    }

    /// 当前被占用的槽位数。
    #[must_use]
    pub fn active_slots(&self) -> usize {
        self.slots.iter().filter(|slot| slot.active).count()
    }

    /// 累计触发的鼓击数（含被窃取的）。
    #[must_use]
    pub const fn triggers(&self) -> u64 {
        self.triggers
    }

    /// 累计的窃取次数（池满时替换了一个槽位）。
    #[must_use]
    pub const fn voice_steals(&self) -> u64 {
        self.voice_steals
    }

    /// 累计的闭镲 choke 开镲次数。
    #[must_use]
    pub const fn hat_chokes(&self) -> u64 {
        self.hat_chokes
    }

    /// 累计的**发声槽位帧**（单位：槽位×帧）。
    #[must_use]
    pub const fn sounding_slot_frames(&self) -> u64 {
        self.sounding_slot_frames
    }

    /// 当前窃取淡出帧数。
    #[must_use]
    pub const fn steal_fade_frames(&self) -> u32 {
        self.steal_fade_frames
    }

    /// 覆盖窃取淡出帧数（`0` = 硬窃取）。判据用它注入"没有淡出"的情形。
    pub fn set_steal_fade_frames(&mut self, frames: u32) {
        self.steal_fade_frames = frames;
    }

    /// 当前参数。
    #[must_use]
    pub const fn params(&self) -> DrumKitParams {
        self.params
    }

    /// 换采样率并**重算所有在响槽位的系数**（相位与包络电平保留）。
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sample_rate = sample_rate_from_u32(sample_rate);
        if sample_rate == self.sample_rate {
            return;
        }
        self.sample_rate = sample_rate;
        self.steal_fade_frames = steal_fade_frames_for(sample_rate);
        for slot in &mut self.slots {
            if slot.active && slot.fade_remaining == 0 {
                slot.generator.reconfigure(&self.params, sample_rate);
            }
        }
    }

    /// 换参数：钳到合法域，并对**没有在淡出**的在响槽位重算系数
    pub fn set_params(&mut self, params: DrumKitParams) {
        self.params = params.sanitised();
        self.pan_table = self.params.pan_table();
        for slot in &mut self.slots {
            if slot.active && slot.fade_remaining == 0 {
                slot.generator.reconfigure(&self.params, self.sample_rate);
            }
        }
    }

    /// 全部槽位回到空闲，并把**白噪声播种计数**归零
    pub fn reset(&mut self) {
        self.slots = [Slot::IDLE; SLOTS];
        self.trigger_seed = 0;
    }

    /// 本器件引入的处理延迟：**恒为 `0` 帧** [ARCH-PDC-001]。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        0
    }

    /// 回收"包络已走完且不在淡出中"的槽位。
    pub fn retire_finished(&mut self, position: u64) {
        for slot in &mut self.slots {
            if slot.active
                && slot.fade_remaining == 0
                && slot.start_sample <= position
                && slot.generator.is_finished()
            {
                *slot = Slot::IDLE;
            }
        }
    }

    /// 单个槽位的诊断快照：`(占用, 音色判别值, 起始样本, 淡出剩余帧)`。
    #[must_use]
    pub fn debug_slot(&self, index: usize) -> Option<(bool, u8, u64, u32)> {
        self.slots.get(index).map(|slot| {
            (
                slot.active,
                slot.generator.voice(),
                slot.start_sample,
                slot.fade_remaining,
            )
        })
    }

    /// 触发一次鼓击（**实时路径**）。
    pub fn trigger(&mut self, hit: DrumHit) {
        let voice = hit.voice();
        let voice_id = voice.as_u8();
        self.trigger_seed = self.trigger_seed.wrapping_add(1);
        let seed = u32::from(voice_id)
            .wrapping_mul(0x9E37_79B9)
            .wrapping_add(self.trigger_seed);
        let mut slide_from_inc: Option<f32> = None;
        if voice == DrumVoice::Snare && self.params.snare.bleed > 0.0 {
            let fade_frames = self.steal_fade_frames;
            for slot in &mut self.slots {
                if slot.active && slot.generator.voice() == VOICE_SNARE && slot.fade_remaining == 0
                {
                    if fade_frames == 0 {
                        *slot = Slot::IDLE;
                    } else {
                        slot.generator.begin_fade();
                        slot.fade_remaining = fade_frames;
                        slot.pending = None;
                    }
                }
            }
        }
        if voice == DrumVoice::Bass808 {
            let fade_frames = self.steal_fade_frames;
            for slot in &mut self.slots {
                if slot.active
                    && slot.generator.voice() == VOICE_BASS808
                    && slot.fade_remaining == 0
                {
                    if slide_from_inc.is_none() && hit.start_sample() > slot.start_sample {
                        slide_from_inc = Some(slot.generator.target_inc());
                    }
                    if fade_frames == 0 {
                        *slot = Slot::IDLE;
                    } else {
                        slot.generator.begin_fade();
                        slot.fade_remaining = fade_frames;
                        slot.pending = None;
                    }
                }
            }
            if slide_from_inc.is_none() && self.params.bass808.portamento_s > 0.0 {
                slide_from_inc = self.last_808_inc;
            }
        }
        let custom_group = self
            .params
            .choke_groups
            .get(usize::from(voice_id))
            .copied()
            .unwrap_or(0);
        if custom_group > 0 {
            let fade_frames = self.steal_fade_frames;
            for slot in &mut self.slots {
                let slot_group = self
                    .params
                    .choke_groups
                    .get(usize::from(slot.generator.voice()))
                    .copied()
                    .unwrap_or(0);
                if slot.active && slot_group == custom_group && slot.fade_remaining == 0 {
                    if fade_frames == 0 {
                        *slot = Slot::IDLE;
                    } else {
                        slot.generator.begin_fade();
                        slot.fade_remaining = fade_frames;
                        slot.pending = None;
                    }
                }
            }
        }
        let generator = Generator::new_with_slide(
            voice_id,
            &self.params,
            self.sample_rate,
            seed,
            hit.gain(),
            hit.pitch_ratio(),
            slide_from_inc,
        );
        if voice == DrumVoice::Bass808 {
            self.last_808_inc = Some(generator.target_inc());
        }
        let pending = PendingHit {
            generator,
            gain: hit.gain(),
            start_sample: hit.start_sample(),
        };
        self.triggers = self.triggers.saturating_add(1);

        if voice == DrumVoice::ClosedHat {
            let fade_frames = self.steal_fade_frames;
            let mut chokes = 0u64;
            for slot in &mut self.slots {
                if slot.active
                    && slot.generator.voice() == VOICE_OPEN_HAT
                    && slot.fade_remaining == 0
                {
                    if fade_frames == 0 {
                        *slot = Slot::IDLE;
                    } else {
                        slot.generator.begin_fade();
                        slot.fade_remaining = fade_frames;
                        slot.pending = None;
                    }
                    chokes = chokes.saturating_add(1);
                }
            }
            self.hat_chokes = self.hat_chokes.saturating_add(chokes);
        }

        if let Some(index) = self.slots.iter().position(|slot| !slot.active) {
            self.slots[index].arm(pending);
            return;
        }

        let mut best = 0usize;
        let mut best_key = (
            steal_priority(&self.slots[0]),
            self.slots[0].start_sample,
            0usize,
        );
        for (index, slot) in self.slots.iter().enumerate().skip(1) {
            let key = (steal_priority(slot), slot.start_sample, index);
            if key < best_key {
                best = index;
                best_key = key;
            }
        }
        self.voice_steals = self.voice_steals.saturating_add(1);

        if self.steal_fade_frames == 0 || !self.slots[best].active {
            self.slots[best].arm(pending);
            return;
        }
        let victim = &mut self.slots[best];
        if victim.fade_remaining == 0 {
            victim.generator.begin_fade();
            victim.fade_remaining = self.steal_fade_frames;
        }
        victim.pending = Some(pending);
    }

    /// 渲染本器件的下一个块（**实时路径**）。`out.len()` 就是本块的有效帧数。
    pub fn render(&mut self, position: u64, out: &mut [f32]) {
        out.fill(0.0);
        let frames = out.len();
        if frames == 0 {
            return;
        }
        let block_end = position.saturating_add(frames as u64);
        let master = self.params.master_level;
        let mut sounding: u64 = 0;
        let mut any_active = false;
        for slot in &mut self.slots {
            if !slot.active || slot.start_sample >= block_end {
                continue;
            }
            any_active = true;
            let first_frame = slot.start_sample.saturating_sub(position) as usize;
            if slot.fade_remaining == 0 {
                let gain = slot.gain;
                for output in &mut out[first_frame..] {
                    if slot.generator.is_finished() {
                        *slot = Slot::IDLE;
                        break;
                    }
                    let value = slot.generator.next();
                    if value != 0.0 {
                        sounding = sounding.saturating_add(1);
                    }
                    *output += value * gain;
                }
            } else {
                for (offset, output) in out[first_frame..].iter_mut().enumerate() {
                    let now = position.saturating_add((first_frame + offset) as u64);
                    if let Some(value) = slot_frame_value(slot, now) {
                        if value != 0.0 {
                            sounding = sounding.saturating_add(1);
                        }
                        *output += value * slot.gain;
                    } else if !slot.active {
                        break;
                    }
                }
            }
        }
        if any_active && master != 1.0 {
            for sample in out.iter_mut() {
                *sample *= master;
            }
        }
        self.sounding_slot_frames = self.sounding_slot_frames.saturating_add(sounding);
    }

    /// 分声道渲染（**实时路径**，纪律同 [`Self::render`]）：每槽位的
    pub fn render_stereo(&mut self, position: u64, left: &mut [f32], right: &mut [f32]) {
        left.fill(0.0);
        right.fill(0.0);
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        let block_end = position.saturating_add(frames as u64);
        let master = self.params.master_level;
        let pan_table = self.pan_table;
        let mut sounding: u64 = 0;
        let mut any_active = false;
        for slot in &mut self.slots {
            if !slot.active || slot.start_sample >= block_end {
                continue;
            }
            any_active = true;
            let first_frame = slot.start_sample.saturating_sub(position) as usize;
            if slot.fade_remaining == 0 {
                let gain = slot.gain;
                let (gain_left, gain_right) = pan_table[usize::from(slot.generator.voice())];
                for (l_slot, r_slot) in left[first_frame..frames]
                    .iter_mut()
                    .zip(&mut right[first_frame..frames])
                {
                    if slot.generator.is_finished() {
                        *slot = Slot::IDLE;
                        break;
                    }
                    let value = slot.generator.next();
                    if value != 0.0 {
                        sounding = sounding.saturating_add(1);
                    }
                    let scaled = value * gain;
                    *l_slot += scaled * gain_left;
                    *r_slot += scaled * gain_right;
                }
            } else {
                for (offset, (l_slot, r_slot)) in left[first_frame..frames]
                    .iter_mut()
                    .zip(&mut right[first_frame..frames])
                    .enumerate()
                {
                    let now = position.saturating_add((first_frame + offset) as u64);
                    let voice = usize::from(slot.generator.voice());
                    if let Some(value) = slot_frame_value(slot, now) {
                        if value != 0.0 {
                            sounding = sounding.saturating_add(1);
                        }
                        let (gain_left, gain_right) = pan_table[voice];
                        *l_slot += value * slot.gain * gain_left;
                        *r_slot += value * slot.gain * gain_right;
                    } else if !slot.active {
                        break;
                    }
                }
            }
        }
        if any_active && master != 1.0 {
            for sample in &mut left[..frames] {
                *sample *= master;
            }
            for sample in &mut right[..frames] {
                *sample *= master;
            }
        }
        self.sounding_slot_frames = self.sounding_slot_frames.saturating_add(sounding);
    }

    /// 叠加式单声道渲染（不清空 `out`，供 Hybrid SFZ + Synth 同轨混音用）。
    pub fn render_additive(&mut self, position: u64, out: &mut [f32]) {
        let frames = out.len();
        if frames == 0 {
            return;
        }
        let block_end = position.saturating_add(frames as u64);
        let master = self.params.master_level;
        let mut sounding: u64 = 0;
        for slot in &mut self.slots {
            if !slot.active || slot.start_sample >= block_end {
                continue;
            }
            let first_frame = slot.start_sample.saturating_sub(position) as usize;
            if slot.fade_remaining == 0 {
                let gain = slot.gain * master;
                for output in &mut out[first_frame..] {
                    if slot.generator.is_finished() {
                        *slot = Slot::IDLE;
                        break;
                    }
                    let value = slot.generator.next();
                    if value != 0.0 {
                        sounding = sounding.saturating_add(1);
                    }
                    *output += value * gain;
                }
            } else {
                for (offset, output) in out[first_frame..].iter_mut().enumerate() {
                    let now = position.saturating_add((first_frame + offset) as u64);
                    if let Some(value) = slot_frame_value(slot, now) {
                        if value != 0.0 {
                            sounding = sounding.saturating_add(1);
                        }
                        *output += value * slot.gain * master;
                    } else if !slot.active {
                        break;
                    }
                }
            }
        }
        self.sounding_slot_frames = self.sounding_slot_frames.saturating_add(sounding);
    }

    /// 叠加式立体声渲染（不清空 `left`/`right`，供 Hybrid SFZ + Synth 同轨混音用）。
    pub fn render_stereo_additive(&mut self, position: u64, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        let block_end = position.saturating_add(frames as u64);
        let master = self.params.master_level;
        let pan_table = self.pan_table;
        let mut sounding: u64 = 0;
        for slot in &mut self.slots {
            if !slot.active || slot.start_sample >= block_end {
                continue;
            }
            let first_frame = slot.start_sample.saturating_sub(position) as usize;
            if slot.fade_remaining == 0 {
                let gain = slot.gain * master;
                let (gain_left, gain_right) = pan_table[usize::from(slot.generator.voice())];
                let gain_l = gain * gain_left;
                let gain_r = gain * gain_right;
                for (out_l, out_r) in left[first_frame..frames]
                    .iter_mut()
                    .zip(right[first_frame..frames].iter_mut())
                {
                    if slot.generator.is_finished() {
                        *slot = Slot::IDLE;
                        break;
                    }
                    let value = slot.generator.next();
                    if value != 0.0 {
                        sounding = sounding.saturating_add(1);
                    }
                    *out_l += value * gain_l;
                    *out_r += value * gain_r;
                }
            } else {
                for offset in 0..(frames - first_frame) {
                    let index = first_frame + offset;
                    let now = position.saturating_add(index as u64);
                    let voice_idx = usize::from(slot.generator.voice());
                    if let Some(value) = slot_frame_value(slot, now) {
                        if value != 0.0 {
                            sounding = sounding.saturating_add(1);
                        }
                        let (gain_left, gain_right) = pan_table[voice_idx];
                        let scaled = value * slot.gain * master;
                        left[index] += scaled * gain_left;
                        right[index] += scaled * gain_right;
                    } else if !slot.active {
                        break;
                    }
                }
            }
        }
        self.sounding_slot_frames = self.sounding_slot_frames.saturating_add(sounding);
    }
}

/// 一个槽位在绝对位置 `now` 这一帧的原始样本（未乘槽位增益/总线电平）；
fn slot_frame_value(slot: &mut Slot, now: u64) -> Option<f32> {
    if !slot.active || now < slot.start_sample {
        return None;
    }
    if slot.fade_remaining > 0 {
        slot.fade_remaining -= 1;
        let value = slot.generator.next();
        if slot.fade_remaining == 0 {
            match slot.pending.take() {
                Some(pending) => {
                    let pending = PendingHit {
                        start_sample: pending.start_sample.max(now),
                        ..pending
                    };
                    slot.arm(pending);
                }
                None => {
                    *slot = Slot::IDLE;
                    return None;
                }
            }
        } else {
            return Some(value);
        }
    }
    if slot.generator.is_finished() {
        *slot = Slot::IDLE;
        return None;
    }
    Some(slot.generator.next())
}

impl<const SLOTS: usize> Default for DrumMachine<SLOTS> {
    fn default() -> Self {
        Self::new(48_000)
    }
}
