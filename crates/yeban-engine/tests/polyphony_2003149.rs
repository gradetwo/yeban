//! T-FIX-2003149：`polyphony`（SFZ v2 group 级跨音高复音上限）的红→绿判据。
//!
//! 量什么（先说再跑）：
//! * **P1**（核心）：同一 group、不同音高连发 `N=5`，`polyphony=2` ⇒ 在场声部数
//!   恒 ≤ 2；内置正对照（去掉 opcode / `polyphony=0`）⇒ 在场 **5**。
//!   ⭐ 这是严格红→绿：**修复前** `polyphony` 进 unknown 清单被忽略 ⇒ 在场 **5**（红）；
//!   ⛔ 若误做成 `note_polyphony`（只数同一音高），不同音高不会互相掐 ⇒ 仍 5（红）。
//! * **P2**（键是 group）：两个不同 `group` 各 `polyphony=2`，各连发 ⇒ 合计 **4**
//!   （若做成全局上限会停在 2 ⇒ 红）。
//! * **P3**（摊平表带上读数）：`PreparedRegion::polyphony()` 回读；缺省 / `=0` ⇒ unlimited。
//! * **P4**（不静默）：`legato_low`（规范文本值，本单不支持）⇒ 响亮 `Err`；
//!   `-1` ⇒ `IntegerOutOfRange`（⛔ 不静默吞）。

use std::sync::Arc;

use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};
use yeban_sfz::error::SfzError;

const N: usize = 5;
const LIMIT: usize = 2;

fn flat_sample(frames: usize) -> InMemorySample {
    InMemorySample {
        channels: 1,
        pcm: Arc::new(vec![1.0f32; frames]),
        sample_hz: 48_000.0,
        loop_points: None,
    }
}

fn prepare(text: &str) -> PreparedSfz {
    let instrument = SfzInstrument::load(text.to_owned(), &Default::default())
        .expect("判据夹具的 SFZ 必须解析成功");
    PreparedSfz::prepare(&instrument, &flat_sample(4096), 48_000.0).expect("摊平必须成功")
}

/// 一条覆盖 key 60..64 的区域（可带 group）；⚠ 只有 `polyphony` 相关位不同 ⇒ 对照干净。
/// ⚠ 必须 `lokey/hikey` 覆盖多个音高：`polyphony` 是跨音高限制，若区域只匹配单一 key，
/// 触发别的音高根本不建声部，判据就量不到跨音高的互相掐。
fn one_region(opcode: &str) -> String {
    format!("<region> sample=a.wav lokey=60 hikey=64 pitch_keycenter=60 {opcode}\n")
}

/// P1：`polyphony` 真的按 group 跨音高限制在场声部数。
#[test]
fn p1_polyphony_caps_standing_voices_across_pitches_in_a_group() {
    let limited = prepare(&one_region("group=1 polyphony=2"));
    let unlimited0 = prepare(&one_region("group=1 polyphony=0"));
    let absent = prepare(&one_region("group=1"));

    // ⭐ 摊平表**真的**带上了读数（P3 的第一腿）。
    assert_eq!(limited.regions()[0].polyphony().limit, LIMIT as u32);
    assert!(!limited.regions()[0].polyphony().is_unlimited());
    for plan in [&unlimited0, &absent] {
        assert!(
            plan.regions()[0].polyphony().is_unlimited(),
            "`polyphony=0` 与「未给出」同义（与 `note_polyphony` 同口径）"
        );
    }

    // ⭐ 主臂：同一区域、不同音高（60/61/62/63/64）连发 5 次。
    // ⚠ 同 group ⇒ 若限制生效，5 个不同音高的声部也应互相掐到 ≤ 2。
    let mut pool = SfzVoicePool::new(48_000.0);
    let notes = [60u8, 61, 62, 63, 64];
    let mut readings = Vec::new();
    for note in notes {
        pool.trigger_note(&limited, note, 100, u64::MAX, 1.0, None);
        readings.push(pool.active_count());
    }
    println!("[P1] `polyphony=2` 跨音高连发逐次在场数 = {readings:?}");
    assert_eq!(
        readings,
        vec![1, 2, 2, 2, 2],
        "⭐ 在场声部数恒 ≤ {LIMIT}（⛔ 若按 note_polyphony 只数同音高，这里会是 5）"
    );

    // ⭐ 剩下的声部必须真的出声（⛔ 不是"全掐成静音"的假绿）。
    let mut out = vec![0.0f32; 256];
    pool.render_into(&limited, 0, &mut out);
    let nonzero = out.iter().filter(|s| **s != 0.0).count();
    assert!(nonzero > 0, "主臂必须真的出声");
    assert!(pool.active_count() <= LIMIT);

    // ⭐ 内置正对照：去掉 opcode / `=0` ⇒ 5 个不同音高全部在场（夹具真的有牙）。
    for (label, plan) in [("polyphony=0", &unlimited0), ("无 opcode", &absent)] {
        let mut control = SfzVoicePool::new(48_000.0);
        for note in notes {
            control.trigger_note(plan, note, 100, u64::MAX, 1.0, None);
        }
        println!("[P1] 正对照（{label}）在场 = {}", control.active_count());
        assert_eq!(
            control.active_count(),
            N,
            "⭐ 正对照（{label}）必须 {N} 个在场 ⇒ 差异真的体现在读数上"
        );
    }
}

/// P2：上限的键是 `group`，不同 group 各算各的（⛔ 不是全局上限）。
#[test]
fn p2_polyphony_key_is_the_group_not_global() {
    // 两条区域、各自 group 与 polyphony=2；用 lokey/hikey 把它们分开到不同音高段。
    let text = concat!(
        "<region> sample=a.wav lokey=60 hikey=64 pitch_keycenter=60 group=1 polyphony=2\n",
        "<region> sample=a.wav lokey=70 hikey=74 pitch_keycenter=70 group=2 polyphony=2\n",
    );
    let plan = prepare(text);
    let mut pool = SfzVoicePool::new(48_000.0);
    // group=1 连发 3 次（不同音高），group=2 连发 3 次（不同音高）。
    for note in [60u8, 61, 62] {
        pool.trigger_note(&plan, note, 100, u64::MAX, 1.0, None);
    }
    for note in [70u8, 71, 72] {
        pool.trigger_note(&plan, note, 100, u64::MAX, 1.0, None);
    }
    let standing = pool.active_count();
    println!("[P2] 两 group（各 polyphony=2）合计在场 = {standing}");
    assert_eq!(
        standing, 4,
        "⭐ 每个 group 各 ≤ 2 ⇒ 合计 4（若做成全局上限会停在 2 ⇒ 红）"
    );
}

/// P4：非法/未支持的 `polyphony` 值必须响亮报错，⛔ 不静默忽略。
#[test]
fn p4_illegal_polyphony_values_fail_loudly() {
    let load = |text: &str| SfzInstrument::load(text.to_owned(), &Default::default());

    let legato = load("<region> sample=a.wav polyphony=legato_low\n")
        .expect_err("⭐ 规范文本值 `legato_low` 本单不支持 ⇒ 必须响亮报错（⛔ 不静默吞）");
    assert!(
        matches!(legato, SfzError::InvalidInteger { .. }),
        "⭐ 必须是 `InvalidInteger`，实得 {legato:?}"
    );

    let negative =
        load("<region> sample=a.wav polyphony=-1\n").expect_err("⭐ 负的 polyphony 必须响亮报错");
    assert!(
        matches!(negative, SfzError::IntegerOutOfRange { .. }),
        "⭐ 必须是 `IntegerOutOfRange`，实得 {negative:?}"
    );
}
