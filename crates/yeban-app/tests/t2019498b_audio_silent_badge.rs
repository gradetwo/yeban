// @ui-declaration-guard: T-FIX-2019498 D-03 — 静音标识读点与文案的静态源码守卫。
//! 守卫「播放静音」在主窗**看得见**（T-FIX-2019498 D-03）。
//!
//! `audio-output-silent` 是 Rust 侧一直在写的属性（`host/tracks_mixer.rs`、
//! `host/project_io.rs`、`main.rs` 都设过）。界面此前只声明不读，等于一条死属性：
//! 启动提示 4 秒后自清，用户再看主窗就分不清"没声"是因为静音、独奏还是设备没了。
//! 这两条判据钉住读点与文案落地，防止以后再退回只写不读。

use std::path::PathBuf;

const CATALOGS: [&str; 8] = [
    "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
];

fn app_slint() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint");
    std::fs::read_to_string(&path).expect("读取 ui/app.slint")
}

#[test]
fn the_silence_badge_reads_the_property_rust_keeps_writing() {
    let ui = app_slint();
    assert!(
        ui.contains("if root.audio-output-silent"),
        "主窗必须有一条读 audio-output-silent 的绑定，否则该属性只写不读"
    );
    assert!(
        ui.contains("accessible-id: \"audio-output-silent-badge\""),
        "常驻标识要有稳定的无障碍 id，便于判据与用户侧工具定位"
    );
    assert!(
        ui.contains("@tr(\"播放静音 · 无可用音频输出设备\")"),
        "标识文案要走 @tr，不得硬编码"
    );
}

#[test]
fn the_badge_copy_is_registered_in_all_eight_catalogs() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for lang in CATALOGS {
        let path = manifest.join(format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        let po = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("读取 {path:?}"));
        assert!(
            po.contains("msgid \"播放静音 · 无可用音频输出设备\""),
            "{lang} 缺常驻标识的短文案 msgid"
        );
        assert!(
            po.contains("msgid \"没有可用的音频输出设备 · 播放将静音；请插上音频设备或到「设置 → 音频」检查输出设备；编辑、渲染与导出不受影响\""),
            "{lang} 缺常驻标识的无障碍长文案 msgid（T-FIX-2019638 含行动指引）"
        );
    }
}
