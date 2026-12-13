//! **原生文件对话框的唯一能力面**（任务单 `#86` **乙**）。

use std::path::{Path, PathBuf};

/// 一次"挑路径"的**请求** —— 调用方表达它要什么，本模块负责把它翻成对话框。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerRequest {
    /// 对话框标题（用户可见）。
    pub title: String,
    /// 建议文件名（`save` 那一条用；`open` 那条通常是 `None`）。
    pub file_name: Option<String>,
    /// 后缀过滤（**不带点**，例如 `["yeban"]` / `["sfz"]`）。空 = 不过滤。
    pub extensions: Vec<String>,
    /// 起始目录（`None` = 由平台决定）。
    pub directory: Option<PathBuf>,
}

impl PickerRequest {
    /// 一条**不过滤**的"打开"请求（调用方随后用 [`Self::with_extensions`] 补过滤）。
    #[must_use]
    pub fn open(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            file_name: None,
            extensions: Vec::new(),
            directory: None,
        }
    }

    /// 一条"保存"请求（带建议文件名）。
    #[must_use]
    pub fn save(title: impl Into<String>, file_name: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            file_name: Some(file_name.into()),
            extensions: Vec::new(),
            directory: None,
        }
    }

    /// 一条"选文件夹"请求（⭐ T-FIX-2005214：分轨导出选目标文件夹）。
    #[must_use]
    pub fn folder(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            file_name: None,
            extensions: Vec::new(),
            directory: None,
        }
    }

    /// 补上后缀过滤（**不带点**）。
    #[must_use]
    pub fn with_extensions<I, S>(mut self, extensions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.extensions = extensions.into_iter().map(Into::into).collect();
        self
    }

    /// 补上起始目录。
    #[must_use]
    pub fn in_directory(mut self, directory: impl AsRef<Path>) -> Self {
        self.directory = Some(directory.as_ref().to_path_buf());
        self
    }
}

/// ⭐ **「挑一个路径」的唯一能力面**（判据靠替换它来测"对话框被调用了"）。
pub trait FilePicker {
    /// 挑一个**已存在**的文件（打开工程 / 选 SFZ）。`None` = 用户取消。
    fn choose_open(&self, request: &PickerRequest) -> Option<PathBuf>;

    /// 挑一个**要写**的路径（保存工程 / 另存为）。`None` = 用户取消。
    fn choose_save(&self, request: &PickerRequest) -> Option<PathBuf>;

    /// ⭐ 挑一个**已存在**的目录（分轨导出选目标文件夹，T-FIX-2005214）。
    fn choose_folder(&self, request: &PickerRequest) -> Option<PathBuf> {
        let _ = request;
        None
    }

    /// ⭐ **本实现到底有没有一个能给用户看的对话框**（任务单 `#129`）。
    fn can_prompt(&self) -> bool {
        true
    }

    /// ⭐ **目标已存在时的显式覆盖确认**（T-FIX-308）。
    fn confirm_overwrite(&self, path: &Path) -> bool {
        let _ = path;
        false
    }
}

/// **产品实现**：`rfd`（系统原生对话框）。
#[derive(Debug, Clone, Copy, Default)]
pub struct NativeFilePicker;

impl FilePicker for NativeFilePicker {
    fn choose_open(&self, request: &PickerRequest) -> Option<PathBuf> {
        build(request).pick_file()
    }

    /// ⭐ T-FIX-2005214：原生文件夹选择器（`rfd::FileDialog::pick_folder()`）。
    fn choose_folder(&self, request: &PickerRequest) -> Option<PathBuf> {
        build(request).pick_folder()
    }

    /// ⭐ 原生覆盖确认（T-FIX-308）：`Ok` 才允许覆盖；`Cancel` / 关窗都是"不覆盖"。
    fn confirm_overwrite(&self, path: &Path) -> bool {
        rfd::MessageDialog::new()
            .set_title("工程已存在")
            .set_description(format!(
                "{} 已存在。要用一份新的空白工程覆盖它吗？",
                path.display()
            ))
            .set_buttons(rfd::MessageButtons::OkCancel)
            .set_level(rfd::MessageLevel::Warning)
            .show()
            == rfd::MessageDialogResult::Ok
    }

    fn choose_save(&self, request: &PickerRequest) -> Option<PathBuf> {
        #[cfg(windows)]
        {
            crate::win_save_dialog::choose_save(request)
        }
        #[cfg(not(windows))]
        {
            build(request).save_file()
        }
    }
}

/// [`PickerRequest`] ⇒ `rfd::FileDialog`（**唯一**一处翻译，两个方法共用）。
fn build(request: &PickerRequest) -> rfd::FileDialog {
    let mut dialog = rfd::FileDialog::new().set_title(request.title.clone());
    if let Some(name) = request.file_name.as_deref() {
        dialog = dialog.set_file_name(name);
    }
    if let Some(directory) = request.directory.as_deref() {
        dialog = dialog.set_directory(directory);
    }
    if !request.extensions.is_empty() {
        let extensions: Vec<&str> = request.extensions.iter().map(String::as_str).collect();
        dialog = dialog.add_filter(request.title.clone(), &extensions);
    }
    dialog
}

/// **永远不挑**的实现（两个方法都回 `None`）—— 语义就是**用户每次都取消**。
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPicker;

impl FilePicker for NoPicker {
    fn choose_open(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }

    fn choose_save(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }

    fn can_prompt(&self) -> bool {
        false
    }
}

