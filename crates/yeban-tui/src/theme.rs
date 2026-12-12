//! 主题色：取样自 GUI 的 `crates/yeban-app/ui/tokens.slint`「渔火 (yeban)」flat 主题
//! （`ThemeState.theme == YebanTheme.yeban` 且 `texture == TextureMode.flat` 分支），
//! 取样基线 2895d587387af12c84383f26243f6b5bf7f91ec3（裁决 3866 / 审计 145 F-02）。
//! 偏离清单：无有意偏离——17 个常量与所指 token 的 yeban flat 值逐字一致；
//! 唯一口径说明：`BG_LANE` 旧注释并列 `bg-shell`/`bg-lane`（旧值相同），现两 token
//! 已分化（`bg-shell` #30343b / `bg-lane` #2b3036），按常量名与车道行用途取 `bg-lane`。

use ratatui::style::Color;

/// GUI 令牌 `bg-void`（#22262a）：窗口底色。
pub const BG_VOID: Color = Color::Rgb(0x22, 0x26, 0x2a);
/// GUI 令牌 `bg-lane`（#2b3036）：车道偶数行底。
pub const BG_LANE: Color = Color::Rgb(0x2b, 0x30, 0x36);
/// GUI 令牌 `bg-lane2`（#272c31）：车道奇数行底。
pub const BG_LANE2: Color = Color::Rgb(0x27, 0x2c, 0x31);
/// GUI 令牌 `bg-panel`（#30343b）：面板底。
pub const BG_PANEL: Color = Color::Rgb(0x30, 0x34, 0x3b);
/// GUI 令牌 `bg-head`（#31363c）：轨道头 / 交替面板。
pub const BG_HEAD: Color = Color::Rgb(0x31, 0x36, 0x3c);
/// GUI 令牌 `bg-raised`（#373c44）：选中行 / 抬起面。
pub const BG_RAISED: Color = Color::Rgb(0x37, 0x3c, 0x44);
/// GUI 令牌 `line`（#414751）：边框线。
pub const LINE: Color = Color::Rgb(0x41, 0x47, 0x51);
/// GUI 令牌 `line-strong`（#525963）：强边框。
pub const LINE_STRONG: Color = Color::Rgb(0x52, 0x59, 0x63);
/// GUI 令牌 `ink-0`（#f1f4f8）：主文字。
pub const INK0: Color = Color::Rgb(0xf1, 0xf4, 0xf8);
/// GUI 令牌 `ink-1`（#bdc6d0）：次文字。
pub const INK1: Color = Color::Rgb(0xbd, 0xc6, 0xd0);
/// GUI 令牌 `ink-2`（#99a2ad）：弱文字。
pub const INK2: Color = Color::Rgb(0x99, 0xa2, 0xad);
/// GUI 令牌 `gold-bright`（#e6ecf3）：播放头 / 时间码。
pub const GOLD_BRIGHT: Color = Color::Rgb(0xe6, 0xec, 0xf3);
/// GUI 令牌 `gold`（#6d94c4）：主强调（与 `accent` 同值）。
pub const GOLD: Color = Color::Rgb(0x6d, 0x94, 0xc4);
/// GUI 令牌 `gold-deep`（#8fa9c6）：副强调。
pub const GOLD_DEEP: Color = Color::Rgb(0x8f, 0xa9, 0xc6);
/// GUI 令牌 `record-red`（#bd6a63）：静音 / 警告。
pub const RECORD_RED: Color = Color::Rgb(0xbd, 0x6a, 0x63);
/// GUI 令牌 `playing`（#67a98c）：播放状态。
pub const PLAYING: Color = Color::Rgb(0x67, 0xa9, 0x8c);
/// GUI 令牌 `selection`（#7fa0c9）：选中 / 激活。
pub const SELECTION: Color = Color::Rgb(0x7f, 0xa0, 0xc9);

/// 把工程里的 `#rrggbb` 轨道色标解析成终端真彩色（解析器复用 GUI 的
#[must_use]
pub fn track_color(raw: Option<&str>, slot: usize) -> Color {
    if let Some(parsed) = raw.and_then(yeban_app::bridge::parse_hex_color) {
        return Color::Rgb(parsed.red, parsed.green, parsed.blue);
    }
    const FALLBACK: [Color; 6] = [
        Color::Rgb(0xf7, 0xe6, 0xb0),
        Color::Rgb(0x22, 0xaa, 0x88),
        Color::Rgb(0x33, 0x66, 0xff),
        GOLD,
        GOLD_DEEP,
        PLAYING,
    ];
    FALLBACK[slot % FALLBACK.len()]
}
