//! T-FIX-2002003：TUI 的真峰值 / LUFS 只读测量显示。
//!
//! 判据只读既有生产渲染路径，不另造音频：`:export wav` 后显示这次导出的测量，
//! `:measure` 只渲染与测量、不写盘；不可测的量必须写明原因，⛔ 不写成 0。

use std::path::PathBuf;

use ratatui::Terminal;
use ratatui::backend::TestBackend;

use yeban_app::export_wav::WavMeasurement;
use yeban_tui::app::{App, PLATFORM_TRUE_PEAK_REFERENCE_DBTP, measurement_line};
use yeban_tui::ui;

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-tui-measurement-{}-{tag}.wav",
        std::process::id()
    ))
}

#[test]
fn export_reports_read_only_true_peak_and_lufs() {
    let mut app = App::with_demo().expect("demo app");
    let path = temp_path("export");
    let receipt = app.export_wav(&path).expect("export");

    let measured = receipt.measurement.expect("48 kHz 演示工程必须测得出");
    assert!(measured.true_peak_dbtp.is_some(), "非静音导出必须有真峰值");
    assert!(
        measured.integrated_lufs.is_some(),
        "5 s 演示工程必须有积分响度"
    );
    let line = app.log.last().cloned().unwrap_or_default();
    assert!(line.starts_with("实测 ·"), "底栏必须显示实测行：{line}");
    assert!(line.contains("dBTP"), "必须显示真峰值：{line}");
    assert!(line.contains("LUFS"), "必须显示积分响度：{line}");
    assert!(
        line.contains(&format!(
            "参考上限 {PLATFORM_TRUE_PEAK_REFERENCE_DBTP:.1} dBTP"
        )),
        "必须显示 -1.0 dBTP 只读参考：{line}"
    );
    assert!(path.is_file(), "导出文件必须真的落盘");
    let _ = std::fs::remove_file(path);
}

#[test]
fn measure_command_displays_without_exporting() {
    let mut app = App::with_demo().expect("demo app");
    app.execute_command("measure");
    let line = app.log.last().cloned().unwrap_or_default();
    assert!(line.starts_with("实测 ·"), "命令必须显示实测行：{line}");
    assert!(line.contains("dBTP") && line.contains("LUFS"), "{line}");
    assert!(app.last_export.is_none(), ":measure 不得写盘或伪造导出回执");

    // 底栏日志行确实画到了界面上。
    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
    let buffer = terminal.backend().buffer().clone();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    assert!(text.contains("实测 ·"), "底栏必须画出实测行：\n{text}");
}

#[test]
fn unmeasurable_readings_name_the_reason_instead_of_zero() {
    let short_silent = WavMeasurement {
        true_peak_dbtp: None,
        integrated_lufs: None,
        loudness_range_lu: None,
    };
    let line = measurement_line(48_000, 2, 4_800, Some(short_silent));
    assert!(line.contains("不可测（全静音）"), "{line}");
    assert!(line.contains("不可测（短于 400 ms 积分窗）"), "{line}");
    assert!(line.contains("不可测（短于 3 s）"), "{line}");
    assert!(!line.contains("0.0 LUFS"), "⛔ 不可测不得伪装成 0：{line}");

    let unsupported = measurement_line(22_050, 2, 4_800, None);
    assert!(unsupported.contains("采样率不在 BS.1770"), "{unsupported}");

    let measured = WavMeasurement {
        true_peak_dbtp: Some(-1.5),
        integrated_lufs: Some(-14.0),
        loudness_range_lu: Some(6.0),
    };
    let line = measurement_line(48_000, 2, 240_000, Some(measured));
    assert!(line.contains("-1.50 dBTP"), "{line}");
    assert!(line.contains("低于参考 0.50 dB"), "{line}");
    assert!(
        line.contains("-14.0 LUFS") && line.contains("6.0 LU"),
        "{line}"
    );
}
