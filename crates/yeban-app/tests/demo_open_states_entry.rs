//! T-FIX-952 判据：文件型 demo 的打开必须复用启动器的后台加载，⛔ 不在
//! UI 线程同步读整包；失败 / 取消仍走同一条可见回执。
//!
//! 这是接线源码守卫；后台读盘 / 进度 / 取消本身的动态判据见
//! `startup_chooser_background_load.rs`（同一条 `begin_startup_open`）。

const HOST: &str = include_str!("../src/host.rs");

fn block_after<'a>(source: &'a str, anchor: &str, chars: usize) -> &'a str {
    let pos = source
        .find(anchor)
        .unwrap_or_else(|| panic!("host.rs 缺锚 `{anchor}`"));
    let start = pos + anchor.len();
    let end = source[start..]
        .char_indices()
        .nth(chars)
        .map_or(source.len(), |(offset, _)| start + offset);
    &source[start..end]
}

#[test]
fn demo_file_arm_is_background_not_sync() {
    let arm = block_after(
        HOST,
        "crate::startup_chooser::DemoSource::File(path) => {",
        700,
    );
    assert!(
        arm.contains("begin_startup_open("),
        "文件型 demo 必须走启动器后台加载"
    );
    assert!(
        arm.contains("StartupOpenVia::Demo"),
        "文件型 demo 必须使用 Demo 去向"
    );
    assert!(
        !arm.contains("load_file_demo_archive"),
        "文件型 demo 不得在 UI 线程同步 load_file_demo_archive"
    );
}

#[test]
fn demo_result_opens_untitled_without_recent_write() {
    let arm = block_after(HOST, "StartupOpenVia::Demo => {", 600);
    assert!(
        arm.contains("untitled.open_archive_runtime"),
        "demo 必须换入未命名副本"
    );
    assert!(
        arm.contains("record_creation_time"),
        "demo 打开必须写本次创建时刻"
    );
    assert!(
        !arm.contains("record_recent_project"),
        "demo 路径不是工程落点，不得写最近清单"
    );
    assert!(
        HOST.contains("Self::Demo => \"load-demo\""),
        "demo 失败回执必须写 load-demo"
    );
}

#[test]
fn demo_background_uses_the_shared_cancel_and_progress() {
    // `begin_startup_open` 先写加载条再 spawn；Demo 复用它 ⇒ 点击后立即有
    // 可见在途态，取消按钮也走同一条 `cancel-startup-open`。
    let begin = block_after(HOST, "fn begin_startup_open(", 1800);
    let loading = begin
        .find("ui.set_startup_open_loading(true);")
        .expect("后台打开必须先写可见在途态");
    let spawn = begin.find("std::thread::spawn").expect("必须有工作线程");
    assert!(loading < spawn, "在途态必须写在 spawn 之前");
    assert!(
        begin.contains("invoke_startup_open_progress_requested"),
        "工作线程必须请求 UI 排空进度"
    );
}
