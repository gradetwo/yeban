//! T-FIX-1943：macOS 真机用 GPL-3.0 Dexed 1.1.1 验证 VST3 编辑器一期桥接。
//!
//! 默认 `#[ignore]`（依赖本机外部 bundle）。跑法：
//! `DEXED_VST3_PATH=/tmp/T-FIX-1892/Dexed.vst3 cargo run -p yeban-plugin-host --bin yeban-editor-smoke`
//!
//! 判据：真实 `createView` → `attached(NSView)` → 子树非空 → getSize 有效 →
//! 关闭 → 重复三次稳定；参数 set/read 不回归。

#[cfg(target_os = "macos")]
use std::path::PathBuf;

// T-FIX-1943: 主线程真机冒烟，验证编辑器打开/关闭/参数不回归。

#[cfg(target_os = "macos")]
use yeban_plugin_host::{PluginInstance, PluginKind, Vst3Instance, Vst3Module};

#[cfg(target_os = "macos")]
fn dexed_path() -> String {
    std::env::var("DEXED_VST3_PATH").unwrap_or_else(|_| "/tmp/T-FIX-1892/Dexed.vst3".to_owned())
}

#[cfg(target_os = "macos")]
fn main() {
    let path = dexed_path();
    let dir = PathBuf::from(&path)
        .parent()
        .expect("路径须有父目录")
        .to_path_buf();
    let _ = dir;
    let binary = PathBuf::from(&path)
        .join("Contents/MacOS/Dexed")
        .to_string_lossy()
        .into_owned();
    let module = Vst3Module::load(&binary).expect("Dexed 模块应能加载");
    let classes = module.classes().expect("工厂类表应可读");
    let class = classes
        .iter()
        .find(|c| c.kind == PluginKind::Instrument)
        .unwrap_or_else(|| panic!("Dexed 没有乐器类: {classes:?}"));
    let mut instance =
        Vst3Instance::open(&module, &class.id, &class.name).expect("打开 Dexed 实例");

    let params = instance.parameters().expect("参数枚举");
    assert!(!params.is_empty(), "Dexed 必须有参数");
    let target = params[0].id;
    instance
        .set_parameter(target, 0.75)
        .expect("停用态 set_parameter");
    let read = instance.parameter_value(target).expect("参数可读回");
    assert!((read - 0.75).abs() < 1e-6, "参数读回不一致: {read}");

    for round in 1..=3 {
        let editor = instance
            .open_editor()
            .unwrap_or_else(|error| panic!("第 {round} 轮打开编辑器失败: {error}"));
        let subviews = editor.parent_view().subviews();
        assert!(
            !subviews.is_empty(),
            "第 {round} 轮插件 UI 子树必须非空（编辑器可见）"
        );
        let rect = editor.size().expect("getSize 必须成功");
        assert!(
            rect.right > rect.left && rect.bottom > rect.top,
            "第 {round} 轮编辑器尺寸非法: {rect:?}"
        );
        eprintln!("ROUND {round}: subviews={} rect={rect:?}", subviews.len());
        drop(editor);
    }

    let read_after = instance.parameter_value(target).expect("关闭后参数仍可读");
    assert!(
        (read_after - 0.75).abs() < 1e-6,
        "反复开关编辑器后参数不应漂移: {read_after}"
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!(
        "yeban-editor-smoke: VST3 GUI editor is macOS-only in phase 1; not implemented on this platform"
    );
    std::process::exit(2);
}
