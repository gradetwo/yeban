//! ⭐⭐ **T-FIX-748 的判据：录音预备拍发声。**
//!
//! ## 它补的是哪一格
//!
//! 修前：起录只算预备拍帧数/落点起点，`toggle()` 里没有任何走带启动 / 节拍器 /
//! 发声通路 —— 预备拍全程静默。修后：起录时 `RecordControl` 经 `CountInEnginePort`
//! 启动走带 ＋ 强制一份节拍器计划，25 ms 轮询在播放头到达预备拍终点时恢复起录前状态。
//!
//! ## 判据与验收标准的对应
//!
//! | 验收 | 断言 | 证什么 |
//! | :--- | :--- | :--- |
//! | ① 预备拍发声 | `count_in_bars = 1` 起录 ⇒ 渲染输出里出现非零样点 ＋ `metronome_clicks` 是 **4~5**（0/960/1920/2880 这四拍必响，3840 是落点下拍，会话在它上面收尾并恢复节拍器） | 点击真的在引擎输出里响了，不是只写了文档 |
//! | ② 预备拍结束自动进录音 | 边界到达后走带停住、节拍器回到文档值（关），录音仍在进行；停录后摆放 `start_tick == 起录 tick + 3840` | 预备拍结束 ⇒ 自动进入录音，落点起点正确 |
//! | ③ `count_in_bars = 0`（⭐ 706e 改口径） | 起录 ⇒ 0 点击、输出全零、**走带开始前进**、节拍器关、录音进行；停录 ⇒ 走带停回原处、摆放 `start_tick == 起录 tick` | 零预备拍不发声、不强开节拍器，但**必须让走带跑**（否则连录全叠在同一 tick） |
//! | ④ 停录恢复 | 预备拍中途停录 ⇒ 走带停住、节拍器关、无摆放（0 帧被推） | 停录不留强制态 |
//! | ⑤ 事前已在播放 | 起录前走带已在播放 ⇒ 边界后走带**仍在播放**、节拍器关 | 只恢复自己动过的那一项 |
//! | ⑥ 事前节拍器已开 | 起录前文档节拍器已开 ⇒ 边界后快照节拍器**仍开**、走带停住 | 同上 |
//!
//! ## 预备拍相位：红态晚到（T-FIX-753）与判据口径（T-FIX-2005331）
//!
//! `count_in_bars > 0` 起录后**先进入预备拍相位**：采集已经在拉帧，但首帧还没进录音，
//! 所以 T-753 按设计把界面红态压到预备拍边界之后（`host.rs` 里
//! `ui.set_recording(!count_in_visible)`）。因此这四条 `count_in_bars = 1` 判据不能
//! 在起录后**立刻**断言 `recording == true` —— 那是把刻意的晚到当成失败（修前在干净
//! 尖端稳定红）。改成经 [`Rig::assert_count_in_phase`] 先断预备拍相位（倒计时可见 ＋
//! `recording == false`），越过边界之后再断「录音仍在进行」。产物行为一位未动。
//!
//! ## 无头
//!
//! 窗口用 Tier-1 无头平台；输入源是**脚本化非静音源**（⛔ 不碰声卡）；WAV 落
//! `std::env::temp_dir()`，`Drop` 清理。引擎是 `EngineHost` 控制驱动：判据
//! 离线推量子（`render_into`）＋ 主动 pump Slint 定时器驱动 25 ms 轮询。
//!
//! ## 为什么推量子要按接近实时的速度
//!
//! 25 ms 轮询按**墙钟**开火，播放头按**推量子**前进。全速推（一个迭代几百个量子）
//! 会把播放头在第一个轮询周期里就冲过好几拍 ⇒ 点击数随机器速度漂移。
//! 本文件每批只推 10 个量子（≈ 27 ms 音频）再睡 25 ms ⇒ 播放头 ≈ 实时前进，
//! 轮询在边界后一个周期内（≈ +50 tick，远小于一拍 960 tick）停住走带 ⇒
//! 点击数确定是 5 拍。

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
use yeban_model::{ClipPlacement, EntityId, TrackKind, YebanProjectV1};

