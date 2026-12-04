//! CLAP 集成测试：扫描 → 装载 → process 出声 → 坏插件可见错误。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use yeban_plugin_host::{Host, MidiEvent, MidiEventKind, PluginKind};

static N: AtomicUsize = AtomicUsize::new(0);
fn dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "yeban-clap-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&d).expect("临时目录");
    d
}
fn compile(root: &Path, source: &str, name: &str) -> PathBuf {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(source);
    let out = root.join(format!("{name}.clap"));
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let output = Command::new(rustc)
        .args([
            "--crate-type",
            "cdylib",
            "--edition",
            "2021",
            "-o",
            out.to_str().unwrap(),
            src.to_str().unwrap(),
        ])
        .output()
        .expect("rustc");
    assert!(
        output.status.success(),
        "夹具编译失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    out
}
fn note(on: bool) -> MidiEvent {
    MidiEvent {
        sample_offset: 0,
        kind: if on {
            MidiEventKind::NoteOn {
                channel: 0,
                pitch: 60,
                velocity: 1.0,
                note_id: 1,
            }
        } else {
            MidiEventKind::NoteOff {
                channel: 0,
                pitch: 60,
                velocity: 0.0,
                note_id: 1,
            }
        },
    }
}

#[test]
fn scan_lists_and_classifies() {
    let d = dir();
    compile(&d, "fixture_clap_plugin.rs", "fixture");
    let rows = Host::scan_clap(std::slice::from_ref(&d));
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert!(row.error.is_none(), "{row:?}");
    assert_eq!(row.vendor, "Yeban Tests");
    assert_eq!(row.classes.len(), 2);
    assert!(row.classes.iter().any(|c| c.kind == PluginKind::Instrument));
    assert!(row.classes.iter().any(|c| c.kind == PluginKind::Effect));
    assert!(row.usable());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn instrument_loads_and_processes() {
    let d = dir();
    let module = compile(&d, "fixture_clap_plugin.rs", "fixture");
    let mut inst = Host::load(module.to_str().unwrap(), None).expect("装载 CLAP 乐器");
    assert_eq!(inst.name(), "Fixture CLAP Synth");
    inst.activate(48_000.0, 256).expect("激活");
    let mut l = vec![0.0_f32; 64];
    let mut r = vec![0.0_f32; 64];
    inst.process(&[note(true)], 64, &mut l, &mut r)
        .expect("process");
    let peak = l.iter().fold(0.0_f32, |a, s| a.max(s.abs()));
    assert!(peak > 0.05, "note on 应出声: {peak}");
    assert!(r.iter().any(|s| s.abs() > 0.05), "右声道应出声");
    let mut sl = vec![1.0_f32; 64];
    let mut sr = vec![1.0_f32; 64];
    inst.process(&[note(false)], 64, &mut sl, &mut sr)
        .expect("note off");
    assert!(sl.iter().all(|s| *s == 0.0), "note off 后静音");
    inst.deactivate();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn effect_loads_and_processes() {
    let d = dir();
    let module = compile(&d, "fixture_clap_plugin.rs", "fixture");
    let mut fx = Host::load_effect(module.to_str().unwrap(), None).expect("装载 CLAP 效果器");
    fx.activate(48_000.0, 256).expect("激活");
    let input = vec![0.5_f32; 32];
    let mut l = vec![0.0_f32; 32];
    let mut r = vec![0.0_f32; 32];
    fx.process_audio(&[], &input, &input, &mut l, &mut r)
        .expect("process_audio");
    assert!((l[0] - 1.0).abs() < 1e-6, "夹具 ×2: {}", l[0]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn bad_plugin_is_loudly_reported() {
    let d = dir();
    compile(&d, "fixture_clap_bad.rs", "bad");
    let rows = Host::scan_clap(std::slice::from_ref(&d));
    assert_eq!(rows.len(), 1, "{rows:?}");
    let error = rows[0].error.as_deref().unwrap_or_default();
    assert!(
        error.contains("CLAP") && error.contains("版本不兼容"),
        "{error}"
    );
    assert!(!rows[0].usable());
    let path = d.join("bad.clap");
    let message = Host::load(path.to_str().unwrap(), None)
        .err()
        .expect("坏 CLAP 必须装载失败")
        .to_string();
    assert!(message.contains("CLAP"), "{message}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn skips_blacklisted() {
    let d = dir();
    let module = compile(&d, "fixture_clap_plugin.rs", "fixture");
    let path = module.to_string_lossy().into_owned();
    assert!(
        Host::scan_clap_skipping(std::slice::from_ref(&d), std::slice::from_ref(&path)).is_empty()
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// ⭐ T-FIX-2005304：GUI 实时链路的**原地入口**（`process_audio_in_place`）。
///
/// 判据不是"函数存在"，而是"同一对缓冲进、同一对缓冲出，且插件真的改了样本"：
/// 夹具效果器 ×2 ⇒ `0.5` 变 `1.0`。这条路径没有事件表、没有输入片拷贝。
#[test]
fn gui_realtime_in_place_path_executes_the_plugin() {
    use yeban_plugin_host::PluginInstance;
    use yeban_plugin_host::clap::{ClapInstance, ClapModule};
    let d = dir();
    let path = compile(&d, "fixture_clap_plugin.rs", "fixture");
    let module = ClapModule::load(path.to_str().unwrap()).expect("装载 CLAP 模块");
    let mut fx = ClapInstance::open(&module, Some("Fixture CLAP Gain"), PluginKind::Effect)
        .expect("装载 CLAP 效果器");
    fx.activate(48_000.0, 128).expect("激活");
    let mut left = vec![0.5_f32; 128];
    let mut right = vec![0.5_f32; 128];
    fx.process_audio_in_place(&mut left, &mut right)
        .expect("实时原地处理");
    assert!(
        (left[0] - 1.0).abs() < 1e-6,
        "实时路径必须真的执行插件: {}",
        left[0]
    );
    assert!(
        (right[127] - 1.0).abs() < 1e-6,
        "右声道必须同样执行: {}",
        right[127]
    );
    fx.deactivate();
    let _ = std::fs::remove_dir_all(&d);
}
