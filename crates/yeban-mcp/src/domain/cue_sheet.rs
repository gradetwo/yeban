//! 舞台 cue 表导出：按显示轨序汇总 `sections` 与每一条 placement 的 cue 身份、
//! 片段名、起播点、淡入淡出与音轨电平，输出 text / CSV 文本。

use std::path::PathBuf;

use serde_json::{Value, json};

use yeban_model::{AssetHash, EntityId, YebanProjectV1};

use super::export_range::{ExportRange, SliceStats, content_end_tick_and_seconds};

/// 支持的 cue-sheet 导出格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CueSheetFormat {
    /// 人读文本。
    Text,
    /// RFC 4180 CSV（section 行 + cue 行）。
    Csv,
}

impl CueSheetFormat {
    /// 从 `yeban_export_musicxml.format` 解析；未知值返回 `None`（调用方响亮拒绝）。
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "cueSheetText" => Some(Self::Text),
            "cueSheetCsv" => Some(Self::Csv),
            _ => None,
        }
    }

    /// 落盘后缀（不含点）。
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Text => "txt",
            Self::Csv => "csv",
        }
    }

    /// 响应里的规范格式名。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Csv => "csv",
        }
    }
}

/// 一次 cue-sheet 导出的已规划文本产物。
#[derive(Debug)]
pub struct CueSheetArtifact {
    /// 已编码 UTF-8 文本。
    pub content: String,
    /// 规范格式。
    pub format: CueSheetFormat,
    /// 场景段落数（即使某段没有摆放也计入并在导出中列出）。
    pub sections: u64,
    /// 摆放（cue）条数。
    pub cues: u64,
    /// 文本 SHA-256。
    pub sha256: String,
    /// 可选落盘目标。
    pub land_path: Option<PathBuf>,
    /// 导出警告明细（孤儿 cue 等）：`warningCount` 与本数组长度一致，
    /// 每条带 code 与有界 id 披露，成因可区分（T-FIX-2020435）。
    pub warnings: Vec<Value>,
    /// 导出末 tick：全工程导出为内容末（摆放末与段落末取最大，与
    /// export_midi 与 musicxml 同一共享定义）；显式区间导出由调用方
    /// 改写为请求区间长度，内容提前结束时另加警告披露内容末端
    /// （T-FIX-2021443），不得静默截短到最后一条命中内容。
    pub end_tick: u64,
    /// `end_tick` 经 tempo map 积分的时长（秒）。
    pub duration_seconds: f64,
    /// 区间选择器（ISS-MY9ZPVUY-F1C0BF）；`None` = 全工程。
    pub range: Option<ExportRange>,
    /// 切片统计（区间外排除/裁剪计数）。
    pub slice_stats: Option<SliceStats>,
}

impl CueSheetArtifact {
    /// 工具结果的 `data` 载荷。
    #[must_use]
    pub fn data(&self) -> Value {
        let mut data = json!({
            "format": self.format.as_str(),
            "sections": self.sections,
            "cues": self.cues,
            "bytes": self.content.len(),
            "encoding": "utf-8",
            "content": self.content,
            "sha256": self.sha256,
            "readOnly": self.land_path.is_none(),
            // gain 列实为音轨电平（track.volume_db），不是 cue/clip 增益：
            // 列名已由 gainDb 改为 trackGainDb，来源与旧名在此明示，
            // 不静默改义（T-FIX-2020435）。
            "gainSource": "track.volume_db",
            "gainColumnRenamedFrom": "gainDb",
            "warningCount": self.warnings.len(),
            "warnings": self.warnings,
            "endTick": self.end_tick,
            "durationSeconds": self.duration_seconds,
        });
        if let Some(range) = &self.range {
            data["range"] = range.to_value();
        }
        if let Some(stats) = &self.slice_stats {
            data["slice"] = stats.to_value();
        }
        if let Some(path) = &self.land_path {
            data["path"] = Value::from(path.display().to_string());
            data["inline"] = Value::from(false);
            data["landed"] = Value::from(true);
        } else {
            data["inline"] = Value::from(true);
            data["landed"] = Value::from(false);
        }
        data
    }
}

