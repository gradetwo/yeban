//! T-FIX-2005425: `#include` 先按入口所在目录解析，再回退到最近的 `Programs/` 目录。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_lib(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-include-programs-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    fs::create_dir_all(&dir).expect("temp root");
    dir
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, text).expect("fixture write");
}

fn resolver(dir: &Path) -> yeban_sfz::IncludeResolver {
    yeban_sfz::IncludeResolver::new(dir, yeban_sfz::ParseLimits::default()).expect("resolver")
}

#[test]
fn programs_relative_include_hits_without_an_issue() {
    let lib = temp_lib("hit");
    let programs = lib.join("Programs");
    write(
        &programs.join("default/01-full.sfz"),
        "<control>default_path=Samples/\n#include \"keymap/keymap.sfz\"\n<region>sample=kick.wav key=36\n",
    );
    write(
        &programs.join("keymap/keymap.sfz"),
        "<region>sample=snare.wav key=38\n",
    );

    let resolution = resolver(&programs.join("default"))
        .resolve_lossy("01-full.sfz")
        .expect("lossy resolve");
    assert!(
        resolution.issues.is_empty(),
        "Programs/ 相对 include 已命中，不得记 NotFound: {:?}",
        resolution.issues
    );
    let parsed = yeban_sfz::parse_sources(&resolution.sources, &Default::default())
        .expect("expanded sources parse");
    assert_eq!(parsed.regions().len(), 2, "根 region + include region");
    assert!(
        resolution
            .sources
            .iter()
            .any(|source| source.path.contains("keymap/keymap.sfz")),
        "实际命中路径必须进入展开结果: {:?}",
        resolution
            .sources
            .iter()
            .map(|s| &s.path)
            .collect::<Vec<_>>()
    );
    let hit = resolution.hits.first().expect("回退命中必须留下记录");
    assert_eq!(
        hit.base,
        yeban_sfz::IncludeBase::ProgramsDirectory,
        "该 include 只能从 Programs/ 命中"
    );
    assert_eq!(
        hit.resolved,
        fs::canonicalize(programs.join("keymap/keymap.sfz"))
            .expect("canonical")
            .display()
            .to_string(),
        "命中记录必须写实际落盘路径"
    );
    let _ = fs::remove_dir_all(&lib);
}

#[test]
fn the_entry_directory_candidate_wins_when_both_paths_exist() {
    let lib = temp_lib("priority");
    let programs = lib.join("Programs");
    write(
        &programs.join("default/priority.sfz"),
        "#include \"keymap/which.sfz\"\n",
    );
    write(
        &programs.join("default/keymap/which.sfz"),
        "<region>sample=local.wav key=60\n",
    );
    write(
        &programs.join("keymap/which.sfz"),
        "<region>sample=programs.wav key=64\n",
    );

    let resolution = resolver(&programs.join("default"))
        .resolve_lossy("priority.sfz")
        .expect("lossy resolve");
    let texts: Vec<&str> = resolution.sources.iter().map(|s| s.text.as_str()).collect();
    assert!(
        texts.iter().any(|text| text.contains("local.wav")),
        "入口目录的候选必须优先: {texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text.contains("programs.wav")),
        "⛔ 两个候选都存在时不得悄悄改用 Programs/ 版本"
    );
    assert_eq!(
        resolution.hits[0].base,
        yeban_sfz::IncludeBase::EntryDirectory,
        "两个候选都在时命中记录必须写入口目录"
    );
    let _ = fs::remove_dir_all(&lib);
}

