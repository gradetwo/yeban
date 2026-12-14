//! 审计 T-AUDIT-20261213-120 F1 判据：Palette 四支主题（material / fluent /
//! cupertino / native）的底色随系统深浅走 Slint `Palette`，`skin-text-*`
//! 必须同源取 `ink-*`（即 Palette 前景三档）；修复前恒浅色文字落在浅色
//! Palette 底上对比度只有约 1.0--1.8:1，近同色不可读。
//!
//! 本判据解析 `ui/tokens.slint` 的令牌定义，并用 Slint 1.18.1 三支内置
//! 风格的浅色 Palette 实值（material / fluent / cupertino styling.slint）
//! 实算 WCAG 2.1 对比度，要求普通文本 >= 4.5:1。自定义四支
//! （brand / yeban / inkmoor / plume）的原值必须逐字保留。

const TOKENS: &str = include_str!("../ui/tokens.slint");

fn token_line(name: &str) -> &'static str {
    TOKENS
        .lines()
        .find(|line| line.contains(&format!("property <color> {name}:")))
        .unwrap_or_else(|| panic!("tokens.slint 缺少令牌 {name}"))
}

fn luminance(rgb: (u8, u8, u8)) -> f64 {
    let linear = |channel: u8| {
        let v = f64::from(channel) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb.0) + 0.7152 * linear(rgb.1) + 0.0722 * linear(rgb.2)
}

fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[test]
fn skin_text_takes_palette_foreground_on_palette_themes() {
    // Palette 四支的判定只定义一次，且恰好排除自定义四支。
    let palette_theme = TOKENS
        .lines()
        .skip_while(|line| !line.contains("property <bool> palette-theme:"))
        .take(4)
        .collect::<Vec<_>>()
        .join("\n");
    for custom in ["brand", "yeban", "inkmoor", "plume"] {
        assert!(
            palette_theme.contains(&format!("YebanTheme.{custom}")),
            "palette-theme 判定必须排除自定义主题 {custom}：{palette_theme}"
        );
    }

    // skin-text 三档在 Palette 四支取 ink-0/1/2（Palette 前景三档），
    // 自定义四支原值逐字保留。
    for (token, ink, physical, flat) in [
        ("skin-text-strong", "ink-0", "#eef1f4", "#f4f7fa"),
        ("skin-text-body", "ink-1", "#c9ced4", "#d5dbe3"),
        ("skin-text-dim", "ink-2", "#a6adb4", "#b8c0ca"),
    ] {
        let line = token_line(token);
        assert!(
            line.contains(&format!("palette-theme ? {ink}")),
            "{token} 在 Palette 四支必须取 {ink}：{line}"
        );
        assert!(
            line.contains(physical) && line.contains(flat),
            "{token} 自定义四支原值必须保留 {physical} / {flat}：{line}"
        );
    }

    // 与 skin-text 配对的表面在 Palette 四支同样走 Palette 底色档，
    // 否则浅色下深色文字会落在恒深 chip / inset 上。
    for (token, surface) in [
        ("skin-inset", "bg-panel"),
        ("skin-chip", "bg-raised"),
        ("skin-chip-hover", "bg-panel-alt"),
    ] {
        let line = token_line(token);
        assert!(
            line.contains(&format!("palette-theme ? {surface}")),
            "{token} 在 Palette 四支必须取 {surface}：{line}"
        );
    }
}

#[test]
fn palette_light_skin_text_contrast_meets_wcag_aa() {
    // Slint 1.18.1 内置风格浅色 Palette 实值：
    // (background, alternate-background, control-background,
    //  foreground=ink-0, alternate-foreground=ink-1, control-foreground=ink-2)
    // fluent 前景为 #000000E6，按其在各底色上的合成近似取 #1a1a1a；
    // control-background 为 #FFFFFFB3，合成近似取 #ffffff（最亮、最严）。
    type Rgb = (u8, u8, u8);
    let styles: [(&str, [Rgb; 6]); 3] = [
        (
            "material",
            [
                (0xf8, 0xf3, 0xf9),
                (0xff, 0xfb, 0xfe),
                (0xe8, 0xde, 0xf8),
                (0x1c, 0x1b, 0x1f),
                (0x1c, 0x1b, 0x1f),
                (0x1e, 0x19, 0x2b),
            ],
        ),
        (
            "fluent",
            [
                (0xfa, 0xfa, 0xfa),
                (0xf0, 0xf0, 0xf0),
                (0xff, 0xff, 0xff),
                (0x1a, 0x1a, 0x1a),
                (0x1a, 0x1a, 0x1a),
                (0x1a, 0x1a, 0x1a),
            ],
        ),
        (
            "cupertino",
            [
                (0xf0, 0xf0, 0xf0),
                (0xe7, 0xe7, 0xe7),
                (0xf2, 0xf2, 0xf7),
                (0x1c, 0x1c, 0x1e),
                (0x2c, 0x2c, 0x2e),
                (0x2c, 0x2c, 0x2e),
            ],
        ),
    ];
    for (style, colors) in styles {
        for (bg_name, bg) in [
            ("background", colors[0]),
            ("alternate-background", colors[1]),
            ("control-background", colors[2]),
        ] {
            for (ink_name, ink) in [
                ("ink-0", colors[3]),
                ("ink-1", colors[4]),
                ("ink-2", colors[5]),
            ] {
                let ratio = contrast(ink, bg);
                assert!(
                    ratio >= 4.5,
                    "{style} 浅色 {ink_name} 对 {bg_name} 对比度 {ratio:.2}:1 < 4.5:1"
                );
            }
        }
    }

    // 红对照锚点：修复前恒浅色三档对 fluent 浅色底 #FAFAFA 全部远低于
    // 4.5:1，证明上面的实算能抓住原缺陷形态。
    for old in [(0xf4, 0xf7, 0xfa), (0xd5, 0xdb, 0xe3), (0xb8, 0xc0, 0xca)] {
        assert!(contrast(old, (0xfa, 0xfa, 0xfa)) < 4.5);
    }
}
