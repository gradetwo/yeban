//! Minimal MIDI learn binding surface (T-FIX-2012511, gap MIO-G04).

use serde::{Deserialize, Serialize};

use crate::cli::Language;
use yeban_midi::import::{cc7_to_decibels, cc10_to_pan};

/// Maximum bindings kept in one settings file (dedupe + cap, same
pub const MAX_BINDINGS: usize = 64;

/// A learnable parameter kind. Resolved to the selected track at drive time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LearnTarget {
    /// Volume of the currently selected track.
    SelectedTrackVolume,
    /// Pan of the currently selected track.
    SelectedTrackPan,
}

impl LearnTarget {
    /// Slint-side index: 0 = volume, 1 = pan. `-1` means "not armed".
    #[must_use]
    pub fn index(self) -> i32 {
        match self {
            Self::SelectedTrackVolume => 0,
            Self::SelectedTrackPan => 1,
        }
    }

    /// Inverse of [`Self::index`]; anything else is not a target.
    #[must_use]
    pub fn from_index(index: i32) -> Option<Self> {
        match index {
            0 => Some(Self::SelectedTrackVolume),
            1 => Some(Self::SelectedTrackPan),
            _ => None,
        }
    }

    /// Display label for the settings dialog and binding list (Chinese source
    /// language; ⛔ 不是第二份真相 —— 九语取值见 [`Self::label_in`]）。
    #[must_use]
    pub fn label(self) -> &'static str {
        self.label_in(Language::ZhCn)
    }

    /// 九语短名（顺序 = [`Language::ALL`]）：绑定列表与冲突提示都走这里。
    #[must_use]
    pub fn label_in(self, lang: Language) -> &'static str {
        match self {
            Self::SelectedTrackVolume => lang.pick(VOLUME_IN),
            Self::SelectedTrackPan => lang.pick(PAN_IN),
        }
    }
}

/// 「选中轨音量」九语表（顺序 = [`Language::ALL`]）。
const VOLUME_IN: [&str; 9] = [
    "选中轨音量",
    "Selected track volume",
    "Volume de la piste sélectionnée",
    "Volumen de la pista seleccionada",
    "Volume da faixa selecionada",
    "選択中トラックの音量",
    "선택한 트랙 볼륨",
    "Громкость выбранной дорожки",
    "Lautstärke der ausgewählten Spur",
];

/// 「选中轨声相」九语表（顺序 = [`Language::ALL`]）。
const PAN_IN: [&str; 9] = [
    "选中轨声相",
    "Selected track pan",
    "Panoramique de la piste sélectionnée",
    "Panorama de la pista seleccionada",
    "Panorama da faixa selecionada",
    "選択中トラックのパン",
    "선택한 트랙 팬",
    "Панорама выбранной дорожки",
    "Panorama der ausgewählten Spur",
];

/// One binding: controller number → target kind. Channel-agnostic, matching
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiLearnBinding {
    /// CC controller number (0..=127).
    pub controller: u8,
    /// What the controller drives.
    pub target: LearnTarget,
}

/// Outcome of [`MidiLearnTable::bind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindOutcome {
    /// A new binding was stored.
    Bound,
    /// The same controller is already bound to the same target (no-op).
    AlreadyBound,
    /// The controller is already bound to a *different* target.
    Conflict {
        /// The target the controller is already bound to.
        existing: LearnTarget,
    },
    /// The table is full; nothing was stored.
    TableFull,
}

/// The binding table: one binding per controller number.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MidiLearnTable {
    bindings: Vec<MidiLearnBinding>,
}

impl MidiLearnTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a table from stored bindings (dedupe + cap re-applied, so a
    #[must_use]
    pub fn from_bindings(bindings: Vec<MidiLearnBinding>) -> Self {
        let mut table = Self::new();
        for binding in bindings {
            let _ = table.bind(binding.controller, binding.target);
        }
        table
    }

    /// The stored bindings, in binding order.
    #[must_use]
    pub fn bindings(&self) -> &[MidiLearnBinding] {
        &self.bindings
    }

    /// True when no controller is bound.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    /// What a controller drives, if it is bound.
    #[must_use]
    pub fn lookup(&self, controller: u8) -> Option<LearnTarget> {
        self.bindings
            .iter()
            .find(|binding| binding.controller == controller)
            .map(|binding| binding.target)
    }

    /// Bind a controller to a target. A controller bound to a *different*
    pub fn bind(&mut self, controller: u8, target: LearnTarget) -> BindOutcome {
        if let Some(existing) = self.lookup(controller) {
            return if existing == target {
                BindOutcome::AlreadyBound
            } else {
                BindOutcome::Conflict { existing }
            };
        }
        if self.bindings.len() >= MAX_BINDINGS {
            return BindOutcome::TableFull;
        }
        self.bindings.push(MidiLearnBinding { controller, target });
        BindOutcome::Bound
    }

    /// Remove a controller's binding. Returns true when one was stored.
    pub fn remove(&mut self, controller: u8) -> bool {
        let before = self.bindings.len();
        self.bindings
            .retain(|binding| binding.controller != controller);
        self.bindings.len() != before
    }

    /// Display strings for the settings dialog binding list, e.g.
    /// `CC 20 → Selected track volume`.
    #[must_use]
    pub fn display_strings_in(&self, lang: Language) -> Vec<String> {
        self.bindings
            .iter()
            .map(|binding| {
                format!(
                    "CC {} → {}",
                    binding.controller,
                    binding.target.label_in(lang)
                )
            })
            .collect()
    }
}

