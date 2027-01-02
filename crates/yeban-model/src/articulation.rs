//! 正式奏法、技法与 MIDI CC 支持矩阵（单一真相源）。
//!
//! 统一收口民族器乐（folk）CC20 四分区技法、键位开关 `12..=17`（C0–F0）以及各内置声部引擎支持的 MIDI CC，
//! 供引擎、MIDI 导入与 MCP 工具共用，消除散落的魔数与静默错值。

/// 民族器乐（folk）标准奏法/技法枚举。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FolkArticulation {
    /// 常规复位（清花舌、轮指、泛音及待触发装饰音）。
    Normal,
    /// 绰音 / 垫指上滑音（内建上垫指）。
    GraceSlideUp,
    /// 注音 / 下滑音（键位开关专属）。
    GraceSlideDown,
    /// 宽绰音 / 宽垫指（键位开关专属）。
    WideGraceSlide,
    /// 打音 / 倚音（键位开关专属，亦随 CC20 区 2 触发）。
    FingerTap,
    /// 句尾回滑 / 哭腔。
    TailTurn,
    /// 乐器专属技法（CC20 区 2：吹管→花舌、弹拨/打击→轮指/滚奏、瑟筝箜篌编钟→泛音 + 打音）。
    InstrumentSpecial,
}

/// 单个 MIDI CC 的语义说明。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiCcSpec {
    /// MIDI 控制器编号（0..=127）。
    pub controller: u8,
    /// 规范英文标识。
    pub id: &'static str,
    /// 中文标签。
    pub zh_label: &'static str,
    /// 语义说明。
    pub description: &'static str,
}

/// 民族器乐（folk）引擎支持的全部 MIDI CC（不含映射到轨道推子/声像的 CC7/CC10）。
pub const FOLK_SUPPORTED_MIDI_CCS: &[u8] = &[1, 2, 5, 11, 20, 64, 68, 74];

/// 模态打击/弹拨（modal）引擎支持的全部 MIDI CC。
pub const MODAL_SUPPORTED_MIDI_CCS: &[u8] = &[11, 64];

/// 内置复音合成器（PolySynth）支持的全部 MIDI CC。
pub const POLYSYNTH_SUPPORTED_MIDI_CCS: &[u8] = &[1, 11, 64, 71, 74];

/// 直接映射为轨道音量/声像泳道的标准 MIDI CC。
pub const TRACK_MAPPED_MIDI_CCS: &[u8] = &[7, 10];

/// 引擎与调度层可消费的全部已知 MIDI CC（供 SMF 导入判定使用）。
pub const ALL_KNOWN_ENGINE_MIDI_CCS: &[u8] = &[1, 2, 5, 7, 10, 11, 20, 64, 68, 71, 74];

/// 民族器乐 CC20 技法分区的控制器编号。
pub const FOLK_ARTICULATION_CC: u8 = 20;

/// 民族器乐键位开关（Keyswitch）MIDI 音高闭区间（C0..=F0）。
pub const FOLK_KEYSWITCH_RANGE: std::ops::RangeInclusive<u8> = 12..=17;

