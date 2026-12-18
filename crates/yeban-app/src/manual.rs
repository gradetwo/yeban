//! 用户手册：章节表 + Markdown 源（`docs/manual/`）的只读投影。

/// 一行已解析的手册内容。`level`：0 = 正文，1/2/3 = 标题层级，
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManualLine {
    /// 行文本（已去掉 Markdown 结构标记）。
    pub text: String,
    /// 行种类，见类型注释。
    pub level: u8,
}

/// 一章手册。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ManualChapter {
    /// 章节 id（与文件名去扩展名一致）。
    pub id: &'static str,
    /// 章节标题（目录与窗口标题用）。
    pub title: &'static str,
    /// 章节 Markdown 全文。
    pub markdown: &'static str,
}

/// 章节表：顺序即手册目录顺序，与 `docs/manual/README.md` 一致。
pub const CHAPTERS: &[ManualChapter] = &[
    ManualChapter {
        id: "01-overview",
        title: "界面总览",
        markdown: include_str!("../../../docs/manual/01-overview.md"),
    },
    ManualChapter {
        id: "02-projects",
        title: "新建与保存工程",
        markdown: include_str!("../../../docs/manual/02-projects.md"),
    },
    ManualChapter {
        id: "03-tracks-clips",
        title: "轨道与片段",
        markdown: include_str!("../../../docs/manual/03-tracks-clips.md"),
    },
    ManualChapter {
        id: "04-piano-roll",
        title: "钢琴卷帘编辑",
        markdown: include_str!("../../../docs/manual/04-piano-roll.md"),
    },
    ManualChapter {
        id: "05-mixer-effects",
        title: "混音台与效果",
        markdown: include_str!("../../../docs/manual/05-mixer-effects.md"),
    },
    ManualChapter {
        id: "06-export",
        title: "导出音频",
        markdown: include_str!("../../../docs/manual/06-export.md"),
    },
];

/// 按 id 取章节。
#[must_use]
pub fn chapter(id: &str) -> Option<&'static ManualChapter> {
    CHAPTERS.iter().find(|chapter| chapter.id == id)
}

/// 按 id 取章节下标（`open_help_topic` 落章用）。
#[must_use]
pub fn chapter_index(id: &str) -> Option<usize> {
    CHAPTERS.iter().position(|chapter| chapter.id == id)
}

/// 帮助锚点的覆盖状态：只有 `Present` 算已覆盖；`Missing` / `External`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpTopicStatus {
    /// 应用内可打开（手册章节或既有帮助入口）。
    Present,
    /// 已知主题但正文未入 main（五册手册规划锚点等）：有名字、没落点。
    Missing,
    /// 主题在应用外（外部文档/网站）：应用内无落点。
    External,
}

/// 帮助锚点注册表的一行：锚点名 → 落点或显式状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelpAnchor {
    /// 锚点名。
    pub anchor: &'static str,
    /// 覆盖状态。
    pub status: HelpTopicStatus,
    /// 落点章节 id；仅 `Present` 的章节锚点有值。
    pub chapter: Option<&'static str>,
    /// 落点既有帮助入口命令名（`help-manual` 等）；仅 `Present` 的入口锚点有值。
    pub entry: Option<&'static str>,
}

impl HelpAnchor {
    /// 是否算已覆盖：只有 `Present` 行算数。
    #[must_use]
    pub const fn is_covered(&self) -> bool {
        matches!(self.status, HelpTopicStatus::Present)
    }

    const fn chapter(id: &'static str) -> Self {
        Self {
            anchor: id,
            status: HelpTopicStatus::Present,
            chapter: Some(id),
            entry: None,
        }
    }
    const fn entry(anchor: &'static str, entry: &'static str) -> Self {
        Self {
            anchor,
            status: HelpTopicStatus::Present,
            chapter: None,
            entry: Some(entry),
        }
    }
    const fn external(anchor: &'static str) -> Self {
        Self {
            anchor,
            status: HelpTopicStatus::External,
            chapter: None,
            entry: None,
        }
    }
    #[allow(dead_code)]
    const fn missing(anchor: &'static str) -> Self {
        Self {
            anchor,
            status: HelpTopicStatus::Missing,
            chapter: None,
            entry: None,
        }
    }
}

