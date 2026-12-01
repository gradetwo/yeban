//! T-FIX-2003171 的**实测**夹具：把「已有 N 个音符的工程 + 一批 M 条 op 的提交」
//! 跑一遍，输出提交耗时、峰值 RSS 增量、以及「一步撤销是否逐字节回到提交前」。
//!
//! 用法（同一份参数在修前 / 修后两个树上各跑一次，读数之差就是这次修掉的内存代价）：
//!
//! ```text
//! cargo run -p yeban-mcp --example batch_scale -- 100000 100000
//! cargo run -p yeban-mcp --example batch_scale -- 100000 1000
//! ```

use std::time::Instant;

use yeban_mcp::undo_session::{CommitRequest, UndoSession, wiring_fixture};
use yeban_model::music::MidiNote;
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, Op, OpOrigin};

const NOW: u64 = 1_760_000_000_000;

fn peak_rss_bytes() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|kib| kib.parse::<u64>().ok())
        .map_or(0, |kib| kib * 1024)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let notes: usize = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100_000);
    let batch: usize = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(notes);

    let project = filled_project();
    let fixture = wiring_fixture(&project).expect("规范样本工程里有 MIDI 音符");
    let mut session = UndoSession::open("<measure>", "yeban-cli", project, NOW).expect("打开会话");

    // 阶段 1：把工程撑到 N 个音符（一次提交，op 数 = N）。
    let mut ids = Vec::with_capacity(notes);
    let mut add_ops = Vec::with_capacity(notes);
    for index in 0..notes {
        let id = EntityId::new();
        ids.push(id);
        add_ops.push(Op::AddNote {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note: MidiNote::new(
                id,
                u64::try_from(index).expect("fits") * 24,
                48 + u8::try_from(index % 24).expect("0..=23"),
                24,
            ),
        });
    }
    session
        .commit(CommitRequest {
            now_ms: NOW + 1,
            origin: OpOrigin::MidiInput,
            message: "seed project".to_owned(),
            ops: add_ops,
        })
        .expect("撑工程");

    // 阶段 2：在**这份大工程**上提交 M 条 op，量峰值 RSS 增量。
    let mut velocities = vec![100_u8; notes];
    let mut ops = Vec::with_capacity(batch);
    for index in 0..batch {
        let slot = index % notes;
        let old = velocities[slot];
        let new = if old == 100 { 64 } else { 100 };
        velocities[slot] = new;
        ops.push(Op::ModifyNoteVelocity {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note_id: ids[slot],
            old_vel: old,
            new_vel: new,
        });
    }

    let before = session.project_bytes().expect("序列化");
    let base_peak = peak_rss_bytes();
    let started = Instant::now();
    session
        .commit(CommitRequest {
            now_ms: NOW + 2,
            origin: OpOrigin::UserUi,
            message: "large batch".to_owned(),
            ops,
        })
        .expect("大批次提交");
    let elapsed = started.elapsed();
    let peak = peak_rss_bytes();
    let delta = peak.saturating_sub(base_peak);

    let undone = session.undo_steps(1).expect("一步撤销");
    let after = session.project_bytes().expect("序列化");
    let restored = after == before;

    println!(
        "notes={notes} batch={batch} commit_ms={} peak_delta_bytes={delta} peak_rss_bytes={peak} \
         undone_steps={} op_kinds={} restored={restored} project_bytes={}",
        elapsed.as_millis(),
        undone.steps,
        undone.op_kinds.len(),
        after.len(),
    );
    assert!(restored, "一步撤销必须逐字节回到提交前");
}
