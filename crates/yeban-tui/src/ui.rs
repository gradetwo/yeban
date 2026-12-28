//! 呈现层：ratatui 平铺布局（顶栏 / 左轨道 / 中片段网格 / 右检查器 / 底栏）。

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::canvas::{Canvas, Line as CanvasLine, Points};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};
use unicode_width::UnicodeWidthStr;

use yeban_app::input::View;
use yeban_engine::transport::TransportState;
use yeban_model::project::{SceneV3, TrackV3};

use crate::alignment::{ConsoleTab, tool_label};
use crate::app::{App, BrowserRow, LOG_PAGE_SIZE, ListView, device_kind_label, track_kind_label};
use crate::keymap::{Mode, Pane};
use crate::sound::SoundRow;
use crate::theme;

/// 画一帧。
pub fn draw(frame: &mut Frame<'_>, app: &mut App) {
    let root = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(4),
    ])
    .split(frame.area());
    draw_top_bar(frame, root[0], app);
    let (main_area, console_area) = if app.console_tab.is_some() {
        let console_height = if app.console_maximized {
            Constraint::Percentage(60)
        } else {
            Constraint::Length(10)
        };
        let split = Layout::vertical([Constraint::Min(8), console_height]).split(root[1]);
        (split[0], Some(split[1]))
    } else {
        (root[1], None)
    };
    let body = Layout::horizontal([
        Constraint::Length(30),
        Constraint::Min(24),
        Constraint::Length(32),
    ])
    .split(main_area);
    draw_tracks(frame, body[0], app);
    match app.view {
        View::Arrangement => draw_grid(frame, body[1], app),
        View::Session => draw_session(frame, body[1], app),
    }
    draw_inspector(frame, body[2], app);
    if let (Some(tab), Some(area)) = (app.console_tab, console_area) {
        draw_console_drawer(frame, area, app, tab);
    }
    if app.log_view.is_some() {
        draw_log_view(frame, root[1], app);
    }
    draw_bottom(frame, root[2], app);
}

fn pane_block(title: &str, focused: bool) -> Block<'_> {
    let color = if focused { theme::GOLD } else { theme::LINE };
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(color))
        .style(Style::default().bg(theme::BG_PANEL))
        .title(title.to_owned())
}

fn draw_top_bar(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let reading = app.transport();
    let (bar, beat, tick) = app.position_bar_beat();
    let (glyph, glyph_color) = match reading.state {
        TransportState::Playing => ("▶", theme::PLAYING),
        TransportState::Recording => ("●", theme::RECORD_RED),
        TransportState::Stopped => ("■", theme::INK1),
    };
    let mode_badge = match app.mode {
        Mode::Normal => (" NORMAL ", theme::GOLD_DEEP),
        Mode::Insert => (" INSERT ", theme::RECORD_RED),
        Mode::Command => (" COMMAND ", theme::GOLD),
    };
    let mut spans = vec![
        Span::styled(
            mode_badge.0,
            Style::default().fg(theme::BG_VOID).bg(mode_badge.1),
        ),
        Span::styled(
            format!(" {} ", app.project.title),
            Style::default()
                .fg(theme::INK0)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("{glyph} "), Style::default().fg(glyph_color)),
        Span::styled(
            format!("{bar:03}.{beat}.{tick:03} / {} 小节", app.total_bars()),
            Style::default().fg(theme::GOLD_BRIGHT),
        ),
        Span::styled(
            format!("  {}", app.transport_switch_badges()),
            Style::default().fg(theme::INK1),
        ),
        Span::styled(
            format!(
                "  {:.0} BPM  {}/{}  {} PPQ",
                app.project.bpm,
                app.project.time_signature.numerator,
                app.project.time_signature.denominator,
                yeban_model::ids::PPQ
            ),
            Style::default().fg(theme::INK1),
        ),
    ];
    spans.push(Span::styled(
        format!(
            "  [{}] [{}]",
            view_name(app.view),
            tool_label(app.active_tool)
        ),
        Style::default().fg(theme::GOLD_DEEP),
    ));
    if !app.ai_drawer.proposals.is_empty() {
        spans.push(Span::styled(
            format!(
                "  [AI:{} {}]",
                app.ai_drawer.proposals.len(),
                app.ai_drawer.audition.label()
            ),
            Style::default().fg(theme::GOLD_BRIGHT),
        ));
    }
    if app.dirty {
        spans.push(Span::styled(
            "  ● 未保存",
            Style::default().fg(theme::RECORD_RED),
        ));
    }
    if let Some(path) = &app.project_path {
        spans.push(Span::styled(
            format!("  {}", path.display()),
            Style::default().fg(theme::INK2),
        ));
    }
    let bar_widget = Paragraph::new(Line::from(spans))
        .style(Style::default().bg(theme::BG_PANEL).fg(theme::INK0));
    frame.render_widget(bar_widget, area);
}

/// 主视图短名（顶栏徽标）。
fn view_name(view: View) -> &'static str {
    match view {
        View::Session => "SESSION",
        View::Arrangement => "ARRANGE",
    }
}

/// 按显示宽度补齐（中文名按 2 列计）。
fn pad_to(text: &str, width: usize) -> String {
    let current = UnicodeWidthStr::width(text);
    if current >= width {
        return text.to_owned();
    }
    format!("{}{}", text, " ".repeat(width - current))
}

/// 截断到显示宽度内（不切半个宽字符）。
fn truncate_to(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0_usize;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}

