//! 教学系统：课程数据格式 + 完成判定。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use yeban_model::ids::EntityId;
use yeban_model::project::{ClipContent, TrackKind, TrackV3, YebanProjectV1};

/// 一小节的 tick 数（960 PPQ × 4 拍）。
pub const TICKS_PER_BAR: u64 = 3840;

/// 一节课。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lesson {
    /// 课程 id（进度持久化按它键存）。
    pub id: String,
    /// 课程标题。
    pub title: String,
    /// 一句话简介（课程列表里显示）。
    pub summary: String,
    /// 步骤列表，顺序即教学顺序。
    pub steps: Vec<LessonStep>,
}

/// 一步教学。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LessonStep {
    /// 步 id（课内唯一）。
    pub id: String,
    /// 步标题。
    pub title: String,
    /// 步正文：让用户做什么、去哪里做。
    pub body: String,
    /// 完成判定。
    pub check: LessonCheck,
}

/// 完成判定的种类。新增判定种类在这里加变体 + 在 [`evaluate`] 里加一条臂，
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LessonCheck {
    /// 基准之外新建了至少一条指定类型的轨道。
    NewTrack {
        /// 轨道类型：`midi` / `audio`（与 `TrackKind` 的可建类型对应）。
        track_kind: RequiredTrackKind,
        /// 是否要求这条新轨已经装上可用鼓组（鼓课第一步）。
        #[serde(default)]
        require_drum_kit: bool,
    },
    /// 基准之外的新 MIDI 轨上至少有一个 MIDI 片段（课程先让用户建片段，
    ClipOnNewTrack,
    /// 基准之外的新 MIDI 轨上写够了音符（数量 / 不同音高数 / 时间跨度，
    NotesOnNewTrack {
        /// 最少音符数（落在音高范围内的才计）。
        min_notes: u32,
        /// 最少不同音高数。
        min_distinct_pitches: u32,
        /// 最早音符起点到最晚音符终点的最少跨度（tick）。
        min_span_ticks: u64,
        /// 音高下限（含）；`None` = 不限。
        #[serde(default)]
        pitch_low: Option<u8>,
        /// 音高上限（含）；`None` = 不限。
        #[serde(default)]
        pitch_high: Option<u8>,
        /// 是否要求音符落在一条装了可用鼓组的新 MIDI 轨上（鼓课）。
        #[serde(default)]
        require_drum_kit: bool,
        /// 必须实际出现的 GM 鼓音高（例如 36/38/42）；空 = 不要求。
        #[serde(default)]
        required_pitches: Vec<u8>,
    },
    /// 工程内多轨织体达标（不限新旧轨道，用于编曲层次与配器检查）。
    MinTracks {
        /// 至少包含的普通轨道总数（不含母线）。
        #[serde(default)]
        min_total_tracks: usize,
        /// 至少包含的 MIDI 轨数。
        #[serde(default)]
        min_midi_tracks: usize,
        /// 至少包含的音频轨数。
        #[serde(default)]
        min_audio_tracks: usize,
    },
    /// 混音/母带效果链达标：至少指定数量的轨道挂载了设备/效果器。
    HasInsertEffect {
        /// 至少多少条轨道装有 ≥ 1 个设备。
        min_tracks_with_devices: usize,
        /// 全部轨道累计至少多少个设备。
        #[serde(default)]
        min_total_devices: usize,
    },
    /// 曲式段落规划达标：至少设置了指定数量的段落或时间轴标记（防 4 小节循环注水）。
    HasSectionMarkers {
        /// 至少需要的段落或标记总数。
        min_sections: usize,
    },
    /// 动态推进达标：至少创建了指定数量的自动化泳道或调制路由。
    HasAutomationOrModulation {
        /// 自动化泳道数 + 调制路由数的最低要求。
        min_lanes_or_routes: usize,
    },
}

/// [`LessonCheck::NewTrack`] 认的轨道类型（用户能新建的两类）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequiredTrackKind {
    /// MIDI 轨。
    Midi,
    /// 音频轨。
    Audio,
}

impl RequiredTrackKind {
    fn matches(self, kind: TrackKind) -> bool {
        matches!(
            (self, kind),
            (Self::Midi, TrackKind::Midi) | (Self::Audio, TrackKind::Audio)
        )
    }

