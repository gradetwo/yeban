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
}
