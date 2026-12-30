//! **原生文件对话框的唯一能力面**（任务单 `#86` **乙**）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Active native file/message dialog count (suppresses leaked global single-key shortcuts).
static ACTIVE_NATIVE_DIALOGS: AtomicUsize = AtomicUsize::new(0);
/// Brief cooldown deadline after a native dialog closes so trailing OS key-up/key-repeat
/// events cannot trigger single-key shortcuts like `r` (record).
static NATIVE_DIALOG_COOLDOWN_UNTIL: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
const NATIVE_DIALOG_COOLDOWN: Duration = Duration::from_millis(200);

fn cooldown_slot() -> &'static Mutex<Option<Instant>> {
    NATIVE_DIALOG_COOLDOWN_UNTIL.get_or_init(|| Mutex::new(None))
}

/// RAII guard held for the lifetime of a blocking native dialog call.
pub(crate) struct NativeDialogGuard;

impl NativeDialogGuard {
    pub(crate) fn enter() -> Self {
        ACTIVE_NATIVE_DIALOGS.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for NativeDialogGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = cooldown_slot().lock() {
            *slot = Some(Instant::now() + NATIVE_DIALOG_COOLDOWN);
        }
        ACTIVE_NATIVE_DIALOGS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Returns `true` while a native OS file dialog is open or within its post-close cooldown.
#[must_use]
pub(crate) fn native_dialog_suppresses_shortcuts() -> bool {
    if ACTIVE_NATIVE_DIALOGS.load(Ordering::Acquire) > 0 {
        return true;
    }
    if let Ok(slot) = cooldown_slot().lock()
        && let Some(until) = *slot
    {
        return Instant::now() < until;
    }
    false
}

#[cfg(test)]
pub(crate) fn clear_native_dialog_cooldown_for_test() {
    if let Ok(mut slot) = cooldown_slot().lock() {
        *slot = None;
    }
}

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

    /// ⭐ **目标已存在时的显式覆盖确认**（T-FIX-308；T-FIX-2019461 起按对象类型问）。
    fn confirm_overwrite(&self, target: OverwriteTarget, path: &Path) -> bool {
        let _ = (target, path);
        false
    }
}

/// ⭐ **覆盖确认问的到底是哪种对象**（T-FIX-2019461）。
///
/// 以前四处调用点共用一句「要用一份新的空白工程覆盖它吗？」：另存为、MIDI
/// 导出都变成"要清空工程"的误导文案，非中文界面还直接显示中文。对象类型在
/// 这里定义一次，标题与正文各只有一处字面量。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverwriteTarget {
    /// 工程落点（首次保存 / 另存为）。
    Project,
    /// 新建空白工程（此处"空白工程"才成立）。
    NewBlankProject,
    /// 导出的 MIDI 文件（不是工程）。
    MidiFile,
}

impl OverwriteTarget {
    /// 确认框标题（九语走词表）。
    #[must_use]
    pub fn title(self) -> String {
        match self {
            Self::Project | Self::NewBlankProject => crate::tr!("工程已存在"),
            Self::MidiFile => crate::tr!("MIDI 文件已存在"),
        }
    }

    /// 确认框正文：`path` 是即将被覆盖的那个落点。
    #[must_use]
    pub fn body(self, path: &Path) -> String {
        match self {
            Self::Project => crate::trf!("{} 已存在。要覆盖它吗？", path.display()),
            Self::NewBlankProject => {
                crate::trf!("{} 已存在。要用一份新的空白工程覆盖它吗？", path.display())
            }
            Self::MidiFile => crate::trf!("{} 已存在。要覆盖这个 MIDI 文件吗？", path.display()),
        }
    }
}

/// ⭐ **四条保存路径共用的覆盖确认策略**（T-FIX-2019461）。
///
/// 返回 `true` = 允许写。目标不存在、或用户选回的正是当前落点 ⇒ **零次**确认；
/// 目标已存在且是别的文件 ⇒ **恰一次** `confirm_overwrite`。四处调用点都走这里，
/// 所以"问几次"只有一处可改，也就没有第二层原生提示的余地。
pub fn confirm_replacing(
    picker: &dyn FilePicker,
    target: OverwriteTarget,
    current: Option<&Path>,
    path: &Path,
) -> bool {
    if current == Some(path) || !crate::path_normalize::probe(path).exists() {
        return true;
    }
    picker.confirm_overwrite(target, path)
}

/// **产品实现**：`rfd`（系统原生对话框）。
#[derive(Debug, Clone, Copy, Default)]
pub struct NativeFilePicker;

