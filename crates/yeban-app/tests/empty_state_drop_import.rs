//! T-FIX-2005342：空态拖放导入的判据。
//!
//! 纯函数部分钉住"音频 / MIDI / 不支持"三路分派；源码守卫部分钉住空态
//! `DropArea`、可见拖放态与宿主读点确实存在（活窗口拖放由 CI 执行）。
//!
//! ⚠ 本文件是否在本机执行见回执；AGENTS.md §5 把 app test 判绿交给 CI。

use std::path::Path;

use yeban_app::host::{DropImportKind, drop_import_kind};

#[test]
fn classifies_supported_and_unsupported_files() {
    assert_eq!(
        drop_import_kind(Path::new("loop.wav")),
        DropImportKind::Audio
    );
    assert_eq!(
        drop_import_kind(Path::new("LOOP.WAV")),
        DropImportKind::Audio
    );
    assert_eq!(
        drop_import_kind(Path::new("song.mid")),
        DropImportKind::Midi
    );
    assert_eq!(
        drop_import_kind(Path::new("song.MIDI")),
        DropImportKind::Midi
    );
    assert_eq!(
        drop_import_kind(Path::new("notes.txt")),
        DropImportKind::Unsupported
    );
    assert_eq!(
        drop_import_kind(Path::new("no-extension")),
        DropImportKind::Unsupported
    );
}

#[test]
fn empty_state_wires_drop_area_and_visible_state() {
    let arrangement = include_str!("../ui/arrangement.slint");
    for marker in [
        "arrangement-empty-drop-zone",
        "DropArea {",
        "dropped(event) => { root.drop-files(event.data); event.proposed-action }",
        "parent.has-drag",
    ] {
        assert!(arrangement.contains(marker), "编排层空态缺少 {marker}");
    }

    let app = include_str!("../ui/app.slint");
    assert!(app.contains("callback drop-files(data-transfer)"));
    assert!(app.contains("drop-files(data) => { root.drop-files(data); }"));

    let host = include_str!("../src/host.rs");
    assert!(host.contains("pub fn wire_drop_import"));
    assert!(host.contains("file_paths()"));
    assert!(host.contains("不支持拖入的文件类型"));
}
