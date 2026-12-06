//! `line/engine-tape-delay` 的端到端判据：**每轨插入磁带饱和 + 乒乓延迟**
//! （`crate::insert` → `rt`）。
//!
//! 本文件与本 crate 的 `tests/reverb_insert.rs`（混响）是**同一条链的第四、五件器件**：
//! `c792fdc` 接压缩器、`db1850f` 把槽位换成通道条、混响是第三件、本票在**同一条链**上
//! 加磁带饱和（`yeban_dsp::tape`）与乒乓延迟（`yeban_dsp::delay`）。
//!
//! 全部判据断言在**真实渲染路径**产出的样本上：
//! `YebanProjectV1` → `EngineSnapshot::from_project` → `SnapshotSlot` →
//! `EngineRuntime::process_quantum`。`support` 模块刻意不给测试专用捷径。
//!
//! | 编号 | 判据 | 怎么变红（注入） |
//! | :--- | :--- | :--- |
//! | T0 | 未武装的四种口径（参数为空 / 参数不认识 / `bypassed` / 内置乐器）与“没有设备链”逐字节相同 | 收下 `tape_drive` / `delay_mix` 等名字 / 对“没有参数的设备”也挂器件 / bypass 后偷偷取默认参数 |
//! | T1 | 命中的磁带设备**真的武装进实时侧**（`armed_tape(轨)` 逐字段逐位等于快照投影）＋ `EngineStats::insert_tape_frames` 等于渲染帧数；输出与未武装逐位不同（非直通） | 快照里有、实时侧没读（`armed_tape` 为 `None` / 计数恒 0）/ 处理级被接到不参与混音的地方 |
//! | T2 | 命中的延迟设备**真的武装进实时侧**（`armed_delay(轨)` 逐字段逐位等于快照投影）＋ `EngineStats::insert_delay_frames` 等于渲染帧数；输出与未武装逐位不同 | 同上 |
//! | T3 | **离线/实时值对齐**：实时输出与“同一台 DSP 器件在同一份干声上按 128 帧分块跑出来的参照”逐样本相同（磁带与延迟各一，延迟含乒乓开/关两档） | 实时侧喂错参数 / 喂错输入 / 单声道取中值算错 |
//! | T4 | `delay_mix = 0` 是**逐位直通**；`tape_drive = 0` 或 `tape_mix = 0` 是**逐位直通**（调用点门控：器件的 `process` 本身不检查这两道门） | 把调用点的门控删掉（延迟的状态照样推进、磁带照样跑过采样往返） |
//! | T5 | **换采样率的快照不武装延迟**（`insert_delay_rate_rejects` 累加、槽位归零、换回后重新武装）；**磁带重配后仍武装**（`configure` 不分配，槽位不归零、帧数继续增长、武装采样率跟着快照走） | 在快照边界调用 `Delay::configure`（那会在音频线程分配 + 释放）/ 磁带也整段不武装 |
//!
//! ## T3 的口径（**明说**）
//!
//! 离线链的磁带/延迟级就是**同一台器件的同一次调用**（`yeban_render::inserts::InsertRuntime::process`：
//! 磁带 `saturation.process(left, right, upsampled, scratch)`，延迟 `delay.process(params, left, right)`），
//! 输入是同一份干声（本判据只挂一件器件 ⇒ 链里没有别的级改信号）。因此“实时输出 == 直接跑器件的参照
//! 逐样本相同”就是离线/实时对齐的证据；唯一不在参照里的差别是**离线渲染计划对磁带 31 帧
//! 过采样延迟的补偿**（`tape_latency_frames`）：实时侧不补偿，是已登记差异
//! （见 T-FIX-2005298 的交付报告），不是静默遗漏。
//!
//! ## 覆盖范围（**明说**）
//!
//! 本文件覆盖：`insert.rs` 的磁带/延迟投影、`snapshot.rs` 的插入链字段、
//! `rt.rs` 的**构造期预分配** / **快照边界武装** / **逐样本调用** / **采样率守卫**。
//! 它**不**覆盖 `yeban-dsp` 内部器件算法的正确性（那是
//! `crates/yeban-dsp/src/tape.rs` 与 `delay.rs` 的单元判据的职责），也不覆盖
//! lane 组链（组链的磁带/延迟级与轨链同一器件、同一门控，判据见 `tests/lane_*` 的既有模式）。

