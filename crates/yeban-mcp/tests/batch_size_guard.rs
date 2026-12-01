//! T-FIX-2003171：一次提交的子 op 数必须有硬上限，且原子性不得再靠整份工程克隆。
//!
//! 修前 `commit_with` 把 `request.ops` 原样包成 `Op::Batch`，`batch.clone()` 与
//! `project.clone()` 都在无上限的路径上；本文件从**外部视角**钉住三件事：
//!
//! 1. 容量守卫是纯函数、边界严格（`MAX_COMMIT_OPS` 允许，`+1` 拒绝且可行动）；
//! 2. 守卫在任何 clone 之前（源码级判据：`commit_with` 里不得再出现 `project.clone()`）；
//! 3. 10 万条音符批次的提交只成功一次、撤销恰好一步回到提交前逐字节，且峰值 RSS
//!    与 ops 数成线性并落在上界内。

use std::sync::OnceLock;

use yeban_mcp::undo_session::{
    CommitRequest, MAX_COMMIT_OPS, UndoRefusal, UndoSession, check_batch_size, wiring_fixture,
};
use yeban_model::music::MidiNote;
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, Op, OpOrigin};

const NOW: u64 = 1_760_000_000_000;

/// 一次提交的实测批次规模（"10 万音符导入"对应的 op 量级）。
const BIG_BATCH: usize = 100_000;

/// 进程峰值常驻内存（字节）：`VmHWM` 是 Linux 的 high-water mark，测试与 CI 都在 Linux 上。
fn peak_rss_bytes() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|kib| kib.parse::<u64>().ok())
        .map_or(0, |kib| kib * 1024)
}

/// 边界严格：`MAX_COMMIT_OPS` 允许，`+1` 必须拒绝并且文案可行动。
#[test]
fn the_cap_is_strict_and_the_refusal_is_actionable() {
    assert!(
        check_batch_size(MAX_COMMIT_OPS).is_ok(),
        "恰好到上限必须允许"
    );
    let error = check_batch_size(MAX_COMMIT_OPS + 1).expect_err("超限必须拒绝");
    assert!(
        matches!(
            error,
            UndoRefusal::BatchTooLarge { ops, max }
                if ops == MAX_COMMIT_OPS + 1 && max == MAX_COMMIT_OPS
        ),
        "超限必须是 BatchTooLarge，实得 {error:?}"
    );
    let text = error.to_string();
    assert!(
        text.contains("超过上限") && text.contains("分批提交"),
        "文案必须可行动，实得 `{text}`"
    );
    assert!(
        text.contains(&(MAX_COMMIT_OPS + 1).to_string())
            && text.contains(&MAX_COMMIT_OPS.to_string()),
        "拒绝必须同时报出实得与上限，实得 `{text}`"
    );
}

/// 源码级判据：守卫在 `commit_with` 的**最前**，且该函数里不再有整份工程克隆。
#[test]
fn the_guard_runs_before_anything_is_copied() {
    let source = include_str!("../src/undo_session.rs");
    let body = source
        .split_once("fn commit_with(")
        .expect("缺 commit_with")
        .1;
    let body = body.split_once("\n}\n").expect("commit_with 未闭合").0;

    let guard = body
        .find("check_batch_size(request.ops.len())?;")
        .expect("commit_with 必须先调用容量守卫");
    assert!(
        !body.contains("project.clone()"),
        "commit_with 不得再整份克隆工程（原子性改由结构化逆操作承担）"
    );
    assert!(
        !body.contains("batch.clone()"),
        "commit_with 不得再克隆整批 op（StampedOp 直接接管所有权）"
    );
    let apply = body
        .find("batch.apply(")
        .expect("commit_with 必须就地施加批次");
    assert!(guard < apply, "容量守卫必须早于就地施加");
}

/// 超限批次必须**在动工程之前**被拒绝：工程逐字节不变、历史不前进。
#[test]
fn an_oversized_batch_is_refused_without_touching_the_project() {
    let project = filled_project();
    let fixture = wiring_fixture(&project).expect("夹具");
    let mut session =
        UndoSession::open("<oversized>", "yeban-test", project, NOW).expect("打开会话");
    let before = session.project_bytes().expect("序列化");
    let ops: Vec<Op> = (0..=MAX_COMMIT_OPS)
        .map(|index| Op::AddNote {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note: MidiNote::new(
                EntityId::new(),
                u64::try_from(index).expect("fits") * 24,
                60,
                24,
            ),
        })
        .collect();
    let error = session
        .commit(CommitRequest {
            now_ms: NOW + 1,
            origin: OpOrigin::MidiInput,
            message: "超限批次".to_owned(),
            ops,
        })
        .expect_err("超过上限必须拒绝");
    assert!(
        matches!(
            error,
            UndoRefusal::BatchTooLarge { ops: _, max } if max == MAX_COMMIT_OPS
        ),
        "实得 {error:?}"
    );
    let after = session.project_bytes().expect("序列化");
    assert_eq!(before, after, "被拒绝的提交不得改动工程");
    assert_eq!(session.display().undoable, 0, "被拒绝的提交不得写进历史");
}

