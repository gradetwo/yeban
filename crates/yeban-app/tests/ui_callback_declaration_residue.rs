// declaration-guard: T-FIX-2002182 声明残留守卫（读 .slint 声明 + host.rs 注册），不冒充行为判据。
//! 聚焦第一批清理面：`ui/lower_dock.slint` 的回调声明。
//! 每条 `callback foo(...)` 要么有宿主 `ui.on_foo` 注册，要么在 UI 树里被上层
//! 转发（同名出现 >1 次）。只声明一次、既不注册也不转发的回调是死声明 ⇒ 本判据红。
//!
//! 红对照：把 `callback toggle-scale-fold(bool);` 加回 lower_dock.slint ⇒ 本判据红
//! （出现 1 次、无 on_toggle_scale_fold、无转发点）。
//! 保留 Wang 的 UI 基准取值：本判据不读色彩 / 布局 / 像素，只核声明与注册一致性。

const DOCK: &str = include_str!("../ui/lower_dock.slint");
const ALL_SLINT: &str = concat!(
    include_str!("../ui/app.slint"),
    include_str!("../ui/lower_dock.slint"),
    include_str!("../ui/arrangement.slint"),
);
const HOST: &str = include_str!("../src/host.rs");

#[test]
fn every_lower_dock_callback_declaration_is_registered_or_forwarded() {
    // 已清理的死声明不得回潮。
    assert!(
        !DOCK.contains("toggle-scale-fold"),
        "toggle-scale-fold 是死声明（无宿主注册、无转发点），已按 T-FIX-2002182 清理，不得回潮"
    );

    let mut residue = Vec::new();
    for line in DOCK.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("callback ") else {
            continue;
        };
        let kebab = rest
            .split(['(', ' '])
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        if kebab.is_empty() {
            continue;
        }
        let snake = kebab.replace('-', "_");
        let mentioned = ALL_SLINT.matches(&kebab).count() > 1;
        let registered =
            HOST.contains(&format!("on_{snake}")) || HOST.contains(&format!("invoke_{snake}"));
        if !mentioned && !registered {
            residue.push(kebab);
        }
    }
    assert!(
        residue.is_empty(),
        "lower_dock.slint 中只声明一次、无宿主注册也无转发的死回调：{residue:?}"
    );
}