/// 引擎已知 MIDI CC 目录（单一真相源）。
pub const MIDI_CC_CATALOG: &[MidiCcSpec] = &[
    MidiCcSpec {
        controller: 1,
        id: "modulation",
        zh_label: "揉弦 / 调制轮",
        description: "Vibrato / modulation depth (folk, polysynth, SFZ)",
    },
    MidiCcSpec {
        controller: 2,
        id: "breath",
        zh_label: "气力 / 吹奏力度",
        description: "Breath / bow pressure expression (folk, SFZ)",
    },
    MidiCcSpec {
        controller: 5,
        id: "portamento_time",
        zh_label: "滑音时长",
        description: "Legato portamento glide time (folk, SFZ)",
    },
    MidiCcSpec {
        controller: 7,
        id: "volume",
        zh_label: "轨道音量",
        description: "Mapped to TrackVolume automation lane",
    },
    MidiCcSpec {
        controller: 10,
        id: "pan",
        zh_label: "轨道声像",
        description: "Mapped to TrackPan automation lane",
    },
    MidiCcSpec {
        controller: 11,
        id: "expression",
        zh_label: "表情动态",
        description: "Continuous dynamics / expression (folk, modal, polysynth, SFZ)",
    },
    MidiCcSpec {
        controller: 20,
        id: "folk_articulation",
        zh_label: "民族器乐技法分区",
        description: "Folk 4-zone articulation switch: 0–31 normal, 32–63 grace_slide_up, 64–95 instrument_special, 96–127 tail_turn",
    },
    MidiCcSpec {
        controller: 64,
        id: "sustain_pedal",
        zh_label: "延音踏板",
        description: "Sustain pedal (scheduler + folk, modal, polysynth, SFZ)",
    },
    MidiCcSpec {
        controller: 68,
        id: "legato",
        zh_label: "连奏开关",
        description: "Legato / portamento trigger (folk, SFZ)",
    },
    MidiCcSpec {
        controller: 71,
        id: "resonance",
        zh_label: "滤波器共振",
        description: "Filter resonance / Q (polysynth, SFZ)",
    },
    MidiCcSpec {
        controller: 74,
        id: "brightness",
        zh_label: "音色亮度 / 截止频率",
        description: "Timbral brightness / filter cutoff (folk, polysynth, SFZ)",
    },
];

impl FolkArticulation {
    /// 全部标准民族器乐技法列表（顺序固定）。
    pub const ALL: &'static [Self] = &[
        Self::Normal,
        Self::GraceSlideUp,
        Self::GraceSlideDown,
        Self::WideGraceSlide,
        Self::FingerTap,
        Self::TailTurn,
        Self::InstrumentSpecial,
    ];

    /// 规范英文 ID（snake_case）。
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::GraceSlideUp => "grace_slide_up",
            Self::GraceSlideDown => "grace_slide_down",
            Self::WideGraceSlide => "wide_grace_slide",
            Self::FingerTap => "finger_tap",
            Self::TailTurn => "tail_turn",
            Self::InstrumentSpecial => "instrument_special",
        }
    }

    /// 中文名称。
    #[must_use]
    pub const fn zh_label(self) -> &'static str {
        match self {
            Self::Normal => "常规复位",
            Self::GraceSlideUp => "绰音 / 垫指上滑音",
            Self::GraceSlideDown => "注音 / 下滑音",
            Self::WideGraceSlide => "宽绰音 / 宽垫指",
            Self::FingerTap => "打音 / 倚音",
            Self::TailTurn => "句尾回滑 / 哭腔",
            Self::InstrumentSpecial => "乐器专属技法（花舌 / 轮指 / 泛音）",
        }
    }

    /// 对应的键位开关 MIDI 音高（`12..=17`，C0–F0）；仅 CC20 可触发的返回 `None`。
    #[must_use]
    pub const fn keyswitch_midi(self) -> Option<u8> {
        match self {
            Self::Normal => Some(12),
            Self::GraceSlideUp => Some(13),
            Self::GraceSlideDown => Some(14),
            Self::WideGraceSlide => Some(15),
            Self::FingerTap => Some(16),
            Self::TailTurn => Some(17),
            Self::InstrumentSpecial => None,
        }
    }

    /// 对应的 CC20 数值区间 `(min, max, canonical_value)`；仅键位开关可触发的返回 `None`。
    #[must_use]
    pub const fn cc20_zone(self) -> Option<(u8, u8, u8)> {
        match self {
            Self::Normal => Some((0, 31, 0)),
            Self::GraceSlideUp => Some((32, 63, 48)),
            Self::InstrumentSpecial => Some((64, 95, 80)),
            Self::TailTurn => Some((96, 127, 112)),
            Self::GraceSlideDown | Self::WideGraceSlide | Self::FingerTap => None,
        }
    }

    /// 按 CC20 原始值（`0..=127`）反查所属技法分区。
    #[must_use]
    pub const fn from_cc20(value: u8) -> Self {
        let clamped = if value > 127 { 127 } else { value };
        match clamped / 32 {
            0 => Self::Normal,
            1 => Self::GraceSlideUp,
            2 => Self::InstrumentSpecial,
            _ => Self::TailTurn,
        }
    }

    /// 按键位开关 MIDI 音高（`12..=17`）反查技法。
    #[must_use]
    pub const fn from_keyswitch(pitch: u8) -> Option<Self> {
        match pitch {
            12 => Some(Self::Normal),
            13 => Some(Self::GraceSlideUp),
            14 => Some(Self::GraceSlideDown),
            15 => Some(Self::WideGraceSlide),
            16 => Some(Self::FingerTap),
            17 => Some(Self::TailTurn),
            _ => None,
        }
    }

    /// 按规范 ID 或常见中英文别名解析技法名（大小写不敏感，`-`/空格归一化为 `_`）。
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let norm: String = trimmed
            .chars()
            .map(|c| match c {
                '-' | ' ' => '_',
                other => other.to_ascii_lowercase(),
            })
            .collect();
        match norm.as_str() {
            "normal" | "reset" | "default" | "clear" | "普通" | "常规" | "常规复位" | "复位" => {
                Some(Self::Normal)
            }
            "grace_slide_up" | "grace_up" | "grace_slide" | "chuo" | "chuoyin" | "绰音"
            | "垫指" | "垫指滑音" | "上滑音" => Some(Self::GraceSlideUp),
            "grace_slide_down" | "grace_down" | "zhu" | "zhuyin" | "注音" | "下滑音" => {
                Some(Self::GraceSlideDown)
            }
            "wide_grace_slide" | "wide_grace" | "wide_chuo" | "宽绰音" | "宽垫指" | "大滑音" => {
                Some(Self::WideGraceSlide)
            }
            "finger_tap" | "tap" | "dayin" | "打音" | "倚音" => Some(Self::FingerTap),
            "tail_turn" | "turn" | "huihua" | "kuqiang" | "回滑" | "句尾回滑" | "哭腔" => {
                Some(Self::TailTurn)
            }
            "instrument_special" | "special" | "flutter" | "lunzhi" | "harmonic" | "花舌"
            | "轮指" | "滚奏" | "泛音" | "专属技法" => Some(Self::InstrumentSpecial),
            _ => None,
        }
    }
}