    fn label(self) -> &'static str {
        match self {
            Self::Midi => "MIDI",
            Self::Audio => "音频",
        }
    }
}

/// 一次判定的结论：过没过 + 给用户看的实测进度（数字全部来自工程实测，
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckVerdict {
    /// 是否通过。
    pub done: bool,
    /// 实测进度文案，例如「新轨音符 3/8 · 不同音高 2/4 · 跨度 0.5/2 小节」。
    pub progress: String,
}

/// 对当前工程跑一次判定。`baseline_track_ids` 是开课时的轨道 id 集合。
#[must_use]
pub fn evaluate(
    check: &LessonCheck,
    baseline_track_ids: &BTreeSet<EntityId>,
    project: &YebanProjectV1,
) -> CheckVerdict {
    match check {
        LessonCheck::NewTrack {
            track_kind,
            require_drum_kit,
        } => {
            let candidates: Vec<&TrackV3> = new_tracks(project, baseline_track_ids)
                .filter(|track| track_kind.matches(track.kind))
                .collect();
            let new = candidates.len();
            if *require_drum_kit {
                let kits = candidates
                    .iter()
                    .filter(|track| track_has_usable_drum_kit(track))
                    .count();
                let progress = if kits >= 1 {
                    format!("已新建 {} 轨 {new} 条 · 可用鼓组 1/1", track_kind.label())
                } else {
                    format!(
                        "已新建 {} 轨 {new} 条 · 可用鼓组 0/1（请给这条 {} 轨装鼓组）",
                        track_kind.label(),
                        track_kind.label()
                    )
                };
                CheckVerdict {
                    done: kits >= 1,
                    progress,
                }
            } else {
                CheckVerdict {
                    done: new >= 1,
                    progress: format!("已新建 {} 轨 {new} 条", track_kind.label()),
                }
            }
        }
        LessonCheck::ClipOnNewTrack => {
            let clips = new_tracks(project, baseline_track_ids)
                .filter(|track| track.kind == TrackKind::Midi)
                .flat_map(|track| track.clips.values())
                .filter(|placement| {
                    matches!(
                        project
                            .clip_pool
                            .get(&placement.clip_id)
                            .map(|entry| &entry.content),
                        Some(ClipContent::Midi { .. })
                    )
                })
                .count();
            CheckVerdict {
                done: clips >= 1,
                progress: format!("新轨 MIDI 片段 {clips}/1"),
            }
        }
        LessonCheck::NotesOnNewTrack {
            min_notes,
            min_distinct_pitches,
            min_span_ticks,
            pitch_low,
            pitch_high,
            require_drum_kit,
            required_pitches,
        } => {
            if *require_drum_kit {
                let kits: Vec<&TrackV3> = new_tracks(project, baseline_track_ids)
                    .filter(|track| {
                        track.kind == TrackKind::Midi && track_has_usable_drum_kit(track)
                    })
                    .collect();
                if kits.is_empty() {
                    return CheckVerdict {
                        done: false,
                        progress: "可用鼓组 0/1（请给目标 MIDI 轨装鼓组）".to_owned(),
                    };
                }
                let mut best: Option<(usize, NoteStats)> = None;
                for track in &kits {
                    let stats = track_note_stats(project, track, *pitch_low, *pitch_high);
                    let missing = required_pitches
                        .iter()
                        .filter(|pitch| !stats.pitches.contains(pitch))
                        .count();
                    let better = best.as_ref().is_none_or(|(best_missing, best_stats)| {
                        missing < *best_missing
                            || (missing == *best_missing && stats.count > best_stats.count)
                    });
                    if better {
                        best = Some((missing, stats));
                    }
                }
                let (missing, stats) = best.expect("kits 非空 ⇒ 至少一条候选");
                let done = stats.count >= *min_notes
                    && stats.distinct_pitches >= *min_distinct_pitches
                    && stats.span_ticks >= *min_span_ticks
                    && missing == 0;
                let mut progress = vec!["可用鼓组 1/1".to_owned()];
                for pitch in required_pitches {
                    progress.push(format!(
                        "{} {}/1",
                        gm_drum_label(*pitch),
                        u8::from(stats.pitches.contains(pitch))
                    ));
                }
                progress.push(format!("新轨音符 {}/{}", stats.count, min_notes));
                progress.push(format!(
                    "不同音高 {}/{}",
                    stats.distinct_pitches, min_distinct_pitches
                ));
                progress.push(format!(
                    "跨度 {:.1}/{:.1} 小节",
                    stats.span_ticks as f64 / TICKS_PER_BAR as f64,
                    *min_span_ticks as f64 / TICKS_PER_BAR as f64,
                ));
                return CheckVerdict {
                    done,
                    progress: progress.join(" · "),
                };
            }
            let stats = new_track_note_stats(project, baseline_track_ids, *pitch_low, *pitch_high);
            let done = stats.count >= *min_notes
                && stats.distinct_pitches >= *min_distinct_pitches
                && stats.span_ticks >= *min_span_ticks;
            CheckVerdict {
                done,
                progress: format!(
                    "新轨音符 {}/{} · 不同音高 {}/{} · 跨度 {:.1}/{:.1} 小节",
                    stats.count,
                    min_notes,
                    stats.distinct_pitches,
                    min_distinct_pitches,
                    stats.span_ticks as f64 / TICKS_PER_BAR as f64,
                    *min_span_ticks as f64 / TICKS_PER_BAR as f64,
                ),
            }
        }
        LessonCheck::MinTracks {
            min_total_tracks,
            min_midi_tracks,
            min_audio_tracks,
        } => {
            let mut total = 0usize;
            let mut midi = 0usize;
            let mut audio = 0usize;
            for track in project.tracks.values() {
                if track.id == project.master_bus_track_id {
                    continue;
                }
                total += 1;
                match track.kind {
                    TrackKind::Midi => midi += 1,
                    TrackKind::Audio => audio += 1,
                    _ => {}
                }
            }
            let done = total >= *min_total_tracks
                && midi >= *min_midi_tracks
                && audio >= *min_audio_tracks;
            CheckVerdict {
                done,
                progress: format!(
                    "总轨 {total}/{min_total_tracks} · MIDI {midi}/{min_midi_tracks} · 音频 {audio}/{min_audio_tracks}"
                ),
            }
        }
        LessonCheck::HasInsertEffect {
            min_tracks_with_devices,
            min_total_devices,
        } => {
            let mut tracks_with = 0usize;
            let mut total_devices = 0usize;
            for track in project.tracks.values() {
                if !track.devices.is_empty() {
                    tracks_with += 1;
                    total_devices += track.devices.len();
                }
            }
            let done =
                tracks_with >= *min_tracks_with_devices && total_devices >= *min_total_devices;
            CheckVerdict {
                done,
                progress: format!(
                    "已挂效果器轨 {tracks_with}/{min_tracks_with_devices} · 设备总数 {total_devices}/{min_total_devices}"
                ),
            }
        }
        LessonCheck::HasSectionMarkers { min_sections } => {
            let count = project.sections.len().max(project.markers.len());
            CheckVerdict {
                done: count >= *min_sections,
                progress: format!("段落/标记 {count}/{min_sections}"),
            }
        }
        LessonCheck::HasAutomationOrModulation {
            min_lanes_or_routes,
        } => {
            let lanes: usize = project
                .tracks
                .values()
                .map(|t| t.automation_lanes.len())
                .sum();
            let total = lanes + project.mod_routes.len();
            CheckVerdict {
                done: total >= *min_lanes_or_routes,
                progress: format!(
                    "自动化/调制 {total}/{min_lanes_or_routes}（泳道 {lanes} · 路由 {}）",
                    project.mod_routes.len()
                ),
            }
        }
    }
}