const NOW: u64 = 1_760_000_000_000;
const WINDOW: yeban_ui_test_port::Size = yeban_ui_test_port::Size::new(1440, 900);
/// 一小节 4/4 的 tick（PPQ 960）。
const ONE_BAR_TICKS: u64 = 3840;

/// 一个临时目录，`Drop` 时清理（**绝不污染仓库**）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-748-{tag}-{}-{}",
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

/// 建环参数（与 `record_landing_start_tick_and_target.rs` 同一条；⛔ 不另发明一套）。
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

/// 判据的工程夹具：`filled_project()`（含**一条音频轨**）＋ 清空**全部**摆放。
fn fixture_project(count_in_bars: u8, metronome_enabled: bool) -> YebanProjectV1 {
    let mut project = filled_project();
    project.transport.count_in_bars = count_in_bars;
    project.transport.metronome_enabled = metronome_enabled;
    project.bpm = 120.0;
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    project
}

/// ⭐ **脚本化非静音源**：每帧一个非零阶梯值（⛔ 不碰声卡，⛔ 不是静音腿）。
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
        "criterion-tone-source"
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
        "criterion-tone-factory"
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

/// 判据之间必须**串行**（T-FIX-2005331 补）。
///
/// 本文件每条判据都自己推量子、按**墙钟** 25 ms 轮询预备拍边界，而产品侧的兜底期限是
/// 「预备拍时长 ＋ 2 s」。默认并行时（`cargo test` 按核数起线程）七条判据互相抢 CPU，
/// 量子推进慢于墙钟 ⇒ 兜底期限按设计提前收会预备拍 ⇒ 点击数少一拍。这是**判据装载**
/// 的问题，不是产物行为：同一批判据单跑（`--test-threads=1`）稳定绿。
/// 这把锁把它钉死，`cargo test` 默认并行也是绿的。
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    // 某条判据 panic 会毒化锁 ⇒ 后续判据必须照样能跑（并各自如实报自己的红）。
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 判据装配：活窗口 ＋ 活会话 ＋ 控制驱动引擎（`reload` 后**停住**，与 GUI 路径同款）。
struct Rig {
    tier1: yeban_ui_test_port::render::Tier1Window,
    ui: yeban_app::ui::MainWindow,
    port: Rc<UndoPort>,
    engine: Rc<RefCell<EngineHost>>,
    project: Rc<RefCell<YebanProjectV1>>,
    _scratch: Scratch,
    path: PathBuf,
    /// 串行锁（见 [`SERIAL`]）：跟着 `Rig` 活一整条判据，测试结束自然释放。
    _serial: std::sync::MutexGuard<'static, ()>,
}

