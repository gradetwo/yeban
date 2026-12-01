//! 主题切换（`--theme` / `--print-theme` / `SLINT_STYLE`）的运行时判据。
//!
//! 原先 13 条测试在 UI 大迁移时被统一替换成 `app.slint` / `host.rs` 的字符串包含检查
//! （“新 UI 重构”空壳）；这不是行为判据。本文件把它们接回真进程、真 `MainWindow`
//! 和 `Tokens.*` 回读。只有 `the_effective_palette_follows_the_selection` 碰 Slint
//! 进程内对象；`set_platform` 是线程局部且每线程只能装一次。

#![allow(unused)]
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use slint::{Color, ComponentHandle as _};
use yeban_app::cli::{self, Theme};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::{ThemeState, Tokens, YebanTheme};

mod common;

use common::bin_path;

const RUN_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug)]
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn invoke(args: &[&str]) -> Run {
    let bin = bin_path();
    let mut child = Command::new(&bin)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| panic!("无法执行 {bin:?}: {error}"));
    let deadline = Instant::now() + RUN_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("`{bin:?} {args:?}` 超过 {RUN_TIMEOUT:?} 未退出 —— 它多半进了 GUI 路径");
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => panic!("等待 {bin:?} 失败: {error}"),
        }
    }
    let output = child
        .wait_with_output()
        .unwrap_or_else(|error| panic!("收取 {bin:?} 的输出失败: {error}"));
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

// -------------------------------------------------------------------------------
// ① 合法取值被接受；报告回读解析结果
// -------------------------------------------------------------------------------

#[test]
fn every_valid_theme_value_is_accepted_and_reported() {
    assert_eq!(
        Theme::ALL.len(),
        8,
        "合法主题集合必须是 8 支；集合变短时这条先红"
    );
    for theme in Theme::ALL {
        let name = theme.name();
        let run = invoke(&["--theme", name, "--print-theme"]);
        assert_eq!(
            run.code, 0,
            "`--theme {name} --print-theme` 必须成功; stderr={}",
            run.stderr
        );
        assert!(
            run.stdout.contains(&format!("requested={name}")),
            "报告必须回读规范名 `{name}`; stdout={}",
            run.stdout
        );
        assert!(
            run.stdout
                .contains(&format!("palette={}", theme.palette_source())),
            "`{name}` 的 palette 来源必须是 {}; stdout={}",
            theme.palette_source(),
            run.stdout
        );

        let headless = invoke(&["--theme", name, "--headless"]);
        assert_eq!(
            headless.code, 0,
            "`--theme {name} --headless` 必须成功; stderr={}",
            headless.stderr
        );
        assert!(
            headless.stdout.contains(cli::HEADLESS_HANDSHAKE),
            "`--theme {name} --headless` 必须打印无窗口握手; stdout={}",
            headless.stdout
        );
    }
}

// -------------------------------------------------------------------------------
// ② 未知值与缺值被拒绝
// -------------------------------------------------------------------------------

#[test]
fn an_unknown_theme_is_refused_with_a_reason_and_a_nonzero_exit() {
    let bad = "nope-not-a-theme";
    let run = invoke(&["--theme", bad, "--headless"]);
    assert_eq!(
        run.code,
        i32::from(cli::EXIT_USAGE),
        "未知主题必须是用法错误; stderr={}",
        run.stderr
    );
    assert!(
        run.stdout.is_empty(),
        "用法错误不许往 stdout 写东西; stdout={}",
        run.stdout
    );
    assert!(
        run.stderr.contains(bad),
        "stderr 必须点名坏取值 `{bad}`; stderr={}",
        run.stderr
    );
    for theme in Theme::ALL {
        assert!(
            run.stderr.contains(theme.name()),
            "stderr 必须列出可用取值 `{}`; stderr={}",
            theme.name(),
            run.stderr
        );
    }
    assert!(
        run.stderr.contains(cli::SLINT_STYLE_ENV),
        "用法文本必须告诉用户换风格的正确入口; stderr={}",
        run.stderr
    );
    let missing = invoke(&["--theme"]);
    assert_eq!(
        missing.code,
        i32::from(cli::EXIT_USAGE),
        "`--theme` 缺取值必须是用法错误; stderr={}",
        missing.stderr
    );
    assert_eq!(
        invoke(&["--theme", "default", "--print-theme"]).code,
        0,
        "合法取值不许被误伤"
    );
}

