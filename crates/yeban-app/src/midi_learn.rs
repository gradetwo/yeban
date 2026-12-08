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
