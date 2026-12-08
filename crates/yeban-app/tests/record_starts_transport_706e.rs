//! ⭐⭐ **T-ISS-MX6IZQJT 的判据：停止状态下起录必须启动走带。**
//!
//! ## 它补的是哪一格
//!
//! 修前：`RecordControl::toggle` 的起录分支只调 `recorder.start_with_factory(...)`，
//! 只有 `count_in_ticks > 0` 才 `arm_count_in`（那里才启动走带）。工程
//! `transport.count_in_bars = 0`（默认）⇒ 起录**不动走带** ⇒ 播放头停在按下那一刻
//! 静止的位置 ⇒ `start_tick` 恒等于同一个 tick。实测三连录（`12.01.195` = 42435）
//! 三条 take 的 `start_tick` 完全相同，听感上只剩最后一条。
//!
//! 修后：零预备拍起录也会**启动走带**（停住才启动；起录前就在播则不动它、停录也不动），
//! 停录时只还原"这次为录音启动的"走带（播放头停在原处）。
//!
//! ## 与 main 上既有政策的分工（本题只做①）
//!
//! ②「同区间完全重叠不得静默叠放」在 main 上已由 `T-FIX-839`
//! （`record_landing_overlap.rs`）实现：落点重叠时**响亮拒绝**并列出冲突 id，
//! 经 `apply_record_outcome` 推到浮动提示条。本判据第三条钉住"拒绝要可见"，
//! ⛔ 不重复实现第二套重叠提示。
//!
//! ## 判据与验收标准的对应
//!
//! | 验收 | 判据 | 证什么 |
//! | :--- | :--- | :--- |
//! | ① 停止状态起录自动启走带 | [`stopped_start_runs_the_transport`] | 起录后 `transport_running` 为真、播放头**真的前进**；停录后停住且播放头留在原处（⛔ 不归零） |
//! | ③ 不动别人的走带 | [`prior_playing_transport_survives_record_stop`] | 起录前已在播放 ⇒ 停录后**仍在播放**（只还原自己动过的那一项） |
//! | ② 连录不再恒同＋重叠可见 | [`second_take_starts_where_the_first_stopped`] | 第二次连录的起点 = 第一次停下的位置（> 0，修前恒为 0）；与既有 take 重叠 ⇒ 恰好只有 1 条摆放，且提示条上出现"没能放进这个工程" |
//!
//! ## 为什么第三条不是空转
//!
//! "恰好 1 条摆放"在修前也成立（重叠照样被拒绝）—— 它单独不能区分修前修后。
//! 真正咬住退化的是同一判据里的**起点**断言：修前 `second_press == 0 == first_tick`，
//! 修后 `second_press > 0`。两条一起断言，既证明走带真的在推进，也证明
//! 重叠路径仍然是被拒绝而不是被静默叠放。
//!
//! ## 无头
//!
//! 窗口用 Tier-1 无头平台；输入源是脚本化非静音源（⛔ 不碰声卡）；WAV 落
//! `std::env::temp_dir()`，`Drop` 清理。引擎是 `EngineHost` 控制驱动：判据离线推
//! 量子（`render_into`）让播放头前进 —— 不依赖墙钟节奏。

#![allow(unused)]
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::engine_host::EngineHost;
use yeban_app::host::{self, EngineCountInPort, RecordWiring};
use yeban_app::record_device::InputSourceFactory;
use yeban_app::record_wav::{InputSource, RecordOptions, RecordPlan};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_model::{ClipPlacement, EntityId, YebanProjectV1};

const NOW: u64 = 1_760_000_000_000;
const WINDOW: yeban_ui_test_port::Size = yeban_ui_test_port::Size::new(1440, 900);
/// 拒绝重叠落点的提示原文（`apply_record_outcome` 的人话分支；改文案须同步改这里）。
/// ⭐ T-FIX-2013915 起，同一句里还要带目标轨／tick 区间／冲突个数（见判据后半段）。
const REFUSAL_MARKER: &str = "没能放进这个工程";

/// 一个临时目录，`Drop` 时清理（**绝不污染仓库**）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-706e-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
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

