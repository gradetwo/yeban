//! T-FIX-2020693 / ISS-MYACM2TE-CFBB18：
//! GUI WAV 导出写盘中被强杀后，同目录遗留 `.yeban.tmp-<pid>-<nanos>-<seq>`；
//! 下一次导出同一目标时必须清理无主孤儿并披露，同时不得误删对照文件，
//! 也不得让旧孤儿与新导出产物继续无提示共存。

use std::fs;
use std::path::{Path, PathBuf};

use yeban_app::export_wav::{
    ExportContainer, WavExportExecution, WavExportOptions,
    export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm,
};
use yeban_model::samples::demo_project;
use yeban_render::wav::WavWriteTarget;

const FRAMES: u64 = 960;
const ISSUE_TEMP_NAME: &str = "export.wav.yeban.tmp-4294967295-1798647924998572500-1";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270101-2020693-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn export_gui_path(
    target: &Path,
    overwrite: bool,
) -> Result<WavExportExecution, yeban_app::export_wav::WavExportError> {
    let project = demo_project();
    let options = WavExportOptions {
        container: ExportContainer::Wav,
        frames: FRAMES,
        sample_rate: project.sample_rate().hz(),
        ..WavExportOptions::default()
    };
    let write_target = if overwrite {
        WavWriteTarget::Replace(target)
    } else {
        WavWriteTarget::CreateNew(target)
    };
    export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm(
        &project,
        write_target,
        options,
        None,
        &[] as &[(yeban_model::AssetHash, Vec<u8>)],
        None,
        0,
        false,
        None,
        None,
        None,
    )
}

#[test]
fn next_export_removes_dead_owner_wav_tmp_and_discloses_without_touching_controls() {
    let dir = scratch("new-export");
    let out = dir.join("out");
    fs::create_dir_all(&out).expect("mkdir out");
    let target = out.join("export.wav");
    let stale = out.join(ISSUE_TEMP_NAME);
    fs::write(&stale, vec![0xA5; 64 * 1024]).expect("write orphan temp");
    let controls = [
        out.join("notes.txt"),
        out.join("export.wav.yeban.tmp-not-a-temp"),
        out.join("other.wav.yeban.tmp-4294967295-1-1"),
    ];
    for path in &controls {
        fs::write(path, b"keep me").expect("write control");
    }

    let execution = export_gui_path(&target, false).expect("下次同路径导出必须成功");
    assert_eq!(execution.orphan_temp_sweep.removed.len(), 1);
    assert_eq!(execution.orphan_temp_sweep.removed[0].path, stale);
    assert_eq!(execution.orphan_temp_sweep.removed[0].bytes, 64 * 1024);
    assert_eq!(execution.orphan_temp_sweep.removed_bytes(), 64 * 1024);
    assert!(execution.orphan_temp_sweep.kept_live.is_empty());
    assert!(execution.orphan_temp_sweep.failed.is_empty());
    let warning = execution
        .orphan_temp_sweep
        .warning_line()
        .expect("清理必须形成可见披露");
    assert!(warning.contains("orphan export temp removed"), "{warning}");
    assert!(warning.contains(ISSUE_TEMP_NAME), "{warning}");

    assert!(!stale.exists(), "无主 .yeban.tmp 必须已清理");
    assert!(target.exists(), "新导出产物必须存在");
    assert_eq!(execution.report.frames, FRAMES);
    assert!(execution.report.bytes > 0);
    for path in &controls {
        assert!(path.exists(), "对照文件不得被删: {}", path.display());
    }
    // 新导出自己不得留下临时文件：目录只剩目标与三份对照。
    let mut entries: Vec<String> = fs::read_dir(&out)
        .expect("read out")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    let mut expected = vec![
        "export.wav".to_owned(),
        "export.wav.yeban.tmp-not-a-temp".to_owned(),
        "notes.txt".to_owned(),
        "other.wav.yeban.tmp-4294967295-1-1".to_owned(),
    ];
    expected.sort();
    assert_eq!(entries, expected, "目录不得残留已清理孤儿或新导出临时文件");
}

#[test]
fn overwrite_export_also_cleans_orphan_and_replaces_target() {
    let dir = scratch("overwrite");
    let target = dir.join("export.wav");
    let stale = dir.join("export.wav.yeban.tmp-4294967295-123456-2");
    fs::write(&target, b"old target bytes").expect("write old target");
    fs::write(&stale, vec![0x5A; 4096]).expect("write stale temp");

    let execution = export_gui_path(&target, true).expect("覆盖导出成功");
    assert!(execution.report.overwritten);
    assert_eq!(execution.orphan_temp_sweep.removed.len(), 1);
    assert_eq!(execution.orphan_temp_sweep.removed_bytes(), 4096);
    assert!(!stale.exists(), "覆盖导出也必须清理旧孤儿");
    assert!(fs::metadata(&target).expect("target").len() > b"old target bytes".len() as u64);
}

#[test]
fn create_new_conflict_does_not_touch_target_or_claim_false_success() {
    let dir = scratch("conflict");
    let target = dir.join("export.wav");
    let stale = dir.join(ISSUE_TEMP_NAME);
    fs::write(&target, b"existing").expect("write target");
    fs::write(&stale, b"orphan").expect("write stale");

    let result = export_gui_path(&target, false);
    assert!(result.is_err(), "CreateNew 撞目标必须拒绝，不得假成功");
    assert_eq!(
        fs::read(&target).expect("target still readable"),
        b"existing"
    );
    assert!(
        stale.exists(),
        "拒绝前不修改目录，孤儿留给下一次真正启动的导出清理"
    );
}
