//! 判据：工厂模板目录真的带两个可用的入门工程，且模板副本不回写原文件。
//!
//! 本单（T-FIX-2005301）只落内容；「从模板新建以未命名副本打开」的宿主语义
//! 已由 `startup_chooser.rs` 的活窗口判据钉住。这里补两条本单验收：
//! 1. 工厂清单恰好列出单轨键盘、鼓机两个模板，且都通过容器预检；
//! 2. 每个模板都能完整打开，打开后另存为新路径，原 `.yeban` 字节不变。

use std::path::PathBuf;

use yeban_app::open::{ProjectOpenOptions, open_project_document_file};
use yeban_app::save::save_archive_file;
use yeban_app::templates::{TemplateRoots, TemplateSource, list_templates};
use yeban_engine::drums::{DrumVoice, DrumsParams};
use yeban_engine::insert::InsertParams;
use yeban_model::project::{DeviceKind, TrackKind};

fn scratch() -> PathBuf {
    let id = yeban_model::ids::EntityId::new().to_canonical_string();
    let dir = std::env::temp_dir().join(format!(
        "yeban-factory-templates-2005301-{}-{id}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

#[test]
fn factory_templates_list_two_starters_and_open_as_copies() {
    let roots = TemplateRoots::production().expect("生产模板根可解析");
    let listing = list_templates(&roots);
    let factory: Vec<_> = listing
        .entries
        .iter()
        .filter(|entry| entry.source == TemplateSource::Factory)
        .collect();

    assert_eq!(
        factory.len(),
        2,
        "工厂模板清单必须恰好两条，实际 {:?}",
        factory
            .iter()
            .map(|entry| (&entry.style, &entry.substyle, &entry.name))
            .collect::<Vec<_>>()
    );
    assert_eq!(factory[0].style, "入门");
    assert_eq!(factory[0].substyle, "键盘");
    assert_eq!(factory[0].name, "单轨键盘入门");
    assert_eq!(factory[1].style, "入门");
    assert_eq!(factory[1].substyle, "鼓机");
    assert_eq!(factory[1].name, "鼓机入门");
    for entry in &factory {
        assert!(
            entry.valid,
            "模板 `{}` 必须通过容器预检：{:?}",
            entry.name, entry.invalid_reason
        );
    }

    let dir = scratch();
    let expected = [
        ("单轨键盘入门", 1, -6.0, "Init Keyboard"),
        ("鼓机入门", 1, -3.0, "Drum Machine"),
    ];
    for (entry, (name, track_count, volume_db, instrument)) in factory.iter().zip(expected) {
        assert_eq!(entry.name, name);
        let bytes_before = std::fs::read(&entry.path).expect("读模板原字节");
        assert!(!bytes_before.is_empty(), "模板不能是空文件");

        let opened = open_project_document_file(
            &entry.path,
            &ProjectOpenOptions {
                strict_missing_assets: true,
                strict_preset_references: true,
                ..Default::default()
            },
        )
        .unwrap_or_else(|error| panic!("模板 `{}` 必须能完整打开：{error}", entry.name));
        let project = &opened.archive.project;
        let tracks: Vec<_> = project
            .tracks
            .values()
            .filter(|track| track.kind != TrackKind::Master)
            .collect();
        assert_eq!(tracks.len(), track_count, "模板必须是单轨入门工程");
        let track = tracks[0];
        assert_eq!(track.kind, TrackKind::Midi);
        assert!(
            (track.volume_db - volume_db).abs() < f32::EPSILON,
            "轨道电平必须是 {volume_db} dB，实际 {}",
            track.volume_db
        );
        assert!(
            track
                .devices
                .iter()
                .any(|device| device.name == instrument
                    && device.kind == DeviceKind::InternalInstrument),
            "模板必须带内置音源 `{instrument}`"
        );
        assert_eq!(
            track
                .devices
                .iter()
                .filter(|device| device.kind == DeviceKind::InternalEffect)
                .count(),
            2,
            "模板必须带两条预调效果（Channel Strip + Room Reverb）"
        );
        assert!(
            track
                .devices
                .iter()
                .any(|device| device.name == "Channel Strip"),
            "缺 Channel Strip 预调"
        );
        assert!(
            track
                .devices
                .iter()
                .any(|device| device.name == "Room Reverb"),
            "缺 Room Reverb 预调"
        );
        assert!(
            track.clips.is_empty() && project.clip_pool.is_empty(),
            "入门模板只留配置，不能带片段内容"
        );
        let inserts = InsertParams::from_devices(&track.devices, 48_000, project.bpm);
        assert!(
            !inserts.strip().is_empty(),
            "Channel Strip 参数必须被引擎识别，不能只是 UI 摆设"
        );
        assert!(
            !inserts.reverb().is_empty(),
            "Room Reverb 参数必须被引擎识别，不能只是 UI 摆设"
        );
        if name == "鼓机入门" {
            let drums = DrumsParams::from_devices(&track.devices)
                .expect("鼓机设备必须被引擎识别（五个 GM 键位齐全）");
            assert_eq!(drums.notes().note_for(DrumVoice::Kick), 36);
            assert_eq!(drums.notes().note_for(DrumVoice::Snare), 38);
            assert_eq!(drums.notes().note_for(DrumVoice::ClosedHat), 42);
            assert_eq!(drums.notes().note_for(DrumVoice::OpenHat), 46);
            assert_eq!(drums.notes().note_for(DrumVoice::Clap), 39);
        }

        let copy_path = dir.join(format!("{name}-copy.yeban"));
        save_archive_file(&opened.archive, &copy_path).expect("模板副本必须能另存");
        let reopened = open_project_document_file(
            &copy_path,
            &ProjectOpenOptions {
                strict_missing_assets: true,
                strict_preset_references: true,
                ..Default::default()
            },
        )
        .expect("另存的模板副本必须能重开");
        assert_eq!(reopened.archive.project.title, project.title);
        assert_eq!(
            std::fs::read(&entry.path).expect("再读模板原字节"),
            bytes_before,
            "打开并另存副本之后，模板原文件必须一字节不变"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}