/// 帮助锚点注册表：当前 main 可打开的 6 章 + 四个既有帮助入口。
// 节拍器（metronome）与预备拍（count-in）不设应用内帮助锚点：两者均为走带栏控件/命令，
// 口径统一登记在九语手册 ch05 与 ARCH §3.6，避免帮助面板出现重复或漂移的条目。
pub const HELP_ANCHORS: &[HelpAnchor] = &[
    HelpAnchor::chapter("01-overview"),
    HelpAnchor::chapter("02-projects"),
    HelpAnchor::chapter("03-tracks-clips"),
    HelpAnchor::chapter("04-piano-roll"),
    HelpAnchor::chapter("05-mixer-effects"),
    HelpAnchor::chapter("06-export"),
    HelpAnchor::entry("help-manual", "help-manual"),
    HelpAnchor::entry("help-shortcuts", "help-shortcuts"),
    HelpAnchor::entry("help-onboarding", "help-onboarding"),
    HelpAnchor::entry("help-lessons", "help-lessons"),
    HelpAnchor::external("arrangement-arpeggio"),
    HelpAnchor::external("arrangement-bass"),
    HelpAnchor::external("arrangement-before-mixing"),
    HelpAnchor::external("arrangement-brass"),
    HelpAnchor::external("arrangement-chapter-map"),
    HelpAnchor::external("arrangement-common-mistakes"),
    HelpAnchor::external("arrangement-comping"),
    HelpAnchor::external("arrangement-contour"),
    HelpAnchor::external("arrangement-conventions"),
    HelpAnchor::external("arrangement-counterpoint"),
    HelpAnchor::external("arrangement-drums"),
    HelpAnchor::external("arrangement-electronic-exercise"),
    HelpAnchor::external("arrangement-electronic-layers"),
    HelpAnchor::external("arrangement-electronic-mistakes"),
    HelpAnchor::external("arrangement-electronic-yeban"),
    HelpAnchor::external("arrangement-energy"),
    HelpAnchor::external("arrangement-energy-curve"),
    HelpAnchor::external("arrangement-folk-demo"),
    HelpAnchor::external("arrangement-frequency-roles"),
    HelpAnchor::external("arrangement-glossary"),
    HelpAnchor::external("arrangement-harmonic-rhythm"),
    HelpAnchor::external("arrangement-harmony-exercise"),
    HelpAnchor::external("arrangement-harmony-job"),
    HelpAnchor::external("arrangement-harmony-mistakes"),
    HelpAnchor::external("arrangement-harmony-yeban"),
    HelpAnchor::external("arrangement-instrumentation-budget"),
    HelpAnchor::external("arrangement-lead-vocal"),
    HelpAnchor::external("arrangement-learning-paths"),
    HelpAnchor::external("arrangement-melody-exercise"),
    HelpAnchor::external("arrangement-melody-job"),
    HelpAnchor::external("arrangement-melody-mistakes"),
    HelpAnchor::external("arrangement-melody-rhythm"),
    HelpAnchor::external("arrangement-melody-yeban"),
    HelpAnchor::external("arrangement-meter-map"),
    HelpAnchor::external("arrangement-motif"),
    HelpAnchor::external("arrangement-overview-exercise"),
    HelpAnchor::external("arrangement-pad"),
    HelpAnchor::external("arrangement-phrase"),
    HelpAnchor::external("arrangement-plan"),
    HelpAnchor::external("arrangement-pop-demo"),
    HelpAnchor::external("arrangement-pop-layers"),
    HelpAnchor::external("arrangement-rhythm-align"),
    HelpAnchor::external("arrangement-rhythm-exercise"),
    HelpAnchor::external("arrangement-rhythm-job"),
    HelpAnchor::external("arrangement-rhythm-layers"),
    HelpAnchor::external("arrangement-rhythm-mistakes"),
    HelpAnchor::external("arrangement-rhythm-yeban"),
    HelpAnchor::external("arrangement-role-card"),
    HelpAnchor::external("arrangement-sample-loop"),
    HelpAnchor::external("arrangement-section-functions"),
    HelpAnchor::external("arrangement-string-bowing"),
    HelpAnchor::external("arrangement-string-exercise"),
    HelpAnchor::external("arrangement-string-mistakes"),
    HelpAnchor::external("arrangement-string-ranges"),
    HelpAnchor::external("arrangement-string-section"),
    HelpAnchor::external("arrangement-string-skeleton"),
    HelpAnchor::external("arrangement-string-spacing"),
    HelpAnchor::external("arrangement-string-yeban"),
    HelpAnchor::external("arrangement-structure-exercise"),
    HelpAnchor::external("arrangement-structure-map"),
    HelpAnchor::external("arrangement-structure-mistakes"),
    HelpAnchor::external("arrangement-structure-yeban"),
    HelpAnchor::external("arrangement-synth-params"),
    HelpAnchor::external("arrangement-tempo-map"),
    HelpAnchor::external("arrangement-tempo-meter"),
    HelpAnchor::external("arrangement-textures"),
    HelpAnchor::external("arrangement-three-pass"),
    HelpAnchor::external("arrangement-timbre-layering"),
    HelpAnchor::external("arrangement-transitions"),
    HelpAnchor::external("arrangement-vocal-double"),
    HelpAnchor::external("arrangement-vocal-exercise"),
    HelpAnchor::external("arrangement-vocal-harmony"),
    HelpAnchor::external("arrangement-vocal-mistakes"),
    HelpAnchor::external("arrangement-vocal-roles"),
    HelpAnchor::external("arrangement-vocal-stack"),
    HelpAnchor::external("arrangement-vocal-yeban"),
    HelpAnchor::external("arrangement-voicing"),
    HelpAnchor::external("arrangement-walkthrough-checklist"),
    HelpAnchor::external("arrangement-walkthrough-delivery"),
    HelpAnchor::external("arrangement-walkthrough-exercise"),
    HelpAnchor::external("arrangement-walkthrough-goal"),
    HelpAnchor::external("arrangement-walkthrough-mistakes"),
    HelpAnchor::external("arrangement-walkthrough-steps"),
    HelpAnchor::external("arrangement-what-is-arrangement"),
    HelpAnchor::external("arrangement-winds-combination"),
    HelpAnchor::external("arrangement-winds-exercise"),
    HelpAnchor::external("arrangement-winds-jobs"),
    HelpAnchor::external("arrangement-winds-mistakes"),
    HelpAnchor::external("arrangement-winds-ranges"),
    HelpAnchor::external("arrangement-winds-yeban"),
    HelpAnchor::external("arrangement-woodwinds"),
    HelpAnchor::external("arrangement-yeban-demo"),
    HelpAnchor::external("drum-current-limits"),
    HelpAnchor::external("drum-dialog"),
    HelpAnchor::external("drum-families"),
    HelpAnchor::external("drum-presets-generation"),
    HelpAnchor::external("drum-step-sequencing"),
    HelpAnchor::external("drum-voice-synthesis"),
    HelpAnchor::external("exercise-bass"),
    HelpAnchor::external("exercise-common-base"),
    HelpAnchor::external("exercise-lead"),
    HelpAnchor::external("exercise-pad"),
    HelpAnchor::external("exercise-three-tracks"),
    HelpAnchor::external("exercise-troubleshooting"),
    HelpAnchor::external("factory-synth-presets"),
    HelpAnchor::external("instrument-signal-flow"),
    HelpAnchor::external("modal-basics"),
    HelpAnchor::external("modal-current-status"),
    HelpAnchor::external("modal-excitation-voices"),
    HelpAnchor::external("modal-four-models"),
    HelpAnchor::external("modal-shared-params"),
    HelpAnchor::external("modal-use-cases"),
    HelpAnchor::external("plugin-ara-boundary"),
    HelpAnchor::external("plugin-execution"),
    HelpAnchor::external("plugin-formats"),
    HelpAnchor::external("plugin-limits"),
    HelpAnchor::external("plugin-load-contract"),
    HelpAnchor::external("plugin-probe-failure"),
    HelpAnchor::external("plugin-scan"),
    HelpAnchor::external("plugin-workflow"),
    HelpAnchor::external("preset-save-load"),
    HelpAnchor::external("sfz-entry-points"),
    HelpAnchor::external("sfz-file-fallback"),
    HelpAnchor::external("sfz-library-management"),
    HelpAnchor::external("sfz-troubleshooting"),
    HelpAnchor::external("sfz-what-it-is"),
    HelpAnchor::external("sfz-zones-velocity"),
    HelpAnchor::external("synth-factory-presets"),
    HelpAnchor::external("synth-parameters"),
    HelpAnchor::external("synth-signal-chain"),
    HelpAnchor::external("track-instrument-routing"),
    HelpAnchor::external("voice-choir-pad"),
    HelpAnchor::external("voice-common-base"),
    HelpAnchor::external("voice-fm-bell"),
    HelpAnchor::external("voice-glass-pluck"),
    HelpAnchor::external("voice-hollow-lead"),
    HelpAnchor::external("voice-parameter-tables"),
    HelpAnchor::external("voice-preset-boundary"),
    HelpAnchor::external("voice-sub-bass"),
    HelpAnchor::external("voice-warm-organ"),
    HelpAnchor::external("automation-device-param"),
    HelpAnchor::external("automation-gaps"),
    HelpAnchor::external("automation-lanes"),
    HelpAnchor::external("automation-layers"),
    HelpAnchor::external("automation-pan"),
    HelpAnchor::external("automation-points-curves"),
    HelpAnchor::external("automation-read-write"),
    HelpAnchor::external("automation-record-one-point"),
    HelpAnchor::external("automation-section-plan"),
    HelpAnchor::external("automation-send"),
    HelpAnchor::external("automation-volume"),
    HelpAnchor::external("aux-return-sends"),
    HelpAnchor::external("channel-strip-width"),
    HelpAnchor::external("dyn-compressor-params"),
    HelpAnchor::external("dyn-compressor-ui"),
    HelpAnchor::external("dyn-four-kinds"),
    HelpAnchor::external("dyn-limiter-gate-status"),
    HelpAnchor::external("dyn-workflow-mistakes"),
    HelpAnchor::external("eq-boundaries"),
    HelpAnchor::external("eq-common-bands"),
    HelpAnchor::external("eq-curve-drag"),
    HelpAnchor::external("eq-frequency-map"),
    HelpAnchor::external("eq-subtract-first"),
    HelpAnchor::external("eq-six-band"),
    HelpAnchor::external("export-checklist"),
    HelpAnchor::external("export-options-loudness"),
    HelpAnchor::external("gain-channel-strip"),
    HelpAnchor::external("gain-check-workflow"),
    HelpAnchor::external("gain-common-mistakes"),
    HelpAnchor::external("gain-level-fader"),
    HelpAnchor::external("gain-structure-principles"),
    HelpAnchor::external("loudness-readings"),
    HelpAnchor::external("master-bus-chain"),
    HelpAnchor::external("master-limiters"),
    HelpAnchor::external("master-signal-flow"),
    HelpAnchor::external("mastering-gaps"),
    HelpAnchor::external("mixing-goals"),
    HelpAnchor::external("mixing-monitoring"),
    HelpAnchor::external("mixing-reference-track"),
    HelpAnchor::external("mixing-signal-flow"),
    HelpAnchor::external("mixing-workflow"),
    HelpAnchor::external("mod-adjacent-devices"),
    HelpAnchor::external("mod-clipper-crusher"),
    HelpAnchor::external("mod-coloration-chain"),
    HelpAnchor::external("mod-gaps"),
    HelpAnchor::external("mod-mistakes"),
    HelpAnchor::external("mod-tape"),
    HelpAnchor::external("mod-three-principles"),
    HelpAnchor::external("mod-workflow"),
    HelpAnchor::external("mono-compatibility"),
    HelpAnchor::external("mono-maker"),
    HelpAnchor::external("pan-center-identity"),
    HelpAnchor::external("sfz-pan-family"),
    HelpAnchor::external("space-convolution-params"),
    HelpAnchor::external("space-delay-params"),
    HelpAnchor::external("space-devices-status"),
    HelpAnchor::external("space-insert-vs-send"),
    HelpAnchor::external("space-mistakes"),
    HelpAnchor::external("space-reverb-basics"),
    HelpAnchor::external("space-reverb-params"),
    HelpAnchor::external("space-workflow"),
    HelpAnchor::external("stereo-layers"),
    HelpAnchor::external("stereo-mistakes"),
    HelpAnchor::external("track-pan-laws"),
    HelpAnchor::external("walkthrough-automation"),
    HelpAnchor::external("walkthrough-balance-gain"),
    HelpAnchor::external("walkthrough-boundaries"),
    HelpAnchor::external("walkthrough-bus-export"),
    // 以下四个是 mixing 第 10 章截图名（\screenshot{...}，见表 tab:walk-screens），
    // 只在帮助面板里作图片查找用；HELP-MAP 登记的是帮助主题，故不收录截图名。
    HelpAnchor::external("walkthrough-compressor"),
    HelpAnchor::external("walkthrough-console"),
    HelpAnchor::external("walkthrough-eq-low"),
    HelpAnchor::external("walkthrough-export"),
    HelpAnchor::external("walkthrough-export-check"),
    HelpAnchor::external("walkthrough-prep"),
    HelpAnchor::external("walkthrough-processing"),
    HelpAnchor::external("music-theory-aaba"),
    HelpAnchor::external("music-theory-arrangement-structure"),
    HelpAnchor::external("music-theory-bass-voicing"),
    HelpAnchor::external("music-theory-borrowed-secondary"),
    HelpAnchor::external("music-theory-cadences"),
    HelpAnchor::external("music-theory-ch1-practice"),
    HelpAnchor::external("music-theory-ch2-practice"),
    HelpAnchor::external("music-theory-ch3-practice"),
    HelpAnchor::external("music-theory-ch4-practice"),
    HelpAnchor::external("music-theory-ch5-practice"),
    HelpAnchor::external("music-theory-ch6-practice"),
    HelpAnchor::external("music-theory-ch7-practice"),
    HelpAnchor::external("music-theory-ch8-practice"),
    HelpAnchor::external("music-theory-ch9-practice"),
    HelpAnchor::external("music-theory-chord-inversion"),
    HelpAnchor::external("music-theory-chord-root"),
    HelpAnchor::external("music-theory-chord-symbols"),
    HelpAnchor::external("music-theory-consonance-dissonance"),
    HelpAnchor::external("music-theory-dynamics"),
    HelpAnchor::external("music-theory-equal-temperament"),
    HelpAnchor::external("music-theory-form"),
    HelpAnchor::external("music-theory-functional-progressions"),
    HelpAnchor::external("music-theory-groove-tempo"),
    HelpAnchor::external("music-theory-harmonic-function"),
    HelpAnchor::external("music-theory-interval-ear-training"),
    HelpAnchor::external("music-theory-interval-quantity-quality"),
    HelpAnchor::external("music-theory-inversion-enharmonic"),
    HelpAnchor::external("music-theory-jianpu-tab"),
    HelpAnchor::external("music-theory-key-signature-circle"),
    HelpAnchor::external("music-theory-major-scale"),
    HelpAnchor::external("music-theory-melody-harmony"),
    HelpAnchor::external("music-theory-minor-scales"),
    HelpAnchor::external("music-theory-modes"),
    HelpAnchor::external("music-theory-modulation"),
    HelpAnchor::external("music-theory-motive"),
    HelpAnchor::external("music-theory-note-names-keyboard"),
    HelpAnchor::external("music-theory-note-values"),
    HelpAnchor::external("music-theory-octave-semitone"),
    HelpAnchor::external("music-theory-pentatonic"),
    HelpAnchor::external("music-theory-phrase"),
    HelpAnchor::external("music-theory-piano-roll-chords"),
    HelpAnchor::external("music-theory-piano-roll-intervals"),
    HelpAnchor::external("music-theory-piano-roll-melody"),
    HelpAnchor::external("music-theory-piano-roll-notation"),
    HelpAnchor::external("music-theory-piano-roll-pitch"),
    HelpAnchor::external("music-theory-piano-roll-progressions"),
    HelpAnchor::external("music-theory-piano-roll-scales"),
    HelpAnchor::external("music-theory-progressions"),
    HelpAnchor::external("music-theory-pulse-beat-tempo"),
    HelpAnchor::external("music-theory-relative-keys"),
    HelpAnchor::external("music-theory-repetition-variation"),
    HelpAnchor::external("music-theory-rests-weak-beats"),
    HelpAnchor::external("music-theory-rhythm-motive"),
    HelpAnchor::external("music-theory-scale-degrees"),
    HelpAnchor::external("music-theory-scientific-pitch-midi"),
    HelpAnchor::external("music-theory-semitone-distance"),
    HelpAnchor::external("music-theory-sequence"),
    HelpAnchor::external("music-theory-sevenths"),
    HelpAnchor::external("music-theory-solfege-numbered-notation"),
    HelpAnchor::external("music-theory-sound-dimensions"),
    HelpAnchor::external("music-theory-staff"),
    HelpAnchor::external("music-theory-staff-note-values"),
    HelpAnchor::external("music-theory-syncopation-backbeat"),
    HelpAnchor::external("music-theory-time-signature"),
    HelpAnchor::external("music-theory-timeline-grid"),
    HelpAnchor::external("music-theory-transition"),
    HelpAnchor::external("music-theory-triads"),
    HelpAnchor::external("music-theory-verse-chorus"),
    HelpAnchor::external("music-theory-voice-leading"),
    HelpAnchor::external("audio-sample-rate-conversion"),
    HelpAnchor::external("audio-asset-pool"),
    HelpAnchor::external("audio-import-place"),
    HelpAnchor::external("audio-receipt-honesty"),
    HelpAnchor::external("audio-trim-fade"),
    HelpAnchor::external("automation-edit-curve"),
    HelpAnchor::external("automation-macro-cascade"),
    HelpAnchor::external("automation-show-lanes"),
    HelpAnchor::external("automation-target-binding"),
    HelpAnchor::external("automation-write-modes"),
    HelpAnchor::external("clips-create"),
    HelpAnchor::external("clips-cross-track"),
    HelpAnchor::external("clips-launch-matrix"),
    HelpAnchor::external("clips-merge-multiselect"),
    HelpAnchor::external("clips-move-resize"),
    HelpAnchor::external("entry-cli-features"),
    HelpAnchor::external("entry-cli-switches"),
    HelpAnchor::external("entry-mcp-forms"),
    HelpAnchor::external("entry-mcp-tools"),
    HelpAnchor::external("entry-tui"),
    HelpAnchor::external("export-project-archive"),
    HelpAnchor::external("export-stems-purpose"),
    HelpAnchor::external("export-stems-receipt"),
    HelpAnchor::external("export-wav-dialog"),
    HelpAnchor::external("export-wav-receipt"),
    HelpAnchor::external("getting-started-install"),
    HelpAnchor::external("getting-started-install-methods"),
    HelpAnchor::external("interface-arrangement"),
    HelpAnchor::external("interface-console"),
    HelpAnchor::external("interface-inspector-library"),
    HelpAnchor::external("interface-transport"),
    HelpAnchor::external("interface-unified-browser"),
    HelpAnchor::external("getting-started-uninstall"),
    HelpAnchor::external("mixer-channel-strip"),
    HelpAnchor::external("mixer-control-room"),
    HelpAnchor::external("mixer-insert-chain"),
    HelpAnchor::external("mixer-manual-division"),
    HelpAnchor::external("mixer-sends-buses"),
    HelpAnchor::external("modulation-lfo-boundary"),
    HelpAnchor::external("project-atomic-save"),
    HelpAnchor::external("project-autosave-recovery"),
    HelpAnchor::external("project-container-assets"),
    HelpAnchor::external("project-file-menu"),
    HelpAnchor::external("project-first-arrange"),
    HelpAnchor::external("project-new-demo"),
    HelpAnchor::external("project-recent-recovery"),
    HelpAnchor::external("project-save-export"),
    HelpAnchor::external("project-settings"),
    HelpAnchor::external("project-startup-chooser"),
    HelpAnchor::external("project-template-new"),
    HelpAnchor::external("project-template-save"),
    HelpAnchor::external("project-undo-tree"),
    HelpAnchor::external("project-windows-readonly-install"),
    HelpAnchor::external("record-landing"),
    HelpAnchor::external("record-panel-input"),
    HelpAnchor::external("record-punch"),
    HelpAnchor::external("roll-note-drag"),
    HelpAnchor::external("roll-note-entry"),
    HelpAnchor::external("roll-open-view"),
    HelpAnchor::external("roll-quantize-humanize"),
    HelpAnchor::external("roll-scale-step"),
    HelpAnchor::external("roll-velocity-lane"),
    HelpAnchor::external("roll-zoom-framing"),
    HelpAnchor::external("shortcuts-arrange"),
    HelpAnchor::external("shortcuts-ime-exception"),
    HelpAnchor::external("shortcuts-panels"),
    HelpAnchor::external("shortcuts-policy-table"),
    HelpAnchor::external("shortcuts-project-edit"),
    HelpAnchor::external("shortcuts-record-misc"),
    HelpAnchor::external("tracks-types-header"),
    HelpAnchor::external("tracks-folder"),
    HelpAnchor::external("troubleshoot-device-disconnect"),
    HelpAnchor::external("troubleshoot-devices"),
    HelpAnchor::external("troubleshoot-performance"),
    HelpAnchor::external("troubleshoot-project-open"),
    HelpAnchor::external("troubleshoot-silence"),
    HelpAnchor::external("troubleshoot-verification"),
    HelpAnchor::external("arrangement-genre-edm-cases"),
    HelpAnchor::external("arrangement-genre-edm-craft"),
    HelpAnchor::external("arrangement-genre-edm-history"),
    HelpAnchor::external("arrangement-genre-edm-practice"),
    HelpAnchor::external("arrangement-genre-edm-reading"),
    HelpAnchor::external("arrangement-genre-edm-what"),
    HelpAnchor::external("arrangement-genre-edm-yeban"),
    HelpAnchor::external("arrangement-genre-film-cases"),
    HelpAnchor::external("arrangement-genre-film-craft"),
    HelpAnchor::external("arrangement-genre-film-history"),
    HelpAnchor::external("arrangement-genre-film-practice"),
    HelpAnchor::external("arrangement-genre-film-reading"),
    HelpAnchor::external("arrangement-genre-film-what"),
    HelpAnchor::external("arrangement-genre-film-yeban"),
    HelpAnchor::external("arrangement-genre-folk-cases"),
    HelpAnchor::external("arrangement-genre-folk-craft"),
    HelpAnchor::external("arrangement-genre-folk-history"),
    HelpAnchor::external("arrangement-genre-folk-practice"),
    HelpAnchor::external("arrangement-genre-folk-reading"),
    HelpAnchor::external("arrangement-genre-folk-what"),
    HelpAnchor::external("arrangement-genre-folk-yeban"),
    HelpAnchor::external("arrangement-genre-guofeng-cases"),
    HelpAnchor::external("arrangement-genre-guofeng-craft"),
    HelpAnchor::external("arrangement-genre-guofeng-history"),
    HelpAnchor::external("arrangement-genre-guofeng-practice"),
    HelpAnchor::external("arrangement-genre-guofeng-reading"),
    HelpAnchor::external("arrangement-genre-guofeng-what"),
    HelpAnchor::external("arrangement-genre-guofeng-yeban"),
    HelpAnchor::external("arrangement-genre-hiphop-cases"),
    HelpAnchor::external("arrangement-genre-hiphop-craft"),
    HelpAnchor::external("arrangement-genre-hiphop-history"),
    HelpAnchor::external("arrangement-genre-hiphop-practice"),
    HelpAnchor::external("arrangement-genre-hiphop-reading"),
    HelpAnchor::external("arrangement-genre-hiphop-what"),
    HelpAnchor::external("arrangement-genre-hiphop-yeban"),
    HelpAnchor::external("arrangement-genre-jazz-cases"),
    HelpAnchor::external("arrangement-genre-jazz-craft"),
    HelpAnchor::external("arrangement-genre-jazz-history"),
    HelpAnchor::external("arrangement-genre-jazz-practice"),
    HelpAnchor::external("arrangement-genre-jazz-reading"),
    HelpAnchor::external("arrangement-genre-jazz-what"),
    HelpAnchor::external("arrangement-genre-jazz-yeban"),
    HelpAnchor::external("arrangement-genre-pop-cases"),
    HelpAnchor::external("arrangement-genre-pop-craft"),
    HelpAnchor::external("arrangement-genre-pop-history"),
    HelpAnchor::external("arrangement-genre-pop-practice"),
    HelpAnchor::external("arrangement-genre-pop-reading"),
    HelpAnchor::external("arrangement-genre-pop-what"),
    HelpAnchor::external("arrangement-genre-pop-yeban"),
    HelpAnchor::external("arrangement-genre-rock-cases"),
    HelpAnchor::external("arrangement-genre-rock-craft"),
    HelpAnchor::external("arrangement-genre-rock-history"),
    HelpAnchor::external("arrangement-genre-rock-practice"),
    HelpAnchor::external("arrangement-genre-rock-reading"),
    HelpAnchor::external("arrangement-genre-rock-what"),
    HelpAnchor::external("arrangement-genre-rock-yeban"),
    HelpAnchor::external("arrangement-genres-compare"),
    HelpAnchor::external("arrangement-genres-counterpoint"),
    HelpAnchor::external("arrangement-genres-density"),
    HelpAnchor::external("arrangement-genres-range"),
    HelpAnchor::external("arrangement-genres-texture"),
    HelpAnchor::external("arrangement-genres-why"),
    HelpAnchor::external("clipboard-in-process"),
    HelpAnchor::external("drag-import"),
    HelpAnchor::external("drum-generation"),
    HelpAnchor::external("export-adm-metadata"),
    HelpAnchor::external("export-logic-als"),
    HelpAnchor::external("export-lyrics-markers"),
    HelpAnchor::external("export-metadata-bext"),
    HelpAnchor::external("export-metadata-tags"),
    HelpAnchor::external("export-midi-import"),
    HelpAnchor::external("file-association"),
    HelpAnchor::external("getting-started-upgrade"),
    HelpAnchor::external("iconic-drum-707"),
    HelpAnchor::external("iconic-drum-808"),
    HelpAnchor::external("iconic-drum-909"),
    HelpAnchor::external("iconic-drum-linn"),
    HelpAnchor::external("iconic-drum-mpc"),
    HelpAnchor::external("iconic-electric-hammond"),
    HelpAnchor::external("iconic-electric-rhodes"),
    HelpAnchor::external("iconic-electric-wurlitzer"),
    HelpAnchor::external("iconic-exercises"),
    HelpAnchor::external("iconic-listening"),
    HelpAnchor::external("iconic-sources"),
    HelpAnchor::external("iconic-synth-303"),
    HelpAnchor::external("iconic-synth-dx7"),
    HelpAnchor::external("iconic-synth-juno"),
    HelpAnchor::external("iconic-synth-mellotron"),
    HelpAnchor::external("iconic-synth-minimoog"),
    HelpAnchor::external("iconic-synth-prophet"),
    HelpAnchor::external("iconic-why"),
    HelpAnchor::external("iconic-yeban-map"),
    HelpAnchor::external("mixing-coloration-advanced"),
    HelpAnchor::external("mixing-dynamics-advanced"),
    HelpAnchor::external("mixing-eq-advanced"),
    HelpAnchor::external("mixing-hiphop-808-kick"),
    HelpAnchor::external("mixing-hiphop-clipping-loudness"),
    HelpAnchor::external("mixing-hiphop-vocal-adlib"),
    HelpAnchor::external("mixing-level-budget"),
    HelpAnchor::external("mixing-space-advanced"),
    HelpAnchor::external("mixing-troubleshooting"),
    HelpAnchor::external("music-theory-12-bar-blues"),
    HelpAnchor::external("music-theory-blues-riff"),
    HelpAnchor::external("music-theory-blues-scale"),
    HelpAnchor::external("music-theory-capstone-analyze"),
    HelpAnchor::external("music-theory-capstone-compose"),
    HelpAnchor::external("music-theory-capstone-transcribe"),
    HelpAnchor::external("music-theory-ch10-practice"),
    HelpAnchor::external("music-theory-ch11-practice"),
    HelpAnchor::external("music-theory-ch12-practice"),
    HelpAnchor::external("music-theory-compound-meter"),
    HelpAnchor::external("music-theory-drum-kit-roles"),
    HelpAnchor::external("music-theory-drum-patterns"),
    HelpAnchor::external("music-theory-drum-styles"),
    HelpAnchor::external("music-theory-groove-hemiola"),
    HelpAnchor::external("music-theory-inversions-bass"),
    HelpAnchor::external("music-theory-modal-character"),
    HelpAnchor::external("music-theory-modal-vamp"),
    HelpAnchor::external("music-theory-motif-variations"),
    HelpAnchor::external("music-theory-next-steps"),
    HelpAnchor::external("music-theory-phrase-motif"),
    HelpAnchor::external("music-theory-reharmonisation"),
    HelpAnchor::external("music-theory-reharmonise-eight-bars"),
    HelpAnchor::external("music-theory-section-function"),
    HelpAnchor::external("music-theory-self-check"),
    HelpAnchor::external("music-theory-seventh-chords"),
    HelpAnchor::external("music-theory-swing-ratio"),
    HelpAnchor::external("music-theory-texture-density"),
    HelpAnchor::external("music-theory-texture-types"),
    HelpAnchor::external("music-theory-voice-leading-chords"),
    HelpAnchor::external("plugins-ara-panel"),
    HelpAnchor::external("plugins-disable-table"),
    HelpAnchor::external("plugins-failure-ledger"),
    HelpAnchor::external("roll-pitch-correction"),
    HelpAnchor::external("sfz-sample-library"),
    HelpAnchor::external("instrument-path-comparison"),
    HelpAnchor::external("synth-path-comparison"),
    HelpAnchor::external("sfz-sample-path-comparison"),
];

