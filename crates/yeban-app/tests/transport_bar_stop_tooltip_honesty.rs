//! 判据：停止键 tooltip **不许**声称 `[Space]`（T-FIX-2003842）。
//!
//! 背景：`Space` 在宿主侧只绑 `Action::PlayPause`（`input.rs` 的 `Key::Space` 臂），
//! 停止键（Stop + SeekTicks(0)）没有 `Space` 绑定。旧 tooltip 写"停止播放并复位 [Space]"
//! 会让用户以为 Space 能停，实际只会暂停。本判据把这条口径钉在源码与八语词表上。
//!
//! 三层各自可独立变红：
//! 1. `ui/transport_bar.slint` 里停止键 `TooltipBubble` 的文案**不含** `Space`；
//! 2. 同一文件里播放/暂停键的 tooltip **仍含** `[Space]`（防止"一刀切删干净"）；
//! 3. 八个目标语言词表都有一条非空 `msgstr`，且旧 msgid（带 `[Space]`）**已不存在**。

use std::path::{Path, PathBuf};

const TARGET_LOCALES: &[&str] = &[
    "en-US", "fr-FR", "es-ES", "pt-BR", "ja-JP", "ko-KR", "ru-RU", "de-DE",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/yeban-app 之上应有两级目录")
        .to_path_buf()
}

/// 取 `.slint` 里第一处 `@tr("<msgid>")` 之后同行文本，便于按行判定。
fn line_with(source: &str, needle: &str) -> String {
    source
        .lines()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("源码里找不到含 {needle:?} 的行"))
        .to_owned()
}

#[test]
fn stop_tooltip_does_not_claim_space() {
    let slint = repo_root().join("crates/yeban-app/ui/transport_bar.slint");
    let source = std::fs::read_to_string(&slint).expect("读 transport_bar.slint");
    let stop_line = line_with(&source, "@tr(\"停止播放并复位\")");
    assert!(
        !stop_line.contains("Space"),
        "停止键 tooltip 仍在声称 Space：{stop_line}"
    );
}

#[test]
fn play_tooltip_still_claims_space() {
    let slint = repo_root().join("crates/yeban-app/ui/transport_bar.slint");
    let source = std::fs::read_to_string(&slint).expect("读 transport_bar.slint");
    let play_line = line_with(&source, "@tr(\"播放 / 暂停走带 [Space]\")");
    assert!(
        play_line.contains("[Space]"),
        "播放/暂停 tooltip 丢了 Space：{play_line}"
    );
}

#[test]
fn catalogs_have_renamed_stop_msgid() {
    let msgid = "msgid \"停止播放并复位\"";
    let old_msgid = "msgid \"停止播放并复位 [Space]\"";
    for locale in TARGET_LOCALES {
        let po = repo_root()
            .join("crates/yeban-app/translations")
            .join(locale)
            .join("LC_MESSAGES/yeban-app.po");
        let text = std::fs::read_to_string(&po).unwrap_or_else(|_| panic!("读 {locale}.po"));
        assert!(text.contains(msgid), "{locale}.po 缺新 msgid");
        assert!(
            !text.contains(old_msgid),
            "{locale}.po 还留着旧 msgid（带 [Space]）"
        );
        // 新 msgid 的下一行必须是非空 msgstr。
        let after = text
            .split(msgid)
            .nth(1)
            .unwrap_or_else(|| panic!("{locale}.po 解析失败"));
        let msgstr = after
            .lines()
            .find(|line| line.starts_with("msgstr"))
            .unwrap_or_else(|| panic!("{locale}.po 新 msgid 后没有 msgstr"));
        let value = msgstr.trim_start_matches("msgstr").trim();
        assert!(
            !value.trim_matches('"').is_empty(),
            "{locale}.po 新 msgid 是空译文"
        );
    }
}