/// 按控制器号查找目录元数据。
#[must_use]
pub fn midi_cc_spec(controller: u8) -> Option<&'static MidiCcSpec> {
    MIDI_CC_CATALOG
        .iter()
        .find(|spec| spec.controller == controller)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cc20_zones_cover_0_to_127_cleanly() {
        assert_eq!(FolkArticulation::from_cc20(0), FolkArticulation::Normal);
        assert_eq!(FolkArticulation::from_cc20(31), FolkArticulation::Normal);
        assert_eq!(
            FolkArticulation::from_cc20(32),
            FolkArticulation::GraceSlideUp
        );
        assert_eq!(
            FolkArticulation::from_cc20(63),
            FolkArticulation::GraceSlideUp
        );
        assert_eq!(
            FolkArticulation::from_cc20(64),
            FolkArticulation::InstrumentSpecial
        );
        assert_eq!(
            FolkArticulation::from_cc20(95),
            FolkArticulation::InstrumentSpecial
        );
        assert_eq!(FolkArticulation::from_cc20(96), FolkArticulation::TailTurn);
        assert_eq!(FolkArticulation::from_cc20(127), FolkArticulation::TailTurn);
    }

    #[test]
    fn keyswitches_and_aliases_roundtrip() {
        for art in FolkArticulation::ALL {
            assert_eq!(FolkArticulation::parse(art.id()), Some(*art));
            if let Some(ks) = art.keyswitch_midi() {
                assert!(FOLK_KEYSWITCH_RANGE.contains(&ks));
                assert_eq!(FolkArticulation::from_keyswitch(ks), Some(*art));
            }
            if let Some((lo, hi, canon)) = art.cc20_zone() {
                assert!((lo..=hi).contains(&canon));
                assert_eq!(FolkArticulation::from_cc20(canon), *art);
            }
        }
        assert_eq!(
            FolkArticulation::parse("绰音"),
            Some(FolkArticulation::GraceSlideUp)
        );
        assert_eq!(
            FolkArticulation::parse("花舌"),
            Some(FolkArticulation::InstrumentSpecial)
        );
        assert_eq!(FolkArticulation::parse("unknown_art"), None);
    }
}
