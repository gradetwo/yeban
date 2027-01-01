//! T-FIX-2020767：GUI i18n 长文案硬裁与二级对话框残留中文
//! （ISS-MYAISP12-9C6C3A + ISS-MYAISPXH-BCAB28）。
//!
//! 源面判据（std-only，CI 与本地 rustc 直跑同口径）：
//! 1. 音源管理已安装行「用到当前轨」行动按钮足够宽且文案换行，
//!    德/俄完整标签不被控件边界硬裁；下载区标题足够宽；
//! 2. 音频回调 / 回调实时优先级 / 音源条目大小与文件数文案走 tr/trf，
//!    不再是裸中文 format!；
//! 3. 新增 msgid 进全部 8 份词表，德/俄译文不残留汉字。

use std::path::PathBuf;

fn manifest_dir() -> PathBuf {
    PathBuf::from(option_env!("CARGO_MANIFEST_DIR").unwrap_or("."))
}

fn read(rel: &str) -> String {
    let path = manifest_dir().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// 取 `needle` 之前最近一处 `width: Npx` 的 N。
fn width_before(src: &str, needle: &str) -> u32 {
    let at = src
        .find(needle)
        .unwrap_or_else(|| panic!("missing {needle}"));
    let head = &src[..at];
    // 跳过 `width: parent.width` 等非数值宽度，取最近一处 `width: Npx`。
    let mut search = head;
    loop {
        let w = search.rfind("width: ").expect("width before needle");
        let num: String = search[w + 7..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !num.is_empty() {
            return num.parse().expect("width number");
        }
        search = &search[..w];
    }
}

fn has_han(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
        )
    })
}

const NEW_MSGIDS: &[&str] = &[
    "回调实时优先级：等待首帧自检",
    "回调实时优先级：{} {}",
    "回调实时优先级失败：{}",
    "未给原因",
    "音频回调：连续（xrun 0）",
    "音频回调：xrun {} 次 · 最大间隔 {} 帧",
    "音频回调：xrun {} 次 · 最大间隔 {} 帧（{} ms）",
    "大小未知",
    "解压后约 {}",
    "{} · {} 个文件",
];

#[test]
fn sound_library_long_labels_not_hard_clipped() {
    let slint = read("ui/dialogs/sound_library_dialog.slint");
    // 已安装行行动按钮：德语 27 字 / 俄语 32 字，84px 必裁；须加宽并换行。
    let btn_w = width_before(&slint, "sound-library-use-installed-button");
    assert!(btn_w >= 160, "use-installed button width {btn_w}px < 160px");
    let label_at = slint
        .rfind("@tr(\"用到当前轨\")")
        .expect("use-on-track label");
    let tail = &slint[label_at..label_at + 500.min(slint.len() - label_at)];
    assert!(
        tail.contains("wrap: word-wrap"),
        "use-on-track label must wrap instead of hard-clipping"
    );
    // 下载区标题：德语「Zum Download verfügbar」80px 必裁。
    let title_w = width_before(&slint, "@tr(\"可下载\")");
    assert!(title_w >= 180, "download title width {title_w}px < 180px");
}

#[test]
fn secondary_dialog_strings_go_through_tr() {
    let mixer = read("src/host/tracks_mixer.rs");
    for msgid in &NEW_MSGIDS[..7] {
        assert!(
            mixer.contains(&format!("\"{msgid}\"")),
            "tracks_mixer missing localized msgid {msgid}"
        );
    }
    assert!(
        !mixer.contains("\"回调实时优先级：等待首帧自检\".to_owned()"),
        "rt priority pending must not be bare Chinese"
    );
    let engine = read("../yeban-engine/src/device.rs");
    assert!(
        !engine.contains("\"音频回调"),
        "engine must not format user-facing Chinese callback line"
    );
    let library = read("src/sound_library.rs");
    assert!(
        library.contains("tr!(\"大小未知\")"),
        "pack size unknown via tr"
    );
    assert!(
        library.contains("trf!(\"解压后约 {}\","),
        "unpacked size via trf"
    );
    let builtin = read("src/builtin_sounds.rs");
    assert!(
        builtin.contains("trf!(\"{} · {} 个文件\","),
        "file count via trf"
    );
    assert!(
        builtin.contains("tr!(\"需手动下载\")"),
        "manual download via tr"
    );
}

#[test]
fn new_msgids_in_all_eight_tables() {
    for lang in [
        "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ] {
        let po = read(&format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        for msgid in NEW_MSGIDS {
            let needle = format!("msgid \"{msgid}\"\nmsgstr \"");
            let at = po
                .find(&needle)
                .unwrap_or_else(|| panic!("{lang} missing msgid {msgid}"));
            let rest = &po[at + needle.len()..];
            let end = rest.find('"').expect("msgstr end");
            let msgstr = &rest[..end];
            assert!(!msgstr.is_empty(), "{lang} empty msgstr for {msgid}");
            if lang == "de-DE" || lang == "ru-RU" {
                assert!(
                    !has_han(msgstr),
                    "{lang} msgstr for {msgid} still Chinese: {msgstr}"
                );
            }
        }
    }
}
