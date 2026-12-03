//! ⭐ T-FIX-999：SFZ 装载报告面板（GUI 可见面）。
//!
//! # 本判据钉住什么
//!
//! 1. **坏 SFZ 打开后，面板出现对应告警行**：`pan=120` ⇒ `ClampedStaticValue`、
//!    `pan_oncc10=200` ⇒ `ClampedModulationDepth`、`foo=bar` ⇒ `UnknownOpcode`。
//!    这三条都必须从既有的 `SfzLoadReport` 走进 `ViewState` 与 Slint 属性；
//! 2. **空报告明确显示「无装载告警」**：已绑定采样器但文件干净时，`report-lines`
//!    是空串，界面不能显示空白（空白与「没绑定」无法区分）；
//! 3. **未绑定采样器显示「未绑定采样器」**：绑定状态由 `track-sfz-report-bound`
//!    独立表达，⛔ 不用空文本冒充。
//!
//! ⚠ 本判据**不**调用 `probe_instrument_samples` / `decode_sfz_plan`：面板读的是
//! `SfzLoadReport`（解析期报告），与 `bridge.rs` 的「UI 线程不许 probe」一致。
//!
//! # 红对照
//!
//! * 删掉 `SfzWarningsSummary::from_warnings` 里收 `warning_lines` 的那一臂 ⇒
//!   本判据第一段在 `contains("pan")` 处红；
//! * 删掉 `app.slint` → `left_panel.slint` 的 `sfz-report-lines` 接线（或把面板
//!   的 `for` 拆掉）⇒ `find_by_accessible_id("sfz-report-line-{i}")` 找不到节点，红。

use std::path::{Path, PathBuf};

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_model::{EntityId, SamplerBinding, YebanProjectV1};
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const WINDOW: Size = Size::new(1440, 900);

/// 九语「无装载告警」译文（源语言 zh-CN ＋ 八份 bundled `.po`）。
const NO_WARNING_LABELS: &[&str] = &[
    "无装载告警",
    "No load warnings",
    "Aucun avertissement de chargement",
    "Sin alertas de carga",
    "Nenhum aviso de carregamento",
    "読み込み警告なし",
    "로드 경고 없음",
    "Предупреждений загрузки нет",
    "Keine Ladehinweise",
];

/// 九语「未绑定采样器」译文。
const NO_SAMPLER_LABELS: &[&str] = &[
    "未绑定采样器",
    "No sampler bound",
    "Aucun échantillonneur lié",
    "Sin sampler vinculado",
    "Nenhum sampler vinculado",
    "サンプラー未接続",
    "샘플러 미연결",
    "Сэмплер не привязан",
    "Kein Sampler gebunden",
];

