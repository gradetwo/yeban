//! T-FIX-2006155 单元级缺省：默认导出文件名派生、位深 token、缺省目标。
//!
//! 不走活窗口：直接断言 `host` 的三个公开 helper（`default_export_wav_file_name` /
//! `wav_bit_depth_token` / `export_wav_default_target`）。

use std::path::Path;

use yeban_app::host::{
    default_export_wav_file_name, export_wav_default_target, wav_bit_depth_token,
};

#[test]
fn default_filename_comes_from_the_project_title() {
    assert_eq!(
        default_export_wav_file_name("My Song"),
        "My Song.wav",
        "普通标题直接加 .wav"
    );
    assert_eq!(
        default_export_wav_file_name("夜半 Yeban"),
        "夜半 Yeban.wav",
        "中文标题同样派生"
    );
}

#[test]
fn default_filename_sanitizes_windows_illegal_characters() {
    assert_eq!(
        default_export_wav_file_name("My: Song? / Demo"),
        "My- Song- - Demo.wav",
        "Windows 非法字符逐个换成 -"
    );
    assert_eq!(
        default_export_wav_file_name("a<b>c|d\"e*f\\g"),
        "a-b-c-d-e-f-g.wav",
        "其余非法字符同样清洗"
    );
    assert_eq!(
        default_export_wav_file_name("trailing. "),
        "trailing.wav",
        "尾部点与空格剥掉（Windows 会静默忽略它们）"
    );
}

#[test]
fn default_filename_falls_back_when_the_title_is_unusable() {
    for title in ["", "   ", "..."] {
        assert_eq!(
            default_export_wav_file_name(title),
            "ui-export.wav",
            "标题 {title:?} 清洗后为空 ⇒ 回落通用缺省"
        );
    }
    // 全是非法字符时它们变成 `-`（合法），不是回落。
    assert_eq!(default_export_wav_file_name("///"), "---.wav");
    assert_eq!(default_export_wav_file_name(" :*? "), "---.wav");
}

#[test]
fn default_filename_is_capped() {
    let long = "a".repeat(200);
    let name = default_export_wav_file_name(&long);
    assert_eq!(
        name,
        format!("{}.wav", "a".repeat(100)),
        "过长标题截到 100 字符"
    );
}

#[test]
fn bit_depth_token_matches_the_project_bit_depth() {
    use yeban_model::project::BitDepth;
    assert_eq!(wav_bit_depth_token(BitDepth::Int16), "16");
    assert_eq!(wav_bit_depth_token(BitDepth::Int24), "24");
    assert_eq!(wav_bit_depth_token(BitDepth::Float32), "32f");
}

#[test]
fn default_target_only_derives_from_the_generic_name() {
    // 通用缺省名 ⇒ 派生；目录一位不动。
    assert_eq!(
        export_wav_default_target(
            Path::new("/home/studio/Yeban/ui-export.wav"),
            Some("My Song")
        ),
        Path::new("/home/studio/Yeban/My Song.wav"),
    );
    // 显式目标名 ⇒ 一位不动（派生只改"缺省"，不抢"已选"）。
    assert_eq!(
        export_wav_default_target(Path::new("/home/studio/cycle.wav"), Some("My Song")),
        Path::new("/home/studio/cycle.wav"),
    );
    // 无工程名 ⇒ 原样。
    assert_eq!(
        export_wav_default_target(Path::new("/home/studio/Yeban/ui-export.wav"), None),
        Path::new("/home/studio/Yeban/ui-export.wav"),
    );
    // 标题不可用 ⇒ 原样。
    assert_eq!(
        export_wav_default_target(Path::new("/home/studio/Yeban/ui-export.wav"), Some("...")),
        Path::new("/home/studio/Yeban/ui-export.wav"),
    );
}
