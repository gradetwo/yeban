//! T-FIX-2012351：音频回调执行耗时直方图与预算记账的定向判据。
//!
//! # 测什么
//!
//! | # | 判据 |
//! | :-: | :--- |
//! | D1 | 冷值：任何量子之前，8 个新读数全是 0（权威与镜像一致） |
//! | D2 | 真实接线：预热 1 个量子后跑 `process_quantum` 10 个 ⇒ 样本增量 == 10，
//! |   | 最大值 > 0，中位落在 `(0, 预算]`，预算 == 128 帧 @ 48 kHz = 2_666_666 ns，
//! |   | 超预算与超 70% 的增量都是 0；静止点上镜像 == 权威 |
//! | D3 | 模拟耗时：`record_callback_time` 喂确定性时长 ⇒ 桶分布、最大值、
//! |   | 超预算/超 70% 计数、分位（按名次法独立算期望）全部精确命中；
//! |   | 再跑一个量子发布后，镜像 == 权威 |
//! | D4 | 溢出桶：喂 10 ms 样本 ⇒ p99.9 报溢出下界 3_100_000 ns；
//! |   | 再跑一个量子发布后，镜像 == 权威 |
//! | D5 | 率未知：首个量子之前预算为 0，记账不编超限数；直接记入不发布镜像，
//! |   | 镜像仍是冷值 |
//!
//! # 方法说明
//!
//! D3/D4 的“模拟耗时”是任务单点名的口径：直接调公开的
//! [`EngineRuntime::record_callback_time`] 喂确定性纳秒数，不依赖墙上时钟的抖动。
//! 为使期望值与预热量子的落点无关，D3 先快照预热后的直方图，再断言**增量**
//! （桶增量、计数增量），分位期望由“快照桶 + 喂入分布”用名次法独立算出；
//! 名次法本身的手算值由 `rt.rs` 的单元判据钉住（`quantiles_follow_the_rank_rule`）。
//!
//! 镜像发布纪律：镜像只在 `process_quantum` 末尾发布，直接调
//! [`EngineRuntime::record_callback_time`] 不发布镜像。因此 D3/D4 的精确断言
//! 先在权威读数上做完，再多跑一个量子发布，然后断言镜像 == 权威；D5 则断言
//! 直接记入后镜像仍是冷值（权威已有样本、镜像全 0）。
//!
//! 覆盖边界：跑的是回调函数体（`EngineRuntime::process_quantum`），不是 cpal 回调
//! 线程 —— 与 `tests/engine_latency_reading.rs` 同口径。

mod support;

use support::{NoteSpec, TransportRig, two_track_project};
use yeban_engine::rt::{CALLBACK_TIME_BUCKET_WIDTH_NS, CallbackTimeHistogram};
use yeban_engine::snapshot::EngineSnapshot;
use yeban_model::YebanProjectV1;

/// 夹具工程：两条轨各一个四分音符（与 `tests/engine_latency_reading.rs` 同源）。
fn base_project() -> YebanProjectV1 {
    let (project, _first, _second) =
        two_track_project(&[NoteSpec::quarter(60)], &[NoteSpec::quarter(64)]);
    project
}

/// 128 帧 @ 48 kHz 的预算（纳秒；整数除法）。
const BUDGET_128F_48K: u64 = 128 * 1_000_000_000 / 48_000;

/// 名次法分位的**独立实现**（与产品代码同一口径，用于 D3 的期望值计算）。
fn expected_quantile_ns(hist: &CallbackTimeHistogram, permille: u32) -> u64 {
    if hist.samples == 0 {
        return 0;
    }
    let permille = u64::from(permille.clamp(1, 1000));
    let rank = (permille * hist.samples).div_ceil(1000);
    let rank = rank.max(1);
    let mut cumulative = 0u64;
    for (index, count) in hist.buckets.iter().enumerate() {
        cumulative += count;
        if cumulative >= rank {
            if index >= 31 {
                return (index as u64) * CALLBACK_TIME_BUCKET_WIDTH_NS;
            }
            return (index as u64) * CALLBACK_TIME_BUCKET_WIDTH_NS
                + CALLBACK_TIME_BUCKET_WIDTH_NS / 2;
        }
    }
    3_100_000
}

