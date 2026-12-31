//! 歌词轨：工程里的歌词时间轴与 LRC 编解码。

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error::ModelError;
use crate::ids::PPQ;
use crate::project::YebanProjectV1;
use crate::time_math::TempoMap;

/// 歌词时间轴的一行：一个 LRC 行。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LyricLine {
    /// 起始 tick (960 PPQ 整数时钟，绝不用浮点)。
    pub start_tick: u64,
    /// 整行词；空串非法（见 [`validate_lyrics`]）。
    pub text: String,
}

/// 校验一条歌词时间轴（结构不变量，与 `MidiNote::validate` 同一条纪律）。
pub fn validate_lyrics(lines: &[LyricLine]) -> Result<(), ModelError> {
    let mut previous: Option<u64> = None;
    for line in lines {
        if line.start_tick > crate::project::MAX_TIMELINE_TICK {
            return Err(ModelError::TimelineTickOutOfRange {
                field: "lyrics.start_tick",
                value: line.start_tick,
                max: crate::project::MAX_TIMELINE_TICK,
            });
        }
        if line.text.is_empty() {
            return Err(ModelError::LyricTextEmpty {
                start_tick: line.start_tick,
            });
        }
        if let Some(previous) = previous
            && line.start_tick <= previous
        {
            return Err(ModelError::LyricStartNotAscending {
                previous,
                start_tick: line.start_tick,
            });
        }
        previous = Some(line.start_tick);
    }
    Ok(())
}

/// 秒数 ⇒ LRC 时间戳 `mm:ss.cc`（厘秒四舍五入）。
fn format_lrc_timestamp(seconds: f64) -> Option<String> {
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let total_centis = (seconds * 100.0).round();
    if total_centis > u64::MAX as f64 {
        return None;
    }
    let total_centis = total_centis as u64;
    Some(format!(
        "{:02}:{:02}.{:02}",
        total_centis / 6000,
        (total_centis % 6000) / 100,
        total_centis % 100
    ))
}

/// 头标签与行文本里的换行符会劈开 LRC 行结构 ⇒ 换成空格（其余字符原样保留）。
fn sanitize_lrc_text(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

/// 分行间隔（tick）：同一摆放内，相邻音节出现的间隔不超过它时合成一行。
pub const LYRIC_LINE_GAP_TICKS: u64 = PPQ;

/// 导出用的汇聚歌词行：时间轴行 + 音符音节汇聚行（设计见
pub fn converged_lyric_lines(project: &YebanProjectV1) -> Result<Vec<LyricLine>, ModelError> {
    let any_clip_solo = project.any_clip_solo();
    let mut derived: Vec<LyricLine> = Vec::new();
    for track_id in project.display_track_ids() {
        let track = some_or_continue!(project.tracks.get(&track_id));
        let mut placements: Vec<&crate::project::ClipPlacement> = track.clips.values().collect();
        placements.sort_by_key(|placement| (placement.start_tick, placement.id));
        for placement in placements {
            if !YebanProjectV1::placement_is_audible_with(placement, any_clip_solo) {
                continue;
            }
            let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
            let notes = some_or_continue!(entry.content.notes());
            let mut occurrences: Vec<(u64, u64, String, crate::ids::EntityId)> = Vec::new();
            for note in notes.values() {
                let raw = some_or_continue!(&note.syllable);
                let text = raw.trim();
                if text.is_empty() {
                    continue;
                }
                let remaining = crate::loop_plan::MAX_MATERIALIZED_NOTE_COPIES
                    .saturating_sub(occurrences.len());
                let batch =
                    placement.note_copies_limited(note.start_tick, note.duration_ticks, remaining);
                if batch.omitted > 0 {
                    return Err(ModelError::LoopExpansionTooLarge {
                        copies: batch.copies.len() as u64 + batch.omitted,
                        limit: crate::loop_plan::MAX_MATERIALIZED_NOTE_COPIES,
                    });
                }
                for (copy_start, copy_duration) in batch.copies {
                    let tick = placement.start_tick.saturating_add(copy_start);
                    occurrences.push((
                        tick,
                        tick.saturating_add(copy_duration),
                        text.to_owned(),
                        note.id,
                    ));
                }
            }
            occurrences.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.3.cmp(&b.3)));
            let mut current: Option<LyricLine> = None;
            let mut previous_end: u64 = 0;
            for (tick, end, text, _) in occurrences {
                match &mut current {
                    None => {
                        current = Some(LyricLine {
                            start_tick: tick,
                            text,
                        });
                    }
                    Some(line) if tick <= previous_end.saturating_add(LYRIC_LINE_GAP_TICKS) => {
                        line.text.push(' ');
                        line.text.push_str(&text);
                    }
                    Some(_) => {
                        if let Some(finished) = current.take() {
                            derived.push(finished);
                        }
                        current = Some(LyricLine {
                            start_tick: tick,
                            text,
                        });
                    }
                }
                previous_end = end;
            }
            if let Some(finished) = current.take() {
                derived.push(finished);
            }
        }
    }
    let timeline_ticks: std::collections::BTreeSet<u64> =
        project.lyrics.iter().map(|line| line.start_tick).collect();
    derived.retain(|line| !timeline_ticks.contains(&line.start_tick));
    let mut merged: Vec<(LyricLine, u8)> = project
        .lyrics
        .iter()
        .cloned()
        .map(|line| (line, 0))
        .chain(derived.into_iter().map(|line| (line, 1)))
        .collect();
    merged.sort_by_key(|(line, priority)| (line.start_tick, *priority));
    Ok(merged.into_iter().map(|(line, _)| line).collect())
}

