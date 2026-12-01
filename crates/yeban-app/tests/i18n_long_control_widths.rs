//! 长译文定宽控件回归：顶栏「打开/保存」与左栏「更换音色/均分高度」。
//!
//! 纯源码判据，不加载 UI 文案、不依赖 locale：只钉住按钮宽度必须由
//! `preferred-width` 推导，防止退回固定 56/30/等分宽度后把 de/fr 长译文裁掉。
//! 对应截图见交付证据 `i18n-shots-{before,after}/`。

use std::path::Path;

fn read(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("读取 {} 失败: {error}", path.display()))
}

fn compact(source: &str) -> String {
    source.split_whitespace().collect()
}

#[test]
fn top_bar_open_and_save_widths_follow_translation() {
    let source = compact(&read("ui/transport_bar.slint"));
    assert!(
        source.contains("width:Math.max(56px,open_label.preferred-width+12px);"),
        "「打开工程」必须保留 56px 下限并按译文 preferred-width 自适应"
    );
    assert!(
        source.contains("open_label:=Text{text:@tr(\"打开工程\");"),
        "「打开工程」的宽度来源必须是真实文案节点 open_label"
    );
    assert!(
        source.contains("width:Math.max(30px, save_label.preferred-width + 12px);")
            || source.contains("width:Math.max(30px,save_label.preferred-width+12px);"),
        "「保存」必须保留 30px 下限并按译文 preferred-width 自适应"
    );
    assert!(
        source.contains("save_label:=Text{text:@tr(\"保存\");"),
        "「保存」的宽度来源必须是真实文案节点 save_label"
    );
}

#[test]
fn left_panel_inspector_action_widths_follow_translation() {
    let source = compact(&read("ui/left_panel.slint"));
    assert!(
        source.contains("width:inst_label.preferred-width+12px;"),
        "「更换音色」必须按译文 preferred-width 取宽，不能等分后 elide"
    );
    assert!(
        source.contains("inst_label:=Text{text:@tr(\"更换音色[v]\");")
            || source.contains("inst_label:=Text{text:@tr(\"更换音色 [v]\");"),
        "「更换音色」的宽度来源必须是真实文案节点 inst_label"
    );
    assert!(
        source.contains("width:norm_label.preferred-width+12px;"),
        "「均分高度」必须按译文 preferred-width 取宽"
    );
    assert!(
        source.contains("norm_label:=Text{text:@tr(\"均分高度\");"),
        "「均分高度」的宽度来源必须是真实文案节点 norm_label"
    );
}
