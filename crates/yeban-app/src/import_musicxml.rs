//! ISS-MX333F5Y-EBB0D5：MusicXML / `.mxl` → 工程音符的**最小导入接线**。
//!
//! 解析层住在 `yeban-midi`（`parse_musicxml` / `parse_mxl`，97 条判据已存在）；
//! 本模块只做应用侧的"文件 → 已解析分数 → 模型音符"一段，⛔ 不复制解析逻辑。

use std::path::Path;

use yeban_midi::musicxml::MusicXmlScore;
use yeban_model::{EntityId, MidiNote};

/// 读文件并按扩展名选 `.mxl`（zip 容器）或 `.musicxml`（纯 XML）解析。
///
/// # Errors
///
/// 读盘失败 / 解析失败时返回可读原因；⛔ 不静默降级成空谱。
pub fn read_score(path: &Path) -> Result<MusicXmlScore, String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("读取 `{}` 失败: {error}", path.display()))?;
    let is_mxl = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mxl"));
    if is_mxl {
        yeban_midi::mxl::parse_mxl(&bytes)
            .map_err(|error| format!("解析 `{}` 的 MXL 容器失败: {error}", path.display()))
    } else {
        yeban_midi::musicxml::parse_musicxml(&bytes)
            .map_err(|error| format!("解析 `{}` 失败: {error}", path.display()))
    }
}

/// 把已解析分数按部件顺序摊成模型音符（960 PPQ 原样、力度原样）。
#[must_use]
pub fn score_to_notes(score: &MusicXmlScore) -> Vec<MidiNote> {
    score
        .parts
        .iter()
        .flat_map(|part| part.notes.iter())
        .map(|note| {
            let mut midi = MidiNote::new(
                EntityId::new(),
                note.start_tick,
                note.key,
                note.duration_ticks,
            );
            midi.velocity = note.velocity;
            midi.channel = None;
            midi
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn score_to_notes_keeps_pitch_and_tick() {
        let xml = br#"<?xml version="1.0" encoding="utf-8"?>
<score-partwise><part-list><score-part id="P1"><part-name>P</part-name></score-part></part-list>
<part id="P1"><measure number="1"><attributes><divisions>1</divisions></attributes>
<note><pitch><step>C</step><octave>4</octave></pitch><duration>2</duration><type>half</type></note>
</measure></part></score-partwise>"#;
        let score = yeban_midi::musicxml::parse_musicxml(xml).expect("解析");
        let notes = score_to_notes(&score);
        assert_eq!(notes.len(), 1, "必须摊出一条音符");
        assert_eq!(notes[0].pitch, 60, "C4 = 60");
        assert_eq!(notes[0].start_tick, 0);
        assert_eq!(
            notes[0].duration_ticks,
            2 * 960,
            "divisions=1 ⇒ 2 拍 = 1920 tick"
        );
    }
}
