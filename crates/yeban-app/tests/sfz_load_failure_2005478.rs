//! 判据（T-FIX-2005478）：SFZ 装载失败须响亮报错并给出原因。
//!
//! 实机验证 T-WIN-VAL-20261204-130 三项失败：
//! * P1 空轨 SFZ 菜单 60 秒无响应（接线与后台线程已核实无阻塞；本单的直接改进
//!   是失败路径响亮化——失败不再静默停在「加载中…」/ 空面板）；
//! * P2 损坏 SFZ 空窗 60 秒无解析报错；
//! * P3 缺失文件原因文本未明确 os error。
//!
//! ## 判定量
//!
//! * 损坏 SFZ → `load_sfz_with_instrument` 在秒级内返回解析错误，
//!   且按 GUI 回执格式展开的详情面板首行「失败原因」含该解析错误原文；
//! * 缺失样本 SFZ → `build_region_samples` 的诊断行含 os error 文本，
//!   且按 GUI 回执格式（含 `missing_sample_reasons` 字段）展开的详情面板
//!   「缺失样本」行含 os error 文本；
//! * 空文件（0 region）→ 装载层返回 Ok 但样本表为空，GUI 的缺样本门会
//!   把它判为失败（不静默成功）。
//!
//! ## 红对照
//!
//! * 删掉 `sfz_load_details::from_receipt` 的「失败原因」行 ⇒
//!   [`corrupt_sfz_load_fails_fast_with_visible_reason`] 红；
//! * 删掉 `missing_samples` 对 `missing_sample_reasons` 的展示 ⇒
//!   [`missing_sample_failure_reason_carries_os_error`] 红；
//! * 删掉 `sfz_missing_samples_failure` 的原因子句 / 字段 ⇒
//!   `host` 的 `gui_load_sfz_missing_samples_failure_names_os_error` 红
//!   （GUI 臂的直接判据，与本文件互补）。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use yeban_app::sfz_load::build_region_samples;
use yeban_app::sfz_load::load_sfz_with_instrument;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("t2005478-crit-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create tmpdir");
    dir
}

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    let mut file = std::fs::File::create(&path).expect("create sfz");
    file.write_all(bytes).expect("write sfz");
    path
}

/// GUI 回执格式（与 `host::module_receipt` + `module_error_fields` 同形）：
/// `module:action=load-sfz:outcome=error:error=<code>:message="<text>"`。
fn error_receipt(code: &str, message: &str) -> String {
    let safe = message.replace('"', "'").replace('\n', " ");
    format!("module:action=load-sfz:outcome=error:error={code}:message=\"{safe}\"")
}

fn detail_row<'a>(details: &'a yeban_app::sfz_load_details::Details, label: &str) -> &'a str {
    details
        .rows
        .iter()
        .find(|row| row.label == label)
        .unwrap_or_else(|| panic!("missing row: {label}"))
        .value
        .as_str()
}

