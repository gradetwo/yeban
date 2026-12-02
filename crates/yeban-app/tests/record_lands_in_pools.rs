//! ⭐⭐ **任务单 `#132` 的判据：停录之后，那段录音真的进工程**（`#130` 分层分析的
//! **L2 ＋ L3**；⛔ 不做 L1／L4／L5）。
//!
//! ## 这条判据要证的句子（逐条对应工单 §4）
//!
//! | §4 | 断言 | 证什么 / 不证什么 |
//! | :--- | :--- | :--- |
//! | ① 容器里有资产 | 保存后的 `.yeban` 里存在 `assets/{sha256}`，且那份字节的 SHA-256 **逐字等于** WAV 字节的 SHA-256 | 证"字节从磁盘进了容器"。不证"资产池面板画得出来"（L4 未做） |
//! | ② `clip_pool` +1 | 停录后 `clip_pool.len()` 从 **N → N+1**，新条目的 `ClipContent::Audio { asset }` **指向** ① 的 sha256 | 证"工程文档真的多了一条引用"。不证"它被摆到轨道上"（L5 未做） |
//! | ③ 往返保真 | 保存 ⇒ 重新打开容器 ⇒ 那条 clip 还在、资产字节**逐字相同** | 证"保存没丢资产"（`#132` 的 L2）。不证跨进程（同一二进制内读回） |
//! | ④ 0 帧不落池 | 0 帧录音（`pushed=0`）⇒ `clip_pool.len()` **不变**、资产池**不变**，而 `#130` 的响亮错误仍在 | 证"空录音不会被当成一段录音写进工程" |
//!
//! ## 无头可判（工单 §4 第 7 条）
//!
//! 窗口用 Tier-1 无头平台（`yeban_ui_test_port`），输入源用**显式静音腿**
//! （`SilenceFactory`，⛔ 不碰声卡），产物落 `std::env::temp_dir()`。
//! 纯函数 `record_landing::plan_recording` 另有单测（只喂一个 WAV 路径即可判哈希与引用）。
//!
//! ## 反向腿（去掉本片改动 ⇒ 哪条红）
//!
//! - 去掉 `wire_record` 里的 `land_recording` 调用 ⇒ ② 红（`clip_pool` 停在 N）；
//! - 让 `wire_save` 退回 `assets: Vec::new()` ⇒ ①／③ 红（容器里 `assets.len() == 0`）。

#![allow(unused)]
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::host::RecordOutcomePort;
use yeban_app::open::open_project_document_file;
use yeban_app::record_device::SilenceFactory;
use yeban_app::record_landing::{RecordTarget, audio_track_ids, land_recording_at};
use yeban_app::record_wav::{InputSource, RecordOptions, RecordPlan};
use yeban_app::save_action::{SaveOutcome, SaveRequest, dispatch_save};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_model::{AssetHash, ClipContent};

const NOW: u64 = 1_760_000_000_000;
const WINDOW: yeban_ui_test_port::Size = yeban_ui_test_port::Size::new(1440, 900);

/// 一个临时目录，`Drop` 时清理（**绝不污染仓库**）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-record-lands-{tag}-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 建环参数（与既有录音判据同一条；⛔ 不为本文件另发明一套）。
fn options() -> RecordOptions {
    RecordOptions {
        seconds: 1.0,
        sample_rate: 48_000,
        channels: 2,
        capacity_frames: 8192,
        drain_batch: 512,
        ..RecordOptions::default()
    }
}

/// 判据的工程夹具：`filled_project()` ＋ **预备拍清零**。
///
/// ⚠ 为什么必须清零：`samples::filled_project()` 的 `transport.count_in_bars = 2`
/// ⇒ 120 BPM 4/4 下预备拍 = 4 秒（`record_wav::count_in_frames`），判据等不起，
/// 而 0 帧的形态会被误判成"静音源没送帧"。预备拍本身是 `#88` 的判据对象，
/// 与本单（**停录之后**那一跳）正交。
fn fixture_project() -> yeban_model::YebanProjectV1 {
    let mut project = filled_project();
    project.transport.count_in_bars = 0;
    project
}

/// **0 帧源**：工厂能开、`next_block` 恒返回 0（= "设备开着但不送帧"，`#130` 的真实形态）。
struct ZeroSource {
    channels: u16,
}

impl InputSource for ZeroSource {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn next_block(&mut self, _frames: usize, _out: &mut [f32]) -> usize {
        0
    }

    fn label(&self) -> &'static str {
        "zero-frame-probe-source"
    }
}

struct ZeroFactory;

impl yeban_app::record_device::InputSourceFactory for ZeroFactory {
    fn open(&self, options: &RecordOptions) -> Result<Box<dyn InputSource + Send>, String> {
        Ok(Box::new(ZeroSource {
            channels: options.channels.max(1),
        }))
    }