fn draw_tracks(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let focused = app.focus == Pane::Tracks;
    let mut items: Vec<ListItem<'_>> = Vec::with_capacity(app.track_ids.len() + 1);
    items.push(ListItem::new(Line::from(Span::styled(
        "  名称            静 独  音量",
        Style::default().fg(theme::INK2),
    ))));
    let track_ids = &app.track_ids;
    for (index, id) in track_ids.iter().enumerate() {
        let Some(track) = app.project.tracks.get(id) else {
            continue;
        };
        let selected = index == app.selected;
        let cursor = if selected { "▸" } else { " " };
        let mute = if track.mute { "M" } else { "·" };
        let solo = if track.solo { "S" } else { "·" };
        let meter = meter_bar(app.track_peak(id));
        let name = pad_to(&truncate_to(&track.name, 10), 10);
        let text = format!(
            "{cursor}{name} {mute}{solo} {meter} {:+5.1}",
            track.volume_db
        );
        let mut style = Style::default()
            .fg(if selected { theme::INK0 } else { theme::INK1 })
            .bg(if index % 2 == 0 {
                theme::BG_LANE
            } else {
                theme::BG_LANE2
            });
        if selected {
            style = style.bg(theme::BG_RAISED).add_modifier(Modifier::BOLD);
        }
        let rows = app.track_rows(id);
        let mut lines: Vec<Line<'static>> = Vec::with_capacity(usize::from(rows));
        lines.push(Line::from(Span::styled(text, style)));
        for _ in 1..rows {
            lines.push(Line::from(Span::styled(
                "  │",
                Style::default()
                    .fg(theme::LINE_STRONG)
                    .bg(style.bg.unwrap_or(theme::BG_LANE)),
            )));
        }
        items.push(ListItem::new(lines));
    }
    let list = List::new(items).block(pane_block("轨道", focused));
    let mut state = ListState::default();
    state.select(Some(app.selected + 1));
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_grid(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let focused = app.focus == Pane::Grid;
    let title = match app.list_view {
        Some(ListView::Notes { .. }) => "片段 · 音符",
        Some(ListView::Pool { .. }) => "片段 · 池",
        Some(ListView::Automation { .. }) => "片段 · 自动化",
        Some(ListView::Browser { .. }) => "片段 · 浏览器",
        Some(ListView::Sounds) => {
            if app.sound_panel().guide() {
                "片段 · 缺音源引导"
            } else {
                "片段 · 音源库"
            }
        }
        None => "片段",
    };
    let block = pane_block(title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    match app.list_view {
        Some(ListView::Notes { .. }) => {
            draw_notes_list(frame, inner, app);
            return;
        }
        Some(ListView::Pool { .. }) => {
            draw_pool_list(frame, inner, app);
            return;
        }
        Some(ListView::Automation { .. }) => {
            draw_automation_list(frame, inner, app);
            return;
        }
        Some(ListView::Browser { .. }) => {
            draw_browser_list(frame, inner, app);
            return;
        }
        Some(ListView::Sounds) => {
            draw_sound_list(frame, inner, app);
            return;
        }
        None => {}
    }
    let bar_cols = app.bar_cols.max(1);
    let visible = usize::from(inner.width) / bar_cols;
    if visible == 0 {
        return;
    }
    let total = app.total_bars();
    let play_bar = app.playhead_bar_index();
    let anchor = if app.is_playing() {
        play_bar
    } else {
        app.cursor_bar
    };
    if anchor < app.bar_offset {
        app.bar_offset = anchor;
    } else if anchor >= app.bar_offset + visible {
        app.bar_offset = anchor + 1 - visible;
    }
    let offset = app.bar_offset.min(total.saturating_sub(1));
    let bar_ticks = app.bar_ticks().max(1);

    let mut lines: Vec<Line<'_>> = Vec::with_capacity(app.track_ids.len() + 1);
    let mut ruler: Vec<Span<'_>> = Vec::new();
    for i in 0..visible {
        let bar = offset + i;
        if bar >= total {
            ruler.push(Span::raw(" ".repeat(bar_cols)));
            continue;
        }
        let label = if bar == play_bar {
            format!("▼{}", bar + 1)
        } else {
            format!("{}", bar + 1)
        };
        let cell = format!(
            "{}{}",
            label,
            " ".repeat(bar_cols.saturating_sub(label.chars().count()))
        );
        let mut style = Style::default().fg(theme::INK2);
        if bar == play_bar {
            style = Style::default()
                .fg(theme::GOLD_BRIGHT)
                .add_modifier(Modifier::BOLD);
        }
        if bar == app.cursor_bar {
            style = style.add_modifier(Modifier::UNDERLINED);
        }
        ruler.push(Span::styled(cell, style));
    }
    lines.push(Line::from(ruler));

    for (index, id) in app.track_ids.iter().enumerate() {
        let Some(track) = app.project.tracks.get(id) else {
            continue;
        };
        let color = theme::track_color(track.color.as_deref(), index);
        let row_bg = if index % 2 == 0 {
            theme::BG_LANE
        } else {
            theme::BG_LANE2
        };
        let mut spans: Vec<Span<'_>> = Vec::with_capacity(visible);
        // Single-pass clip lookup per visible track (`O(C_track + B)` instead of `O(B * C_track)`).
        let view_start_tick = u64::try_from(offset).unwrap_or(0).saturating_mul(bar_ticks);
        let view_end_tick = u64::try_from(offset.saturating_add(visible))
            .unwrap_or(0)
            .saturating_mul(bar_ticks);
        let mut bar_clips: Vec<Option<&yeban_model::project::ClipPlacement>> = vec![None; visible];
        if visible > 0 && bar_ticks > 0 {
            for clip in track.clips.values() {
                let cs = clip.start_tick;
                let ce = cs.saturating_add(clip.duration_ticks);
                if ce <= cs || ce <= view_start_tick || cs >= view_end_tick {
                    continue;
                }
                let first = (cs.saturating_sub(view_start_tick) / bar_ticks) as usize;
                let last =
                    ((ce.saturating_sub(1).saturating_sub(view_start_tick)) / bar_ticks) as usize;
                let hi = last.min(visible - 1);
                if first <= hi {
                    for slot in &mut bar_clips[first..=hi] {
                        if slot.is_none() {
                            *slot = Some(clip);
                        }
                    }
                }
            }
        }
        for (i, clip) in bar_clips.into_iter().enumerate() {
            let bar = offset + i;
            if bar >= total {
                spans.push(Span::styled(
                    " ".repeat(bar_cols),
                    Style::default().bg(row_bg),
                ));
                continue;
            }
            let bar_start = u64::try_from(bar).unwrap_or(0) * bar_ticks;
            let bar_end = bar_start + bar_ticks;
            let mut style = Style::default().bg(row_bg);
            if bar == play_bar {
                style = style.add_modifier(Modifier::BOLD);
            }
            if bar == app.cursor_bar {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            let (cell, cell_style) = match clip {
                Some(clip) if app.clip_selection.contains(&clip.id) => (
                    app.audio_clip_waveform_cell(clip, bar_start, bar_end, bar_cols)
                        .unwrap_or_else(|| "▒".repeat(bar_cols)),
                    style.fg(theme::GOLD_BRIGHT).add_modifier(Modifier::BOLD),
                ),
                Some(clip) if clip.muted => ("░".repeat(bar_cols), style.fg(theme::INK2)),
                Some(clip) => (
                    app.audio_clip_waveform_cell(clip, bar_start, bar_end, bar_cols)
                        .unwrap_or_else(|| "▓".repeat(bar_cols)),
                    style.fg(color),
                ),
                None => (
                    format!("·{}", " ".repeat(bar_cols.saturating_sub(1))),
                    style.fg(theme::INK2),
                ),
            };
            spans.push(Span::styled(cell, cell_style));
        }
        for _ in 0..app.track_rows(id) {
            lines.push(Line::from(spans.clone()));
        }
    }
    let paragraph = Paragraph::new(lines).style(Style::default().bg(theme::BG_PANEL));
    frame.render_widget(paragraph, inner);
}

/// MIDI 音高 → IPN 音名（C4 = 60，与工程内部记法同一标准；仅显示用）。
fn pitch_name(pitch: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let name = NAMES[usize::from(pitch % 12)];
    let octave = i32::from(pitch / 12) - 1;
    format!("{name}{octave}")
}

/// 音符列表视图（三期）：对象片段的音符按 (起点, 音高) 排序逐行列出，
fn draw_notes_list(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(ListView::Notes {
        clip_id, anchor, ..
    }) = app.list_view
    else {
        return;
    };
    let clip_name = app
        .project
        .clip_pool
        .get(&clip_id)
        .map(|entry| entry.name.clone())
        .unwrap_or_default();
    let notes = app.view_notes();
    let bar_ticks = app.bar_ticks().max(1);
    let beat_ticks = app.ticks_per_beat().max(1);
    let mut items: Vec<ListItem<'_>> = Vec::with_capacity(notes.len() + 1);
    items.push(ListItem::new(Line::from(Span::styled(
        format!(
            "  「{clip_name}」共 {} 个音符 · 选中 {}",
            notes.len(),
            app.note_selection.len()
        ),
        Style::default().fg(theme::INK2),
    ))));
    for note in &notes {
        let is_selected = app.note_selection.contains(&note.id);
        let cursor = if is_selected { "▸" } else { " " };
        let bar = note.start_tick / bar_ticks;
        let beat = (note.start_tick % bar_ticks) / beat_ticks;
        let rem = note.start_tick % beat_ticks;
        let text = format!(
            "{cursor}{}.{}+{rem:03}  {:>4}({:>3})  时值 {:>5}  力度 {:>3}",
            bar + 1,
            beat + 1,
            pitch_name(note.pitch),
            note.pitch,
            note.duration_ticks,
            note.velocity,
        );
        let mut style = Style::default().fg(if is_selected {
            theme::INK0
        } else {
            theme::INK1
        });
        if is_selected {
            style = style.bg(theme::BG_RAISED).add_modifier(Modifier::BOLD);
        }
        items.push(ListItem::new(Line::from(Span::styled(text, style))));
    }
    if notes.is_empty() {
        items.push(ListItem::new(Line::from(Span::styled(
            "  （无音符：按 a 在光标处加一个）",
            Style::default().fg(theme::INK2),
        ))));
    }
    let list = List::new(items);
    let mut state = ListState::default();
    let row = if notes.is_empty() {
        0
    } else {
        anchor.min(notes.len().saturating_sub(1)) + 1
    };
    state.select(Some(row));
    frame.render_stateful_widget(list, area, &mut state);
}

/// 片段池列表视图（三期）：每行一个池条目（名 / 内容 / 引用数）。
fn draw_pool_list(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(ListView::Pool { selected }) = app.list_view else {
        return;
    };
    let rows = app.pool_rows();
    let mut items: Vec<ListItem<'_>> = Vec::with_capacity(rows.len() + 1);
    items.push(ListItem::new(Line::from(Span::styled(
        format!("  共 {} 个片段池条目", rows.len()),
        Style::default().fg(theme::INK2),
    ))));
    for (index, (entry, refs)) in rows.iter().enumerate() {
        let is_selected = index == selected;
        let cursor = if is_selected { "▸" } else { " " };
        let kind = match &entry.content {
            yeban_model::project::ClipContent::Midi { notes } => {
                format!("MIDI {} 音符", notes.len())
            }
            yeban_model::project::ClipContent::Audio { .. } => "音频".to_owned(),
        };
        let name = pad_to(&truncate_to(&entry.name, 24), 24);
        let text = format!("{cursor}{name} {kind}  引用 {refs} 处");
        let mut style = Style::default().fg(if is_selected {
            theme::INK0
        } else {
            theme::INK1
        });
        if is_selected {
            style = style.bg(theme::BG_RAISED).add_modifier(Modifier::BOLD);
        }
        items.push(ListItem::new(Line::from(Span::styled(text, style))));
    }
    let list = List::new(items);
    let mut state = ListState::default();
    state.select(Some(selected + 1));
    frame.render_stateful_widget(list, area, &mut state);
}

/// 统一浏览器列表（T-FIX-2002052）：音色 / 设备 / 效果三区合在一张单列清单里。
fn draw_browser_list(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(ListView::Browser { selected }) = app.list_view else {
        return;
    };
    let rows = app.browser_rows();
    let track_name = app.selected_track_name().unwrap_or("—");
    let mut items: Vec<ListItem<'_>> = Vec::with_capacity(rows.len() + 1);
    let filter = if app.browser_query().is_empty() {
        String::new()
    } else {
        format!(" · 过滤「{}」", app.browser_query())
    };
    items.push(ListItem::new(Line::from(Span::styled(
        format!("  选中轨「{track_name}」{filter} · 共 {} 行", rows.len()),
        Style::default().fg(theme::INK2),
    ))));
    for (index, row) in rows.iter().enumerate() {
        let is_selected = index == selected;
        let cursor = if is_selected { "▸" } else { " " };
        let (text, is_header) = match row {
            BrowserRow::Section(name) => (name.to_string(), true),
            BrowserRow::Timbre(timbre) => {
                let mark = match &timbre.kind {
                    crate::app::TimbreKind::Synth => "换乐器",
                    crate::app::TimbreKind::SynthPreset(_) => "换音色",
                    crate::app::TimbreKind::Sfz(_) => "换乐器",
                    crate::app::TimbreKind::Unavailable(_) => "不可用",
                };
                (
                    format!(
                        "{}{}  {}  {}",
                        cursor,
                        pad_to(&truncate_to(&timbre.label, 20), 20),
                        pad_to(&truncate_to(&timbre.detail, 16), 16),
                        mark
                    ),
                    false,
                )
            }
            BrowserRow::Device {
                name,
                kind,
                bypassed,
                ..
            } => (
                format!(
                    "{}{}  {}  {}",
                    cursor,
                    pad_to(&truncate_to(name, 20), 20),
                    device_kind_label(*kind),
                    if *bypassed { "旁通" } else { "启用" }
                ),
                false,
            ),
            BrowserRow::Effect(effect) => (
                format!(
                    "{}{}  {}  装到链尾",
                    cursor,
                    pad_to(effect.display_name(), 20),
                    effect.group_id()
                ),
                false,
            ),
        };
        let mut style = if is_header {
            Style::default()
                .fg(theme::INK2)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(if is_selected {
                theme::INK0
            } else {
                theme::INK1
            })
        };
        if is_selected && !is_header {
            style = style.bg(theme::BG_RAISED).add_modifier(Modifier::BOLD);
        }
        items.push(ListItem::new(Line::from(Span::styled(text, style))));
    }
    let list = List::new(items);
    let mut state = ListState::default();
    state.select(Some(selected + 1));
    frame.render_stateful_widget(list, area, &mut state);
}

/// Session 视图（T-FIX-76 第 3 项）：场景（行）× 轨道（列）矩阵。
fn draw_session(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let focused = app.focus == Pane::Grid;
    let block = pane_block("Session", focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let width = usize::from(inner.width);
    let name_w = 20_usize.min(width.saturating_sub(6)).max(6);
    let cell_w = 5_usize;
    let capacity = (width.saturating_sub(name_w) / cell_w).max(1);
    let tracks: Vec<&TrackV3> = app
        .project
        .display_track_ids()
        .iter()
        .filter_map(|id| app.project.tracks.get(id))
        .collect();
    let shown = capacity.min(tracks.len());

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut head = pad_to("  场景", name_w);
    for track in tracks.iter().take(shown) {
        head.push_str(&pad_to(&truncate_to(&track.name, cell_w), cell_w));
    }
    if tracks.len() > shown {
        head.push_str(&format!(" +{} 轨", tracks.len() - shown));
    }
    lines.push(Line::from(Span::styled(
        head,
        Style::default().fg(theme::INK2),
    )));

    let scenes: Vec<&SceneV3> = app.project.scenes.values().collect();
    if scenes.is_empty() {
        lines.push(Line::from(Span::styled(
            "  （本工程没有场景：Session 矩阵为空）",
            Style::default().fg(theme::INK2),
        )));
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }
    let selected = app.scene_selected.min(scenes.len().saturating_sub(1));
    let visible = usize::from(inner.height).saturating_sub(2).max(1);
    let offset = if selected >= visible {
        selected + 1 - visible
    } else {
        0
    };
    for (index, scene) in scenes.iter().enumerate().skip(offset).take(visible) {
        let cursor = if index == selected { "▸" } else { " " };
        let mut row = format!(
            "{cursor}{}",
            pad_to(
                &truncate_to(&scene.name, name_w.saturating_sub(4)),
                name_w.saturating_sub(2)
            )
        );
        for track in tracks.iter().take(shown) {
            let cell = if track.mute {
                "M"
            } else if track.solo {
                "S"
            } else if track.solo_safe {
                "s"
            } else {
                "·"
            };
            row.push_str(&pad_to(cell, cell_w));
        }
        if let Some(tempo) = scene.tempo {
            row.push_str(&format!(" {tempo:.0} BPM"));
        }
        if app.current_scene().is_some_and(|r| r.id == scene.id) {
            row.push_str(" [当前]");
        }
        if app.queued_scene().is_some_and(|r| r.id == scene.id) {
            row.push_str(" [排队]");
        }
        let mut style = Style::default().fg(if index == selected {
            theme::INK0
        } else {
            theme::INK1
        });
        if index == selected {
            style = style.bg(theme::BG_RAISED).add_modifier(Modifier::BOLD);
        }
        lines.push(Line::from(Span::styled(row, style)));
    }
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme::BG_PANEL)),
        inner,
    );
}

/// tick → 小节.拍+余数（1 起，与顶栏读数同一口径）。
fn tick_label(app: &App, tick: u64) -> String {
    let bar_ticks = app.bar_ticks().max(1);
    let beat_ticks = app.ticks_per_beat().max(1);
    format!(
        "{}.{}+{:03}",
        tick / bar_ticks + 1,
        (tick % bar_ticks) / beat_ticks + 1,
        tick % beat_ticks
    )
}

/// 自动化泳道视图（T-FIX-76 第 4 项）：光标读数 + 采样点列表。
fn draw_automation_list(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(ListView::Automation {
        target, selected, ..
    }) = app.list_view
    else {
        return;
    };
    let kind = app.automation_lane_name();
    let unit = target.nominal_unit().symbol();
    let domain = app.automation_domain().map_or_else(
        || "值域未知".to_owned(),
        |(min, max)| format!("[{min}, {max}]"),
    );
    let points = app.automation_points();
    let mut items: Vec<ListItem<'_>> = Vec::with_capacity(points.len() + 2);
    items.push(ListItem::new(Line::from(Span::styled(
        format!("  {kind} · 单位 {unit} · {domain} · {} 个点", points.len()),
        Style::default().fg(theme::INK2),
    ))));
    if let Some(readout) = app.automation_readout() {
        let value = readout
            .automation_value
            .map_or_else(|| "—".to_owned(), |value| format!("{value:+.2}"));
        items.push(ListItem::new(Line::from(Span::styled(
            format!(
                "  光标 {} = {value} {unit}（{} · 静态 {:+.2}）",
                tick_label(app, readout.tick),
                readout.source,
                readout.static_value
            ),
            Style::default().fg(theme::GOLD_DEEP),
        ))));
    }
    for (index, point) in points.iter().enumerate() {
        let is_selected = index == selected;
        let cursor = if is_selected { "▸" } else { " " };
        let text = format!(
            "{cursor}{}  {:+8.2} {unit}  {:?}",
            tick_label(app, point.tick),
            point.value,
            point.curve
        );
        let mut style = Style::default().fg(if is_selected {
            theme::INK0
        } else {
            theme::INK1
        });
        if is_selected {
            style = style.bg(theme::BG_RAISED).add_modifier(Modifier::BOLD);
        }
        items.push(ListItem::new(Line::from(Span::styled(text, style))));
    }
    if points.is_empty() {
        items.push(ListItem::new(Line::from(Span::styled(
            "  （本泳道还没有点：a 在光标处按当前值设一个）",
            Style::default().fg(theme::INK2),
        ))));
    }
    let list = List::new(items);
    let mut state = ListState::default();
    state.select(Some(selected.min(points.len()) + 2));
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_inspector(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let focused = app.focus == Pane::Inspector;
    let block = pane_block("检查器", focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(id) = app.selected_track_id() else {
        return;
    };
    let Some(track) = app.project.tracks.get(&id) else {
        return;
    };
    let name_display = match (&app.mode, &app.rename) {
        (Mode::Insert, Some(buffer)) => format!("{buffer}▌"),
        _ => track.name.clone(),
    };
    let instrument = instrument_label(track);
    let (height_base, height_effective) = app.track_height_px(&id);
    let height_rows = app.track_rows(&id);
    let volume_fraction = ((track.volume_db - yeban_app::bridge::FADER_MIN_DB)
        / (yeban_app::bridge::FADER_MAX_DB - yeban_app::bridge::FADER_MIN_DB))
        .clamp(0.0, 1.0);
    let volume_bar = text_bar(volume_fraction, 16);
    let pan_fraction = (track.pan + 1.0) / 2.0;
    let pan_bar = text_bar(pan_fraction, 16);
    let dim = Style::default().fg(theme::INK1);
    let bright = Style::default().fg(theme::INK0);
    let lines = vec![
        Line::from(vec![
            Span::styled("名称 ", dim),
            Span::styled(name_display, Style::default().fg(theme::GOLD_BRIGHT)),
        ]),
        Line::from(vec![
            Span::styled("身份 ", dim),
            Span::styled(
                truncate_to(&track.id.to_canonical_string(), 26),
                Style::default().fg(theme::INK2),
            ),
        ]),
        Line::from(vec![
            Span::styled("类型 ", dim),
            Span::styled(track_kind_label(track.kind), bright),
        ]),
        Line::from(vec![
            Span::styled("音量 ", dim),
            Span::styled(format!("{:+.1} dB", track.volume_db), bright),
        ]),
        Line::from(Span::styled(volume_bar, Style::default().fg(theme::GOLD))),
        Line::from(vec![
            Span::styled("声相 ", dim),
            Span::styled(format!("{:+.1}", track.pan), bright),
        ]),
        Line::from(Span::styled(pan_bar, Style::default().fg(theme::GOLD_DEEP))),
        Line::from(vec![
            Span::styled("乐器 ", dim),
            Span::styled(truncate_to(&instrument, 22), bright),
        ]),
        Line::from(vec![
            Span::styled("宏 ", dim),
            Span::styled(
                app.macro_summary().unwrap_or_else(|| "—".to_owned()),
                bright,
            ),
        ]),
        Line::from(vec![
            Span::styled("设备链 ", dim),
            Span::styled(
                truncate_to(
                    &app.device_chain_summary().unwrap_or_else(|| "—".to_owned()),
                    22,
                ),
                bright,
            ),
        ]),
        Line::from(vec![
            Span::styled("片段 ", dim),
            Span::styled(format!("{} 个", track.clips.len()), bright),
        ]),
        Line::from(vec![
            Span::styled("高度 ", dim),
            Span::styled(
                format!("{height_base} px → {height_effective} px · {height_rows} 行"),
                bright,
            ),
        ]),
        Line::from(vec![
            Span::styled("工具 ", dim),
            Span::styled(
                tool_label(app.active_tool),
                Style::default().fg(theme::GOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("响度 ", dim),
            Span::styled(
                match &app.last_loudness {
                    Some(l) => {
                        let tp = l
                            .true_peak_dbtp
                            .map_or_else(|| "—".to_owned(), |v| format!("{v:+.1}dBTP"));
                        let lufs = l
                            .integrated_lufs
                            .map_or_else(|| "—".to_owned(), |v| format!("{v:+.1}LUFS"));
                        format!("{lufs} · {tp}")
                    }
                    None => "未测（:measure）".to_owned(),
                },
                bright,
            ),
        ]),
        Line::from(vec![
            Span::styled("状态 ", dim),
            Span::styled(
                format!(
                    "{} {}",
                    if track.mute { "静音" } else { "发声" },
                    if track.solo { "· 独奏" } else { "" }
                ),
                bright,
            ),
        ]),
        Line::from(Span::styled(
            "Ctrl+Alt+↑/↓ 音量 · ←/→ 声相",
            Style::default().fg(theme::INK2),
        )),
        Line::from(Span::styled(
            "i 改名 · M 静音 · S 独奏",
            Style::default().fg(theme::INK2),
        )),
        Line::from(Span::styled(
            "J/K 移轨 · [/] 高度 · p/P 自动化",
            Style::default().fg(theme::INK2),
        )),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

/// 检查器「乐器」一行：首个设备名 → 采样器文件名 → 占位。
fn instrument_label(track: &TrackV3) -> String {
    if let Some(device) = track.devices.first() {
        return device.name.clone();
    }
    if let Some(sampler) = &track.sampler {
        let path = &sampler.path;
        let file = path.rsplit(['/', '\\']).next().unwrap_or(path.as_str());
        return file.to_owned();
    }
    "—".to_owned()
}

/// 文本电平条：`█████─────`。
fn text_bar(fraction: f32, width: usize) -> String {
    let filled = (fraction.clamp(0.0, 1.0) * width as f32).round() as usize;
    format!(
        "{}{}",
        "█".repeat(filled.min(width)),
        "─".repeat(width - filled.min(width))
    )
}

/// 4 格通道电平条：线性峰值 → dB → 与推子同一值域的比例。
fn meter_bar(peak: f32) -> String {
    let fraction = if peak <= 0.0 {
        0.0
    } else {
        let db = 20.0 * peak.log10();
        ((db - yeban_app::bridge::FADER_MIN_DB)
            / (yeban_app::bridge::FADER_MAX_DB - yeban_app::bridge::FADER_MIN_DB))
            .clamp(0.0, 1.0)
    };
    let filled = (fraction * 4.0).round() as usize;
    format!(
        "{}{}",
        "█".repeat(filled.min(4)),
        "·".repeat(4 - filled.min(4))
    )
}

/// 引擎状态行：采样率 / 每块帧数 / 通道 / 设备腿（名 + 设备率）/ 转换 / 走带。
fn engine_line(app: &App) -> String {
    let status = app.engine_status();
    let engine = match (
        status.engine_sample_rate,
        status.block_frames,
        status.channels,
    ) {
        (Some(rate), Some(frames), Some(channels)) => {
            format!(
                "引擎 {:.1} kHz / {frames} 帧 / {channels} ch",
                f64::from(rate) / 1000.0
            )
        }
        _ => "引擎 未建".to_owned(),
    };
    let device = match (&status.device_name, status.device_active) {
        (Some(name), true) => match status.device_sample_rate {
            Some(rate) => format!("设备 {name} @ {:.1} kHz", f64::from(rate) / 1000.0),
            None => format!("设备 {name}"),
        },
        _ => "设备 未开".to_owned(),
    };
    let transport = match status.transport_state {
        TransportState::Playing => "播放中",
        TransportState::Recording => "录音中",
        TransportState::Stopped => "停止",
    };
    format!(
        "工程 {:.1} kHz · {engine} · {device} · {} · 走带 {transport} @ {} tick",
        f64::from(status.project_sample_rate) / 1000.0,
        status.conversion,
        status.position_ticks,
    )
}

fn draw_log_view(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let total = app.log.len();
    let Some(view) = app.log_view.as_ref() else {
        return;
    };
    let start = app.log_view_start(view);
    let end = (start + LOG_PAGE_SIZE).min(total);
    let lines: Vec<Line<'_>> = if total == 0 {
        vec![Line::from(Span::styled(
            "（暂无日志）",
            Style::default().fg(theme::INK2),
        ))]
    } else {
        app.log[start..end]
            .iter()
            .map(|line| Line::from(Span::styled(line.clone(), Style::default().fg(theme::INK1))))
            .collect()
    };
    let range = if total == 0 {
        "0-0".to_owned()
    } else {
        format!("{}-{}", start + 1, end)
    };
    let title = format!(" 日志 {range}/{total} · PgUp/PgDn 翻页 · j/k 行 · g/G 首尾 · Esc 关闭 ");
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::GOLD_BRIGHT))
        .title(title)
        .style(Style::default().bg(theme::BG_PANEL));
    frame.render_widget(ratatui::widgets::Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .style(Style::default().bg(theme::BG_PANEL)),
        area,
    );
}

/// 音源库 / 缺音源引导列表（T-FIX-1531）。
fn draw_sound_list(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let panel = app.sound_panel();
    let rows = panel.rows();
    let guide = panel.guide();
    let status = if guide {
        format!(
            "{} · 打开工程引导（Enter 安装匹配包 / 查看建议）",
            panel.status()
        )
    } else {
        panel.status().to_owned()
    };
    let hint = if panel.pending_delete().is_some() {
        "确认卸载：y 确认 · n/Esc 取消"
    } else if panel.is_downloading() {
        "下载中，进度每跳刷新；完成后自动重扫"
    } else {
        "Enter 安装/请求删除 · j/k 选择 · :sound refresh 拉目录 · Esc 返回"
    };
    let status_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: area.height.min(2),
    };
    let lines = vec![
        Line::from(Span::styled(
            status,
            Style::default().fg(if guide {
                theme::GOLD_BRIGHT
            } else {
                theme::INK1
            }),
        )),
        Line::from(Span::styled(
            hint,
            Style::default().fg(if panel.pending_delete().is_some() {
                theme::RECORD_RED
            } else {
                theme::INK2
            }),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme::BG_PANEL)),
        status_area,
    );
    if area.height <= 2 {
        return;
    }
    let list_area = Rect {
        x: area.x,
        y: area.y + 2,
        width: area.width,
        height: area.height - 2,
    };
    let items: Vec<ListItem<'_>> = rows
        .iter()
        .map(|row| {
            let (tag, color) = match row {
                SoundRow::Missing(_) => ("缺 ", theme::RECORD_RED),
                SoundRow::Installed(library)
                    if library
                        .id
                        .starts_with(yeban_app::sound_library::BUILTIN_ID_PREFIX) =>
                {
                    ("内置 ", theme::INK1)
                }
                SoundRow::Installed(_) => ("已装 ", theme::PLAYING),
                SoundRow::Catalog(_) => ("可下 ", theme::GOLD),
            };
            let text = format!("{}{}", tag, row.display());
            ListItem::new(Line::from(Span::styled(text, Style::default().fg(color))))
        })
        .collect();
    let list = List::new(items).style(Style::default().bg(theme::BG_PANEL));
    let mut state = ListState::default();
    if !rows.is_empty() {
        state.select(Some(panel.selected()));
    }
    frame.render_stateful_widget(list, list_area, &mut state);
}

fn draw_bottom(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(area);
    frame.render_widget(
        Paragraph::new(engine_line(app))
            .style(Style::default().fg(theme::INK1).bg(theme::BG_PANEL)),
        rows[0],
    );
    let total = app.project_len_ticks().max(1) as f64;
    let position = app.transport().position_ticks as f64;
    let peak = app.master_peak.clamp(0.0, 1.0);
    let canvas = Canvas::default()
        .marker(ratatui::symbols::Marker::Braille)
        .x_bounds([0.0, total])
        .y_bounds([0.0, 4.0])
        .paint(move |ctx| {
            ctx.draw(&CanvasLine {
                x1: 0.0,
                y1: 1.0,
                x2: total,
                y2: 1.0,
                color: theme::LINE_STRONG,
            });
            if position > 0.0 {
                ctx.draw(&CanvasLine {
                    x1: 0.0,
                    y1: 1.0,
                    x2: position,
                    y2: 1.0,
                    color: theme::GOLD_BRIGHT,
                });
            }
            ctx.draw(&CanvasLine {
                x1: position,
                y1: 0.0,
                x2: position,
                y2: 4.0,
                color: theme::GOLD_BRIGHT,
            });
            if peak > 0.01 {
                let x = total * 0.995;
                let mut points = Vec::new();
                let steps = (peak * 40.0) as i32;
                for i in 0..=steps {
                    points.push((x, f64::from(i) * 0.1));
                }
                ctx.draw(&Points {
                    coords: &points,
                    color: theme::PLAYING,
                });
            }
        });
    frame.render_widget(canvas, rows[1]);
    let log_text = app.log.last().cloned().unwrap_or_default();
    frame.render_widget(
        Paragraph::new(log_text).style(Style::default().fg(theme::INK1).bg(theme::BG_PANEL)),
        rows[2],
    );
    let status = match app.mode {
        Mode::Command => Line::from(vec![
            Span::styled(":", Style::default().fg(theme::GOLD_BRIGHT)),
            Span::styled(app.cmdline.clone(), Style::default().fg(theme::INK0)),
            Span::styled("▌", Style::default().fg(theme::GOLD_BRIGHT)),
        ]),
        Mode::Insert => Line::from(Span::styled(
            format!(
                "-- INSERT 改名中：{}▌ · Ctrl+U 清空 · Enter 提交 · Esc 取消 --",
                app.rename.as_deref().unwrap_or_default()
            ),
            Style::default().fg(theme::RECORD_RED),
        )),
        Mode::Normal => {
            let count = app
                .vi_count()
                .map(|count| format!(" 计数 {count}"))
                .unwrap_or_default();
            let containment = app.clip_fade_containment_notices();
            let no_xf = if containment.is_empty() {
                String::new()
            } else {
                format!(" · 无XF {}", containment.len())
            };
            let text = match app.list_view {
                None if app.log_view.is_some() => {
                    let total = app.log.len();
                    let start = app
                        .log_view
                        .as_ref()
                        .map(|view| app.log_view_start(view))
                        .unwrap_or(0);
                    let end = (start + LOG_PAGE_SIZE).min(total);
                    format!(
                        "-- 日志查看器 {}-{}/{} · PgUp/PgDn 翻页 · j/k 行 · Esc 关闭{count} --",
                        if total == 0 { 0 } else { start + 1 },
                        end,
                        total
                    )
                }
                Some(ListView::Notes { .. }) => format!(
                    "-- 音符视图 -- j/k 选 · Ctrl+A 全选 · h/l 移时 · J/K 移高 · a 加 · Del 删选区 · <> 时值 · -/+ 力度 · Esc 返回{count}"
                ),
                Some(ListView::Pool { .. }) => format!(
                    "-- 片段池 -- j/k 选 · Del 删条目（被引用会被模型拒绝） · Esc 返回{count}"
                ),
                Some(ListView::Browser { .. }) => {
                    format!("-- 浏览器 -- j/k 选 · Enter 应用/装载 · Del 删设备 · Esc 返回{count}")
                }
                Some(ListView::Automation { .. }) => format!(
                    "-- 自动化 -- j/k 选点（光标跟随） · a 设点 · -/+ 改值 · Del 删点 · Esc 返回{count}"
                ),
                None if app.is_clip_move_targeting() => {
                    format!("-- 跨轨移动 -- j/k 选目标轨 · Enter 确认 · Esc 取消{count}")
                }
                Some(ListView::Sounds) => format!(
                    "-- 音源库 -- j/k 选 · Enter 安装/请求删除 · y 确认 · n 取消 · :sound refresh · Esc 返回{count}"
                ),
                None if app.view == View::Session => {
                    format!(
                        "-- SESSION -- j/k 选场景 · i 改名 · Del 删 · F6 回编曲 · Space 播放 · :scene{count}"
                    )
                }
                None => format!(
                    "-- NORMAL -- 焦点 {} ·{}{} · Space 播放 · M 静音 · S 独奏 · : 命令 · i 改名 · n 音符 · w 跨轨{no_xf}",
                    app.focus.label(),
                    app.selected_track_name().unwrap_or_default(),
                    count
                ),
            };
            Line::from(Span::styled(text, Style::default().fg(theme::INK2)))
        }
    };
    frame.render_widget(
        Paragraph::new(status).style(Style::default().bg(theme::BG_PANEL)),
        rows[3],
    );
}

/// 绘制底部控制台多页签抽屉（对齐 GUI F3 控制台：混音台 / 设备链 / 响度电平 / AI 提案）。
fn draw_console_drawer(frame: &mut Frame<'_>, area: Rect, app: &App, active: ConsoleTab) {
    let mut title_parts = Vec::with_capacity(ConsoleTab::ALL.len());
    for tab in ConsoleTab::ALL {
        if tab == active {
            title_parts.push(format!("[{}]", tab.label()));
        } else {
            title_parts.push(format!(" {} ", tab.label()));
        }
    }
    let title = format!("控制台 {}（F3/:console 切换）", title_parts.join(" "));
    let block = pane_block(&title, true);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let dim = Style::default().fg(theme::INK1);
    let bright = Style::default().fg(theme::INK0);
    let gold = Style::default()
        .fg(theme::GOLD_BRIGHT)
        .add_modifier(Modifier::BOLD);

    let mut lines: Vec<Line<'_>> = Vec::new();
    match active {
        ConsoleTab::Mixer => {
            lines.push(Line::from(Span::styled(
                "轨道            静音 独奏  电平   推子(dB)  声相",
                dim,
            )));
            for id in &app.track_ids {
                let Some(track) = app.project.tracks.get(id) else {
                    continue;
                };
                let name = pad_to(&truncate_to(&track.name, 14), 14);
                let mute = if track.mute { "M" } else { "·" };
                let solo = if track.solo { "S" } else { "·" };
                let meter = meter_bar(app.track_peak(id));
                let row = format!(
                    "{name}  {mute}    {solo}    {meter}  {:+6.1}    {:+.2}",
                    track.volume_db, track.pan
                );
                let style = if app.selected_track_id() == Some(*id) {
                    gold
                } else {
                    bright
                };
                lines.push(Line::from(Span::styled(row, style)));
            }
        }
        ConsoleTab::Rack => {
            if let Some(id) = app.selected_track_id()
                && let Some(track) = app.project.tracks.get(&id)
            {
                lines.push(Line::from(vec![
                    Span::styled("当前轨：", dim),
                    Span::styled(track.name.clone(), gold),
                    Span::styled(
                        format!(
                            "  SFZ：{}",
                            track.sampler.as_ref().map_or("—", |s| s.path.as_str())
                        ),
                        dim,
                    ),
                ]));
                if track.devices.is_empty() {
                    lines.push(Line::from(Span::styled(
                        "设备链为空（:browse 或 :effect 添加；:sfz <路径> 挂采样器）",
                        dim,
                    )));
                } else {
                    for (idx, dev) in track.devices.iter().enumerate() {
                        let state = if dev.bypassed { "旁通" } else { "启用" };
                        lines.push(Line::from(Span::styled(
                            format!(
                                "  [{}] {} ({}) · {}",
                                idx + 1,
                                dev.name,
                                device_kind_label(dev.kind),
                                state
                            ),
                            bright,
                        )));
                    }
                }
                lines.push(Line::from(vec![
                    Span::styled("宏参数：", dim),
                    Span::styled(
                        app.macro_summary().unwrap_or_else(|| "—".to_owned()),
                        bright,
                    ),
                ]));
            }
        }
        ConsoleTab::Meters => {
            let master_bar = text_bar(app.master_peak.clamp(0.0, 1.0), 24);
            lines.push(Line::from(vec![
                Span::styled("主总线实时峰值：", dim),
                Span::styled(master_bar, Style::default().fg(theme::GOLD)),
                Span::styled(format!("  {:.2}", app.master_peak), bright),
            ]));
            match &app.last_loudness {
                Some(l) => {
                    let tp = l
                        .true_peak_dbtp
                        .map_or_else(|| "—".to_owned(), |v| format!("{v:+.2} dBTP"));
                    let lufs = l
                        .integrated_lufs
                        .map_or_else(|| "—".to_owned(), |v| format!("{v:+.2} LUFS"));
                    let lra = l
                        .loudness_range_lu
                        .map_or_else(|| "—".to_owned(), |v| format!("{v:.2} LU"));
                    lines.push(Line::from(vec![
                        Span::styled("综合响度：", dim),
                        Span::styled(lufs, gold),
                        Span::styled("   真峰值：", dim),
                        Span::styled(tp, gold),
                        Span::styled("   动态范围：", dim),
                        Span::styled(lra, bright),
                    ]));
                    lines.push(Line::from(Span::styled(l.summary.clone(), dim)));
                }
                None => {
                    lines.push(Line::from(Span::styled(
                        "尚未测量主总线真峰值/LUFS：输入 :measure 或 :loudness 立即测量",
                        dim,
                    )));
                }
            }
            lines.push(Line::from(vec![
                Span::styled("自动保存：", dim),
                Span::styled(
                    format!(
                        "{}（累计 {} 次；:autosave on|off|now）",
                        if app.autosave.enabled {
                            "开启"
                        } else {
                            "关闭"
                        },
                        app.autosave.count
                    ),
                    bright,
                ),
            ]));
        }
        ConsoleTab::Ai => {
            lines.push(Line::from(vec![
                Span::styled("AI 提案抽屉 · 当前盲听：", dim),
                Span::styled(app.ai_drawer.audition.label(), gold),
                Span::styled(
                    "   :ai propose [风格] | :ai accept | :ai reject | :ai audition main|proposal",
                    dim,
                ),
            ]));
            if app.ai_drawer.proposals.is_empty() {
                lines.push(Line::from(Span::styled(
                    "暂无待审阅提案（输入 :ai propose 生成 4 小节鼓组提案，采纳前不改动工程）",
                    dim,
                )));
            } else {
                for (idx, p) in app.ai_drawer.proposals.iter().enumerate() {
                    let marker = if idx == app.ai_drawer.selected {
                        "▸"
                    } else {
                        " "
                    };
                    let style = if idx == app.ai_drawer.selected {
                        gold
                    } else {
                        bright
                    };
                    lines.push(Line::from(Span::styled(
                        format!("{marker} #{} {} — {}", p.id, p.title, p.summary),
                        style,
                    )));
                }
            }
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}
