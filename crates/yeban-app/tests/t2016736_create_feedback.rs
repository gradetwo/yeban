//! T-FIX-2016736 F2/F3/F4 回归判据：三个提交入口必须先同步置中间反馈再提交，
//! 顺序写死在源码里（与 `perf_hot_path_no_full_clone.rs` 同款源文本级判据）。
//!
//! 背景：提交后的全量重投影（`refresh_undo_window(..., true)`）在实测机上可达
//! 数百毫秒，而三处首反馈此前都在提交+重投影完成后才置位（F2 状态行 506ms、
//! F3 toast 343ms、F4 Mute 首击 700ms 内无变化）。中间态只报“正在”，不谎报成功。

use std::path::Path;

fn read_crate_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

/// 在 `src` 里取从 `fn_start` 开始、长度至多 `len` 的函数体片段。
fn fn_body<'a>(src: &'a str, fn_start: &str, len: usize) -> &'a str {
    let start = src
        .find(fn_start)
        .unwrap_or_else(|| panic!("{fn_start} must exist"));
    let mut end = src.len().min(start + len);
    while !src.is_char_boundary(end) {
        end -= 1;
    }
    &src[start..end]
}

#[test]
fn route_connect_sets_interim_status_before_commit() {
    let src = read_crate_file("src/host/devices_transport.rs");
    let body = fn_body(&src, "on_route_connect,", 3200);
    let interim = body
        .find("set_routing_status(&ui, \"正在添加连接…\")")
        .expect("发送创建必须先同步置中间态");
    let commit = body
        .find("port.commit_ops(now_ms(), \"connect routing\", ops)")
        .expect("提交调用必须存在");
    assert!(
        interim < commit,
        "中间态必须在提交之前置位，否则首反馈仍要等全量重投影"
    );
    let done = body
        .find("set_routing_status(&ui, \"已添加连接\")")
        .expect("提交成功后必须如实置“已添加连接”");
    assert!(commit < done, "成功文案必须在提交之后置位，不得提前谎报");
}

#[test]
fn create_track_sets_interim_toast_before_commit() {
    let src = read_crate_file("src/host/devices_transport.rs");
    let body = fn_body(&src, "pub(super) fn create_track(", 3600);
    let interim = body
        .find("toast_track(ui, \"正在新建轨道…\")")
        .expect("建轨必须先同步置中间 toast");
    let commit = body
        .find("port.commit_ops(now_ms(), \"create track\", ops)")
        .expect("提交调用必须存在");
    assert!(
        interim < commit,
        "中间 toast 必须在提交之前置位，否则首次可见变化仍要等全量重投影"
    );
}

#[test]
fn mixer_switch_previews_before_commit_and_restores_on_failure() {
    let src = read_crate_file("src/host/tracks_mixer.rs");
    let body = fn_body(&src, "pub(super) fn wire_mixer_switch(", 4200);
    let preview = body
        .find("preview_mixer_switch(&ui, index, which, !switch_value(&state, which))")
        .expect("M/S 必须先乐观翻转开关行再提交");
    let commit = body
        .find("port.commit_ops(now_ms(), message, vec![op])")
        .expect("提交调用必须存在");
    assert!(
        preview < commit,
        "乐观翻转必须在提交之前，首击的视觉反馈才不依赖全量重投影"
    );
    let restore = body
        .find("preview_mixer_switch(&ui, index, which, switch_value(&state, which))")
        .expect("提交失败时必须按模型读数还原开关行");
    assert!(commit < restore, "失败还原必须在提交之后、拒绝提示之前");
}
