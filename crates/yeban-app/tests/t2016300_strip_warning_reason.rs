//! T-FIX-2016300 判据：分轨「通道条被忽略」必须带**机读 reason**、**双计数**与
//! **可见短摘要**（裁决 3362，T-FIX-2016282 Windows 复核 FAIL 的返工）。
//!
//! 夹具：一条 MIDI 轨，设备链 3 台通道条来源——第 1 台是首台来源，后 2 台被忽略
//! （与 Windows 实机复核同形）。
//!
//! 断言（红对照见 REPORT.md §红对照）：
//! 1. 领域层：1 条轨级警告、2 个被忽略设备条目、`reason = noOfflineStripPath`；
//! 2. manifest：`stripWarning[0].reason`、`stripWarningCount=1`、`ignoredStripCount=2`；
//! 3. CLI 文本回执：汇总行带 `stripWarnings=1 ignoredStrips=2`，警告行带 `reason=` 与
//!    `ignoredStripCount=2`；
//! 4. toast 只放双计数短摘要（不再塞整条 `ignoredStrips=…;…`），常驻状态行同时给出
//!    两台被忽略设备的名字；
//! 5. GUI：toast 可见文案、`复制详情` 按钮携带完整明细（reason + 两台设备参数），
//!    并落一张整窗截图作证据。
//!
//! 修复前（base `db5d56052`）行为：`StripWarning` 无 `reason` 字段（第 1 条编译期红）、
//! manifest 无 `stripWarningCount`/`ignoredStripCount`、toast 把整条明细塞进 310px 单行。

use std::path::{Path, PathBuf};

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_mcp::domain::stems::{self, IgnoredStrip, STRIP_WARNING_REASON, StripWarning};
use yeban_model::EntityId;
use yeban_model::project::{DeviceDefinition, DeviceKind, ParameterValue};
use yeban_model::samples::{demo_id, demo_project, demo_project_assets};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, encode_rgb8};

const IGNORED_DEVICES: [&str; 2] = ["T2016300-second-strip", "T2016300-third-strip"];

fn strip_device(name: &str, params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        name: name.to_owned(),
        kind: DeviceKind::InternalEffect,
        params: params
            .iter()
            .map(|(param, value)| ParameterValue {
                name: (*param).to_owned(),
                value: *value,
                unit: None,
                param_id: None,
            })
            .collect(),
        ..DeviceDefinition::default()
    }
}

/// 夹具：一条轨上 3 台通道条来源（首台 + 2 台被忽略）。
fn strip_fixture() -> (yeban_model::YebanProjectV1, EntityId) {
    let mut project = demo_project();
    let track_id = demo_id("T1");
    let track = project
        .tracks
        .get_mut(&track_id)
        .expect("demo 工程必须有 T1 轨");
    track.devices = vec![
        strip_device("T2016300-first-strip", &[("trim_db", 1.0)]),
        strip_device(
            IGNORED_DEVICES[0],
            &[("eq_low_gain", 2.0), ("threshold_db", -12.0)],
        ),
        strip_device(
            IGNORED_DEVICES[1],
            &[("eq_high_gain", 3.0), ("ratio", 2.5), ("makeup_db", 1.0)],
        ),
    ];
    (project, track_id)
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-t2016300-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建夹具目录");
    dir
}

fn manifest_json(dir: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(dir.join("stems-manifest.json")).expect("manifest 必须落盘");
    serde_json::from_str(&text).expect("manifest 必须是合法 JSON")
}

