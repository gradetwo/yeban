//! T-FIX-2016689 判据：`yeban-diagnostics` 除 `redact_root_home` 之外的公开 API
//! crate 层判据（此前 566 行实现只有 1 个测试）。
//!
//! 覆盖：`redact`（二进制原样、HOME 针）、`unavailable_*` 三件套、
//! `export_diagnostics`（条目集合 / 清单 / 非法条目名 / 输出目录缺失 / 落盘一致）、
//! `collect_bundle_from`（配置读取与脱敏、日志与崩溃占位、超长截尾、非法名与重复名过滤）。
//!
//! 全部写临时目录，不碰真实家目录；不改进程环境变量（避免与并行测试互相影响）。
//!
//! 红对照（回执 §4）：把 `export_diagnostics` 里 `sanitize_bundle_entry_name` 的
//! `name.contains('/')` 分支去掉，`illegal_entry_names_are_refused` 立即红（`../evil.txt`
//! 会被当成合法名写进 `logs/../evil.txt`）。

use std::io::Read as _;
use std::path::{Path, PathBuf};

use yeban_diagnostics::{
    BundleInputs, DiagError, ExportPolicy, collect_bundle_from, export_diagnostics, redact,
    unavailable_config_json, unavailable_config_json_with_reason, unavailable_crashes_entry,
    unavailable_logs_entry,
};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-diag-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn zip_entry_names(bytes: &[u8]) -> Vec<String> {
    let cursor = std::io::Cursor::new(bytes.to_vec());
    let mut zip = zip::ZipArchive::new(cursor).expect("诊断包必须是可读 zip");
    (0..zip.len())
        .map(|index| {
            zip.by_index(index)
                .expect("读条目")
                .name()
                .expect("条目名")
                .into_owned()
        })
        .collect()
}

fn zip_entry_bytes(bytes: &[u8], name: &str) -> Vec<u8> {
    let cursor = std::io::Cursor::new(bytes.to_vec());
    let mut zip = zip::ZipArchive::new(cursor).expect("诊断包必须是可读 zip");
    let mut entry = zip.by_name(name).expect("条目必须存在");
    let mut out = Vec::new();
    entry.read_to_end(&mut out).expect("读条目字节");
    out
}

/// 判据 1：`redact` 对非 UTF-8 字节原样返回（二进制条目不许被改写），对纯文本原样保留。
#[test]
fn redact_keeps_binary_and_plain_text_intact() {
    let binary = [0xff_u8, 0xfe, 0x00, 0x80, 0x81];
    assert_eq!(redact(&binary), binary, "非 UTF-8 必须原样保留");

    let plain = b"level=info path=project.yeban".to_vec();
    assert_eq!(redact(&plain), plain, "不含家目录的文本不得改动");
}