mod support;

use support::{NoteSpec, note_project, render, render_with};
use yeban_dsp::delay::Delay;
use yeban_dsp::oversample::OS_TAPS;
use yeban_dsp::tape::TapeSaturation;
use yeban_engine::insert::{DelayParams, TapeParams};
use yeban_model::{DeviceDefinition, DeviceKind, EntityId, ParameterValue, YebanProjectV1};

/// 判据用的栅格：120 BPM / 48 kHz / 960 PPQ ⇒ 1 tick = 25 样本（见 `support` 模块文档）。
/// 音符在 tick 2880 结束 = 样本 72,000（1.5 s）。
const NOTES: [NoteSpec; 4] = [
    NoteSpec::at(0, 480, 60, 127),
    NoteSpec::at(480, 480, 64, 110),
    NoteSpec::at(960, 960, 67, 100),
    NoteSpec::at(1920, 960, 72, 90),
];

/// 渲染量子数：1,200 × 128 = 153,600 帧 = 3.2 s @48 kHz。
/// 覆盖音符（1.5 s）＋ 延迟回声（0.3 s × 反馈 0.4，约 2 s 内衰减到可忽略）。
const QUANTA: usize = 1_200;

/// 一张效果器设备（`InternalEffect`）。
fn effect(name: &str, params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

/// 把设备链接到夹具的那条 MIDI 轨上（**只改夹具**，不改模型层）。
fn mount(project: &mut YebanProjectV1, track: EntityId, devices: Vec<DeviceDefinition>) {
    let entry = project
        .tracks
        .get_mut(&track)
        .expect("夹具里必须有那条 MIDI 轨");
    entry.devices = devices;
}

/// 挂一台磁带饱和设备（驱动 0.5、湿 0.7）的夹具。
fn tape_project() -> (YebanProjectV1, EntityId) {
    let mut fixture = note_project(&NOTES);
    let track = fixture.track;
    mount(
        &mut fixture.project,
        track,
        vec![effect("Tape", &[("tape_drive", 0.5), ("tape_mix", 0.7)])],
    );
    (fixture.project, track)
}

/// 挂一台乒乓延迟设备（0.3 s、反馈 0.4、湿 0.6、乒乓开）的夹具。
fn delay_project() -> (YebanProjectV1, EntityId) {
    delay_project_with_ping_pong(true)
}

/// 挂一台延迟设备，乒乓开关由调用方定。
fn delay_project_with_ping_pong(ping_pong: bool) -> (YebanProjectV1, EntityId) {
    let mut fixture = note_project(&NOTES);
    let track = fixture.track;
    mount(
        &mut fixture.project,
        track,
        vec![effect(
            "Delay",
            &[
                ("delay_time_s", 0.3),
                ("delay_feedback", 0.4),
                ("delay_mix", 0.6),
                ("delay_ping_pong", f32::from(u8::from(ping_pong))),
            ],
        )],
    );
    (fixture.project, track)
}

/// 直接跑 DSP 磁带器件的参照：同一份干声、同一组投影参数、按 128 帧分块。
/// 返回左声道（与实时单声道输出同一口径：器件在 (干, 干) 上跑完取中值）。
fn tape_reference(dry: &[f32], params: TapeParams) -> Vec<f32> {
    let mut tape = TapeSaturation::new();
    tape.configure(48_000.0);
    tape.set_params(params);
    let mut out = vec![0.0f32; dry.len()];
    let mut upsampled = vec![0.0f32; 2 * 128];
    let mut scratch = vec![0.0f32; OS_TAPS - 1 + 2 * 128];
    let (dry_chunks, dry_rem) = dry.as_chunks::<128>();
    let (out_chunks, out_rem) = out.as_chunks_mut::<128>();
    assert!(
        dry_rem.is_empty() && out_rem.is_empty(),
        "干声长度必须是 128 的倍数（与渲染量子对齐）"
    );
    for (chunk, out_chunk) in dry_chunks.iter().zip(out_chunks.iter_mut()) {
        let mut left = chunk.to_vec();
        let mut right = chunk.to_vec();
        tape.process(&mut left, &mut right, &mut upsampled, &mut scratch);
        for (index, sample) in out_chunk.iter_mut().enumerate() {
            *sample = (left[index] + right[index]) * 0.5;
        }
    }
    out
}

/// 直接跑 DSP 延迟器件的参照（与 [`tape_reference`] 同一口径）。
fn delay_reference(dry: &[f32], params: DelayParams) -> Vec<f32> {
    let mut delay = Delay::new();
    delay.configure(48_000.0);
    let mut out = vec![0.0f32; dry.len()];
    let (dry_chunks, dry_rem) = dry.as_chunks::<128>();
    let (out_chunks, out_rem) = out.as_chunks_mut::<128>();
    assert!(
        dry_rem.is_empty() && out_rem.is_empty(),
        "干声长度必须是 128 的倍数（与渲染量子对齐）"
    );
    for (chunk, out_chunk) in dry_chunks.iter().zip(out_chunks.iter_mut()) {
        let mut left = chunk.to_vec();
        let mut right = chunk.to_vec();
        delay.process(params, &mut left, &mut right);
        for (index, sample) in out_chunk.iter_mut().enumerate() {
            *sample = (left[index] + right[index]) * 0.5;
        }
    }
    out
}

fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|sample| sample.to_bits()).collect()
}

