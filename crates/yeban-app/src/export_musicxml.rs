//! ISS 系：MusicXML **导出**的应用侧接线（工程 → 分数 → `.musicxml` 文本）。
//!
//! 写出器住在 `yeban-midi`（[`yeban_midi::musicxml_export::export_musicxml`]）；
//! 本模块只做"模型音符 → 写出侧分数"的一段，⛔ 不复制写出逻辑。
//!
//! ## 口径
//!
//! - 只导出**音符轨**：`TrackKind::Midi` 的 MIDI 摆放逐音符摊到同一部件；
//!   音频轨 / 音频摆放在报告里计数跳过（⛔ 不静默）。
//! - 音符时间 = `摆放.start_tick + 音符.start_tick`（960 PPQ，与内部时钟一致）。
//! - 循环摆放**不展开**：只导出第一遍，按 `loop-not-unrolled` 计数。
//! - 静音摆放跳过并计数；主总线轨跳过并计数。
//! - 表现力字段（概率 / 连击 / 微时值 / 滑音 / 弯音 / 歌词）进报告计数
//!   （MusicXML 第一期不表达这些）。
//! - 速度：`bpm` 落在 tick 0，`tempo_map` 逐 tick 输出；拍号：`time_signature` 落在 tick 0，
//!   `time_signature_map` 逐 tick 输出。

use std::collections::BTreeMap;
use std::path::Path;

use yeban_midi::midi::MidiTempo;
use yeban_midi::musicxml::{MusicXmlNote, MusicXmlPart};
use yeban_midi::musicxml_export::{
    ExportTimeSignature, MusicXmlExport, MusicXmlExportScore, export_musicxml,
};
use yeban_model::{ClipContent, TrackKind, YebanProjectV1};

/// 工程里**不能**进 MusicXML 的项 ⇒ 次数（与写出器报告合并后返回）。
type Counts = BTreeMap<String, u64>;

fn count(counts: &mut Counts, reason: &str) {
    *counts.entry(reason.to_owned()).or_insert(0) += 1;
}

/// BPM → 每四分音符微秒（与导入侧 `mpqn = round(60_000_000 / bpm)` 同一条口径）。
fn bpm_to_mpqn(bpm: f64) -> u32 {
    (60_000_000.0 / bpm).round().clamp(1.0, 16_777_215.0) as u32
}

/// 把工程摊成写出侧分数；同时给出被跳过的项计数。
#[must_use]
pub fn project_to_export_score(project: &YebanProjectV1) -> (MusicXmlExportScore, Counts) {
    let mut counts: Counts = BTreeMap::new();

    let signature = project.time_signature;
    let mut tempos = vec![MidiTempo {
        tick: 0,
        microseconds_per_quarter: Some(bpm_to_mpqn(project.bpm)),
        numerator: Some(signature.numerator),
        denominator_pow2: Some(signature.denominator.trailing_zeros() as u8),
    }];
    for (tick, bpm) in &project.tempo_map {
        if *tick == 0 {
            count(&mut counts, "tempo-map-at-zero-ignored");
            continue;
        }
        tempos.push(MidiTempo {
            tick: *tick,
            microseconds_per_quarter: Some(bpm_to_mpqn(*bpm)),
            numerator: None,
            denominator_pow2: None,
        });
    }
    for (tick, signature) in &project.time_signature_map {
        if *tick == 0 {
            count(&mut counts, "time-signature-map-at-zero-ignored");
            continue;
        }
        tempos.push(MidiTempo {
            tick: *tick,
            microseconds_per_quarter: None,
            numerator: Some(signature.numerator),
            denominator_pow2: Some(signature.denominator.trailing_zeros() as u8),
        });
    }

    let mut parts: Vec<MusicXmlPart> = Vec::new();
    for track_id in project.display_track_ids() {
        let Some(track) = project.tracks.get(&track_id) else {
            count(&mut counts, "track-missing");
            continue;
        };
        if track.kind == TrackKind::Master {
            if !track.clips.is_empty() {
                count(&mut counts, "master-track-clips-not-exported");
            }
            continue;
        }
        if track.kind == TrackKind::Audio {
            count(&mut counts, "audio-track-not-exported");
            continue;
        }

        let mut notes: Vec<MusicXmlNote> = Vec::new();
        for placement in track.clips.values() {
            if placement.muted {
                count(&mut counts, "muted-placement-skipped");
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                count(&mut counts, "missing-clip-pool-entry");
                continue;
            };
            match &entry.content {
                ClipContent::Midi {
                    notes: source_notes,
                } => {
                    if placement.loop_config.enabled {
                        count(&mut counts, "loop-not-unrolled");
                    }
                    for note in source_notes.values() {
                        if note.probability.is_some() {
                            count(&mut counts, "note-probability-not-exported");
                        }
                        if note.ratchet.is_some_and(|value| value > 1) {
                            count(&mut counts, "note-ratchet-not-exported");
                        }
                        if note.micro_timing_ticks.is_some_and(|value| value != 0) {
                            count(&mut counts, "note-micro-timing-not-exported");
                        }
                        if note.slide.is_some() {
                            count(&mut counts, "note-slide-not-exported");
                        }
                        if !note.pitch_bend_curve.is_empty() {
                            count(&mut counts, "note-pitch-bend-not-exported");
                        }
                        if note.syllable.is_some() || !note.phonemes.is_empty() {
                            count(&mut counts, "note-lyrics-not-exported");
                        }
                        notes.push(MusicXmlNote {
                            key: note.pitch,
                            velocity: note.velocity,
                            start_tick: placement.start_tick.saturating_add(note.start_tick),
                            duration_ticks: note.duration_ticks,
                            voice: 1,
                            staff: 1,
                        });
                    }
                }
                ClipContent::Audio { .. } => {
                    count(&mut counts, "audio-clip-not-exported");
                }
            }
        }
        if notes.is_empty() {
            continue;
        }
        parts.push(MusicXmlPart {
            id: format!("P{}", parts.len() + 1),
            name: track.name.clone(),
            notes,
        });
    }

    let score = MusicXmlExportScore {
        title: project.title.clone(),
        composer: (!project.author.trim().is_empty()).then(|| project.author.clone()),
        divisions: yeban_midi::musicxml_export::DEFAULT_DIVISIONS,
        time_signature: ExportTimeSignature {
            numerator: signature.numerator,
            denominator: signature.denominator,
        },
        tempos,
        parts,
    };
    (score, counts)
}