// -------------------------------------------------------------------------------
// ③ 默认主题 / 别名 / 用法文本同一份推导
// -------------------------------------------------------------------------------

#[test]
fn the_yeban_alias_resolves_to_the_default_theme_everywhere() {
    assert_eq!(Theme::default(), Theme::Yeban);
    assert_eq!(Theme::Yeban.name(), "default");
    assert_eq!(Theme::from_name("default"), Some(Theme::Yeban));
    assert_eq!(Theme::from_name("yeban"), Some(Theme::Yeban));
    assert_eq!(Theme::from_name("brand"), Some(Theme::Brand));

    let names = Theme::accepted_names();
    assert_eq!(
        names,
        vec![
            "default",
            "yeban",
            "brand",
            "inkmoor",
            "plume",
            "material",
            "fluent",
            "cupertino",
            "native"
        ],
        "可接受集合必须由 Theme::ALL + 别名机械推导"
    );
    for theme in Theme::ALL {
        assert!(names.contains(&theme.name()));
        for alias in theme.aliases() {
            assert!(names.contains(alias));
        }
    }
    let usage = cli::usage_text();
    for name in &names {
        assert!(usage.contains(name), "用法文本必须列出可接受取值 `{name}`");
    }

    let bad = invoke(&["--theme", "nope-not-a-theme", "--headless"]);
    assert_eq!(bad.code, i32::from(cli::EXIT_USAGE));
    for name in &names {
        assert!(
            bad.stderr.contains(name),
            "错误信息的可用集合必须含 `{name}`; stderr={}",
            bad.stderr
        );
    }

    let default_report = invoke(&["--theme", "default", "--print-theme"]);
    let alias_report = invoke(&["--theme", "yeban", "--print-theme"]);
    let brand_report = invoke(&["--theme", "brand", "--print-theme"]);
    assert_eq!(default_report.code, 0, "stderr={}", default_report.stderr);
    assert_eq!(alias_report.code, 0, "stderr={}", alias_report.stderr);
    assert_eq!(brand_report.code, 0, "stderr={}", brand_report.stderr);
    assert_eq!(
        default_report.stdout, alias_report.stdout,
        "`default` 与别名 `yeban` 的自述报告必须逐字节相同"
    );
    assert!(
        default_report.stdout.contains("requested=default"),
        "报告打规范名，即使请求的是别名; stdout={}",
        default_report.stdout
    );
    assert!(
        default_report
            .stdout
            .contains("palette=yeban-measured-literals"),
        "默认主题必须报 yeban 字面量来源; stdout={}",
        default_report.stdout
    );
    assert!(
        brand_report.stdout.contains("requested=brand")
            && brand_report.stdout.contains("palette=brand"),
        "`--theme brand` 必须报品牌来源; stdout={}",
        brand_report.stdout
    );
}

// -------------------------------------------------------------------------------
// ④ .slint 的 ThemeState 初值 = 默认主题
// -------------------------------------------------------------------------------

#[test]
fn the_default_theme_is_the_slint_initial_value() {
    let tokens_slint = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/tokens.slint"),
    )
    .expect("必须存在 ui/tokens.slint");
    let line = tokens_slint
        .lines()
        .find(|line| {
            line.trim_start()
                .starts_with("in-out property <YebanTheme> theme:")
        })
        .expect("ThemeState 必须有 theme 初值");
    let initial = line
        .split(':')
        .nth(1)
        .expect("初值声明必须有冒号")
        .trim()
        .trim_end_matches(';')
        .trim();
    assert_eq!(
        initial, "YebanTheme.yeban",
        "ThemeState.theme 的初值必须是 YebanTheme.yeban"
    );
    assert_eq!(Theme::default(), Theme::Yeban);
    assert_eq!(Theme::default().name(), "default");
}

// -------------------------------------------------------------------------------
// ⑤ 真 MainWindow 的 Tokens 取值跟随主题
// -------------------------------------------------------------------------------

struct ThemePlatform {
    window: std::rc::Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
}

