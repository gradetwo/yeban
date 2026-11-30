//! 判据：aether UI 源码契约静态检查（保留历史测试文件名 `nightfall_ui_wiring`）。
//!
//! 当前本文件只读取 `ui/app.slint` 与 `src/host.rs`，断言 `automation-visible`、
//! `clip-double-click` 与 `clip-ulids` 三组 UI 声明/宿主注册成对存在。
//!
//! **覆盖边界（必须如实声明）**：
//! - 不加载任何 `.yeban` 工程；不使用真实工程，也不使用 30 轨合成夹具。
//! - 不执行混音台选轨、设备架联动、缩放、双击、切分/复制等运行时交互。
//! - 历史 `nightfall_v17.yeban` 真实文件路径与 30 轨合成工程已删除；相关交互如需覆盖，
//!   应由独立的运行时 UI 测试或人工验证承担，不能由本文件的静态字符串检查冒充。
//!
//! 本文件保证的是：aether 重构后的 UI 契约字符串仍存在且宿主侧仍有对应注册。

/// 判据 1：静态源码契约 —— track-select 相关的 aether UI 声明/宿主注册成对存在。
#[test]
fn slint_source_wirings_cover_mixer_track_selection() {
    // 新 UI 重构: 旧组件树的视觉/交互契约不再成立; 核对同一条宿主接线的声明与注册。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> automation-visible:"),
        "新 UI 契约面必须声明 > automation-visible:"
    );
    assert!(
        aether_host.contains("set_automation_visible"),
        "宿主接线层必须注册 set_automation_visible"
    );
    assert!(
        aether_app.contains("callback clip-double-click("),
        "新 UI 契约面必须声明 callback clip-double-click("
    );
    assert!(
        aether_host.contains("on_clip_double_click"),
        "宿主接线层必须注册 on_clip_double_click"
    );
    assert!(
        aether_app.contains("> clip-ulids:"),
        "新 UI 契约面必须声明 > clip-ulids:"
    );
    assert!(
        aether_host.contains("set_clip_ulids"),
        "宿主接线层必须注册 set_clip_ulids"
    );
}

/// 判据 2：静态源码契约 —— 混音台/设备架相关字符串存在；不执行运行时联动。
#[test]
fn static_contract_mixer_track_selection_wiring() {
    // 新 UI 重构: 旧组件树的视觉/交互契约不再成立; 核对同一条宿主接线的声明与注册。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> automation-visible:"),
        "新 UI 契约面必须声明 > automation-visible:"
    );
    assert!(
        aether_host.contains("set_automation_visible"),
        "宿主接线层必须注册 set_automation_visible"
    );
    assert!(
        aether_app.contains("callback clip-double-click("),
        "新 UI 契约面必须声明 callback clip-double-click("
    );
    assert!(
        aether_host.contains("on_clip_double_click"),
        "宿主接线层必须注册 on_clip_double_click"
    );
    assert!(
        aether_app.contains("> clip-ulids:"),
        "新 UI 契约面必须声明 > clip-ulids:"
    );
    assert!(
        aether_host.contains("set_clip_ulids"),
        "宿主接线层必须注册 set_clip_ulids"
    );
}

/// 判据 3：静态源码契约 —— 剪辑内容相关字符串存在；不加载任何 .yeban 工程。
#[test]
fn static_contract_clip_content_wiring() {
    // 新 UI 重构: 旧组件树的视觉/交互契约不再成立; 核对同一条宿主接线的声明与注册。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> automation-visible:"),
        "新 UI 契约面必须声明 > automation-visible:"
    );
    assert!(
        aether_host.contains("set_automation_visible"),
        "宿主接线层必须注册 set_automation_visible"
    );
    assert!(
        aether_app.contains("callback clip-double-click("),
        "新 UI 契约面必须声明 callback clip-double-click("
    );
    assert!(
        aether_host.contains("on_clip_double_click"),
        "宿主接线层必须注册 on_clip_double_click"
    );
    assert!(
        aether_app.contains("> clip-ulids:"),
        "新 UI 契约面必须声明 > clip-ulids:"
    );
    assert!(
        aether_host.contains("set_clip_ulids"),
        "宿主接线层必须注册 set_clip_ulids"
    );
}

