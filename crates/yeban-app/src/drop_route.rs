//! 拖入路径的**分类唯一事实源**（T-FIX-2016693）：macOS 原生拖放（accept / drop 回调）与
//! Slint 拖入落点共用同一份扩展名判定，⛔ 不得各自手抄清单。
//!
//! 音频集合直接复用 [`crate::import_audio::SUPPORTED_AUDIO_IMPORT_EXTENSIONS`]（解码器实测
//! 接受面，T-FIX-2015995 已立的复用口径）；工程与 MIDI 各一个常量。判定对 ASCII 大小写不敏感，
//! 与 `host::project_io::drop_import_kind` 的 `to_ascii_lowercase` 口径一致。

use std::path::Path;

use crate::import_audio::SUPPORTED_AUDIO_IMPORT_EXTENSIONS;

/// 工程文件扩展名（拖入即打开工程，不走导入）。
pub const PROJECT_EXTENSION: &str = "yeban";

/// 导入侧接受的 MIDI 扩展名（导出侧 `export_midi` 另有自己的常量，方向不同不共用）。
pub const MIDI_IMPORT_EXTENSIONS: [&str; 2] = ["mid", "midi"];

/// 一个拖入路径该走哪条路由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropRoute {
    /// `.yeban` 工程：打开工程，**不是**导入。
    Project,
    /// 解码器接受面内的音频：走音频导入。
    Audio,
    /// `.mid` / `.midi`：走 MIDI 导入。
    Midi,
    /// 其它：响亮拒绝（文案必须带扩展名）。
    Unsupported,
}

impl DropRoute {
    /// 该路由是否被接受（`Project` / `Audio` / `Midi` 为真）。
    #[must_use]
    pub fn is_accepted(self) -> bool {
        !matches!(self, Self::Unsupported)
    }
}

/// 按扩展名判定拖入路径的路由。无扩展名 ⇒ `Unsupported`（拖入不按内容猜）。
#[must_use]
pub fn drop_route(path: &Path) -> DropRoute {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return DropRoute::Unsupported;
    };
    let extension = extension.to_ascii_lowercase();
    if extension == PROJECT_EXTENSION {
        return DropRoute::Project;
    }
    if SUPPORTED_AUDIO_IMPORT_EXTENSIONS.contains(&extension.as_str()) {
        return DropRoute::Audio;
    }
    if MIDI_IMPORT_EXTENSIONS.contains(&extension.as_str()) {
        return DropRoute::Midi;
    }
    DropRoute::Unsupported
}

/// 拒绝文案用的扩展名标签：`.mp3` / `<无扩展名>` / `<非 Unicode 扩展名>`
/// （与该文件的实际后缀同形，便于用户核对）。有扩展名但非 UTF-8 时如实
/// 标非 Unicode，不误报无扩展名（审计 238 O3）；原始扩展名不点名，
/// 拒绝文案里的路径仍是 `path.display()` 的 lossy 呈现。
#[must_use]
pub fn drop_extension_label(path: &Path) -> String {
    match path.extension() {
        None => "<无扩展名>".to_owned(),
        Some(extension) => match extension.to_str() {
            Some("") => "<无扩展名>".to_owned(),
            Some(extension) => format!(".{extension}"),
            None => "<非 Unicode 扩展名>".to_owned(),
        },
    }
}

/// 可接受面的**人读清单**（从常量生成，⛔ 不手抄；用于拒绝文案与提示）。
#[must_use]
pub fn accepted_drop_extensions_label() -> String {
    let audio = SUPPORTED_AUDIO_IMPORT_EXTENSIONS
        .iter()
        .map(|extension| format!(".{extension}"))
        .collect::<Vec<_>>()
        .join(" / ");
    let midi = MIDI_IMPORT_EXTENSIONS
        .iter()
        .map(|extension| format!(".{extension}"))
        .collect::<Vec<_>>()
        .join(" / ");
    format!("{audio} 音频、{midi} MIDI、.{PROJECT_EXTENSION} 工程")
}