/// T0：**未武装**的四种口径必须与“没有设备链”逐字节相同。
///
/// 四种输入的唯一差别是设备链：
///
/// 1. `params` 为空的效果器；
/// 2. 参数名一个都不认识的效果器（`tape_saturation` / `delay_echo` / `reverb_mix`
///    都不是已识别拼写；注意 `delay_wet` 是 `delay_mix` 的真别名，⛔ 不能出现在这里）；
/// 3. `bypassed = true` 但磁带/延迟参数**命中**；
/// 4. `InternalInstrument` 设备带磁带/延迟参数（乐器不是插入器件）。
#[test]
fn projects_without_recognised_tape_or_delay_params_are_bit_identical() {
    let fixture = note_project(&NOTES);
    let track = fixture.track;

    let bare = render(&fixture.project, QUANTA);

    let mut unknown_project = fixture.project.clone();
    mount(&mut unknown_project, track, vec![effect("Unknown", &[])]);

    let mut unrelated_project = fixture.project.clone();
    mount(
        &mut unrelated_project,
        track,
        vec![effect(
            "Unrelated",
            &[
                ("tape_saturation", 0.5),
                ("delay_echo", 0.3),
                ("reverb_mix", 0.3),
            ],
        )],
    );

    let mut bypassed_project = fixture.project.clone();
    let mut bypassed_device = effect(
        "TapeDelay",
        &[
            ("tape_drive", 0.5),
            ("tape_mix", 0.7),
            ("delay_time_s", 0.3),
            ("delay_mix", 0.6),
        ],
    );
    bypassed_device.bypassed = true;
    mount(&mut bypassed_project, track, vec![bypassed_device]);

    let mut instrument_project = fixture.project.clone();
    let mut instrument = effect(
        "Hollow",
        &[("tape_drive", 0.5), ("tape_mix", 0.7), ("delay_mix", 0.6)],
    );
    instrument.kind = DeviceKind::InternalInstrument;
    mount(&mut instrument_project, track, vec![instrument]);

    assert!(bare.frames() > 0, "夹具必须真的渲染出帧");
    assert!(bare.peak() > 0.0, "夹具必须真的出声（否则逐位相同是空转）");
    assert_eq!(
        bare.left_bits(),
        bits(&bare.right),
        "居中声相的夹具左右声道必须逐位相同（否则 T3 的中值口径不成立）"
    );
    for (label, project) in [
        ("参数为空的效果器", &unknown_project),
        (
            "参数不认识的效果器（含 tape_saturation / delay_echo）",
            &unrelated_project,
        ),
        ("bypassed 的磁带/延迟", &bypassed_project),
        ("内置乐器设备带磁带/延迟参数", &instrument_project),
    ] {
        let other = render(project, QUANTA);
        assert_eq!(
            bare.left_bits(),
            other.left_bits(),
            "{label}: 输出必须与没有设备链时逐位相同（指纹 {:#018x} vs {:#018x}）",
            bare.fingerprint(),
            other.fingerprint()
        );
        assert_eq!(bare.fingerprint(), other.fingerprint(), "{label}: 指纹相同");
    }
}

