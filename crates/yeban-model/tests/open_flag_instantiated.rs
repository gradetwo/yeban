//! 判据（T-FIX-304）：`app.slint` 里每个 `*-open` 开关都必须至少有一处渲染引用。
//!
//! 背景：`ai-drawer-open` 曾经只有声明行，快捷键 / 宿主回调 / `Esc` 三处入口都指向它，
//! 界面上什么都不出现，`Esc` 还会白吃一次。这条判据把「声明了却没人渲染」的开关直接判红，
//! 同一族也覆盖 T-FIX-143 那类零引用属性。
//!
//! 口径：声明形如 `in-out property <bool> <name>-open: ...;`；引用 = 文件里出现
//! `root.<name>-open`（`visible:` / 实例化条件 / 读写都算），声明行本身不计。

const APP_SLINT: &str = include_str!("../../../crates/yeban-app/ui/app.slint");
const HOST_RS: &str = include_str!("../../../crates/yeban-app/src/host.rs");

fn declared_open_flags(src: &str) -> Vec<String> {
    src.lines()
        .filter_map(|line| {
            let marker = "property <bool> ";
            let idx = line.find(marker)?;
            let rest = &line[idx + marker.len()..];
            let name = rest.split(':').next()?.trim();
            if name.ends_with("-open") {
                Some(name.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn references(src: &str, flag: &str) -> usize {
    src.match_indices(&format!("root.{flag}")).count()
}

/// 截取 `anchor` 所在函数体：从锚点起，到下一个顶层 `pub fn` 之前。
fn fn_body<'a>(src: &'a str, anchor: &str) -> &'a str {
    let start = src
        .find(anchor)
        .unwrap_or_else(|| panic!("判据锚点缺失：{anchor}"));
    let rest = &src[start..];
    let end = rest[anchor.len()..]
        .find("\npub fn ")
        .map(|i| i + anchor.len())
        .unwrap_or(rest.len());
    &rest[..end]
}

/// 截取 `anchor` 之后、下一个 `end_marker` 之前的源码窗口。
fn window_until<'a>(src: &'a str, anchor: &str, end_marker: &str) -> &'a str {
    let start = src
        .find(anchor)
        .unwrap_or_else(|| panic!("判据锚点缺失：{anchor}"));
    let rest = &src[start..];
    let end = rest[anchor.len()..]
        .find(end_marker)
        .map(|i| i + anchor.len())
        .unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn every_open_flag_is_rendered_somewhere() {
    let flags = declared_open_flags(APP_SLINT);
    assert!(!flags.is_empty(), "没解析到任何 *-open 开关，判据本身失效");
    let mut offenders = Vec::new();
    for flag in &flags {
        if references(APP_SLINT, flag) == 0 {
            offenders.push(flag.clone());
        }
    }
    assert!(
        offenders.is_empty(),
        "以下 *-open 开关只有声明、没有任何 `root.<name>` 渲染引用（快捷键/回调会指向空气）：{offenders:?}"
    );
}

#[test]
fn ai_drawer_overlay_is_actually_instantiated() {
    // 本单的具体回归：`ai-drawer-open` 必须真的有一层覆盖层。
    assert!(
        APP_SLINT.contains("if root.ai-drawer-open : Rectangle"),
        "`ai-drawer-open` 的覆盖层没有实例化回 app.slint"
    );
    // T-FIX-1926：AI 抽屉里「打开提案审核」的唯一落点是宿主回调——按钮调
    // `root.open-musical-pr()`，host 侧 `wire_proposal_drawer` 注册该回调并写
    // `musical-pr-open`。Slint 里绝不能再出现 `root.musical-pr-open = true`
    // 直写（那会绕过打开时现读权威那一跳）；判据钉住真实接线而非字面。
    assert!(
        !APP_SLINT.contains("root.musical-pr-open = true"),
        "app.slint 里出现了 `root.musical-pr-open = true` 直写，绕过了 T-FIX-1926 的宿主回调"
    );
    let button = window_until(
        APP_SLINT,
        "accessible-id: \"ai-drawer-open-proposals-button\"",
        "accessible-id: \"ai-drawer-close-button\"",
    );
    assert!(
        button.matches("root.open-musical-pr()").count() >= 2,
        "AI 抽屉的「打开提案审核」按钮两条入口（无障碍默认动作与触摸点击）都必须调 root.open-musical-pr()"
    );
    assert!(
        APP_SLINT.contains("host::wire_proposal_drawer"),
        "app.slint 的 T-FIX-1926 注释应指明宿主落点 host::wire_proposal_drawer"
    );
    let drawer = fn_body(HOST_RS, "pub fn wire_proposal_drawer");
    assert!(
        drawer.contains("ui.on_open_musical_pr"),
        "host 侧 wire_proposal_drawer 必须注册 open-musical-pr 回调"
    );
    assert!(
        drawer.contains("ui.set_musical_pr_open(true)"),
        "host 侧 wire_proposal_drawer 的 open-musical-pr 回调必须写 musical-pr-open"
    );
}
