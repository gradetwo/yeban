//! Minimal MIDI learn binding surface (T-FIX-2012511, gap MIO-G04).
//!
//! A binding maps one CC controller number to one *kind* of target — the
//! volume or pan of the currently selected track. The target is a kind, not
//! a concrete [`AutomationTarget`] with a track id, so bindings stay valid
//! across projects (they live in machine-local [`Settings`]) and never go
//! stale. Driving resolves the selected track at drive time and commits
//! [`Op::SetParam`] with origin [`OpOrigin::MidiInput`].
//!
//! This module is pure: no UI, no engine, no feature gate, so
//! `settings.rs` can own the persistence shape and `midi_settings.rs` can
//! own the capture/drive wiring.
//!
//! [`AutomationTarget`]: yeban_model::project::AutomationTarget
//! [`Settings`]: crate::settings::Settings
//! [`Op::SetParam`]: yeban_model::Op::SetParam
//! [`OpOrigin::MidiInput`]: yeban_model::OpOrigin::MidiInput

use serde::{Deserialize, Serialize};
use yeban_midi::import::{cc7_to_decibels, cc10_to_pan};

/// Maximum bindings kept in one settings file (dedupe + cap, same
/// discipline as `PLUGIN_STATUS_MAX` in `settings.rs`).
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

    /// Display label for the settings dialog and binding list.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::SelectedTrackVolume => "选中轨音量",
            Self::SelectedTrackPan => "选中轨声相",
        }
    }
}

/// One binding: controller number → target kind. Channel-agnostic, matching
/// the engine's channel-less CC state and the pump's channel-dropping map:
/// a CC on any channel triggers the binding.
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
    /// hand-edited settings file cannot smuggle duplicates in).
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
    /// target is a [`BindOutcome::Conflict`] and is **not** overwritten — the
    /// caller reports it loudly and lets the user turn another knob.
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
    /// `CC 7 → 选中轨音量`.
    #[must_use]
    pub fn display_strings(&self) -> Vec<String> {
        self.bindings
            .iter()
            .map(|binding| format!("CC {} → {}", binding.controller, binding.target.label()))
            .collect()
    }
}

/// Map a raw CC value (0..=127) to the parameter value for a target,
/// reusing the ADR-0015 import conventions (D2): CC 7 → dB, CC 10 → pan.
#[must_use]
pub fn cc_value_to_param(value: u8, target: LearnTarget) -> f32 {
    match target {
        LearnTarget::SelectedTrackVolume => cc7_to_decibels(value),
        LearnTarget::SelectedTrackPan => cc10_to_pan(value),
    }
}