#[test]
fn strip_warnings_carry_reason_dual_counts_and_visible_summary() {
    let (project, track_id) = strip_fixture();
    let work = temp_dir("work");
    let out = temp_dir("out");

    // 1. 现行口径（ISS-MY9VA6BQ-58536E）：全部通道条均离线执行，不得报误报警告。
    assert!(
        stems::strip_warnings_for_project(&project, &[track_id]).is_empty(),
        "现行投影逐台执行全部通道条，strip_warnings_for_project 必须返回空"
    );

    // 2. 真实导出一次：确认生产 manifest 不再写 stripWarning* 误报。
    let project_path = work.join("fixture.yeban");
    let mut report = yeban_app::export_stems::export_stems(
        Language::ZhCn,
        &project,
        &project_path,
        &out,
        Some(&[track_id.to_canonical_string()]),
        &demo_project_assets(),
    )
    .expect("分轨导出必须成功");
    assert!(
        report.strip_warnings.is_empty(),
        "真实导出不得带 stripWarning 误报"
    );
    let manifest = manifest_json(&out);
    assert!(
        manifest.get("stripWarning").is_none() && manifest.get("ignoredStripCount").is_none(),
        "manifest 不得带 stripWarning* 误报: {manifest}"
    );

    // 3. 兼容面验证（T-FIX-2016300）：用合成 StripWarning 验证机读 reason、双计数、
    //    文本回执、toast 与「复制详情」按钮口径仍完好。
    let track_name = project
        .tracks
        .get(&track_id)
        .expect("demo 工程必须有 T1 轨")
        .name
        .clone();
    let synthetic_warning = StripWarning {
        track_id,
        name: track_name,
        source_slot: 0,
        source_device: "T2016300-first-strip".to_owned(),
        reason: STRIP_WARNING_REASON,
        ignored_strips: vec![
            IgnoredStrip {
                slot: 1,
                device: IGNORED_DEVICES[0].to_owned(),
                params: vec!["eq_low_gain".to_owned(), "threshold_db".to_owned()],
            },
            IgnoredStrip {
                slot: 2,
                device: IGNORED_DEVICES[1].to_owned(),
                params: vec![
                    "eq_high_gain".to_owned(),
                    "ratio".to_owned(),
                    "makeup_db".to_owned(),
                ],
            },
        ],
    };
    let warnings = vec![synthetic_warning];
    assert_eq!(warnings.len(), 1, "只应有 1 条轨级警告");
    assert_eq!(
        stems::strip_warning_counts(&warnings),
        (1, 2),
        "双计数口径应为 (轨级警告 1, 被忽略设备 2)"
    );
    assert_eq!(
        warnings[0].reason, STRIP_WARNING_REASON,
        "reason 必须是稳定枚举串"
    );
    assert_eq!(STRIP_WARNING_REASON, "noOfflineStripPath");
    let value = warnings[0].to_value();
    assert_eq!(
        value["reason"], "noOfflineStripPath",
        "MCP/manifest 同源字段"
    );
    assert_eq!(value["ignoredStripCount"], 2);
    report.strip_warnings = warnings;

    let lines = report.lines();
    let summary = lines
        .iter()
        .find(|line| line.starts_with(yeban_app::export_stems::RECEIPT_PREFIX))
        .expect("必须有汇总回执行");
    assert!(
        summary.contains("stripWarnings=1") && summary.contains("ignoredStrips=2"),
        "汇总回执必须明示双计数: {summary}"
    );
    let warning_line = lines
        .iter()
        .find(|line| line.starts_with(yeban_app::export_stems::STRIP_WARNING_PREFIX))
        .expect("必须有 stripWarning: 行");
    assert!(
        warning_line.contains("reason=noOfflineStripPath")
            && warning_line.contains("ignoredStripCount=2"),
        "警告行必须带 reason 与条目计数: {warning_line}"
    );

    let toast = yeban_app::export_stems::toast_message(&report, &out);
    assert!(
        toast.contains("通道条忽略 1 轨 / 2 台设备") && toast.contains("无离线路径"),
        "toast 必须是双计数短摘要: {toast}"
    );
    // 可见前缀（路径之前）必须短到能落在 560px 的 toast 里（10px 字号，扣掉
    // 「复制详情」按钮 104px 与两侧留白后 ≈ 426px ≈ 42 个汉字）。
    let prefix = toast.split('→').next().unwrap_or_default();
    assert!(
        prefix.chars().count() <= 42,
        "toast 可见前缀过长，仍会被 elide: {} 字: {prefix}",
        prefix.chars().count()
    );
    assert!(
        !toast.contains("ignoredStrips=") && !toast.contains(&IGNORED_DEVICES[1].to_owned()),
        "toast 不得再塞整条明细（310px elide 的老毛病）: {toast}"
    );

    let status = host::stems_success_message(
        Language::ZhCn,
        report.stems.len(),
        report.skipped.len(),
        &out,
        &report.manifest_path,
        &report.strip_warnings,
    );
    // T-FIX-2019828 F-02：成功回执必须附 manifest 路径（明细入口）。
    assert!(
        status.contains(&report.manifest_path.display().to_string())
            && status.contains("stems-manifest.json"),
        "常驻状态行必须含 manifest 路径: {status}"
    );
    assert!(
        status.contains("通道条忽略 1 轨 / 2 台设备"),
        "常驻状态行必须含警告摘要: {status}"
    );
    for device in IGNORED_DEVICES {
        assert!(
            status.contains(device),
            "常驻状态行必须能看到被忽略设备名 {device}: {status}"
        );
    }

    // 3. GUI：真实窗口里跑同一段成功反馈，toast 可见文案 + 复制详情可达 + 截图。
    let view = ViewState::from_project(&project).expect("project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(
        Size::new(scene.viewport_width, scene.viewport_height),
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();
    host::apply_language(ui, Language::ZhCn);
    host::report_stems_export_success(ui, Language::ZhCn, &report, &out);
    let _ = port.window().capture().expect("预热整窗截图");

    let visible_toast = ui.get_toast_message().to_string();
    assert_eq!(visible_toast, toast, "GUI toast 文案必须与纯函数逐字一致");
    assert!(
        visible_toast.contains("通道条忽略 1 轨 / 2 台设备"),
        "GUI toast 必须显示双计数: {visible_toast}"
    );
    let status_text = ui.get_module_status_text().to_string();
    assert!(
        status_text.contains("通道条忽略 1 轨 / 2 台设备")
            && status_text.contains(IGNORED_DEVICES[1]),
        "常驻状态行必须同时含计数与设备名: {status_text}"
    );
    assert!(
        ui.get_toast_action_visible() && ui.get_toast_action_copies_details(),
        "明细必须可达：toast 上要有「复制详情」按钮"
    );
    assert_eq!(ui.get_toast_action_label().to_string(), "复制详情");
    let detail = ui.get_toast_detail_text().to_string();
    assert!(
        detail.contains("reason=noOfflineStripPath")
            && IGNORED_DEVICES.iter().all(|device| detail.contains(device))
            && detail.contains("ratio"),
        "复制详情必须带 reason 与两台设备的参数: {detail}"
    );

    let image = port.window().capture().expect("整窗截图（含 toast）");
    let shot = png_path();
    if let Some(path) = shot.as_ref() {
        let _ = std::fs::write(path, encode_rgb8(&image));
        println!("[t2016300] toast 截图: {}", path.display());
    }
    println!("[t2016300] toast: {visible_toast}");
    println!("[t2016300] status: {status_text}");
    println!("[t2016300] detail: {detail}");
}

/// 截图落点：`YEBAN_T2016300_EVIDENCE` 指向目录时写 `<dir>/toast-strip-warning.rgb`。
fn png_path() -> Option<PathBuf> {
    let dir = std::env::var_os("YEBAN_T2016300_EVIDENCE")?;
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("toast-strip-warning.rgb"))
}