/// T-FIX-2019602：原生对话框里等用户操作的墙钟不是主线程阻塞，统一经
/// [`crate::ui_timing::exclude_user_wait`] 从活跃计时 scope 里扣除，
/// 免得「新建工程」在系统另存对话框停数分钟被记成长任务 defect。
/// 这是唯一包裹点：四个原生入口都走它，调用点不得再各扣一份。
impl FilePicker for NativeFilePicker {
    fn choose_open(&self, request: &PickerRequest) -> Option<PathBuf> {
        let _dialog_guard = NativeDialogGuard::enter();
        crate::ui_timing::exclude_user_wait(|| build(request).pick_file())
    }

    /// ⭐ T-FIX-2005214：原生文件夹选择器（`rfd::FileDialog::pick_folder()`）。
    fn choose_folder(&self, request: &PickerRequest) -> Option<PathBuf> {
        let _dialog_guard = NativeDialogGuard::enter();
        crate::ui_timing::exclude_user_wait(|| build(request).pick_folder())
    }

    /// ⭐ 原生覆盖确认（T-FIX-308）：`Ok` 才允许覆盖；`Cancel` / 关窗都是"不覆盖"。
    fn confirm_overwrite(&self, target: OverwriteTarget, path: &Path) -> bool {
        let _dialog_guard = NativeDialogGuard::enter();
        crate::ui_timing::exclude_user_wait(|| {
            rfd::MessageDialog::new()
                .set_title(target.title())
                .set_description(target.body(path))
                .set_buttons(rfd::MessageButtons::OkCancel)
                .set_level(rfd::MessageLevel::Warning)
                .show()
                == rfd::MessageDialogResult::Ok
        })
    }