fn new_tracks<'p>(
    project: &'p YebanProjectV1,
    baseline_track_ids: &BTreeSet<EntityId>,
) -> impl Iterator<Item = &'p yeban_model::project::TrackV3> {
    project
        .tracks
        .values()
        .filter(move |track| !baseline_track_ids.contains(&track.id))
}

/// 这条轨是否装了**可用鼓组**：内置鼓机的五键映射完整，或采样器 / 预置
fn track_has_usable_drum_kit(track: &TrackV3) -> bool {
    if yeban_engine::drums::DrumsParams::from_devices(&track.devices).is_some() {
        return true;
    }
    if track.sampler.as_ref().is_some_and(|sampler| {
        let path = sampler.path.to_ascii_lowercase();
        path.contains("drum") || path.contains("perc")
    }) {
        return true;
    }
    track.preset.as_deref().is_some_and(|preset| {
        !preset.bypassed
            && preset.preset_id.as_deref().is_some_and(|id| {
                let id = id.to_ascii_lowercase();
                id.contains("drum") || id.contains("perc")
            })
    })
}

fn gm_drum_label(pitch: u8) -> String {
    match pitch {
        36 => "底鼓36".to_owned(),
        38 => "军鼓38".to_owned(),
        42 => "踩镲42".to_owned(),
        _ => format!("音高{pitch}"),
    }
}

