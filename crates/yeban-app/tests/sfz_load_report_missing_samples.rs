//! SFZ Load Report 必须报告缺失样本（T-FIX-2016039，源 issue ISS-MXFP34X5-F637F3）。
//!
//! 复现路径：鼓轨 SFZ 引用了磁盘上不存在的样本，`SFZ Load Report` 每轨摘要
//! 只显示解析告警（如 `line 4: unknown header </region> ignored`），没有缺失
//! 统计——鼓轨无声的原因在报告中不可见，须等缺音源弹窗才知道。修复后装载报告
//! 的面板行并入缺失样本计数/文件名/原因，与缺音源弹窗同口径（`MissingSample`
//! 的 `display_name()` + `reason_label()`），弹窗关后面板文本仍在。

use std::path::{Path, PathBuf};

use yeban_app::sfz_load::{copy_replacement_sample, load_sfz_adapted};

/// 写一份临时 SFZ 并返回路径（调用方负责清理目录；与 `sfz_no_region_rejected`
/// 同款夹具写法，目录名前缀不同以免两 test 文件互相干扰）。
fn write_sfz(name: &str, contents: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-sfz-report-missing-{name}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join(name);
    std::fs::write(&path, contents).expect("write fixture");
    path
}

/// 在 SFZ 所在目录放一个空文件（存在性探针只判文件在不在，不解码内容）。
fn touch_sample(sfz_path: &Path, name: &str) {
    let path = sfz_path.parent().expect("sfz dir").join(name);
    std::fs::write(&path, []).expect("write sample stub");
}

/// 缺失样本进面板：计数 + 文件名 + 原因；已存在的文件不计入。
#[test]
fn missing_samples_appear_in_panel_lines() {
    let path = write_sfz(
        "drums.sfz",
        "<region>sample=kick.wav key=60\n<region>sample=snare.wav key=62\n<region>sample=hat.wav key=64\n",
    );
    touch_sample(&path, "hat.wav");
    let (report, _instrument) =
        load_sfz_adapted(&path, None, 48_000.0, None).expect("fixture must load");
    assert_eq!(
        report.missing_samples.len(),
        2,
        "缺失样本应为 kick/snare 两件，hat.wav 已存在不计入"
    );
    let lines = report.panel_lines();
    let joined = lines.join("\n");
    assert!(
        joined.contains("缺失样本 2 件"),
        "面板须含缺失计数，实际：{joined}"
    );
    assert!(
        joined.contains("kick.wav（文件不存在）"),
        "面板须含缺失文件名与原因，实际：{joined}"
    );
    assert!(
        joined.contains("snare.wav（文件不存在）"),
        "面板须含缺失文件名与原因，实际：{joined}"
    );
    assert!(
        !joined.contains("hat.wav"),
        "已存在的文件不得出现在缺失行里，实际：{joined}"
    );
    assert!(
        report.summary().contains("missing_samples=2"),
        "CLI 摘要须与面板同一份探针结果，实际：{}",
        report.summary()
    );
}

/// 样本齐全时面板不得出现缺失行。
#[test]
fn no_missing_line_when_all_samples_present() {
    let path = write_sfz(
        "full.sfz",
        "<region>sample=kick.wav key=60\n<region>sample=snare.wav key=62\n",
    );
    touch_sample(&path, "kick.wav");
    touch_sample(&path, "snare.wav");
    let (report, _instrument) =
        load_sfz_adapted(&path, None, 48_000.0, None).expect("fixture must load");
    assert!(report.missing_samples.is_empty(), "样本齐全时缺失表须为空");
    assert!(
        !report
            .panel_lines()
            .iter()
            .any(|line| line.contains("缺失样本")),
        "样本齐全时面板不得出现缺失行"
    );
}

/// 解析告警与缺失统计同时出现时两者都在（issue 原文：报告只剩解析告警）。
#[test]
fn parse_warning_and_missing_sample_both_shown() {
    let path = write_sfz(
        "warn-missing.sfz",
        "<region>sample=kick.wav key=60\n</region>\n",
    );
    let (report, _instrument) =
        load_sfz_adapted(&path, None, 48_000.0, None).expect("fixture must load");
    assert!(report.warnings.total > 0, "杂行 `</region>` 须产生解析告警");
    let lines = report.panel_lines();
    let joined = lines.join("\n");
    assert!(
        joined.contains("解析告警"),
        "面板须保留解析告警行，实际：{joined}"
    );
    assert!(
        joined.contains("unknown header"),
        "面板须保留告警原文，实际：{joined}"
    );
    assert_eq!(report.missing_samples.len(), 1, "缺失样本仍须统计");
    assert!(
        joined.contains("缺失样本 1 件"),
        "面板须同时含缺失行，实际：{joined}"
    );
}

