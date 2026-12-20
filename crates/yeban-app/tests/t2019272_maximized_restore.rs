//! T-FIX-2019272 F3：最大化恢复不得绕过显示器夹取（裁决 4858）。
//!
//! 判据钉的是**调用侧形状**：恢复路径只允许有一处「拿哪块区域夹」的判定，
//! 且最大化态由同一条路交给 `set_maximized(window.maximized)`；先前的
//! `set_maximized(true)` + 早退会把存档几何原样交给窗口管理器（副屏拔除后
//! 最大化到不存在的屏幕上，肉眼无窗口、无提示）。

const SOURCE: &str = include_str!("../src/host/roll_editing.rs");
const WORK_AREA: &str = include_str!("../src/work_area.rs");

#[test]
fn maximized_restore_goes_through_the_shared_area_resolver() {
    let source = SOURCE.replace("\r\n", "\n");
    assert_eq!(
        source
            .matches("crate::work_area::resolve_restore_area(")
            .count(),
        1,
        "夹取区域判定必须只有一处（最大化与非最大化共用，不得复制第二份）"
    );
    let non_max_block = source
        .split("if !window.maximized {")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("apply_window_geometry 必须有 `if !window.maximized` 分支");
    assert!(
        non_max_block.contains("handle.set_maximized(false);"),
        "非最大化态在夹取后立即取消最大化"
    );
    assert!(
        source.contains("if window.maximized {\n        ui.window().set_maximized(true);"),
        "最大化态只在显示后校核拍恢复，且恢复前已走同一夹取判定"
    );
    assert!(
        WORK_AREA.contains("pub fn resolve_restore_area("),
        "判定函数应落在 work_area 模块，供两条路径复用"
    );
}

/// 离屏回落也必须响亮：最大化路径的日志要点名「落点不在任何显示器上」与
/// 「回落到主屏可用区」，不能只是静默采用存档坐标（源码里该文案为续行
/// 字符串，故按两个物理行内的片段分别钉）。
#[test]
fn offscreen_maximized_fallback_is_loud() {
    assert!(
        SOURCE.contains("[yeban-app] maximized window rect (x={} y={} {}x{})"),
        "最大化离屏回落必须在标准错误留下可检索的一行"
    );
    assert!(
        SOURCE.contains("falling back to the primary work area before maximizing"),
        "该行必须说明已回落到主屏可用区，而非静默采用存档坐标"
    );
}