#[cfg(test)]
mod tests {
    use super::{DropRoute, accepted_drop_extensions_label, drop_extension_label, drop_route};
    use crate::import_audio::SUPPORTED_AUDIO_IMPORT_EXTENSIONS;
    use std::path::Path;

    /// 判据 1：解码器接受面的 7 种音频全部路由到 Audio —— 直接遍历常量，
    /// 常量扩容时本判据自动跟随（不会像手抄清单那样漏掉新增格式）。
    #[test]
    fn every_supported_audio_extension_routes_to_audio() {
        assert_eq!(SUPPORTED_AUDIO_IMPORT_EXTENSIONS.len(), 8);
        for extension in SUPPORTED_AUDIO_IMPORT_EXTENSIONS {
            let path = format!("/tmp/take.{extension}");
            assert_eq!(
                drop_route(Path::new(&path)),
                DropRoute::Audio,
                "{extension} 必须走音频导入"
            );
        }
    }

    /// 判据 2：MIDI 与工程各走各的路由，不被音频集合吞掉。
    #[test]
    fn midi_and_project_have_their_own_routes() {
        for extension in ["mid", "midi"] {
            let path = format!("/tmp/song.{extension}");
            assert_eq!(drop_route(Path::new(&path)), DropRoute::Midi, "{extension}");
        }
        assert_eq!(drop_route(Path::new("/tmp/song.yeban")), DropRoute::Project);
    }

    /// 判据 3：大小写不敏感（Finder 里 `.FLAC` / `.MID` 与扩展名小写同义）。
    #[test]
    fn extension_matching_is_ascii_case_insensitive() {
        for path in [
            "/tmp/take.FLAC",
            "/tmp/take.Ogg",
            "/tmp/take.AIFF",
            "/tmp/song.MID",
            "/tmp/song.Yeban",
        ] {
            assert!(
                drop_route(Path::new(path)).is_accepted(),
                "{path} 必须被接受"
            );
        }
    }

    /// 判据 4：未知后缀与无后缀一律拒绝（拖入不按内容猜），且拒绝标签带上真实后缀。
    #[test]
    fn unknown_and_missing_extensions_are_rejected_with_a_label() {
        for path in [
            "/tmp/take.caf",
            "/tmp/take.rf64",
            "/tmp/take.bw64",
            "/tmp/take",
        ] {
            assert_eq!(
                drop_route(Path::new(path)),
                DropRoute::Unsupported,
                "{path} 必须被拒绝"
            );
            assert!(!drop_route(Path::new(path)).is_accepted());
        }
        assert_eq!(drop_extension_label(Path::new("/tmp/take.caf")), ".caf");
        assert_eq!(drop_extension_label(Path::new("/tmp/take.CAF")), ".CAF");
        assert_eq!(drop_extension_label(Path::new("/tmp/take")), "<无扩展名>");
    }

    /// 审计 238 O3：有扩展名但非 UTF-8 时标 `<非 Unicode 扩展名>`，
    /// 不误报 `<无扩展名>`（Windows 侧逻辑同形，此处以 Unix 构造验证）。
    #[cfg(unix)]
    #[test]
    fn non_unicode_extension_is_not_reported_as_missing() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(OsStr::from_bytes(b"/tmp/take.\xff\xfe"));
        assert_eq!(drop_extension_label(path), "<非 Unicode 扩展名>");
        assert_eq!(drop_route(path), DropRoute::Unsupported);
    }

    /// 判据 5：人读清单由常量生成，必须逐项点到全部接受面（漏项即红）。
    #[test]
    fn accepted_label_lists_every_supported_extension() {
        let label = accepted_drop_extensions_label();
        for extension in SUPPORTED_AUDIO_IMPORT_EXTENSIONS {
            assert!(
                label.contains(&format!(".{extension}")),
                "缺 .{extension}: {label}"
            );
        }
        for extension in super::MIDI_IMPORT_EXTENSIONS {
            assert!(
                label.contains(&format!(".{extension}")),
                "缺 .{extension}: {label}"
            );
        }
        assert!(label.contains(".yeban"), "缺工程后缀: {label}");
    }
}