/// 工程 → MusicXML 文本（含报告）。
///
/// # Errors
///
/// 结构与拍号参数非法时返回可读原因（见 [`yeban_midi::musicxml_export::MusicXmlExportError`]）。
pub fn export_project_musicxml(project: &YebanProjectV1) -> Result<MusicXmlExport, String> {
    let (score, skipped) = project_to_export_score(project);
    let mut export =
        export_musicxml(&score).map_err(|error| format!("写出 MusicXML 失败: {error}"))?;
    for (reason, occurrences) in skipped {
        *export.report.unsupported.entry(reason).or_insert(0) += occurrences;
    }
    Ok(export)
}

/// 工程 → `.musicxml` 文件（UTF-8）。
///
/// # Errors
///
/// 写出失败 / 落盘失败时返回可读原因；⛔ 不静默降级成空文件。
pub fn write_project_musicxml(
    project: &YebanProjectV1,
    path: &Path,
) -> Result<MusicXmlExport, String> {
    let export = export_project_musicxml(project)?;
    std::fs::write(path, export.xml.as_bytes())
        .map_err(|error| format!("写入 `{}` 失败: {error}", path.display()))?;
    Ok(export)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_midi::musicxml::parse_musicxml;

    #[test]
    fn filled_project_roundtrips_pitch_and_duration() {
        let project = yeban_model::samples::filled_project();
        let export = export_project_musicxml(&project).expect("导出");
        let parsed = parse_musicxml(export.xml.as_bytes()).expect("回读");

        let mut source: Vec<(u8, u64)> = Vec::new();
        for track in project.tracks.values() {
            for placement in track.clips.values() {
                if placement.muted {
                    continue;
                }
                let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                    continue;
                };
                if let ClipContent::Midi { notes } = &entry.content {
                    for note in notes.values() {
                        source.push((note.pitch, note.duration_ticks));
                    }
                }
            }
        }
        let mut exported: Vec<(u8, u64)> = parsed
            .parts
            .iter()
            .flat_map(|part| part.notes.iter())
            .map(|note| (note.key, note.duration_ticks))
            .collect();
        source.sort_unstable();
        exported.sort_unstable();
        assert_eq!(source, exported, "音高与时值必须逐条一致");
        assert!(!exported.is_empty(), "样例工程应当有音符");
        assert!(export.report.parts >= 1);
    }

    #[test]
    fn expressive_fields_are_counted() {
        let mut project = yeban_model::samples::filled_project();
        // 给第一个 MIDI 音符挂上弯音曲线与滑音，导出报告必须点名。
        'outer: for track in project.tracks.values_mut() {
            for placement in track.clips.values() {
                let Some(entry) = project.clip_pool.get_mut(&placement.clip_id) else {
                    continue;
                };
                if let ClipContent::Midi { notes } = &mut entry.content {
                    if let Some(note) = notes.values_mut().next() {
                        note.pitch_bend_curve = vec![(0, 0), (480, 120)];
                        break 'outer;
                    }
                }
            }
        }
        let export = export_project_musicxml(&project).expect("导出");
        assert_eq!(
            export
                .report
                .unsupported
                .get("note-pitch-bend-not-exported"),
            Some(&1)
        );
    }
}
