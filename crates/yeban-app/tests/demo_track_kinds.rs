//! 演示数据不得暗示不存在的轨类型（裁决 4263 / 审计 T-AUDIT-20261212-256 B-01）。
//!
//! `MainWindow` 的默认 `tracks` 是 UI 演示数据，`kind` 会被直接拼进轨道徽标
//! （`TRK 01 · <kind>`）。模型层只有 `TrackKind::{Midi, Audio, AuxReturn, Master}`
//! （`crates/yeban-model/src/project.rs`），没有「STEP」「GRANULAR」「DRUM RACK」
//! 之类的轨类型；演示数据一旦写成别名，用户会照着名字去找不存在的轨类型。
//!
//! 这里直接读 `ui/app.slint` 源码文本，把 `kind: "…"` 的取值钉在真实轨类型集合内。

const APP_SLINT: &str = include_str!("../ui/app.slint");

/// 模型层 `TrackKind` 的展示取值（与 `TrackKind` 四值一一对应）。
const REAL_TRACK_KINDS: [&str; 4] = ["MIDI", "AUDIO", "AUX", "MASTER"];

fn demo_track_kinds(source: &str) -> Vec<String> {
    source
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line.strip_prefix("kind: \"")?;
            let value = rest.split('"').next()?;
            Some(value.to_owned())
        })
        .collect()
}

#[test]
fn demo_track_kinds_are_real_track_kinds() {
    let kinds = demo_track_kinds(APP_SLINT);
    assert!(
        !kinds.is_empty(),
        "app.slint 里没有找到任何演示轨 kind —— 解析或数据格式变了，判据要跟着改"
    );
    let unknown: Vec<&str> = kinds
        .iter()
        .map(String::as_str)
        .filter(|kind| !REAL_TRACK_KINDS.contains(kind))
        .collect();
    assert!(
        unknown.is_empty(),
        "演示数据出现不存在的轨类型 {unknown:?}；只允许 {REAL_TRACK_KINDS:?}"
    );
}