impl Rig {
    fn new(tag: &str, count_in_bars: u8, metronome_enabled: bool) -> Self {
        let serial = serial_guard();
        let scratch = Scratch::new(tag);
        let path = scratch.dir.join("take.wav");
        let project = fixture_project(count_in_bars, metronome_enabled);
        let tier1 =
            yeban_ui_test_port::render::Tier1Window::install(WINDOW).expect("装 Tier-1 无头平台");
        let view = ViewState::from_project(&project).expect("装配时投影");
        let scene = DemoScene::from_view(&view);
        let ui = host::build_main_window(&view, &scene).expect("生产窗口构造入口");
        tier1
            .resize(WINDOW)
            .expect("窗口尺寸定下来之后再注入一次布局");
        let port = Rc::new(UndoPort::new(
            UndoSession::open("record-count-in-748", "yeban-app", project.clone(), NOW)
                .expect("打开撤销会话"),
        ));
        let engine = Rc::new(RefCell::new(EngineHost::new()));
        engine
            .borrow_mut()
            .reload(&project, 0)
            .expect("引擎 reload");
        // ⭐ `reload` 刻意不碰走带（新鲜运行时默认自由跑）⇒ GUI 路径在 `reload` 之后
        // 显式 `stop()`；判据同款，起录前走带停住、位置在 tick 0 附近。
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
            tier1,
            ui,
            port,
            engine,
            project: project_rc,
            _scratch: scratch,
            path,
            _serial: serial,
        }
    }

    /// 引擎累计的节拍器点击数（控制驱动 ⇒ `engine_stats()` 有值）。
    fn clicks(&self) -> u64 {
        self.engine
            .borrow()
            .engine_stats()
            .map_or(0, |stats| stats.metronome_clicks)
    }

    /// 快照里的节拍器计划是否在位（`Some` ⇒ 有点击声源）。
    fn snapshot_metronome_on(&self) -> bool {
        self.engine
            .borrow()
            .current_snapshot()
            .is_some_and(|snapshot| snapshot.metronome().is_some())
    }

    /// 走带是否在播放。
    fn transport_running(&self) -> bool {
        self.engine.borrow().transport().state.is_running()
    }

    fn tree(&self) -> yeban_ui_test_port::tree::ControlTree {
        yeban_ui_test_port::inspect::tree_from_element_root(&self.ui, None)
            .expect("读取走带栏控件树")
    }

    fn fixed_start_warning_visible(&self) -> bool {
        self.tree()
            .find_by_id("transport-record-fixed-start-warning")
            .is_some()
    }

    fn capture(&self, name: &str) {
        let Some(dir) = std::env::var_os("YEBAN_RECORD_WARNING_EVIDENCE").map(PathBuf::from) else {
            return;
        };
        let frame = self.tier1.capture().expect("渲染走带栏");
        let png = yeban_ui_test_port::png::encode_rgb8_limited(&frame, 8 * 1024 * 1024)
            .expect("编码无头截图");
        std::fs::write(dir.join(format!("{name}.png")), png).expect("保存截图");
        std::fs::write(dir.join(format!("{name}.json")), self.tree().dump_json())
            .expect("保存语义树");
    }

    /// 当前播放头（tick）。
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

    /// ⭐ **预备拍相位（红态晚到）**：T-FIX-753 的刻意设计 —— 预备拍期间采集已在拉帧，
    /// 但首帧还没进录音，所以 `recording` 必须为 **false**、倒计时（预备拍相位）必须可见；
    /// 越过预备拍边界之后 `recording` 才转真。
    ///
    /// T-FIX-2005331 订正：四条 `count_in_bars = 1` 判据原来在这里断「起录必须成功」＝
    /// 断 `recording` **立刻**为真，把刻意的晚到当成了失败（在干净尖端稳定红）。
    /// 这里只订正判据口径，产物行为一位不动。
    fn assert_count_in_phase(&self, case: &str) {
        assert!(
            self.ui.get_record_count_in_visible(),
            "{case}：起录后必须先进入预备拍相位（倒计时可见）"
        );
        assert!(
            !self.ui.get_recording(),
            "{case}：预备拍期间红态必须晚到（T-FIX-753），此刻 recording 必须为 false"
        );
    }
}

