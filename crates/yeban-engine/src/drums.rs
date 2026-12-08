//! **每轨鼓机音源**的引擎侧接线：把 `TrackV3.devices` 里的一台

use yeban_model::drums::{
    EXTRA_NOTE_SLOTS, NOTE_SLOTS, apply_kit_knob, extra_note_slot, note_from_f32, note_slot,
};
use yeban_model::{DeviceDefinition, DeviceKind};

pub use yeban_dsp::drums::{
    ANATOMY_KICK_PRESETS, AnatomyKickCategory, AnatomyKickParams, AnatomyKickPreset, ClapParams,
    CowbellParams, CrashParams, DRUM_SLOTS, DrumHit, DrumKitParams, DrumMachine, DrumVoice,
    HiHatParams, KickParams, KickStyle, RideParams, RimParams, ShakerParams, SnareParams,
    TomParams,
};

pub use yeban_model::drums::{
    consumes_drum_param, incomplete_drum_note_map, unknown_kit_param_names,
};

/// 一台鼓机的**键位映射**：五个必备鼓件 + 八个可选鼓件各自的 MIDI
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrumNoteMap {
    /// 底鼓的音高。
    kick: u8,
    /// 军鼓的音高。
    snare: u8,
    /// 闭镲的音高。
    closed_hat: u8,
    /// 开镲的音高。
    open_hat: u8,
    /// 拍手的音高。
    clap: u8,
    /// 可选九件的音高（下标 = [`yeban_model::drums::extra_note_slot`] 的槽位序；
    extra: [Option<u8>; EXTRA_NOTE_SLOTS],
}

impl DrumNoteMap {
    /// 逐件给出音高（构造期；值域 `0..=127` 由 [`DrumsParams::from_devices`] 保证）。
    #[must_use]
    pub const fn new(kick: u8, snare: u8, closed_hat: u8, open_hat: u8, clap: u8) -> Self {
        Self {
            kick,
            snare,
            closed_hat,
            open_hat,
            clap,
            extra: [None; EXTRA_NOTE_SLOTS],
        }
    }

    /// 给一件**可选**鼓件设键位（构造期链式调用）。核心五件走
    #[must_use]
    pub const fn with_extra(mut self, voice: DrumVoice, note: u8) -> Self {
        match voice {
            DrumVoice::Rimshot => self.extra[0] = Some(note),
            DrumVoice::TomLow => self.extra[1] = Some(note),
            DrumVoice::TomMid => self.extra[2] = Some(note),
            DrumVoice::TomHigh => self.extra[3] = Some(note),
            DrumVoice::Crash => self.extra[4] = Some(note),
            DrumVoice::Ride => self.extra[5] = Some(note),
            DrumVoice::Cowbell => self.extra[6] = Some(note),
            DrumVoice::Shaker => self.extra[7] = Some(note),
            DrumVoice::Bass808 => self.extra[8] = Some(note),
            _ => {}
        }
        self
    }

    /// 该音高触发哪个鼓件（`None` = 本映射里没有它 ⇒ 不触发）。
    #[must_use]
    pub const fn voice_for(&self, pitch: u8) -> Option<DrumVoice> {
        if pitch == self.kick {
            Some(DrumVoice::Kick)
        } else if pitch == self.snare {
            Some(DrumVoice::Snare)
        } else if pitch == self.closed_hat {
            Some(DrumVoice::ClosedHat)
        } else if pitch == self.open_hat {
            Some(DrumVoice::OpenHat)
        } else if pitch == self.clap {
            Some(DrumVoice::Clap)
        } else {
            let mut index = 0;
            while index < EXTRA_NOTE_SLOTS {
                if let Some(note) = self.extra[index]
                    && note == pitch
                {
                    return Some(EXTRA_VOICES[index]);
                }
                index += 1;
            }
            None
        }
    }

    /// 该鼓件的音高（[`Self::voice_for`] 的逆，碰撞时可能不成立 —— 见模块文档 §4.2）。
    #[must_use]
    pub const fn note_for(&self, voice: DrumVoice) -> u8 {
        match voice {
            DrumVoice::Kick => self.kick,
            DrumVoice::Snare => self.snare,
            DrumVoice::ClosedHat => self.closed_hat,
            DrumVoice::OpenHat => self.open_hat,
            DrumVoice::Clap => self.clap,
            _ => match self.extra_note_for(voice) {
                Some(note) => note,
                None => 0,
            },
        }
    }