/// 旧锚点名 → 现锚点名。
///
/// 九语 `HELP-MAP.tsv` 第 06 行仍写 `getting-started-onboarding`（T-FIX-2019761 前
/// 的唯一拼写），改名后靠这张别名表继续解析，断链会在
/// `every_root_help_map_anchor_resolves` 里响亮报错而不是悄悄失效。
const HELP_ANCHOR_ALIASES: &[(&str, &str)] = &[("getting-started-onboarding", "help-onboarding")];

/// 按锚点名解析到登记行；旧拼写先经 [`HELP_ANCHOR_ALIASES`] 归一。
/// 表外锚点返回 `None`（未覆盖，不做任何猜测）。
#[must_use]
pub fn resolve_help_anchor(anchor: &str) -> Option<&'static HelpAnchor> {
    let canonical = HELP_ANCHOR_ALIASES
        .iter()
        .find_map(|(alias, target)| (*alias == anchor).then_some(*target))
        .unwrap_or(anchor);
    HELP_ANCHORS.iter().find(|row| row.anchor == canonical)
}

/// 已覆盖的锚点：仅 `Present` 行；`Missing` / `External` 行不在其中。
pub fn covered_anchors() -> impl Iterator<Item = &'static HelpAnchor> {
    HELP_ANCHORS.iter().filter(|row| row.is_covered())
}

