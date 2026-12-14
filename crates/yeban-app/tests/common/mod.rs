//! **判据共享的测试替身**（`tests/` 下的 `mod` 目录不会自成测试目标）。

#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use yeban_app::export_wav::WavExportReport;
use yeban_app::file_picker::{FilePicker, PickerRequest};

/// ⭐ `D-EX-1`：一条 `export-wav` **成功**回执的逐字形状（**不含** `clipping_note`）。
#[must_use]
pub fn wav_export_receipt(report: &WavExportReport, path: &Path, limiter: bool) -> String {
    format!(
        "module:action=export-wav:outcome=ok:path={}:frames={}:sample_rate={}:channels={}:bits={}:bytes={}:source={}:digest={}:container={}:adm_chunks={}:adm_note={}:overwritten={}:audio_clips_rendered={}:audio_clips_skipped={}:limiter={}:limiter_reductions={}:true_peak_dbtp={}:headroom_db={}:integrated_lufs={}:loudness_range_lu={}:preflight_peak_dbfs={}:auto_limiter_on=off",
        path.display(),
        report.frames,
        report.sample_rate,
        report.channels,
        report.bits,
        report.bytes,
        report.source,
        report.digest,
        report.container,
        if report.adm_chunks.is_empty() {
            "none".to_owned()
        } else {
            report.adm_chunks.join(",")
        },
        if report.adm_chunks.is_empty() {
            "not-written"
        } else {
            "written"
        },
        report.overwritten,
        report.audio_clips_rendered,
        report.audio_clips_skipped.len(),
        if limiter { "on" } else { "off" },
        report.limiter_reductions,
        report
            .true_peak_dbtp
            .map_or_else(|| "null".to_owned(), |v| format!("{v:.6}")),
        report
            .headroom_db
            .map_or_else(|| "null".to_owned(), |v| format!("{v:.6}")),
        report
            .integrated_lufs
            .map_or_else(|| "null".to_owned(), |v| format!("{v:.3}")),
        report
            .loudness_range_lu
            .map_or_else(|| "null".to_owned(), |v| format!("{v:.2}")),
        report
            .true_peak_dbtp
            .map_or_else(|| "null".to_owned(), |v| format!("{v:.6}")),
    )
}

/// 对话框能弹（`can_prompt() = true`）但永远不返回路径——复现无头 Linux 上
/// rfd 双后端（portal/zenity）均不可用时的行为：`save_file()` 瞬间返回 `None`。
pub struct DecliningPicker;

impl FilePicker for DecliningPicker {
    fn choose_open(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }

    fn choose_save(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }
}

