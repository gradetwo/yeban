//! `yeban-app` 的构建脚本: 把 `ui/app.slint` 编译成 Rust。

/// Slint 1.18.1 认得的**全部**内建风格名。
const KNOWN_STYLES: &[&str] = &[
    "fluent",
    "fluent-light",
    "fluent-dark",
    "material",
    "material-light",
    "material-dark",
    "cupertino",
    "cupertino-light",
    "cupertino-dark",
    "cosmic",
    "cosmic-light",
    "cosmic-dark",
    "qt",
    "native",
];

/// `SLINT_STYLE` 没设时用的风格 —— 与 Slint 自己的默认值**逐字相同**。
const DEFAULT_STYLE: &str = "fluent";

fn main() {
    embed_windows_icon();

    let style = std::env::var("SLINT_STYLE")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_STYLE.to_owned());
    if !KNOWN_STYLES.contains(&style.as_str()) {
        panic!(
            "SLINT_STYLE=`{style}` 不是 Slint 1.18.1 的内建风格名。可用: {}\n\
             (默认 = `{DEFAULT_STYLE}`; 取值表出处见 build.rs 头部的注释)",
            KNOWN_STYLES.join(" | ")
        );
    }
    println!("cargo:rustc-env=YEBAN_SLINT_STYLE={style}");
    println!("cargo:rerun-if-env-changed=SLINT_STYLE");

    let config = slint_build::CompilerConfiguration::new()
        .with_debug_info(true)
        .with_style(style)
        .with_bundled_translations("translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config)
        .expect("slint_build::compile_with_config(ui/app.slint) 失败");

    println!("cargo:rustc-env=SLINT_EMIT_DEBUG_INFO=1");

    // T-FIX-2019575：Windows 主线程默认栈预留 1 MiB，构造 Slint 控件树会溢出
    // （headless-idle 已用 64 MiB 工作线程绕开，GUI 主线程没有）。GUI 子系统
    // 下这个溢出会直接让进程启动即崩，故给 MSVC 链接器 16 MiB 栈预留。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg=/STACK:16777216");
    }
}

/// Windows：把 `resources/windows/yeban.ico`（官方夜半 Logo 本体导出的多尺寸
/// 16/24/32/48/64/128/256 ICO）编进 exe 资源节，并写入版本信息。
///
/// WXS 的 `DefaultIcon` 与快捷方式都指向 `yeban-app.exe`，因此这一处嵌入即
/// 同时覆盖 exe 图标、任务栏图标与安装包快捷方式图标（T-FIX-2019576）。
#[cfg(windows)]
fn embed_windows_icon() {
    let mut res = winres::WindowsResource::new();
    res.set_icon("../../resources/windows/yeban.ico");
    res.set("ProductName", "Yeban");
    res.set("FileDescription", "Yeban - AI-native DAW");
    res.set("OriginalFilename", "yeban-app.exe");
    res.set("LegalCopyright", "Copyright (c) Yeban");
    res.compile()
        .expect("winres::WindowsResource::compile(yeban.ico) 失败");
}

/// 非 Windows 目标没有 Win32 资源节，保持空实现。
#[cfg(not(windows))]
fn embed_windows_icon() {}
