//! ⭐ T-FIX-1468：左栏「标签筛选」的四个按钮必须真改 `active-tag` 并驱动过滤，
//! ⛔ 不许留一个声明了却从来没接线的 `select-tag` 回调。
//!
//! 判据是源码级接线 + 状态口径：死回调检查（声明/调用全无）、
//! 四个按钮各自写对 `active-tag`、过滤条件读 `active-tag`；变异回退会红。

const LEFT_PANEL: &str = include_str!("../ui/left_panel.slint");

fn check(s: &str) -> Result<(), String> {
    if s.contains("select-tag") {
        return Err("左栏仍有无接线回调 select-tag（点下去只靠旁路赋值，回调是死声明）".into());
    }
    for (tag, literal) in [
        ("all", "all"),
        ("instrument", "instrument"),
        ("effect", "effect"),
        ("sample", "sample"),
    ] {
        let needle = format!("root.active-tag = \"{literal}\";");
        if !s.contains(&needle) {
            return Err(format!(
                "标签 {tag} 的按钮必须写 active-tag = {literal}（按钮无状态变化）"
            ));
        }
    }
    if !s.contains("root.active-tag == \"all\" || item.tag == root.active-tag") {
        return Err("左栏列表必须按 active-tag 过滤".into());
    }
    Ok(())
}

#[test]
fn tag_filter_buttons_are_wired_without_dead_callbacks() {
    check(LEFT_PANEL).unwrap_or_else(|error| panic!("{error}"));

    // 红对照：把死回调放回去后同一套检查必须当场红在点名的缺口上。
    let mutated = format!("callback select-tag(string);\n{LEFT_PANEL}");
    let red = check(&mutated).expect_err("变异后判据必须红");
    assert!(
        red.contains("select-tag"),
        "红必须点名 select-tag，实际 {red}"
    );
}
