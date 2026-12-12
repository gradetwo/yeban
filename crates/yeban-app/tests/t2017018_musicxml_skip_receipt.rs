//! T-FIX-2017018（裁决 4279 / 审计 T-AUDIT-20261212-264 M1）：MusicXML 解析期
//! 被跳过的元素（指法/弦位等）**不许静默**——app 层导入报告、CLI 回执行与 GUI
//! 回执/告警都必须带「类数 / 次数 / 逐类明细」，且八份词表都有对应 msgid。
//!
//! 运行：`cargo test -p yeban-app --test t2017018_musicxml_skip_receipt`

use std::path::PathBuf;

use yeban_app::import_midi::ImportSkippedElements;
use yeban_app::import_musicxml::{
    gui_skip_summary, import_musicxml_file_with_options, imported_musicxml_line,
    read_score_with_report,
};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_midi::import::MidiImportOptions;
use yeban_model::samples::filled_project;

/// 仓库内夹具的绝对路径（`CARGO_MANIFEST_DIR` = `crates/yeban-app`）。
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn open_port() -> UndoPort {
    let session = UndoSession::open("t2017018", "test", filled_project(), 1)
        .expect("filled_project 必须能开会话");
    UndoPort::new(session)
}

/// 判据 1：含 `<technical>` 的谱经 app 读盘路径 → 解析回执非空、点名 `technical`。
#[test]
fn technical_elements_reach_the_app_parse_receipt() {
    let (score, skips) =
        read_score_with_report(&fixture("t2017018_technical.musicxml")).expect("夹具必须能解析");
    assert!(!score.parts.is_empty(), "夹具必须解析出部件");
    assert!(!skips.is_empty(), "`<technical>` 不能被静默吞掉");
    assert!(
        skips.detail().contains("technical"),
        "明细必须点名被跳过的元素：{}",
        skips.detail()
    );
    assert!(
        skips.skipped_occurrences() >= 2,
        "两处 <technical> 必须计入次数：{}",
        skips.skipped_occurrences()
    );
}

/// 判据 2：app 导入报告与 CLI 回执行都带跳过计数（红对照：映射体被删即失败）。
#[test]
fn app_report_and_cli_line_carry_skip_counts() {
    let port = open_port();
    let report = import_musicxml_file_with_options(
        &port,
        &fixture("t2017018_technical.musicxml"),
        &MidiImportOptions::default(),
        1,
    )
    .expect("导入必须成功");
    assert!(!report.skips.is_empty(), "app 报告必须保留跳过回执");
    let line = imported_musicxml_line(&report);
    assert!(
        line.contains(&format!(
            "skippedElements={}",
            report.skips.skipped_element_count()
        )),
        "CLI 回执行必须带类数：{line}"
    );
    assert!(
        line.contains(&format!(
            "skippedOccurrences={}",
            report.skips.skipped_occurrences()
        )),
        "CLI 回执行必须带次数：{line}"
    );
    assert!(line.contains("technical"), "CLI 回执行必须带元素名：{line}");

    let summary: ImportSkippedElements =
        gui_skip_summary(&report.skips).expect("非空跳过必须产出 GUI 回执载体");
    assert_eq!(summary.classes, report.skips.skipped_element_count());
    assert_eq!(summary.occurrences, report.skips.skipped_occurrences());
    assert!(summary.detail.contains("technical"));
}

/// 判据 3：零跳过时不得凭空造读数（守卫误报）。
#[test]
fn clean_score_reports_zero_skips_and_no_alert_payload() {
    let port = open_port();
    let report = import_musicxml_file_with_options(
        &port,
        &fixture("t2017018_clean.musicxml"),
        &MidiImportOptions::default(),
        1,
    )
    .expect("导入必须成功");
    assert!(report.skips.is_empty());
    let line = imported_musicxml_line(&report);
    assert!(line.contains("skippedElements=0"), "{line}");
    assert!(line.contains("skippedDetail=\"skipped=none\""), "{line}");
    assert!(gui_skip_summary(&report.skips).is_none());
}

/// 判据 4：GUI 告警用到的 msgid 在八份词表里各恰好一条。
#[test]
fn skip_alert_msgid_exists_once_in_every_catalog() {
    const MSGID: &str = "MusicXML 导入跳过了 {} 类/{} 次元素：{}";
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("translations");
    for lang in [
        "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ] {
        let path = root.join(lang).join("LC_MESSAGES").join("yeban-app.po");
        let body = std::fs::read_to_string(&path).expect("词表必须存在");
        assert_eq!(
            body.matches(MSGID).count(),
            1,
            "{} 必须恰好一条 msgid",
            path.display()
        );
    }
}
