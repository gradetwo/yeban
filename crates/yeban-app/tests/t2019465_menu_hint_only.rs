//! T-FIX-2019465：菜单栏是**只提示**面，不注册加速键（口径 B）。
//!
//! 审计问的是「菜单标题里的键位提示与真加速键是否同一来源」。现状：提示确已同源
//! （`ShortcutText.modifier`，T-FIX-2019299），而 MenuItem 没有 `shortcut:`。
//! 本单把这个判断**钉成口径**而不是留着猜：
//!
//! * 若给 MenuItem 加 `shortcut:`，Slint 1.18 的 MenuBar 会把它降成窗口级
//!   `KeyBinding`（widgets/common/menus.slint：`for entry in entries: KeyBinding
//!   { keys: entry.shortcut; activated => root.activated(entry) }`），而本应用
//!   同一批键位已在全局处理器里执行同一命令 —— 两处都注册就是同一条绑定各执行
//!   一次（`Ctrl+V` 粘贴两次、`Ctrl+Shift+B` 开关两次等于没开）。
//! * 该 KeyBinding 的生命周期（是否只在弹层打开时存在）属于 Slint 内部实现，
//!   静态无法确认，因此不能拿它当「补上菜单加速键且不重复执行」的依据。
//!
//! 所以口径定为：菜单只显示提示，键一律走全局处理器；本测试守住「不要悄悄加
//! `shortcut:`」，并保证每个提示位点仍带 `{0}` + `ShortcutText.modifier`。
//! 九语手册 ch09 已同步登记这第三面与「菜单项不注册加速键」。

use std::fs;
use std::path::PathBuf;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn app_slint() -> String {
    fs::read_to_string(manifest().join("ui/app.slint")).expect("ui/app.slint 必须可读")
}

/// 取出第一处 `MenuBar {` 之后的整段（菜单树到文件末尾即可，菜单在末尾区段）。
fn menubar_region(src: &str) -> &str {
    let start = src.find("    MenuBar {").expect("app.slint 必须有 MenuBar");
    &src[start..]
}

#[test]
fn menu_items_register_no_accelerator() {
    let src = app_slint();
    let region = menubar_region(&src);
    assert!(
        region.matches("MenuItem {").count() > 100,
        "菜单项太少，判据可能扫错了区域"
    );
    assert!(
        !region.contains("shortcut:"),
        "MenuItem 里出现了 shortcut: —— 那会把 KeyBinding 与全局处理器叠在一起、同一条键执行两次；\
         若确实要改成注册加速键，必须先让全局处理器让位，并同步九语 ch09 与本章注释"
    );
}

#[test]
fn every_menu_key_hint_is_platform_folded() {
    let src = app_slint();
    let region = menubar_region(&src);
    // 每个键位提示都是 `@tr("… ({0}+X)", ShortcutText.modifier)`：占位数与实参数
    // 必须一一对应（菜单项有单行也有多行写法，故按整段统计而非按行）。
    let placeholders = region.matches("{0}").count();
    let modifiers = region.matches("ShortcutText.modifier").count();
    assert_eq!(
        placeholders, modifiers,
        "菜单键位提示的 {{0}} 占位（{placeholders}）与 ShortcutText.modifier 实参（{modifiers}）不配对"
    );
    assert!(
        placeholders >= 20,
        "带键位提示的菜单项太少（{placeholders}），判据可能已失效"
    );
}

#[test]
fn menu_hint_source_is_the_single_modifier_global() {
    let tokens =
        fs::read_to_string(manifest().join("ui/tokens.slint")).expect("tokens.slint 必须可读");
    assert!(
        tokens.contains("export global ShortcutText")
            && tokens.contains("property <string> modifier"),
        "ShortcutText.modifier 是菜单/面板/打印稿共用的唯一修饰键来源，不得改成形参或第二份"
    );
    // 宿主只在 apply_platform_labels 一处注入。
    let host = fs::read_to_string(manifest().join("src/host/roll_editing.rs"))
        .expect("host/roll_editing.rs 必须可读");
    assert_eq!(
        host.matches("set_modifier(crate::cli::shortcut_modifier()")
            .count(),
        1,
        "修饰键注入点必须唯一（apply_platform_labels）"
    );
}