/// T1：命中的磁带设备**真的武装进了实时侧**（三层证据，缺一不可）。
///
/// 1. **快照层**：`EngineSnapshot::insert_params(轨)` 给出投影参数（模型 → 快照）；
/// 2. **实时层**：`EngineRuntime::armed_tape(轨)` 逐字段逐位等于第 1 层
///    （快照 → 逐样本路径的武装表）；
/// 3. **行为层**：`EngineStats::insert_tape_frames` 等于渲染帧数，且输出与未武装逐位不同。
#[test]
fn recognised_tape_is_armed_into_the_realtime_path() {
    let (project, track) = tape_project();

    let snapshot =
        yeban_engine::snapshot::EngineSnapshot::from_project(&project, 1).expect("夹具快照");
    let projected = snapshot
        .insert_params(&track)
        .and_then(|p| p.saturation().first().copied())
        .expect("命中的效果器设备必须投影出磁带参数");

    let mut captured: Option<TapeParams> = None;
    let mut slots = usize::MAX;
    let mut armed_sample_rate = 0u32;
    let rendered = render_with(&project, QUANTA, 1, |quantum, rig| {
        if quantum == 1 {
            captured = rig.runtime.armed_tape(&track);
            slots = rig.runtime.armed_tape_slot_count();
            armed_sample_rate = rig.runtime.armed_tape_sample_rate();
        }
    });

    let armed = captured.expect("命中的磁带必须被武装进实时侧");
    for (name, actual, expected) in [
        ("drive", armed.drive, projected.drive),
        ("mix", armed.mix, projected.mix),
        ("trim_db", armed.trim_db, projected.trim_db),
        ("hf_hz", armed.hf_hz, projected.hf_hz),
        ("asym", armed.asym, projected.asym),
        ("wow_rate_hz", armed.wow_rate_hz, projected.wow_rate_hz),
        ("wow_depth_ms", armed.wow_depth_ms, projected.wow_depth_ms),
        (
            "flutter_rate_hz",
            armed.flutter_rate_hz,
            projected.flutter_rate_hz,
        ),
        (
            "flutter_depth_ms",
            armed.flutter_depth_ms,
            projected.flutter_depth_ms,
        ),
        ("seed", armed.seed, projected.seed),
    ] {
        assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "武装表的 {name} 必须逐位等于快照投影: 武装={actual} 投影={expected}"
        );
    }
    assert_eq!(slots, 1, "夹具只有一台磁带 ⇒ 只应占一个槽位");
    assert_eq!(
        armed_sample_rate, 48_000,
        "磁带池必须按初始快照的采样率武装"
    );
    // 投影的值确实不是默认值（否则“接线了”与“没接线”读数相同）。
    assert_ne!(armed.drive.to_bits(), TapeParams::default().drive.to_bits());
    assert_ne!(armed.mix.to_bits(), TapeParams::default().mix.to_bits());

    let stats = rendered.stats;
    println!(
        "[engine-tape-delay/T1] 武装: 槽位={slots} 采样率={armed_sample_rate} 磁带处理帧数={} \
         渲染帧数={} 峰值={:.6}",
        stats.insert_tape_frames,
        rendered.frames(),
        rendered.peak()
    );
    // 行为层：磁带处理帧数 = 渲染帧数（逐样本路径真的调用了器件）。
    assert_eq!(
        stats.insert_tape_frames,
        rendered.frames() as u64,
        "磁带处理帧数必须等于渲染帧数（差 ⇒ 逐样本路径漏掉了磁带级）"
    );
    assert_eq!(
        stats.insert_tape_capacity_drops, 0,
        "槽位没有满 ⇒ 不许出现容量丢弃"
    );
    // 非直通：输出与未武装逐位不同。
    let fixture = note_project(&NOTES);
    let bare = render(&fixture.project, QUANTA);
    assert_ne!(
        bare.fingerprint(),
        rendered.fingerprint(),
        "武装磁带的渲染必须与未武装逐位不同（否则器件没有真的改信号）"
    );
    assert_ne!(
        bare.left_bits(),
        rendered.left_bits(),
        "武装磁带的左声道必须与未武装逐位不同"
    );
}