/// Parse the `midi_learn_bindings` key from a settings JSON value.
/// Per-item tolerance (same discipline as `parse_plugin_status` in
/// `settings.rs`): a missing key → empty; a malformed entry is skipped,
/// never nuking the table; duplicate controllers keep the first; the table
/// is capped at [`MAX_BINDINGS`].
#[must_use]
pub fn parse_bindings(root: &serde_json::Value) -> Vec<MidiLearnBinding> {
    let Some(items) = root
        .get("midi_learn_bindings")
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };
    let mut bindings: Vec<MidiLearnBinding> = Vec::new();
    for item in items {
        let Some(controller) = item
            .get("controller")
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u8::try_from(value).ok())
            .filter(|value| *value <= 127)
        else {
            continue;
        };
        let Some(target) = item
            .get("target")
            .and_then(serde_json::Value::as_str)
            .and_then(parse_target)
        else {
            continue;
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn target_volume() -> LearnTarget {
        LearnTarget::SelectedTrackVolume
    }

    fn target_pan() -> LearnTarget {
        LearnTarget::SelectedTrackPan
    }

    #[test]
    fn bind_new_then_lookup() {
        let mut table = MidiLearnTable::new();
        assert_eq!(table.bind(7, target_volume()), BindOutcome::Bound);
        assert_eq!(table.lookup(7), Some(target_volume()));
        assert_eq!(table.lookup(8), None);
        assert!(!table.is_empty());
    }

    #[test]
    fn bind_same_target_is_noop() {
        let mut table = MidiLearnTable::new();
        assert_eq!(table.bind(7, target_volume()), BindOutcome::Bound);
        assert_eq!(table.bind(7, target_volume()), BindOutcome::AlreadyBound);
        assert_eq!(table.bindings().len(), 1);
    }

    #[test]
    fn bind_different_target_conflicts_and_keeps_old() {
        let mut table = MidiLearnTable::new();
        assert_eq!(table.bind(7, target_volume()), BindOutcome::Bound);
        assert_eq!(
            table.bind(7, target_pan()),
            BindOutcome::Conflict {
                existing: target_volume()
            }
        );
        assert_eq!(table.lookup(7), Some(target_volume()));
        assert_eq!(table.bindings().len(), 1);
    }

    #[test]
    fn remove_binding() {
        let mut table = MidiLearnTable::new();
        table.bind(7, target_volume());
        assert!(!table.remove(8));
        assert!(table.remove(7));
        assert!(table.is_empty());
        assert_eq!(table.lookup(7), None);
    }

    #[test]
    fn table_full_rejects_new_controller() {
        let mut table = MidiLearnTable::new();
        for controller in 0..MAX_BINDINGS {
            assert_eq!(
                table.bind(u8::try_from(controller).expect("fits u8"), target_volume()),
                BindOutcome::Bound
            );
        }
        assert_eq!(table.bind(100, target_pan()), BindOutcome::TableFull);
        // Re-binding an already-bound controller is not a new slot.
        assert_eq!(table.bind(0, target_volume()), BindOutcome::AlreadyBound);
    }

    #[test]
    fn from_bindings_dedupes_first_wins() {
        let table = MidiLearnTable::from_bindings(vec![
            MidiLearnBinding {
                controller: 7,
                target: target_volume(),
            },
            MidiLearnBinding {
                controller: 7,
                target: target_pan(),
            },
        ]);
        assert_eq!(table.bindings().len(), 1);
        assert_eq!(table.lookup(7), Some(target_volume()));
    }

    #[test]
    fn parse_bindings_tolerates_malformed_entries() {
        let root = serde_json::json!({
            "midi_learn_bindings": [
                {"controller": 7, "target": "selected-track-volume"},
                {"controller": 300, "target": "selected-track-pan"},
                {"controller": 8, "target": "not-a-target"},
                {"controller": "9", "target": "selected-track-pan"},
                {"controller": 7, "target": "selected-track-pan"},
                {"target": "selected-track-pan"},
                {"controller": 10, "target": "selected-track-pan"},
            ]
        });
        let bindings = parse_bindings(&root);
        assert_eq!(
            bindings,
            vec![
                MidiLearnBinding {
                    controller: 7,
                    target: target_volume()
                },
                MidiLearnBinding {
                    controller: 10,
                    target: target_pan()
                },
            ]
        );
        assert_eq!(parse_bindings(&serde_json::json!({})), Vec::new());
        assert_eq!(
            parse_bindings(&serde_json::json!({"midi_learn_bindings": "nope"})),
            Vec::new()
        );
    }

    #[test]
    fn parse_bindings_caps_at_max() {
        let items: Vec<serde_json::Value> = (0..MAX_BINDINGS + 10)
            .map(|controller| {
                serde_json::json!({"controller": controller, "target": "selected-track-volume"})
            })
            .collect();
        let root = serde_json::json!({"midi_learn_bindings": items});
        assert_eq!(parse_bindings(&root).len(), MAX_BINDINGS);
    }

    #[test]
    fn bindings_json_roundtrip() {
        let bindings = vec![
            MidiLearnBinding {
                controller: 7,
                target: target_volume(),
            },
            MidiLearnBinding {
                controller: 10,
                target: target_pan(),
            },
        ];
        let json = bindings_to_json(&bindings);
        let root = serde_json::json!({"midi_learn_bindings": json});
        assert_eq!(parse_bindings(&root), bindings);
    }

    #[test]
    fn cc_value_to_param_volume() {
        assert_eq!(cc_value_to_param(0, target_volume()), -60.0);
        assert_eq!(cc_value_to_param(127, target_volume()), 0.0);
        // ADR-0015 D2: 40·log10(100/127) ≈ -4.15 dB.
        assert!((cc_value_to_param(100, target_volume()) - (-4.15)).abs() < 0.01);
    }

    #[test]
    fn cc_value_to_param_pan() {
        assert_eq!(cc_value_to_param(0, target_pan()), -1.0);
        assert_eq!(cc_value_to_param(64, target_pan()), 0.0);
        assert_eq!(cc_value_to_param(127, target_pan()), 1.0);
    }

    #[test]
    fn learn_target_index_roundtrip() {
        assert_eq!(target_volume().index(), 0);
        assert_eq!(target_pan().index(), 1);
        assert_eq!(LearnTarget::from_index(0), Some(target_volume()));
        assert_eq!(LearnTarget::from_index(1), Some(target_pan()));
        assert_eq!(LearnTarget::from_index(-1), None);
        assert_eq!(LearnTarget::from_index(2), None);
    }

    #[test]
    fn display_strings_format() {
        let mut table = MidiLearnTable::new();
        table.bind(7, target_volume());
        table.bind(10, target_pan());
        assert_eq!(
            table.display_strings(),
            vec!["CC 7 → 选中轨音量", "CC 10 → 选中轨声相"]
        );
    }
}