/// D1：冷值全 0，镜像 == 权威。
#[test]
fn cold_stats_and_mirror_report_zero_callback_time() {
    let project = base_project();
    let snapshot = EngineSnapshot::from_project(&project, 1).expect("夹具工程必须能编译成快照");
    assert_eq!(snapshot.sample_rate(), 48_000, "夹具工程必须是 48 kHz");
    let mut rig = TransportRig::new(&project, 1);
    let _ = &mut rig;
    let stats = rig.runtime.stats();
    assert_eq!(stats.callback_time_samples, 0);
    assert_eq!(stats.callback_time_p50_ns, 0);
    assert_eq!(stats.callback_time_p99_ns, 0);
    assert_eq!(stats.callback_time_p999_ns, 0);
    assert_eq!(stats.callback_time_max_ns, 0);
    assert_eq!(stats.callback_time_over_budget, 0);
    assert_eq!(stats.callback_time_over_70pct_budget, 0);
    assert_eq!(stats.callback_time_budget_ns, 0);
    assert_eq!(
        rig.runtime.stats_mirror().read(),
        stats,
        "冷值：静止点上镜像必须与权威读数逐字段相等"
    );
}

/// D5：率未知时预算为 0，记账不编超限数。
#[test]
fn unknown_rate_reports_zero_budget_and_no_over_limit_counts() {
    let project = base_project();
    let mut rig = TransportRig::new(&project, 1);
    // 首个量子之前直接记一次（率尚未武装）。
    rig.runtime.record_callback_time(1_000_000, 128);
    let stats = rig.runtime.stats();
    assert_eq!(stats.callback_time_samples, 1);
    assert_eq!(stats.callback_time_max_ns, 1_000_000);
    assert_eq!(stats.callback_time_budget_ns, 0, "率未知时预算必须为 0");
    assert_eq!(stats.callback_time_over_budget, 0, "预算未知时不得记超预算");
    assert_eq!(
        stats.callback_time_over_70pct_budget, 0,
        "预算未知时不得记超 70%"
    );
    // 直接记入不经过 process_quantum，不发布镜像：镜像仍是冷值，
    // 而权威读数已有样本 —— 这正是“镜像只在量子末尾发布”的纪律。
    let mirror = rig.runtime.stats_mirror().read();
    assert_eq!(mirror.callback_time_samples, 0);
    assert_eq!(mirror.callback_time_max_ns, 0);
    assert_eq!(mirror.callback_time_p999_ns, 0);
    assert_eq!(mirror.callback_time_budget_ns, 0);
}

/// D2：真实接线 —— 预热后跑 10 个量子，测量真的被执行。
#[test]
fn real_process_quantum_calls_wire_the_measurement() {
    let project = base_project();
    let mut rig = TransportRig::new(&project, 1);
    rig.quantum(); // 预热：首个量子含武装与冷缓存开销，耗时偏大，不计入。
    let before = rig.runtime.callback_time_histogram();
    rig.quanta(10);
    let stats = rig.runtime.stats();
    assert_eq!(
        stats.callback_time_samples,
        before.samples + 10,
        "一样本一量子"
    );
    assert!(stats.callback_time_max_ns > 0, "真实渲染耗时必须 > 0");
    assert_eq!(
        stats.callback_time_budget_ns, BUDGET_128F_48K,
        "128 帧 @ 48 kHz 的预算必须是 2_666_666 ns"
    );
    assert!(
        stats.callback_time_p50_ns > 0 && stats.callback_time_p50_ns <= BUDGET_128F_48K,
        "p50 必须落在 (0, 预算]，实测 {}",
        stats.callback_time_p50_ns
    );
    // p99/p99.9 只断言 > 0：11 个样本里名次靠后的那个是偏慢的预热样本，
    // 在共享机负载下它可能超预算 —— 那是真实测量，不是缺陷；分位的精确性由 D3 钉住。
    assert!(stats.callback_time_p99_ns > 0, "p99 必须 > 0");
    assert!(stats.callback_time_p999_ns > 0, "p99.9 必须 > 0");
    assert_eq!(
        stats.callback_time_over_budget, before.over_budget,
        "10 个热量子不得新增超预算"
    );
    assert_eq!(
        stats.callback_time_over_70pct_budget, before.over_70pct_budget,
        "10 个热量子不得新增超 70% 预算"
    );
    // 直方图快照的桶之和 == 样本数（覆盖度见证：测量真的走到了桶里）。
    let hist = rig.runtime.callback_time_histogram();
    let bucketed: u64 = hist.buckets.iter().sum();
    assert_eq!(bucketed, before.samples + 10, "桶内样本数必须等于总样本数");
    assert_eq!(
        rig.runtime.stats_mirror().read(),
        stats,
        "静止点上镜像必须与权威读数逐字段相等"
    );
}

