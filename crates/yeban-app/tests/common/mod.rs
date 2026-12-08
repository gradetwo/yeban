//! **判据共享的测试替身**（`tests/` 下的 `mod` 目录不会自成测试目标）。
//!
//! ## 为什么放在这里（而不是每个判据各写一份）
//!
//! [`ScriptedPicker`] 是任务单 `#86` **乙** 建的**假文件选择器**：它记下每一次请求、
//! 按脚本回一个路径。两句话在两个判据文件里都要断：
//!
//! | 判据 | 它断的是 |
//! | :--- | :--- |
//! | `tests/file_picker_dialogs.rs`（`#86` 乙） | 三处**接线**：保存 / 选 SFZ / `open_project_via_picker` |
//! | `tests/open_project_ui.rs`（`#93`） | **运行期「打开工程」的可见入口**（控制台 Tab 1 的按钮） |
//!
//! ⇒ 替身只留**一份**，⛔ 不复制第二份（复制出来的那一份迟早与这一份漂移，而"对话框被问了
//! 几次"这种读数一旦分叉，两条判据就会各说各话）。
//!
//! ## 它⛔ 不碰文件系统、⛔ 不开窗口
//!
//! 这正是"可注入"那句话的落点：判据能断言"**对话框被调用了 N 次**"与"**选了路径 ⇒ 那一份
//! 真的被打开**"，而 ⛔ **不**声称验证过真弹窗的外观 / 平台行为 / 取消按钮的系统语义
//! （那是 `yeban_app::file_picker::NativeFilePicker` 的边界）。
//!
//! ## 本模块的第二位住户（`D-EX-1`）
//!
//! [`wav_export_receipt`] —— `export-wav` 成功回执的**逐字形状**。两个 GUI 导出判据
//! （`tests/gui_export_clipping.rs` / `tests/gui_export_limiter.rs`）都要重建整条回执
//! 做等值断言；形状只留一份，改字段时不会出现"一个文件跟着改、另一个忘改"。

// 每个测试目标用到的成员不同（有的只用 `answering_open`，有的还要 `answering_save`）
// ⇒ 未用到的不是死代码，是**另一个目标**的入口。
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use yeban_app::export_wav::WavExportReport;
use yeban_app::file_picker::{FilePicker, PickerRequest};

/// ⭐ `D-EX-1`：一条 `export-wav` **成功**回执的逐字形状（**不含** `clipping_note`）。
///
/// ## 为什么它在判据这一侧，还放在共享模块里
///
/// 宿主 `src/host.rs` 的 `fields` 拼装是**第一份**形状；判据必须能**独立**说出"应该
/// 长什么样"，否则它只是在打印宿主的话（那样连字段顺序写反都测不出来）。所以这里
/// 是**第二份** —— 不可避。
///
/// 但只允许有这一份第二份：`tests/gui_export_clipping.rs` 与
/// `tests/gui_export_limiter.rs` 各自都要重建整条回执，各写一份的话，改形状时会
/// 出现"一个文件跟着改、另一个忘改"的漂移（同 `ScriptedPicker` 的立项理由）。
///
/// ## 每个数字都来自报告，⛔ 没有一个是手写的
///
/// 值一律取自同一次运行里**直接调用** `export_wav` 得到的 [`WavExportReport`]
/// （`frames` / `digest` / `true_peak_dbtp` / `limiter_reductions` …）。绝对 `sha256`
/// 与绝对 dB 值都**不**钉常量（机器相关，第 313 条）。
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

    fn confirm_overwrite(&self, _path: &Path) -> bool {
        self.overwrite_calls.set(self.overwrite_calls.get() + 1);
        self.overwrite.get()
    }
}

/// 被测真二进制 `yeban-app` 的绝对路径 —— **运行期**解析（`T-ISS-MWWLLBW8`）。
///
/// ## 为什么不用编译期 `env!("CARGO_BIN_EXE_yeban-app")`
///
/// Cargo 会把 `CARGO_BIN_EXE_<bin>` 以环境变量形式传给编译测试目标的 rustc
/// （指向 `target/<profile>/<bin>`；真工具链下单独 `--test` 也能编过，与本次
/// 调用是否重编 bin 无关）。但盒子默认 PATH 是 rustup **垫片**：`cargo` /
/// `rustc` 都是 `/usr/local/bin` 下的垫片，垫片会吞掉带连字符的环境变量，
/// `CARGO_BIN_EXE_yeban-app` 到不了 rustc，编译期 `env!` 就炸 —— 同一棵树、
/// 同一 warm target、bin 已在盘上时实测：真工具链 `cargo check --test
/// midi_round_trip` 过，垫片 exit 101（`ISS-MWWLLBW8` 的复现就是垫片下跑
/// 出来的）。编译期写法等于把判据绑死在"真工具链"上。
///
/// 于是改运行期解析，两条路：
///
/// 1. 先读运行期 `std::env::var("CARGO_BIN_EXE_yeban-app")`（cargo 在跑测试
///    进程时也会注入它，真工具链下这条就够了）；
/// 2. 拿不到时回退到**测试可执行文件自身的路径**推导：测试二进制在
///    `target/<profile>/deps/<test>-<hash>`，它的父目录的父目录就是
///    `target/<profile>/`，真二进制就在那里 —— `cargo test` / `--release` /
///    自定义 `CARGO_TARGET_DIR` 都成立，垫片下运行期变量同样可能被吞时这条
///    兜底。
///
/// 两条路都拿不到**现成文件** ⇒ 响亮 panic（指明先 `cargo build -p yeban-app`
/// 构建一次），⛔ 不静默跳过、⛔ 不回退到一个不存在的路径。
#[must_use]
pub fn bin_path() -> PathBuf {
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_yeban-app") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return path;
        }
        // 变量在但文件不在（bin 被删了）：不静默用一个不存在的路径，继续走回退。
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
