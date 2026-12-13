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

/// Outcome of [`parse_bindings`]: the bindings that loaded, plus one
/// descriptor per dropped entry (deduplicated, in file order) so the
/// caller can report them loudly instead of silently discarding them
/// (T-FIX-2017778, audit 620 F-07).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedBindings {
    /// Bindings that loaded, in file order (dedupe + cap applied).
    pub bindings: Vec<MidiLearnBinding>,
    /// Raw descriptors of dropped entries, e.g. `controller=200`,
    /// `target="foo"`, `controller=20 (duplicate)`, `over the 64 cap: 3`.
    pub dropped: Vec<String>,
}

impl ParsedBindings {
    fn drop_entry(&mut self, descriptor: String) {
        if !self.dropped.contains(&descriptor) {
            self.dropped.push(descriptor);
        }
    }
}

/// Parse the `midi_learn_bindings` key from a settings JSON value.
/// A missing or `null` key means no bindings were stored (silent);
/// every entry that cannot load is named in
/// [`ParsedBindings::dropped`] instead of vanishing silently.
#[must_use]
pub fn parse_bindings(root: &serde_json::Value) -> ParsedBindings {
    let mut parsed = ParsedBindings::default();
    let Some(raw) = root.get("midi_learn_bindings") else {
        return parsed;
    };
    if raw.is_null() {
        return parsed;
    }
    let Some(items) = raw.as_array() else {
        parsed.drop_entry(format!("midi_learn_bindings={raw}"));
        return parsed;
    };
    let mut over_cap = 0usize;
    for item in items {
        let controller = item
            .get("controller")
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u8::try_from(value).ok())
            .filter(|value| *value <= 127);
        let Some(controller) = controller else {
            let raw = item
                .get("controller")
                .map_or_else(|| "missing".to_owned(), ToString::to_string);
            parsed.drop_entry(format!("controller={raw}"));
            continue;
        };
        let target = item
            .get("target")
            .and_then(serde_json::Value::as_str)
            .and_then(parse_target);
        let Some(target) = target else {
            let raw = item
                .get("target")
                .map_or_else(|| "missing".to_owned(), ToString::to_string);
            parsed.drop_entry(format!("target={raw}"));
            continue;
        };
        if parsed
            .bindings
            .iter()
            .any(|binding| binding.controller == controller)
        {
            parsed.drop_entry(format!("controller={controller} (duplicate)"));
            continue;
        }
        if parsed.bindings.len() >= MAX_BINDINGS {
            over_cap += 1;
            continue;
        }
        parsed
            .bindings
            .push(MidiLearnBinding { controller, target });
    }
    if over_cap > 0 {
        parsed.drop_entry(format!("over the {MAX_BINDINGS} cap: {over_cap}"));
    }
    parsed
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

    /// T-FIX-2017778（审计620 F-07）：无效绑定不得静默丢弃——每类丢弃
    /// （controller 越界/非数、target 无效、重复、超 64 上限、整键非数组）
    /// 都要在报告里具名且去重；合法项照常装载，缺键/null 静默为空。
    #[test]
    fn parse_bindings_reports_every_dropped_entry() {
        let root = serde_json::json!({
            "midi_learn_bindings": [
                {"controller": 20, "target": "selected-track-volume"},
                {"controller": 200, "target": "selected-track-volume"},
                {"controller": 200, "target": "selected-track-pan"},
                {"controller": -1, "target": "selected-track-pan"},
                {"controller": "21", "target": "selected-track-pan"},
                {"target": "selected-track-pan"},
                {"controller": 22, "target": "no-such-target"},
                {"controller": 23},
                {"controller": 20, "target": "selected-track-pan"},
                {"controller": 24, "target": "selected-track-pan"}
            ]
        });
        let parsed = parse_bindings(&root);
        assert_eq!(
            parsed.bindings,
            vec![
                MidiLearnBinding {
                    controller: 20,
                    target: LearnTarget::SelectedTrackVolume
                },
                MidiLearnBinding {
                    controller: 24,
                    target: LearnTarget::SelectedTrackPan
                },
            ],
            "合法项行为不变"
        );
        assert_eq!(
            parsed.dropped,
            vec![
                "controller=200".to_owned(),
                "controller=-1".to_owned(),
                "controller=\"21\"".to_owned(),
                "controller=missing".to_owned(),
                "target=\"no-such-target\"".to_owned(),
                "target=missing".to_owned(),
                "controller=20 (duplicate)".to_owned(),
            ],
            "每类丢弃具名且同名去重（controller=200 只报一次）"
        );

        // 超 64 上限：多出的合法项计数报告，不静默截断。
        let many: Vec<_> = (0..70u64)
            .map(|controller| {
                serde_json::json!({"controller": controller, "target": "selected-track-pan"})
            })
            .collect();
        let parsed = parse_bindings(&serde_json::json!({"midi_learn_bindings": many}));
        assert_eq!(parsed.bindings.len(), MAX_BINDINGS);
        assert_eq!(parsed.dropped, vec!["over the 64 cap: 6".to_owned()]);

        // 整键非数组响亮报告；缺键与 null 是「未存过」，静默为空。
        let parsed = parse_bindings(&serde_json::json!({"midi_learn_bindings": "oops"}));
        assert!(parsed.bindings.is_empty());
        assert_eq!(
            parsed.dropped,
            vec!["midi_learn_bindings=\"oops\"".to_owned()]
        );
        for root in [
            serde_json::json!({}),
            serde_json::json!({"midi_learn_bindings": null}),
            serde_json::json!({"midi_learn_bindings": []}),
        ] {
            let parsed = parse_bindings(&root);
            assert!(parsed.bindings.is_empty() && parsed.dropped.is_empty());
        }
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
