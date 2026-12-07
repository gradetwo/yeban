//! L-02（T-FIX-2012209）判据：自动保存的**重活**必须离开 UI 线程。
//!
//! # 钉住什么
//!
//! | # | 判据 | 钉住什么 |
//! | :-- | :--- | :--- |
//! | 1 | [`a_20mib_project_tick_stays_under_5ms`] | 含 20 MiB 内嵌资产时，一跳（UI 线程上的全部工作）< 5 ms；草稿最终仍可解码 |
//! | 2 | [`single_flight_skips_the_next_snapshot_without_queueing`] | 上一份在写 ⇒ 这一跳记 `SkippedInFlight`，⛔ 不排队、⛔ 不叠批 |
//! | 3 | [`tick_does_not_serialize_the_whole_project_for_the_gate`] | 判"变没变"用修订键，不再每跳 `project_fingerprint`（全量序列化 + SHA-256） |
//!
//! 判据 1 的阈值取自任务验收（"自动保存触发当帧 UI 阻塞 < 5ms"）；测量对象是
//! [`host::autosave_draft_tick`] 本身 —— 定时器闭包除了它只多做一次事件排空。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::autosave_worker;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, DraftTick};
use yeban_app::ui::MainWindow;
use yeban_app::undo::UndoPort;
use yeban_app::undo::undo_session::UndoSession;
use yeban_model::project::{AssetMetadata, MediaKind};
use yeban_model::{AssetHash, YebanProjectV1};

const NOW_MS: u64 = 1_760_000_000_000;

/// 后台写盘槽位是**进程级单例**（产品里就该是单例）⇒ 同一测试进程里两条判据
/// 必须串行，否则一条在飞时另一条会看到 `SkippedInFlight`（那是真行为，不是 bug）。
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
/// 任务验收口径：当帧 UI 阻塞上限。
const FRAME_BUDGET: Duration = Duration::from_millis(5);
/// 判据用的资产规模：20 MiB（任务验收指定）。
const ASSET_BYTES: usize = 20 * 1024 * 1024;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-lat-l02-{tag}-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 20 MiB 的资产字节：用 xorshift 填成**不可压缩**的形状（全零会被 zstd 压成几个字节，
/// 那测的就不是真实音频工程的写盘成本了）。
fn asset_bytes() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(ASSET_BYTES);
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    while bytes.len() < ASSET_BYTES {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        for shift in [0, 8, 16, 24, 32, 40, 48, 56] {
            if bytes.len() >= ASSET_BYTES {
                break;
            }
            bytes.push(((state >> shift) & 0xff) as u8);
        }
    }
    bytes
}

/// 建一个"含 20 MiB 内嵌音频资产"的会话（等价于用户导入了 20 MB 素材并落了一个片段引用）。
fn session_with_20mib_asset() -> (
    yeban_ui_test_port::render::LivePort<MainWindow>,
    Rc<UndoPort>,
    AssetHash,
) {
    let bytes = asset_bytes();
    let hash = AssetHash::of_bytes(&bytes);
    let mut project = YebanProjectV1::default();
    project.assets.insert(
        hash.clone(),
        AssetMetadata {
            hash: hash.clone(),
            original_path: "samples/20mib.wav".to_owned(),
            byte_len: u64::try_from(bytes.len()).expect("20 MiB"),
            media_kind: MediaKind::Audio,
            license: "CC0-1.0".to_owned(),
            frames: None,
            sample_rate: None,
        },
    );
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = yeban_app::scene::DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<lat-l02>", "yeban-app", project, NOW_MS).expect("撤销会话必须能打开"),
    ));
    // 池里必须有字节：`assets_for_save` 按工程引用过滤，引用在、字节在，才是真实的 20 MiB。
    assert!(
        undo.insert_asset(hash.clone(), bytes),
        "20 MiB 资产必须进会话池"
    );
    let live = yeban_ui_test_port::render::LivePort::new(
        yeban_ui_test_port::Size::new(1440, 900),
        yeban_ui_test_port::port::Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 活窗口");
    (live, undo, hash)
}