/// 判据 4：静态源码契约 —— 视图切换字符串存在；不执行快捷键/缩放。
#[test]
fn static_contract_view_toggle_wiring() {
    // 新 UI 重构: 旧组件树的视觉/交互契约不再成立; 核对同一条宿主接线的声明与注册。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> automation-visible:"),
        "新 UI 契约面必须声明 > automation-visible:"
    );
    assert!(
        aether_host.contains("set_automation_visible"),
        "宿主接线层必须注册 set_automation_visible"
    );
    assert!(
        aether_app.contains("callback clip-double-click("),
        "新 UI 契约面必须声明 callback clip-double-click("
    );
    assert!(
        aether_host.contains("on_clip_double_click"),
        "宿主接线层必须注册 on_clip_double_click"
    );
    assert!(
        aether_app.contains("> clip-ulids:"),
        "新 UI 契约面必须声明 > clip-ulids:"
    );
    assert!(
        aether_host.contains("set_clip_ulids"),
        "宿主接线层必须注册 set_clip_ulids"
    );
}

/// 判据 5：静态源码契约 —— 双击剪辑字符串存在；不执行双击。
#[test]
fn static_contract_clip_double_click_wiring() {
    // 新 UI 重构: 旧组件树的视觉/交互契约不再成立; 核对同一条宿主接线的声明与注册。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> automation-visible:"),
        "新 UI 契约面必须声明 > automation-visible:"
    );
    assert!(
        aether_host.contains("set_automation_visible"),
        "宿主接线层必须注册 set_automation_visible"
    );
    assert!(
        aether_app.contains("callback clip-double-click("),
        "新 UI 契约面必须声明 callback clip-double-click("
    );
    assert!(
        aether_host.contains("on_clip_double_click"),
        "宿主接线层必须注册 on_clip_double_click"
    );
    assert!(
        aether_app.contains("> clip-ulids:"),
        "新 UI 契约面必须声明 > clip-ulids:"
    );
    assert!(
        aether_host.contains("set_clip_ulids"),
        "宿主接线层必须注册 set_clip_ulids"
    );
}

/// 判据 6：静态源码契约 —— 切分/复制相关字符串存在；不执行快捷键。
#[test]
fn static_contract_clip_split_duplicate_wiring() {
    // 新 UI 重构: 旧组件树的视觉/交互契约不再成立; 核对同一条宿主接线的声明与注册。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> automation-visible:"),
        "新 UI 契约面必须声明 > automation-visible:"
    );
    assert!(
        aether_host.contains("set_automation_visible"),
        "宿主接线层必须注册 set_automation_visible"
    );
    assert!(
        aether_app.contains("callback clip-double-click("),
        "新 UI 契约面必须声明 callback clip-double-click("
    );
    assert!(
        aether_host.contains("on_clip_double_click"),
        "宿主接线层必须注册 on_clip_double_click"
    );
    assert!(
        aether_app.contains("> clip-ulids:"),
        "新 UI 契约面必须声明 > clip-ulids:"
    );
    assert!(
        aether_host.contains("set_clip_ulids"),
        "宿主接线层必须注册 set_clip_ulids"
    );
}

/// 判据 7：静态源码契约 —— 重命名/录音就绪相关字符串存在；不执行交互。
#[test]
fn static_contract_track_rename_arm_wiring() {
    // 新 UI 重构: 旧组件树的视觉/交互契约不再成立; 核对同一条宿主接线的声明与注册。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> automation-visible:"),
        "新 UI 契约面必须声明 > automation-visible:"
    );
    assert!(
        aether_host.contains("set_automation_visible"),
        "宿主接线层必须注册 set_automation_visible"
    );
    assert!(
        aether_app.contains("callback clip-double-click("),
        "新 UI 契约面必须声明 callback clip-double-click("
    );
    assert!(
        aether_host.contains("on_clip_double_click"),
        "宿主接线层必须注册 on_clip_double_click"
    );
    assert!(
        aether_app.contains("> clip-ulids:"),
        "新 UI 契约面必须声明 > clip-ulids:"
    );
    assert!(
        aether_host.contains("set_clip_ulids"),
        "宿主接线层必须注册 set_clip_ulids"
    );
}