impl slint::platform::Platform for ThemePlatform {
    fn create_window_adapter(
        &self,
    ) -> Result<std::rc::Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

fn install_software_platform() {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(slint::PhysicalSize::new(1600, 900));
    slint::platform::set_platform(Box::new(ThemePlatform { window }))
        .expect("本线程还没有平台（本文件只有一个测试碰 Slint）");
}

fn demo_view_and_scene() -> (yeban_app::bridge::ViewState, DemoScene) {
    let project = yeban_model::samples::default_project();
    let view = cli::project_view(&project).expect("投影空工程");
    let scene = DemoScene::from_view(&view);
    (view, scene)
}

fn color(hex: &str) -> Color {
    assert_eq!(hex.len(), 7, "颜色必须是 #rrggbb: {hex}");
    Color::from_rgb_u8(
        u8::from_str_radix(&hex[1..3], 16).expect("红通道"),
        u8::from_str_radix(&hex[3..5], 16).expect("绿通道"),
        u8::from_str_radix(&hex[5..7], 16).expect("蓝通道"),
    )
}

fn read_palette(tokens: &Tokens<'_>) -> [Color; 23] {
    [
        tokens.get_bg_void(),
        tokens.get_bg_shell(),
        tokens.get_bg_lane(),
        tokens.get_bg_lane2(),
        tokens.get_bg_panel(),
        tokens.get_bg_head(),
        tokens.get_bg_panel_alt(),
        tokens.get_bg_raised(),
        tokens.get_bg_control(),
        tokens.get_line(),
        tokens.get_line_strong(),
        tokens.get_ink_0(),
        tokens.get_ink_1(),
        tokens.get_ink_2(),
        tokens.get_gold_bright(),
        tokens.get_gold(),
        tokens.get_gold_deep(),
        tokens.get_accent(),
        tokens.get_ai_suggestion(),
        tokens.get_record_red(),
        tokens.get_playing(),
        tokens.get_selection(),
        tokens.get_piano_key(),
    ]
}

const PALETTE_NAMES: [&str; 23] = [
    "bg-void",
    "bg-shell",
    "bg-lane",
    "bg-lane2",
    "bg-panel",
    "bg-head",
    "bg-panel-alt",
    "bg-raised",
    "bg-control",
    "line",
    "line-strong",
    "ink-0",
    "ink-1",
    "ink-2",
    "gold-bright",
    "gold",
    "gold-deep",
    "accent",
    "ai-suggestion",
    "record-red",
    "playing",
    "selection",
    "piano-key",
];

/// `--theme brand`（2026-10-07 之前的默认外观）。
const BRAND: [&str; 23] = [
    "#060a14", "#0d1326", "#0d1326", "#060a14", "#151d38", "#0d1326", "#1b2447", "#232f5c",
    "#1b2447", "#1e2745", "#2c3a63", "#f0ebe3", "#c8c2b8", "#5a6b8a", "#f7e6b0", "#e2c77e",
    "#b8933e", "#d94a4a", "#a855f7", "#d94a4a", "#e2c77e", "#f7e6b0", "#f0ebe3",
];

/// `--theme default` / 别名 `yeban` 的扁平套（默认质感）。
const YEBAN_FLAT: [&str; 23] = [
    "#22262a", "#30343b", "#2b3036", "#272c31", "#30343b", "#31363c", "#30343b", "#373c44",
    "#373c44", "#414751", "#525963", "#f1f4f8", "#bdc6d0", "#99a2ad", "#e6ecf3", "#6d94c4",
    "#8fa9c6", "#6d94c4", "#8f95b4", "#bd6a63", "#67a98c", "#7fa0c9", "#e2e7ee",
];

const INKMOOR: [&str; 23] = [
    "#0e1114", "#12161b", "#12161b", "#0f1317", "#141920", "#171c24", "#171c24", "#1d232d",
    "#1d232d", "#20242b", "#282d35", "#e9e7e2", "#a3a7ae", "#6a6f78", "#efe9da", "#c9a26b",
    "#7c93a8", "#c9a26b", "#9e97ae", "#b4715f", "#85a794", "#9e97ae", "#ccc5b4",
];

const PLUME: [&str; 23] = [
    "#14100d", "#181310", "#181310", "#151110", "#1b1512", "#1f1814", "#1f1814", "#271f19",
    "#271f19", "#2a2520", "#332d26", "#efe7d9", "#aba091", "#6f665a", "#eae2d3", "#c68252",
    "#6f8d96", "#c68252", "#9c93a2", "#b25c43", "#7f9483", "#9c93a2", "#c2ad91",
];

fn assert_palette(skin: &str, actual: [Color; 23], expected: [&str; 23]) {
    for (index, (name, expected_hex)) in PALETTE_NAMES.iter().zip(expected).enumerate() {
        assert_eq!(
            actual[index],
            color(expected_hex),
            "`--theme {skin}` 的 `{name}` 必须是 {expected_hex}；实际 {:?}",
            actual[index]
        );
    }
}

fn linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn relative_luminance(color: Color) -> f64 {
    0.2126 * linear(color.red()) + 0.7152 * linear(color.green()) + 0.0722 * linear(color.blue())
}

fn contrast_ratio(a: Color, b: Color) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn wcag_cases(tokens: &Tokens<'_>) -> [(&'static str, Color, Color, f64); 18] {
    [
        (
            "ink-0 / bg-void",
            tokens.get_ink_0(),
            tokens.get_bg_void(),
            7.0,
        ),
        (
            "ink-0 / bg-lane",
            tokens.get_ink_0(),
            tokens.get_bg_lane(),
            7.0,
        ),
        (
            "ink-0 / bg-panel",
            tokens.get_ink_0(),
            tokens.get_bg_panel(),
            7.0,
        ),
        (
            "ink-0 / bg-panel-alt",
            tokens.get_ink_0(),
            tokens.get_bg_panel_alt(),
            7.0,
        ),
        (
            "ink-1 / bg-panel",
            tokens.get_ink_1(),
            tokens.get_bg_panel(),
            4.5,
        ),
        (
            "ink-2 / bg-void",
            tokens.get_ink_2(),
            tokens.get_bg_void(),
            3.0,
        ),
        (
            "gold / bg-panel-alt",
            tokens.get_gold(),
            tokens.get_bg_panel_alt(),
            4.5,
        ),
        (
            "gold / bg-void",
            tokens.get_gold(),
            tokens.get_bg_void(),
            4.5,
        ),
        (
            "gold / bg-raised",
            tokens.get_gold(),
            tokens.get_bg_raised(),
            4.5,
        ),
        (
            "gold-bright / bg-void",
            tokens.get_gold_bright(),
            tokens.get_bg_void(),
            7.0,
        ),
        (
            "gold-deep / bg-panel-alt",
            tokens.get_gold_deep(),
            tokens.get_bg_panel_alt(),
            4.5,
        ),
        (
            "gold-deep / bg-void",
            tokens.get_gold_deep(),
            tokens.get_bg_void(),
            4.5,
        ),
        (
            "accent / bg-panel-alt",
            tokens.get_accent(),
            tokens.get_bg_panel_alt(),
            3.0,
        ),
        (
            "accent / bg-raised",
            tokens.get_accent(),
            tokens.get_bg_raised(),
            3.0,
        ),
        (
            "ai-suggestion / bg-panel-alt",
            tokens.get_ai_suggestion(),
            tokens.get_bg_panel_alt(),
            3.0,
        ),
        (
            "selection / bg-panel-alt",
            tokens.get_selection(),
            tokens.get_bg_panel_alt(),
            3.0,
        ),
        (
            "playing / bg-panel-alt",
            tokens.get_playing(),
            tokens.get_bg_panel_alt(),
            3.0,
        ),
        (
            "record-red / bg-void",
            tokens.get_record_red(),
            tokens.get_bg_void(),
            3.0,
        ),
    ]
}