#[test]
fn corrupt_sfz_load_fails_fast_with_visible_reason() {
    let dir = tmpdir("corrupt");
    // （文件名，内容，错误里必须出现的关键词）
    let cases: &[(&str, &[u8], &str)] = &[
        (
            "garbage.sfz",
            b"<control>default_path=.\n<region>sample=a.wav key=60 lovel=0 hivel=127\n<region>sample=b.wav key=61 lovel=99999\n",
            "lovel",
        ),
        (
            "truncated.sfz",
            b"<control>default_path=.\n<region>sample=a.wav key=60\n<region>sample=b.wav key=61 amp_velcurve_",
            "key",
        ),
        (
            "cycle.sfz",
            b"#include \"cycle.sfz\"\n<region>sample=a.wav key=60\n",
            "cycle",
        ),
        (
            "binary.sfz",
            &[0xff, 0xfe, 0x00, 0x01, 0x3c, 0x72, 0x65, 0x67, 0x69, 0x6f, 0x6e, 0x3e],
            "UTF-8",
        ),
    ];
    for (name, bytes, keyword) in cases {
        let path = write_file(&dir, name, bytes);
        let started = Instant::now();
        let result = load_sfz_with_instrument(&path, None, 48_000.0);
        let elapsed = started.elapsed();
        let error = result.expect_err(&format!("{name} must fail to load"));
        // 损坏 SFZ 须在秒级返回解析错误（实测均 < 1ms；5s 是留给重载机器的宽限）。
        assert!(
            elapsed < Duration::from_secs(5),
            "{name} took {elapsed:?} to fail (must be seconds)"
        );
        let error_text = error.to_string();
        assert!(
            error_text.contains(keyword),
            "{name} error must mention {keyword}: {error_text}"
        );
        // GUI 详情面板首行「失败原因」必须展示该解析错误原文。
        let receipt = error_receipt("sfz-load", &error_text);
        let details = yeban_app::sfz_load_details::from_receipt(&receipt).expect("load-sfz error");
        assert_eq!(details.rows[0].label, "失败原因");
        assert!(
            detail_row(&details, "失败原因").contains(keyword),
            "{name} panel reason must mention {keyword}: {}",
            detail_row(&details, "失败原因")
        );
    }
}

#[test]
fn missing_sample_failure_reason_carries_os_error() {
    let dir = tmpdir("missing");
    let sfz = b"<group>\nlovel=0\nhivel=127\n<region> sample=missing.wav key=60\n<region> sample=also_gone.wav key=61\n";
    let path = write_file(&dir, "with_missing.sfz", sfz);
    let (report, instrument) = load_sfz_with_instrument(&path, None, 48_000.0)
        .expect("SFZ itself parses; only its samples are missing");
    assert_eq!(report.regions, 2);
    let table = build_region_samples(&instrument, &path).expect("build sample table");
    assert_eq!(table.missing.len(), 2, "both samples must be missing");
    // 数据层诊断行本身就含 os error（前提探针的结论）；GUI 层不得把它丢掉。
    for missing in &table.missing_reasons {
        assert!(
            missing.diagnostic_line().contains("os error"),
            "diagnostic line must carry the os error: {}",
            missing.diagnostic_line()
        );
    }
    // 按 GUI 回执格式（含 missing_sample_reasons 字段）展开详情面板。
    let reasons = table
        .missing_reasons
        .iter()
        .map(|missing| missing.diagnostic_line())
        .collect::<Vec<_>>()
        .join("; ");
    let names = table
        .missing
        .iter()
        .map(|(sample, _)| sample.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let receipt = format!(
        "module:action=load-sfz:outcome=error:error=sfz-missing-samples:message=\"SFZ 样本不全\":missing_samples=2:missing_sample_files=\"{names}\":missing_sample_reasons=\"{reasons}\""
    );
    let details = yeban_app::sfz_load_details::from_receipt(&receipt).expect("load-sfz error");
    let missing_row = detail_row(&details, "缺失样本");
    assert!(
        missing_row.contains("os error 2"),
        "missing-samples panel row must carry the os error text: {missing_row}"
    );
    assert!(
        missing_row.contains("文件不存在"),
        "missing-samples panel row must carry the failure category: {missing_row}"
    );
}

#[test]
fn empty_sfz_is_a_loud_failure_not_a_silent_success() {
    let dir = tmpdir("empty");
    let path = write_file(&dir, "empty.sfz", b"");
    let (report, instrument) =
        load_sfz_with_instrument(&path, None, 48_000.0).expect("an empty file parses (0 regions)");
    assert_eq!(report.regions, 0);
    let table = build_region_samples(&instrument, &path).expect("build sample table");
    // 样本表为空 ⇒ GUI 的缺样本门（samples.is_empty()）会把它判为失败，
    // 绝不以「装载成功」落槽。判据钉住这条边界：0 region 不是一次成功装载。
    assert!(
        table.samples.is_empty(),
        "empty SFZ must decode zero samples, got {}",
        table.samples.len()
    );
}
