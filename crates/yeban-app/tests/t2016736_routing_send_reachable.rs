//! T-FIX-2016736 F1 回归判据：路由页“新建连接”段必须置顶且整页可纵向滚动，
//! 否则默认窗口尺寸下两个“添加发送”按钮落在下层 dock 可视区之外、鼠标不可达。
//!
//! 源文本级判据（与 `perf_hot_path_no_full_clone.rs` 同款写法）：
//! 改动前红——对基线文件断言失败；改动后绿。红对照见回执。

use std::path::Path;

fn read_ui_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

const ROUTING_GRAPH: &str = "ui/console/routing_graph.slint";

#[test]
fn routing_graph_has_vertical_scroll() {
    let src = read_ui_file(ROUTING_GRAPH);
    assert!(
        src.contains("routing-flick := Flickable"),
        "RoutingGraphView 必须用 Flickable 包裹内容，内容高于 dock 时可纵向滚动"
    );
    assert!(
        src.contains("content-height: Math.max(self.height, routing-layout.preferred-height)"),
        "Flickable 的 content-height 必须跟随内容高度，内容溢出时滚动才生效"
    );
}

#[test]
fn new_connection_section_is_on_top() {
    let src = read_ui_file(ROUTING_GRAPH);
    let new_conn = src.find("@tr(\"新建连接\")").expect("必须保留“新建连接”段");
    let nodes = src.find("@tr(\"节点\")").expect("必须保留“节点”段");
    assert!(
        new_conn < nodes,
        "“新建连接”段必须排在“节点”段之前，默认尺寸下发送按钮无需滚动即可见"
    );
}

#[test]
fn send_buttons_and_callbacks_intact() {
    let src = read_ui_file(ROUTING_GRAPH);
    assert!(
        src.contains("\"routing-dest-\" + j + \"-send-button\""),
        "发送按钮 accessible-id 必须保留"
    );
    assert!(
        src.contains("\"routing-dest-\" + j + \"-output-button\""),
        "输出按钮 accessible-id 必须保留"
    );
    assert!(
        src.contains("route-connect(routing-destination-ids[j], \"send\")"),
        "发送按钮必须仍回调 route-connect(send)"
    );
    assert!(
        src.contains("route-connect(routing-destination-ids[j], \"output\")"),
        "输出按钮必须仍回调 route-connect(output)"
    );
    assert!(
        src.contains("accessible-id: \"routing-status\""),
        "路由状态行必须保留"
    );
}
