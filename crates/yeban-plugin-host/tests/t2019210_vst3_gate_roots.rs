//! T-FIX-2019210 回归：`.vst3` 的装载准入只认 VST3 根（平台默认根＋`YEBAN_VST3_PATHS`），
//! 不得被 `YEBAN_CLAP_PATHS` 或 CLAP 标准目录顺带放行；`.clap` 仍然不查根。
//!
//! 红对照：父提交上 `validate_plugin_path` 用 `all_search_paths(&[])`，第一条断言会通过
//! （CLAP 根下的 `.vst3` 被当成合法），`clap_root_vst3_is_rejected` 因此失败。

use std::path::{Path, PathBuf};
use yeban_plugin_host::host::Host;

struct TempTree(PathBuf);

impl TempTree {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("yeban-t2019210-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }
    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_bundle(dir: &Path, name: &str) -> String {
    let bundle = dir.join(name);
    std::fs::create_dir_all(&bundle).expect("bundle dir");
    bundle.to_string_lossy().into_owned()
}

#[test]
fn vst3_gate_uses_vst3_roots_only() {
    let tree = TempTree::new("gate");
    let clap_root = tree.path().join("clap-root");
    let vst3_root = tree.path().join("vst3-root");
    let home = tree.path().join("home");
    for dir in [&clap_root, &vst3_root, &home] {
        std::fs::create_dir_all(dir).expect("root dir");
    }
    let clap_vst3 = make_bundle(&clap_root, "PackClap.vst3");
    let vst3_vst3 = make_bundle(&vst3_root, "PackVst3.vst3");
    let clap_file = clap_root.join("Pack.clap");
    std::fs::write(&clap_file, b"\0").expect("clap file");

    // SAFETY: 本文件只有一个测试，且进程内没有别的线程读这些变量。
    unsafe {
        std::env::set_var("YEBAN_CLAP_PATHS", &clap_root);
        std::env::set_var("YEBAN_VST3_PATHS", &vst3_root);
        std::env::set_var("HOME", &home);
        std::env::set_var("COMMONPROGRAMFILES", &home);
    }

    // 1) CLAP 根下的 `.vst3` 必须被拒（父提交会误放行）。
    assert!(
        Host::validate_plugin_path(&clap_vst3).is_err(),
        "CLAP 根下的 .vst3 不得通过装载准入"
    );
    // 2) VST3 根下的 `.vst3` 通过。
    assert!(
        Host::validate_plugin_path(&vst3_vst3).is_ok(),
        "VST3 根下的 .vst3 必须通过"
    );
    // 3) `.clap` 按 CLAP 根校验：CLAP 根下通过，根外 `.clap` 必须被拒。
    assert!(
        Host::validate_plugin_path(&clap_file.to_string_lossy()).is_ok(),
        "CLAP 根下的 .clap 必须通过"
    );
    let outside_clap = tree.path().join("outside").join("Out.clap");
    std::fs::create_dir_all(outside_clap.parent().unwrap()).expect("outside dir");
    std::fs::write(&outside_clap, b"\0").expect("outside clap");
    let clap_err = Host::validate_plugin_path(&outside_clap.to_string_lossy())
        .expect_err("根外 .clap 必须被拒");
    assert!(
        clap_err.to_string().contains("YEBAN_CLAP_PATHS"),
        "根外 .clap 拒绝文案须指向 YEBAN_CLAP_PATHS: {clap_err}"
    );
    // 4) 拒绝文案与实际根集合一致：只提 YEBAN_VST3_PATHS，不提 CLAP。
    let err = Host::validate_plugin_path(&make_bundle(&tree.path().join("outside"), "Out.vst3"))
        .expect_err("根外 .vst3 必须被拒");
    let text = err.to_string();
    assert!(
        text.contains("YEBAN_VST3_PATHS"),
        "文案须指向 VST3 根: {text}"
    );
    assert!(
        !text.contains("YEBAN_CLAP_PATHS"),
        "文案不得提 CLAP 根: {text}"
    );
}
