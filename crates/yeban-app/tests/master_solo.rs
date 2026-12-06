//! T-FIX-2006362：下坞主输出独奏入口的判据（接线 / 注册 / 只读投影）。
//!
//! 源码守卫部分钉住下坞按钮、可撤销回调、elements 注册表与指定判据的接线
//! （活窗口与撤销由 CI 执行）。
//!
//! ⚠ 本文件是否在本机执行见回执；AGENTS.md §5 把 app test 判绿交给 CI。
// @ui-declaration-guard: 下坞主输出独奏入口的声明面判据（源码接线、注册与只读投影），本文件无活窗口行为判据；声明判据以 declares_ 命名。

#[test]
fn declares_solo_button_is_wired_like_mute_without_local_state_flip() {
    let dock = include_str!("../ui/lower_dock.slint");
    assert!(dock.contains("accessible-id: \"dock-master-solo\""));
    assert!(dock.contains("accessible-checked: root.master-solo"));
    assert!(dock.contains("root.execute-action(\"master-solo-toggle\")"));
    // 只读投影：按钮只发动作，界面本地不翻 master-solo 状态。
    assert!(
        !dock.contains("master-solo ="),
        "下坞不得本地翻 master-solo"
    );
    assert!(dock.contains("in-out property <bool> master-solo: false;"));

    let app = include_str!("../ui/app.slint");
    assert!(app.contains("master-solo: root.master-solo;"));

    let elements = include_str!("../src/elements.rs");
    assert!(elements.contains("\"dock-master-solo\""));

    let host = include_str!("../src/host.rs");
    assert!(host.contains("\"master-solo-toggle\" => ui.invoke_mixer_master_solo_toggle()"));
}
