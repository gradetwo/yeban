//! T-FIX-1144：同轨 sampler 与乐器器件并存时，导出报告点名实际发声源。
//!
//! | # | 判据 | 用例 |
//! | :--- | :--- | :--- |
//! | ① | 纯函数：sampler + 鼓机器件 ⇒ 说明实际发声源=鼓机、被忽略=SFZ；单一发声源 ⇒ 空 | `coexistence_notes_name_the_winner_and_the_ignored_source` |
//! | ② | 真导出报告：同轨并存的工程导出后 `source_coexistence_notes` 非空且 `source` 带 `ignored-sources` | `export_report_names_the_ignored_sampler` |
//! | ③ | 单一发声源工程导出报告没有这个字段文本（不回归） | `single_source_export_has_no_coexistence_note` |
//!
//! 红对照：去掉 `source_coexistence_notes` 的导出字段注入后 ② 变红。

use std::fs;

use yeban_app::render_core::source_coexistence_notes;
use yeban_model::DeviceKind;
use yeban_model::drums::DRUM_NOTE_NAMES;
use yeban_model::samples::filled_project;
use yeban_model::{DeviceDefinition, ParameterValue, SamplerBinding};

fn drum_device() -> DeviceDefinition {
    DeviceDefinition {
        id: yeban_model::EntityId::new(),
        name: "Yeban Drum Kit (Synth)".to_owned(),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: DRUM_NOTE_NAMES
            .iter()
            .enumerate()
            .map(|(index, name)| ParameterValue {
                name: (*name).to_owned(),
                value: (36 + index) as f32,
                unit: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

fn with_coexistence() -> yeban_model::YebanProjectV1 {
    let mut project = filled_project();
    let track = project
        .tracks
        .values_mut()
        .find(|track| track.kind == yeban_model::TrackKind::Midi)
        .expect("MIDI 轨");
    track.sampler = Some(SamplerBinding {
        note_octave_override: None,
        path: "/nonexistent/for-pure-test.sfz".to_owned(),
    });
    track.devices.push(drum_device());
    project
}

#[test]
fn coexistence_notes_name_the_winner_and_the_ignored_source() {
    let notes = source_coexistence_notes(&with_coexistence());
    assert_eq!(notes.len(), 1, "并存轨必须点名一次: {notes:?}");
    assert!(
        notes[0].contains("实际发声源=鼓机乐器器件"),
        "必须点名实际发声源: {}",
        notes[0]
    );
    assert!(
        notes[0].contains("SFZ 采样器被忽略"),
        "必须点名被忽略的一方: {}",
        notes[0]
    );

    let single = filled_project();
    assert!(
        source_coexistence_notes(&single).is_empty(),
        "单一发声源不得新增说明"
    );
    let mut sampler_only = filled_project();
    for track in sampler_only.tracks.values_mut() {
        if track.kind == yeban_model::TrackKind::Midi {
            track.sampler = Some(SamplerBinding {
                note_octave_override: None,
                path: "x.sfz".to_owned(),
            });
            track.devices.clear();
            break;
        }
    }
    assert!(source_coexistence_notes(&sampler_only).is_empty());
}

struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new() -> Self {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "yeban-source-coexistence-{}-{}",
            std::process::id(),
            yeban_model::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&path).expect("临时目录");
        Self(path)
    }
    fn join(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_tiny_wav(path: &std::path::Path) {
    use yeban_render::dither::PcmBuffer;
    use yeban_render::wav::{format_of, write_plain_wav};
    let buffer = PcmBuffer::Int16(vec![0; 480]);
    write_plain_wav(path, &format_of(&buffer, 1, 48_000), &buffer).expect("写样本夹具");
}

#[test]
fn export_report_names_the_ignored_sampler() {
    let dir = Scratch::new();
    let wav = dir.join("tone.wav");
    write_tiny_wav(&wav);
    let sfz = dir.join("kit.sfz");
    fs::write(&sfz, "<region> sample=tone.wav key=60\n").expect("写 SFZ");

    let mut project = with_coexistence();
    for track in project.tracks.values_mut() {
        if let Some(binding) = &mut track.sampler {
            binding.path = sfz.display().to_string();
        }
    }
    let out = dir.join("master.wav");
    let report = yeban_app::export_wav::export_wav(&project, &out, Default::default())
        .expect("并存工程仍须能导出");
    assert_eq!(report.source_coexistence_notes.len(), 1, "{report:?}");
    assert!(
        report.source_coexistence_notes[0].contains("SFZ 采样器被忽略"),
        "导出报告必须点名被忽略的 sampler"
    );
    assert!(
        report.source.contains("ignored-sources"),
        "`source` 文案也要响亮说明，实际: {}",
        report.source
    );
}

#[test]
fn single_source_export_has_no_coexistence_note() {
    let dir = Scratch::new();
    let out = dir.join("master.wav");
    let report = yeban_app::export_wav::export_wav(&filled_project(), &out, Default::default())
        .expect("单一发声源导出");
    assert!(
        report.source_coexistence_notes.is_empty(),
        "单一发声源不得新增说明"
    );
    assert!(!report.source.contains("ignored-sources"));
}