/// `yeban` 扁平套的两对已知 WCAG 缺口：数字来自当前活组件实测，阈值不放宽。
const YEBAN_GOLD_SHORTFALLS: [(&str, f64); 2] =
    [("gold / bg-panel-alt", 3.98), ("gold / bg-raised", 3.53)];

#[test]
fn the_effective_palette_follows_the_selection() {
    install_software_platform();
    let (view, scene) = demo_view_and_scene();
    let ui = host::build_main_window(&view, &scene).expect("构造真 MainWindow");
    let tokens = ui.global::<Tokens<'_>>();

    assert_eq!(Theme::default(), Theme::Yeban);
    assert_eq!(Theme::from_name("default"), Some(Theme::Yeban));
    assert_eq!(Theme::from_name("yeban"), Some(Theme::Yeban));
    assert_eq!(
        ui.global::<ThemeState<'_>>().get_theme(),
        YebanTheme::Yeban,
        "未调 apply_theme 的窗口必须从 .slint 初值看到 yeban"
    );
    host::apply_theme(&ui, Theme::default());
    assert_eq!(ui.global::<ThemeState<'_>>().get_theme(), YebanTheme::Yeban);

    for (skin, expected) in [
        ("brand", BRAND),
        ("default", YEBAN_FLAT),
        ("inkmoor", INKMOOR),
        ("plume", PLUME),
    ] {
        host::apply_theme(&ui, Theme::from_name(skin).expect("调色板名必须合法"));
        assert_palette(skin, read_palette(&tokens), expected);
    }

    host::apply_theme(&ui, Theme::Yeban);
    let canonical = read_palette(&tokens);
    host::apply_theme(&ui, Theme::from_name("yeban").expect("别名必须合法"));
    assert_eq!(
        canonical,
        read_palette(&tokens),
        "别名 `yeban` 不许产生第二套像素"
    );

    for skin in ["brand", "default", "inkmoor", "plume"] {
        host::apply_theme(&ui, Theme::from_name(skin).expect("调色板名必须合法"));
        for (label, foreground, background, threshold) in wcag_cases(&tokens) {
            let ratio = contrast_ratio(foreground, background);
            if skin == "default"
                && let Some((_, recorded)) = YEBAN_GOLD_SHORTFALLS
                    .iter()
                    .find(|(shortfall, _)| *shortfall == label)
            {
                assert!(
                    (ratio - *recorded).abs() < 0.02,
                    "`yeban` 的 `{label}` 缺口记录过期：实测 {ratio:.3}:1，登记 {recorded:.2}"
                );
                assert!(
                    ratio < threshold,
                    "`yeban` 的 `{label}` 被登记为低于 {threshold}:1 的缺口，但实测 {ratio:.3}:1"
                );
                continue;
            }
            assert!(
                ratio >= threshold,
                "`{skin}` 的 WCAG 对比度不达标: {label} = {ratio:.2}:1 < {threshold}:1"
            );
        }
    }

    host::apply_theme(&ui, Theme::Yeban);
    let default_panel = tokens.get_bg_panel();
    let default_gold = tokens.get_gold();
    let mut seen = Vec::new();
    for theme in Theme::ALL {
        if !theme.uses_design_system() {
            continue;
        }
        host::apply_theme(&ui, theme);
        let panel = tokens.get_bg_panel();
        let gold = tokens.get_gold();
        assert_ne!(
            panel,
            default_panel,
            "`--theme {}` 后 bg-panel 仍是 yeban 的值 ⇒ 主题开关空转",
            theme.name()
        );
        assert_ne!(
            gold,
            default_gold,
            "`--theme {}` 后 gold 仍是 yeban 的值 ⇒ 主题开关空转",
            theme.name()
        );
        assert_ne!(
            tokens.get_ink_0(),
            panel,
            "`--theme {}` 的前景与背景撞色",
            theme.name()
        );
        seen.push((theme, panel));
    }
    assert!(!seen.is_empty(), "至少有一个设计系统主题");
    for (theme, panel) in &seen {
        assert_eq!(
            *panel,
            seen[0].1,
            "`--theme {}` 与 `--theme {}` 的 Palette 不同；若上游支持运行时选风格，请升级成两两不同",
            theme.name(),
            seen[0].0.name()
        );
    }

    host::apply_theme(&ui, Theme::Native);
    assert_eq!(
        ui.global::<ThemeState<'_>>().get_theme(),
        YebanTheme::Native,
        "apply_theme 必须写进 ThemeState"
    );

    let report = invoke(&["--theme", "material", "--print-theme"]);
    assert_eq!(report.code, 0);
    assert!(
        report
            .stdout
            .contains(&format!("compiled-style={}", cli::compiled_slint_style())),
        "--print-theme 报的编译期风格必须来自 build.rs; stdout={}",
        report.stdout
    );
}

// -------------------------------------------------------------------------------
// ⑥ --print-theme 的设计出处只对真有出处的四支出现
// -------------------------------------------------------------------------------

#[test]
fn print_theme_reports_the_design_source_of_every_self_drawn_palette_and_no_fake_one() {
    for theme in Theme::ALL {
        let run = invoke(&["--theme", theme.name(), "--print-theme"]);
        assert_eq!(run.code, 0, "stderr={}", run.stderr);
        match theme.design_source() {
            Some(source) => assert!(
                run.stdout.contains(&format!("theme-source: {source}")),
                "`{}` 的出处行必须原样出现; stdout={}",
                theme.name(),
                run.stdout
            ),
            None => assert!(
                !run.stdout.contains("theme-source:"),
                "`{}` 走设计系统，不许有假出处; stdout={}",
                theme.name(),
                run.stdout
            ),
        }
    }
}

// -------------------------------------------------------------------------------
// 纯函数 / 声明守卫（不是行为判据）
// -------------------------------------------------------------------------------

const UI_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/ui");

fn path_ends_with(path: &str, suffix: &str) -> bool {
    path.replace('\\', "/")
        .ends_with(&suffix.replace('\\', "/"))
}

fn paths_are_equivalent(actual: &str, expected: &str) -> bool {
    actual.replace('\\', "/") == expected.replace('\\', "/")
}

fn has_bare_separator_path_literal(source: &str) -> bool {
    let bare_ends_with = concat!(".ends_with(", "\"ui/");
    let bare_ui_dir = concat!("format!(", "\"{UI_DIR}/");
    source.contains(bare_ends_with) || source.contains(bare_ui_dir)
}

fn all_ui_sources() -> Vec<(String, String)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("读 ui/ 目录") {
            let path = entry.expect("读目录项").path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "slint") {
                let text = std::fs::read_to_string(&path).expect("读 .slint 源文件");
                out.push((path.display().to_string(), text));
            }
        }
    }
    let mut out = Vec::new();
    walk(std::path::Path::new(UI_DIR), &mut out);
    out.sort();
    assert!(!out.is_empty(), "`{UI_DIR}` 下必须有 .slint 文件");
    out
}

