//! 轨道色标在「保存重开 / 另存为 / 模板打开」三条路径上的保真判据（T-FIX-2003922）。
//!
//! # 本文件钉住什么
//!
//! 任务：核轨道颜色在保存重开、另存为与模板打开后是否一致。三条路径在**用户可见的
//! 界面**上其实是同一条链的两端 —— 模型 `TrackV3::color`（落盘形态，`Option<String>`）
//! 经投影层 [`ViewState`] 解析成 `RgbColor` + `#RRGGBB` 标签后才进 `.slint`。因此
//! "颜色一致"必须**两侧都钉**：
//!
//! | 层 | 判据 | 失败时用户看到什么 |
//! | :--- | :--- | :--- |
//! | 落盘保真 | 逐轨比较 `TrackV3::color` 的**原始字符串** | 重开后色标变成主题默认色 |
//! | 界面投影 | 逐轨比较 `track_colors()` / `track_color_labels()` | 文件里对、屏幕上错 |
//! | 写入幂等 | 保存 → 重开 → 再保存的容器字节逐字节相同 | 每次保存都改文件（无谓 diff） |
//!
//! 三条落盘路径各有一条判据：`save_archive_file`（保存 / CLI `--save-as`）、
//! `save_new_archive_file`（另存为）、`templates::save_template_archive`（模板）。
//! 全部走**公开入口**，⛔ 不直调容器写出面 —— 判据要能抓住"入口换了"这类漂移。
//!
//! # 为什么比较原始字符串而不是 RGB
//!
//! 投影层对**非法**色值做回退（[`yeban_app::bridge::track_color_or_default`]），所以
//! "RGB 相同"允许"文件里的色值已经坏了、只是恰好都回退到默认色"这种假通过。落盘保真
//! 的判据必须是字节级：`#FF8800` 回来还得是 `#FF8800`（大小写也一致）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use yeban_app::bridge::ViewState;
use yeban_app::open::{ProjectOpenOptions, open_project_document_file};
use yeban_app::save::{save_archive_file, save_new_archive_file};
use yeban_app::templates::save_template_archive;
use yeban_model::container::ProjectArchive;
use yeban_model::project::YebanProjectV1;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-track-color-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    dir
}

/// 规范样本工程的归档形态。
///
/// 样本带 Audio 片段 ⇒ 资产池必须同源带上，否则保存入口按「有片段没字节」响亮拒绝
/// （`SaveError::MissingAsset`）—— 那是保存门的正确行为，不是本判据要碰的东西。
fn sample_archive() -> ProjectArchive {
    ProjectArchive {
        project: yeban_model::samples::filled_project(),
        history_dag: Vec::new(),
        proposals: None,
        assets: yeban_model::samples::filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    }
}

fn open(path: &Path) -> ProjectArchive {
    open_project_document_file(path, &ProjectOpenOptions::default())
        .unwrap_or_else(|error| panic!("打开 `{}` 失败: {error}", path.display()))
        .archive
}

/// 逐轨色标快照：`track_id -> Option<color>`（含 `None` —— 默认色也是一等状态）。
fn colors(project: &YebanProjectV1) -> BTreeMap<String, Option<String>> {
    project
        .tracks
        .iter()
        .map(|(id, track)| (id.to_string(), track.color.clone()))
        .collect()
}

/// 界面侧的色标读数：逐轨 `(RGB 三元组, #RRGGBB 标签)`。
fn painted(project: &YebanProjectV1) -> Vec<(String, String)> {
    let view = ViewState::from_project(project).expect("工程投影");
    view.track_colors()
        .into_iter()
        .zip(view.track_color_labels())
        .map(|(rgb, label)| {
            (
                format!("{:02x}{:02x}{:02x}", rgb.red, rgb.green, rgb.blue),
                label,
            )
        })
        .collect()
}

/// 前提核对：规范样本工程里确实存在**非默认**色标（否则下面每条判据都是空转）。
#[test]
fn sample_project_carries_non_default_track_colors() {
    let with_color = colors(&sample_archive().project)
        .into_iter()
        .filter(|(_, color)| color.is_some())
        .count();
    assert!(
        with_color > 0,
        "规范样本工程必须至少有一条带色标的轨，否则本文件的判据全是空转"
    );
}

#[test]
fn save_and_reopen_preserves_track_colors() {
    let dir = temp_dir("save-reopen");
    let path = dir.join("proj.yeban");
    let archive = sample_archive();
    let want = colors(&archive.project);
    save_archive_file(&archive, &path).expect("保存");
    let got = colors(&open(&path).project);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got, want, "保存重开后轨道色标必须逐轨一致（原始字符串）");
}