/// 建环参数（与 `record_count_in_sounds.rs` / `record_landing_start_tick_and_target.rs`
/// 同一条；⛔ 不另发明一套）。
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

/// 工程夹具：`filled_project()`（含**恰好一条音频轨**）＋ 清空全部摆放 ＋
/// `count_in_bars = 0`（本单的前置：报告里的现场就是零预备拍）。
fn fixture_project() -> YebanProjectV1 {
    let mut project = filled_project();
    project.transport.count_in_bars = 0;
    project.transport.metronome_enabled = false;
    project.bpm = 120.0;
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    project
}

/// ⭐ **脚本化非静音源**：每帧一个非零阶梯值（⛔ 不碰声卡）。
struct ToneSource {
    channels: u16,
    frame: u64,
}

impl InputSource for ToneSource {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn next_block(&mut self, frames: usize, out: &mut [f32]) -> usize {
        let channels = usize::from(self.channels.max(1));
        for index in 0..frames {
            let value = ((self.frame + index as u64) % 32) as f32 / 64.0;
            for channel in 0..channels {
                out[index * channels + channel] = value;
            }
        }
        self.frame += frames as u64;
        frames
    }

    fn label(&self) -> &'static str {
        "record-transport-706e-source"
    }
}

struct ToneFactory;

impl InputSourceFactory for ToneFactory {
    fn open(&self, options: &RecordOptions) -> Result<Box<dyn InputSource + Send>, String> {
        Ok(Box::new(ToneSource {
            channels: options.channels.max(1),
            frame: 0,
        }))
    }

    fn label(&self) -> &'static str {
        "record-transport-706e-factory"
    }
}

/// 全工程的摆放：`(轨道 id, 摆放)`。
fn all_placements(project: &YebanProjectV1) -> Vec<(EntityId, ClipPlacement)> {
    project
        .tracks
        .iter()
        .flat_map(|(track_id, track)| {
            track
                .clips
                .values()
                .map(|placement| (*track_id, *placement))
        })
        .collect()
}

