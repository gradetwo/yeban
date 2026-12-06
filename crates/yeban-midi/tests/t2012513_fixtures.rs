//! T-FIX-2012513 机械核对：五项残余 MIDI/MusicXML 正确性修复的 fixture 往返。
//!
//! 只用本 crate 在任务基线已有的公开 API ⇒ 同一份文件在干净活尖端 worktree 上
//! 也能编译（红对照：五项断言应失败），在修复后全绿。
//! 每项一测：(1) divisions 变更；(2) unpitched 落地；(3) 导出 velocity 写 dynamics；
//! (4) SMF 段落标记写回；(5) 同 tick CC 协议序。
//!
//! 跑法：`cargo test -p yeban-midi --test t2012513_fixtures --offline --locked`

use std::collections::BTreeMap;
use std::str::FromStr;

use yeban_midi::export::export_from_project;
use yeban_midi::import::{MidiImportOptions, plan_midi_import};
use yeban_midi::midi::{DEFAULT_PPQ, parse_smf};
use yeban_midi::musicxml::{DEFAULT_VELOCITY, MusicXmlNote, MusicXmlPart, parse_musicxml};
use yeban_midi::musicxml_export::{MusicXmlExportScore, export_musicxml};
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, CurveType, EntityId,
};

fn note(key: u8, start: u64, duration: u64) -> MusicXmlNote {
    MusicXmlNote {
        key,
        velocity: DEFAULT_VELOCITY,
        start_tick: start,
        duration_ticks: duration,
        voice: 1,
        staff: 1,
    }
}

/// (1) divisions 变更只认第一处 ⇒ 每次出现的 `<divisions>` 都生效。
#[test]
fn item1_later_divisions_take_effect() {
    let xml = "<score-partwise><part id=\"P1\"><measure>\
         <attributes><divisions>4</divisions></attributes>\
         <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration></note>\
         <attributes><divisions>8</divisions></attributes>\
         <note><pitch><step>D</step><octave>4</octave></pitch><duration>8</duration></note>\
         </measure></part></score-partwise>";
    let parsed = parse_musicxml(xml.as_bytes()).expect("解析");
    assert_eq!(parsed.divisions, 8, "后一次 <divisions> 赢");
    assert_eq!(
        parsed.parts[0]
            .notes
            .iter()
            .map(|note| (note.key, note.duration_ticks))
            .collect::<Vec<_>>(),
        vec![(60, 960), (62, 960)],
        "第一音符按 divisions=4 ⇒ 960；第二音符按 divisions=8 ⇒ 960"
    );
}

/// (2) unpitched 未落地 ⇒ 带 display 音高的 unpitched 音符落地为音符。
#[test]
fn item2_unpitched_with_display_pitch_lands() {
    let xml = "<score-partwise><part id=\"P1\"><measure>\
         <attributes><divisions>1</divisions></attributes>\
         <note><unpitched><display-step>C</display-step><display-octave>4</display-octave></unpitched><duration>1</duration></note>\
         <note><unpitched><display-step>E</display-step><display-octave>4</display-octave></unpitched><duration>2</duration></note>\
         </measure></part></score-partwise>";
    let parsed = parse_musicxml(xml.as_bytes()).expect("解析");
    assert_eq!(
        parsed.parts[0]
            .notes
            .iter()
            .map(|note| (
                note.key,
                note.velocity,
                note.start_tick,
                note.duration_ticks
            ))
            .collect::<Vec<_>>(),
        vec![(60, 80, 0, 960), (64, 80, 960, 1920)],
        "display-step/display-octave 即音高"
    );
    assert_eq!(parsed.unsupported_elements.get("unpitched"), None);
}

/// (3) 导出 velocity 不写 dynamics ⇒ 力度经 `<direction>` 往返精确。
#[test]
fn item3_velocity_round_trips_through_dynamics() {
    let mut soft = note(60, 0, 480);
    soft.velocity = 64;
    let mut loud = note(62, 480, 480);
    loud.velocity = 96;
    let mut loudest = note(64, 960, 480);
    loudest.velocity = 127;
    let mut back_to_default = note(65, 1440, 480);
    back_to_default.velocity = DEFAULT_VELOCITY;
    let mut again_loud = note(67, 1920, 480);
    again_loud.velocity = 100;
    let score = MusicXmlExportScore {
        parts: vec![MusicXmlPart {
            id: "P1".to_owned(),
            name: "Lead".to_owned(),
            notes: vec![soft, loud, loudest, back_to_default, again_loud],
        }],
        ..MusicXmlExportScore::default()
    };
    let export = export_musicxml(&score).expect("导出");
    assert_eq!(
        export.report.unsupported.get("velocity-not-exported"),
        None,
        "velocity 不再记为未导出"
    );
    let parsed = parse_musicxml(export.xml.as_bytes()).expect("回读");
    assert_eq!(
        parsed.parts[0]
            .notes
            .iter()
            .map(|note| (note.key, note.velocity))
            .collect::<Vec<_>>(),
        vec![(60, 64), (62, 96), (64, 127), (65, 80), (67, 100)],
        "五颗音符的力度逐颗往返精确"
    );
}