#[test]
fn missing_in_both_roots_names_the_request_and_both_candidates() {
    let lib = temp_lib("missing");
    let programs = lib.join("Programs");
    write(
        &programs.join("default/broken.sfz"),
        "<region>sample=a.wav key=60\n#include \"map/nope.sfz\"\n<region>sample=b.wav key=62\n",
    );

    let resolution = resolver(&programs.join("default"))
        .resolve_lossy("broken.sfz")
        .expect("lossy resolve");
    assert_eq!(resolution.issues.len(), 1, "只有一条缺失 include");
    let issue = &resolution.issues[0];
    assert_eq!(issue.line, 2, "报包含文件里的真实行号");
    assert_eq!(issue.path, "map/nope.sfz");
    assert_eq!(issue.kind, yeban_sfz::IncludeIssueKind::NotFound);
    assert_eq!(issue.tried.len(), 2, "两个候选都要留证据");
    assert!(
        issue.tried[0].ends_with("Programs/default/map/nope.sfz")
            && issue.tried[1].ends_with("Programs/map/nope.sfz"),
        "候选顺序必须是入口目录在前、Programs/ 在后: {:?}",
        issue.tried
    );
    let display = issue.to_string();
    assert!(
        display.contains("map/nope.sfz"),
        "必须报请求路径: {display}"
    );
    assert!(
        display.contains("Programs/default/map/nope.sfz"),
        "必须报入口目录候选: {display}"
    );
    assert!(
        display.contains("Programs/map/nope.sfz"),
        "必须报 Programs/ 候选: {display}"
    );
    let combined: String = resolution
        .sources
        .iter()
        .map(|source| source.text.as_str())
        .collect();
    assert!(
        combined.contains("sample=a.wav") && combined.contains("sample=b.wav"),
        "缺失 include 只丢自己，前后 region 文本照常保留: {combined:?}"
    );
    let _ = fs::remove_dir_all(&lib);
}

#[cfg(unix)]
#[test]
fn a_symlink_outside_programs_is_still_rejected_when_fallback_is_armed() {
    use std::os::unix::fs::symlink;

    let lib = temp_lib("escape");
    let programs = lib.join("Programs");
    write(
        &programs.join("default/escape.sfz"),
        "#include \"link.sfz\"\n",
    );
    write(
        &lib.join("outside.sfz"),
        "<region>sample=outside.wav key=60\n",
    );
    symlink(lib.join("outside.sfz"), programs.join("default/link.sfz")).expect("symlink");

    let error = resolver(&programs.join("default"))
        .resolve_lossy("escape.sfz")
        .expect_err("符号链接逃出 Programs/ 必须报错");
    assert!(
        matches!(error, yeban_sfz::SfzError::IncludeEscape { .. }),
        "沙箱根扩到 Programs/ 后仍不得读到乐器库外: {error:?}"
    );
    let _ = fs::remove_dir_all(&lib);
}

#[test]
fn programs_relative_glob_include_also_falls_back() {
    let lib = temp_lib("glob");
    let programs = lib.join("Programs");
    write(
        &programs.join("default/glob.sfz"),
        "#include \"maps/*.sfz\"\n<region>sample=root.wav key=60\n",
    );
    write(
        &programs.join("maps/a.sfz"),
        "<region>sample=a.wav key=62\n",
    );
    write(
        &programs.join("maps/b.sfz"),
        "<region>sample=b.wav key=64\n",
    );

    let resolution = resolver(&programs.join("default"))
        .resolve_lossy("glob.sfz")
        .expect("lossy resolve");
    assert!(resolution.issues.is_empty(), "{:?}", resolution.issues);
    assert_eq!(resolution.hits.len(), 2, "glob 两个匹配都要留命中记录");
    assert!(
        resolution
            .hits
            .iter()
            .all(|hit| hit.base == yeban_sfz::IncludeBase::ProgramsDirectory),
        "glob 也只应经 Programs/ 回退命中"
    );
    let parsed = yeban_sfz::parse_sources(&resolution.sources, &Default::default())
        .expect("expanded sources parse");
    assert_eq!(parsed.regions().len(), 3);
    let _ = fs::remove_dir_all(&lib);
}

#[test]
fn nested_includes_keep_using_the_entry_directory_not_the_included_files_directory() {
    let lib = temp_lib("nested");
    let programs = lib.join("Programs");
    write(
        &programs.join("body.sfz"),
        "#include \"modules/body_mapped.sfz\"\n",
    );
    write(
        &programs.join("modules/body_mapped.sfz"),
        "#include \"mappings/body_heel_l.sfz\"\n",
    );
    write(
        &programs.join("mappings/body_heel_l.sfz"),
        "<region>sample=heel.wav key=60\n",
    );

    let resolution = resolver(&programs)
        .resolve_lossy("body.sfz")
        .expect("lossy resolve");
    assert!(
        resolution.issues.is_empty(),
        "嵌套 include 仍以入口目录为基准，不能改成被包含文件目录: {:?}",
        resolution.issues
    );
    let _ = fs::remove_dir_all(&lib);
}