    /// 可选九件的键位（`None` = 没写；核心五件恒 `Some`）。
    #[must_use]
    pub const fn extra_note_for(&self, voice: DrumVoice) -> Option<u8> {
        match voice {
            DrumVoice::Kick => Some(self.kick),
            DrumVoice::Snare => Some(self.snare),
            DrumVoice::ClosedHat => Some(self.closed_hat),
            DrumVoice::OpenHat => Some(self.open_hat),
            DrumVoice::Clap => Some(self.clap),
            DrumVoice::Rimshot => self.extra[0],
            DrumVoice::TomLow => self.extra[1],
            DrumVoice::TomMid => self.extra[2],
            DrumVoice::TomHigh => self.extra[3],
            DrumVoice::Crash => self.extra[4],
            DrumVoice::Ride => self.extra[5],
            DrumVoice::Cowbell => self.extra[6],
            DrumVoice::Shaker => self.extra[7],
            DrumVoice::Bass808 => self.extra[8],
        }
    }

    /// 五个音高，顺序 = [`DrumVoice::ALL`]（诊断与判据用）。
    #[must_use]
    pub const fn as_array(&self) -> [u8; 5] {
        [
            self.kick,
            self.snare,
            self.closed_hat,
            self.open_hat,
            self.clap,
        ]
    }

    /// 底鼓音高。
    #[must_use]
    pub const fn kick(&self) -> u8 {
        self.kick
    }

    /// 军鼓音高。
    #[must_use]
    pub const fn snare(&self) -> u8 {
        self.snare
    }

    /// 闭镲音高。
    #[must_use]
    pub const fn closed_hat(&self) -> u8 {
        self.closed_hat
    }

    /// 开镲音高。
    #[must_use]
    pub const fn open_hat(&self) -> u8 {
        self.open_hat
    }

    /// 拍手音高。
    #[must_use]
    pub const fn clap(&self) -> u8 {
        self.clap
    }
}

/// 一台轨的**鼓机投影**：音色参数 + 键位映射（**引擎侧临时形状**，见模块文档 §7）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrumsParams {
    /// 音色参数（4 套配方 + 总线电平）。
    kit: DrumKitParams,
    /// 键位映射。
    notes: DrumNoteMap,
}

impl DrumsParams {
    /// 组装（判据与离线渲染器用；生产路径走 [`Self::from_devices`]）。
    #[must_use]
    pub fn new(kit: DrumKitParams, notes: DrumNoteMap) -> Self {
        Self {
            kit: kit.sanitised(),
            notes,
        }
    }

    /// 从模型层的设备链投影（**构造期**；规则见模块文档 §3）。
    #[must_use]
    pub fn from_devices(devices: &[DeviceDefinition]) -> Option<Self> {
        for device in devices {
            if device.bypassed || device.kind != DeviceKind::InternalInstrument {
                continue;
            }
            if let Some(params) = Self::from_device(device) {
                return Some(params);
            }
        }
        None
    }

    /// 单台设备 → 鼓机投影（`None` = 映射不完整或一件已识别的名字都没有）。
    fn from_device(device: &DeviceDefinition) -> Option<Self> {
        let mut kit = DrumKitParams::DEFAULT;
        let mut notes: [Option<u8>; NOTE_SLOTS] = [None; NOTE_SLOTS];
        let mut extra: [Option<u8>; EXTRA_NOTE_SLOTS] = [None; EXTRA_NOTE_SLOTS];
        let mut extra_broken = false;
        for param in &device.params {
            let name = param.name.to_ascii_lowercase();
            let value = param.value;
            if let Some(index) = note_slot(&name) {
                notes[index] = note_from_f32(value);
                continue;
            }
            if let Some(index) = extra_note_slot(&name) {
                match note_from_f32(value) {
                    Some(note) => extra[index] = Some(note),
                    None => extra_broken = true,
                }
                continue;
            }
            apply_kit_knob(&mut kit, &name, value);
        }
        if extra_broken {
            return None;
        }
        let mut notes = DrumNoteMap::new(notes[0]?, notes[1]?, notes[2]?, notes[3]?, notes[4]?);
        for (index, note) in extra.iter().enumerate() {
            if let Some(note) = note {
                notes = notes.with_extra(EXTRA_VOICES[index], *note);
            }
        }
        Some(Self {
            kit: kit.sanitised(),
            notes,
        })
    }

    /// 音色参数。
    #[must_use]
    pub const fn kit(&self) -> DrumKitParams {
        self.kit
    }

    /// 键位映射。
    #[must_use]
    pub const fn notes(&self) -> DrumNoteMap {
        self.notes
    }
}

/// 可选槽位 → 鼓件（下标与 [`yeban_model::drums::DRUM_EXTRA_NOTE_NAMES`] 同序）。
const EXTRA_VOICES: [DrumVoice; EXTRA_NOTE_SLOTS] = [
    DrumVoice::Rimshot,
    DrumVoice::TomLow,
    DrumVoice::TomMid,
    DrumVoice::TomHigh,
    DrumVoice::Crash,
    DrumVoice::Ride,
    DrumVoice::Cowbell,
    DrumVoice::Shaker,
    DrumVoice::Bass808,
];