#[derive(Default)]
struct NoteStats {
    count: u32,
    distinct_pitches: u32,
    span_ticks: u64,
    pitches: BTreeSet<u8>,
}

/// 把一条轨的音符累计进统计器；绝对位置 = 片段摆放起点 + 音符在片段内的起点。
fn add_track_notes(
    project: &YebanProjectV1,
    track: &TrackV3,
    pitch_low: Option<u8>,
    pitch_high: Option<u8>,
    stats: &mut NoteStats,
    earliest: &mut Option<u64>,
    latest: &mut u64,
) {
    if track.kind != TrackKind::Midi {
        return;
    }
    for placement in track.clips.values() {
        let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
        let ClipContent::Midi { notes } = &entry.content else {
            continue;
        };
        for note in notes.values() {
            if pitch_low.is_some_and(|low| note.pitch < low)
                || pitch_high.is_some_and(|high| note.pitch > high)
            {
                continue;
            }
            stats.count += 1;
            stats.pitches.insert(note.pitch);
            let start = placement.start_tick + note.start_tick;
            let end = start + note.duration_ticks;
            *earliest = Some((*earliest).map_or(start, |old: u64| old.min(start)));
            *latest = (*latest).max(end);
        }
    }
    stats.distinct_pitches = u32::try_from(stats.pitches.len()).unwrap_or(u32::MAX);
    stats.span_ticks = (*earliest).map_or(0, |start| (*latest).saturating_sub(start));
}

fn track_note_stats(
    project: &YebanProjectV1,
    track: &TrackV3,
    pitch_low: Option<u8>,
    pitch_high: Option<u8>,
) -> NoteStats {
    let mut stats = NoteStats::default();
    let mut earliest = None;
    let mut latest = 0;
    add_track_notes(
        project,
        track,
        pitch_low,
        pitch_high,
        &mut stats,
        &mut earliest,
        &mut latest,
    );
    stats
}

/// 汇总基准之外新 MIDI 轨上的音符：数量、不同音高数、时间跨度。
fn new_track_note_stats(
    project: &YebanProjectV1,
    baseline_track_ids: &BTreeSet<EntityId>,
    pitch_low: Option<u8>,
    pitch_high: Option<u8>,
) -> NoteStats {
    let mut stats = NoteStats::default();
    let mut earliest = None;
    let mut latest = 0;
    for track in new_tracks(project, baseline_track_ids) {
        add_track_notes(
            project,
            track,
            pitch_low,
            pitch_high,
            &mut stats,
            &mut earliest,
            &mut latest,
        );
    }
    stats
}