fn tick_state() -> (
    Rc<std::cell::RefCell<Option<String>>>,
    Rc<std::cell::Cell<u64>>,
) {
    (
        Rc::new(std::cell::RefCell::new(None)),
        Rc::new(std::cell::Cell::new(yeban_app::autosave::save_generation())),
    )
}

/// 跳到"写完并排空"为止（判据的确定性收尾，⛔ 不靠 sleep 猜时长）。
fn drain(timeout: Duration) {
    assert!(
        autosave_worker::wait_until_idle(timeout),
        "后台写盘必须在 {timeout:?} 内排空"
    );
}

fn draft_decodable(draft: &Path) -> YebanProjectV1 {
    let bytes = std::fs::read(draft).expect("读草稿");
    yeban_model::container::read_project_container(
        &bytes,
        &yeban_model::container::ContainerLimits::default(),
    )
    .expect("草稿必须是可解码的工程容器")
    .project
}

/// ① 20 MiB 工程：一跳（UI 线程上的全部工作）必须 < 5 ms；草稿最终可解码且带资产。
#[test]
fn a_20mib_project_tick_stays_under_5ms() {
    let _serial = serial();
    let scratch = Scratch::new("20mib");
    let target = scratch.path("big.yeban");
    let draft = yeban_app::autosave::draft_path(&target);
    let (live, undo, hash) = session_with_20mib_asset();
    let ui = live.ui();
    host::retarget_autosave_target(ui, &target);
    let (last_written, last_generation) = tick_state();

    // 取 3 次的最小值：判据会与其它测试二进制并行跑，单次采样可能被调度噪声抬高；
    // "当帧阻塞"的口径是这一跳**自身**的工作量，最小值才是它的真值。
    let mut samples = Vec::new();
    let mut writes = Vec::new();
    for round in 0..3 {
        // 第 2/3 轮先制造"内容变了"：清基线 + 删草稿（最后一轮的不删，留给下面的落盘断言）。
        if round > 0 {
            last_written.borrow_mut().take();
            let _ = std::fs::remove_file(&draft);
        }
        let started = Instant::now();
        let tick = host::autosave_draft_tick(ui, &undo, &last_written, &last_generation);
        samples.push(started.elapsed());
        assert_eq!(
            tick,
            DraftTick::Queued,
            "20 MiB 工程的一跳必须只投递，实得 {tick:?}"
        );
        let write_started = Instant::now();
        drain(Duration::from_secs(120));
        writes.push(write_started.elapsed());
    }
    let elapsed = samples.iter().copied().min().expect("至少一次采样");
    assert!(
        elapsed < FRAME_BUDGET,
        "自动保存当帧 UI 阻塞必须 < 5ms，三次实测 {samples:?}（20 MiB 内嵌资产）"
    );

    let write_elapsed = writes.last().copied().expect("至少一次写盘采样");
    assert!(
        draft.exists(),
        "后台写盘必须真的落出草稿: {}",
        draft.display()
    );
    let project = draft_decodable(&draft);
    assert!(
        project.assets.contains_key(&hash),
        "草稿必须带着工程引用的 20 MiB 资产索引"
    );
    // 如实记录：被搬走的这坨重活耗时远超当帧预算（这就是修前每跳卡住的量）。
    eprintln!(
        "L-02 20MiB: tick(UI)={elapsed:?}, 后台写盘={write_elapsed:?}, draft={} bytes",
        std::fs::metadata(&draft).map(|m| m.len()).unwrap_or(0)
    );
}

