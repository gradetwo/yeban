//! 文件型 demo 打开判据：打开必须经音源预检（T-FIX-2005006 自动补齐
//! 缺失音源），走未命名副本，不写最近清单。
//!
//! 后台加载（进度可见、可取消）与预检合并：条目臂只启动后台打开，
//! 排空侧对已加载归档跑预检再换入。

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
fn demo_file_arm_goes_through_sound_precheck() {
    let arm = block_after(HOST, "演示清单只有文件型条目", 2000);
    assert!(
        arm.contains("begin_startup_open(") && arm.contains("StartupOpenVia::Demo"),
        "文件型 demo 必须经后台打开进入排空"
    );
    let drain = block_after(HOST, "StartupOpenVia::Demo => {", 800);
    assert!(
        drain.contains("open_demo_with_sound_precheck("),
        "排空侧必须经音源预检打开 demo"
    );
    assert!(
        drain.contains("record_creation_time"),
        "demo 打开必须写本次创建时刻"
    );
}

#[test]
fn demo_result_opens_untitled_without_recent_write() {
    let arm = block_after(HOST, "演示清单只有文件型条目", 2000);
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