/// D3：模拟耗时 —— 桶分布、最大值、超限计数、分位全部精确命中。
#[test]
fn simulated_latency_quantiles_and_over_limit_counts_are_exact() {
    let project = base_project();
    let mut rig = TransportRig::new(&project, 1);
    rig.quantum(); // 预热：武装采样率（预算 = 2_666_666 ns）。
    let before = rig.runtime.callback_time_histogram();
    assert_eq!(before.budget_ns, BUDGET_128F_48K, "预热后预算必须已知");

    // 喂入分布（预算 2_666_666 ns；70% 预算 = 1_866_666 ns）：
    // 501 × 50µs（0 号桶）、490 × 150µs（1 号桶）、10 × 2.9ms（29 号桶）。
    // 501 而不是 500：预热样本万一落在 1 号桶，p50 的名次（501）仍在 0 号桶内。
    for _ in 0..501 {
        rig.runtime.record_callback_time(50_000, 128);
    }
    for _ in 0..490 {
        rig.runtime.record_callback_time(150_000, 128);
    }
    for _ in 0..10 {
        rig.runtime.record_callback_time(2_900_000, 128);
    }
    let stats = rig.runtime.stats();
    let hist = rig.runtime.callback_time_histogram();
    assert_eq!(hist.samples, before.samples + 1001);
    assert_eq!(hist.buckets[0], before.buckets[0] + 501);
    assert_eq!(hist.buckets[1], before.buckets[1] + 490);
    assert_eq!(hist.buckets[29], before.buckets[29] + 10);
    assert_eq!(hist.max_ns, 2_900_000.max(before.max_ns));
    // 超限：2.9ms 的 10 个既超预算又超 70%；50µs/150µs 的都不超。
    assert_eq!(hist.over_budget, before.over_budget + 10);
    assert_eq!(hist.over_70pct_budget, before.over_70pct_budget + 10);
    assert_eq!(stats.callback_time_samples, hist.samples);
    assert_eq!(stats.callback_time_max_ns, hist.max_ns);
    assert_eq!(stats.callback_time_over_budget, hist.over_budget);
    assert_eq!(
        stats.callback_time_over_70pct_budget,
        hist.over_70pct_budget
    );
    assert_eq!(stats.callback_time_budget_ns, BUDGET_128F_48K);
    // 分位：由“快照桶 + 喂入分布”独立算期望（名次法）。
    assert_eq!(stats.callback_time_p50_ns, expected_quantile_ns(&hist, 500));
    assert_eq!(stats.callback_time_p99_ns, expected_quantile_ns(&hist, 990));
    assert_eq!(
        stats.callback_time_p999_ns,
        expected_quantile_ns(&hist, 999)
    );
    // p50 必须落在 0 号桶（喂入的 501 个 50µs 占一半以上）。
    assert_eq!(stats.callback_time_p50_ns, 50_000);
    // p99.9 必须落在 29 号桶（2.9ms 的 10 个占 1%，恰好覆盖最后 1%）。
    assert_eq!(stats.callback_time_p999_ns, 2_950_000);
    // 精确断言做完后，再跑一个量子发布镜像，镜像必须与新权威逐字段相等。
    rig.quantum();
    assert_eq!(
        rig.runtime.stats_mirror().read(),
        rig.runtime.stats(),
        "发布量子后，静止点上镜像必须与权威读数逐字段相等"
    );
}

/// D4：溢出桶 —— 喂 10 ms 样本，p99.9 报溢出下界。
#[test]
fn overflow_bucket_quantile_reports_its_lower_bound() {
    let project = base_project();
    let mut rig = TransportRig::new(&project, 1);
    rig.quantum(); // 预热 1 个样本（首个量子耗时偏大，落点不限），武装采样率。
    let before = rig.runtime.callback_time_histogram();
    for _ in 0..5 {
        rig.runtime.record_callback_time(10_000_000, 128);
    }
    let stats = rig.runtime.stats();
    assert_eq!(stats.callback_time_samples, before.samples + 5);
    // rank(p99.9) = ceil(999×(n+5)/1000) > n（n 为预热样本数）⇒ 第 rank 个样本在溢出桶。
    assert_eq!(stats.callback_time_p999_ns, 3_100_000);
    assert_eq!(stats.callback_time_max_ns, 10_000_000.max(before.max_ns));
    assert_eq!(
        stats.callback_time_over_budget,
        before.over_budget + 5,
        "10 ms 全部超预算"
    );
    assert_eq!(
        stats.callback_time_over_70pct_budget,
        before.over_70pct_budget + 5
    );
    // 精确断言做完后，再跑一个量子发布镜像，镜像必须与新权威逐字段相等。
    rig.quantum();
    assert_eq!(
        rig.runtime.stats_mirror().read(),
        rig.runtime.stats(),
        "发布量子后，静止点上镜像必须与权威读数逐字段相等"
    );
}