fn strip_slint_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_block = false;
    while let Some(c) = chars.next() {
        if in_block {
            if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                in_block = false;
            }
            continue;
        }
        if c == '/' {
            match chars.peek() {
                Some('/') => {
                    for next in chars.by_ref() {
                        if next == '\n' {
                            out.push('\n');
                            break;
                        }
                    }
                    continue;
                }
                Some('*') => {
                    chars.next();
                    in_block = true;
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

#[test]
fn the_ui_gradient_inventory_matches_the_recorded_sources() {
    const INVENTORY: [(&str, usize, usize); 9] = [
        ("tokens.slint", 25, 0),
        ("controls/fader.slint", 1, 8),
        ("controls/push_button.slint", 1, 4),
        ("controls/led_meter.slint", 1, 4),
        ("controls/toggle_switch.slint", 0, 4),
        ("controls/knob.slint", 0, 4),
        ("arrangement.slint", 0, 7),
        ("left_panel.slint", 0, 20),
        ("lower_dock.slint", 0, 62),
    ];

    let mut gradients_total = 0;
    let mut radial_total = 0;
    let mut shadows_total = 0;
    let mut seen = Vec::new();
    for (path, raw) in all_ui_sources() {
        let code = strip_slint_comments(&raw);
        assert!(!code.contains("@conic-gradient"), "{path}: 不许用锥形渐变");
        let radials = code.matches("@radial-gradient").count();
        radial_total += radials;
        assert!(
            radials == 0 || path_ends_with(&path, "tokens.slint"),
            "{path}: 径向渐变只允许住在 tokens.slint 的 glass-brush"
        );

        let lines: Vec<&str> = code.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if !line.contains("@linear-gradient(") {
                continue;
            }
            let previous = lines[..index]
                .iter()
                .rev()
                .find(|candidate| !candidate.trim().is_empty())
                .copied()
                .unwrap_or("");
            let flat = line.contains("!texture-physical ?")
                || (line.trim_start().starts_with(':')
                    && previous.contains("texture-physical")
                    && !previous.contains("!texture-physical"));
            if !flat {
                continue;
            }
            let open =
                line.find("@linear-gradient(").expect("已判存在") + "@linear-gradient(".len();
            let close = line[open..]
                .find(')')
                .unwrap_or_else(|| panic!("{path}: 渐变调用未闭合: {line}"));
            let stops: Vec<&str> = line[open..open + close]
                .split(',')
                .skip(1)
                .map(str::trim)
                .collect();
            assert!(stops.len() >= 2, "{path}: 渐变至少两个停点: {line}");
            assert!(
                stops.windows(2).all(|pair| pair[0] == pair[1]),
                "{path}: 扁平侧渐变必须同色单停, 实际 {stops:?}"
            );
        }

        let gradients = code.matches("@linear-gradient").count();
        let shadows = code.matches("drop-shadow-").count();
        gradients_total += gradients;
        shadows_total += shadows;
        for (suffix, expected_gradients, expected_shadows) in INVENTORY {
            if path_ends_with(&path, suffix) {
                seen.push(suffix);
                assert_eq!(
                    (gradients, shadows),
                    (expected_gradients, expected_shadows),
                    "{path}: 渐变/投影清单变了"
                );
            }
        }
    }
    for (suffix, _, _) in INVENTORY {
        assert!(seen.contains(&suffix), "清单里的 {suffix} 没有被读到");
    }
    assert_eq!(gradients_total, 28, "全仓 @linear-gradient 总数变了");
    assert_eq!(
        radial_total, 1,
        "全仓 @radial-gradient 只应有 glass-brush 那一处"
    );
    assert_eq!(shadows_total, 113, "全仓 drop-shadow-* 总数变了");
    eprintln!("[theme] 渐变 {gradients_total} 处 / 投影 {shadows_total} 处（清单一致）");
}

#[test]
fn the_path_suffix_helper_accepts_both_separators() {
    assert!(path_ends_with(
        "/repo/crates/yeban-app/ui/tokens.slint",
        "ui/tokens.slint"
    ));
    assert!(path_ends_with(
        r"C:\repo\crates\yeban-app\ui\tokens.slint",
        "ui/tokens.slint"
    ));
    assert!(path_ends_with(
        r"C:\repo/crates/yeban-app/ui/tokens.slint",
        "ui/tokens.slint"
    ));
    assert!(path_ends_with("ui/tokens.slint", "ui/tokens.slint"));
    assert!(path_ends_with(
        r"C:\repo\ui\transport.slint",
        "ui/transport.slint"
    ));
    assert!(path_ends_with(
        "/repo/ui/transport.slint",
        "ui/transport.slint"
    ));
    assert!(!path_ends_with(
        r"C:\repo\ui\other.slint",
        "ui/tokens.slint"
    ));
    assert!(!path_ends_with(
        r"C:\repo\ui\tokens.slint.bak",
        "ui/tokens.slint"
    ));
    assert!(!path_ends_with(r"C:\repo\tokens.slint", "ui/tokens.slint"));
    #[cfg(unix)]
    assert!(
        !std::path::Path::new(r"C:\repo\ui\tokens.slint").ends_with(concat!("ui/", "tokens.slint")),
        "Unix 上反斜杠不是分隔符；若这条变 true，说明平台语义变了"
    );
}

#[test]
fn the_path_helpers_are_separator_agnostic() {
    assert!(paths_are_equivalent(
        r"D:\a\yeban\yeban\crates\yeban-app\ui\transport.slint",
        "D:/a/yeban/yeban/crates/yeban-app/ui/transport.slint"
    ));
    assert!(paths_are_equivalent(
        r"D:\a\yeban\crates\yeban-app/ui\transport.slint",
        "D:/a/yeban/crates/yeban-app/ui/transport.slint"
    ));
    assert!(paths_are_equivalent(
        "/home/ci/yeban/crates/yeban-app/ui/transport.slint",
        "/home/ci/yeban/crates/yeban-app/ui/transport.slint"
    ));
    assert!(!paths_are_equivalent(
        "/home/ci/yeban/crates/yeban-app/ui/transport.slint",
        "/home/ci/yeban/crates/yeban-app/ui/tokens.slint"
    ));
    assert!(!paths_are_equivalent(
        r"D:\a\yeban\ui\transport.slint",
        r"D:\a\yeban\ui\other.slint"
    ));
}

#[test]
fn no_call_site_compares_ui_paths_with_a_bare_separator_literal() {
    let source = include_str!("theme_selection.rs");
    assert!(has_bare_separator_path_literal(concat!(
        "x.ends_with(",
        "\"ui/tokens.slint\")"
    )));
    assert!(has_bare_separator_path_literal(concat!(
        "vec![format!(",
        "\"{UI_DIR}/transport.slint\")]"
    )));
    assert!(!has_bare_separator_path_literal(
        "assert!(path_ends_with(&p, \"ui/tokens.slint\"));"
    ));
    assert!(
        !has_bare_separator_path_literal(source),
        "本文件不许再出现把路径与硬编码 / 相比的写法"
    );
    let uses = source.matches("path_ends_with(").count();
    assert!(
        uses >= 3,
        "`path_ends_with(` 至少定义 1 处并调用 2 处, 实际 {uses}"
    );
}

// -------------------------------------------------------------------------------
// ⑥ 播放头在所有主题下与它划过的底色保持 ≥3:1（T-FIX-2003166，ISS-MX3D580R-E61FBB）
// -------------------------------------------------------------------------------
//
// 播放头（编曲区竖线 + 菱形头、卷帘竖线）是「芯线 + 描边」结构
// （T-FIX-2003166 修法）：芯线 `Tokens.playhead`（深色自绘四支就是近白
// skin-text-strong，判据另钉 playhead == skin-text-strong，Wang 定
// #FFFFFF 纯白口径不回退；设计系统四支是 Palette.foreground），外套
// 1px `skin-text-strong` 描边。单色走不通：设计系统主题下芯线在浅色
// 车道底上 18.43:1，却在深色卷帘行底（与主题无关的 #272c31/#2d3238）
// 上只有 1.49:1；描边在那里 13.10:1 兜底。验收模型是有效对比度
// max(芯线，描边) ≥ 3:1——竖线任一组成部分达标，位置就可辨认（1px
// 描边与今天 1px 的卷帘竖线同宽）。逐底色实算：编曲区标尺（bg-shell）、
// 编曲区车道（bg-lane / bg-lane2）、卷帘车道行（roll-lane-black /
// roll-lane-white）。
//
// 基线（RED）证据：修前单色 skin-text-strong 时设计系统四支 12 组
// < 3:1（最差 1.03:1，见 deliver-T-FIX-2003166/logs/
// test-theme-selection-RED-full.log）；第一次修法（只有芯线、没有描边）
// 仍有 8 组红（深色行底 1.49:1，见 test-theme-selection-GREEN-jobs1.log）。
// 本判据是最终修法（芯线 + 描边）的 GREEN 验收。
#[test]
fn playhead_keeps_contrast_on_every_theme() {
    install_software_platform();
    let (view, scene) = demo_view_and_scene();
    let ui = host::build_main_window(&view, &scene).expect("构造真 MainWindow");
    let tokens = ui.global::<Tokens<'_>>();

    // 逐组收集再一次断言：一次运行就给出全部不足组合，而不是停在第一组。
    let mut failures: Vec<String> = Vec::new();
    for theme in Theme::ALL {
        host::apply_theme(&ui, theme);
        let playhead = tokens.get_playhead();
        // 深色自绘四支：playhead 必须与 skin-text-strong 逐像素相等
        // （Wang 定 #FFFFFF 纯白口径，修法不得回退）。
        if matches!(
            theme,
            Theme::Brand | Theme::Yeban | Theme::InkMoor | Theme::Plume
        ) {
            assert_eq!(
                playhead,
                tokens.get_skin_text_strong(),
                "`{}` 主题下 playhead 必须等于 skin-text-strong（纯白口径不回退）",
                theme.name(),
            );
        }
        // 描边恒为 skin-text-strong（近白）；有效对比度取芯线与描边之大者。
        let outline = tokens.get_skin_text_strong();
        for (label, background) in [
            ("bg-shell", tokens.get_bg_shell()),
            ("bg-lane", tokens.get_bg_lane()),
            ("bg-lane2", tokens.get_bg_lane2()),
            ("roll-lane-black", tokens.get_roll_lane_black()),
            ("roll-lane-white", tokens.get_roll_lane_white()),
        ] {
            let ratio_core = contrast_ratio(playhead, background);
            let ratio_edge = contrast_ratio(outline, background);
            let ratio = ratio_core.max(ratio_edge);
            eprintln!(
                "playhead-contrast theme={} core=#{:02x}{:02x}{:02x} edge=#{:02x}{:02x}{:02x} vs {label}=#{:02x}{:02x}{:02x} core {ratio_core:.2}:1 edge {ratio_edge:.2}:1 effective {ratio:.2}:1",
                theme.name(),
                playhead.red(),
                playhead.green(),
                playhead.blue(),
                outline.red(),
                outline.green(),
                outline.blue(),
                background.red(),
                background.green(),
                background.blue(),
            );
            if ratio < 3.0 {
                failures.push(format!(
                    "`{}` 主题下播放头对 {label} 有效对比度只有 {ratio:.2}:1 < 3:1（芯线 #{:02x}{:02x}{:02x} {ratio_core:.2}:1，描边 #{:02x}{:02x}{:02x} {ratio_edge:.2}:1，底色 #{:02x}{:02x}{:02x}）",
                    theme.name(),
                    playhead.red(),
                    playhead.green(),
                    playhead.blue(),
                    outline.red(),
                    outline.green(),
                    outline.blue(),
                    background.red(),
                    background.green(),
                    background.blue(),
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "播放头对比度不足（{} 组 < 3:1）：\n{}",
        failures.len(),
        failures.join("\n"),
    );
}