#[test]
fn save_as_preserves_track_colors() {
    let dir = temp_dir("save-as");
    let first = dir.join("a.yeban");
    let second = dir.join("b.yeban");
    let archive = sample_archive();
    let want = colors(&archive.project);
    save_archive_file(&archive, &first).expect("首次保存");
    // 另存为：按公开入口打开第一份，再写到新落点（与 CLI `--save-as` 同一条路）。
    save_new_archive_file(&open(&first), &second).expect("另存为");
    let got = colors(&open(&second).project);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got, want, "另存为后轨道色标必须逐轨一致（原始字符串）");
}

#[test]
fn template_save_and_open_preserves_track_colors() {
    // 用户模板根必须位于用户主目录下（`validate_user_template_root` 的硬约束），
    // 因此在主目录下开一个可回收的临时根，⛔ 不用 /tmp。
    let home = yeban_model::preset::user_home_dir().expect("解析用户主目录");
    let user_root = home.join(format!(
        ".yeban-track-color-template-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&user_root);
    let archive = sample_archive();
    let want = colors(&archive.project);
    let report = save_template_archive(&user_root, "电子", "Amapiano", "色标模板", &archive, false)
        .expect("另存为模板");
    let got = colors(&open(&report.path).project);
    let _ = std::fs::remove_dir_all(&user_root);
    assert_eq!(got, want, "模板打开后轨道色标必须逐轨一致（原始字符串）");
}

/// 界面侧一致性：重开后的**投影**（颜色值 + 标签）必须与保存前一模一样。
///
/// 这一条与落盘判据不重复：`track_color_labels()` 会把 `#FF8800` / `22aa88` / `#abc`
/// 都规范化成 `#rrggbb` 小写形态，任何一处规范化走偏都只在**这一层**可见。
#[test]
fn reopened_project_paints_the_same_colors() {
    let dir = temp_dir("paint");
    let path = dir.join("proj.yeban");
    let archive = sample_archive();
    let want = painted(&archive.project);
    save_archive_file(&archive, &path).expect("保存");
    let got = painted(&open(&path).project);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got, want, "重开后界面投影的颜色与标签必须逐轨一致");
}

/// 写入幂等：保存 → 重开 → 再保存，容器字节必须逐字节相同。
///
/// 色标若在装载期被规范化（大小写、补 `#`、短写展开）却不回写原值，这里会红 ——
/// 那正是"用户什么都没改、文件却每次保存都在变"的形态。
#[test]
fn reopen_resave_is_byte_identical() {
    let dir = temp_dir("idempotent");
    let first = dir.join("a.yeban");
    let second = dir.join("b.yeban");
    save_archive_file(&sample_archive(), &first).expect("首次保存");
    save_archive_file(&open(&first), &second).expect("重开后再保存");
    let a = std::fs::read(&first).expect("读第一份");
    let b = std::fs::read(&second).expect("读第二份");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(a.len(), b.len(), "两次保存的字节数必须一致");
    assert!(a == b, "重开再保存必须逐字节相同（色标等字段不得被改写）");
}

/// 非规范色值形态必须**逐字节原样**回来。
///
/// 落盘层是纯透传（`TrackV3::color` 是 `Option<String>`，容器层不解释色值），任何
/// 一处"顺手规范化"（去空格、补 `#`、短写展开、大小写折叠、非法值清成 `None`）都会
/// 在用户看不出原因的情况下改掉工程文件。这里逐个形态钉住 —— 包括**非法值**：
/// 回退到默认色是**投影层**的事（`track_color_or_default`），⛔ 不是落盘层的事。
#[test]
fn non_canonical_color_forms_round_trip_verbatim() {
    let forms = [
        "#FF8800",
        "#ff8800",
        "22aa88",
        "#abc",
        "  #ff8800  ",
        "not-a-color",
        "",
    ];
    for (index, form) in forms.iter().enumerate() {
        let dir = temp_dir(&format!("form-{index}"));
        let path = dir.join("p.yeban");
        let mut archive = sample_archive();
        let master = archive.project.master_bus_track_id;
        let track_id = archive
            .project
            .tracks
            .keys()
            .copied()
            .find(|id| *id != master)
            .expect("样本工程至少有一条非主总线轨");
        archive
            .project
            .tracks
            .get_mut(&track_id)
            .expect("刚取到的轨")
            .color = Some((*form).to_owned());
        save_archive_file(&archive, &path).expect("保存");
        let got = open(&path)
            .project
            .tracks
            .get(&track_id)
            .expect("重开后同一条轨")
            .color
            .clone();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            got.as_deref(),
            Some(*form),
            "形态 `{form}` 未被原样保留（落盘层不得规范化色值），实际 {got:?}"
        );
    }
}