/// T2：命中的延迟设备**真的武装进了实时侧**（与 T1 同三层证据）。
#[test]
fn recognised_delay_is_armed_into_the_realtime_path() {
    let (project, track) = delay_project();

    let snapshot =
        yeban_engine::snapshot::EngineSnapshot::from_project(&project, 1).expect("夹具快照");
    let projected = snapshot
        .insert_params(&track)
        .and_then(|p| p.delay().first().copied())
        .expect("命中的效果器设备必须投影出延迟参数");

    let mut captured: Option<DelayParams> = None;
    let mut slots = usize::MAX;
    let mut armed_sample_rate = 0u32;
    let rendered = render_with(&project, QUANTA, 1, |quantum, rig| {
        if quantum == 1 {
            captured = rig.runtime.armed_delay(&track);
            slots = rig.runtime.armed_delay_slot_count();
            armed_sample_rate = rig.runtime.armed_delay_sample_rate();
        }
    });

    let armed = captured.expect("命中的延迟必须被武装进实时侧");
    for (name, actual, expected) in [
        ("time_s", armed.time_s, projected.time_s),
        ("feedback", armed.feedback, projected.feedback),
        ("mix", armed.mix, projected.mix),
        ("damp", armed.damp, projected.damp),
    ] {
        assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "武装表的 {name} 必须逐位等于快照投影: 武装={actual} 投影={expected}"
        );
    }
    assert_eq!(
        armed.ping_pong, projected.ping_pong,
        "武装表的 ping_pong 必须等于快照投影"
    );
    assert_eq!(slots, 1, "夹具只有一台延迟 ⇒ 只应占一个槽位");
    assert_eq!(
        armed_sample_rate, 48_000,
        "延迟池必须按初始快照的采样率武装"
    );
    assert_ne!(armed.mix.to_bits(), DelayParams::default().mix.to_bits());
    assert!(armed.ping_pong, "夹具的乒乓开关必须是开");

    let stats = rendered.stats;
    println!(
        "[engine-tape-delay/T2] 武装: 槽位={slots} 采样率={armed_sample_rate} 延迟处理帧数={} \
         渲染帧数={} 峰值={:.6}",
        stats.insert_delay_frames,
        rendered.frames(),
        rendered.peak()
    );
    assert_eq!(
        stats.insert_delay_frames,
        rendered.frames() as u64,
        "延迟处理帧数必须等于渲染帧数（差 ⇒ 逐样本路径漏掉了延迟级）"
    );
    assert_eq!(
        stats.insert_delay_rate_rejects, 0,
        "采样率没有变 ⇒ 不许出现拒绝"
    );
    assert_eq!(
        stats.insert_delay_capacity_drops, 0,
        "槽位没有满 ⇒ 不许出现容量丢弃"
    );
    // 非直通：输出与未武装逐位不同。
    let fixture = note_project(&NOTES);
    let bare = render(&fixture.project, QUANTA);
    assert_ne!(
        bare.fingerprint(),
        rendered.fingerprint(),
        "武装延迟的渲染必须与未武装逐位不同（否则器件没有真的改信号）"
    );
}