/// 推量子直到 `done()` 为真或超时。**先推量子、再 pump 定时器**：穿越边界的那个
/// 量子一定先渲染（拍子响了），轮询才有机会停住走带 ⇒ 点击数确定。
///
/// 每批 10 个量子（≈ 27 ms 音频）后睡 25 ms ⇒ 播放头 ≈ 实时前进（见文件头）。
/// 返回 `(结束与否, 期间累计点击数, 期间渲染输出里出现过非零样点)`。
fn pump_until(rig: &Rig, done: impl Fn(&Rig) -> bool, timeout: Duration) -> (bool, u64, bool) {
    const BATCH: u64 = 10;
    const CHANNELS: u16 = 2;
    let mut heard = false;
    let start = std::time::Instant::now();
    loop {
        let mut out = vec![0.0f32; 128 * CHANNELS as usize * BATCH as usize];
        let pushed = rig
            .engine
            .borrow_mut()
            .render_into(&mut out, CHANNELS, BATCH);
        assert_eq!(pushed, BATCH, "控制驱动引擎必须推满每批量子");
        if out.iter().any(|sample| *sample != 0.0) {
            heard = true;
        }
        slint::platform::update_timers_and_animations();
        if done(rig) {
            return (true, rig.clicks(), heard);
        }
        if start.elapsed() >= timeout {
            return (false, rig.clicks(), heard);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// ⭐ **验收 ①＋②**：预备拍 1 小节 ⇒ 整小节每拍都响（落点下拍是否响取决于轮询粒度）、
/// 边界到自动停住走带并恢复节拍器、录音仍在进行；停录后摆放起点是起录 tick + 一小节。
#[test]
fn count_in_clicks_sound_and_session_ends_at_the_bar_line() {
    let rig = Rig::new("clicks", 1, false);
    let press = rig.playhead();
    assert!(!rig.transport_running(), "起录前走带必须停住");
    assert!(!rig.snapshot_metronome_on(), "起录前节拍器必须关（文档值）");

    rig.ui.invoke_toggle_record();
    rig.assert_count_in_phase("预备拍①点击与边界");

    // 预备拍 1 小节 @120bpm = 2 s 音频；25 ms 轮询在边界后一个周期内结束会话。
    let (ended, clicks, heard) = pump_until(
        &rig,
        |rig| !rig.transport_running() && !rig.snapshot_metronome_on(),
        Duration::from_secs(15),
    );
    assert!(
        ended,
        "预备拍会话必须在 15 s 内结束（走带停住＋节拍器恢复）"
    );
    assert!(heard, "渲染输出里必须出现非零样点（点击真的响了）");
    // ⭐ T-FIX-2005331：拍数断**不变量**（整小节每拍都响、且不越过落点），⛔ 不写死 `== 5`。
    // 3840 是落点下拍：会话在这个 tick 收尾，并**把节拍器恢复成起录前的关**，那一拍的
    // 点击能不能出现在这一批渲染里，取决于 25 ms 轮询相对量子批次的落点 —— 同一棵树
    // 实测有 3 / 4 / 5 三种读数（单跑 5、串行 4、并行抢 CPU 时 3，后者是兜底期限按设计
    // 提前收会预备拍）。写死 5 等于把轮询粒度当契约，红绿随机器负载漂移。
    assert!(
        (4..=5).contains(&clicks),
        "1 小节 4/4 预备拍必须是 4~5 拍（0/960/1920/2880 这四拍必响；3840 是落点下拍，\
         会话在它上面收尾并恢复节拍器 ⇒ 响不响取决于轮询粒度）；实测 {clicks}"
    );
    assert!(
        rig.ui.get_recording(),
        "预备拍结束 ⇒ 录音仍在进行（自动进入录音）"
    );

    // 恢复之后再推量子：⛔ 不许再有点击（走带停住 ⇒ 渲染静音）。
    let clicks_before = rig.clicks();
    let mut out = vec![0.0f32; 128 * 2 * 200];
    let pushed = rig.engine.borrow_mut().render_into(&mut out, 2, 200);
    assert_eq!(pushed, 200, "恢复后仍能推量子");
    assert_eq!(rig.clicks(), clicks_before, "恢复之后不许再有点击");
    assert!(
        out.iter().all(|sample| *sample == 0.0),
        "恢复之后渲染输出必须全零"
    );

    // 让 Recorder 推过预备拍帧数、落下几帧，再停录。
    std::thread::sleep(Duration::from_millis(500));
    rig.ui.invoke_toggle_record();
    assert!(!rig.ui.get_recording(), "停录之后必须归零");
    rig.settle_landing();
    let placements = rig.placements();
    assert_eq!(placements.len(), 1, "必须恰好落下一个摆放");
    assert_eq!(
        placements[0].1.start_tick,
        press + ONE_BAR_TICKS,
        "摆放起点必须是起录 tick + 预备拍 tick"
    );
}

/// ⭐ **验收 ③**：`count_in_bars = 0` ⇒ 不发声、不强开节拍器、落点无偏移；
/// **但起录必须让走带跑起来**（T-ISS-MX6IZQJT 改的口径：旧行为起录不动走带，
/// 播放头停在原地 ⇒ 连录的 take 全叠在同一个 tick 上）。
///
/// 原名 `count_in_zero_behaves_exactly_as_today`：706e 之后「与今日一位不差」已不成立，
/// 保留独立判据是为了钉住**仍然不变的那几条**（0 点击 / 输出全零 / 节拍器关 / 落点无偏移），
/// 同时把变掉的那条（走带）正向钉死。⛔ 不许把走带那条删掉或改成恒真。
#[test]
fn count_in_zero_starts_transport_without_metronome() {
    let rig = Rig::new("zero", 0, false);
    let press = rig.playhead();
    assert!(
        !rig.transport_running(),
        "起录前走带必须停住（本判据的前提）"
    );

    assert!(!rig.fixed_start_warning_visible(), "起录前没有警告");
    rig.capture("record-stopped-idle");

    rig.ui.invoke_toggle_record();
    assert!(rig.ui.get_recording(), "起录必须成功");
    // ⭐ 706e：停止状态下起录 ⇒ 走带立刻开始前进（⛔ 否则录音期间播放头不动）。
    assert!(
        rig.transport_running(),
        "零预备拍起录也必须启动走带（否则连录全叠在同一个 tick）"
    );

    // ⭐ 706e 之后「静止录音」这个前提本身没有了：起录已经把走带拉起来，所以
    // 96e261dbb 那条实时警告（`is-recording && !is-playing`）应当**不出现** ——
    // 它只剩「走带真起不来」这一条兜底分支（见下方 `..._without_a_working_transport`）。
    assert!(
        !rig.fixed_start_warning_visible(),
        "起录已经让走带跑起来 ⇒ 不该再提示「落点固定」"
    );
    rig.capture("record-stopped-active");

    rig.ui.set_record_gap_warning_visible(true);
    rig.ui.set_record_gap_count(47);
    rig.ui.set_record_gap_total_ms(105);
    rig.ui.set_record_gap_max_ms(21);
    rig.ui.set_record_gap_ratio("4.4".into());
    let both = rig.tree();
    assert!(both.find_by_id("transport-record-gap-warning").is_some());
    // ⭐ 同一条理由：走带在跑，固定落点警告不进树（缺口警告仍然进）。
    assert!(
        both.find_by_id("transport-record-fixed-start-warning")
            .is_none(),
        "走带在跑时固定落点警告必须缺席（它只在走带起不来时兜底）"
    );
    rig.capture("record-stopped-with-gaps");
    rig.ui.set_record_gap_warning_visible(false);

    // 全速推 200 个量子（≈ 0.5 s 音频）：没有轮询会话，速度无所谓。
    let mut out = vec![0.0f32; 128 * 2 * 200];
    let pushed = rig.engine.borrow_mut().render_into(&mut out, 2, 200);
    assert_eq!(pushed, 200, "必须推满量子");
    slint::platform::update_timers_and_animations();
    assert_eq!(rig.clicks(), 0, "零预备拍 ⇒ 0 点击");
    assert!(
        out.iter().all(|sample| *sample == 0.0),
        "零预备拍 ⇒ 渲染输出全零（空工程，⛔ 不许因为起了走带就出声）"
    );
    assert!(!rig.snapshot_metronome_on(), "零预备拍 ⇒ 节拍器不动");
    assert!(rig.ui.get_recording(), "零预备拍 ⇒ 录音进行");
    // ⭐ 706e：走带真的在前进（起录后播放头必须越过起录点）。
    assert!(
        rig.playhead() > press,
        "起录后走带必须前进（起录 tick {press} ⇒ 现在 {}）",
        rig.playhead()
    );

    std::thread::sleep(Duration::from_millis(300));
    rig.ui.invoke_toggle_record();
    assert!(!rig.ui.get_recording(), "停录之后必须归零");
    assert!(!rig.fixed_start_warning_visible(), "停录立即清除实时警告");
    // ⭐ 706e：停录 ⇒ 只停「为这次录音启动的」走带，播放头停在原处（⛔ 不回到 0）。
    assert!(
        !rig.transport_running(),
        "停录后走带必须停住（这次是起录启动的，要还原）"
    );
    assert!(
        rig.playhead() > press,
        "停录只是停住，播放头必须留在原处（⛔ 不许归零）"
    );
    rig.settle_landing();
    let placements = rig.placements();
    assert_eq!(placements.len(), 1, "必须恰好落下一个摆放");
    assert_eq!(
        placements[0].1.start_tick, press,
        "零预备拍 ⇒ 摆放起点就是起录 tick（无偏移）"
    );
}

#[test]
fn fixed_start_warning_is_hidden_during_count_in() {
    let rig = Rig::new("warning-count-in", 1, false);
    rig.ui.invoke_toggle_record();
    assert!(rig.ui.get_record_count_in_visible(), "生产接线显示预备拍");
    assert!(!rig.fixed_start_warning_visible(), "预备拍使用倒计时");
    rig.ui.invoke_toggle_record();
    rig.settle_landing();
    assert!(!rig.fixed_start_warning_visible());
}

#[test]
fn fixed_start_warning_is_hidden_while_transport_is_playing() {
    let rig = Rig::new("warning-playing", 0, false);
    let _ = rig.engine.borrow_mut().play();
    host::apply_transport(&rig.ui, rig.engine.borrow().transport());
    assert!(rig.ui.get_is_playing());

    rig.ui.invoke_toggle_record();
    assert!(rig.ui.get_recording(), "走带播放时同样能起录");
    assert!(
        !rig.fixed_start_warning_visible(),
        "走带播放时不显示静止录音提示"
    );
    rig.ui.invoke_toggle_record();
    rig.settle_landing();
}

/// ⭐ **验收 ④**：预备拍中途停录 ⇒ 走带/节拍器恢复、无摆放（0 帧被推）。
#[test]
fn stopping_mid_count_in_restores_prior_state() {
    let rig = Rig::new("mid-stop", 1, false);

    rig.ui.invoke_toggle_record();
    rig.assert_count_in_phase("预备拍④中途停录");
    // 推 ≈ 100 个量子（≈ 0.27 s 音频，播放头 ≈ 512 tick，还在预备拍里）。
    let mut out = vec![0.0f32; 128 * 2 * 100];
    let pushed = rig.engine.borrow_mut().render_into(&mut out, 2, 100);
    assert_eq!(pushed, 100, "必须推满量子");
    slint::platform::update_timers_and_animations();
    assert!(rig.transport_running(), "预备拍中 ⇒ 走带在播放");
    assert!(rig.snapshot_metronome_on(), "预备拍中 ⇒ 节拍器被强制开");
    assert!(
        rig.playhead() < ONE_BAR_TICKS,
        "必须还在预备拍里（没到边界）"
    );

    rig.ui.invoke_toggle_record();
    assert!(!rig.ui.get_recording(), "停录之后必须归零");
    assert!(!rig.transport_running(), "中途停录 ⇒ 走带回到停住");
    assert!(!rig.snapshot_metronome_on(), "中途停录 ⇒ 节拍器回到关");
    rig.settle_landing();
    assert!(
        rig.placements().is_empty(),
        "预备拍中途停录 ⇒ 0 帧被推 ⇒ 无摆放"
    );
}

/// ⭐ **验收 ⑤**：起录前走带已在播放 ⇒ 边界后走带**仍在播放**（只恢复自己动过的那一项）。
#[test]
fn prior_playing_transport_keeps_playing_after_count_in() {
    let rig = Rig::new("was-playing", 1, false);
    let _ = rig.engine.borrow_mut().play();
    assert!(rig.transport_running(), "起录前走带必须在播放");
    let press = rig.playhead();

    rig.ui.invoke_toggle_record();
    rig.assert_count_in_phase("预备拍⑤起录前已在播放");

    let (ended, clicks, heard) = pump_until(
        &rig,
        |rig| rig.transport_running() && !rig.snapshot_metronome_on(),
        Duration::from_secs(15),
    );
    assert!(ended, "预备拍会话必须在 15 s 内结束（节拍器恢复）");
    assert!(heard, "渲染输出里必须出现非零样点");
    assert!(clicks >= 4, "预备拍的拍子必须响（≥ 4 拍：边界前四拍）");
    assert!(
        rig.transport_running(),
        "边界后走带必须仍在播放（起录前就在播）"
    );
    assert!(!rig.snapshot_metronome_on(), "边界后节拍器必须回到关");
    assert!(rig.ui.get_recording(), "预备拍结束 ⇒ 录音仍在进行");

    std::thread::sleep(Duration::from_millis(500));
    rig.ui.invoke_toggle_record();
    assert!(!rig.ui.get_recording(), "停录之后必须归零");
    assert!(
        rig.transport_running(),
        "停录后走带仍在播放（用户的播放继续）"
    );
    rig.settle_landing();
    let placements = rig.placements();
    assert_eq!(placements.len(), 1, "必须恰好落下一个摆放");
    assert_eq!(
        placements[0].1.start_tick,
        press + ONE_BAR_TICKS,
        "摆放起点必须是起录 tick + 预备拍 tick"
    );
}

/// ⭐ **验收 ⑥**：起录前文档节拍器已开 ⇒ 边界后快照节拍器**仍开**（不恢复没动过的那一项）。
#[test]
fn prior_metronome_on_stays_on_after_count_in() {
    let rig = Rig::new("metro-on", 1, true);
    assert!(rig.snapshot_metronome_on(), "起录前节拍器必须开（文档值）");
    let press = rig.playhead();

    rig.ui.invoke_toggle_record();
    rig.assert_count_in_phase("预备拍⑥起录前节拍器已开");

    let (ended, clicks, heard) = pump_until(
        &rig,
        |rig| !rig.transport_running() && rig.snapshot_metronome_on(),
        Duration::from_secs(15),
    );
    assert!(ended, "预备拍会话必须在 15 s 内结束（走带停住）");
    assert!(heard, "渲染输出里必须出现非零样点");
    assert!(clicks >= 4, "预备拍的拍子必须响（≥ 4 拍）");
    assert!(!rig.transport_running(), "边界后走带必须停住（起录前停住）");
    assert!(
        rig.snapshot_metronome_on(),
        "边界后节拍器必须仍开（文档值）"
    );
    assert!(rig.ui.get_recording(), "预备拍结束 ⇒ 录音仍在进行");

    std::thread::sleep(Duration::from_millis(500));
    rig.ui.invoke_toggle_record();
    assert!(!rig.ui.get_recording(), "停录之后必须归零");
    assert!(rig.snapshot_metronome_on(), "停录后节拍器仍开（文档值）");
    rig.settle_landing();
    let placements = rig.placements();
    assert_eq!(placements.len(), 1, "必须恰好落下一个摆放");
    assert_eq!(
        placements[0].1.start_tick,
        press + ONE_BAR_TICKS,
        "摆放起点必须是起录 tick + 预备拍 tick"
    );
}