/// 判据 2：`$HOME` 绝对路径必须被替换成字面量 `$HOME`（用真实家目录构造输入，不改环境）。
#[test]
fn redact_replaces_the_real_home_prefix() {
    let Ok(home) = std::env::var("HOME") else {
        return; // 无 HOME 的容器环境：本条判据不适用（不伪造环境）
    };
    if home.is_empty() || home == "/" {
        return;
    }
    let sample = format!(r#"{{"path":"{home}/Music/take.wav"}}"#);
    let redacted = String::from_utf8(redact(sample.as_bytes())).expect("UTF-8");
    assert!(
        redacted.contains("$HOME/Music/take.wav"),
        "家目录必须脱敏: {redacted}"
    );
    assert!(
        !redacted.contains(&format!("{home}/Music")),
        "真实家目录不得留在包里: {redacted}"
    );
}

/// 判据 3：`unavailable_config_json*` 的 JSON 形状与转义（含脱敏、引号与反斜杠）。
#[test]
fn unavailable_config_json_is_well_formed_and_escaped() {
    let plain = unavailable_config_json();
    assert!(plain.contains(r#""source":"unavailable""#), "{plain}");
    assert!(plain.contains(r#""note":"#), "{plain}");

    let with_quotes = unavailable_config_json_with_reason(r#"can"t \read"#);
    assert!(
        with_quotes.contains(r#""source":"unavailable""#),
        "{with_quotes}"
    );
    assert!(
        with_quotes.contains(r#"can\"t \\read"#),
        "引号与反斜杠必须转义: {with_quotes}"
    );
}

/// 判据 4：日志 / 崩溃占位条目 —— 固定名 `unavailable.txt`、正文点明 status 与原因。
#[test]
fn unavailable_entries_are_explicit_placeholders() {
    for (name, body) in [
        unavailable_logs_entry("no logs"),
        unavailable_crashes_entry("no crashes"),
    ] {
        assert_eq!(name, "unavailable.txt", "占位条目名固定");
        let text = String::from_utf8(body).expect("UTF-8");
        assert!(text.contains("status=unavailable"), "{text}");
        assert!(text.contains("reason="), "{text}");
    }
    let (_, logs) = unavailable_logs_entry("needle-log");
    assert!(String::from_utf8_lossy(&logs).contains("needle-log"));
    let (_, crashes) = unavailable_crashes_entry("needle-crash");
    assert!(String::from_utf8_lossy(&crashes).contains("needle-crash"));
}

/// 判据 5：`export_diagnostics` 落在不存在的目录上必须响亮拒绝，不生成任何文件。
#[test]
fn missing_out_dir_is_refused() {
    let dir = scratch("missing").join("does-not-exist");
    let error = export_diagnostics(&dir, BundleInputs::default(), ExportPolicy::default())
        .expect_err("不得静默成功");
    match error {
        DiagError::MissingOutDir(path) => assert_eq!(path, dir),
        other => panic!("必须是 MissingOutDir，实际: {other}"),
    }
    assert!(!dir.exists(), "拒绝时不得创建目录");
}

/// 判据 6：非法条目名（含 `..`、`/`、`\`、NUL、空名）必须拒绝，且不落盘。
#[test]
fn illegal_entry_names_are_refused() {
    let out = scratch("illegal");
    for bad in [
        "../evil.txt",
        "logs/../../evil.txt",
        "a/b.txt",
        r"a\b.txt",
        "..",
        "",
    ] {
        let logs = vec![(bad.to_owned(), b"payload".to_vec())];
        let result = export_diagnostics(
            &out,
            BundleInputs {
                logs: &logs,
                ..BundleInputs::default()
            },
            ExportPolicy::default(),
        );
        let error = result.expect_err(&format!("非法条目名 {bad:?} 必须被拒绝"));
        assert!(
            matches!(error, DiagError::Io(_)),
            "非法条目名 {bad:?} 必须是 Io 类错误，实际: {error}"
        );
    }
    let leftovers: Vec<_> = std::fs::read_dir(&out)
        .expect("读输出目录")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name())
        .collect();
    assert!(leftovers.is_empty(), "拒绝后不得留任何文件: {leftovers:?}");
    let _ = std::fs::remove_dir_all(&out);
}

/// 判据 7：正常采集 —— 条目集合、字节数、sha256 形状与 MANIFEST 一致性。
#[test]
fn export_lists_every_entry_and_matches_the_manifest() {
    let out = scratch("export");
    let logs = vec![("session.log".to_owned(), b"line=1\n".to_vec())];
    let crashes = vec![("panic.txt".to_owned(), b"boom\n".to_vec())];
    let project = vec![("song.yeban".to_owned(), b"{}".to_vec())];
    let report = export_diagnostics(
        &out,
        BundleInputs {
            state_json: Some(r#"{"engine":"idle"}"#),
            config_json: Some(r#"{"theme":"flat"}"#),
            logs: &logs,
            crashes: &crashes,
            project: &project,
            ..BundleInputs::default()
        },
        ExportPolicy::default(),
    )
    .expect("正常采集必须成功");

    let names: Vec<&str> = report.entries.iter().map(|e| e.name.as_str()).collect();
    for expected in [
        "env.txt",
        "git.txt",
        "engine-state.json",
        "config.json",
        "logs/session.log",
        "crashes/panic.txt",
        "project/song.yeban",
        "MANIFEST.txt",
    ] {
        assert!(names.contains(&expected), "缺条目 {expected}: {names:?}");
    }
    let manifest = report
        .entries
        .iter()
        .find(|e| e.name == "MANIFEST.txt")
        .expect("必须有 MANIFEST.txt");
    assert_eq!(
        report.entries.len(),
        8,
        "8 个条目（含 MANIFEST 自身）: {names:?}"
    );
    assert_eq!(manifest.sha256.len(), 64, "sha256 必须是 64 位十六进制");
    assert!(
        manifest
            .sha256
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "sha256 必须小写十六进制: {}",
        manifest.sha256
    );

    let file_bytes = std::fs::read(&report.path).expect("读诊断包");
    assert_eq!(
        file_bytes.len() as u64,
        report.bytes,
        "报告字节数与文件一致"
    );
    assert_eq!(report.sha256.len(), 64);
    let inner_names = zip_entry_names(&file_bytes);
    assert_eq!(
        inner_names.len(),
        report.entries.len(),
        "zip 内条目数与报告一致: {inner_names:?}"
    );
    for entry in &report.entries {
        let bytes = zip_entry_bytes(&file_bytes, &entry.name);
        assert_eq!(
            bytes.len() as u64,
            entry.bytes,
            "条目 {} 的字节数与报告一致",
            entry.name
        );
    }
    let manifest_text =
        String::from_utf8(zip_entry_bytes(&file_bytes, "MANIFEST.txt")).expect("MANIFEST 是文本");
    assert!(manifest_text.contains("schema=1"), "{manifest_text}");
    assert!(
        manifest_text.contains("logs/session.log") && manifest_text.contains("crashes/panic.txt"),
        "MANIFEST 必须逐条登记实际写进 zip 的条目: {manifest_text}"
    );
    let _ = std::fs::remove_dir_all(&out);
}

/// 判据 8：`collect_bundle_from` —— 读到真实 settings 并脱敏；无日志/崩溃时给占位条目（绝不静默留空）。
#[test]
fn collect_reads_settings_and_never_leaves_logs_or_crashes_empty() {
    let root = scratch("collect");
    let settings = root.join("settings.json");
    std::fs::write(&settings, br#"{"sample_rate":48000}"#).expect("写 settings");

    let collected = collect_bundle_from(Some(&settings), None, None, Vec::new(), Vec::new());
    assert_eq!(collected.config_json, r#"{"sample_rate":48000}"#);
    assert_eq!(collected.logs.len(), 1, "无日志时必须给一条占位");
    assert_eq!(collected.logs[0].0, "unavailable.txt");
    assert_eq!(collected.crashes.len(), 1, "无崩溃时必须给一条占位");
    assert_eq!(collected.crashes[0].0, "unavailable.txt");

    let missing = root.join("nope.json");
    let absent = collect_bundle_from(Some(&missing), None, None, Vec::new(), Vec::new());
    assert!(
        absent.config_json.contains(r#""source":"unavailable""#),
        "settings 不存在必须给不可用标记: {}",
        absent.config_json
    );
    let none = collect_bundle_from(None, None, None, Vec::new(), Vec::new());
    assert!(none.config_json.contains(r#""source":"unavailable""#));

    let empty = root.join("empty.json");
    std::fs::write(&empty, b"   ").expect("写空 settings");
    let blank = collect_bundle_from(Some(&empty), None, None, Vec::new(), Vec::new());
    assert!(
        blank.config_json.contains("settings file is empty"),
        "空 settings 必须显式说明: {}",
        blank.config_json
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 判据 8b（T-FIX-2020532）：无日志时 unavailable 原因如实区分情形，
/// 不用一句笼统的「没找到」冒充全部。
#[test]
fn logs_unavailable_reason_names_the_actual_cause() {
    let root = scratch("logs-reason");

    let no_dir = collect_bundle_from(None, None, None, Vec::new(), Vec::new());
    let body = String::from_utf8_lossy(&no_dir.logs[0].1).into_owned();
    assert!(
        body.contains("no log directory is configured"),
        "未配置日志目录必须如实说明: {body}"
    );

    let absent_dir = root.join("no-such-logs");
    let absent = collect_bundle_from(None, Some(&absent_dir), None, Vec::new(), Vec::new());
    let body = String::from_utf8_lossy(&absent.logs[0].1).into_owned();
    assert!(
        body.contains("log directory does not exist"),
        "日志目录不存在必须如实说明: {body}"
    );

    let empty_dir = root.join("empty-logs");
    std::fs::create_dir_all(&empty_dir).expect("建空日志目录");
    let empty = collect_bundle_from(None, Some(&empty_dir), None, Vec::new(), Vec::new());
    let body = String::from_utf8_lossy(&empty.logs[0].1).into_owned();
    assert!(
        body.contains("contains no .log or .txt files"),
        "日志目录为空必须如实说明: {body}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 判据 9：`collect_bundle_from` 采集日志目录、超长日志截尾保留、非法名与重复名过滤。
#[test]
fn collect_caps_huge_logs_and_filters_bad_names() {
    let root = scratch("logs");
    let log_dir = root.join("logs");
    std::fs::create_dir_all(&log_dir).expect("建日志目录");
    std::fs::write(log_dir.join("session.log"), b"tail-marker\n").expect("写日志");
    std::fs::write(log_dir.join("huge.log"), vec![b'x'; 300 * 1024]).expect("写超长日志");
    std::fs::write(log_dir.join("ignored.bin"), b"bin").expect("写非日志扩展名");

    let extra = vec![
        ("session.log".to_owned(), b"duplicate\n".to_vec()),
        ("../escape.log".to_owned(), b"escape\n".to_vec()),
        ("empty.log".to_owned(), Vec::new()),
    ];
    let collected = collect_bundle_from(None, Some(&log_dir), None, extra, Vec::new());
    let names: Vec<&str> = collected.logs.iter().map(|(n, _)| n.as_str()).collect();
    assert!(names.contains(&"session.log"), "{names:?}");
    assert!(names.contains(&"huge.log"), "{names:?}");
    assert!(!names.contains(&"ignored.bin"), "只收 log/txt: {names:?}");
    assert!(
        !names.contains(&"escape.log"),
        "非法名必须被丢弃: {names:?}"
    );
    assert!(
        !names.contains(&"empty.log"),
        "空内容条目必须被丢弃: {names:?}"
    );
    assert_eq!(
        names.iter().filter(|n| **n == "session.log").count(),
        1,
        "重名只保留第一条: {names:?}"
    );
    let session = collected
        .logs
        .iter()
        .find(|(n, _)| n == "session.log")
        .expect("session.log");
    assert_eq!(
        session.1, b"duplicate\n",
        "调用方给的第一条优先于磁盘同名文件"
    );
    let huge = collected
        .logs
        .iter()
        .find(|(n, _)| n == "huge.log")
        .expect("huge.log");
    let huge_head = String::from_utf8_lossy(&huge.1[..40.min(huge.1.len())]).to_string();
    assert!(
        huge_head.starts_with("[truncated: showing last bytes]"),
        "超长日志必须显式标截尾: {huge_head}"
    );
    assert!(
        huge.1.len() < 300 * 1024,
        "截尾后必须小于原文: {}",
        huge.1.len()
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 判据 10：`settings.json.corrupt-*` 兜底文件必须被收进 `crashes/`，且空目录下仍有占位。
#[test]
fn corrupt_settings_backups_land_in_crashes() {
    let root = scratch("corrupt");
    let settings = root.join("settings.json");
    std::fs::write(&settings, b"{}").expect("写 settings");
    std::fs::write(root.join("settings.json.corrupt-1700000000"), b"broken").expect("写兜底");

    let collected = collect_bundle_from(Some(&settings), None, None, Vec::new(), Vec::new());
    let names: Vec<&str> = collected.crashes.iter().map(|(n, _)| n.as_str()).collect();
    assert!(
        names.contains(&"settings.json.corrupt-1700000000"),
        "坏配置兜底必须进 crashes/: {names:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 判据 11：`DiagError` 的 Display 必须给出可定位的类别文案（不许空字符串）。
#[test]
fn diag_error_messages_name_the_failure_class() {
    let cases = [
        DiagError::Io("disk".to_owned()),
        DiagError::Zip("central directory".to_owned()),
        DiagError::MissingOutDir(Path::new("/tmp/none").to_path_buf()),
    ];
    for error in cases {
        let text = error.to_string();
        assert!(!text.trim().is_empty(), "错误文案不能为空");
        assert!(
            text.contains("诊断包") || text.contains("输出目录"),
            "文案必须点明失败类别: {text}"
        );
    }
}

/// 判据 12（T-FIX-2020626 / ISS-MYA403VT-7FCC91）：同名诊断包已存在时，
/// 默认（`overwrite=false`）响亮拒绝且不改动预置/用户文件；授权覆盖才替换，
/// 并在回执 `overwritten` 披露。
#[test]
fn existing_bundle_is_refused_by_default_and_disclosed_when_overwritten() {
    let out = scratch("overwrite");
    let logs = [("session.log".to_owned(), b"line=1\n".to_vec())];
    let inputs = || BundleInputs {
        state_json: Some(r#"{"engine":"idle"}"#),
        logs: &logs,
        ..BundleInputs::default()
    };

    // 包名内嵌 epoch 秒戳（`yeban-diagnostics-<sec>-<sha7>.zip`），同名碰撞只在
    // 两次导出的同一秒内发生：对齐到秒起点再跑，跨秒则重试整段场景。
    let mut verified = false;
    for attempt in 0..5 {
        align_to_second_start();
        let first =
            export_diagnostics(&out, inputs(), ExportPolicy::default()).expect("首次导出必须成功");
        assert!(!first.overwritten, "首次导出不存在旧包: {first:?}");

        // 预置/用户文件被篡改：模拟已存在的同名包。
        std::fs::write(&first.path, b"TAMPER-SENTINEL").expect("写入预置包");

        // 默认策略：拒绝覆盖，哨兵原样保留。
        match export_diagnostics(&out, inputs(), ExportPolicy::default()) {
            Err(DiagError::TargetExists(path)) => {
                assert_eq!(path, first.path);
                assert_eq!(
                    std::fs::read(&first.path).expect("读预置包"),
                    b"TAMPER-SENTINEL",
                    "拒绝后预置包不得被改动"
                );
            }
            Ok(other) => {
                // 跨秒：第二次导出拿到了新名字，哨兵未被顶掉 → 重试。
                assert_ne!(
                    other.path, first.path,
                    "attempt {attempt}: 静默覆盖了预置包"
                );
                assert_eq!(
                    std::fs::read(&first.path).expect("读预置包"),
                    b"TAMPER-SENTINEL",
                    "attempt {attempt}: 预置包被改动"
                );
                continue;
            }
            Err(other) => panic!("同名包必须 TargetExists，实际: {other:?}"),
        }

        // 显式授权覆盖：替换旧包并披露 overwritten。
        match export_diagnostics(&out, inputs(), ExportPolicy { overwrite: true }) {
            Ok(replaced) if replaced.path == first.path => {
                assert!(
                    replaced.overwritten,
                    "覆盖了已存在旧包必须披露: {replaced:?}"
                );
                assert_ne!(
                    std::fs::read(&first.path).expect("读新包"),
                    b"TAMPER-SENTINEL",
                    "授权覆盖后旧哨兵必须被替换"
                );
                verified = true;
                break;
            }
            Ok(_) => continue, // 跨秒：换了名字，重试整段场景
            Err(other) => panic!("授权覆盖后必须成功: {other:?}"),
        }
    }
    assert!(verified, "5 次对齐尝试都跨秒，未能复现同秒同名场景");
    let _ = std::fs::remove_dir_all(&out);
}

/// 睡到下一个整秒刚过（毫秒 < 50 即视为已在秒首）。
fn align_to_second_start() {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_millis())
        .unwrap_or(0);
    if millis > 50 {
        std::thread::sleep(std::time::Duration::from_millis(u64::from(1000 - millis)));
    }
}
