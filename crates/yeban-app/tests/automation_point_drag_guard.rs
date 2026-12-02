//! T-FIX-716 返工：当前 main 已由 T-FIX-1437 以改形方式实现「自动化点拖动」。
//! 本判据钉住现状（不重放原补丁、不改生产代码）：既有点可拖、一次手势一条
//! 可逆 op、空白单击路径不被抢、拖动中不逐帧提交、宿主/UI 接线仍在。

const BRIDGE: &str = include_str!("../src/bridge.rs");
const ARR: &str = include_str!("../ui/arrangement.slint");
const APP: &str = include_str!("../ui/app.slint");
const HOST: &str = include_str!("../src/host.rs");

fn between<'a>(haystack: &'a str, start: &str, end: &str) -> &'a str {
    let start_at = haystack
        .find(start)
        .unwrap_or_else(|| panic!("缺起点标记：{start}"));
    let tail = &haystack[start_at..];
    let end_at = tail
        .find(end)
        .unwrap_or_else(|| panic!("缺终点标记：{end}"));
    &tail[..end_at]
}

/// 纯函数面：命中既有点，拖动只产出一条 SetAutomationPoint；旧载荷完整、
/// 新 tick/value 来自落点、id 与 curve 不变 ⇒ 一次撤销回拖前。
#[test]
fn drag_ops_move_tick_and_value_in_one_reversible_record() {
    let hit = between(
        BRIDGE,
        "pub fn automation_lane_drag_hit(",
        "/// 把一次既有点拖动折成",
    );
    assert!(
        hit.contains("nearest_point_in_tolerance"),
        "命中须走既有点容差"
    );
    assert!(
        hit.contains("axis.y_offset(existing.value) - y_px).abs() > 8.0"),
        "命中须同时校验值轴位置，避免空白处抢手势"
    );

    let ops = between(
        BRIDGE,
        "pub fn automation_lane_drag_ops(",
        "/// 删除自动化泳道上",
    );
    assert!(ops.contains("tick,"), "拖动须改 tick: {ops}");
    assert!(ops.contains("value,"), "拖动须改 value: {ops}");
    assert!(
        ops.contains("curve: old.curve"),
        "curve 必须保持不变: {ops}"
    );
    assert!(
        ops.contains("old_point: Some(old)"),
        "旧点载荷必须完整，才能一次撤销回拖前: {ops}"
    );
    assert_eq!(
        ops.matches("vec![Op::SetAutomationPoint").count(),
        1,
        "一次拖动只许产出一条 op"
    );
    assert!(
        ops.contains("if tick == old.tick && (value - old.value).abs() < f32::EPSILON"),
        "原地松手不得提交空 op"
    );
}

/// UI 手势面：按下先判片段、再判既有点；命中点才进入 mode 3；move 不产 op；
/// up 统一提交；cancel 只复位；空白单击仍回原 automation-lane-click。
#[test]
fn ui_distinguishes_point_drag_from_blank_click_and_clip_drag() {
    assert!(
        ARR.contains("callback automation-lane-drag-hit(length, length) -> bool;")
            && ARR
                .contains("callback automation-lane-drag-release(length, length, length, length);"),
        "泳道必须声明拖动命中/松手两个回调"
    );
    let down = between(
        ARR,
        "if event.kind == PointerEventKind.down && event.button == PointerEventButton.left {\n                                            // 泳道画在片段之上",
        "} else if event.kind == PointerEventKind.move && self.gesture-pressed {",
    );
    assert!(
        down.contains("let hit = root.clip-ulid-at("),
        "片段拖动优先，点拖动不得抢片段"
    );
    assert!(
        down.contains("root.automation-lane-drag-hit("),
        "未命中片段后须判既有点命中"
    );
    assert!(
        down.contains("self.gesture-mode = 3;"),
        "命中既有点必须进入点拖动模式"
    );
    assert!(
        down.contains("} else {") && down.contains("self.gesture-mode = 1;"),
        "空白处仍须回原框选/单击状态机"
    );

    let move_point = between(
        ARR,
        "if self.gesture-mode == 3 {",
        "} else if self.gesture-mode == 2 {",
    );
    assert!(
        !move_point.contains("commit") && !move_point.contains("release"),
        "拖动中不得逐帧提交/释放: {move_point}"
    );

    let up_point = between(
        ARR,
        "if self.gesture-mode == 3 {",
        "} else if self.gesture-mode == 2 {",
    );
    assert!(
        ARR.contains("root.automation-lane-drag-release("),
        "松手必须一次性提交拖动"
    );
    assert!(
        up_point.contains("T-FIX-1437") || up_point.contains("拖动"),
        "点拖动松手分支须保留说明"
    );
    assert!(
        ARR.contains("root.automation-lane-click("),
        "空白单击加点路径必须保留"
    );
    assert!(
        ARR.contains("visible: root.automation-visible\n                                    && root.automation-lane-track-indexes[lane_index] == idx;"),
        "泳道隐藏时点击面不可见，手势应完全回归原样"
    );
}

/// 宿主/属性面：回调逐层透传，宿主只接线一次，松手一次提交一条带 origin 的
/// SetAutomationPoint；命中失败/提交失败不静默。
#[test]
fn host_and_app_wire_one_drag_commit() {
    assert!(
        APP.contains("callback automation-lane-drag-hit(length, length) -> bool;")
            && APP
                .contains("callback automation-lane-drag-release(length, length, length, length);"),
        "MainWindow 缺拖动回调"
    );
    assert!(
        APP.contains("automation-lane-drag-hit(x, y) => { return root.automation-lane-drag-hit(x, y); }")
            && APP.contains(
                "automation-lane-drag-release(gx, gy, dx, dy) => { root.automation-lane-drag-release(gx, gy, dx, dy); }"
            ),
        "app.slint 未把拖动回调转到根组件"
    );

    assert!(
        HOST.contains("pub fn wire_automation_lane_drag(")
            && HOST.contains("wire_automation_lane_drag(ui, port);"),
        "宿主未接线拖动"
    );
    let wiring = between(
        HOST,
        "pub fn wire_automation_lane_drag(",
        "/// 连接自动化车道「修饰键单击切换曲线」",
    );
    assert!(
        wiring.contains("automation_lane_drag_hit(")
            && wiring.contains("automation_lane_drag_ops("),
        "宿主须用同一套命中/生成器"
    );
    assert_eq!(
        wiring.matches("commit_ops_with_origin(").count(),
        1,
        "一次手势只许提交一次"
    );
    assert!(
        wiring.contains("\"drag automation point\""),
        "撤销栈须能辨认这次拖动"
    );
    assert!(
        wiring.contains("if !ops.is_empty()") && wiring.contains("report_rejected(&ui"),
        "未命中/提交失败必须响亮拒绝，不静默"
    );
}
