// @ui-declaration-guard: 本文件含声明面契约判据（章节标题走翻译 msgid 的词表声明），布局行为由同文件属性层判据覆盖；声明判据以 declares_ 命名。
//! 定宽控件长译文防裁切／防相挤的等价布局判据（T-FIX-680 返工）。
//!
//! 本机不跑像素帧；判据只核对源码属性层：固定宽度或按父布局钳位的控件必须同时
//! 具备 `overflow: elide`（或等价的 `min-width: 0` 收缩许可），并核对三处分组标题
//! 已走 `@tr`、最长的 de-DE / ru-RU 词条存在。此判据不替代 CI 的像素帧。

use std::path::Path;

fn ui_src(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读 {} 失败: {e}", path.display()))
}

/// 取锚点行起 16 行窗口，足够覆盖一个 Text 元素的属性块。
fn block_after(src: &str, anchor: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let i = lines
        .iter()
        .position(|line| line.contains(anchor))
        .unwrap_or_else(|| panic!("锚点不存在: {anchor}"));
    lines[i..std::cmp::min(i + 16, lines.len())].join("\n")
}

fn assert_elided_and_clamped(block: &str, label: &str) {
    assert!(
        block.contains("overflow: elide;"),
        "{label} 缺少 overflow: elide，长译文会硬裁:\n{block}"
    );
    assert!(
        block.contains("max-width:")
            || block.contains("width: Math.min(")
            || block.contains("width: 96px")
            || block.contains("min-width: 0"),
        "{label} 缺少宽度钳位（Math.min / 固定格宽 / min-width:0 收缩许可）:\n{block}"
    );
}

/// 左栏页签、检查器分组标题与编曲和弦钮：长语种下必须钳位并 elide。
#[test]
fn fixed_width_controls_are_elided_and_clamped() {
    let left = ui_src("left_panel.slint");
    let arr = ui_src("arrangement.slint");
    let status = ui_src("status_bar.slint");

    for (anchor, label) in [
        ("@tr(\"通道检查器\")", "左栏页签 通道检查器"),
        ("@tr(\"浏览器\")", "左栏页签 浏览器"),
        ("text: root.title;", "SectionHeader 标题"),
        ("@tr(\"均分高度\")", "均分高度按钮"),
    ] {
        assert_elided_and_clamped(&block_after(&left, anchor), label);
    }

    // 状态栏和弦格：固定 96px + elide；右邻格仍从 x:344px 起（12px 间隙不变）。
    assert_elided_and_clamped(&block_after(&status, "x: 236px;"), "状态栏和弦格");
    assert!(
        status.contains("x: 344px;"),
        "状态栏右邻格位置改变，可能带来相挤"
    );

    // 编曲区和弦展开/收起钮：同行「轨道菜单」有 72–96px 钳位样本，本钮同样钳位+elide。
    assert_elided_and_clamped(
        &block_after(&arr, "@tr(\"和弦收起\")"),
        "编曲区和弦展开/收起钮",
    );
    assert!(
        arr.contains("Math.min(96px, Math.max(72px"),
        "同行「轨道菜单」对照样本被破坏"
    );
}

/// 三处分组标题走中文 msgid 的 @tr（当前 main 已从 ASCII 标题改成中文词条）。
#[test]
fn declares_section_titles_use_translated_chinese_msgids() {
    let left = ui_src("left_panel.slint");
    for title in ["区域", "轨道", "通道条"] {
        assert!(
            left.contains(&format!("title: @tr(\"{title}\");")),
            "分组标题 {title} 未走 @tr"
        );
    }
    // 最长的 de-DE / ru-RU 译文必须非空；八语集合一致性由 i18n_coverage 判据守。
    for (locale, msgid, needle) in [
        ("de-DE", "通道检查器", "Kanal-Inspektor"),
        ("ru-RU", "和弦收起", "Свернуть аккорды"),
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("translations/{locale}/LC_MESSAGES/yeban-app.po"));
        let po = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读 {} 失败: {e}", path.display()));
        assert!(
            po.contains(&format!("msgid \"{msgid}\"\nmsgstr \"{needle}\"")),
            "{locale} 缺少 {msgid} 的最长译文 {needle}"
        );
    }
}

/// 状态栏 `(none)` 对照样本与 D24 注释不得被本单改动。
#[test]
fn status_bar_none_sample_unchanged() {
    let status = ui_src("status_bar.slint");
    assert!(
        status.contains("in property <string> chord: \"(none)\";"),
        "状态栏 (none) 对照样本被改动"
    );
    assert!(
        status.contains("D24 字体 tofu 判据的对照样本"),
        "D24 判据注释被改动"
    );
}