/// ② 单飞：上一份还在写 ⇒ 下一跳记 `SkippedInFlight`，⛔ 不排队（槽位里没有第二份）。
#[test]
fn single_flight_skips_the_next_snapshot_without_queueing() {
    let _serial = serial();
    let scratch = Scratch::new("inflight");
    let target = scratch.path("busy.yeban");
    let (live, undo, _hash) = session_with_20mib_asset();
    let ui = live.ui();
    host::retarget_autosave_target(ui, &target);
    let (last_written, last_generation) = tick_state();

    // 第一跳投递一份 20 MiB 作业（写盘要几十毫秒到几秒）。
    let first = host::autosave_draft_tick(ui, &undo, &last_written, &last_generation);
    assert_eq!(first, DraftTick::Queued, "第一跳必须投递，实得 {first:?}");
    // 立刻再跳：基线还是空的（事件没排空），内容"变了"，但上一份在写。
    let stats_before = autosave_worker::stats();
    let second = host::autosave_draft_tick(ui, &undo, &last_written, &last_generation);
    let stats_after = autosave_worker::stats();
    assert_eq!(
        second,
        DraftTick::SkippedInFlight,
        "上一份在写时这一跳必须显式跳过，实得 {second:?}"
    );
    assert!(
        stats_after.skipped_in_flight > stats_before.skipped_in_flight,
        "跳过必须记账（in_flight 计数必须增加）"
    );
    // ⛔ 不排队：槽位里只有"在写"的那一份，没有攒出第二份待写。
    drain(Duration::from_secs(120));
    assert!(
        !autosave_worker::is_in_flight(),
        "排空后槽位必须空（⛔ 不许留下排队的第二份）"
    );
    assert!(
        yeban_app::autosave::draft_path(&target).exists(),
        "第一份必须写成草稿"
    );
}

/// ④ 写盘期间用户手动保存：抬了代际 ⇒ 回传时必须**丢弃**这份旧草稿，且不抬基线。
#[test]
fn a_manual_save_during_the_write_discards_the_stale_draft() {
    let _serial = serial();
    let scratch = Scratch::new("save-race");
    let target = scratch.path("race.yeban");
    let draft = yeban_app::autosave::draft_path(&target);
    let (live, undo, _hash) = session_with_20mib_asset();
    let ui = live.ui();
    host::retarget_autosave_target(ui, &target);
    let (last_written, last_generation) = tick_state();

    let tick = host::autosave_draft_tick(ui, &undo, &last_written, &last_generation);
    assert_eq!(tick, DraftTick::Queued, "第一跳必须投递，实得 {tick:?}");
    // 写盘还在飞的时候，用户按了保存：代际前进 + 草稿清理。
    yeban_app::autosave::note_saved(&target).expect("保存后的清理必须成功");
    let baseline_before = last_written.borrow().clone();

    drain(Duration::from_secs(120));
    host::poll_autosave_events(ui, &last_written);
    assert!(
        !draft.exists(),
        "手动保存之后，旧草稿必须被丢弃（⛔ 不许留着当下次启动的恢复候选）: {}",
        draft.display()
    );
    assert_eq!(
        last_written.borrow().clone(),
        baseline_before,
        "被丢弃的作业不许抬 `last_written` 基线"
    );
}

/// ③ 门禁不再每跳全量序列化：一跳实现里没有 `project_fingerprint`，基线用修订键。
#[test]
fn tick_does_not_serialize_the_whole_project_for_the_gate() {
    let _serial = serial();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/host.rs");
    let host = std::fs::read_to_string(&path).expect("读 host.rs");
    let at = host
        .find("pub fn autosave_draft_tick(")
        .expect("一跳实现不见了");
    let tick = &host[at..at + host[at..].find("\n}\n").unwrap_or(host.len() - at)];
    assert!(
        !tick.contains("project_fingerprint"),
        "L-02：一跳实现不许再把整份工程序列化成指纹（⛔ 每跳 O(工程大小)）"
    );
    assert!(
        tick.contains("port.revision_key()"),
        "L-02：判\"变没变\"必须用单调修订键"
    );
}