/// 用户挑的路径**没有后缀**时补上 `extension`（带不带点都行）。
#[must_use]
pub fn with_default_extension(path: PathBuf, extension: &str) -> PathBuf {
    if path.extension().is_some() {
        return path;
    }
    let extension = extension.trim_start_matches('.');
    path.with_extension(extension)
}

/// 原生对话框**标题**的唯一来源：调用点只给语义，九语文本在这里定义一次。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerTitle {
    /// 打开工程。
    OpenProject,
    /// 工程另存为。
    SaveProjectAs,
    /// 新建工程。
    NewProject,
    /// 导入音频。
    ImportAudio,
    /// 导入 MIDI 文件。
    MidiFile,
    /// 导出 MIDI 文件。
    MidiExport,
    /// 导入 MusicXML 文件。
    MusicXml,
    /// 选择 SFZ 音色文件。
    Sfz,
    /// 选择 ysfx 的 JSFX 文件。
    Jsfx,
    /// 选择 WAV 导出路径。
    WavExport,
    /// 选择分轨导出文件夹。
    StemsFolder,
    /// 选择样本文件。
    Sample,
}

impl PickerTitle {
    /// 当前界面语言的标题文本。
    #[must_use]
    pub fn text(self) -> String {
        use crate::tr;
        match self {
            Self::OpenProject => tr!("打开工程"),
            Self::SaveProjectAs => tr!("另存为"),
            Self::NewProject => tr!("新建工程"),
            Self::ImportAudio => tr!("导入音频"),
            Self::MidiFile => tr!("导入 MIDI 文件"),
            Self::MidiExport => tr!("导出 MIDI"),
            Self::MusicXml => tr!("导入 MusicXML 文件"),
            Self::Sfz => tr!("选择 SFZ 音色文件"),
            Self::Jsfx => tr!("选择 ysfx 的 JSFX 文件"),
            Self::WavExport => tr!("选择 WAV 导出路径"),
            Self::StemsFolder => tr!("选择分轨导出文件夹（主总线已排除）"),
            Self::Sample => tr!("选择样本文件"),
        }
    }
}

/// 保存对话框的过滤串：**全部**扩展名都要出现（Windows 用 `*.a;*.b`），
/// 空列表退回“所有文件”。纯逻辑，测试在任意平台可跑。
#[must_use]
pub fn save_filter_spec(title: &str, extensions: &[String]) -> (String, String) {
    if extensions.is_empty() {
        return (crate::tr!("所有文件 (*.*)"), "*.*".to_owned());
    }
    let patterns: Vec<String> = extensions
        .iter()
        .map(|extension| format!("*.{}", extension.trim_start_matches('.')))
        .collect();
    let pattern = patterns.join(";");
    (format!("{title} ({pattern})"), pattern)
}

/// SFZ 音色文件选择请求：固定从有界的采样库根起步。
///
/// Windows 原生对话框未指定起始目录时会落到系统默认（上次目录/桌面/文档）；
/// 目录项多或在网络盘上时，shell 视图要数百毫秒才可交互。采样库根由
/// [`crate::samples::library_root`] 统一定义，存在时才作为起点（不存在则仍由平台决定）。
#[must_use]
pub fn sfz_open_request() -> PickerRequest {
    let mut request = PickerRequest::open(PickerTitle::Sfz.text()).with_extensions(["sfz"]);
    let library = crate::samples::library_root();
    if library.is_dir() {
        request = request.in_directory(library);
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sfz_request_keeps_title_and_filter() {
        let request = sfz_open_request();
        assert_eq!(request.title, "选择 SFZ 音色文件");
        assert_eq!(request.extensions, vec!["sfz".to_owned()]);
        assert!(request.file_name.is_none());
    }

    /// T-FIX-2019267 F7: every extension reaches the filter, not only the first.
    #[test]
    fn save_filter_spec_lists_every_extension() {
        let extensions = vec!["wav".to_owned(), "wave".to_owned(), ".flac".to_owned()];
        let (label, pattern) = save_filter_spec("导出音频", &extensions);
        assert_eq!(pattern, "*.wav;*.wave;*.flac");
        assert_eq!(label, "导出音频 (*.wav;*.wave;*.flac)");
    }

    #[test]
    fn save_filter_spec_falls_back_to_all_files() {
        let (label, pattern) = save_filter_spec("导出音频", &[]);
        assert_eq!(pattern, "*.*");
        assert!(label.ends_with("(*.*)"), "label = {label}");
    }

    /// T-FIX-2019267 F4: picker titles are localized, never raw literals at call sites.
    #[test]
    fn picker_titles_are_non_empty_and_distinct() {
        let all = [
            PickerTitle::OpenProject,
            PickerTitle::SaveProjectAs,
            PickerTitle::NewProject,
            PickerTitle::ImportAudio,
            PickerTitle::MidiFile,
            PickerTitle::MidiExport,
            PickerTitle::MusicXml,
            PickerTitle::Sfz,
            PickerTitle::Jsfx,
            PickerTitle::WavExport,
            PickerTitle::StemsFolder,
            PickerTitle::Sample,
        ];
        let mut seen = std::collections::BTreeSet::new();
        for title in all {
            let text = title.text();
            assert!(!text.is_empty(), "{title:?} is empty");
            assert!(seen.insert(text.clone()), "duplicate picker title: {text}");
        }
    }

    #[test]
    fn sfz_request_uses_library_root_when_it_exists() {
        let library = crate::samples::library_root();
        let request = sfz_open_request();
        assert_eq!(request.directory.is_some(), library.is_dir());
        if library.is_dir() {
            assert_eq!(request.directory.as_deref(), Some(library.as_path()));
        }
    }
}