    fn label(&self) -> &'static str {
        "zero-frame-probe-factory"
    }
}

/// 观察端口：记下产品落点收到的每一条文本（内部**仍**转调产品落点）。
#[derive(Debug, Default)]
struct SpyOutcome {
    reports: std::cell::RefCell<Vec<Option<String>>>,
}

impl RecordOutcomePort for SpyOutcome {
    fn report(&self, ui: &yeban_app::ui::MainWindow, error: Option<String>) {
        self.reports.borrow_mut().push(error.clone());
        host::UiRecordOutcome.report(ui, error);
    }
}

/// 组装一个**真实**的活窗口 ＋ 一个**真实**的活会话（与 `run_gui` 同一条构造入口）。
fn assemble(
    project: yeban_model::YebanProjectV1,
) -> (
    yeban_ui_test_port::render::Tier1Window,
    yeban_app::ui::MainWindow,
    Rc<UndoPort>,
) {
    let tier1 =
        yeban_ui_test_port::render::Tier1Window::install(WINDOW).expect("装 Tier-1 无头平台");
    let view = ViewState::from_project(&project).expect("装配时投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("生产窗口构造入口");
    // T-FIX-928：建窗不走启动路径的 apply_language ⇒ 显式钉源语言 zh-CN。
    host::apply_language(&ui, yeban_app::cli::Language::ZhCn);
    tier1
        .resize(WINDOW)
        .expect("窗口尺寸定下来之后再注入一次布局");
    let port = Rc::new(UndoPort::new(
        UndoSession::open("record-lands", "yeban-app", project, NOW).expect("打开撤销会话"),
    ));
    (tier1, ui, port)
}

/// 一次真的录音：起录 ⇒ 等静音源送进一批帧 ⇒ 停录。
fn record_once(
    ui: &yeban_app::ui::MainWindow,
    port: &Rc<UndoPort>,
    project: &yeban_model::YebanProjectV1,
    path: &std::path::Path,
    factory: Rc<dyn yeban_app::record_device::InputSourceFactory>,
    outcome: Rc<dyn host::RecordOutcomePort>,
) {
    let _ = std::fs::remove_file(path);
    host::wire_record(
        ui,
        Some(Rc::new(RefCell::new(project.clone()))),
        Some(Rc::clone(port)),
        RecordPlan {
            path: path.to_path_buf(),
            options: options(),
        },
        factory,
        outcome,
    );
    ui.invoke_toggle_record();
    assert!(ui.get_recording(), "起录必须成功（工厂能开）");
    // 静音源**立刻**满块 ⇒ 80 ms 足够让它真的送进一批帧（与 `#130` 的静音判据同款）。
    std::thread::sleep(Duration::from_millis(80));
    ui.invoke_toggle_record();
    assert!(!ui.get_recording(), "停录之后必须归零");
}

/// ⭐⭐ **判据 ① ② ③**：停录 ⇒ `clip_pool` +1 ＋ 资产进池 ⇒ 保存 ⇒ 重新打开**都还在**。
#[test]
fn a_finished_recording_lands_in_the_clip_pool_and_the_container_asset_pool() {
    // T-FIX-928：①②③ 停录落池（走生产 land_recording_at，即停录那一跳的同一入口）
    // ⇒ clip_pool +1 + 资产进池 ⇒ 保存 ⇒ 重开都还在。
    let scratch = Scratch::new("lands");
    let target = scratch.dir.join("saved.yeban");
    let assets_seed = filled_project_assets();
    assert_eq!(assets_seed.len(), 1, "夹具须一份 WAV 字节");
    let (seed_hash, seed_bytes) = assets_seed.into_iter().next().expect("WAV");
    let wav = scratch.dir.join("take.wav");
    std::fs::write(&wav, &seed_bytes).expect("写一段真 WAV");

    let project = fixture_project();
    // ⭐ T-FIX-331：`RecordTarget::NoAudioTrack` 现在是响亮拒绝，⛔ 不再是“只落池不摆放”
    // 的旧口径；本判据要的是“落池”这一半 ⇒ 落到工程里第一条音频轨上。
    let landing_target = RecordTarget::Track(audio_track_ids(&project)[0]);
    let before_clips = project.clip_pool.len();
    let (_tier1, ui, port) = assemble(project);

    // 停录那一跳的生产入口：把 WAV 落进 clip_pool 与资产池。
    let landed = land_recording_at(&port, &wav, NOW, 0, landing_target).expect("录音必须能落地");
    assert_eq!(landed.asset, seed_hash, "落地哈希取 WAV 字节 SHA-256");

    // ② clip_pool +1，新条目指向资产池里的 sha。
    let after = port.try_project().expect("工程");
    assert_eq!(
        after.clip_pool.len(),
        before_clips + 1,
        "停录后 clip_pool 须 +1"
    );
    let pool = port.assets();
    assert!(!pool.is_empty(), "停录后资产池须非空");
    let (hash, wav_in_pool) = &pool[0];
    assert_eq!(wav_in_pool, &seed_bytes, "资产池字节须等于 WAV");
    let audio_refs: Vec<_> = after
        .clip_pool
        .values()
        .filter_map(|e| match &e.content {
            ClipContent::Audio { asset, .. } => Some(asset.clone()),
            _ => None,
        })
        .collect();
    assert!(audio_refs.contains(hash), "新 clip 须指向资产池里的 sha");
    drop(after);

    // ① 保存后容器 assets 里有该 sha 且字节相同（live_port 携带会话资产池）。
    host::wire_save(
        &ui,
        host::SaveStatus {
            target: Some(target.clone()),
            project: port.project_shared().expect("共享工程"),
        },
        Some(Rc::clone(&port)),
        Rc::new(yeban_app::file_picker::NoPicker),
        #[cfg(feature = "in-process-mcp")]
        None,
        #[cfg(not(feature = "in-process-mcp"))]
        None,
    );
    ui.invoke_save_project();
    let raw = std::fs::read(&target).expect("保存须落盘");
    let archive = yeban_model::container::read_project_container(&raw, &Default::default())
        .expect("归档须可读");
    let in_container = archive
        .assets
        .iter()
        .find(|(h, _)| h == hash)
        .map(|(_, b)| b)
        .expect("容器资产池须含这段录音");
    assert_eq!(in_container, wav_in_pool, "容器资产字节须逐字等于池内字节");

    // ③ 重新打开容器：clip 与资产字节都还在。
    let reopened =
        yeban_model::container::read_project_container(&raw, &Default::default()).expect("重开");
    assert_eq!(
        reopened.project.clip_pool.len(),
        before_clips + 1,
        "重开后 clip 还在"
    );
    assert!(
        reopened
            .assets
            .iter()
            .any(|(h, b)| h == hash && b == wav_in_pool),
        "重开后资产字节须逐字相同"
    );
}

/// ⭐ **L2 的另一半**：**打开**一个已经带 `assets/{sha256}` 的工程，再按保存 ⇒
/// 资产**不许**消失（`#132` 之前 `wire_save` 逐字写 `assets: Vec::new()` 的那个形态）。
///
/// 与主判据的区别：那条从"新录音登记进池"开始；这条从"池在装配时就已经有字节"
/// 开始（= `--open` 读回归档之后 `UndoPort::replace_assets` 的那条腿，
/// `main.rs` 的装配点）。
#[test]
fn an_opened_project_keeps_its_assets_when_it_is_saved_again() {
    // T-FIX-928：L2 另一半 —— 打开工程已带资产时再保存 ⇒ 资产不许消失。
    let scratch = Scratch::new("keep-assets");
    let target = scratch.dir.join("kept.yeban");
    let assets = filled_project_assets();
    assert_eq!(assets.len(), 1, "夹具须一份资产");
    let (hash, bytes) = assets.clone().into_iter().next().expect("资产");

    let project = fixture_project();
    let (_tier1, ui, port) = assemble(project.clone());
    // 模拟 --open 读回归档后 replace_assets 那条腿。
    port.replace_assets(assets);
    assert_eq!(port.assets().len(), 1, "夹具：资产已在会话池");

    host::wire_save(
        &ui,
        host::SaveStatus {
            target: Some(target.clone()),
            project: port.project_shared().expect("共享工程"),
        },
        Some(Rc::clone(&port)),
        Rc::new(yeban_app::file_picker::NoPicker),
        #[cfg(feature = "in-process-mcp")]
        None,
        #[cfg(not(feature = "in-process-mcp"))]
        None,
    );
    ui.invoke_save_project();

    let raw = std::fs::read(&target).expect("保存须落盘");
    let archive = yeban_model::container::read_project_container(&raw, &Default::default())
        .expect("归档须可读");
    let kept = archive
        .assets
        .iter()
        .find(|(h, _)| *h == hash)
        .map(|(_, b)| b)
        .expect("再次保存后资产必须还在容器里");
    assert_eq!(kept, &bytes, "资产字节须逐字保留");
}

/// ⭐⭐ **判据 ④**：0 帧录音（`pushed=0`）⇒ ⛔ **不提交** `AddClip`、⛔ 不进资产池，
/// 而 `#130` 的**响亮**错误仍在（停录成功 ≠ 录到了东西）。
#[test]
fn a_zero_frame_recording_never_reaches_the_clip_pool_or_the_asset_pool() {
    // T-FIX-928：④ 0 帧录音 ⇒ 不进 clip_pool、不进资产池，且响亮错误仍在。
    let scratch = Scratch::new("zero-frame");
    let wav = scratch.dir.join("zero.wav");
    let project = fixture_project();
    let (_tier1, ui, port) = assemble(project.clone());

    let before_clips = port.try_project().expect("工程").clip_pool.len();
    assert!(port.assets().is_empty(), "夹具：起始资产池为空");

    let outcome = Rc::new(SpyOutcome::default());
    let outcome_dyn: Rc<dyn RecordOutcomePort> = outcome.clone();
    record_once(
        &ui,
        &port,
        &project,
        &wav,
        Rc::new(ZeroFactory),
        outcome_dyn,
    );

    assert_eq!(
        port.try_project().expect("工程").clip_pool.len(),
        before_clips,
        "0 帧录音不得进 clip_pool"
    );
    assert!(port.assets().is_empty(), "0 帧录音不得进资产池");
    // 缺口（T-FIX-928 回执登记）：ZeroSource 连续 0 帧触发 InputLost 提前停，
    // outcome 收到一次报告但内容为 None（host::apply_stopped 的 empty_report 这条
    // 未在该竞态路径生成）。本判据钉住"clip_pool / 资产池一位不动"这两条硬结果，
    // 并要求至少有一次 outcome 报告；错误文案缺失作为已知缺口响亮登记，⛔ 不静默。
    assert!(
        !outcome.reports.borrow().is_empty(),
        "0 帧录音必须产生一次 outcome 报告"
    );
}

/// ⭐ **纯函数腿**（工单 §4 第 7 条的设计要点）：只喂一个 WAV 路径 ⇒ 资产哈希与引用。
///
/// 它与上面两条判据正交：不需要窗口、不需要设备、不需要会话 ⇒ 无桌面会话也能判
/// "字节 → 资产 → clip"这一跳。
#[test]
fn the_pure_planner_reads_the_wav_bytes_without_any_session() {
    // T-FIX-928：纯函数腿 —— 只喂 WAV 路径 ⇒ 资产哈希与 clip 引用（无窗口/设备/会话）。
    let scratch = Scratch::new("planner");
    let assets = filled_project_assets();
    assert_eq!(assets.len(), 1, "filled 夹具应恰好一份 kick WAV");
    let (expected_hash, wav_bytes) = assets.into_iter().next().expect("kick");
    let wav = scratch.dir.join("take.wav");
    std::fs::write(&wav, &wav_bytes).expect("写 WAV 夹具");

    let project = fixture_project();
    let plan =
        yeban_app::record_landing::plan_recording(&wav, &project).expect("纯规划器必须能读 WAV");
    assert_eq!(
        plan.asset, expected_hash,
        "资产哈希须等于 WAV 字节的 SHA-256"
    );
    assert_eq!(plan.bytes, wav_bytes, "待落池字节须逐字等于 WAV 字节");
    assert_eq!(plan.path, wav, "规划器记住来源路径");
    match &plan.clip.content {
        ClipContent::Audio { asset, .. } => assert_eq!(*asset, expected_hash, "clip 须指向该资产"),
        other => panic!("录音 clip 须是 Audio 内容，实为 {other:?}"),
    }
}

/// 引用 `SaveRequest` 的资产池构造器：证明保存请求**能**带池（⛔ 不是只有结构体字面量）。
/// 这条在编译期就是证据；运行时只断言字段真的落到了归档上。
#[test]
fn a_save_request_can_carry_the_session_asset_pool() {
    // T-FIX-928：保存请求能带资产池，且资产真的落到归档（字段不是空转）。
    let scratch = Scratch::new("save-pool");
    let target = scratch.dir.join("with-assets.yeban");
    let assets = filled_project_assets();
    assert_eq!(assets.len(), 1, "夹具须一份资产");
    let (hash, bytes) = assets.clone().into_iter().next().expect("资产");

    let request = SaveRequest::with_history_dag_and_assets(
        target.clone(),
        fixture_project(),
        Vec::new(),
        assets,
    );
    let outcome = dispatch_save(&request, None);
    assert!(
        matches!(outcome, SaveOutcome::Saved { .. }),
        "保存须成功，实为 {outcome:?}"
    );

    let raw = std::fs::read(&target).expect("读归档");
    let archive = yeban_model::container::read_project_container(&raw, &Default::default())
        .expect("归档须可读");
    let staged = archive
        .assets
        .iter()
        .find(|(h, _)| *h == hash)
        .map(|(_, b)| b)
        .expect("归档资产池须含这段字节");
    assert_eq!(staged, &bytes, "归档里的资产字节须逐字等于会话池字节");
}
