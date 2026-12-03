//! T-FIX-1494 rework: sound-design commands and filtered browser.

use std::path::{Path, PathBuf};

use yeban_model::ids::EntityId;
use yeban_tui::app::{App, BrowserRow, TimbreKind};

fn app_with_midi_track() -> (App, EntityId) {
    let mut app = App::with_demo().expect("演示工程");
    app.execute_command("track midi");
    let track_id = app.selected_track_id().expect("新轨应被选中");
    (app, track_id)
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-tui-t1494-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn write_tone_wav(path: &Path) {
    let samples: u32 = 4;
    let data_len = samples * 2;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&96_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for _ in 0..samples {
        bytes.extend_from_slice(&0x1000i16.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("写 WAV");
}

#[test]
fn instrument_uses_shared_preset_table_and_is_undoable() {
    let (mut app, track_id) = app_with_midi_track();
    app.execute_command("instrument hollow");
    assert!(
        app.log
            .iter()
            .any(|line| line.contains("更换乐器为 Hollow Lead")),
        "应回执预设名：{:?}",
        app.log
    );
    assert!(
        app.project.tracks[&track_id]
            .devices
            .iter()
            .any(|device| device.name == "Hollow Lead"),
        "模型应出现 Hollow Lead"
    );
    app.undo(1);
    assert!(
        !app.project.tracks[&track_id]
            .devices
            .iter()
            .any(|device| device.name == "Hollow Lead"),
        "替换必须可撤销"
    );
}

#[test]
fn sfz_binds_samples_and_effects_insert() {
    let (mut app, track_id) = app_with_midi_track();
    let dir = temp_dir("sfz");
    let wav = dir.join("tone.wav");
    let sfz = dir.join("tone.sfz");
    write_tone_wav(&wav);
    std::fs::write(&sfz, "<region> sample=tone.wav key=60 pitch_keycenter=60\n").expect("写 SFZ");

    app.execute_command(&format!("sfz {}", sfz.display()));
    assert!(
        app.log.iter().any(|line| line.contains("装载 SFZ")),
        "SFZ 装载应回执：{:?}",
        app.log
    );
    assert_eq!(
        app.project.tracks[&track_id]
            .sampler
            .as_ref()
            .map(|sampler| sampler.path.as_str()),
        Some(sfz.to_string_lossy().as_ref()),
        "采样器应指向夹具 SFZ"
    );

    for effect in ["eq", "reverb", "compressor"] {
        app.execute_command(&format!("effect {effect}"));
    }
    let names: Vec<&str> = app.project.tracks[&track_id]
        .devices
        .iter()
        .map(|device| device.name.as_str())
        .collect();
    assert!(names.contains(&"EQ"), "EQ 应插入：{names:?}");
    assert!(names.contains(&"Reverb"), "Reverb 应插入：{names:?}");
    assert!(
        names
            .iter()
            .any(|name| *name == "Compressor" || *name == "压缩器"),
        "压缩器应插入：{names:?}"
    );
}

#[test]
fn browser_filters_categories_and_applies_a_preset() {
    let (mut app, track_id) = app_with_midi_track();
    app.execute_command("browser hollow");
    let rows = app.browser_rows();
    assert_eq!(rows.len(), 1, "过滤 hollow 应只留一条音色预设");
    match &rows[0] {
        BrowserRow::Timbre(timbre) => {
            assert!(matches!(timbre.kind, TimbreKind::SynthPreset(_)));
            assert!(timbre.label.contains("Hollow"));
        }
        other => panic!("应为音色行，实际 {other:?}"),
    }
    app.browser_apply_selected();
    assert!(
        app.project.tracks[&track_id]
            .devices
            .iter()
            .any(|device| device.name == "Hollow Lead")
    );

    app.execute_command("browser reverb");
    let rows = app.browser_rows();
    assert_eq!(rows.len(), 1, "过滤 reverb 应只留一台效果");
    assert!(matches!(rows[0], BrowserRow::Effect(_)), "应为效果行");
}

#[test]
fn bad_arguments_are_loud_and_do_not_mutate() {
    let (mut app, track_id) = app_with_midi_track();
    let before = app.project.tracks[&track_id].devices.len();
    let dirty = app.dirty;
    app.execute_command("instrument 99 hollow");
    assert!(
        app.log.iter().any(|line| line.contains("找不到轨道")),
        "越界轨号应响亮：{:?}",
        app.log
    );
    app.execute_command("instrument nope");
    assert!(
        app.log.iter().any(|line| line.contains("未识别的预设")),
        "未知预设应响亮：{:?}",
        app.log
    );
    app.execute_command("effect flanger");
    assert!(
        app.log.iter().any(|line| line.contains("未识别效果")),
        "未知效果应响亮：{:?}",
        app.log
    );
    app.execute_command("sfz /no/such/file.sfz");
    assert!(
        app.log.iter().any(|line| line.contains("路径不存在")),
        "缺 SFZ 应响亮：{:?}",
        app.log
    );
    assert_eq!(app.project.tracks[&track_id].devices.len(), before);
    assert_eq!(app.dirty, dirty);
}
