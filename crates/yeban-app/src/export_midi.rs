//! `--export-midi` 的**消费侧**：映射与编码已下移到 `yeban-midi`（与 MCP 工具**共用同一实现**）。

#![allow(unused_imports)] // 宽集合：缺失由编译器点名，多余由本行放行（账本第 339-341 轮）
use crate::save::{SaveError, write_file_atomically};
pub use yeban_midi::export::{ControlChangeSkipReason, MidiExportReport, export_from_project};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use yeban_midi::midi::{
    DEFAULT_PPQ, MidiError, MidiExport, MidiExportTrack, MidiFormat, MidiTempo,
};
use yeban_model::music::MidiNote;
use yeban_model::project::{ClipContent, ClipPlacement, YebanProjectV1};
use yeban_model::{EntityId, PPQ};

/// 导出失败的原因。
#[derive(Debug)]
pub enum MidiExportError {
    /// 映射/编码失败（领域侧，来自共享 crate）。
    Export(yeban_midi::export::MidiExportError),
    /// 编码器拒绝。
    Encode(MidiError),
    /// T-FIX-2002193：目标已存在，而调用方用的是**拒绝覆盖**策略。
    ///
    /// 与 `save_new_archive_file` 的 [`crate::save::SaveError::TargetExists`]、
    /// `--export-stems` 的"目标已存在整批拒绝"同一条纪律：⛔ 不静默替换、
    /// ⛔ 不备份改名、⛔ 不弹确认（批处理与 GUI 回执一致地响亮失败）。
    /// 要覆盖必须走显式的 `overwrite=true` 入口（`export_project_to_file_with_policy`）。
    TargetExists {
        /// 已存在的目标路径。
        path: PathBuf,
    },
    /// T-FIX-2002237（ISS-MX332B9V-8460F2）：输出路径已有扩展名，但不是 SMF 的 `.mid`/`.midi`。
    ///
    /// 有扩展名却既非 `mid` 也非 `midi`（大小写不敏感）⇒ 拒绝，`received` 是原扩展名文本。
    /// ⛔ 不自动改写非 mid 扩展名、⛔ 不把 SMF 字节写进 `.wav`/`.txt` 这类外部工具会误判的文件。
    /// 无扩展名的路径不进这里——它由 [`prepare_midi_output_path`] 补上默认 `.mid`。
    InvalidExtension {
        /// 用户给出的原始输出路径（原样回显，便于定位）。
        path: PathBuf,
        /// 原路径上的扩展名文本（不含前导点）。
        received: String,
    },
    /// 原子落盘失败（I/O）。
    Save(crate::save::SaveError),
}

impl MidiExportError {
    /// T-FIX-1147：与 MCP 冻结错误码同词汇的稳定码（⛔ 不是 Rust 变体名）。
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Export(_) | Self::Encode(_) => "INVALID_PARAMETER_RANGE",
            Self::TargetExists { .. } => "CONFLICT",
            // 与 MCP `guard_file_output_with_extensions` 同词汇：扩展名不符是参数范围错，不是 I/O。
            Self::InvalidExtension { .. } => "INVALID_PARAMETER_RANGE",
            Self::Save(error) => crate::export_failure_code::save_error_code(error),
        }
    }
}