    fn choose_save(&self, request: &PickerRequest) -> Option<PathBuf> {
        let _dialog_guard = NativeDialogGuard::enter();
        crate::ui_timing::exclude_user_wait(|| {
            #[cfg(windows)]
            {
                crate::win_save_dialog::choose_save(request)
            }
            #[cfg(not(windows))]
            {
                build(request).save_file()
            }
        })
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
///
/// T-FIX-2019461：`foo.` 这种**尾点**在 Rust 里算"有空扩展名"，旧写法直接原样
/// 返回，与手册「缺扩展名自动补」相悖（文件真名就叫 `foo.`）。空扩展名与没有
/// 扩展名同等对待，一并补上默认后缀。
#[must_use]
pub fn with_default_extension(path: PathBuf, extension: &str) -> PathBuf {
    let extension = extension.trim_start_matches('.');
    // Deduplicate double suffix like `foo.yeban.yeban` emitted by some GTK/portal save dialogs.
    let double = format!(".{extension}.{extension}");
    if let Some(name) = path.file_name().and_then(|n| n.to_str())
        && name
            .to_ascii_lowercase()
            .ends_with(&double.to_ascii_lowercase())
    {
        let trimmed = &name[..name.len() - extension.len() - 1];
        return path.with_file_name(trimmed);
    }
    if path.extension().is_some_and(|ext| !ext.is_empty()) {
        return path;
    }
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
    /// 导入 beat 速度图文件（`.csv` / `beats.json`）。
    BeatFile,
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
            Self::BeatFile => tr!("导入 beat 速度图文件"),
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
mod overwrite_policy_tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// 只数次数、记对象类型的假选择器（真选择器会弹系统对话框）。
    struct CountingPicker {
        yes: bool,
        calls: Cell<usize>,
        targets: RefCell<Vec<OverwriteTarget>>,
    }

    impl CountingPicker {
        fn new(yes: bool) -> Self {
            Self {
                yes,
                calls: Cell::new(0),
                targets: RefCell::new(Vec::new()),
            }
        }
    }

    impl FilePicker for CountingPicker {
        fn choose_open(&self, _request: &PickerRequest) -> Option<PathBuf> {
            None
        }

        fn choose_save(&self, _request: &PickerRequest) -> Option<PathBuf> {
            None
        }

        fn confirm_overwrite(&self, target: OverwriteTarget, _path: &Path) -> bool {
            self.calls.set(self.calls.get() + 1);
            self.targets.borrow_mut().push(target);
            self.yes
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "yeban-overwrite-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// T-FIX-2019461 增量 2：四条保存路径（首次保存 / 另存为 / 新建空白工程 /
    /// MIDI 导出）在目标已存在时**恰问一次**，选回当前落点或目标不存在时**零次**。
    #[test]
    fn four_save_paths_confirm_exactly_once() {
        let root = temp_dir("once");
        let existing = root.join("existing.yeban");
        let missing = root.join("missing.yeban");
        let midi = root.join("take.mid");
        std::fs::write(&existing, b"SENTINEL").unwrap();
        std::fs::write(&midi, b"MThd").unwrap();

        // 首次保存：没有当前落点，目标已存在 ⇒ 一次 Project 确认。
        let picker = CountingPicker::new(true);
        assert!(confirm_replacing(
            &picker,
            OverwriteTarget::Project,
            None,
            &existing
        ));
        assert_eq!(picker.calls.get(), 1);
        assert_eq!(
            picker.targets.borrow().as_slice(),
            [OverwriteTarget::Project]
        );

        // 另存为：目标就是当前落点 ⇒ 零确认。
        let picker = CountingPicker::new(true);
        assert!(confirm_replacing(
            &picker,
            OverwriteTarget::Project,
            Some(&existing),
            &existing
        ));
        assert_eq!(picker.calls.get(), 0, "选回当前落点不得再问");

        // 另存为 / 首次保存：目标不存在 ⇒ 零确认。
        let picker = CountingPicker::new(true);
        assert!(confirm_replacing(
            &picker,
            OverwriteTarget::Project,
            None,
            &missing
        ));
        assert_eq!(picker.calls.get(), 0);

        // 新建空白工程：目标已存在 ⇒ 一次 NewBlankProject 确认。
        let picker = CountingPicker::new(true);
        assert!(confirm_replacing(
            &picker,
            OverwriteTarget::NewBlankProject,
            None,
            &existing
        ));
        assert_eq!(picker.calls.get(), 1);
        assert_eq!(
            picker.targets.borrow().as_slice(),
            [OverwriteTarget::NewBlankProject]
        );

        // MIDI 导出：目标已存在 ⇒ 一次 MidiFile 确认；取消则不允许写。
        let picker = CountingPicker::new(true);
        assert!(confirm_replacing(
            &picker,
            OverwriteTarget::MidiFile,
            None,
            &midi
        ));
        assert_eq!(picker.calls.get(), 1);
        assert_eq!(
            picker.targets.borrow().as_slice(),
            [OverwriteTarget::MidiFile]
        );
        let picker = CountingPicker::new(false);
        assert!(!confirm_replacing(
            &picker,
            OverwriteTarget::MidiFile,
            None,
            &midi
        ));
        assert_eq!(picker.calls.get(), 1, "取消后不得追问第二次");

        std::fs::remove_dir_all(root).unwrap();
    }

    /// T-FIX-2019461 增量 1：文案按对象类型分家，不再四处共用"空白工程"。
    #[test]
    fn overwrite_text_names_the_real_object() {
        let path = Path::new("/tmp/take.mid");
        let project = OverwriteTarget::Project;
        let blank = OverwriteTarget::NewBlankProject;
        let midi = OverwriteTarget::MidiFile;

        assert!(project.body(path).contains("/tmp/take.mid"));
        assert!(
            !project.body(path).contains("空白工程"),
            "另存为/首次保存不得问'要用一份新的空白工程覆盖它吗'：{}",
            project.body(path)
        );
        assert!(!project.body(path).contains("MIDI"));
        assert!(blank.body(path).contains("空白工程"));
        assert!(
            !midi.body(path).contains("工程"),
            "MIDI 导出不是工程：{}",
            midi.body(path)
        );
        assert!(midi.body(path).contains("MIDI"));
        assert_ne!(project.title(), midi.title());
        assert_eq!(project.title(), blank.title());
    }

    /// T-FIX-2019461 增量 3：尾点等于"缺扩展名"，补默认后缀。
    #[test]
    fn trailing_dot_gets_the_default_extension() {
        assert_eq!(
            with_default_extension(PathBuf::from("foo."), "yeban"),
            PathBuf::from("foo.yeban")
        );
        assert_eq!(
            with_default_extension(PathBuf::from("foo"), "yeban"),
            PathBuf::from("foo.yeban")
        );
        assert_eq!(
            with_default_extension(PathBuf::from("foo.yeban"), "yeban"),
            PathBuf::from("foo.yeban"),
            "已有后缀不得改"
        );
        assert_eq!(
            with_default_extension(PathBuf::from("a.b."), ".mid"),
            PathBuf::from("a.b.mid"),
            "尾点前还有别的点也要补"
        );
    }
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
