//! 帮助系统状态：新手引导的「不再显示 / 已完成」与教学课程的完成进度。

use std::collections::BTreeMap;
use std::path::PathBuf;

/// 状态格式版本。本线写 `1`；读到更高版本按未知处理（回默认，不覆盖）。
pub const HELP_STATE_VERSION: u32 = 1;

/// 旧状态目录名（与 `local_config` / MCP 令牌目录同为 `~/.yeban`）。
pub const HELP_STATE_DIR_NAME: &str = ".yeban";

/// 旧状态文件名。
pub const HELP_STATE_FILE_NAME: &str = "onboarding.json";

/// 旧文件路径覆盖环境变量（仅折入测试用，见模块文档）。
pub const HELP_STATE_PATH_ENV: &str = "YEBAN_ONBOARDING_FILE";

/// 一节课的持久化进度。
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LessonProgress {
    /// 已通过判定的步数（只由判定通过推进，见 `lessons::evaluate`）。
    #[serde(default)]
    pub steps_done: u32,
    /// 整节课是否已完成。
    #[serde(default)]
    pub finished: bool,
}

/// 正在进行中的一节课（判定基准随它一起持久化：关掉面板 / 重启应用，
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveLesson {
    /// 课程 id（`lessons::CATALOG` 里的 id）。
    pub lesson_id: String,
    /// 开课那一刻工程里已有的轨道 id 集合（规范文本形式）。
    #[serde(default)]
    pub baseline_track_ids: Vec<String>,
    /// 当前步序号（0 起）。
    #[serde(default)]
    pub current_step: u32,
}

/// 帮助系统的全部持久化状态。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelpState {
    /// 格式版本，见 [`HELP_STATE_VERSION`]。
    pub version: u32,
    /// 用户在引导里点过「不再显示」。
    #[serde(default)]
    pub onboarding_dismissed: bool,
    /// 用户完整走完过一遍引导。
    #[serde(default)]
    pub onboarding_finished: bool,
    /// 逐课进度，键 = 课程 id。
    #[serde(default)]
    pub lessons: BTreeMap<String, LessonProgress>,
    /// 进行中的课程（同一时刻至多一节）。
    #[serde(default)]
    pub active_lesson: Option<ActiveLesson>,
}

impl Default for HelpState {
    fn default() -> Self {
        Self {
            version: HELP_STATE_VERSION,
            onboarding_dismissed: false,
            onboarding_finished: false,
            lessons: BTreeMap::new(),
            active_lesson: None,
        }
    }
}

impl HelpState {
    /// 首次启动是否应自动弹出引导：没被「不再显示」关掉、也没走完过。
    #[must_use]
    pub fn should_auto_show_onboarding(&self) -> bool {
        !self.onboarding_dismissed && !self.onboarding_finished
    }

    /// 某节课的进度（没开始过 ⇒ 零进度）。
    #[must_use]
    pub fn lesson_progress(&self, lesson_id: &str) -> LessonProgress {
        self.lessons.get(lesson_id).cloned().unwrap_or_default()
    }
}

/// 状态存储的错误面。读不到 / 解析失败**不**是错误（见 [`load`] 的回退
#[derive(Debug)]
pub enum HelpStateError {
    /// 家目录不可知（`HOME` 与 `USERPROFILE` 都没有）。
    HomeUnknown,
    /// 落盘 IO 失败。
    Io(std::io::Error),
    /// 序列化失败（结构上不应发生，留作响亮失败面）。
    Serialize(serde_json::Error),
}

impl std::fmt::Display for HelpStateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HomeUnknown => write!(f, "无法确定用户家目录，帮助状态不落盘"),
            Self::Io(error) => write!(f, "帮助状态落盘失败：{error}"),
            Self::Serialize(error) => write!(f, "帮助状态序列化失败：{error}"),
        }
    }
}

impl std::error::Error for HelpStateError {}

/// 旧独立状态文件路径：环境变量覆盖优先，其次 `~/.yeban/onboarding.json`。
pub fn state_path() -> Result<PathBuf, HelpStateError> {
    if let Some(path) = std::env::var_os(HELP_STATE_PATH_ENV)
        && !path.is_empty()
    {
        return Ok(PathBuf::from(path));
    }
    let home = home_dir().ok_or(HelpStateError::HomeUnknown)?;
    Ok(home.join(HELP_STATE_DIR_NAME).join(HELP_STATE_FILE_NAME))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .map(PathBuf::from)
}

/// 从旧独立文件读状态（折入专用）：文件不存在 / 内容损坏 / 版本更高 ⇒
#[must_use]
fn load_legacy_file(path: &std::path::Path) -> HelpState {
    let text = ok_or_return!(std::fs::read_to_string(path), HelpState::default());
    match serde_json::from_str::<HelpState>(&text) {
        Ok(state) if state.version <= HELP_STATE_VERSION => state,
        _ => HelpState::default(),
    }
}

/// 旧文件状态的折入口径（纯函数）：settings 里已有非默认状态时以
#[must_use]
pub fn fold_legacy_state(current: &HelpState, legacy: &HelpState) -> HelpState {
    if *current != HelpState::default() {
        current.clone()
    } else {
        legacy.clone()
    }
}

/// 从 settings 文件读帮助状态。文件不存在 / 解析失败 ⇒ 默认状态
#[must_use]
pub fn load_from(path: &std::path::Path) -> HelpState {
    crate::settings::load_from(path).help
}

/// 读当前生效的帮助状态：settings 文件的 `help` 键为准；settings 里还
#[must_use]
pub fn load() -> HelpState {
    let settings = crate::settings::load();
    if settings.help != HelpState::default() {
        return settings.help;
    }
    let legacy_path = ok_or_return!(state_path(), settings.help);
    let folded = fold_legacy_state(&settings.help, &load_legacy_file(&legacy_path));
    if folded != settings.help
        && let Err(error) = crate::settings::update(|settings| settings.help = folded.clone())
    {
        crate::settings::record_save_failure(
            crate::settings::SaveFailureSubject::HelpStateFold,
            &error,
        );
    }
    folded
}

/// 把帮助状态写到 settings 文件（读-改-写：先读出现有设置，保住语言 /
pub fn save_to(path: &std::path::Path, state: &HelpState) -> Result<(), HelpStateError> {
    crate::settings::update_at(path, |settings| settings.help = state.clone())
        .map(|_| ())
        .map_err(HelpStateError::Io)
}

/// 写当前生效的 settings 文件里的帮助状态（读-改-写，见 [`save_to`]）。
pub fn save(state: &HelpState) -> Result<(), HelpStateError> {
    crate::settings::update(|settings| settings.help = state.clone())
        .map(|_| ())
        .map_err(HelpStateError::Io)
}

/// 异步写入当前生效的帮助状态（立即刷新设置缓存并后台串行落盘）。
pub fn save_async(state: &HelpState) {
    crate::settings::save_help_async(state.clone());
}
