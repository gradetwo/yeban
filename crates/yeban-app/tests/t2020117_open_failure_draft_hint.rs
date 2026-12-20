//! T-FIX-2020117 F1: a damaged project file must not point at a backup
//! that is never generated; a complete autosave draft beside it is named
//! in the failure message (recovery panel entry is wired host-side).

use std::fs;
use std::path::PathBuf;

use yeban_app::cli::Language;
use yeban_app::open::{OpenError, open_failure_message_in};
use yeban_model::container::ContainerError;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-t2020117-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn write_complete_draft(project: &std::path::Path) -> PathBuf {
    let archive = yeban_model::container::ProjectArchive {
        project: yeban_model::YebanProjectV1::default(),
        history_dag: Vec::new(),
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        proposals: None,
        load_notes: Vec::new(),
    };
    let draft = yeban_app::autosave::draft_path(project);
    yeban_app::save::save_archive_file(&archive, &draft).expect("save draft");
    draft
}

#[test]
fn damaged_project_with_complete_draft_names_the_draft() {
    let dir = temp_dir("with-draft");
    let project = dir.join("song.yeban");
    fs::write(&project, b"truncated garbage").expect("damaged main");
    let draft = write_complete_draft(&project);
    let error = OpenError::Container(ContainerError::EmptyEntryName);
    let zh = open_failure_message_in(&project, &error, Language::ZhCn);
    assert!(zh.contains("损坏或不完整"), "{zh}");
    assert!(zh.contains("不会自动生成备份"), "{zh}");
    assert!(!zh.contains("换一份备份"), "{zh}");
    assert!(
        zh.contains(&draft.display().to_string()),
        "draft must be named: {zh}"
    );
    assert!(zh.contains("恢复面板"), "{zh}");
    let en = open_failure_message_in(&project, &error, Language::EnUs);
    assert!(en.contains("No backup is generated automatically"), "{en}");
    assert!(!en.contains("Try a backup copy"), "{en}");
    assert!(
        en.contains(&draft.display().to_string()),
        "draft must be named: {en}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn damaged_project_without_draft_points_at_no_backup() {
    let dir = temp_dir("no-draft");
    let project = dir.join("song.yeban");
    fs::write(&project, b"truncated garbage").expect("damaged main");
    let error = OpenError::Container(ContainerError::EmptyEntryName);
    for lang in Language::ALL {
        let msg = open_failure_message_in(&project, &error, lang);
        assert!(!msg.contains("换一份备份"), "{lang:?}: {msg}");
        assert!(!msg.contains("Try a backup copy"), "{lang:?}: {msg}");
        assert!(
            !msg.contains("song.yeban.autosave"),
            "{lang:?} must not invent a draft: {msg}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_draft_is_not_named_as_rescue() {
    let dir = temp_dir("corrupt-draft");
    let project = dir.join("song.yeban");
    fs::write(&project, b"truncated garbage").expect("damaged main");
    let draft = yeban_app::autosave::draft_path(&project);
    fs::write(&draft, b"also garbage, not a container at all......").expect("corrupt draft");
    assert!(yeban_app::autosave::recoverable_draft_for(&project).is_none());
    let error = OpenError::Container(ContainerError::EmptyEntryName);
    let zh = open_failure_message_in(&project, &error, Language::ZhCn);
    assert!(!zh.contains("同目录有一份完好的自动保存草稿"), "{zh}");
    assert!(!zh.contains(&draft.display().to_string()), "{zh}");
    let _ = fs::remove_dir_all(&dir);
}