/// Map a raw CC value (0..=127) to the parameter value for a target,
#[must_use]
pub fn cc_value_to_param(value: u8, target: LearnTarget) -> f32 {
    match target {
        LearnTarget::SelectedTrackVolume => cc7_to_decibels(value),
        LearnTarget::SelectedTrackPan => cc10_to_pan(value),
    }
}

/// Parse the `midi_learn_bindings` key from a settings JSON value.
#[must_use]
pub fn parse_bindings(root: &serde_json::Value) -> Vec<MidiLearnBinding> {
    let items = some_or_return!(
        root.get("midi_learn_bindings")
            .and_then(serde_json::Value::as_array),
        Vec::new()
    );
    let mut bindings: Vec<MidiLearnBinding> = Vec::new();
    for item in items {
        let controller = some_or_continue!(
            item.get("controller")
                .and_then(serde_json::Value::as_u64)
                .and_then(|value| u8::try_from(value).ok())
                .filter(|value| *value <= 127)
        );
        let target = some_or_continue!(
            item.get("target")
                .and_then(serde_json::Value::as_str)
                .and_then(parse_target)
        );
        if bindings
            .iter()
            .any(|binding| binding.controller == controller)
        {
            continue;
        }
        bindings.push(MidiLearnBinding { controller, target });
        if bindings.len() >= MAX_BINDINGS {
            break;
        }
    }
    bindings
}

/// The inverse of [`parse_bindings`]: serialize bindings for `settings.json`.
#[must_use]
pub fn bindings_to_json(bindings: &[MidiLearnBinding]) -> serde_json::Value {
    serde_json::Value::Array(
        bindings
            .iter()
            .map(|binding| {
                serde_json::json!({
                    "controller": binding.controller,
                    "target": binding.target,
                })
            })
            .collect(),
    )
}

fn parse_target(name: &str) -> Option<LearnTarget> {
    match name {
        "selected-track-volume" => Some(LearnTarget::SelectedTrackVolume),
        "selected-track-pan" => Some(LearnTarget::SelectedTrackPan),
        _ => None,
    }
}

/// 任意自动化目标的 MIDI Learn 硬件映射（支持通道过滤与物理值域线性映射）。
#[derive(Debug, Clone, PartialEq)]
pub struct AutomationLearnBinding {
    /// MIDI 通道（`0..=15`；`None` 表示全通道响应）。
    pub channel: Option<u8>,
    /// MIDI CC 控制器编号（`0..=127`）。
    pub controller: u8,
    /// 映射到的工程自动化目标（音轨/效果器参数/宏旋钮等）。
    pub target: yeban_model::AutomationTarget,
    /// `value = 0` 时对应的物理参数下限。
    pub min_value: f32,
    /// `value = 127` 时对应的物理参数上限。
    pub max_value: f32,
}

impl AutomationLearnBinding {
    /// 将 7-bit CC 数值线性映射到 `[min_value, max_value]`。
    #[must_use]
    pub fn map_value(&self, cc_value: u8) -> f32 {
        let t = f32::from(cc_value & 0x7F) / 127.0;
        self.min_value + (self.max_value - self.min_value) * t
    }
}

/// 统一自动化 MIDI Learn 映射表：武装学习捕获下一条 CC，并将实时 CC 路由到 `AutomationTarget`。
#[derive(Debug, Clone, Default)]
pub struct AutomationLearnTable {
    armed: Option<(yeban_model::AutomationTarget, f32, f32)>,
    bindings: Vec<AutomationLearnBinding>,
}