/// 临时夹具目录（`Drop` 删掉自己）。
struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-999-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建夹具目录");
        Self { dir }
    }

    fn write_sfz(&self, name: &str, body: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::write(&path, body).expect("写夹具 SFZ");
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 工程里那条带 MIDI 音符的非主总线轨（与 `sfz_sample_formats.rs` 同口径）。
fn midi_track_of(project: &YebanProjectV1) -> EntityId {
    *project
        .tracks
        .iter()
        .find(|(id, track)| {
            **id != project.master_bus_track_id
                && track.clips.values().any(|placement| {
                    project
                        .clip_pool
                        .get(&placement.clip_id)
                        .is_some_and(|entry| entry.content.notes().is_some())
                })
        })
        .map(|(id, _)| id)
        .expect("filled_project 必须有一条带 MIDI 音符的非主总线轨")
}

fn bind_sampler(project: &mut YebanProjectV1, track_id: EntityId, path: &Path) {
    project.tracks.get_mut(&track_id).expect("轨必须在").sampler = Some(SamplerBinding {
        note_octave_override: None,
        path: path.to_string_lossy().into_owned(),
    });
}

fn view_with_sampler(path: &Path) -> (ViewState, usize) {
    let mut project = yeban_model::samples::filled_project();
    let track_id = midi_track_of(&project);
    bind_sampler(&mut project, track_id, path);
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let row = view
        .track_ids()
        .iter()
        .position(|id| id == &track_id.to_canonical_string())
        .expect("绑定轨必须在投影里");
    (view, row)
}

/// 装窗口 ＋ 把投影灌进去（只走 `host::apply_view` 的公开入口）。
fn show(view: &ViewState) -> LivePort<MainWindow> {
    let scene = DemoScene::from_view(view);
    let mut port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();
    ui.set_show_left_inspector(true);
    ui.set_left_panel_tab("inspector".into());
    host::apply_view(ui, view, WINDOW.width as f32, 0.0);
    port.refresh_tree(None).expect("必须能抓控件树");
    port
}

/// 坏 SFZ ⇒ 面板出现钳位 / 未知 opcode 告警行。
#[test]
fn a_broken_sfz_shows_its_warnings_in_the_gui_panel() {
    let fixture = Fixture::new("broken");
    let sfz = fixture.write_sfz(
        "broken.sfz",
        "<region> sample=gone.wav key=60 pan=120 pan_oncc10=200 foo=bar\n",
    );
    let (view, row) = view_with_sampler(&sfz);

    let lines = view.track_sfz_report_lines();
    assert!(
        lines[row].contains("pan"),
        "钳位告警必须进面板源（pan=120 / pan_oncc10=200）：{:?}",
        lines[row]
    );
    assert!(
        lines[row].contains("foo"),
        "未知 opcode 必须进面板源（foo=bar）：{:?}",
        lines[row]
    );
    assert!(
        view.track_sfz_report_issues()[row],
        "有告警时警示位必须为真"
    );

    let port = show(&view);
    let ui = port.ui();
    find_by_accessible_id(ui, "sfz-load-report-panel").expect("坏 SFZ 下面板必须出现在控件树里");
    let line = find_by_accessible_id(ui, &format!("sfz-report-line-{row}"))
        .expect("绑定轨必须有告警行节点");
    let label = line
        .accessible_label()
        .map_or_else(String::new, |text| text.to_string());
    assert!(
        label.contains("pan") && label.contains("foo"),
        "面板行必须逐字显示告警：{label:?}"
    );
}

/// 干净 SFZ ⇒ 已绑定轨明确显示「无装载告警」，⛔ 不显示空白。
#[test]
fn a_clean_sfz_shows_the_empty_state_in_the_gui_panel() {
    let fixture = Fixture::new("clean");
    let sfz = fixture.write_sfz("clean.sfz", "<region> sample=gone.wav key=60\n");
    let (view, row) = view_with_sampler(&sfz);
    assert!(
        view.track_sfz_report_lines()[row].is_empty(),
        "干净文件不得编造告警行"
    );
    assert!(!view.track_sfz_report_issues()[row], "干净文件不得亮警示位");

    let port = show(&view);
    let ui = port.ui();
    find_by_accessible_id(ui, "sfz-load-report-panel").expect("干净文件下面板也必须存在");
    let line = find_by_accessible_id(ui, &format!("sfz-report-line-{row}"))
        .expect("每条轨都必须有报告行节点");
    let label = line
        .accessible_label()
        .map_or_else(String::new, |text| text.to_string());
    assert!(
        NO_WARNING_LABELS.contains(&label.as_str()),
        "空报告必须明确写出来（当前界面语言下应是九语之一），⛔ 不能是空白：{label:?}"
    );
}

/// 未绑定轨 ⇒ 面板明确显示「未绑定采样器」，与「已装载且干净」分开。
#[test]
fn an_unbound_track_says_no_sampler_bound() {
    let fixture = Fixture::new("unbound");
    let sfz = fixture.write_sfz("clean.sfz", "<region> sample=gone.wav key=60\n");
    let (view, row) = view_with_sampler(&sfz);
    let unbound = view
        .track_sfz_report_bound()
        .iter()
        .position(|bound| !bound)
        .expect("filled_project 必须还有未绑定轨");
    assert_ne!(unbound, row);

    let port = show(&view);
    let ui = port.ui();
    let line = find_by_accessible_id(ui, &format!("sfz-report-line-{unbound}"))
        .expect("未绑定轨也必须有报告行节点");
    let label = line
        .accessible_label()
        .map_or_else(String::new, |text| text.to_string());
    assert!(
        NO_SAMPLER_LABELS.contains(&label.as_str()),
        "未绑定轨必须明确写出来（当前界面语言下应是九语之一）：{label:?}"
    );
}