/// 汇聚歌词行 ⇒ LRC 文本（[`lyrics_to_lrc`] 的汇聚版，格式口径逐字相同）。
pub fn lyrics_to_lrc_converged(
    project: &YebanProjectV1,
    total_seconds: Option<f64>,
) -> Result<String, ModelError> {
    let lines = converged_lyric_lines(project)?;
    render_lrc(project, &lines, total_seconds)
}

/// 工程的歌词时间轴 ⇒ LRC 文本。
pub fn lyrics_to_lrc(
    project: &YebanProjectV1,
    total_seconds: Option<f64>,
) -> Result<String, ModelError> {
    render_lrc(project, &project.lyrics, total_seconds)
}

/// 一组歌词行 ⇒ LRC 文本（[`lyrics_to_lrc`] 与 [`lyrics_to_lrc_converged`] 共用）。
fn render_lrc(
    project: &YebanProjectV1,
    lines: &[LyricLine],
    total_seconds: Option<f64>,
) -> Result<String, ModelError> {
    if let Some(seconds) = total_seconds
        && (!seconds.is_finite() || seconds < 0.0)
    {
        return Err(ModelError::non_finite("lyrics.total_seconds", seconds));
    }
    let tempo = project.tempo();
    let sample_rate = project.audio_config.sample_rate.hz();
    let mut out = String::new();
    out.push_str(&format!("[ti:{}]\n", sanitize_lrc_text(&project.title)));
    if !project.author.is_empty() {
        out.push_str(&format!("[ar:{}]\n", sanitize_lrc_text(&project.author)));
    }
    out.push_str("[by:Yeban]\n");
    if let Some(seconds) = total_seconds {
        let stamp = format_lrc_timestamp(seconds)
            .ok_or(ModelError::LyricTimeConversionFailed { tick: 0 })?;
        out.push_str(&format!("[length:{stamp}]\n"));
    }
    out.push_str("[offset:0]\n");
    out.push('\n');
    for line in lines {
        let frames = tempo
            .frames_at_tick(line.start_tick, PPQ, sample_rate)
            .ok_or(ModelError::LyricTimeConversionFailed {
                tick: line.start_tick,
            })?;
        if frames == u64::MAX {
            return Err(ModelError::LyricTimeConversionFailed {
                tick: line.start_tick,
            });
        }
        #[allow(clippy::cast_precision_loss)]
        let seconds = frames as f64 / sample_rate as f64;
        let stamp = format_lrc_timestamp(seconds).ok_or(ModelError::LyricTimeConversionFailed {
            tick: line.start_tick,
        })?;
        out.push_str(&format!("[{stamp}]{}\n", sanitize_lrc_text(&line.text)));
    }
    Ok(out)
}

