//! T-FIX-2004997：导览"钢琴卷帘 / 混音控制台"步的页签序号必须与底部页签实际顺序一致。
//!
//! 反馈来自新人流程（macOS）：导览第 4 步称"底部第一个页签是钢琴卷帘"，而实际顺序是
//! `设备堆叠 → 设备机架 → 混音控制台 → 钢琴卷帘`（`lower_dock.slint` 的页签条）。
//! 本判据只读文本、不编译 Slint：文案与 `.slint` 的页签顺序两边一起钉，谁把序号写回去
//! 或把页签顺序调换，都会红。

const HELP_SRC: &str = include_str!("../src/help.rs");
const DOCK: &str = include_str!("../ui/lower_dock.slint");

#[test]
fn tour_copy_states_the_real_tab_positions() {
    assert!(
        HELP_SRC.contains("底部的第四个页签是钢琴卷帘"),
        "导览必须把钢琴卷帘写成底部第 4 个页签（实际顺序见 lower_dock.slint）"
    );
    assert!(
        HELP_SRC.contains("前三个依次是设备堆叠、设备机架、混音控制台"),
        "导览需要点名前三个页签，避免读者按'第一个'去找钢琴卷帘"
    );
    assert!(
        HELP_SRC.contains("底部的第三个页签是混音控制台"),
        "混音控制台实际是第 3 个页签，导览不得再写'第二个'"
    );
    for stale in ["底部第一个页签是钢琴卷帘", "底部第二个页签是混音控制台"]
    {
        assert!(
            !HELP_SRC.contains(stale),
            "旧口径 `{stale}` 必须清除（页签顺序已核对）"
        );
    }
}

#[test]
fn dock_tab_order_matches_the_copy() {
    let order = ["设备堆叠", "设备机架", "混音控制台", "钢琴卷帘"];
    let mut last = 0;
    for name in order {
        let needle = format!("accessible-label: @tr(\"{name}\")");
        let at = DOCK
            .find(&needle)
            .unwrap_or_else(|| panic!("lower_dock.slint 缺少页签 `{name}`"));
        assert!(
            at >= last,
            "页签顺序与导览文案不一致：`{name}` 出现在前一个页签之前"
        );
        last = at;
    }
}

#[test]
fn tour_steps_still_switch_to_the_same_tabs() {
    for command in ["tab-pianoroll", "tab-mixer"] {
        assert!(
            HELP_SRC.contains(&format!("command: Some(\"{command}\")")),
            "导览步骤必须仍然真的切到 `{command}`（文案改了但高亮定位不能丢）"
        );
    }
}