/// 判据装配：活窗口 ＋ 活会话 ＋ 控制驱动引擎（`reload` 后**停住**，与 GUI 路径同款）。
struct Rig {
    _tier1: yeban_ui_test_port::render::Tier1Window,
    ui: yeban_app::ui::MainWindow,
    port: Rc<UndoPort>,
    engine: Rc<RefCell<EngineHost>>,
    project: Rc<RefCell<YebanProjectV1>>,
    _scratch: Scratch,
    path: PathBuf,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let scratch = Scratch::new(tag);
        let path = scratch.dir.join("take.wav");
        let project = fixture_project();
        let tier1 =
            yeban_ui_test_port::render::Tier1Window::install(WINDOW).expect("装 Tier-1 无头平台");
        let view = ViewState::from_project(&project).expect("装配时投影");
        let scene = DemoScene::from_view(&view);
        let ui = host::build_main_window(&view, &scene).expect("生产窗口构造入口");
        tier1
            .resize(WINDOW)
            .expect("窗口尺寸定下来之后再注入一次布局");
        let port = Rc::new(UndoPort::new(
            UndoSession::open("record-transport-706e", "yeban-app", project.clone(), NOW)
                .expect("打开撤销会话"),
        ));
        let engine = Rc::new(RefCell::new(EngineHost::new()));
        engine
            .borrow_mut()
            .reload(&project, 0)
            .expect("引擎 reload");
        // ⭐ `reload` 刻意不碰走带（新鲜运行时默认自由跑）⇒ GUI 路径在 `reload` 之后
        // 显式 `stop()`；判据同款，起录前走带停住、位置在 tick 0。
        let _ = engine.borrow_mut().stop();
        let project_rc = Rc::new(RefCell::new(project));
        let playhead_engine = Rc::clone(&engine);
        let count_in_engine = Rc::new(EngineCountInPort::new(Rc::clone(&engine)));
        let _recorder = host::wire_transport_with_record(
            &ui,
            Rc::clone(&engine),
            Some(Rc::clone(&project_rc)),
            Some(Rc::clone(&port)),
            RecordWiring {
                plan: RecordPlan {
                    path: path.clone(),
                    options: options(),
                },
                factory: Rc::new(ToneFactory),
                outcome: Rc::new(host::UiRecordOutcome),
                playhead_tick: Rc::new(move || playhead_engine.borrow().transport().position_ticks),
                count_in_engine: Some(count_in_engine),
            },
        );
        Self {
            _tier1: tier1,
            ui,
            port,
            engine,
            project: project_rc,
            _scratch: scratch,
            path,
        }
    }

    /// ⭐ 起录一次：按下录音键，推 `quanta` 个量子（≈ `quanta × 128` 帧），
    /// 再按一次停录、等落盘轮询落定。返回**停录那一刻**的播放头读数。
    fn take(&self, quanta: u64) -> u64 {
        self.ui.invoke_toggle_record();
        assert!(self.ui.get_recording(), "起录必须成功（工厂能开）");
        self.advance(quanta);
        std::thread::sleep(Duration::from_millis(150));
        self.ui.invoke_toggle_record();
        assert!(!self.ui.get_recording(), "停录之后必须归零");
        let stopped_at = self.playhead();
        self.settle_landing();
        stopped_at
    }

    /// 推 `quanta` 个量子让播放头前进（走带在跑才有位移；停住时一位不动）。
    fn advance(&self, quanta: u64) {
        let mut out = vec![0.0f32; 128 * 2 * quanta as usize];
        let pushed = self.engine.borrow_mut().render_into(&mut out, 2, quanta);
        assert_eq!(pushed, quanta, "控制驱动引擎必须推满量子");
        slint::platform::update_timers_and_animations();
    }

    fn transport_running(&self) -> bool {
        self.engine.borrow().transport().state.is_running()
    }

    fn playhead(&self) -> u64 {
        self.engine.borrow().transport().position_ticks
    }

    /// 停录后把 50 ms 落盘轮询定时器推到后台任务落定（生产由事件循环自动 pump）。
    fn settle_landing(&self) {
        let settle_until = std::time::Instant::now() + Duration::from_millis(1500);
        while std::time::Instant::now() < settle_until {
            slint::platform::update_timers_and_animations();
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 活会话工程里的全部摆放。
    fn placements(&self) -> Vec<(EntityId, ClipPlacement)> {
        self.port.with_project(all_placements).unwrap_or_default()
    }

    /// 提示条文本（录音回执经 `apply_record_outcome` → `report_notice` 写这里）。
    fn toast(&self) -> String {
        self.ui.get_toast_message().to_string()
    }
}

/// ⭐ **验收 ①**：停止状态起录 ⇒ 走带自动前进；停录 ⇒ 停住且播放头留在原处；落点无偏移。
///
/// 这条就是报告里「播放钮全程 ▶、位置读数一动不动」的反面。
#[test]
fn stopped_start_runs_the_transport() {
    let rig = Rig::new("stopped-start");
    let press = rig.playhead();
    assert!(!rig.transport_running(), "前提：起录前走带必须停住");

    rig.ui.invoke_toggle_record();
    assert!(rig.ui.get_recording(), "起录必须成功");
    assert!(
        rig.transport_running(),
        "停止状态起录必须自动启动走带（⛔ 否则播放头不动、连录全叠在同一 tick）"
    );

    rig.advance(200);
    let moved = rig.playhead();
    assert!(
        moved > press,
        "起录后播放头必须前进（起录 tick {press} ⇒ 现在 {moved}）"
    );

    std::thread::sleep(Duration::from_millis(200));
    rig.ui.invoke_toggle_record();
    assert!(!rig.ui.get_recording(), "停录之后必须归零");
    assert!(
        !rig.transport_running(),
        "停录必须停住「这次为录音启动的」走带"
    );
    assert_eq!(
        rig.playhead(),
        moved,
        "停录只是停住，播放头必须留在原处（⛔ 不许归零／不许跳）"
    );

    rig.settle_landing();
    let placements = rig.placements();
    assert_eq!(placements.len(), 1, "必须恰好落下一个摆放");
    assert_eq!(
        placements[0].1.start_tick, press,
        "零预备拍 ⇒ 摆放起点仍是起录 tick（⛔ 起走带不许改变落点）"
    );
}

/// ⭐ **验收 ③**：起录前走带已在播放 ⇒ 停录后**仍在播放**（只还原自己动过的那一项）。
///
/// 反向咬住"无条件 stop()"的退化：那种实现会让用户的播放被录音停掉。
#[test]
fn prior_playing_transport_survives_record_stop() {
    let rig = Rig::new("was-playing");
    let _ = rig.engine.borrow_mut().play();
    assert!(rig.transport_running(), "前提：起录前走带必须在播放");

    rig.ui.invoke_toggle_record();
    assert!(rig.ui.get_recording(), "起录必须成功");
    assert!(rig.transport_running(), "起录时走带必须仍在播放");
    rig.advance(50);

    std::thread::sleep(Duration::from_millis(150));
    rig.ui.invoke_toggle_record();
    assert!(!rig.ui.get_recording(), "停录之后必须归零");
    assert!(
        rig.transport_running(),
        "停录必须只还原「为录音启动的」走带；起录前就在播 ⇒ 停录后仍在播"
    );
    rig.settle_landing();
    assert_eq!(rig.placements().len(), 1, "必须恰好落下一个摆放");
}

/// ⭐ **验收 ①**：停止状态连录三次 ⇒ 三条 take 的 `start_tick` **互不相同**，
/// 停录后播放头**停在停录处**；把工程真的写进 `.yeban` 容器再读回来
/// （= 保存后的 `project.json`），三条起点仍然互不相同且严格递增。
///
/// 修前的现场：起录不启动走带 ⇒ 播放头一动不动 ⇒ 连录的 take 全叠在同一个 tick
/// （报告里的 0/7680/23040/42435 四组读数全同）。
#[test]
fn three_takes_keep_distinct_start_ticks_after_saving_and_reopening() {
    let rig = Rig::new("three-takes");
    let mut pressed = Vec::new();
    for take in 0..3 {
        let press = rig.playhead();
        pressed.push(press);
        let stopped = rig.take(120);
        assert!(
            stopped > press,
            "第 {take} 条：起录后走带必须前进（{press} ⇒ {stopped}）"
        );
        assert!(
            !rig.transport_running(),
            "第 {take} 条：停录后走带必须停住（这次是起录启动的，要还原）"
        );
        assert_eq!(
            rig.playhead(),
            stopped,
            "第 {take} 条：停录只是停住，播放头必须留在原处"
        );
        // 让下一段离上一条的尾巴远一点：T-FIX-839 的「同区间完全重叠即拒」会把
        // 贴边重录挡掉（既有政策，与本单无关，`second_take_starts_where_the_first_stopped`
        // 正向钉住了那条拒绝），所以这里用不录音的 play/stop 把播放头往前挪。
        // ⚠ 空隙要**大于**上一条的实际时长：落盘/轮询期间走带还在前进，留 300 量子
        // 实测不够（第二条的尾巴会吃掉第三条的起点）。
        let before = rig.playhead();
        let _ = rig.engine.borrow_mut().play();
        rig.advance(1200);
        let _ = rig.engine.borrow_mut().stop();
        assert!(
            rig.playhead() > before,
            "空隙推进必须真的移动播放头（{before} ⇒ {}）",
            rig.playhead()
        );
    }

    let placed = rig.placements();
    assert_eq!(
        placed.len(),
        3,
        "三条 take 都必须落进工程（实得 {placed:?}）"
    );
    let mut ticks: Vec<u64> = placed.iter().map(|(_, p)| p.start_tick).collect();
    ticks.sort_unstable();
    assert!(
        ticks.windows(2).all(|pair| pair[0] < pair[1]),
        "三条起点必须严格递增（实得 {ticks:?}，修前恒为同一个 tick）"
    );
    let distinct: std::collections::BTreeSet<u64> = ticks.iter().copied().collect();
    assert_eq!(distinct.len(), 3, "三条起点必须互不相同（实得 {ticks:?}）");
    assert_eq!(
        ticks, pressed,
        "每一条的起点必须等于那一次按下录音键时的播放头（⛔ 不许是停录时的读数）"
    );

    // ---- 落盘：写 .yeban 容器 → 读回 project.json ----
    let snapshot = rig
        .port
        .with_project(|project| project.clone())
        .expect("借出工程");
    let bytes = yeban_model::container::write_project_container(
        &snapshot,
        b"",
        &std::collections::BTreeMap::new(),
    )
    .expect("写出工程容器");
    let archive = yeban_model::container::read_project_container(
        &bytes,
        &yeban_model::container::ContainerLimits::default(),
    )
    .expect("读回工程容器（project.json）");
    let mut saved: Vec<u64> = all_placements(&archive.project)
        .iter()
        .map(|(_, p)| p.start_tick)
        .filter(|tick| ticks.contains(tick))
        .collect();
    saved.sort_unstable();
    assert_eq!(
        saved, ticks,
        "保存后 project.json 里的三条 start_tick 必须与内存一致、且互不相同"
    );
    assert_eq!(
        saved.len(),
        3,
        "保存后 project.json 里必须恰好三条本次 take 的起点"
    );
}

/// ⭐ **验收 ②**：同一位置连录两次 ⇒ 起点**不再相同**（修前恒为同一个 tick），
/// 且第二次与既有 take 重叠时被**响亮拒绝**（main 的 `T-FIX-839` 政策），不静默叠放。
#[test]
fn second_take_starts_where_the_first_stopped() {
    let rig = Rig::new("two-takes");
    let first_press = rig.playhead();

    let first_stop = rig.take(200);
    assert!(
        first_stop > first_press,
        "第一条 take 期间走带必须前进（{first_press} ⇒ {first_stop}）"
    );
    let after_first = rig.placements();
    assert_eq!(after_first.len(), 1, "第一条必须落下且只落一个摆放");
    assert_eq!(
        after_first[0].1.start_tick, first_press,
        "第一条起点 = 第一次按下时的播放头"
    );

    // 用户什么都不改，直接再按一次录音（报告的复现步骤）。
    let second_press = rig.playhead();
    assert!(
        second_press > first_press,
        "第二次起录的播放头必须已经离开第一次的起点（{first_press} ⇒ {second_press}）\
         —— 修前这里恒等于 {first_press}"
    );

    let second_stop = rig.take(200);
    assert!(second_stop > second_press, "第二条 take 期间走带也必须前进");
    let after_second = rig.placements();
    assert_eq!(
        after_second.len(),
        1,
        "第二条与第一条同轨重叠 ⇒ 必须被拒绝（⛔ 不许静默叠成两条）"
    );
    let toast = rig.toast();
    assert!(
        toast.contains(REFUSAL_MARKER),
        "拒绝必须可见：提示条上要有「{REFUSAL_MARKER}」（实际：{toast:?}）"
    );
    // ⭐ T-FIX-2013915：可见的不能只是泛化结论 —— 具体原因必须点名
    // 重叠、目标音频轨与 tick 区间（判据直连产品路径，⛔ 不另造映射）。
    assert!(
        toast.contains("与已有片段重叠"),
        "提示必须点名重叠这个具体原因（实际：{toast:?}）"
    );
    assert!(
        toast.contains("目标音频轨「Bass」"),
        "提示必须点名目标音频轨（工程夹具里唯一的音频轨名是 Bass；实际：{toast:?}）"
    );
    assert!(
        toast.contains(" tick 与已有片段重叠") && toast.contains('['),
        "提示必须给 tick 区间（实际：{toast:?}）"
    );
    assert!(
        toast.contains("个："),
        "提示必须给冲突个数与身份（实际：{toast:?}）"
    );
    assert!(
        rig.ui.get_show_floating_toast(),
        "提示必须真的显示在浮动提示条上（⛔ 只写日志不算可见）"
    );
}