/// 去掉单行中的常见行内 Markdown 标记（Batch 16 #31）：
/// - 反斜杠转义（`\_`、`\*`、`` \` ``、`\[`、`\]`、`\\`）
/// - 链接 `[label](url)` → `label`
/// - 行内代码 `` `code` `` → `code`
/// - 加粗 `**text**` / `__text__` → `text`
/// - 强调 `*text*` → `text`
fn strip_inline_markdown(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < len {
        // 1. 反斜杠转义（如 `yeban\_propose\_section`）
        if chars[i] == '\\' && i + 1 < len {
            let next = chars[i + 1];
            if matches!(next, '_' | '*' | '`' | '[' | ']' | '\\' | '#' | '-') {
                out.push(next);
                i += 2;
                continue;
            }
        }
        // 2. 行内代码 `` `...` ``
        if chars[i] == '`' {
            let mut end = i + 1;
            while end < len && chars[end] != '`' {
                end += 1;
            }
            if end < len {
                let inner: String = chars[i + 1..end].iter().collect();
                // 还原代码段内可能被 LaTeX/md 转义的 `\_`
                out.push_str(&inner.replace("\\_", "_"));
                i = end + 1;
                continue;
            }
        }
        // 3. 链接 `[text](url)` -> `text`
        if chars[i] == '['
            && let Some(close_bracket) = (i + 1..len).find(|&k| chars[k] == ']')
            && close_bracket + 1 < len
            && chars[close_bracket + 1] == '('
            && let Some(close_paren) = (close_bracket + 2..len).find(|&k| chars[k] == ')')
        {
            let label: String = chars[i + 1..close_bracket].iter().collect();
            out.push_str(&strip_inline_markdown(&label));
            i = close_paren + 1;
            continue;
        }
        // 4. 加粗 `**...**` 或 `__...__`
        if i + 1 < len
            && ((chars[i] == '*' && chars[i + 1] == '*')
                || (chars[i] == '_' && chars[i + 1] == '_'))
        {
            let marker = chars[i];
            if let Some(close) = (i + 2..len.saturating_sub(1))
                .find(|&k| chars[k] == marker && chars[k + 1] == marker)
            {
                let inner: String = chars[i + 2..close].iter().collect();
                out.push_str(&strip_inline_markdown(&inner));
                i = close + 2;
                continue;
            }
        }
        // 5. 成对斜体 `*...*`（首尾不为空白，避免误伤乘号表达式）
        if chars[i] == '*'
            && i + 1 < len
            && !chars[i + 1].is_whitespace()
            && let Some(close) =
                (i + 2..len).find(|&k| chars[k] == '*' && !chars[k - 1].is_whitespace())
        {
            let inner: String = chars[i + 1..close].iter().collect();
            out.push_str(&strip_inline_markdown(&inner));
            i = close + 1;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 软换行续行拼接：两侧均为 ASCII 字母/数字/标点时补空格，中文边界直接拼接。
fn append_wrapped_text(dest: &mut String, cont: &str) {
    if dest.is_empty() || cont.is_empty() {
        dest.push_str(cont);
        return;
    }
    let last_ascii = dest.chars().last().is_some_and(|c| {
        c.is_ascii_alphanumeric() || matches!(c, ',' | ';' | ':' | ')' | '`' | '.' | '/')
    });
    let first_ascii = cont
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '(' | '-' | '+' | '`'));
    if last_ascii && first_ascii {
        dest.push(' ');
    }
    dest.push_str(cont);
}

/// 把一章 Markdown 解析成渲染行。去掉块级与行内 Markdown 标记并折叠软换行段落（Batch 16 #31）。
#[must_use]
pub fn parse_chapter(markdown: &str) -> Vec<ManualLine> {
    let mut lines: Vec<ManualLine> = Vec::new();
    let mut in_code = false;
    let mut open_block = false;
    for raw in markdown.lines() {
        let line = raw.trim_end();
        let leading_spaces = line.len() - line.trim_start().len();
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            open_block = false;
            continue;
        }
        if in_code {
            lines.push(ManualLine {
                text: line.to_owned(),
                level: 5,
            });
            continue;
        }
        if trimmed.is_empty() {
            open_block = false;
            continue;
        }
        // 分隔线 `---` / `***`
        if trimmed.len() >= 3
            && (trimmed.chars().all(|c| c == '-') || trimmed.chars().all(|c| c == '*'))
        {
            open_block = false;
            continue;
        }
        if let Some(text) = trimmed
            .strip_prefix("#### ")
            .or_else(|| trimmed.strip_prefix("### "))
        {
            lines.push(ManualLine {
                text: strip_inline_markdown(text.trim()),
                level: 3,
            });
            open_block = false;
        } else if let Some(text) = trimmed.strip_prefix("## ") {
            lines.push(ManualLine {
                text: strip_inline_markdown(text.trim()),
                level: 2,
            });
            open_block = false;
        } else if let Some(text) = trimmed.strip_prefix("# ") {
            lines.push(ManualLine {
                text: strip_inline_markdown(text.trim()),
                level: 1,
            });
            open_block = false;
        } else if leading_spaces >= 2
            && let Some(text) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
        {
            lines.push(ManualLine {
                text: format!("    ◦ {}", text.trim()),
                level: 0,
            });
            open_block = true;
        } else if let Some(text) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            lines.push(ManualLine {
                text: text.trim().to_owned(),
                level: 4,
            });
            open_block = true;
        } else if let Some(text) = trimmed.strip_prefix("> ") {
            let cont = text.trim();
            if open_block && let Some(prev) = lines.last_mut() {
                append_wrapped_text(&mut prev.text, cont);
            } else {
                lines.push(ManualLine {
                    text: cont.to_owned(),
                    level: 0,
                });
                open_block = true;
            }
        } else if open_block && let Some(prev) = lines.last_mut() {
            append_wrapped_text(&mut prev.text, trimmed);
        } else {
            lines.push(ManualLine {
                text: trimmed.to_owned(),
                level: 0,
            });
            open_block = true;
        }
    }
    for line in &mut lines {
        if line.level != 5 {
            line.text = strip_inline_markdown(&line.text);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 根 HELP-MAP.tsv：章节、标签、锚点三列，登记九语手册共用的帮助主题。
    const ROOT_HELP_MAP: &str = include_str!("../../../docs/manual-latex/user-guide/HELP-MAP.tsv");

    /// 根表登记的每个锚点都必须在注册表里解析（裁决 4951，审计 174 B1 类）。
    ///
    /// 表对表的判据只比对表与表，主题在九张表里一起丢掉也能过；这条判据直接落到
    /// `HELP_ANCHORS`，锚点没注册时帮助面板只会报“未知条目”。
    #[test]
    fn every_root_help_map_anchor_resolves() {
        let mut checked = 0usize;
        for (index, line) in ROOT_HELP_MAP.lines().enumerate() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let cells: Vec<&str> = line.split('\t').collect();
            if cells[0].trim() == "chapter" {
                continue;
            }
            assert_eq!(
                cells.len(),
                3,
                "根 HELP-MAP 第 {} 行不是三列：{line:?}",
                index + 1
            );
            let anchor = cells[2].trim();
            assert!(
                resolve_help_anchor(anchor).is_some(),
                "根 HELP-MAP 第 {} 行锚点 {anchor} 未在 HELP_ANCHORS 注册",
                index + 1
            );
            checked += 1;
        }
        assert!(
            checked >= 84,
            "根 HELP-MAP 只解析出 {checked} 行，疑似文件被截断"
        );
    }

    /// ch08 导出的两条帮助主题在注册表里各有且只有一行（裁决 4951）。
    #[test]
    fn ch08_export_anchors_resolve_once() {
        for anchor in ["export-lyrics-markers", "export-adm-metadata"] {
            let hits = HELP_ANCHORS
                .iter()
                .filter(|row| row.anchor == anchor)
                .count();
            assert_eq!(hits, 1, "锚点 {anchor} 在 HELP_ANCHORS 里出现 {hits} 次");
        }
    }

    /// 外部主题锚点快照必须与注册表逐条、逐序一致。
    ///
    /// 快照是外部工具读注册表的唯一入口：少一行意味着注册表新加的锚点没人认领，
    /// 多一行意味着注册表删掉了手册仍在链接的主题。两者都要响亮失败。
    #[test]
    fn anchor_fixture_tracks_registry() {
        const FIXTURE: &str = include_str!("../tests/fixtures/manual_anchors.txt");
        let listed: Vec<&str> = FIXTURE
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let registered: Vec<&str> = HELP_ANCHORS
            .iter()
            .filter(|row| row.status == HelpTopicStatus::External)
            .map(|row| row.anchor)
            .collect();
        assert_eq!(
            listed.len(),
            registered.len(),
            "快照 {} 行，注册表外部主题 {} 条",
            listed.len(),
            registered.len()
        );
        for (index, (got, want)) in listed.iter().zip(&registered).enumerate() {
            assert_eq!(got, want, "快照第 {} 行与注册表不一致", index + 1);
        }
    }

    /// Batch 16 #31：所有内置手册章节正文解析后不得残留原始 Markdown 标记（`**`、`` ` ``、`\_`）。
    #[test]
    fn parse_chapter_strips_raw_markdown_markers_across_all_chapters() {
        for chapter in CHAPTERS {
            let parsed = parse_chapter(chapter.markdown);
            assert!(!parsed.is_empty(), "章节 {} 不得为空", chapter.id);
            for line in &parsed {
                if line.level == 5 {
                    continue; // 代码块原文保留
                }
                assert!(
                    !line.text.contains("**"),
                    "章节 {} 残留原始加粗标记: {:?}",
                    chapter.id,
                    line.text
                );
                assert!(
                    !line.text.contains('`'),
                    "章节 {} 残留原始反引号标记: {:?}",
                    chapter.id,
                    line.text
                );
                assert!(
                    !line.text.contains("\\_"),
                    "章节 {} 残留原始转义下划线: {:?}",
                    chapter.id,
                    line.text
                );
            }
        }
        let sample = parse_chapter(
            "## 标题\n\n- **粗体** 与 `code_id` 及 [文档](https://example.com)\n  续行内容\n  - 子条目 `sub`\n",
        );
        assert_eq!(sample.len(), 3);
        assert_eq!(sample[0].level, 2);
        assert_eq!(sample[0].text, "标题");
        assert_eq!(sample[1].level, 4);
        assert_eq!(sample[1].text, "粗体 与 code_id 及 文档续行内容");
        assert_eq!(sample[2].level, 0);
        assert_eq!(sample[2].text, "    ◦ 子条目 sub");
    }
}
