//! T-FIX-2019207 回归判据：播放中乐器切换的首反馈必须与点按同帧，不得等
//! 工作线程解析完 .sfz、再排进播放期繁忙的事件循环（实测中位数 53.9 ms > 50 ms）。
//!
//! 判据形态同 `t2016736_create_feedback.rs`：源码文本级顺序断言（红→绿可复现）。
//! 红对照：在去掉 `Switching` 的父提交上跑本文件，`switch_sets_interim_status_before_worker`
//! 会以「首反馈必须先于工作线程置位」失败；修复后通过。

use std::path::Path;

fn read_crate_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

fn fn_body<'a>(src: &'a str, fn_start: &str, len: usize) -> &'a str {
    let start = src
        .find(fn_start)
        .unwrap_or_else(|| panic!("{fn_start} must exist"));
    // 源码里有中日韩文本，截断点必须落回字符边界，否则切片会 panic。
    let mut end = src.len().min(start + len);
    while end > start && !src.is_char_boundary(end) {
        end -= 1;
    }
    &src[start..end]
}

#[test]
fn switch_sets_interim_status_before_worker() {
    let src = read_crate_file("src/host/exports_library.rs");
    let body = fn_body(&src, "ui.on_sound_library_use_pack(", 8000);
    let interim = body
        .find("SoundLibraryUsePackStatus::Switching")
        .expect("切换音色必须先同步置中间态，否则首反馈仍要等解析与事件循环");
    let worker = body
        .find("std::thread::spawn(")
        .expect("切换音色必须仍走工作线程解析 .sfz");
    assert!(
        interim < worker,
        "中间态必须在起工作线程之前置位，否则播放期首反馈会超 50 ms"
    );
}

#[test]
fn switching_status_is_not_an_error_and_never_claims_success() {
    let src = read_crate_file("src/host/exports_library.rs");
    let body = fn_body(&src, "ui.on_sound_library_use_pack(", 8000);
    let interim = body
        .find("SoundLibraryUsePackStatus::Switching")
        .expect("中间态必须存在");
    let cleared = body[interim..]
        .find("set_sound_library_status_is_error(false)")
        .expect("中间态不能顶着上一条错误标记");
    let worker = body.find("std::thread::spawn(").expect("工作线程必须存在");
    assert!(
        interim + cleared < worker,
        "清错误标记也要在起线程前，否则首帧仍显示上一条红字"
    );
    // 中间态只报“正在”，不得抢先用 Applied 文案谎报成功。
    let applied_after = body[interim..]
        .find("SoundLibraryUsePackStatus::Applied")
        .expect("成功文案必须仍然存在");
    assert!(
        interim + applied_after > worker,
        "成功文案只能在提交之后由工作线程回执置位，不得提前"
    );
}

#[test]
fn switching_text_covers_nine_languages() {
    let src = read_crate_file("src/host/exports_library.rs");
    let arm = fn_body(&src, "Self::Switching { pack_name } => crate::l9!", 2400);
    for marker in [
        "正在把",
        "Switching",
        "Remplacement",
        "Cambiando",
        "Trocando",
        "切り替え",
        "바꾸는 중",
        "Переключаю",
        "umgestellt",
    ] {
        assert!(
            arm.contains(marker),
            "中间态缺 {marker} 语种文案：九语必须同构"
        );
    }
}