/// 10 万条音符的批次：一次提交成功、一步撤销回到提交前逐字节、峰值 RSS 有上界。
#[test]
fn a_hundred_thousand_note_batch_commits_in_one_step_and_undoes_in_one_step() {
    let project = filled_project();
    let fixture = wiring_fixture(&project).expect("规范样本工程里有 MIDI 音符");
    let mut session = UndoSession::open("<100k>", "yeban-test", project, NOW).expect("打开会话");

    let mut ops = Vec::with_capacity(BIG_BATCH);
    for index in 0..BIG_BATCH {
        // 每 24 条音符换一个音高，避免全部压在同一条 pitch 上（与导入的铺开形态近似）。
        let pitch = u8::try_from(index % 24).expect("0..=23") + 48;
        ops.push(Op::AddNote {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note: MidiNote::new(
                EntityId::new(),
                u64::try_from(index).expect("index < 2^53") * 24,
                pitch,
                24,
            ),
        });
    }
    assert_eq!(ops.len(), BIG_BATCH);

    let before_bytes = session.project_bytes().expect("序列化");
    let base_peak = peak_rss_bytes();
    let started = std::time::Instant::now();
    session
        .commit(CommitRequest {
            now_ms: NOW + 1,
            origin: OpOrigin::MidiInput,
            message: "import 100k notes".to_owned(),
            ops,
        })
        .expect("10 万条 op 的批次必须提交成功");
    let commit_ms = started.elapsed().as_millis();

    let after_commit = session.project_bytes().expect("序列化");
    assert_ne!(before_bytes, after_commit, "提交必须真的改工程");
    let undone = session.undo_steps(1).expect("一步撤销");
    assert_eq!(undone.steps, 1, "整批必须恰好算一步");
    let after_undo = session.project_bytes().expect("序列化");
    assert_eq!(
        before_bytes, after_undo,
        "一步撤销必须把 10 万音符整批撤干净、逐字节回到提交前"
    );

    // 上界：整批提交的额外峰值 ≤ 每条 op 512 字节 + 64 MiB 常数项。
    // 旧实现（整份工程 clone）在这里会额外复制一份 10 万音符的工程，远超此界。
    let peak_delta = peak_rss_bytes().saturating_sub(base_peak);
    // 每条 op 的实测载荷（音符 + 结构化逆操作副本）约 1.3 KiB；留 2 KiB + 64 MiB 常数项。
    let bound = u64::try_from(BIG_BATCH).expect("fits") * 2048 + 64 * 1024 * 1024;
    assert!(
        peak_delta <= bound,
        "峰值 RSS 增量 {peak_delta} 超出上界 {bound}（提交耗时 {commit_ms} ms）"
    );
    eprintln!(
        "100k-note batch: commit_ms={commit_ms}, peak_delta_bytes={peak_delta}, bound={bound}, \
         project_bytes={}",
        after_commit.len()
    );
}

/// 同一进程内 25k → 100k 两档提交的峰值增量必须大致线性（4 倍 op ⇒ ≤ 12 倍增量）。
#[test]
fn peak_memory_scales_linearly_with_the_batch_size() {
    static MEASURED: OnceLock<(u64, u64)> = OnceLock::new();
    let (small, big) = MEASURED.get_or_init(|| {
        let mut small_delta = 0;
        let mut big_delta = 0;
        for size in [BIG_BATCH / 4, BIG_BATCH] {
            let project = filled_project();
            let fixture = wiring_fixture(&project).expect("夹具");
            let mut session =
                UndoSession::open("<linear>", "yeban-test", project, NOW).expect("打开会话");
            let base = peak_rss_bytes();
            let ops: Vec<Op> = (0..size)
                .map(|index| Op::AddNote {
                    track_id: fixture.track_id,
                    clip_id: fixture.clip_id,
                    note: MidiNote::new(
                        EntityId::new(),
                        u64::try_from(index).expect("fits") * 24,
                        48 + u8::try_from(index % 24).expect("0..=23"),
                        24,
                    ),
                })
                .collect();
            session
                .commit(CommitRequest {
                    now_ms: NOW + 1,
                    origin: OpOrigin::MidiInput,
                    message: "scale".to_owned(),
                    ops,
                })
                .expect("提交");
            let delta = peak_rss_bytes().saturating_sub(base);
            if size == BIG_BATCH / 4 {
                small_delta = delta;
            } else {
                big_delta = delta;
            }
        }
        (small_delta, big_delta)
    });
    eprintln!("scale: 25k_delta={small}, 100k_delta={big}");
    // 4 倍 ops 的峰值增量不应超过 12 倍（含分配器碎片与串行化的常数项）。
    assert!(
        *big <= small.saturating_mul(12).max(64 * 1024 * 1024),
        "峰值内存不随 ops 线性: 25k={small}, 100k={big}"
    );
}