/// 内置课程表（JSON 字面量 → 同一条反序列化路径，见模块头）。
const CATALOG_JSON: &str = r#"[
  {
    "id": "first-melody",
    "title": "写第一段旋律",
    "summary": "新建一条 MIDI 轨、创建片段，在钢琴卷帘里写出一段两小节的旋律。",
    "steps": [
      {
        "id": "new-track",
        "title": "新建一条 MIDI 轨",
        "body": "从「轨道」菜单选「+ 新建 MIDI 合成器轨」（Cmd/Ctrl+Shift+N）。新轨会出现在编曲区里。本步只认现在新建的轨道，工程里原有的轨道不算。",
        "check": { "kind": "new_track", "track_kind": "midi" }
      },
      {
        "id": "new-clip",
        "title": "在新轨上创建并选中一个片段",
        "body": "在编曲区找到刚建的新轨，双击这条轨的时间轴空白处创建一个 MIDI 片段（也可以点控制台设备架的「+ 片段」）。片段出现后单击选中它；下一步才打开钢琴卷帘写音符。",
        "check": { "kind": "clip_on_new_track" }
      },
      {
        "id": "first-notes",
        "title": "写出前四个音",
        "body": "选中刚创建的新轨片段，按 P 打开钢琴卷帘，用绘制工具（数字键 2）点下至少 4 个音：用到至少 3 个不同音高，前后跨度至少 1 小节。",
        "check": { "kind": "notes_on_new_track", "min_notes": 4, "min_distinct_pitches": 3, "min_span_ticks": 3840 }
      },
      {
        "id": "full-phrase",
        "title": "把旋律写成完整一句",
        "body": "在同一条新轨上继续写：至少 8 个音、4 个不同音高、跨度至少 2 小节。写完按 Space 播放一遍，听听它是不是一句完整的旋律。",
        "check": { "kind": "notes_on_new_track", "min_notes": 8, "min_distinct_pitches": 4, "min_span_ticks": 7680 }
      }
    ]
  },
  {
    "id": "first-drum-track",
    "title": "编第一条鼓轨",
    "summary": "用一条 MIDI 轨和 GM 鼓音高，排出一段两小节的基础节奏。",
    "steps": [
      {
        "id": "new-track",
        "title": "新建一条 MIDI 轨当鼓轨",
        "body": "夜半没有单独的鼓轨类型：鼓就是一条 MIDI 轨，音高对到 GM 鼓音色区。从「轨道」菜单选「+ 新建 MIDI 合成器轨」（Cmd/Ctrl+Shift+N），再给它装一份带鼓组的音色。本步会检查这条新 MIDI 轨真的装有可用鼓组；没装时判定会明确提示装鼓组。",
        "check": { "kind": "new_track", "track_kind": "midi", "require_drum_kit": true }
      },
      {
        "id": "kick-snare",
        "title": "排出底鼓与军鼓",
        "body": "打开钢琴卷帘（P），在 GM 鼓音高上落点：36 是底鼓、38 是军鼓。半小节内写至少 8 个音，且 36 与 38 都要出现——比如底鼓踩一、三拍，军鼓踩二、四拍。",
        "check": { "kind": "notes_on_new_track", "min_notes": 8, "min_distinct_pitches": 2, "min_span_ticks": 1920, "pitch_low": 35, "pitch_high": 81, "require_drum_kit": true, "required_pitches": [36, 38] }
      },
      {
        "id": "hats-two-bars",
        "title": "加上踩镲，写满两小节",
        "body": "42 是闭合踩镲。把节奏写满 2 小节：至少 16 个音、3 种音高，且必须出现 42。写完按 Space 播放，鼓组应该能自己循环成一段律动。",
        "check": { "kind": "notes_on_new_track", "min_notes": 16, "min_distinct_pitches": 3, "min_span_ticks": 7680, "pitch_low": 35, "pitch_high": 81, "require_drum_kit": true, "required_pitches": [42] }
      }
    ]
  },
  {
    "id": "heme-stage-1-sketch",
    "title": "工业级单曲 · 第 1 关：曲式骨架与防注水",
    "summary": "先定段落结构（前奏/主歌/副歌）再写核心动机，拒绝 4 小节无限循环注水。",
    "steps": [
      {
        "id": "plan-sections",
        "title": "规划至少 3 个曲式段落",
        "body": "在编曲时间轴上添加至少 3 个段落或标记（例如 Intro / Verse / Chorus），提前约定哪一段要收紧、哪一段要爆发。",
        "check": { "kind": "has_section_markers", "min_sections": 3 }
      },
      {
        "id": "lead-motif",
        "title": "在主奏轨写出 4 小节核心动机",
        "body": "新建一条 MIDI 轨，用钢琴卷帘写出至少 12 个音、跨度 ≥ 4 小节的核心旋律或和声骨架（可配合和弦面板做 Add9 / Shell Voicing 去土味）。",
        "check": { "kind": "notes_on_new_track", "min_notes": 12, "min_distinct_pitches": 4, "min_span_ticks": 15360 }
      }
    ]
  },
  {
    "id": "heme-stage-2-groove",
    "title": "工业级单曲 · 第 2 关：曲风律动与多轨织体",
    "summary": "组建鼓组、低音/808、和声/主奏三层完整织体，并用律动模板打破机械量化。",
    "steps": [
      {
        "id": "three-layer-tracks",
        "title": "搭建至少 3 条 MIDI 织体轨",
        "body": "在工程中建立至少 3 条 MIDI 轨道（例如鼓组、808/Bass、和声或 Lead），让低频、中频和主奏各司其职。",
        "check": { "kind": "min_tracks", "min_total_tracks": 3, "min_midi_tracks": 3, "min_audio_tracks": 0 }
      },
      {
        "id": "dynamic-motion",
        "title": "加入至少 1 条自动化或调制路由",
        "body": "为滤波器截止频率、音量或发送量添加自动化泳道，或创建调制路由，让每 4–8 小节产生听得见的推进变化。",
        "check": { "kind": "has_automation_or_modulation", "min_lanes_or_routes": 1 }
      }
    ]
  },
  {
    "id": "heme-stage-3-vocal-audio",
    "title": "工业级单曲 · 第 3 关：录音与人声/采样融合",
    "summary": "引入真实音频轨或人声采样，配合锁调修音与空间效果融入编曲。",
    "steps": [
      {
        "id": "add-audio-track",
        "title": "新建至少 1 条音频轨",
        "body": "创建音频轨用于录唱或拖入真实采样（如人声切片、吉他或环境质感），让全曲从纯电子合成走向有机层次。",
        "check": { "kind": "min_tracks", "min_total_tracks": 1, "min_midi_tracks": 0, "min_audio_tracks": 1 }
      },
      {
        "id": "vocal-chain",
        "title": "为音频或混音轨挂载处理设备",
        "body": "在轨道设备链中挂载至少 2 个处理设备（如通道条 EQ/压缩、去齿音、人声变调或混响），清理低频淤积并贴合空间。",
        "check": { "kind": "has_insert_effect", "min_tracks_with_devices": 1, "min_total_devices": 2 }
      }
    ]
  },
  {
    "id": "heme-stage-4-mix",
    "title": "工业级单曲 · 第 4 关：混音平衡与动态呼吸",
    "summary": "分轨清理 250–500 Hz 淤积、建立低频侧链与动态起伏，消除全曲香肠化。",
    "steps": [
      {
        "id": "multi-track-mix",
        "title": "为至少 2 条轨道挂载独立效果链",
        "body": "给至少 2 条不同轨道分别挂载 EQ/压缩/饱和/空间效果，并用整曲总览图检查是否存在低中频淤积或过度压限。",
        "check": { "kind": "has_insert_effect", "min_tracks_with_devices": 2, "min_total_devices": 3 }
      },
      {
        "id": "mix-automation",
        "title": "用自动化拉开主副歌反差",
        "body": "添加至少 2 条自动化泳道或调制路由，让副歌在宽度、亮度或响度上相对主歌有清晰抬升。",
        "check": { "kind": "has_automation_or_modulation", "min_lanes_or_routes": 2 }
      }
    ]
  },
  {
    "id": "heme-stage-5-master",
    "title": "工业级单曲 · 第 5 关：母带达标与多终端翻译",
    "summary": "用控制室 PHN/CAR/PA 与 -14 LUFS 预览完成声学翻译检查，通过发行前五维体检。",
    "steps": [
      {
        "id": "full-arrangement-check",
        "title": "确认完整多轨与段落结构",
        "body": "确保工程包含至少 3 条轨道与 3 个段落标记，先在控制室切换 PHN（手机）、CAR（车载）、PA（夜店低频单声道）与 -14 LUFS 检查听感翻译度。",
        "check": { "kind": "has_section_markers", "min_sections": 3 }
      },
      {
        "id": "master-chain-ready",
        "title": "确认混音与母线处理链就绪",
        "body": "确保至少 2 条轨道/母线挂载了完整处理链（总计 ≥ 4 个设备），随后导出前运行五维体检确认 True Peak ≤ -1.0 dBTP 与单声道相位健康。",
        "check": { "kind": "has_insert_effect", "min_tracks_with_devices": 2, "min_total_devices": 4 }
      }
    ]
  }
]"#;

/// 全部内置课程。解析失败是编程错误（字面量写错），响亮 panic，
#[must_use]
pub fn catalog() -> Vec<Lesson> {
    serde_json::from_str(CATALOG_JSON).expect("内置课程表 JSON 必须合法")
}

/// 按 id 取一节课。
#[must_use]
pub fn lesson(id: &str) -> Option<Lesson> {
    catalog().into_iter().find(|lesson| lesson.id == id)
}