/// T3：**离线/实时值对齐**——实时输出与直接跑 DSP 器件的参照逐样本相同。
///
/// 三档：磁带（驱动 0.5 / 湿 0.7）、延迟乒乓开、延迟乒乓关。
/// 参照的口径见文件头 T3 一节：同一台器件、同一份干声、按 128 帧分块。
#[test]
fn realtime_output_matches_the_dsp_device_run_on_the_dry_signal() {
    let fixture = note_project(&NOTES);
    let bare = render(&fixture.project, QUANTA);
    assert!(bare.peak() > 0.0, "干声必须真的出声（否则对齐是空转）");

    // --- 磁带档 ---
    let (tape, track) = tape_project();
    let projected_tape = yeban_engine::snapshot::EngineSnapshot::from_project(&tape, 1)
        .expect("夹具快照")
        .insert_params(&track)
        .and_then(|p| p.saturation().first().copied())
        .expect("磁带投影");
    let taped = render(&tape, QUANTA);
    let tape_ref = tape_reference(&bare.left, projected_tape);
    assert_eq!(
        taped.left_bits(),
        bits(&tape_ref),
        "磁带实时输出必须与直接跑器件的参照逐样本相同"
    );
    println!(
        "[engine-tape-delay/T3-tape] 对齐: 帧数={} 指纹={:#018x}",
        taped.frames(),
        taped.fingerprint()
    );

    // --- 延迟档：乒乓开 ---
    let (delay, track) = delay_project();
    let projected_delay = yeban_engine::snapshot::EngineSnapshot::from_project(&delay, 1)
        .expect("夹具快照")
        .insert_params(&track)
        .and_then(|p| p.delay().first().copied())
        .expect("延迟投影");
    let delayed = render(&delay, QUANTA);
    let delay_ref = delay_reference(&bare.left, projected_delay);
    assert_eq!(
        delayed.left_bits(),
        bits(&delay_ref),
        "延迟（乒乓开）实时输出必须与直接跑器件的参照逐样本相同"
    );
    println!(
        "[engine-tape-delay/T3-delay-pingpong] 对齐: 帧数={} 指纹={:#018x}",
        delayed.frames(),
        delayed.fingerprint()
    );

    // --- 延迟档：乒乓关 ---
    let (delay_plain, track) = delay_project_with_ping_pong(false);
    let projected_plain = yeban_engine::snapshot::EngineSnapshot::from_project(&delay_plain, 1)
        .expect("夹具快照")
        .insert_params(&track)
        .and_then(|p| p.delay().first().copied())
        .expect("延迟投影");
    let delayed_plain = render(&delay_plain, QUANTA);
    let plain_ref = delay_reference(&bare.left, projected_plain);
    assert_eq!(
        delayed_plain.left_bits(),
        bits(&plain_ref),
        "延迟（乒乓关）实时输出必须与直接跑器件的参照逐样本相同"
    );
    println!(
        "[engine-tape-delay/T3-delay-plain] 对齐: 帧数={} 指纹={:#018x}",
        delayed_plain.frames(),
        delayed_plain.fingerprint()
    );
}

