//! 无 region SFZ 必须响亮拒绝（T-FIX-2016037，源 issue ISS-MXFP2TTA-B15942）。
//!
//! 复现路径：工程 `sampler.path` 指向只有一行英文的 `hard-invalid.sfz`，打开工程后
//! `SFZ Load Report` 显示“无装载告警”，播放无声（-120.0 dBFS）。根因：解析器对
//! 0 region 文件返回 Ok（无 region、无告警），装载报告的 `panel_lines()` 为空。
//! 修复后加载层直接拒绝 0 region 文件，全部调用方共用这一裁决。

use std::path::PathBuf;

use yeban_app::sfz_load::load_sfz_with_instrument;

/// 写一份临时 SFZ 并返回路径（调用方负责清理目录）。
fn write_sfz(name: &str, contents: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-sfz-no-region-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join(name);
    std::fs::write(&path, contents).expect("write fixture");
    path
}

/// 非 SFZ 文本（issue 原文的一行内容）必须被拒绝。
#[test]
fn non_sfz_text_is_rejected() {
    let path = write_sfz(
        "hard-invalid.sfz",
        "This file is not an SFZ instrument. No region, no sample.",
    );
    let error = load_sfz_with_instrument(&path, None, 48_000.0)
        .expect_err("非 SFZ 文本必须被拒绝，不能静默接受");
    let message = error.to_string();
    assert!(
        message.contains("0 regions"),
        "拒绝原因须点明 0 regions，实际：{message}"
    );
}

/// 只有 `<control>` 头、没有 region 的文件必须被拒绝。
#[test]
fn control_only_file_is_rejected() {
    let path = write_sfz("control-only.sfz", "<control>\ndefault_path=./samples/\n");
    let error =
        load_sfz_with_instrument(&path, None, 48_000.0).expect_err("无 region 的文件必须被拒绝");
    assert!(
        error.to_string().contains("0 regions"),
        "拒绝原因须点明 0 regions，实际：{error}"
    );
}

/// 空文件必须被拒绝。
#[test]
fn empty_file_is_rejected() {
    let path = write_sfz("empty.sfz", "");
    load_sfz_with_instrument(&path, None, 48_000.0).expect_err("空文件必须被拒绝");
}

/// 对照：含一个 region 的正常文件仍能装载。
#[test]
fn one_region_file_still_loads() {
    let path = write_sfz("one-region.sfz", "<region>sample=*sine key=60\n");
    let (report, _instrument) =
        load_sfz_with_instrument(&path, None, 48_000.0).expect("含 region 的正常文件必须能装载");
    assert_eq!(report.regions, 1, "报告须如实记录 1 个 region");
}
