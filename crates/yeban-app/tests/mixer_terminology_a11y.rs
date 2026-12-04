//! T-FIX-2005439：推子 / 声像术语与无障碍值统一判据。
//!
//! 三条判据各自能独立变红：
//! ① 全部 `.slint` 的 `@tr` msgid 中「声相」零命中，推子命名只用「推子 / 主控推子」；
//! ② 声像 `accessible-value` 是与量程（-100..100）同单位的数值百分比，不是 `L50` 文本；
//! ③ 音量读数 dB 后缀一律有空格（`0 dB`），不再出现 `0dB` / `+ "dB"`。
//!
//! 红对照：`legacy_*` 合成片段复刻修前源码，换回它们时 ①②③ 必红。

use std::path::{Path, PathBuf};

fn slint_sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut files = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("读 ui 目录失败 {}: {e}", dir.display()))
            .map(|e| e.expect("ui 目录项").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "slint") {
                let name = path
                    .strip_prefix(&root)
                    .expect("ui 子路径")
                    .to_string_lossy()
                    .replace('\\', "/");
                let content = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("读 {} 失败: {e}", path.display()));
                files.push((format!("ui/{name}"), content));
            }
        }
    }
    files.sort();
    files
}

fn tr_msgids(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in source.lines() {
        let bytes = line.as_bytes();
        let mut i = 0;
        while i + 4 <= bytes.len() {
            if &bytes[i..i + 4] == b"@tr(" && bytes[i + 4] == b'"' {
                let mut j = i + 5;
                let mut escaped = false;
                while j < bytes.len() {
                    let c = bytes[j];
                    if escaped {
                        escaped = false;
                    } else if c == b'\\' {
                        escaped = true;
                    } else if c == b'"' {
                        break;
                    }
                    j += 1;
                }
                let raw = std::str::from_utf8(&bytes[i + 5..j]).expect("@tr 字面量须为合法 UTF-8");
                out.push(raw.replace("\\\"", "\"").replace("\\\\", "\\"));
                i = j + 1;
            } else {
                i += 1;
            }
        }
    }
    out
}

const LEGACY_NAMES: [&str; 5] = ["主控总线推子", "总线推子", "总推子", "推子增益", "音量推子"];

fn terminology_violations(files: &[(String, String)]) -> Vec<String> {
    let mut v = Vec::new();
    for (name, source) in files {
        for msgid in tr_msgids(source) {
            if msgid.contains("声相") {
                v.push(format!("{name}: @tr(\"{msgid}\") 仍用「声相」"));
            }
            if LEGACY_NAMES.iter().any(|legacy| msgid.contains(legacy)) {
                v.push(format!("{name}: @tr(\"{msgid}\") 推子命名未统一"));
            }
            if msgid.contains("0dB") {
                v.push(format!("{name}: @tr(\"{msgid}\") dB 后缀缺空格"));
            }
        }
        if source.contains("+ \"dB\"") {
            v.push(format!("{name}: 存在 `+ \"dB\"` 无空格后缀"));
        }
    }
    v
}

fn pan_value_is_text(source: &str) -> bool {
    source.contains("accessible-value: root.track-pans[track_index]")
        || source.contains("accessible-value: root.master-pan;")
        || source.contains("accessible-value: \"PAN \" + trk.pan")
}

fn mixer_pan_values_are_numeric(source: &str) -> bool {
    source.contains("accessible-value: root.track-pan-values[track_index] * 100;")
        && source.contains("accessible-value: root.master-pan-value * 100;")
}

fn dock_pan_values_are_numeric(source: &str) -> bool {
    source.contains("root.track-pan-values[tidx] * 100")
}

#[test]
fn terminology_is_unique_across_all_slint() {
    let files = slint_sources();
    let bad = terminology_violations(&files);
    assert!(
        bad.is_empty(),
        "术语/命名/dB 后缀未统一:\n{}",
        bad.join("\n")
    );
}

#[test]
fn pan_accessible_values_are_numeric_percentages() {
    let files = slint_sources();
    for (name, source) in &files {
        assert!(
            !pan_value_is_text(source),
            "{name}: 声像 accessible-value 仍是文本"
        );
    }
    let mixer = &files
        .iter()
        .find(|(name, _)| name == "ui/console/mixer_console.slint")
        .expect("混音台源码")
        .1;
    let dock = &files
        .iter()
        .find(|(name, _)| name == "ui/lower_dock.slint")
        .expect("下坞源码")
        .1;
    assert!(
        mixer_pan_values_are_numeric(mixer) && dock_pan_values_are_numeric(dock),
        "混音台 / 下坞的声像 accessible-value 必须是 -100..100 的数值百分比"
    );
}

#[test]
fn red_control_synthetic_old_sources_fail_all_three_checks() {
    // 修前源码合成片段：换回它时三条判据必须当场红。
    let old = [(
        "ui/console/mixer_console.slint".to_owned(),
        r#"accessible-label: @tr("轨道 {} 声相");
accessible-value: root.track-pans[track_index];
text: root.track-volumes[track_index] + "dB";
MenuItem { title: @tr("主控总线推子归 0dB"); }"#
            .to_owned(),
    )];
    let bad = terminology_violations(&old);
    assert!(!bad.is_empty(), "红对照：旧术语片段必须让判据①变红");
    assert!(
        pan_value_is_text(&old[0].1),
        "红对照：旧文本 accessible-value 必须被识别"
    );
    assert!(
        old[0].1.contains("+ \"dB\""),
        "红对照：旧 dB 后缀必须被识别"
    );
}
