//! **T-FIX-501**：manifest 写失败时，回执必须说明**分轨已经完整落盘**。
//!
//! ## 病
//!
//! `--export-stems` 的顺序是「先逐条渲完并落盘 N 条分轨，再写
//! `<dir>/stems-manifest.json`」。manifest 写失败（目录只读 / 磁盘满 / 落点被占）时，
//! 修前的错误只有 `write_project_atomic` 的 I/O 原因 —— **只字不提 N 条分轨已经在盘上**。
//! 用户从回执里分不清「分轨已齐、只需补写 manifest」和「整批作废」，最可能的反应是
//! 重跑整批渲染（大工程数分钟到数十分钟全白付）。
//!
//! ## 判据（每条修前必红 / 修后必绿）
//!
//! | # | 断言 | 证什么 |
//! | :--- | :--- | :--- |
//! | ① 目录形 manifest 在渲染前拒绝 | 失败回执 `code == "INVALID_PARAMETER_RANGE"` 且 `reason` 点名 manifest 落点是目录 | 落点预检（T-FIX-1023）一次做完，⛔ 不边渲边发现 |
//! | ② 拒绝时一条分轨都不落盘 | 实测盘上 wav 数为 0 | 预检拒绝发生在渲染之前，不产生半批产物 |
//! | ③ 成功路径无部分成功文案 | 对照腿的回执不含「已完整落盘」且 manifest 真写出 | 部分成功文案不是恒真 |
//!
//! ⚠ T-FIX-501 的「已落盘 N 条 + rewriteManifestOnly」部分成功回执仍是
//! `write_manifest` 写失败时的唯一出口（磁盘满等预检后失败走它）；其判据在
//! `yeban-mcp` 的 stems 单测（`a_manifest_failure_with_landed_stems_says_they_are_already_on_disk`），
//! 因为 CLI 导出路径的预检已使目录形 manifest 到不了写盘那一步。
//!
//! ## 怎么造出"manifest 落点是目录"
//!
//! 把 `stems-manifest.json` **建成同名目录** —— 落点预检的统一门必然拒绝，
//! 跨平台且不依赖只读权限（判据常在 root 下跑，`chmod` 挡不住写入）。

#![cfg(feature = "in-process-mcp")]

use std::path::{Path, PathBuf};

use yeban_app::cli::{self, CliError};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-iss-stem-manifest-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn run_batch(args: &[&str]) -> Result<Vec<String>, CliError> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let options = cli::parse(&argv).map_err(|error| CliError::Usage(error.to_string()))?;
    cli::run_batch(&options)
}

/// 盘上真的存在的分轨（实测，⛔ 不按请求推断）。
fn landed_stems(dir: &Path) -> Vec<PathBuf> {
    let mut wavs: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("读输出目录 {dir:?} 失败: {error}"))
        .map(|entry| entry.expect("目录项").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "wav"))
        .collect();
    wavs.sort();
    wavs
}

/// ⭐ 主判据：manifest 落点是目录时，落点预检在渲染前拒绝且一条分轨都不落盘。
#[test]
fn a_directory_manifest_target_is_refused_before_any_stem_lands() {
    let dir = scratch("partial");
    let out = dir.join("stems");
    std::fs::create_dir_all(&out).expect("建输出目录");
    // 占住 manifest 落点（同名目录 ⇒ 落点预检必拒绝）。
    std::fs::create_dir(out.join("stems-manifest.json")).expect("占住 manifest 落点");
    assert!(
        !out.join("stems-manifest.json").is_file(),
        "夹具前提：manifest 落点必须是目录，不是文件"
    );

    let error = run_batch(&[
        "--project-sample",
        "default",
        "--export-stems",
        &out.display().to_string(),
    ])
    .expect_err("manifest 落点被目录占住 ⇒ 整次导出必须失败（⛔ 不许静默成功）");

    let CliError::ExportStems { code, reason, .. } = error else {
        panic!("必须是 ExportStems 失败档: {error:?}");
    };

    // ① 预检拒绝：错误码与文案点名目录形落点。
    assert_eq!(
        code, "INVALID_PARAMETER_RANGE",
        "目录形 manifest 落点由预检拒绝，实测：{code}"
    );
    assert!(
        reason.contains("stems-manifest.json"),
        "回执必须点名被拒的 manifest 落点：{reason}"
    );

    // ② 拒绝发生在渲染之前：盘上一条分轨都没有。
    let landed = landed_stems(&out);
    assert!(
        landed.is_empty(),
        "预检拒绝时不许有分轨落盘，实测 {} 条",
        landed.len()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 对照腿：manifest **能**写成功时，一次导出不该产生任何"部分成功"文案。
///
/// （保证 ① 的字符串不是恒真 —— 成功路径上它根本不该出现。）
#[test]
fn a_successful_export_reports_no_partial_manifest_wording() {
    let dir = scratch("ok");
    let out = dir.join("stems");
    std::fs::create_dir_all(&out).expect("建输出目录");

    let lines = run_batch(&[
        "--project-sample",
        "default",
        "--export-stems",
        &out.display().to_string(),
    ])
    .expect("manifest 落点正常 ⇒ 导出必须成功");

    let summary = lines
        .iter()
        .find(|line| line.starts_with("exported-stems:"))
        .expect("回执里必须有 exported-stems: 一行");
    assert!(
        !summary.contains("已完整落盘"),
        "成功路径不许出现\"已完整落盘\"（那是失败时说的）: {summary}"
    );
    assert!(
        out.join("stems-manifest.json").is_file(),
        "成功路径必须真的写出 manifest"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