/// LRC 解析失败（输入文件属于不可信输入，一律返回 `Result`，绝不 panic）。
#[derive(Debug, Error, PartialEq, Eq)]
pub enum LyricParseError {
    /// 时间戳标签格式不对（应为 `[mm:ss.cc]`，秒 < 60、厘秒恰好 2 位）。
    #[error("第 {line} 行时间戳格式不对（应为 [mm:ss.cc]），原文: {text}")]
    BadTimestamp {
        /// 行号（1 起）。
        line: usize,
        /// 该行原文。
        text: String,
    },
    /// 非空行没有任何时间戳标签（词没有落点，放不进时间轴）。
    #[error("第 {line} 行没有时间戳，歌词行必须带时间: {text}")]
    LineWithoutTimestamp {
        /// 行号（1 起）。
        line: usize,
        /// 该行原文。
        text: String,
    },
    /// `[offset:毫秒]` 把某行时间戳移成了负数。
    #[error("第 {line} 行时间戳被 [offset:{offset_ms}] 移成负数")]
    NegativeTimestamp {
        /// 行号（1 起）。
        line: usize,
        /// 该文件声明的 offset（毫秒）。
        offset_ms: i64,
    },
    /// 秒数换算不成 tick（病态 BPM / 采样率，或时间大到溢出）。
    #[error("第 {line} 行秒数换算成 tick 失败")]
    TimeConversionFailed {
        /// 行号（1 起）。
        line: usize,
    },
    /// 带时间戳的歌词行正文为空（会被静默丢弃 ⇒ 改为响亮拒绝）。
    #[error("第 {line} 行只有时间戳没有歌词文本: {text}")]
    EmptyText {
        /// 行号（1 起）。
        line: usize,
        /// 该行原文。
        text: String,
    },
    /// 增强 LRC 行内逐字时间戳（`<mm:ss.xx>`）当前不支持，拒绝按字面保存。
    #[error("第 {line} 行含增强 LRC 逐字时间戳（<mm:ss.xx>），当前不支持: {text}")]
    EnhancedWordTimestamps {
        /// 行号（1 起）。
        line: usize,
        /// 该行原文。
        text: String,
    },
}

/// `[mm:ss.cc]` ⇒ 秒数（严格口径：分任意位数字、秒恰好 2 位且 < 60、厘秒恰好 2 位）。
fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let (minutes, rest) = tag.split_once(':')?;
    if minutes.is_empty() || !minutes.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let (seconds, centis) = rest.split_once('.')?;
    if seconds.len() != 2
        || centis.len() != 2
        || !seconds.bytes().all(|byte| byte.is_ascii_digit())
        || !centis.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let minutes: f64 = minutes.parse().ok()?;
    let seconds: f64 = seconds.parse().ok()?;
    let centis: f64 = centis.parse().ok()?;
    if seconds >= 60.0 {
        return None;
    }
    let total = minutes * 60.0 + seconds + centis / 100.0;
    total.is_finite().then_some(total)
}

/// 歌词正文里是否含增强 LRC 的逐字时间戳（`<mm:ss.xx>`）。
fn lrc_has_enhanced_word_timestamp(text: &str) -> bool {
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('>') else {
            return false;
        };
        if parse_lrc_timestamp(&rest[..end]).is_some() {
            return true;
        }
        rest = &rest[end + 1..];
    }
    false
}

/// 先扫全文件的 `[offset:毫秒]`（标准 LRC 的 offset 作用于整首，且后出现的标签
/// 不能只偏移其后的行）。
fn parse_lrc_global_offset(text: &str) -> Result<i64, LyricParseError> {
    let mut offset_ms = 0_i64;
    for (index, raw) in text.lines().enumerate() {
        let mut rest = raw.trim();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(close) = stripped.find(']') else {
                break;
            };
            let tag = &stripped[..close];
            rest = stripped[close + 1..].trim_start();
            if let Some(value) = tag.strip_prefix("offset:") {
                offset_ms =
                    value
                        .trim()
                        .parse::<i64>()
                        .map_err(|_| LyricParseError::BadTimestamp {
                            line: index + 1,
                            text: raw.to_owned(),
                        })?;
            }
        }
    }
    Ok(offset_ms)
}