/// T4：恒等参数是**逐位直通**（调用点门控的证据）。
///
/// 延迟 `mix = 0`、磁带 `drive = 0`、磁带 `mix = 0` 三档都必须与未武装逐位相同。
/// 器件的 `process` 本身不检查这两道门：延迟在 `mix = 0` 时输出虽直通、延迟线状态
/// 仍推进；磁带在零驱动时照样跑过采样往返 ⇒ 门控必须在调用点，不在器件里。
#[test]
fn identity_params_are_bit_identical_to_unarmed() {
    let fixture = note_project(&NOTES);
    let track = fixture.track;
    let bare = render(&fixture.project, QUANTA);

    let mut delay_zero_mix = fixture.project.clone();
    mount(
        &mut delay_zero_mix,
        track,
        vec![effect(
            "Delay",
            &[
                ("delay_time_s", 0.3),
                ("delay_feedback", 0.4),
                ("delay_mix", 0.0),
            ],
        )],
    );
    let mut tape_zero_drive = fixture.project.clone();
    mount(
        &mut tape_zero_drive,
        track,
        vec![effect("Tape", &[("tape_drive", 0.0), ("tape_mix", 0.7)])],
    );
    let mut tape_zero_mix = fixture.project.clone();
    mount(
        &mut tape_zero_mix,
        track,
        vec![effect("Tape", &[("tape_drive", 0.5), ("tape_mix", 0.0)])],
    );

    for (label, project) in [
        ("延迟 mix = 0", &delay_zero_mix),
        ("磁带 drive = 0", &tape_zero_drive),
        ("磁带 mix = 0", &tape_zero_mix),
    ] {
        let rendered = render(project, QUANTA);
        assert_eq!(
            bare.left_bits(),
            rendered.left_bits(),
            "{label}: 输出必须与没有设备链时逐位相同"
        );
        assert_eq!(
            rendered.stats.insert_delay_frames, 0,
            "{label}: 恒等参数不许推进延迟处理帧数"
        );
        assert_eq!(
            rendered.stats.insert_tape_frames, 0,
            "{label}: 恒等参数不许推进磁带处理帧数"
        );
    }
}

/// T5-delay：**换采样率的快照不武装延迟**（延迟线不在音频线程重建）。
///
/// 与 `reverb_insert.rs` 的 R9 同一观测方式：先用 48 kHz 的快照渲染（延迟武装），
/// 再发布一份 **44.1 kHz** 的快照：拒绝计数 +1，槽位归零，那一量子不推进处理帧数；
/// 换回 48 kHz ⇒ 重新武装（守卫是“拒绝这一份”，不是“永久停用”）。
#[test]
fn a_sample_rate_change_does_not_rebuild_the_delay_lines() {
    let (project, _track) = delay_project();

    let mut rejects = 0u64;
    let mut slots_after_shift = usize::MAX;
    let mut frames_after_shift = 0u64;
    let mut slots_after_restore = usize::MAX;
    let mut shift_quantum = usize::MAX;
    let mut scratch = [0.0f32; 128 * 2];

    let rendered = render_with(&project, 24, 1, |quantum, rig| {
        if quantum == 12 {
            // 发布一份换采样率的快照（44.1 kHz）：延迟线不为它重建。
            let mut shifted = project.clone();
            shifted.audio_config.sample_rate = yeban_model::SampleRate::Hz44100;
            rig.publish_equivalent(&shifted, 2);
        }
        if quantum == 16 {
            let before = rig.runtime.stats().insert_delay_frames;
            // 再推一个量子：这一份快照里延迟必须**整段不武装**。
            rig.runtime.process_quantum(&mut scratch, 2);
            let after = rig.runtime.stats();
            frames_after_shift = after.insert_delay_frames.saturating_sub(before);
            slots_after_shift = rig.runtime.armed_delay_slot_count();
            rejects = after.insert_delay_rate_rejects;
            shift_quantum = quantum;
            // 换回 48 kHz：必须重新武装。
            rig.publish_equivalent(&project, 3);
            rig.runtime.process_quantum(&mut scratch, 2);
            slots_after_restore = rig.runtime.armed_delay_slot_count();
        }
    });

    println!(
        "[engine-tape-delay/T5-delay] 换采样率: 第 {shift_quantum} 个量子后 拒绝累计={rejects} \
         武装槽位={slots_after_shift} 该量子新增处理帧数={frames_after_shift}；\
         换回 48 kHz 后槽位={slots_after_restore}；总渲染帧={}",
        rendered.frames()
    );
    assert_eq!(rejects, 1, "换采样率必须恰好累加 1 次拒绝");
    assert_eq!(slots_after_shift, 0, "换采样率之后延迟必须整段不武装");
    assert_eq!(frames_after_shift, 0, "不武装的量子不许推进“延迟处理帧数”");
    assert_eq!(slots_after_restore, 1, "换回 48 kHz 后必须重新武装");
    assert!(rendered.peak() > 0.0, "夹具必须真的出声");
}

