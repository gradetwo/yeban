//! T-FIX-2003528 —— 钉住活尖上「和弦轨」的**现状**：UI 演示块 + 试听，模型层无实体。
//!
//! ## 为什么是这份判据（前提核查结论）
//!
//! 任务要核对「和弦轨创建 → 编辑 → 保存重开 → MIDI 导出」的音高/时值一致性。
//! 活尖 `87fa99d3` 逐处核查结果（详见交付回执）：
//!
//! - 编曲区的「全局和弦轨」是 `ui/arrangement.slint` 里 **5 块硬编码演示**，
//!   `TouchArea` 只调 `audition-chord(...)`，没有输入/编辑/存盘通路；
//! - `crates/yeban-model/src/project.rs` 无 `chord_track` / `ChordTrack` 字段，
//!   `src/export_midi.rs` 也不认识 chord —— **没有可被创建/编辑/重开/导出的对象**；
//! - 状态栏 `chord` 格恒为 `"(none)"`，是**故意不译的能力缺口标记**
//!   （`tests/status_bar_honesty.rs` 判据①③④守着，且是 D24 字体 tofu 对照样本）。
//!
//! 因此本票所述缺口在活尖**不成立**，不能硬造修复。按任务纪律落一条能钉住现状的判据：
//! 谁若把和弦轨做成半接线的假功能（例如只加 UI 编辑不加持久化，或给 `(none)` 套 `@tr`），
//! 本文件会先红。本文件是**纯源码扫描 + 纯逻辑**，不装配 Slint 平台。

use std::path::PathBuf;

fn repo_file(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn read(relative: &str) -> String {
    let path = repo_file(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读 {relative} 失败（前提已漂移）: {e}"))
}

/// 编曲区 5 块和弦演示；文案里的罗马数字逐字钉住（改动必须先裁决）。
const DEMO_SYMBOLS: [&str; 5] = ["Cm9", "AbMaj7", "Fm11", "G7#9", "Cm11"];
const DEMO_LABELS: [&str; 5] = [
    "Cm9 (i9)",
    "AbMaj7 (VI7)",
    "Fm11 (iv11)",
    "G7#9 (V7#9)",
    "Cm11 (i11)",
];

/// ① 和弦轨是**试听专用演示**：5 块、固定符号、固定文案，没有第二套数据源。
#[test]
fn chord_lane_is_audition_only_fixed_demo_data() {
    let src = read("ui/arrangement.slint");
    let auditions: Vec<&str> = src
        .match_indices("audition-chord(\"")
        .map(|(i, _)| {
            let rest = &src[i + "audition-chord(\"".len()..];
            let end = rest.find('"').expect("和弦符号字符串必须有闭引号");
            &rest[..end]
        })
        .collect();
    assert_eq!(
        auditions, DEMO_SYMBOLS,
        "和弦轨试听块必须恰好是这 5 个符号（新增/改名 ⇒ 先裁决再改本表）"
    );
    for label in DEMO_LABELS {
        assert!(
            src.contains(&format!("text: \"{label}\";")),
            "演示文案 `{label}` 不在 arrangement.slint（显示与试听可能已分叉）"
        );
    }
}

/// ② 五个演示符号的**音级读数**由 `host.rs` 的 `chord_pitch_tests` 钉住
/// （`chord_lane_demo_labels_match_pitch_classes`）。这里做源码级对账：
/// 标签改名或音级表被删 ⇒ 本判据先红。
///
/// ⚠ 独立发现（写进回执，不在本单扩权修）：`yeban_theory::chord::Chord::from_symbol`
/// **不接受** `AbMaj7` / `Fm11` / `G7#9` / `Cm11` 这些后缀（`ChordQualityUnknown`）；
/// UI 标签与试听走的是 `host.rs` 自带解析器，不走 theory。两者口径不同属既有形状，
/// 本文件不假装 theory 能解析它们。
#[test]
fn demo_chord_pitch_classes_are_pinned_in_host() {
    let host = read("src/host.rs");
    assert!(
        host.contains("fn chord_lane_demo_labels_match_pitch_classes()"),
        "host.rs 的音级判据被删 ⇒ 演示标签无人校验"
    );
    for symbol in DEMO_SYMBOLS {
        assert!(
            host.contains(&format!("pitch_classes(\"{symbol}\")")),
            "host.rs 不再校验演示符号 `{symbol}`"
        );
    }
    for expected in [
        "vec![0, 3, 7, 10, 2]",
        "vec![8, 0, 3, 7]",
        "vec![5, 8, 0, 3, 7, 10]",
        "vec![7, 11, 2, 5, 10]",
        "vec![0, 3, 7, 10, 2, 5]",
    ] {
        assert!(
            host.contains(expected),
            "host.rs 的音级期望 `{expected}` 被改 ⇒ 先裁决再改本表"
        );
    }
}

/// ③ 模型与 MIDI 导出层没有 chord-track 实体 ⇒ 「创建/编辑/保存重开/导出」无从谈起。
#[test]
fn no_persistent_chord_track_and_no_midi_chord_handling() {
    let model = read("../yeban-model/src/project.rs");
    let midi = read("src/export_midi.rs");
    for needle in ["chord_track", "ChordTrack", "chordTrack", "chord_tracks"] {
        assert!(
            !model.contains(needle),
            "project.rs 出现 `{needle}` ⇒ 和弦轨已落模型，本判据的前提需重审"
        );
    }
    assert!(
        !midi.to_ascii_lowercase().contains("chord"),
        "export_midi.rs 出现 chord ⇒ 和弦轨已接入 MIDI 导出，本判据的前提需重审"
    );
}

/// ④ `(none)` 是能力缺口标记，**不是未译文案**：保持 ASCII 字面、不套 `@tr`、
/// 不进任何 `.po`；改它要先撤销 `status_bar_honesty.rs` 的 D24 对照口径。
#[test]
fn status_bar_chord_gap_marker_stays_ascii_and_untranslated() {
    let bar = read("ui/status_bar.slint");
    assert!(
        bar.contains("in property <string> chord: \"(none)\";"),
        "状态栏 chord 格必须仍是 `(none)` 能力缺口标记"
    );
    assert!(
        !bar.contains("@tr(\"(none)\")"),
        "`(none)` 不得套 @tr（它是 D24 字体对照样本，不是待译文案）"
    );
    let po_dir = repo_file("translations");
    let mut checked = 0usize;
    for locale in [
        "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ] {
        let po = po_dir.join(locale).join("LC_MESSAGES/yeban-app.po");
        let text = std::fs::read_to_string(&po).unwrap_or_else(|e| panic!("读 {:?}: {e}", po));
        assert!(
            !text.contains("msgid \"(none)\""),
            "{locale} 的 .po 含 `(none)` 译文条目 ⇒ 缺口标记被误当待译文案"
        );
        checked += 1;
    }
    assert_eq!(checked, 8, "八语 .po 必须全部扫到（防止扫描域静默缩水）");
}