/// 多于 5 条时只列前 5 条并注明总数（与 `LOAD_SFZ_MISSING_NAMES_SHOWN` 同口径）。
#[test]
fn missing_samples_truncated_after_five() {
    let contents = (60..66)
        .map(|key| format!("<region>sample=missing{key}.wav key={key}\n"))
        .collect::<String>();
    let path = write_sfz("many-missing.sfz", &contents);
    let (report, _instrument) =
        load_sfz_adapted(&path, None, 48_000.0, None).expect("fixture must load");
    assert_eq!(report.missing_samples.len(), 6, "六件全缺");
    let joined = report.panel_lines().join("\n");
    assert!(
        joined.contains("缺失样本 6 件"),
        "面板须报总数 6，实际：{joined}"
    );
    assert!(
        joined.contains("（共 6 个，仅列前 5 个）"),
        "面板须注明截断，实际：{joined}"
    );
    assert!(
        !joined.contains("missing65.wav"),
        "第 6 条不得列出，实际：{joined}"
    );
}

/// T-FIX-2016790：重新指定样本把所选文件复制到期望路径，修复后重装载
/// 缺失清零（面板旧文案随之消失）；重复修复拒绝覆盖已存在目标。
#[test]
fn respecified_sample_repairs_missing_and_clears_report() {
    let path = write_sfz(
        "repair.sfz",
        "<region>sample=sub/nosuch_sample.wav lokey=0 hikey=127 pitch_keycenter=60\n",
    );
    let (report, _instrument) =
        load_sfz_adapted(&path, None, 48_000.0, None).expect("fixture must load");
    assert_eq!(report.missing_samples.len(), 1);
    let missing = report.missing_samples[0].clone();
    let picked = path.parent().expect("sfz dir").join("picked.wav");
    std::fs::write(&picked, b"replacement").expect("write picked sample");
    let target = copy_replacement_sample(&picked, &missing).expect("repair copy");
    assert_eq!(
        std::fs::read(&target).expect("read repaired"),
        b"replacement"
    );
    assert!(
        copy_replacement_sample(&picked, &missing).is_err(),
        "目标已存在时必须拒绝覆盖"
    );
    let (repaired, _instrument) =
        load_sfz_adapted(&path, None, 48_000.0, None).expect("repaired fixture loads");
    assert!(repaired.missing_samples.is_empty(), "修复后缺失须清零");
    assert!(
        !repaired.panel_lines().join("\n").contains("缺失样本"),
        "修复后面板不得残留缺失文案"
    );
}

/// ⭐ T-FIX-2019372：相对 `sample=` 缺失时，期望路径以 **SFZ 所在目录**为
/// 基准（「打开所在目录」取其 parent），⛔ 不保留相对原文——相对路径会
/// 被按进程工作目录误读、打开错误目录。
#[test]
fn missing_relative_sample_path_is_anchored_at_sfz_directory() {
    let path = write_sfz("anchored.sfz", "<region>sample=Samples/foo.wav key=60\n");
    let (report, _instrument) =
        load_sfz_adapted(&path, None, 48_000.0, None).expect("fixture must load");
    assert_eq!(report.missing_samples.len(), 1);
    let missing = &report.missing_samples[0];
    assert_eq!(missing.sample, "Samples/foo.wav", "原文照旧保留");
    let sfz_dir = path.parent().expect("sfz dir");
    let sfz_dir = std::fs::canonicalize(sfz_dir).unwrap_or_else(|_| sfz_dir.to_path_buf());
    let expected = sfz_dir.join("Samples").join("foo.wav");
    assert_eq!(
        Path::new(&missing.path),
        expected.as_path(),
        "期望路径须以 SFZ 目录为基准，实际：{}",
        missing.path
    );
    assert_eq!(
        Path::new(&missing.path).parent(),
        expected.parent(),
        "打开所在目录应落到 SFZ 目录下的 Samples"
    );
}