/// T5-tape：**换采样率的快照重配磁带、不断武装**（`configure` 不分配）。
///
/// 与 T5-delay 同一观测方式，但结论相反：磁带槽位不归零、那一量子照常推进
/// 128 帧处理帧数、武装采样率跟着快照走（44.1 kHz → 换回后 48 kHz）。
#[test]
fn a_sample_rate_change_reconfigures_the_tape_instead_of_unarming_it() {
    let (project, track) = tape_project();

    let mut slots_after_shift = usize::MAX;
    let mut frames_after_shift = 0u64;
    let mut rate_after_shift = 0u32;
    let mut slots_after_restore = usize::MAX;
    let mut rate_after_restore = 0u32;
    let mut shift_quantum = usize::MAX;
    let mut scratch = [0.0f32; 128 * 2];

    let rendered = render_with(&project, 24, 1, |quantum, rig| {
        if quantum == 12 {
            let mut shifted = project.clone();
            shifted.audio_config.sample_rate = yeban_model::SampleRate::Hz44100;
            rig.publish_equivalent(&shifted, 2);
        }
        if quantum == 16 {
            let before = rig.runtime.stats().insert_tape_frames;
            rig.runtime.process_quantum(&mut scratch, 2);
            let after = rig.runtime.stats();
            frames_after_shift = after.insert_tape_frames.saturating_sub(before);
            slots_after_shift = rig.runtime.armed_tape_slot_count();
            rate_after_shift = rig.runtime.armed_tape_sample_rate();
            shift_quantum = quantum;
            assert!(
                rig.runtime.armed_tape(&track).is_some(),
                "换采样率之后磁带必须仍武装（重配不断武装）"
            );
            rig.publish_equivalent(&project, 3);
            rig.runtime.process_quantum(&mut scratch, 2);
            slots_after_restore = rig.runtime.armed_tape_slot_count();
            rate_after_restore = rig.runtime.armed_tape_sample_rate();
        }
    });

    println!(
        "[engine-tape-delay/T5-tape] 换采样率: 第 {shift_quantum} 个量子后 \
         武装槽位={slots_after_shift} 武装采样率={rate_after_shift} 该量子新增处理帧数={frames_after_shift}；\
         换回 48 kHz 后槽位={slots_after_restore} 采样率={rate_after_restore}；总渲染帧={}",
        rendered.frames()
    );
    assert_eq!(slots_after_shift, 1, "换采样率之后磁带必须仍武装");
    assert_eq!(rate_after_shift, 44_100, "磁带武装采样率必须跟着快照走");
    assert_eq!(
        frames_after_shift, 128,
        "武装的量子必须恰好推进一量子（128 帧）处理帧数"
    );
    assert_eq!(slots_after_restore, 1, "换回 48 kHz 后必须仍武装");
    assert_eq!(rate_after_restore, 48_000, "换回后武装采样率回到 48 kHz");
    assert!(rendered.peak() > 0.0, "夹具必须真的出声");
}