impl AutomationLearnTable {
    /// 构造空的自动化 MIDI Learn 表。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            armed: None,
            bindings: Vec::new(),
        }
    }

    /// 武装学习模式：等待下一条进来的 MIDI CC 消息并绑定到 `target`。
    pub fn arm(&mut self, target: yeban_model::AutomationTarget, min_value: f32, max_value: f32) {
        self.armed = Some((target, min_value, max_value));
    }

    /// 取消学习武装。
    pub fn disarm(&mut self) {
        self.armed = None;
    }

    /// 当前是否处于学习武装态。
    #[must_use]
    pub const fn is_armed(&self) -> bool {
        self.armed.is_some()
    }

    /// 查看当前全部自动化映射。
    #[must_use]
    pub fn bindings(&self) -> &[AutomationLearnBinding] {
        &self.bindings
    }

    /// 喂入一条原始 `MidiEvent`：武装态下完成绑定，否则解析匹配的 `(target, value)`。
    pub fn handle_event(
        &mut self,
        event: yeban_midi_io::MidiEvent,
    ) -> Option<(yeban_model::AutomationTarget, f32)> {
        if (event.status & 0xF0) != 0xB0 {
            return None;
        }
        let channel = event.status & 0x0F;
        let controller = event.data1 & 0x7F;
        let cc_value = event.data2 & 0x7F;

        if let Some((target, min_value, max_value)) = self.armed.take() {
            self.bindings.retain(|b| {
                !(b.controller == controller && (b.channel.is_none() || b.channel == Some(channel)))
            });
            let binding = AutomationLearnBinding {
                channel: Some(channel),
                controller,
                target,
                min_value,
                max_value,
            };
            let mapped = binding.map_value(cc_value);
            self.bindings.push(binding);
            return Some((target, mapped));
        }

        self.bindings
            .iter()
            .find(|b| b.controller == controller && b.channel.is_none_or(|ch| ch == channel))
            .map(|b| (b.target, b.map_value(cc_value)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `label_in` 九语齐备且中文之外的八语都出本语词（无中文残留）。
    #[test]
    fn label_in_covers_all_languages() {
        for target in [
            LearnTarget::SelectedTrackVolume,
            LearnTarget::SelectedTrackPan,
        ] {
            let zh = target.label_in(Language::ZhCn);
            assert_eq!(zh, target.label(), "中文项必须等于 label()");
            for lang in Language::ALL {
                let label = target.label_in(lang);
                assert!(!label.trim().is_empty(), "{lang:?} 空表项");
                if lang != Language::ZhCn {
                    assert!(
                        !label.contains('选') && !label.contains('轨'),
                        "{lang:?} 仍含中文：{label}"
                    );
                }
            }
        }
        assert_eq!(
            LearnTarget::SelectedTrackVolume.label_in(Language::EnUs),
            "Selected track volume"
        );
        assert_eq!(
            LearnTarget::SelectedTrackPan.label_in(Language::DeDe),
            "Panorama der ausgewählten Spur"
        );
    }

    /// 绑定列表按语言取词：en 列表不含中文，zh 不变。
    #[test]
    fn display_strings_follow_language() {
        let mut table = MidiLearnTable::new();
        assert_eq!(
            table.bind(20, LearnTarget::SelectedTrackVolume),
            BindOutcome::Bound
        );
        assert_eq!(
            table.display_strings_in(Language::ZhCn),
            vec!["CC 20 → 选中轨音量".to_string()]
        );
        let en = table.display_strings_in(Language::EnUs);
        assert_eq!(en, vec!["CC 20 → Selected track volume".to_string()]);
        assert!(!en[0].contains('选'));
    }

    /// 绑定语义不动：0/1 之外不是目标，重复绑定/冲突/满表判定保持。
    #[test]
    fn binding_semantics_unchanged() {
        assert_eq!(
            LearnTarget::from_index(0),
            Some(LearnTarget::SelectedTrackVolume)
        );
        assert_eq!(
            LearnTarget::from_index(1),
            Some(LearnTarget::SelectedTrackPan)
        );
        assert_eq!(LearnTarget::from_index(2), None);
        assert_eq!(LearnTarget::from_index(-1), None);

        let mut table = MidiLearnTable::new();
        assert_eq!(
            table.bind(7, LearnTarget::SelectedTrackVolume),
            BindOutcome::Bound
        );
        assert_eq!(
            table.bind(7, LearnTarget::SelectedTrackVolume),
            BindOutcome::AlreadyBound
        );
        assert_eq!(
            table.bind(7, LearnTarget::SelectedTrackPan),
            BindOutcome::Conflict {
                existing: LearnTarget::SelectedTrackVolume
            }
        );
        for controller in 0..=127u8 {
            let _ = table.bind(controller, LearnTarget::SelectedTrackPan);
        }
        assert_eq!(table.bindings().len(), MAX_BINDINGS, "满表后不再增长");
        // 已在表内的控制器仍按冲突/重复判定，不受满表影响。
        assert_eq!(
            table.bind(7, LearnTarget::SelectedTrackVolume),
            BindOutcome::AlreadyBound
        );
        assert_eq!(
            table.bind(8, LearnTarget::SelectedTrackVolume),
            BindOutcome::Conflict {
                existing: LearnTarget::SelectedTrackPan
            }
        );
        // 表外的控制器在满表时只回 TableFull，不静默吞掉。
        assert_eq!(
            table.bind(200u8 % 128, LearnTarget::SelectedTrackVolume),
            BindOutcome::TableFull
        );
    }
}
