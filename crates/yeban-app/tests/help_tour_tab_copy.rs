//! T-FIX-2004997：导览第 4/5 步的「第几个页签」必须与底坞真实页签顺序一致。
//!
//! 旧文案把钢琴卷帘说成「底部第一个页签」、把混音控制台说成「第二个」；实际
//! `lower_dock.slint` 的顺序是 设备堆叠 → 设备机架 → 混音控制台 → 钢琴卷帘。
//! 这里只读 `help.rs` 与 `lower_dock.slint` 文本，零 Slint 编译，把序号钉死。

#![allow(unused)]

const HELP: &str = include_str!("../src/help.rs");
const DOCK: &str = include_str!("../ui/lower_dock.slint");

/// 底坞页签的**可见标签**顺序（只取 `accessible-label: @tr("…")`，按出现顺序）。
fn dock_tab_labels() -> Vec<String> {
    DOCK.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let rest = line.strip_prefix("accessible-label: @tr(\"")?;
            let end = rest.find("\")")?;
            Some(rest[..end].to_owned())
        })
        .collect()
}

#[test]
fn dock_tabs_are_in_the_documented_order() {
    let labels = dock_tab_labels();
    let expected = ["设备堆叠", "设备机架", "混音控制台", "钢琴卷帘"];
    let positions: Vec<usize> = expected
        .iter()
        .map(|name| {
            labels
                .iter()
                .position(|l| l == name)
                .unwrap_or_else(|| panic!("底坞页签缺少 `{name}`: {labels:?}"))
        })
        .collect();
    assert!(positions.len() >= 2, "页签位置必须至少两项: {positions:?}");
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "四个页签顺序必须是 设备堆叠→设备机架→混音控制台→钢琴卷帘，实测 {labels:?}"
    );
}

#[test]
fn tour_step_four_calls_piano_roll_the_fourth_tab() {
    assert!(
        HELP.contains("底部的第四个页签是钢琴卷帘"),
        "导览第 4 步必须按真实位置称钢琴卷帘为第四个页签"
    );
    assert!(
        !HELP.contains("底部第一个页签是钢琴卷帘"),
        "旧文案「第一个页签」必须消失（它是 T-FIX-2004997 的原始 bug）"
    );
    for (i, name) in ["设备堆叠", "设备机架", "混音控制台"].iter().enumerate() {
        assert!(
            HELP.contains(name),
            "导览第 4 步应点名前三个页签的第 {} 个 `{name}`",
            i + 1
        );
    }
}

#[test]
fn tour_step_five_calls_the_mixer_the_third_tab() {
    assert!(
        HELP.contains("底部的第三个页签是混音控制台"),
        "导览第 5 步必须按真实位置称混音控制台为第三个页签"
    );
    assert!(
        !HELP.contains("底部第二个页签是混音控制台"),
        "旧文案「第二个页签」必须消失"
    );
}
