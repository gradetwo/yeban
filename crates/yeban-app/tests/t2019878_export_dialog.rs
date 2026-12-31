//! T-FIX-2019878: export dialog docs/copy/validation-order/accessibility.
//! Static source assertions (headless box; GUI retest owed on Windows).

fn read(rel: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");
    std::fs::read_to_string(root.join(rel))
        .expect("read source")
        .replace("\r\n", "\n")
}

#[test]
fn a_brief_manual_matches_five_format_dialog() {
    let manual = read("docs/manual/06-export.md");
    assert!(manual.contains("五个显式格式按钮\n  （WAV / BW64 / FLAC / MP3 / OGG）"));
    assert!(manual.contains("输出路径后缀必须与所选按钮一致"));
    assert!(manual.contains("`wav` / `rf64` / `bw64` / `mp3` / `ogg` / `flac` 六种"));
    assert!(!manual.contains("容器与有损编码由**输出路径的后缀**选择"));
    assert!(!manual.contains("格式选择器（WAV / BW64）"));
}

#[test]
fn b_export_button_named_by_container() {
    let dialog = read("crates/yeban-app/ui/dialogs/export_wav_dialog.slint");
    assert!(dialog.contains("property <string> container-name:"));
    assert!(dialog.contains(r#"text: @tr("导出") + " " + root.container-name;"#));
    assert!(
        dialog.contains(r#"accessible-label: @tr("按这些选项导出") + " " + root.container-name;"#)
    );
    // ADM label already five-chip compatible at tip.
    assert!(dialog.contains("ADM 数据目录（BW64 必填）"));
    assert!(!dialog.contains("格式由上方 WAV/BW64 按钮决定"));
}

#[test]
fn d_failure_result_line_carries_stable_code() {
    let host = read("crates/yeban-app/src/host/project_io.rs");
    assert!(host.contains(r#"导出失败 [{}]：{} · 下一步：{}"#));
}

#[test]
fn e_reopen_warns_on_sample_rate_mismatch() {
    let host = read("crates/yeban-app/src/host/exports_library.rs");
    assert!(host.contains("T-FIX-2019878 E"));
    let render = read("crates/yeban-app/src/host/project_io.rs");
    assert!(render.contains("预检 · 采样率 {} Hz 与工程采样率 {} Hz 不一致，导出会被拒绝"));
}

#[test]
fn f_next_step_by_error_category() {
    let io = read("crates/yeban-app/src/host/project_io.rs");
    assert!(io.contains("WavExportError::BitDepthNotSupported { .. } =>"));
    assert!(io.contains("把位深改成 16 或 24，或把格式换成 WAV / BW64 后重试。"));
    // Generic disk advice only on the IO arm, not a catch-all.
    assert_eq!(
        io.matches("检查目标文件夹是否可写、磁盘空间是否足够")
            .count(),
        1
    );
    assert!(!io.contains("        _ => crate::tr!(\"检查目标文件夹是否可写"));
}

#[test]
fn g_parameter_validation_before_overwrite_prompt() {
    let host = read("crates/yeban-app/src/host/exports_library.rs");
    let validate = host.find("T-FIX-2019878 G").expect("validation block");
    let prompt = host
        .find("ui.set_export_wav_overwrite_prompt(true)")
        .expect("overwrite prompt");
    assert!(
        validate < prompt,
        "validation must precede overwrite prompt"
    );
    assert!(host.contains("ensure_bit_depth_supported("));
    assert!(host.contains("WavExportError::SampleRateMismatch {"));
}

#[test]
fn h_comboboxes_expose_accessible_value() {
    let dialog = read("crates/yeban-app/ui/dialogs/export_wav_dialog.slint");
    assert!(dialog.contains("accessible-value: root.sample-rate;"));
    assert!(dialog.contains("accessible-value: root.bit-depth;"));
    assert!(dialog.contains("accessible-value: root.path;"));
    assert!(dialog.contains("accessible-value: root.seconds;"));
}