/// (4) SMF 段落标记不写回 ⇒ 工程段落 ⇒ `FF 06` marker ⇒ 回读 ⇒ 导入计划段落。
#[test]
fn item4_sections_round_trip_through_smf_markers() {
    let mut project = yeban_model::samples::demo_project();
    project.sections.clear();
    let intro_id = EntityId::from_str("01J8ZQ000000000000000000C1").expect("ULID");
    let verse_id = EntityId::from_str("01J8ZQ000000000000000000C2").expect("ULID");
    project.sections.insert(
        intro_id,
        yeban_model::SectionV3 {
            id: intro_id,
            name: "Intro".to_owned(),
            start_tick: 0,
            end_tick: 960,
            color: None,
        },
    );
    project.sections.insert(
        verse_id,
        yeban_model::SectionV3 {
            id: verse_id,
            name: "Verse".to_owned(),
            start_tick: 960,
            end_tick: 1920,
            color: None,
        },
    );
    let export = export_from_project(&project).expect("导出");
    let bytes = export.to_smf_bytes().expect("编码");
    let parsed = parse_smf(&bytes).expect("回读");
    assert_eq!(
        parsed
            .markers
            .iter()
            .map(|marker| (marker.tick, marker.text.clone()))
            .collect::<Vec<_>>(),
        vec![
            (0, Some("Intro".to_owned())),
            (960, Some("Verse".to_owned())),
        ],
        "marker 按 tick 往返"
    );
    let target = yeban_model::samples::demo_project();
    let plan = plan_midi_import(&target, &parsed, &MidiImportOptions::default()).expect("导入计划");
    let sections: Vec<(String, u64, u64)> = plan
        .ops
        .iter()
        .filter_map(|op| match op {
            yeban_model::Op::SetSection { new_section, .. } => Some((
                new_section.name.clone(),
                new_section.start_tick,
                new_section.end_tick,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        sections,
        vec![
            ("Intro".to_owned(), 0, 960),
            ("Verse".to_owned(), 960, parsed.end_tick),
        ],
        "导入计划的段落名与起点与原工程一致，末段终点取文件 end_tick"
    );
}

fn cc_lane(track_id: EntityId, controller: u8, channel: u8, value: f32) -> AutomationLane {
    let target = AutomationTarget::MidiCc {
        track_id,
        controller,
        channel: Some(channel),
    };
    let point_id = EntityId::from_str("01J8ZQ000000000000000000D1").expect("ULID");
    AutomationLane {
        target,
        points: BTreeMap::from([(
            point_id,
            AutomationPoint {
                id: point_id,
                tick: 960,
                value,
                curve: CurveType::Linear,
            },
        )]),
        read_enabled: true,
        write_mode: AutomationWriteMode::Off,
        domain: None,
    }
}

/// (5) 同 tick CC 按控制器号排序破坏 RPN/NRPN 序列 ⇒ 按协议序落盘
/// （101→100→6→38；泳道迭代本身是控制器号序，编码器必须排回协议序）。
#[test]
fn item5_same_tick_cc_follow_rpn_protocol_order() {
    let mut project = yeban_model::samples::demo_project();
    let first_id = project
        .tracks
        .values()
        .find(|track| track.id != project.master_bus_track_id)
        .map(|track| track.id)
        .expect("演示夹具必有非主总线轨道");
    let first = project.tracks.get_mut(&first_id).expect("轨道在");
    first.mute = false;
    first.solo = false;
    first.solo_safe = false;
    first.automation_lanes.clear();
    for (controller, value) in [(101_u8, 0.0), (100, 0.0), (6, 12.0), (38, 0.0)] {
        let target = AutomationTarget::MidiCc {
            track_id: first_id,
            controller,
            channel: Some(0),
        };
        first
            .automation_lanes
            .insert(target, cc_lane(first_id, controller, 0, value));
    }
    let export = export_from_project(&project).expect("导出");
    let bytes = export.to_smf_bytes().expect("编码");
    let parsed = parse_smf(&bytes).expect("回读");
    let at_960: Vec<(u8, u8)> = parsed
        .control_changes
        .iter()
        .filter(|cc| cc.tick == 960 && cc.channel == 0)
        .map(|cc| (cc.controller, cc.value))
        .collect();
    assert_eq!(
        at_960,
        vec![(101, 0), (100, 0), (6, 12), (38, 0)],
        "RPN 序列 101→100→6→38 不得被排成控制器号序 6→38→100→101"
    );
    // PPQ 断言：本文件只在 960 PPQ 下有意义。
    assert_eq!(parsed.ppq, DEFAULT_PPQ);
}