struct CueRow {
    section_index: Option<usize>,
    track_index: usize,
    track_name: String,
    track_gain_db: f32,
    placement_id: EntityId,
    clip_name: String,
    start_tick: u64,
    start_seconds: f64,
    fade_in_ticks: u64,
    fade_out_ticks: u64,
    cue_number: String,
    cue_name: String,
    cue_notes: String,
    standby: bool,
}

/// Whether a user-text cell would be read as a spreadsheet formula:
/// first non-blank character is `=`, `+`, `-` or `@` (OWASP CSV
/// injection set; leading spaces/tabs/CR do not defuse it in Excel or
/// Sheets). A plain signed number (`-2`, `+3.5`) is data, not a
/// formula, and stays verbatim (T-FIX-2021317).
fn csv_formula_risk(raw: &str) -> bool {
    let trimmed = raw.trim_start_matches([' ', '\t', '\r']);
    matches!(trimmed.chars().next(), Some('=' | '+' | '-' | '@')) && trimmed.parse::<f64>().is_err()
}

fn csv_escape_with_guard(
    raw: &str,
    column: &'static str,
    guarded: &mut Vec<(&'static str, u64)>,
) -> String {
    // Formula cells get a leading apostrophe (the spreadsheet text
    // marker, hidden on display) so a shared cue sheet cannot evaluate
    // project-author text on open (T-FIX-2021317); it is counted per
    // column so the receipt can disclose the neutralization.
    let (text, fired) = if csv_formula_risk(raw) {
        (format!("'{raw}"), true)
    } else {
        (raw.to_owned(), false)
    };
    if fired {
        match guarded.iter_mut().find(|(name, _)| *name == column) {
            Some((_, count)) => *count += 1,
            None => guarded.push((column, 1)),
        }
    }
    // U+2028/U+2029 quote like \n/\r (T-FIX-2021197): a legacy field
    // carrying one must not read as an unquoted record break.
    if text.contains([',', '"', '\n', '\r', '\u{2028}', '\u{2029}']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

/// Escape user text for the text cue sheet. Backslash goes first so the
/// escapes stay reversible: `\\` is a literal backslash, `\n` / `\r` are
/// line breaks, `\|` is a literal pipe that must not be read as the
/// ` | ` field separator (T-FIX-2021050), and `\u{2028}` / `\u{2029}`
/// are the Unicode line/paragraph separators (T-FIX-2021197: write
/// validation rejects them, but legacy or hand-edited data must not
/// split one cue line in Unicode-aware readers). Every
/// user-controlled field on a cue line (number, name, clip, track,
/// section, notes) passes through here, so one cue line always splits
/// into the same field count.
fn text_escape(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\u{2028}', "\\u{2028}")
        .replace('\u{2029}', "\\u{2029}")
        .replace('|', "\\|")
}

/// 规划 cue-sheet 文本（不碰磁盘、不改工程）。
#[must_use]
pub fn plan(project: &YebanProjectV1, format: CueSheetFormat) -> CueSheetArtifact {
    let mut sections: Vec<_> = project.sections.values().collect();
    sections.sort_by_key(|section| (section.start_tick, section.id));
    let section_names: Vec<&str> = sections.iter().map(|s| s.name.as_str()).collect();

    // Cue start seconds integrate the tempo map (ISS-MY9ZEAM6-2E6B0C):
    // a fixed-bpm conversion reports tick 3840 as 2.000s when a
    // 120->60 BPM change at tick 1920 makes it 3.000s.
    let tempo = project.tempo();
    let mut rows = Vec::new();
    for (track_index, track_id) in project.display_track_ids().into_iter().enumerate() {
        let Some(track) = project.tracks.get(&track_id) else {
            continue;
        };
        for placement in track.clips.values() {
            let clip_name = project
                .clip_pool
                .get(&placement.clip_id)
                .map(|entry| entry.name.clone())
                .unwrap_or_default();
            let cue = project
                .placement_cues
                .get(&placement.id)
                .cloned()
                .unwrap_or_default();
            let section_index = sections.iter().position(|s| {
                placement.start_tick >= s.start_tick && placement.start_tick < s.end_tick
            });
            rows.push(CueRow {
                section_index,
                track_index,
                track_name: track.name.clone(),
                track_gain_db: track.volume_db,
                placement_id: placement.id,
                clip_name,
                start_tick: placement.start_tick,
                start_seconds: tempo
                    .micros_at_tick(placement.start_tick, yeban_model::PPQ)
                    .map(|micros| micros as f64 / 1_000_000.0)
                    .unwrap_or_else(|| {
                        placement.start_tick as f64 / yeban_model::PPQ as f64 * 60.0
                            / project.bpm.max(f64::EPSILON)
                    }),
                fade_in_ticks: placement.fade_in_ticks.unwrap_or(0),
                fade_out_ticks: placement.fade_out_ticks.unwrap_or(0),
                cue_number: cue.number,
                cue_name: cue.name,
                cue_notes: cue.notes,
                standby: cue.standby,
            });
        }
    }
    rows.sort_by_key(|row| (row.start_tick, row.track_index, row.placement_id));

    // Count formula-risk cells up front so the neutralization in
    // `csv_escape` is disclosed in warnings, never silent
    // (T-FIX-2021317). Text format is not a spreadsheet: no count.
    let csv_formula_cells = if format == CueSheetFormat::Csv {
        sections
            .iter()
            .filter(|section| csv_formula_risk(&section.name))
            .count()
            + rows
                .iter()
                .map(|row| {
                    [
                        row.section_index
                            .map(|index| section_names[index])
                            .unwrap_or(""),
                        &row.cue_number,
                        &row.cue_name,
                        &row.cue_notes,
                        &row.track_name,
                        &row.clip_name,
                    ]
                    .iter()
                    .filter(|cell| csv_formula_risk(cell))
                    .count()
                })
                .sum::<usize>()
    } else {
        0
    };

    let mut out = String::new();
    let mut csv_formula_guarded: Vec<(&'static str, u64)> = Vec::new();
    if format == CueSheetFormat::Csv {
        out.push_str("kind,section,sectionStartTick,sectionEndTick,cueNumber,cueName,notes,standby,track,clipName,startTick,startSeconds,fadeInTicks,fadeOutTicks,trackGainDb\n");
        for section in &sections {
            let fields = [
                "section".to_owned(),
                csv_escape_with_guard(&section.name, "section.name", &mut csv_formula_guarded),
                section.start_tick.to_string(),
                section.end_tick.to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ];
            out.push_str(&fields.join(","));
            out.push('\n');
        }
        for row in &rows {
            let section_name = row
                .section_index
                .map(|index| section_names[index])
                .unwrap_or("");
            let fields = [
                "cue".to_owned(),
                csv_escape_with_guard(section_name, "section.name", &mut csv_formula_guarded),
                row.section_index
                    .map(|index| sections[index].start_tick.to_string())
                    .unwrap_or_default(),
                row.section_index
                    .map(|index| sections[index].end_tick.to_string())
                    .unwrap_or_default(),
                csv_escape_with_guard(&row.cue_number, "cue.number", &mut csv_formula_guarded),
                csv_escape_with_guard(&row.cue_name, "cue.name", &mut csv_formula_guarded),
                csv_escape_with_guard(&row.cue_notes, "cue.notes", &mut csv_formula_guarded),
                row.standby.to_string(),
                csv_escape_with_guard(&row.track_name, "track.name", &mut csv_formula_guarded),
                csv_escape_with_guard(&row.clip_name, "clip.name", &mut csv_formula_guarded),
                row.start_tick.to_string(),
                format!("{:.3}", row.start_seconds),
                row.fade_in_ticks.to_string(),
                row.fade_out_ticks.to_string(),
                format!("{:.1}", row.track_gain_db),
            ];
            out.push_str(&fields.join(","));
            out.push('\n');
        }
    } else {
        out.push_str("Yeban Cue Sheet\n");
        out.push_str(&format!("Title: {}\n", text_escape(&project.title)));
        out.push_str(&format!("BPM: {:.3}\n", project.bpm));
        if !project.tempo_map.is_empty() {
            let points: Vec<String> = project
                .tempo_map
                .iter()
                .map(|(tick, bpm)| format!("{tick}={bpm:.3}"))
                .collect();
            out.push_str(&format!("TempoMap: {}\n", points.join(", ")));
        }
        out.push_str(&format!("Sections: {}\n", sections.len()));
        for section in &sections {
            out.push_str(&format!(
                "  - {} startTick={} endTick={}\n",
                text_escape(&section.name),
                section.start_tick,
                section.end_tick
            ));
        }
        out.push_str(&format!("Cues: {}\n", rows.len()));
        for (index, row) in rows.iter().enumerate() {
            let section_name = row
                .section_index
                .map(|idx| section_names[idx])
                .unwrap_or("");
            // Number escapes like name and notes (T-FIX-2020962): write
            // validation rejects control characters in number, but legacy
            // or hand-edited data must still keep one cue on one line.
            let number = if row.cue_number.is_empty() {
                "-".to_owned()
            } else {
                text_escape(&row.cue_number)
            };
            let name = if row.cue_name.is_empty() {
                row.clip_name.as_str()
            } else {
                row.cue_name.as_str()
            };
            out.push_str(&format!(
                "  {}. #{} | {} | clip={} | track={} | placement={} | section={} | startTick={} start={:.3}s | fadeIn={} fadeOut={} | trackGain={:.1}dB | standby={}",
                index + 1,
                number,
                text_escape(name),
                text_escape(&row.clip_name),
                text_escape(&row.track_name),
                row.placement_id,
                text_escape(section_name),
                row.start_tick,
                row.start_seconds,
                row.fade_in_ticks,
                row.fade_out_ticks,
                row.track_gain_db,
                row.standby,
            ));
            if !row.cue_notes.is_empty() {
                out.push_str(&format!(" | notes={}", text_escape(&row.cue_notes)));
            }
            out.push('\n');
        }
    }

    // 孤儿 cue 不进 cue 行，但绝不静默排除：明细点名 code、计数与有界
    // id 样本，与未合并提案警告可区分（T-FIX-2020435）。
    let mut warnings = Vec::new();
    if !csv_formula_guarded.is_empty() {
        let guarded_count: u64 = csv_formula_guarded.iter().map(|(_, count)| *count).sum();
        let columns: Vec<&str> = csv_formula_guarded.iter().map(|(name, _)| *name).collect();
        warnings.push(json!({
            "code": "cueSheetCsvFormulaNeutralized",
            "count": guarded_count,
            "columns": columns,
            "columnCounts": csv_formula_guarded
                .iter()
                .map(|(name, count)| json!({"column": name, "count": count}))
                .collect::<Vec<_>>(),
            "message": "CSV text cells beginning with = + - @ were prefixed with an apostrophe so spreadsheets do not evaluate them as formulas",
        }));
    }
    let orphan_cues = project.orphan_placement_cue_ids();
    if !orphan_cues.is_empty() {
        warnings.push(json!({
            "code": "orphanPlacementCue",
            "count": orphan_cues.len(),
            "placementIds": orphan_cues
                .iter()
                .take(8)
                .map(EntityId::to_canonical_string)
                .collect::<Vec<_>>(),
            "placementIdsTruncated": orphan_cues.len() > 8,
            "omittedPlacementIdCount": orphan_cues.len().saturating_sub(8),
            "message": "placement_cues 含指向已删摆放的孤儿 cue，已排除在 cue 表外；重新打开工程会在装载时披露并清理，保存后落盘。",
        }));
    }
    // 重复编号 cue 仍全部进表（不静默丢弃），但必须披露冲突编号与涉及
    // placementId 的有界样本，code 与 orphanPlacementCue 可区分。
    let duplicate_groups = project.duplicate_placement_cue_number_groups();
    if !duplicate_groups.is_empty() {
        let cue_count: usize = duplicate_groups
            .iter()
            .map(|group| group.placement_ids.len())
            .sum();
        let duplicate_numbers = duplicate_groups
            .iter()
            .take(8)
            .map(|group| {
                json!({
                    "number": group.number_key,
                    "placementIdCount": group.placement_ids.len(),
                    "placementIds": group.placement_ids
                        .iter()
                        .take(8)
                        .map(EntityId::to_canonical_string)
                        .collect::<Vec<_>>(),
                    "placementIdsTruncated": group.placement_ids.len() > 8,
                    "omittedPlacementIdCount": group.placement_ids.len().saturating_sub(8),
                })
            })
            .collect::<Vec<_>>();
        let mut all_placement_ids: Vec<EntityId> = duplicate_groups
            .iter()
            .flat_map(|group| group.placement_ids.iter().copied())
            .collect();
        all_placement_ids.sort();
        all_placement_ids.dedup();
        let number_sample: Vec<&str> = duplicate_groups
            .iter()
            .take(8)
            .map(|group| group.number_key.as_str())
            .collect();
        let message = format!(
            "placement cue 编号在工程内重复（trim 后 ASCII 大小写不敏感），样本：{}；cue 表仍逐条保留，请改号消歧。",
            number_sample
                .iter()
                .map(|number| format!("#{number}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        warnings.push(json!({
            "code": "duplicatePlacementCueNumber",
            "count": duplicate_groups.len(),
            "cueCount": cue_count,
            "number": duplicate_groups[0].number_key,
            "numbers": number_sample,
            "placementIds": all_placement_ids
                .iter()
                .take(8)
                .map(EntityId::to_canonical_string)
                .collect::<Vec<_>>(),
            "placementIdsTruncated": all_placement_ids.len() > 8,
            "omittedPlacementIdCount": all_placement_ids.len().saturating_sub(8),
            "duplicateNumbers": duplicate_numbers,
            "duplicateNumbersTruncated": duplicate_groups.len() > 8,
            "omittedDuplicateNumberCount": duplicate_groups.len().saturating_sub(8),
            "message": message,
        }));
    }
    if csv_formula_cells > 0 {
        warnings.push(json!({
            "code": "csvFormulaNeutralized",
            "count": csv_formula_cells,
            "message": "cue 表 CSV 中以 = + - @ 开头（可带前导空白）的用户文本单元格已加前导单引号中和，防止电子表格打开时按公式求值；工程内原文未改。",
        }));
    }
    let sha256 = AssetHash::of_bytes(out.as_bytes()).as_str().to_owned();
    let (end_tick, duration_seconds) = content_end_tick_and_seconds(project);
    CueSheetArtifact {
        sections: sections.len() as u64,
        cues: rows.len() as u64,
        content: out,
        format,
        sha256,
        land_path: None,
        warnings,
        end_tick,
        duration_seconds,
        range: None,
        slice_stats: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cue_start_seconds_integrate_the_tempo_map() {
        let mut project = yeban_model::samples::filled_project();
        project.bpm = 120.0;
        project.tempo_map.insert(1920, 60.0);
        for track in project.tracks.values_mut() {
            for placement in track.clips.values_mut() {
                placement.start_tick = 3840;
            }
        }
        // 0..1920 at 120 BPM = 1.000s; 1920..3840 at 60 BPM = 2.000s.
        let text = plan(&project, CueSheetFormat::Text);
        assert!(
            text.content.contains("startTick=3840 start=3.000s"),
            "cue seconds must integrate tempo_map: {}",
            text.content
        );
        assert!(
            text.content.contains("TempoMap: 1920=60.000"),
            "header must disclose the tempo map: {}",
            text.content
        );
        let csv = plan(&project, CueSheetFormat::Csv);
        assert!(
            csv.content.contains(",3840,3.000,"),
            "csv startSeconds must integrate tempo_map: {}",
            csv.content
        );
    }

    #[test]
    fn cue_csv_neutralizes_formula_injection_cells() {
        // T-FIX-2021317 (ISS-MYCCL30F-B12546): user text starting with
        // = + - @ (optionally after spaces) must not reach a spreadsheet
        // as a live formula; every user-controlled CSV cell (section,
        // cue number/name/notes, track, clip) is apostrophe-prefixed
        // and the neutralization is disclosed in warnings. Plain
        // signed numbers and the text format stay verbatim.
        let mut project = yeban_model::samples::filled_project();
        let (track_id, placement_id, clip_id) = project
            .tracks
            .values()
            .find_map(|track| {
                track
                    .clips
                    .values()
                    .next()
                    .map(|placement| (track.id, placement.id, placement.clip_id))
            })
            .expect("filled project has a placement");
        if let Some(track) = project.tracks.get_mut(&track_id) {
            track.name = "=2+5".to_owned();
        }
        if let Some(entry) = project.clip_pool.get_mut(&clip_id) {
            entry.name = "-2".to_owned();
        }
        for section in project.sections.values_mut() {
            section.name = "@SUM(A1)".to_owned();
            section.start_tick = 0;
            section.end_tick = u64::MAX;
        }
        project.placement_cues.insert(
            placement_id,
            yeban_model::PlacementCue {
                name: " =cmd|' /C calc'!A0".to_owned(),
                number: "=Q9".to_owned(),
                notes: "+2+5".to_owned(),
                standby: false,
            },
        );
        let csv = plan(&project, CueSheetFormat::Csv);
        for cell in [
            "'@SUM(A1)",
            "'=Q9",
            "' =cmd|' /C calc'!A0",
            "'+2+5",
            "'=2+5",
        ] {
            assert!(
                csv.content.contains(cell),
                "formula cell {cell:?} must be neutralized: {}",
                csv.content
            );
        }
        assert!(
            csv.content.contains(",-2,"),
            "plain signed number clip name stays verbatim: {}",
            csv.content
        );
        assert!(
            !csv.content.contains(",=2+5") && !csv.content.contains(",+2+5"),
            "no live formula cell may remain: {}",
            csv.content
        );
        let warning = csv
            .warnings
            .iter()
            .find(|w| w["code"] == "csvFormulaNeutralized")
            .expect("neutralization must be disclosed, not silent");
        // 2 section rows + 2 cue-row sections + number/name/notes/track.
        assert_eq!(warning["count"], 8, "warning: {warning}");
        let text = plan(&project, CueSheetFormat::Text);
        assert!(
            text.content.contains("=cmd\\|' /C calc'!A0") && !text.content.contains("' =cmd"),
            "text format is not a spreadsheet and stays verbatim: {}",
            text.content
        );
        assert!(
            text.warnings
                .iter()
                .all(|w| w["code"] != "csvFormulaNeutralized"),
            "text format must not claim CSV neutralization: {:?}",
            text.warnings
        );
    }

    #[test]
    fn cue_text_escapes_number_newline_onto_one_line() {
        // T-FIX-2020962: a cue number carrying a raw newline (legacy or
        // hand-edited project data bypassing write validation) must not
        // split one cue row into two text lines; name and notes already
        // escape, number must match.
        let mut project = yeban_model::samples::filled_project();
        let placement_id = *project
            .tracks
            .values()
            .find_map(|track| track.clips.keys().next())
            .expect("filled project has a placement");
        project.placement_cues.insert(
            placement_id,
            yeban_model::PlacementCue {
                name: "Act\nOne".to_owned(),
                number: "Q1\nQ2".to_owned(),
                notes: "standby\nGO".to_owned(),
                standby: true,
            },
        );
        let text = plan(&project, CueSheetFormat::Text);
        assert!(
            text.content.contains("#Q1\\nQ2 | Act\\nOne |"),
            "number and name must escape onto the cue line: {}",
            text.content
        );
        assert!(
            text.content.contains("notes=standby\\nGO"),
            "notes must escape onto the cue line: {}",
            text.content
        );
        assert!(
            !text.content.contains("#Q1\nQ2"),
            "raw newline in number splits the cue row: {}",
            text.content
        );
    }

    #[test]
    fn cue_text_escapes_unicode_line_separators_onto_one_line() {
        // T-FIX-2021197: U+2028/U+2029 in legacy or hand-edited cue
        // data (write validation now rejects them) must not split
        // one cue row in Unicode-aware readers; text escapes them
        // visibly, CSV quotes the field like a newline field.
        let mut project = yeban_model::samples::filled_project();
        let placement_id = *project
            .tracks
            .values()
            .find_map(|track| track.clips.keys().next())
            .expect("filled project has a placement");
        project.placement_cues.insert(
            placement_id,
            yeban_model::PlacementCue {
                name: "Act\u{2028}One".to_owned(),
                number: "Q1\u{2029}Q2".to_owned(),
                notes: "standby\u{2028}GO".to_owned(),
                standby: true,
            },
        );
        let text = plan(&project, CueSheetFormat::Text);
        assert!(
            text.content.contains("#Q1\\u{2029}Q2 | Act\\u{2028}One |"),
            "number and name separators must escape onto the cue line: {}",
            text.content
        );
        assert!(
            text.content.contains("notes=standby\\u{2028}GO"),
            "notes separator must escape onto the cue line: {}",
            text.content
        );
        assert!(
            !text.content.contains('\u{2028}') && !text.content.contains('\u{2029}'),
            "raw U+2028/U+2029 splits the cue row: {:?}",
            text.content
        );
        let csv = plan(&project, CueSheetFormat::Csv);
        assert!(
            csv.content.contains("\"Act\u{2028}One\""),
            "csv must quote a field carrying U+2028: {:?}",
            csv.content
        );
    }

    #[test]
    fn cue_text_escapes_pipe_separator_in_user_fields() {
        // T-FIX-2021050: a ` | ` inside cue name/notes (or number, clip,
        // track, section) must not forge extra fields on the cue line;
        // the line keeps its constant 11-field shape and the escape is
        // reversible (`\|` literal pipe, `\\` literal backslash). CSV
        // keeps its RFC quoting and must not gain backslash escapes.
        let mut project = yeban_model::samples::filled_project();
        project.title = "Title | T".to_owned();
        let (track_id, placement_id, clip_id) = project
            .tracks
            .values()
            .find_map(|track| {
                track
                    .clips
                    .values()
                    .next()
                    .map(|placement| (track.id, placement.id, placement.clip_id))
            })
            .expect("filled project has a placement");
        if let Some(track) = project.tracks.get_mut(&track_id) {
            track.name = "Track | A".to_owned();
        }
        if let Some(entry) = project.clip_pool.get_mut(&clip_id) {
            entry.name = "Clip | B".to_owned();
        }
        for section in project.sections.values_mut() {
            section.name = "Sec | C".to_owned();
            section.start_tick = 0;
            section.end_tick = u64::MAX;
        }
        project.placement_cues.insert(
            placement_id,
            yeban_model::PlacementCue {
                name: "Cue, \"One\" | X\\Y".to_owned(),
                number: "1|2".to_owned(),
                notes: "a | z".to_owned(),
                standby: false,
            },
        );
        let text = plan(&project, CueSheetFormat::Text);
        assert!(
            text.content.contains("Title: Title \\| T\n"),
            "title pipe must escape: {}",
            text.content
        );
        assert!(
            text.content.contains("  - Sec \\| C startTick=0"),
            "section list pipe must escape: {}",
            text.content
        );
        let cue_line = text
            .content
            .lines()
            .find(|line| line.contains("notes="))
            .expect("cue line with notes");
        let fields: Vec<&str> = cue_line.split(" | ").collect();
        assert_eq!(
            fields.len(),
            11,
            "cue line field count must stay constant: {cue_line}"
        );
        assert!(fields[0].contains("#1\\|2"), "number: {cue_line}");
        assert_eq!(fields[1], "Cue, \"One\" \\| X\\\\Y", "name: {cue_line}");
        assert_eq!(fields[2], "clip=Clip \\| B", "clip: {cue_line}");
        assert_eq!(fields[3], "track=Track \\| A", "track: {cue_line}");
        assert_eq!(fields[5], "section=Sec \\| C", "section: {cue_line}");
        assert_eq!(fields[10], "notes=a \\| z", "notes: {cue_line}");

        let csv = plan(&project, CueSheetFormat::Csv);
        assert!(
            csv.content.contains("\"Cue, \"\"One\"\" | X\\Y\""),
            "csv keeps RFC quoting with a raw pipe: {}",
            csv.content
        );
        assert!(
            !csv.content.contains("\\|"),
            "csv must not gain text escapes: {}",
            csv.content
        );
    }
    #[test]
    fn csv_formula_cells_are_neutralized_and_disclosed() {
        let mut project = yeban_model::samples::filled_project();
        let placement_id = *project
            .tracks
            .values()
            .find_map(|track| track.clips.keys().next())
            .expect("filled project has a placement");
        if let Some(section) = project.sections.values_mut().next() {
            section.name = "=1+1".to_owned();
        }
        for track in project.tracks.values_mut() {
            track.name = "+SUM(1,2)".to_owned();
        }
        for entry in project.clip_pool.values_mut() {
            entry.name = "@clip".to_owned();
        }
        project.placement_cues.insert(
            placement_id,
            yeban_model::PlacementCue {
                name: "-cmd".to_owned(),
                number: "=2+2".to_owned(),
                notes: "  +HYPERLINK(\"x\")".to_owned(),
                standby: false,
            },
        );
        let csv = plan(&project, CueSheetFormat::Csv);
        assert!(
            csv.content.contains("'=1+1") && csv.content.contains("'+SUM(1,2)"),
            "formula-leading text must be prefixed: {}",
            csv.content
        );
        assert!(
            csv.content.contains("'@clip"),
            "clip name guarded: {}",
            csv.content
        );
        assert!(
            csv.content.contains("'-cmd") && csv.content.contains("'=2+2"),
            "cue fields guarded: {}",
            csv.content
        );
        assert!(
            csv.content.contains("'  +HYPERLINK"),
            "leading-space formula guarded: {}",
            csv.content
        );
        let warning = csv
            .warnings
            .iter()
            .find(|w| w["code"] == "cueSheetCsvFormulaNeutralized")
            .expect("formula guard warning");
        assert!(
            warning["count"].as_u64().is_some_and(|n| n >= 5),
            "{warning}"
        );
        assert!(
            warning["columns"]
                .as_array()
                .is_some_and(|cols| cols.iter().any(|c| c == "cue.number")),
            "{warning}"
        );
        // The text format is not a spreadsheet surface and stays unprefixed.
        let text = plan(&project, CueSheetFormat::Text);
        assert!(!text.content.contains("'=1+1"), "{}", text.content);
    }
}