impl core::fmt::Display for MidiExportError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Export(e) => write!(f, "{e}"),
            Self::Encode(e) => write!(f, "{e}"),
            Self::TargetExists { path } => write!(
                f,
                "目标文件已存在 `{}` ⇒ 拒绝静默覆盖（要覆盖请走显式 overwrite 入口）",
                path.display()
            ),
            Self::InvalidExtension { path, received } => write!(
                f,
                "MIDI 导出路径扩展名与产物不符：{}（实际 .{received}，期望 .mid 或 .midi，大小写不敏感）",
                path.display()
            ),
            Self::Save(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for MidiExportError {}

impl From<yeban_midi::export::MidiExportError> for MidiExportError {
    fn from(error: yeban_midi::export::MidiExportError) -> Self {
        Self::Export(error)
    }
}

/// MIDI 导出接受的扩展名（与 MCP `plan_export_midi` 的 `["mid", "midi"]` 同口径）。
/// 大小写不敏感——与 MCP guard 的 `eq_ignore_ascii_case` 一致。
const MIDI_EXPORT_EXTENSIONS: [&str; 2] = ["mid", "midi"];

/// 归一化 MIDI 导出路径（T-FIX-2002237 / ISS-MX332B9V-8460F2）。
///
/// - 无扩展名 ⇒ 补默认 `.mid`；
/// - 有扩展名且大小写不敏感命中 [`MIDI_EXPORT_EXTENSIONS`] ⇒ 原样保留；
/// - 其它扩展名 ⇒ [`MidiExportError::InvalidExtension`]。
///
/// ⚠ 与 MCP `yeban_export_midi` 的 `guard_file_output_with_extensions(&path, ..,
/// &["mid","midi"])` **同一组扩展名**：CLI / GUI / TUI 走本函数，MCP 走那把尺子，
/// 两侧口径一致。⛔ 本函数只处理扩展名，不碰父目录、工程/锁文件护栏。
fn prepare_midi_output_path(path: &Path) -> Result<PathBuf, MidiExportError> {
    match path.extension() {
        None => {
            let mut normalized = path.to_path_buf();
            normalized.set_extension("mid");
            Ok(normalized)
        }
        Some(ext) => {
            let ext = ext.to_string_lossy();
            if MIDI_EXPORT_EXTENSIONS
                .iter()
                .any(|expected| ext.eq_ignore_ascii_case(expected))
            {
                Ok(path.to_path_buf())
            } else {
                Err(MidiExportError::InvalidExtension {
                    path: path.to_path_buf(),
                    received: ext.into_owned(),
                })
            }
        }
    }
}

/// 把工程写成 `.mid` 文件（**覆盖策略由调用方显式指定**，T-FIX-2002193）。
///
/// `overwrite = false`：目标已存在 ⇒ 在任何字节写出之前返回
/// [`MidiExportError::TargetExists`]（与 `save_new_archive_file` / `--export-stems`
/// 同一条"不静默替换"纪律）。`overwrite = true`：原子替换已存在目标。
/// 两种策略下回执都如实报 `overwritten`（是否替换了已有文件）。
///
/// 编码与落盘只有这一份实现；`export_project_to_file` 是 `overwrite=true` 的薄封装，
/// 供需要无条件覆盖的既有调用点（耐久判据 / TUI / 内部测试）保持语义不变。
pub fn export_project_to_file_with_policy(
    project: &YebanProjectV1,
    path: impl AsRef<Path>,
    overwrite: bool,
) -> Result<MidiExportReport, MidiExportError> {
    // T-FIX-2002237：先用扩展名门归一化路径；非 mid 扩展名在这里就被拒，⛔ 一个字节都不写。
    let path = prepare_midi_output_path(path.as_ref())?;
    let path = path.as_path();
    // T-FIX-2002193：落盘前先看目标。拒绝策略下已存在 ⇒ 一个字节都不写。
    let existed = path.exists();
    if existed && !overwrite {
        return Err(MidiExportError::TargetExists {
            path: path.to_path_buf(),
        });
    }
    let export = export_from_project(project)?;
    let bytes = export.to_smf_bytes().map_err(MidiExportError::Encode)?;
    let saved = crate::save::write_file_atomically(&bytes, path).map_err(MidiExportError::Save)?;
    // T-FIX-505：通道复用必须与导出通道分配同源（同一份 export.tracks）。
    let (channels_reused, max_tracks_per_channel) =
        yeban_midi::export::channel_reuse_report(&export.tracks);
    // ⭐ T-FIX-2003159：CC 读数与跳过汇总与映射层同源（同一份 export / 同一组门函数）。
    let skips = yeban_midi::export::control_change_skips(project)?; // T-FIX-2002213：同轨多通道带 CC 的受影响轨数（零字节变化，只做披露）。
    let cc_channel_conflicts = yeban_midi::export::cc_channel_conflict_report(&export.tracks);
    Ok(MidiExportReport {
        path: saved.path,
        bytes: saved.bytes,
        temp_name: saved.temp_name,
        // T-FIX-691：`write_file_atomically` 的持久化警告必须进回执（此前只取了
        // path/bytes/temp_name，警告被静默丢弃，刷目录失败时导出照样报成功）。
        durability_warning: saved.durability.warning().map(str::to_owned),
        tracks: export.tracks.len(),
        notes: export.tracks.iter().map(|t| t.notes.len()).sum(),
        tempos: export.tempos.len(),
        ppq: export.ppq,
        format: export.format,
        channels_reused,
        max_tracks_per_channel,
        control_changes: export.control_change_count(),
        control_changes_by_controller: export.control_change_distribution(),
        control_changes_skipped: skips.total,
        control_changes_skipped_by_reason: skips.by_reason,
        overwritten: existed,
        cc_channel_conflicts,
    })
}

/// ⭐ T-FIX-2003159：CC 分布的回执写法：`7:2,10:1`（控制器号升序）；空表写 `-`
///（"零 CC"本身是事实，⛔ 不留空值让人猜）。CLI 行与 GUI 回执共用同一份写法。
pub(crate) fn cc_distribution_text(by_controller: &BTreeMap<u8, usize>) -> String {
    if by_controller.is_empty() {
        return "-".to_owned();
    }
    by_controller
        .iter()
        .map(|(controller, count)| format!("{controller}:{count}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// ⭐ T-FIX-2003159：CC 跳过原因的回执写法：`readDisabled:2,inaudible:1`
///（原因短名见 `ControlChangeSkipReason::label`）；空表写 `-`。
pub(crate) fn cc_skips_text(by_reason: &BTreeMap<ControlChangeSkipReason, usize>) -> String {
    if by_reason.is_empty() {
        return "-".to_owned();
    }
    by_reason
        .iter()
        .map(|(reason, count)| format!("{}:{count}", reason.label()))
        .collect::<Vec<_>>()
        .join(",")
}

/// 把工程写成 `.mid` 文件（**显式覆盖策略**：目标已存在时原子替换）。
///
/// 这是历史入口，语义与下移前完全一致（`overwrite=true`）。CLI `--export-midi`
/// 与 GUI 导出按钮走 [`export_project_to_file_with_policy`] 的 `overwrite=false`，
/// 不给用户原文件"静默替换"。需要无条件覆盖的内部调用点（耐久判据 / TUI）保留本入口。
pub fn export_project_to_file(
    project: &YebanProjectV1,
    path: impl AsRef<Path>,
) -> Result<MidiExportReport, MidiExportError> {
    export_project_to_file_with_policy(project, path, true)
}

#[cfg(test)]
mod tests {
    #![allow(dead_code)] // 测试夹具：只被已下移的领域测试使用（账本第 341 轮）
    use super::*;

    const DEMO_NOTES: [(u64, u8); 6] = [
        (0, 60),
        (480, 64),
        (960, 67),
        (1440, 72),
        (1920, 74),
        (2400, 76),
    ];
    /// 演示夹具的音符时值（`MidiNote::new(.., 480)`）。
    const DEMO_DURATION: u64 = 480;
    /// 演示夹具的力度（`yeban_model::music::DEFAULT_VELOCITY`）。
    const DEMO_VELOCITY: u8 = 100;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-export-midi-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    #[test]
    fn a_failed_write_leaves_no_half_file() {
        let dir = scratch_dir("atomic");
        let before = std::fs::read_dir(&dir).expect("列目录").count();
        let blocked = dir.join("missing").join("out.mid");

        let error = export_project_to_file(&crate::bridge::demo_project(), &blocked)
            .expect_err("父目录不存在 ⇒ 必须失败");
        assert!(
            error.to_string().contains("写临时文件"),
            "必须是精确的 I/O 原因: {error}"
        );
        assert!(!blocked.exists(), "失败不得留下目标文件");
        assert_eq!(
            std::fs::read_dir(&dir).expect("列目录").count(),
            before,
            "失败不得留下临时文件"
        );

        // 成功路径: 文件真的在, 且没有 `.tmp-` 残留。
        let target = dir.join("ok.mid");
        let report =
            export_project_to_file(&crate::bridge::demo_project(), &target).expect("导出必须成功");
        assert_eq!(
            report.bytes,
            std::fs::metadata(&target).expect("文件在").len() as usize
        );
        assert_eq!(report.ppq, 960);
        assert_eq!(report.tracks, 1);
        assert_eq!(report.notes, DEMO_NOTES.len());
        assert_eq!(report.format, MidiFormat::Parallel);
        assert!(report.temp_name.contains(crate::save::TEMP_INFIX));
        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .expect("列目录")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(crate::save::TEMP_INFIX))
            .collect();
        assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ⚠ 与 `save.rs:596` / `cli.rs:3568` 同一条判据**同款**，那两处一直带 `#[cfg(unix)]`，
    // 本处漏了 ⇒ 它的 `use std::os::unix::…` 与 `set_mode` 在 **Windows 上编译不过**
    // （2026-10-12 实测：`windows` 腿的 clippy 步红在 `export_midi.rs:138/146/169`，
    // E0433 + E0599 ×2）。该判据的构造本身依赖 Unix 权限位，Windows 上无对应物 ⇒
    // 按仓库既有写法整条 `#[cfg(unix)]`（**不是**把它改写成永不失败的形状）。
    #[cfg(unix)]
    #[test]
    fn a_read_only_directory_never_touches_the_existing_file() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = scratch_dir("readonly");
        let target = dir.join("keep.mid");
        export_project_to_file(&crate::bridge::demo_project(), &target).expect("先写一份");
        let before = std::fs::read(&target).expect("读原文");

        let mut permissions = std::fs::metadata(&dir).expect("元数据").permissions();
        permissions.set_mode(0o555);
        std::fs::set_permissions(&dir, permissions).expect("降权");
        let probe = dir.join(".probe");
        let writable = std::fs::write(&probe, b"x").is_ok();
        let _ = std::fs::remove_file(&probe);

        if writable {
            eprintln!("[export_midi] 只读目录仍可写 (特权进程?) —— 本判据无从判定, 响亮跳过");
        } else {
            let error = export_project_to_file(&crate::bridge::demo_project(), &target)
                .expect_err("只读目录必须失败");
            assert!(
                matches!(error, MidiExportError::Save(_)),
                "必须是落盘失败: {error}"
            );
            assert_eq!(
                std::fs::read(&target).expect("旧文件必须还在"),
                before,
                "失败的导出绝不能破坏已有文件"
            );
        }

        let mut permissions = std::fs::metadata(&dir).expect("元数据").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&dir, permissions).expect("还原权限");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 判据（T-FIX-691）：rename 成功但**目录项刷盘失败** ⇒ 导出仍成功，但回执必须带
    /// 持久化警告（修前这里是 `None`：`saved.durability` 被静默丢弃，导出照样报成功）。
    #[cfg(unix)]
    #[test]
    fn a_failed_directory_sync_is_carried_in_the_receipt() {
        let dir = scratch_dir("dirsync");
        let target = dir.join("warned.mid");

        crate::save::DIR_SYNC_INJECTION.with(|cell| cell.set(true));
        let report = export_project_to_file(&crate::bridge::demo_project(), &target);
        crate::save::DIR_SYNC_INJECTION.with(|cell| cell.set(false));

        let report = report.expect("rename 已成功 ⇒ 导出已提交，不是失败");
        let warning = report
            .durability_warning
            .as_deref()
            .expect("刷目录失败时回执必须带持久化警告（⛔ 不许静默丢弃 saved.durability）");
        assert!(
            warning.contains("目录项未确认持久化"),
            "警告必须说清'文件已替换、目录项未确认': {warning}"
        );
        // 文件内容完整在位（警告不是失败，不回滚）。
        assert_eq!(
            report.bytes,
            std::fs::metadata(&target).expect("文件在").len() as usize
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 上条判据的反面（T-FIX-691）：注入关掉时同一导出必须仍是干净回执（无警告）。
    #[cfg(unix)]
    #[test]
    fn a_normal_export_carries_no_durability_warning() {
        let dir = scratch_dir("durable");
        let target = dir.join("quiet.mid");
        let report =
            export_project_to_file(&crate::bridge::demo_project(), &target).expect("导出必须成功");
        assert!(
            report.durability_warning.is_none(),
            "健康路径回执不得凭空多出警告: {:?}",
            report.durability_warning
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── T-FIX-2002193：MIDI 导出不得静默覆盖已存在文件 ──

    /// 红对照：拒绝策略下，目标已存在 ⇒ 响亮拒绝，且**一个字节都不动**旧文件。
    #[test]
    fn refusing_policy_never_overwrites_an_existing_target() {
        let dir = scratch_dir("refuse-exists");
        let target = dir.join("keep.mid");
        // 先放一个哨兵文件（不是合法 MIDI，但足以证明"没被覆盖"）。
        std::fs::write(&target, b"SENTINEL-DO-NOT-TOUCH").expect("放哨兵");
        let before = std::fs::read(&target).expect("读原文");

        let error =
            export_project_to_file_with_policy(&crate::bridge::demo_project(), &target, false)
                .expect_err("目标已存在 + 拒绝策略 ⇒ 必须失败");
        assert!(
            matches!(error, MidiExportError::TargetExists { .. }),
            "必须是精确的 TargetExists 裁决: {error}"
        );
        assert_eq!(
            std::fs::read(&target).expect("旧文件必须还在"),
            before,
            "拒绝覆盖绝不能改动已有文件的一个字节"
        );
        // 不留半成品/临时文件。
        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .expect("列目录")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(crate::save::TEMP_INFIX))
            .collect();
        assert!(leftovers.is_empty(), "拒绝不得留下临时文件: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 显式覆盖策略：目标已存在 ⇒ 原子替换，回执 `overwritten=true`。
    #[test]
    fn overwrite_policy_reports_overwritten_true() {
        let dir = scratch_dir("overwrite-exists");
        let target = dir.join("again.mid");
        let first = export_project_to_file(&crate::bridge::demo_project(), &target)
            .expect("第一次导出（新建）必须成功");
        assert!(!first.overwritten, "新建目标 overwritten 必须为 false");

        let second =
            export_project_to_file_with_policy(&crate::bridge::demo_project(), &target, true)
                .expect("显式覆盖策略必须成功");
        assert!(second.overwritten, "覆盖已存在目标 overwritten 必须为 true");
        assert_eq!(
            second.bytes,
            std::fs::metadata(&target).expect("文件在").len() as usize
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 拒绝策略下新建目标：正常导出，`overwritten=false`。
    #[test]
    fn refusing_policy_allows_new_target() {
        let dir = scratch_dir("refuse-new");
        let target = dir.join("fresh.mid");
        let report =
            export_project_to_file_with_policy(&crate::bridge::demo_project(), &target, false)
                .expect("新建目标即使拒绝策略也应成功");
        assert!(!report.overwritten, "新建目标 overwritten 必须为 false");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── T-FIX-2003159：MIDI 导出回执的 CC 读数 ──

    /// 报告级判据：演示工程整条链路（映射 → 编码 → 落盘）的 CC 读数。
    ///
    /// 演示工程写出 3 条 CC（T1 音量泳道 3 点，全是 CC 7）；T2（音频轨）的声相
    /// 泳道 3 点因无 MIDI 内容被跳过（`noMidiContent: 3`；设备参数泳道的 3 点
    /// 不是 CC，不计入跳过）。与 `yeban-midi` 层的同名判据、CLI `exported-midi:`
    /// 行的 B12 断言是同一组数字的三处对账。
    #[test]
    fn demo_project_report_carries_control_change_readings() {
        let dir = scratch_dir("cc-report");
        let target = dir.join("cc.mid");
        let report =
            export_project_to_file(&crate::bridge::demo_project(), &target).expect("导出必须成功");
        assert_eq!(report.control_changes, 3, "演示工程写出 3 条 CC 7");
        assert_eq!(
            report.control_changes_by_controller,
            std::collections::BTreeMap::from([(7u8, 3usize)]),
            "分布只有 CC 7 × 3"
        );
        assert_eq!(report.control_changes_skipped, 3, "跳过 T2 声相泳道的 3 点");
        assert_eq!(
            report.control_changes_skipped_by_reason,
            std::collections::BTreeMap::from([(
                yeban_midi::export::ControlChangeSkipReason::NoMidiContent,
                3usize
            )]),
            "跳过原因只有无 MIDI 内容"
        );
        // 回执数字与落盘字节对账：回读字节里的 CC 事件也是 3 条 CC 7。
        let bytes = std::fs::read(&target).expect("文件在");
        let parsed = yeban_midi::midi::parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.control_changes.len(), report.control_changes);
        assert!(
            parsed.control_changes.iter().all(|cc| cc.controller == 7),
            "回读的 CC 全是 CC 7: {:?}",
            parsed.control_changes
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- T-FIX-2002237：导出路径扩展名校验（ISS-MX332B9V-8460F2）----

    /// 红对照①：非 `.mid`/`.midi` 扩展名必须被拒，⛔ 不写任何字节。
    /// 修前 `export_project_to_file*` 不校验扩展名 ⇒ 会把 SMF 字节写进 `.wav`，本测试红。
    #[test]
    fn a_non_midi_extension_is_rejected_and_writes_nothing() {
        let dir = scratch_dir("bad-ext");
        let target = dir.join("song.wav");
        let result = export_project_to_file(&crate::bridge::demo_project(), &target);
        assert!(
            result.is_err(),
            "非 mid 扩展名必须被拒，修前会成功落盘: {result:?}"
        );
        assert!(!target.exists(), "被拒的导出不许留下任何文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 拒绝策略下同样先过扩展名门：`.wav` 明确拒绝，且错误码是参数范围错而不是 I/O。
    #[test]
    fn the_policy_entry_rejects_a_foreign_extension_with_a_stable_code() {
        let dir = scratch_dir("bad-ext-policy");
        let target = dir.join("song.txt");
        let error =
            export_project_to_file_with_policy(&crate::bridge::demo_project(), &target, false)
                .expect_err("非 mid 扩展名必须被拒");
        assert_eq!(
            error.code(),
            "INVALID_PARAMETER_RANGE",
            "错误码与 MCP 同词汇"
        );
        assert!(
            error.to_string().contains("song.txt"),
            "回显原路径便于定位: {error}"
        );
        assert!(!target.exists(), "被拒的导出不许留下任何文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 红对照②：无扩展名的路径补 `.mid` 后落盘；原路径本身不得被写。
    /// 修前直接写在无扩展名路径上 ⇒ 本测试红。
    #[test]
    fn a_missing_extension_is_defaulted_to_mid() {
        let dir = scratch_dir("no-ext");
        let bare = dir.join("song");
        let report = export_project_to_file(&crate::bridge::demo_project(), &bare)
            .expect("无扩展名应补 .mid 后成功");
        let expected = dir.join("song.mid");
        assert_eq!(report.path, expected, "回执路径必须是补过 .mid 的实际落点");
        assert!(expected.exists(), "补出的 .mid 文件必须存在");
        assert!(!bare.exists(), "无扩展名的原路径不许被写");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 对照：`.midi` 与大写扩展名都被接受（与 MCP guard 的大小写不敏感口径一致）。
    #[test]
    fn midi_extension_and_uppercase_are_accepted() {
        let dir = scratch_dir("ok-ext");
        for name in ["song.midi", "SONG.MID"] {
            let target = dir.join(name);
            export_project_to_file(&crate::bridge::demo_project(), &target)
                .unwrap_or_else(|e| panic!("{name} 必须被接受: {e}"));
            assert!(target.exists(), "{name} 必须落地");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