/// LRC 文本 ⇒ 歌词时间轴（[`lyrics_to_lrc`] 的逆方向）。
pub fn parse_lrc(
    text: &str,
    tempo: &TempoMap,
    sample_rate: u32,
) -> Result<Vec<LyricLine>, LyricParseError> {
    let offset_ms = parse_lrc_global_offset(text)?;
    let mut lines: Vec<LyricLine> = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let mut rest = raw.trim();
        if rest.is_empty() {
            continue;
        }
        let mut stamps: Vec<f64> = Vec::new();
        let mut saw_tag = false;
        while let Some(stripped) = rest.strip_prefix('[') {
            let close = some_or_return!(
                stripped.find(']'),
                Err(LyricParseError::BadTimestamp {
                    line: line_no,
                    text: raw.to_owned(),
                })
            );
            let tag = &stripped[..close];
            saw_tag = true;
            rest = stripped[close + 1..].trim_start();
            if let Some(seconds) = parse_lrc_timestamp(tag) {
                stamps.push(seconds);
            } else if tag.bytes().next().is_some_and(|byte| byte.is_ascii_digit()) {
                return Err(LyricParseError::BadTimestamp {
                    line: line_no,
                    text: raw.to_owned(),
                });
            } else if tag.starts_with("offset:") {
                // 已由 parse_lrc_global_offset 在解析歌词前统一读取。
            }
        }
        if !saw_tag {
            return Err(LyricParseError::LineWithoutTimestamp {
                line: line_no,
                text: raw.to_owned(),
            });
        }
        if stamps.is_empty() {
            continue;
        }
        let lyric = rest.trim();
        if lyric.is_empty() {
            return Err(LyricParseError::EmptyText {
                line: line_no,
                text: raw.to_owned(),
            });
        }
        if lrc_has_enhanced_word_timestamp(lyric) {
            return Err(LyricParseError::EnhancedWordTimestamps {
                line: line_no,
                text: raw.to_owned(),
            });
        }
        for seconds in stamps {
            #[allow(clippy::cast_precision_loss)]
            let shifted = seconds + offset_ms as f64 / 1000.0;
            if shifted < 0.0 {
                return Err(LyricParseError::NegativeTimestamp {
                    line: line_no,
                    offset_ms,
                });
            }
            #[allow(clippy::cast_precision_loss)]
            let frames = (shifted * sample_rate as f64).round();
            if !frames.is_finite() || frames < 0.0 || frames > u64::MAX as f64 {
                return Err(LyricParseError::TimeConversionFailed { line: line_no });
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let tick = tempo
                .ticks_at_frame(frames as u64, PPQ, sample_rate)
                .ok_or(LyricParseError::TimeConversionFailed { line: line_no })?;
            lines.push(LyricLine {
                start_tick: tick,
                text: lyric.to_owned(),
            });
        }
    }
    lines.sort_by_key(|line| line.start_tick);
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn tempo() -> TempoMap {
        TempoMap::new(120.0, BTreeMap::new())
    }

    #[test]
    fn empty_timestamped_line_is_rejected_loudly() {
        let error = parse_lrc("[00:01.00]\n[00:02.00]hello", &tempo(), 48_000)
            .expect_err("带时间戳但没有文本的行不得静默丢弃");
        assert!(
            matches!(error, LyricParseError::EmptyText { line: 1, .. }),
            "{error}"
        );
    }

    #[test]
    fn enhanced_word_timestamps_are_rejected_instead_of_stored_literally() {
        let error = parse_lrc("[00:01.00]<00:01.50>hel<00:02.00>lo", &tempo(), 48_000)
            .expect_err("增强 LRC 内联时间戳不得按字面存进歌词");
        assert!(
            matches!(
                error,
                LyricParseError::EnhancedWordTimestamps { line: 1, .. }
            ),
            "{error}"
        );
    }

    #[test]
    fn offset_applies_to_lines_before_the_offset_tag_too() {
        let lines = parse_lrc(
            "[00:01.00]first\n[00:02.00]second\n[offset:500]",
            &tempo(),
            48_000,
        )
        .expect("合法 LRC");
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].start_tick > 0,
            "positive offset must be applied globally, including earlier lines"
        );
        assert_eq!(
            lines[0].start_tick, 2_880,
            "1.5s @120bpm = 3 quarters = 2880 ticks"
        );
        assert_eq!(
            lines[1].start_tick, 4_800,
            "2.5s @120bpm = 5 quarters = 4800 ticks"
        );
    }

    #[test]
    fn offset_after_lines_no_longer_only_shifts_later_lines() {
        let lines = parse_lrc("[offset:500]\n[00:01.00]only", &tempo(), 48_000).expect("合法 LRC");
        assert_eq!(lines[0].start_tick, 2_880);
    }

    #[test]
    fn lyric_start_tick_is_capped_like_other_timeline_ticks() {
        let cap = crate::project::MAX_TIMELINE_TICK;
        let at_cap = [LyricLine {
            start_tick: cap,
            text: "x".to_owned(),
        }];
        validate_lyrics(&at_cap).expect("tick at cap is accepted");
        let over = [LyricLine {
            start_tick: 1_000_000_000_000_000,
            text: "x".to_owned(),
        }];
        let error = validate_lyrics(&over).expect_err("1e15 lyric tick must be rejected");
        assert!(error.to_string().contains("100000000"), "{error}");
    }
}