/// ⭐ **假的选择器**：记下每一次请求，并按脚本回答（`None` = 用户取消）。
pub struct ScriptedPicker {
    /// 每一次请求（`open`／`save`／`folder` 都在这里，按发生顺序）。
    calls: RefCell<Vec<(&'static str, PickerRequest)>>,
    /// `choose_open` 的脚本答案。
    open: RefCell<Option<PathBuf>>,
    /// `choose_save` 的脚本答案。
    save: RefCell<Option<PathBuf>>,
    /// ⭐ `choose_folder` 的脚本答案（T-FIX-2005214；`None` = 用户取消）。
    folder: RefCell<Option<PathBuf>>,
    /// ⭐ `confirm_overwrite` 的脚本答案（T-FIX-308；默认 `false` ＝ 取消）。
    overwrite: Cell<bool>,
    /// `confirm_overwrite` 被问了几次（判据要断"目标已存在时真的问了"）。
    overwrite_calls: Cell<usize>,
    /// 每次问的是**哪种对象**（T-FIX-2019461：工程 / 新建空白工程 / MIDI 文件）。
    overwrite_targets: RefCell<Vec<yeban_app::file_picker::OverwriteTarget>>,
}

impl ScriptedPicker {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            calls: RefCell::new(Vec::new()),
            open: RefCell::new(None),
            save: RefCell::new(None),
            folder: RefCell::new(None),
            overwrite: Cell::new(false),
            overwrite_calls: Cell::new(0),
            overwrite_targets: RefCell::new(Vec::new()),
        })
    }

    /// 脚本答案 = 这个路径（`choose_open`）。
    pub fn answering_open(path: impl Into<PathBuf>) -> Rc<Self> {
        let picker = Self::new();
        *picker.open.borrow_mut() = Some(path.into());
        picker
    }

    /// 脚本答案 = 这个路径（`choose_save`）。
    pub fn answering_save(path: impl Into<PathBuf>) -> Rc<Self> {
        let picker = Self::new();
        *picker.save.borrow_mut() = Some(path.into());
        picker
    }

    /// ⭐ 脚本答案 = 这个路径（`choose_folder`，T-FIX-2005214）。
    pub fn answering_folder(path: impl Into<PathBuf>) -> Rc<Self> {
        let picker = Self::new();
        *picker.folder.borrow_mut() = Some(path.into());
        picker
    }

    /// ⭐ 改下一次 `choose_folder` 的答案（同一窗口先选目录后取消两腿用）。
    pub fn set_folder_answer(&self, answer: Option<PathBuf>) {
        *self.folder.borrow_mut() = answer;
    }

    /// ⭐ 改下一次 `choose_open` 的答案（同一窗口连续「打开」腿用；`None` = 取消）。
    pub fn set_open_answer(&self, answer: Option<PathBuf>) {
        *self.open.borrow_mut() = answer;
    }

    /// ⭐ 改下一次 `choose_save` 的答案（同一窗口连续两次「另存为」捕获请求用）。
    pub fn set_save_answer(&self, answer: Option<PathBuf>) {
        *self.save.borrow_mut() = answer;
    }

    /// **取消**（两个方法都回 `None`）—— 语义就是"用户在对话框里按了取消"。
    pub fn cancelling() -> Rc<Self> {
        Self::new()
    }

    /// ⭐ 保存答案 = 这个路径，且**确认覆盖**（T-FIX-308 的"用户点了确定"）。
    pub fn answering_save_and_confirming_overwrite(path: impl Into<PathBuf>) -> Rc<Self> {
        let picker = Self::answering_save(path);
        picker.overwrite.set(true);
        picker
    }

    /// ⭐ 保存答案 = 这个路径，但**取消覆盖**（T-FIX-308 的"用户点了取消"）。
    pub fn answering_save_and_refusing_overwrite(path: impl Into<PathBuf>) -> Rc<Self> {
        Self::answering_save(path)
    }

    /// ⭐ `confirm_overwrite` 被问了几次（T-FIX-308）。
    pub fn overwrite_call_count(&self) -> usize {
        self.overwrite_calls.get()
    }

    /// ⭐ 改下一次 `confirm_overwrite` 的答案（同一窗口先取消后确认两腿用）。
    pub fn set_overwrite_answer(&self, yes: bool) {
        self.overwrite.set(yes);
    }

    /// 某一类请求被问了几次（`"open"` / `"save"` / `"folder"`）。
    pub fn call_count(&self, kind: &str) -> usize {
        self.calls
            .borrow()
            .iter()
            .filter(|(which, _)| *which == kind)
            .count()
    }

    /// 最近一次某一类请求的**原文**（标题 / 建议文件名 / 后缀过滤 / 起始目录）。
    pub fn last_request(&self, kind: &str) -> Option<PickerRequest> {
        self.calls
            .borrow()
            .iter()
            .rev()
            .find(|(which, _)| *which == kind)
            .map(|(_, request)| request.clone())
    }
}

impl FilePicker for ScriptedPicker {
    fn choose_open(&self, request: &PickerRequest) -> Option<PathBuf> {
        self.calls.borrow_mut().push(("open", request.clone()));
        self.open.borrow().clone()
    }

    fn choose_save(&self, request: &PickerRequest) -> Option<PathBuf> {
        self.calls.borrow_mut().push(("save", request.clone()));
        self.save.borrow().clone()
    }

    fn choose_folder(&self, request: &PickerRequest) -> Option<PathBuf> {
        self.calls.borrow_mut().push(("folder", request.clone()));
        self.folder.borrow().clone()
    }

    fn confirm_overwrite(
        &self,
        target: yeban_app::file_picker::OverwriteTarget,
        _path: &Path,
    ) -> bool {
        self.overwrite_targets.borrow_mut().push(target);
        self.overwrite_calls.set(self.overwrite_calls.get() + 1);
        self.overwrite.get()
    }
}

/// 被测真二进制 `yeban-app` 的绝对路径 —— **运行期**解析（`T-ISS-MWWLLBW8`）。
#[must_use]
pub fn bin_path() -> PathBuf {
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_yeban-app") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return path;
        }
    }
    let exe = std::env::current_exe().expect("取当前测试可执行文件的路径");
    let profile_dir = exe.parent().and_then(Path::parent).expect(
        "测试可执行文件应在 target/<profile>/deps/ 下（current_exe 的父目录的父目录即 <profile>/）",
    );
    let path = profile_dir.join("yeban-app");
    assert!(
        path.is_file(),
        "找不到真二进制 {}：先跑 `cargo build -p yeban-app` 构建一次（`CARGO_BIN_EXE_yeban-app` 也未注入，见 `bin_path` 的文档）",
        path.display()
    );
    path
}
