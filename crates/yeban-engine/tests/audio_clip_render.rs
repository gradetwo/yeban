//! 任务单 `#135` 的**实时**判据：音频片段（`ClipContent::Audio`）随走带真的发声。
//!
//! # 为什么需要这个文件
//!
//! `#134` 只接通了**离线**渲染（`yeban-app::render_core` → `audio_clip::AudioClipSource`）；
//! `EngineSnapshot::from_project` 的登记（`snapshot.rs` 的 `project_schedules` 第 5 条）
//! 当时写着"音频片段不产生声音"。本单把摆放投影进快照、把 PCM 由控制侧注入、在
//! `rt::render_branch` 的**逐轨单声道暂存**上累加 ⇒ 实时走带也发声。
//!
//! # 判据与文件头的对应（逐条可查）
//!
//! | 判据 | 内容 |
//! | :--- | :--- |
//! | [`realtime_transport_plays_an_audio_clip`] | 走带里跑 200 个量子 ⇒ 非零样本 ＋ 峰值（**正腿**） |
//! | [`an_audio_clip_without_pcm_and_a_removed_clip_are_both_silent`] | **反向腿**：有摆放但没注入 PCM ⇒ 逐位静音；移除摆放 ⇒ 与它**指纹相同** |
//! | [`the_play_cursor_is_derived_from_the_transport_position`] | 起点 tick ≠ 0：前 / 中 / 后三段读数 ⇒ 音频恰在**那一 tick**（＋母线限制器的 33 帧前瞻）起声、在摆放终点收声 |
//! | [`a_short_asset_leaves_a_silent_tail`] | 素材比摆放短 ⇒ 硬切（留静音尾巴，⛔ 不越界读） |
//! | [`stereo_assets_keep_their_channels_and_mono_duplicates_them`] | 立体声左/右分路（L-only 右声道逐位 0、反相相关 −1）；单声道同值写左右 |
//! | [`the_clip_gain_is_projected_into_the_sample_path`] | `gain_db = -6` ⇒ 峰值恰为 0 dB 臂的 `db_to_gain(-6)` 倍 |
//! | [`pcm_injection_rejects_unsupported_shapes`] | 采样率不符 / 声道数 ≠ 1,2 / 半帧 ⇒ **拒绝**（⛔ 不静默） |
//!
//! # 口径（与离线路径的**唯一**差别，如实登记）
//!
//! 实时的逐轨暂存是**左右对、声相之前**（T-FIX-574），因此：① 立体声素材保留原始
//! 左右声道，单声道素材同值写左右；② 声相由**逐轨混音的后续一级**施加（与 MIDI 同径），
//! 因此同一个 −6 dB 片段在两条路上可能差 1 ULP（两条路各算一次 `db_to_gain`）——
//! 本单⛔ 不声称与离线**逐位**相同，只声称**同一个增益公式**与**同一个 tick → 帧换算**。
//! ③ ⚠ `pan == 0` 时离线是 `(gain, gain)`、实时是引擎既有的等功率居中
//! `(1/√2, 1/√2)`（差 −3.01 dB）⇒ A1 的期望峰值就带着这个 `FRAC_1_SQRT_2`；
//! 那是引擎**既有**的逐轨声相口径（MIDI 同径），⛔ 不是本单引入。
//!
//! # 实时约束
//!
//! 本文件测的是**数值与游标**；**零分配/零锁/零 I/O** 由 `tests/rt_zero_alloc.rs` 的
//! 音频片段场景（四元组读数）钉住。

mod support;

use std::sync::Arc;

use yeban_engine::audio_clip::{AudioClipError, AudioClipSchedule, AudioClipSpan, AudioPcm};
use yeban_engine::snapshot::EngineSnapshot;
use yeban_engine::synth::{samples_per_tick, tick_to_sample};
use yeban_model::YebanProjectV1;

use support::{
    Render, audio_clip_asset, audio_clip_project, audio_clip_project_at, render_snapshot,
};

/// 夹具采样率（`support` 的工程用模型默认 `audio_config`；本文件**现读**它，⛔ 不硬编码）。
fn fixture_rate(project: &YebanProjectV1) -> u32 {
    project.audio_config.sample_rate.hz()
}

/// 夹具的一 tick 帧数（120 BPM / 48 kHz / 960 PPQ ⇒ 25 帧）。
fn frames_per_tick(project: &YebanProjectV1) -> f64 {
    samples_per_tick(project.bpm, fixture_rate(project))
}

/// 一段**交织单声道**常量 PCM（`frames` 帧、每帧 `value`）。
fn mono_pcm(value: f32, frames: usize, sample_rate: u32) -> AudioPcm {
    let samples: Arc<[f32]> = Arc::from(vec![value; frames].into_boxed_slice());
    AudioPcm::new(samples, 1, sample_rate).expect("单声道常量 PCM 必须合法")
}

/// 从工程构造快照并注入一轨音频 PCM（**构造期**，允许分配）。
fn snapshot_with_pcm(project: &YebanProjectV1, pcm: AudioPcm) -> EngineSnapshot {
    EngineSnapshot::from_project(project, 1)
        .expect("夹具工程必须能编译成快照")
        .with_audio_asset(&audio_clip_asset(), pcm)
        .expect("注入的 PCM 必须被接受")
}

/// 左声道里**第一个非零**样本的下标（没有则 `None`）。
fn first_nonzero(render: &Render) -> Option<usize> {
    render.left.iter().position(|sample| *sample != 0.0)
}

/// 左声道 `[from, to)` 是否**全部**为零。
fn silent_in(render: &Render, from: usize, to: usize) -> bool {
    render.left[from..to].iter().all(|sample| *sample == 0.0)
}

/// A1（**正腿**）：实时走带跑 200 个量子 ⇒ 该轨输出非静音（非零样本 ＋ 峰值）。
///
/// 200 量子 = 25 600 帧 < 摆放的 960 tick = 24 000 帧？不：25 600 > 24 000 ⇒ 窗口**跨过**
/// 摆放终点，因此下面把"非零"的统计限制在摆放区间内（前 24 000 帧）。
#[test]
fn realtime_transport_plays_an_audio_clip() {
    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);
    let snapshot = snapshot_with_pcm(&fixture.project, mono_pcm(0.5, rate as usize, rate));

    // 快照面的**事实**（不是从输出反推）：一条摆放、注入前 0 条有 PCM、注入后 1 条。
    assert_eq!(snapshot.audio_spans(), 1, "工程里有一个音频摆放");
    assert_eq!(snapshot.audio_pcm_spans(), 1, "注入之后那一条必须有 PCM");
    let schedule = snapshot
        .audio_clip_schedule(&fixture.track)
        .expect("音频轨必须在表里");
    assert_eq!(schedule.len(), 1);
    assert_eq!(schedule.spans()[0].start(), 0, "tick 0 ⇒ 帧 0");
    assert!(
        (schedule.spans()[0].gain() - 1.0).abs() < 1e-6,
        "0 dB 片段 × 0 dB 轨 ⇒ 单位增益（现读 {}）",
        schedule.spans()[0].gain()
    );

    // 200 量子 = 25 600 帧；摆放 24 000 帧 ⇒ 只看摆放区间内的样本。
    let rendered = render_snapshot(snapshot, 200);
    let inside = 24_000;
    let nonzero = rendered.left[..inside]
        .iter()
        .filter(|sample| **sample != 0.0)
        .count();
    let peak = rendered.left[..inside]
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    println!(
        "[#135/A1] 200 量子（25 600 帧）：摆放区间内非零样本={nonzero} 峰值={peak:.9} \
         左声道总非零={}",
        rendered.left.iter().filter(|s| **s != 0.0).count()
    );
    assert!(nonzero > 0, "实时走带里音频摆放必须真的发声");
    // 声相居中（`#300`）：`pan == 0` ⇒ 恒等 `(1, 1)`（⛔ 不再是等功率 −3 dB）
    // ⇒ 每声道 = 素材值 × 1.0。修前这里期望 `0.5 × 1/√2 = 0.35355338`（实测现为 0.5）。
    let expected = 0.5;
    assert!(
        (peak - expected).abs() < 1e-6,
        "峰值必须等于 素材值 × 居中声相增益（期望 {expected}, 实测 {peak}）"
    );
    // 反向腿的**同一条判据**：右声道也必须出声（母线与声相同一条路径）。
    assert!(
        rendered.right[..inside].iter().any(|sample| *sample != 0.0),
        "右声道同样必须出声"
    );
}

/// 片段采样偏移（手动相位对齐）：实时音频排程的 span 边界整体移 `offset_samples`，
/// 负值结果夹到 0（与离线 `audio_clip.rs` 同一套语义）；走带起声位置跟着移。
///
/// 夹具：摆放 960 tick @120BPM/48k = 24 000 帧。+240 ⇒ span `[24240, 48240)`、
/// 走带在 24240 帧起声；起点 0 配 −240 ⇒ 起点夹到 0、终点 23 760（边界移位，
/// 时值缩短被夹掉的那 240 帧——与 MIDI 音符"夹起点、保时值"不同，见 DESIGN §4）。
#[test]
fn clip_offset_shifts_the_realtime_audio_span() {
    // +240：span 与起声位置同移 240 帧。
    let mut fixture = audio_clip_project_at(960, 960, 0.0);
    for track in fixture.project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            placement.offset_samples = Some(240);
        }
    }
    let rate = fixture_rate(&fixture.project);
    let snapshot = snapshot_with_pcm(&fixture.project, mono_pcm(0.5, rate as usize, rate));
    let schedule = snapshot
        .audio_clip_schedule(&fixture.track)
        .expect("音频轨必须在表里");
    assert_eq!(schedule.len(), 1);
    assert_eq!(
        schedule.spans()[0].start(),
        24_240,
        "+240 采样 ⇒ span 起点移 240 帧"
    );
    assert_eq!(
        schedule.spans()[0].end(),
        48_240,
        "+240 采样 ⇒ span 终点同移 240 帧"
    );
    let rendered = render_snapshot(snapshot, 200);
    assert_eq!(
        first_nonzero(&rendered),
        Some(24_240),
        "走带必须在移位后的起点起声（偏移被忽略会在 24000 帧起声）"
    );
    assert!(
        silent_in(&rendered, 0, 24_240),
        "移位后的起点之前必须全静音"
    );

    // 夹取：起点 0 配 −240 ⇒ 起点夹到 0、终点 24000 − 240 = 23760。
    let mut clamped = audio_clip_project_at(0, 960, 0.0);
    for track in clamped.project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            placement.offset_samples = Some(-240);
        }
    }
    let snapshot = snapshot_with_pcm(&clamped.project, mono_pcm(0.5, rate as usize, rate));
    let schedule = snapshot
        .audio_clip_schedule(&clamped.track)
        .expect("音频轨必须在表里");
    assert_eq!(schedule.spans()[0].start(), 0, "起点 0 再前移 ⇒ 夹到 0");
    assert_eq!(
        schedule.spans()[0].end(),
        23_760,
        "终点 = 24000 − 240（边界移位：被夹掉的 240 帧不补回）"
    );
}

/// A2（**反向腿**）：有摆放但**没注入 PCM** ⇒ 逐位静音；把摆放**移除** ⇒ 与它**指纹相同**。
///
/// 这是"接线前逐位不变"的运行期证据：新增的逐轨混合代码在 `pcm == None` 与
/// "没有这张表"两种情形下都必须**一个样本都不碰**。
#[test]
fn an_audio_clip_without_pcm_and_a_removed_clip_are_both_silent() {
    let mut fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);

    // (a) 有摆放、没有注入 PCM（`from_project` 的默认口径）
    let no_pcm_snapshot =
        EngineSnapshot::from_project(&fixture.project, 1).expect("夹具工程必须能编译成快照");
    assert_eq!(no_pcm_snapshot.audio_spans(), 1, "摆放**在**表里");
    assert_eq!(
        no_pcm_snapshot.audio_pcm_spans(),
        0,
        "没有注入 ⇒ 0 条有 PCM（⛔ 不把它读成静音的摆放）"
    );
    let no_pcm = render_snapshot(no_pcm_snapshot, 64);

    // (b) 把摆放从轨道上**移除**（clip_pool 保持不动：只去掉摆放）
    let track = fixture.track;
    fixture
        .project
        .tracks
        .get_mut(&track)
        .expect("夹具里必须有那条音频轨")
        .clips
        .clear();
    let removed_snapshot =
        EngineSnapshot::from_project(&fixture.project, 1).expect("夹具工程必须能编译成快照");
    assert_eq!(removed_snapshot.audio_spans(), 0, "移除后表里一条都没有");
    let removed = render_snapshot(removed_snapshot, 64);

    println!(
        "[#135/A2] 无 PCM：非零={} 峰值={} 指纹=0x{:016x}；移除摆放：非零={} 指纹=0x{:016x} \
         （PCM 帧数 {rate} 无关，仅记录采样率 {rate}）",
        no_pcm.nonzero(),
        no_pcm.peak(),
        no_pcm.fingerprint(),
        removed.nonzero(),
        removed.fingerprint()
    );
    assert_eq!(no_pcm.nonzero(), 0, "有摆放但没注入 PCM ⇒ 必须逐位静音");
    assert_eq!(removed.nonzero(), 0, "移除摆放 ⇒ 必须逐位静音");
    assert_eq!(
        no_pcm.fingerprint(),
        removed.fingerprint(),
        "两条反向腿必须**逐位**相同（新增路径一个样本都不许碰）"
    );
}

/// A3（**游标**）：起点 tick ≠ 0 ⇒ 音频从**那一 tick** 开始（给前 / 中 / 后三段读数）。
///
/// 夹具：起点 `480 tick`（= 12 000 帧）、时值 `960 tick`（= 24 000 帧）⇒ 终点 36 000 帧。
/// 走带从 tick 0 自由跑 400 个量子（51 200 帧）⇒ 三段：
///
/// * **前** `[0, 12 000)`：全零（tick 480 之前不放）；
/// * **中** `[12 000, 36 000)`：全非零（`#302` 起默认档限制器关 ⇒ 无 33 帧延迟）；
/// * **后** `[36 000, 51 200)`：全零（摆放终点硬切）。
///
/// ⚠ **素材用斜坡而不是常量**：常量 PCM 下"每个量子都从素材帧 0 重读"与"按绝对帧
/// 读"给出**同一个**值 ⇒ 游标错误会被常量掩盖。斜坡（`帧号 × 1e-6`）让输出值成为
/// **位置本身**的读数：下面三个精确值断言就是"素材帧 = 绝对帧 − span.start"的机械见证。
///
/// ⚠ **为什么没有游标状态也能对**：播放位置由走带的**绝对帧**导出 ⇒ 本判据就是那条
/// 导出的端到端读数（`EngineRuntime` 尺寸 ⛔ 不许为它增长，见 `tests/rt_new_boxed.rs`）。
#[test]
fn the_play_cursor_is_derived_from_the_transport_position() {
    const START_TICK: u64 = 480;
    const DURATION_TICKS: u64 = 960;
    const QUANTA: usize = 400;
    const RAMP_SCALE: f32 = 1e-6;
    let fixture = audio_clip_project_at(START_TICK, DURATION_TICKS, 0.0);
    let rate = fixture_rate(&fixture.project);
    let per_tick = frames_per_tick(&fixture.project);
    let start = usize::try_from(tick_to_sample(START_TICK, per_tick).expect("tick 换算"))
        .expect("帧号放得进 usize");
    let end =
        usize::try_from(tick_to_sample(START_TICK + DURATION_TICKS, per_tick).expect("tick 换算"))
            .expect("帧号放得进 usize");
    // ⭐ `#302`：默认档限制器关 ⇒ 全链路 **0 帧延迟**（旧的 33 是限制器前瞻环）。
    // 时序前移 33 帧是**修对**：监听与导出在样本层对齐。
    let latency = 0usize;

    // 斜坡：素材第 n 帧 = (n + 1) × 1e-6（＋1 让**第一帧**就非零 ⇒ "首个非零帧"
    // 与"起声帧"重合；峰值 96 001 × 1e-6 = 0.096，远低于限制器阈值）。
    let asset_frames = 2 * rate as usize;
    let ramp: Vec<f32> = (0..asset_frames)
        .map(|frame| ((frame as f32) + 1.0) * RAMP_SCALE)
        .collect();
    let samples: Arc<[f32]> = Arc::from(ramp.into_boxed_slice());
    let pcm = AudioPcm::new(samples, 1, rate).expect("单声道斜坡 PCM 必须合法");
    let snapshot = snapshot_with_pcm(&fixture.project, pcm);
    let rendered = render_snapshot(snapshot, QUANTA);
    let frames = rendered.frames();
    assert!(
        frames > end + latency,
        "窗口必须覆盖摆放终点之后的一段（帧数 {frames} vs 终点 {end}）"
    );

    let first = first_nonzero(&rendered);
    let before_ok = silent_in(&rendered, 0, start + latency);
    let middle_from = start + latency;
    let middle_to = end + latency;
    let middle_nonzero = rendered.left[middle_from..middle_to]
        .iter()
        .filter(|sample| **sample != 0.0)
        .count();
    let middle_len = middle_to - middle_from;
    let after_ok = silent_in(&rendered, middle_to, frames);

    // 精确值：输出第 `position` 帧（绝对）必须等于"素材第 (position − latency − start) 帧"
    // 乘居中声相增益。三点：起声第一帧 / 中段随机一帧 / 收声最后一帧。
    let positions = [middle_from, middle_from + 1_000, middle_to - 1];
    let mut value_report = Vec::new();
    let mut value_ok = true;
    for position in positions {
        let asset_frame = position - latency - start;
        // `#300`：中心声相是恒等 ⇒ 只乘 1.0（修前这里还乘 `1/√2`）。
        let expected = ((asset_frame as f32) + 1.0) * RAMP_SCALE;
        let actual = rendered.left[position];
        let error = (actual - expected).abs();
        value_report.push(format!(
            "帧 {position} ⇒ 素材帧 {asset_frame}: 实测 {actual:.9} 期望 {expected:.9} 误差 {error:e}"
        ));
        if error > 1e-7 {
            value_ok = false;
        }
    }

    println!(
        "[#135/A3] 起点 tick={START_TICK} ⇒ 帧 {start}；终点 {end}；限制器前瞻 {latency} 帧；\
         首个非零帧={first:?}（期望 {}）；前段 [0,{}) 全零={before_ok}；\
         中段 [{middle_from},{middle_to}) 非零 {middle_nonzero}/{middle_len}；\
         后段 [{middle_to},{frames}) 全零={after_ok}；精确值：{}",
        start + latency,
        start + latency,
        value_report.join("；")
    );
    assert_eq!(
        first,
        Some(start + latency),
        "音频必须恰好在摆放起点开始（#302 默认档无限制器延迟）"
    );
    assert!(before_ok, "起点之前必须逐位静音");
    assert_eq!(
        middle_nonzero, middle_len,
        "摆放区间内必须**每一个**样本都非零（斜坡从 +1 起，没有零帧）"
    );
    assert!(after_ok, "摆放终点之后必须逐位静音（硬切）");
    assert!(
        value_ok,
        "素材帧必须 = 绝对帧 − span.start（斜坡值就是位置本身；常量素材会掩盖这条）"
    );
}

/// A4：素材比摆放**短** ⇒ 硬切（余下是静音尾巴），⛔ 不越界读。
#[test]
fn a_short_asset_leaves_a_silent_tail() {
    const START_TICK: u64 = 480;
    const DURATION_TICKS: u64 = 960;
    let fixture = audio_clip_project_at(START_TICK, DURATION_TICKS, 0.0);
    let rate = fixture_rate(&fixture.project);
    let per_tick = frames_per_tick(&fixture.project);
    let start = usize::try_from(tick_to_sample(START_TICK, per_tick).expect("tick 换算"))
        .expect("帧号放得进 usize");
    let end =
        usize::try_from(tick_to_sample(START_TICK + DURATION_TICKS, per_tick).expect("tick 换算"))
            .expect("帧号放得进 usize");
    // ⭐ `#302`：默认档限制器关 ⇒ 全链路 **0 帧延迟**（旧的 33 是限制器前瞻环）。
    // 时序前移 33 帧是**修对**：监听与导出在样本层对齐。
    let latency = 0usize;
    // 素材只有 5 000 帧 ⇒ 摆放的 24 000 帧里后 19 000 帧必须是静音尾巴。
    let asset_frames = 5_000usize;
    let snapshot = snapshot_with_pcm(&fixture.project, mono_pcm(0.5, asset_frames, rate));
    let rendered = render_snapshot(snapshot, 400);

    let asset_end = start + latency + asset_frames;
    let tail_nonzero = rendered.left[asset_end..end + latency]
        .iter()
        .filter(|sample| **sample != 0.0)
        .count();
    let sounding = rendered.left[start + latency..asset_end]
        .iter()
        .filter(|sample| **sample != 0.0)
        .count();
    println!(
        "[#135/A4] 素材 {asset_frames} 帧 / 摆放 {} 帧：起声段非零={sounding}/{asset_frames}；\
         尾巴 [{asset_end},{}) 非零={tail_nonzero}",
        end - start,
        end + latency
    );
    assert_eq!(sounding, asset_frames, "素材区间内必须每一帧都出声");
    assert_eq!(tail_nonzero, 0, "素材用完之后必须是静音尾巴（⛔ 越界读）");
}

/// A5（T-FIX-574）：立体声保留原始左右；单声道同值写左右。
///
/// 旧实现把 `(L + R) / 2` 写进同一条单声道暂存，再复制给左右 ⇒ L-only 素材的
/// 右声道也会有值。本判据直接用产品渲染路径，因此旧实现会红在右声道断言上。
#[test]
fn stereo_assets_keep_their_channels_and_mono_duplicates_them() {
    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);

    // 单声道 0.5：左右必须逐位同值（既有双声道同值路径）。
    let mono = {
        let snapshot = snapshot_with_pcm(&fixture.project, mono_pcm(0.5, 6_000, rate));
        render_snapshot(snapshot, 48)
    };
    assert!(mono.peak() > 0.0, "单声道臂必须出声");
    println!(
        "[T-FIX-574/mono] 指纹=0x{:016x} 峰值={:.6}",
        mono.fingerprint(),
        mono.peak()
    );
    assert_eq!(
        mono.left_bits(),
        mono.right
            .iter()
            .map(|sample| sample.to_bits())
            .collect::<Vec<_>>(),
        "单声道素材必须同值写左右两条暂存"
    );

    // L-only：左 0.5、右 0 ⇒ 右声道必须逐位 0（折叠实现会在这里红）。
    let left_only = {
        let interleaved: Vec<f32> = (0..6_000).flat_map(|_| [0.5f32, 0.0f32]).collect();
        let samples: Arc<[f32]> = Arc::from(interleaved.into_boxed_slice());
        let pcm = AudioPcm::new(samples, 2, rate).expect("立体声 PCM 必须合法");
        render_snapshot(snapshot_with_pcm(&fixture.project, pcm), 48)
    };
    assert!(left_only.peak() > 0.0, "L-only 臂必须出声");
    assert!(
        left_only.right.iter().all(|sample| *sample == 0.0),
        "L-only 素材的右声道必须逐位为 0，实际首个非零 {:?}",
        left_only.right.iter().position(|sample| *sample != 0.0)
    );

    // R-only：右 0.5、左 0 ⇒ 左声道必须逐位 0。
    let right_only = {
        let interleaved: Vec<f32> = (0..6_000).flat_map(|_| [0.0f32, 0.5f32]).collect();
        let samples: Arc<[f32]> = Arc::from(interleaved.into_boxed_slice());
        let pcm = AudioPcm::new(samples, 2, rate).expect("立体声 PCM 必须合法");
        render_snapshot(snapshot_with_pcm(&fixture.project, pcm), 48)
    };
    assert!(
        right_only.left.iter().all(|sample| *sample == 0.0),
        "R-only 素材的左声道必须逐位为 0，实际首个非零 {:?}",
        right_only.left.iter().position(|sample| *sample != 0.0)
    );

    // 反相：L = +0.5、R = −0.5 ⇒ 逐声道相关系数必须是 −1。
    let inverse = {
        let interleaved: Vec<f32> = (0..6_000).flat_map(|_| [0.5f32, -0.5f32]).collect();
        let samples: Arc<[f32]> = Arc::from(interleaved.into_boxed_slice());
        let pcm = AudioPcm::new(samples, 2, rate).expect("立体声 PCM 必须合法");
        render_snapshot(snapshot_with_pcm(&fixture.project, pcm), 48)
    };
    let dot: f32 = inverse
        .left
        .iter()
        .zip(&inverse.right)
        .map(|(left, right)| left * right)
        .sum();
    let norm_left: f32 = inverse.left.iter().map(|sample| sample * sample).sum();
    let norm_right: f32 = inverse.right.iter().map(|sample| sample * sample).sum();
    let correlation = dot / (norm_left.sqrt() * norm_right.sqrt());
    assert!(
        (correlation + 1.0).abs() < 1e-5,
        "反相立体声的逐声道相关系数必须是 −1，实际 {correlation}"
    );
}

/// A6：`gain_db` 真的进样本路径：−6 dB 臂的峰值 = 0 dB 臂峰值 × `db_to_gain(-6)`。
#[test]
fn the_clip_gain_is_projected_into_the_sample_path() {
    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);
    let unity = {
        let snapshot = snapshot_with_pcm(&fixture.project, mono_pcm(0.5, 6_000, rate));
        render_snapshot(snapshot, 48)
    };
    let quiet_fixture = audio_clip_project_at(0, 960, -6.0);
    let quiet = {
        let snapshot = snapshot_with_pcm(&quiet_fixture.project, mono_pcm(0.5, 6_000, rate));
        render_snapshot(snapshot, 48)
    };
    let expected_ratio = yeban_dsp::math::db_to_gain(-6.0);
    let ratio = quiet.peak() / unity.peak();
    println!(
        "[#135/A6] 0 dB 峰值={:.9}；−6 dB 峰值={:.9}；比值={ratio:.9}（期望 {expected_ratio:.9}）",
        unity.peak(),
        quiet.peak()
    );
    assert!(unity.peak() > 0.0, "0 dB 臂必须出声");
    assert!(
        (ratio - expected_ratio).abs() < 1e-6,
        "片段增益必须真的进样本路径（比值 {ratio} vs {expected_ratio}）"
    );
}

/// A7：注入期**拒绝**非法形状（⛔ 不静默、⛔ 不改标签、⛔ 不丢帧）。
#[test]
fn pcm_injection_rejects_unsupported_shapes() {
    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);
    let snapshot = || EngineSnapshot::from_project(&fixture.project, 1).expect("快照");

    // ① 采样率不符 ⇒ `SampleRateMismatch`（引擎不重采样）。
    let wrong_rate = mono_pcm(0.5, 128, rate + 1);
    let error = snapshot()
        .with_audio_asset(&audio_clip_asset(), wrong_rate)
        .expect_err("采样率不符必须被拒绝");
    assert_eq!(
        error,
        AudioClipError::SampleRateMismatch {
            pcm_rate: rate + 1,
            snapshot_rate: rate,
        }
    );

    // ② 声道数 3 ⇒ `UnsupportedChannels`。
    let samples: Arc<[f32]> = Arc::from(vec![0.5f32; 30].into_boxed_slice());
    assert_eq!(
        AudioPcm::new(samples, 3, rate).expect_err("3 声道必须被拒绝"),
        AudioClipError::UnsupportedChannels(3)
    );

    // ③ 半帧（3 个样本 / 2 声道）⇒ `RaggedInterleaved`。
    let samples: Arc<[f32]> = Arc::from(vec![0.5f32; 3].into_boxed_slice());
    assert_eq!(
        AudioPcm::new(samples, 2, rate).expect_err("半帧必须被拒绝"),
        AudioClipError::RaggedInterleaved {
            samples: 3,
            channels: 2,
        }
    );

    // ④ 合法的 1 / 2 声道仍然被接受（⛔ 一刀切）。
    let mono: Arc<[f32]> = Arc::from(vec![0.5f32; 8].into_boxed_slice());
    assert!(AudioPcm::new(mono, 1, rate).is_ok());
    let stereo: Arc<[f32]> = Arc::from(vec![0.5f32; 8].into_boxed_slice());
    assert!(AudioPcm::new(stereo, 2, rate).is_ok());
    println!(
        "[#135/A7] 拒绝：采样率（{rate}+1）/ 3 声道 / 半帧；接受：1 声道、2 声道（采样率 {rate}）"
    );
}

/// A8（**形状/字节数**）：本单的代价逐项现读（判据 5 的算术自证）。
///
/// | 对象 | 字节 | 组成 |
/// | :--- | ---: | :--- |
/// | [`AudioPcm`] | 32 | `Arc<[f32]>` 16（胖指针）＋ `frames` 8 ＋ `sample_rate` 4 ＋ `channels` 2 ＋ 2 填充 |
/// | [`AudioClipSpan`] | 72 | `start` 8 ＋ `end` 8 ＋ `gain` 4 ＋ `AssetHash`(`String`) 24 ＋ `Option<Arc<AudioPcm>>` 8 ＋ `source_offset` 8（`#249`）＋ `Option<Arc<ClipFadeWindow>>` 8（T-FIX-374）＋ 4 填充 |
/// | [`AudioClipSchedule`] | 48 | 一个 `Vec<AudioClipSpan>` 的头部（24）＋ `placements` 计数 8（`#249`）＋ `dropped_spans` 计数 8（T-FIX-247）＋ `stereo_spans` 计数 8（T-FIX-574） |
/// | `EngineSnapshot` | 4528 | 现读（`Tests/sfz_instrument.rs` 的 S9 打印）；本单 ＋32 B（新增一个 `BTreeMap` 字段 24 B ＋ 8 B 布局填充） |
/// | `EngineRuntime` | 180144 | **＋0 B**（⛔ 没有游标表；余量 196608 − 180144 = 16464 B 不动） |
///
/// ⚠ PCM 本体按 `4 B / 帧`计（`f32` 交织），**每个素材只存一份**：多个摆放共享
/// 同一个 `Arc<AudioPcm>` ⇒ span 里只多一个 8 B 细指针。
#[test]
fn the_shape_costs_are_read_not_hand_written() {
    let pcm = std::mem::size_of::<AudioPcm>();
    let span = std::mem::size_of::<AudioClipSpan>();
    let schedule = std::mem::size_of::<AudioClipSchedule>();
    let snapshot = std::mem::size_of::<EngineSnapshot>();
    let runtime = std::mem::size_of::<yeban_engine::rt::EngineRuntime>();
    // 余量用 saturating 算：超线时仍要打印读数，门由下面的 assert 把守。
    println!(
        "[#135/A8] size_of: AudioPcm={pcm} AudioClipSpan={span} AudioClipSchedule={schedule} \
         EngineSnapshot={snapshot} EngineRuntime={runtime} \
         （运行时门槛 204800；余量 = {}）",
        204_800usize.saturating_sub(runtime)
    );
    assert_eq!(
        pcm, 32,
        "AudioPcm = Arc<[f32]> 16 + frames 8 + sample_rate 4 + channels 2 + 2 填充"
    );
    assert_eq!(
        span, 80,
        "AudioClipSpan = start 8 + end 8 + gain 4 + AssetHash 24 + Option<Arc<AudioPcm>> 8 +          source_offset 8 + Option<Arc<ClipFadeWindow>> 8（T-FIX-374） +          transform 8（T-FIX-2005297） + 4 填充"
    );
    assert_eq!(
        schedule, 48,
        "AudioClipSchedule = Vec 头部 24 + placements 计数 8 + dropped_spans 计数 8 + stereo_spans 计数 8（T-FIX-574）"
    );
    // T-FIX-2004827: EngineRuntime 现读 52_704 B = 52_656 + 48 B（T-FIX-2004761 场景启动字段 active_scene_id/scene_slots_applied，提交 c84d56d63；实测）。
    // T-FIX-2005358: EngineRuntime 现读 52_752 B = 52_704 + 48 B（b33ada06c 实时弯音片：SynthEngine.live_bend: Option<(EntityId, u8)>；bisect + 字段探针实测，归因见本判据注释）。
    // T-FIX-2005298: EngineRuntime 现读 57_312 B = 52_752 + 4_560 B（归因见 tests/rt_new_boxed.rs 同名钉住点）。
    // T-FIX-2005372: EngineRuntime 现读 57_360 B = 57_312 + 48 B（输入监听片字段本体 40 B，叠加后对齐填充 +8 B，实测 +48 B；红线 204800 不变，余量 147440 B）。
    // T-FIX-2005449: EngineRuntime 现读 57_488 B = 57_360 + 128 B（交接片字段本体 136 B：交接消费端 24 + 退役生产端 24 + 暂存／待退 Option<RecordReceiver> 各 32 + 统计 24；8 B 落进既有对齐填充；字段探针实测；红线 204800 不变，余量 147312 B）。
    assert_eq!(
        runtime, 57_488,
        "EngineRuntime 的现读值。⭐ T-FIX-2004937 返工重钉：52_656 → 52_704（T-FIX-2004761 场景启动片后基线实测已是 52704 B，原钉值过期；本单 EQ 不动 EngineRuntime）。**T-FIX-68 两容量计数 ＋16 ⇒ 47904；T-FIX-238 回调观测 ＋16 ⇒ 47920**；**`P2`（轨道槽可配）之后从 200112 降到 45648**：\
         声部池（默认 1024 槽）、插入池（65 槽）、混响池、卷积池、声相表、键抽头表\
         全部改成**构造期堆分配**（`Box<[_]>`）⇒ 结构体本身只剩瘦指针，\
         而「每槽一格」的表不再随容量增长把它撑大。⛔ 这不是「省掉了功能」：\
         分配次数仍是构造期那几次，回调内依旧零分配 [MUST-GATE-001]。\
          ⭐ **`P6`（限制器）＋32 B ⇒ 45 680 B**：`Limiter` 增加 `ceiling: f32`、`true_peak: bool` 与         `history: [[f32; 3]; 2]`（真峰值插值的三点历史）；窗口本身已改为**常量泛型**         （母线仍是 33 帧），⛔ 没有把 192 帧的存储塞进运行时。 ⭐ **相位对齐片（手动层）＋160 B ⇒ 45 840 B**：`EngineRuntime` 新增 9 个字段：`phase_bank: PhaseBank` 72 B（实测；两条 `Vec` ＋ `armed`／`rebindings`／`processed_blocks` 3 个计数器）、`phase_unarmed_nodes`／`phase_clamped_frames` 各 8 B、`sample_delay_pool: Box<[SampleDelay]>` 与 `armed_sample_delays: Box<[(EntityId, bool)]>` 各 16 B（胖指针）、`armed_sample_delay_slots`／`sample_delay_capacity`／`insert_sample_delay_frames`／`insert_sample_delay_capacity_rejects` 各 8 B；字段本身合计 152 B，余 8 B 为字段重排后的布局填充；延迟线本体在构造期按上限堆分配，⛔ 回调内零分配 [MUST-GATE-001]；余量 204800 − 45840 = 158960 B。 ⭐ **频段独奏片（Songmap follow-ons (a)）＋48 B ⇒ 45 888 B**：新增 band_solo: BandSoloFilter（Biquad 36 B ＋ sample_rate 4 B ＋ Option<usize> 16 B ＝ 56 B，布局重排后落进 8 B 既有填充，实测 ＋48 B；余量 204800 − 45888 = 158912 B）。 ⭐ **pan stage 4 片 ＋512 B ⇒ 46 400 B**：`EngineRuntime` 新增 `track_scratch_r`（`[f32; 128]` ＝ 512 B，实时回调源侧分声道的右声道暂存）；余量 204800 − 46480 = 158320 B。 ⭐ **逐边 PDC 残余两形状修复片 ＋16 B ⇒ 46 496 B**：`EngineRuntime` 新增 `node_stash: Box<[AudioBlock<DEFAULT_BLOCK_FRAMES>]>`（胖指针 16 B）—— 有入边且非处理型总线节点的自有内容暂存池，与 `routing_buses` 同尺寸；池本体构造期堆分配 ⇒ 回调内零分配 [MUST-GATE-001] 不变；余量 204800 − 46496 = 158304 B。 ⭐ **逐件＋侧链期 5 片 ＋1392 B ⇒ 52 608 B**：`EngineRuntime` 新增 lane 组链一族——三池与武装/抽头表的 12 个胖指针 192 B、组渲染暂存对 `lane_scratch(_r)`（`[f32; 128]` × 2）1024 B、槽位与 8 个计数标量 80 B，余 96 B 为布局填充；池本体在构造期按上限堆分配，⛔ 回调内零分配照旧 [MUST-GATE-001]；余量 204800 − 52608 = 152192 B。 ⭐ **T-FIX-523/T-FIX-559 归因 ＋4688 B ⇒ 52 608 B**：BS.1770 真实响度片（`MeterBank.loudness: Option<GatedLoudness>`，bisect 实测 ＋4624 B）＋ 主总线 TrackPan 实时片（`EngineRuntime` 新增 5 个字段，＋64 B）；红线 204800 不变，余量 204800 − 52608 = 152192 B。        改前读数（历史）：（`#261` 之后 186720 = `#173` 的 181936 ＋ 4784 B 的\
         逐边发送量表/平滑器/重放副本；⭐ **S1 第一片**再加 **16 B** = 两个 `u64` 事件计数\
         `strip_output_gain_events` / `strip_output_gain_value_rejects`，⛔ 不新增任何表\
         ——落点复用既有的 `armed_strips`；本判据只要求音频片段**不再**加字节 ——\
         见 `tests/bus_insert.rs` 的 B5；⭐ **通道条 hpf/dyn-eq/width 片** 再 ＋3536 B ⇒ 198496 B（通道条 ＋208 × 17 内联槽位）；⭐ **portamento 片** ＋256 B ⇒ 198752 B（池 ＋8，实测）；⭐ **mono-maker 片（`#344`）** ＋544 B ⇒ 199296 B（通道条 ＋32 × 17 内联槽位：side 低通 biquad 5 系数 ＋ 4 状态 ＝ 36 B，对齐后 ＋32）；⭐ **nightfall 片** ＋816 B ⇒ 200112 B（通道条 ＋48 × 17 内联槽位，实测；余量 4688 B）。 ⭐ **192 kHz K 加权标定片（提交 5d33d5ad，fix(dsp): derive and calibrate 192 kHz K-weighting coefficients）＋16 B ⇒ 52 624 B**：`crates/yeban-dsp/src/loudness.rs` 的 `KWeighting` 新增 `calibration_gain: f64`（8 B；仅 192 kHz 档用 +0.0271 dB 标定，其余四档恒 1.0、既有读数逐位不变）；经 `GatedLoudness.k` → `MeterBank.loudness` 嵌套进入 `EngineRuntime`，因 16 B 对齐在父结构上实测 +16 B，故 ⛔ 不是 rt.rs 字段本体变化。bisect 实测：以 54279b3aef（钉数提交）的干净工作树为基线现读 52 608 B，逐提交套用 0b1c9a22 / 3065569c / 154c533b / ce934695 / 529cc00f7 / 3af242f8 后仍为 52 608 B，**只替换 `crates/yeban-dsp/src/loudness.rs` 即变 52 624 B**；同期 `EngineRuntime` 字段表逐字未变、`PendingSceneLaunch` 实测恒 64 B（故 0b1c9a22 的 `start_transport: bool` 被排除）。红线 204800 不变，余量 204800 − 52624 = 152176 B。 ⭐ **真峰值片（提交 d4d8538a9，T-FIX-2003941）＋16 B ⇒ 52 640 B**：`MeterBank` 新增 `tp_prev_l`／`tp_prev_r`（`[f32; 3]` × 2，4x 真峰值 Catmull-Rom 插值状态）；字段本体 24 B，因 16 B 对齐在父结构上实测 ＋16 B；同片 `MeterFrame` 新增 `true_peak: f32` 落进既有对齐填充，⛔ 不加字节。 ⭐ **逐格片段激发片（提交 1607632fc，T-FIX-2004298）＋16 B ⇒ 52 656 B**：`EngineRuntime` 新增 `clip_launch_end_frame: Option<u64>`（逐格激发的绝对结束帧）；同片三 `bool`（`clip_launch_active`／`clip_launch_started`／`clip_launch_start_transport`）落进既有填充，⛔ 不加字节。单字段移除探针实测：去 `tp_prev_*` 两字段现读 52 640 B，去 `clip_launch_end_frame` 一字段现读 52 640 B，各 −16 B，16＋16＝32 闭合；探针已移除、文件逐字节还原。红线 204800 不变，余量 204800 − 52656 = 152144 B ⭐ **实时弯音片（提交 b33ada06c，任务单 #136）＋48 B ⇒ 52_752 B**：`SynthEngine` 新增 `live_bend: Option<(EntityId, u8)>`；`EntityId` 是 `Ulid`（16 B 对齐）⇒ 元组 32 B ＋判别字节 ⇒ 48 B；`EngineRuntime.synth` 是内联 `SynthEngine`（`rt.rs:3741`）故 ＋48 B。bisect 实测：`75c7e0088` 现读 52_704 B、`b33ada06c` 首红 52_752 B；字段探针实测：`SynthEngine` 256 → 304 B（＋48）、`EngineEvent` 恒 48 B（`PitchBend` 变体落进既有最大变体，`scratch_events: [EngineEvent; 128]` 不动）、`PolySynth` 恒 6312 B（`live_bend_cents: f32` 落进尾填充）、`SfzVoicePool` 恒 17048 B（`pitch_wheel: Option<u8>` 落进填充）；`PreparedRegion` ＋8 B（`bend_up/down_cents` 两 `i32`）只在堆上 `Vec<PreparedRegion>` 里，⛔ 不进运行时。红线 204800 不变，余量 204800 − 52752 = 152048 B"
    );
    assert!(
        (4_496..=4_912).contains(&snapshot),
        "EngineSnapshot 上限随逐件＋侧链期 5 放宽到 4896，T-FIX-2005372 输入监听片再 +16 B 放宽到 4912（4736 ＋ lane_chains／lane_schedules 两表各 24 B ＋ RoutingPlan 的 lane 键路由两表各 24 B 与声明/求值计数 16 B；⭐ T-FIX-2004761 场景启动片（c84d56d63）新增 scene_slots 表等再 ＋48 B；实测 {snapshot} B；门槛不是本单的约束，但⛔ 不许长出重数据）"
    );
}

/// T-FIX-374：摆放的显式淡入在**实时**采样路径上真的是一条等功率包络。
///
/// 10 tick = 250 帧；第 0 帧增益 0，第 100 帧约 `sqrt(0.4)`，第 250 帧回到 1。
/// 负数腿：不给 fade 字段的同一摆放，逐位仍是旧的常量 0.5。
#[test]
fn placement_fade_ramps_the_realtime_audio_in() {
    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);
    let pcm = || mono_pcm(0.5, rate as usize, rate);

    let mut faded = fixture.project.clone();
    let placement = faded
        .tracks
        .get_mut(&fixture.track)
        .expect("音频轨")
        .clips
        .values_mut()
        .next()
        .expect("一条摆放");
    placement.fade_in_ticks = Some(10);

    let faded_snapshot = snapshot_with_pcm(&faded, pcm());
    let rendered = render_snapshot(faded_snapshot, 20);
    let at = |frame: usize| rendered.left[frame];
    assert!(
        at(0).abs() < 1e-6,
        "第 0 帧 = sqrt(0) = 0（实测 {}）",
        at(0)
    );
    let mid = at(100);
    let expected_mid = 0.5 * (100.0_f32 / 250.0).sqrt();
    assert!(
        (mid - expected_mid).abs() < 1e-5,
        "第 100 帧必须落在等功率曲线上（期望 {expected_mid}, 实测 {mid}）"
    );
    assert!(
        (at(250) - 0.5).abs() < 1e-6,
        "淡入结束必须回到素材满值（实测 {}）",
        at(250)
    );

    // 旧工程（无 fade）逐位不变：同一夹具不配置 fade，首帧就是 0.5。
    let plain_snapshot = snapshot_with_pcm(&fixture.project, pcm());
    let plain = render_snapshot(plain_snapshot, 20);
    assert!((plain.left[0] - 0.5).abs() < 1e-6);
}

/// `#5198`：`offset_samples` 平移了 span 边界 ⇒ **fade 窗口的绝对帧必须一起平移**。
///
/// 修前：窗口仍按平移前的 `[0, 250)` 规划，span 却被推到 `[250, …)` ⇒ 第 250 帧
/// 已经出了淡入窗口、直接是素材满值 0.5（尾部同理提前收尾），而离线
/// `crates/yeban-app/src/audio_clip.rs` 那条路径早把 `offset` 加进了窗口区间 ⇒
/// 实时与离线两个母带不一致。
///
/// 修后：平移同源 ⇒ 第 250 帧（新 span 的第 0 帧）增益 0，第 350 帧落在等功率曲线
/// 上，第 500 帧（淡入结束）回到 0.5；且 250 帧之前的整段是静音（span 还没开始）。
#[test]
fn placement_fade_window_follows_the_sample_offset() {
    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);
    let pcm = || mono_pcm(0.5, rate as usize, rate);
    // 10 tick 的采样偏移（用引擎自己的 tick→帧换算，⛔ 不硬编码帧数）。
    let offset = tick_to_sample(10, samples_per_tick(fixture.project.bpm, rate))
        .expect("10 tick 必须能换算成帧");
    let offset_i32 = i32::try_from(offset).expect("250 帧必须能放进 i32");

    let mut shifted = fixture.project.clone();
    let placement = shifted
        .tracks
        .get_mut(&fixture.track)
        .expect("音频轨")
        .clips
        .values_mut()
        .next()
        .expect("一条摆放");
    placement.fade_in_ticks = Some(10);
    placement.offset_samples = Some(offset_i32);

    let rendered = render_snapshot(snapshot_with_pcm(&shifted, pcm()), 20);
    let at = |frame: usize| rendered.left[frame];
    let offset = usize::try_from(offset).expect("250 帧");
    assert!(
        silent_in(&rendered, 0, offset),
        "平移 {} 帧 ⇒ 之前的整段必须是静音（实测首个非零 {:?}）",
        offset,
        first_nonzero(&rendered)
    );
    assert!(
        at(offset).abs() < 1e-6,
        "第 {} 帧是平移后的第 0 帧 ⇒ 淡入增益 sqrt(0) = 0（实测 {}）",
        offset,
        at(offset)
    );
    let mid = at(offset + 100);
    let expected_mid = 0.5 * (100.0_f32 / 250.0).sqrt();
    assert!(
        (mid - expected_mid).abs() < 1e-5,
        "第 {} 帧必须仍落在等功率曲线上（期望 {expected_mid}, 实测 {mid}）",
        offset + 100
    );
    assert!(
        (at(offset + 250) - 0.5).abs() < 1e-6,
        "淡入结束必须回到素材满值（实测 {}）",
        at(offset + 250)
    );
}

/// `T-FIX-440`（`#5198` 的**负向腿**）：`offset_samples` 为负时，fade 窗口同样随平移走。
///
/// 正偏移那条判据（[`placement_fade_window_follows_the_sample_offset`]）钉住了"窗口
/// 要往后移"；负偏移是同一个表达式的另一半——平移后起点被夹到 0、窗口起点跟着夹到 0。
/// 修前窗口仍按**平移前**的 `[250, 500)` 规划，而 span 被推到 `[0, …)` ⇒ 第 0 帧
/// 直接是素材满值 0.5，淡入整段落在"已经出声"的地方（实时与离线再次不一致）。
#[test]
fn placement_fade_window_follows_a_negative_sample_offset() {
    // 摆在 10 tick（250 帧）；offset = −10 tick ⇒ 平移后起点 0。
    let mut fixture = audio_clip_project_at(10, 960, 0.0);
    let rate = fixture_rate(&fixture.project);
    let offset = tick_to_sample(10, samples_per_tick(fixture.project.bpm, rate))
        .expect("10 tick 必须能换算成帧");
    let offset_i32 = i32::try_from(offset).expect("250 帧必须能放进 i32");

    let placement = fixture
        .project
        .tracks
        .get_mut(&fixture.track)
        .expect("音频轨")
        .clips
        .values_mut()
        .next()
        .expect("一条摆放");
    placement.fade_in_ticks = Some(10);
    placement.offset_samples = Some(-offset_i32);

    let snapshot = snapshot_with_pcm(
        &fixture.project,
        mono_pcm(0.5, fixture_rate(&fixture.project) as usize, rate),
    );
    let schedule = snapshot
        .audio_clip_schedule(&fixture.track)
        .expect("音频轨必须在表里");
    assert_eq!(
        schedule.spans()[0].start(),
        0,
        "起点 250 帧再前移 250 帧 ⇒ 夹到 0"
    );
    assert_eq!(
        schedule.spans()[0].end(),
        24_000,
        "终点 = 10 tick 起 + 960 tick 时值 − 10 tick 偏移 = 24 000 帧（与起点同源平移）"
    );

    let rendered = render_snapshot(snapshot, 20);
    let at = |frame: usize| rendered.left[frame];
    assert!(
        at(0).abs() < 1e-6,
        "平移后第 0 帧是淡入的第 0 帧 ⇒ 增益 sqrt(0) = 0（实测 {}）",
        at(0)
    );
    let expected_mid = 0.5 * (100.0_f32 / 250.0).sqrt();
    assert!(
        (at(100) - expected_mid).abs() < 1e-5,
        "第 100 帧必须落在等功率曲线上（期望 {expected_mid}, 实测 {}）",
        at(100)
    );
    assert!(
        (at(250) - 0.5).abs() < 1e-6,
        "淡入结束必须回到素材满值（实测 {}）",
        at(250)
    );
    assert!(
        (at(400) - 0.5).abs() < 1e-6,
        "淡入之后保持满值直到 span 终点（实测 {}）",
        at(400)
    );
}

/// T-FIX-636（验收①实时腿）：fade 经**用户路径 op**（[`Op::SetClipPlacementFade`]，
/// 与 GUI 右键菜单 / 检查器提交的同一份 op —— 判据里没有一处直接改摆放字段）
/// 设置后，两条重叠音频摆放的重叠区在**实时**采样路径上被等功率交叉淡化。
///
/// 夹具：A `[0, 1920)` tick、B `[960, 2880)` tick（重叠 `[960, 1920)` = 帧
/// `[24_000, 48_000)`），各设 1 拍（960 tick = 24_000 帧）淡出 / 淡入。
/// 等功率交叉淡化下重叠区中心的和 = `0.5·(√½+√½) ≈ 0.7071`（单声道素材双声道
/// 同值累加、无衰减 —— 与 `placement_fade_ramps_the_realtime_audio_in` 的满值 0.5
/// 同一口径）；无淡化的硬切基线是两条 0.5 直接相加 = `1.0`。
#[test]
fn fades_set_via_the_user_path_op_crossfade_the_realtime_overlap() {
    use yeban_model::ops::Op;
    use yeban_model::project::{ClipPlacement, LoopConfig};

    let fixture = audio_clip_project_at(0, 1920, 0.0);
    let rate = fixture_rate(&fixture.project);
    let pcm = mono_pcm(0.5, 48_000, rate);

    // 摆放 B 也经 **op 路径**插入（`AddClipPlacement`，与任何界面提交的同一份形状）。
    let placement_b = yeban_model::EntityId::new();
    let clip_a = fixture
        .project
        .tracks
        .get(&fixture.track)
        .expect("音频轨")
        .clips
        .values()
        .next()
        .expect("一条摆放")
        .clip_id;
    let fade_in = 960_u64; // 1 拍 = 960 tick = 24_000 帧。
    let fade_out = 960_u64;
    let ops = vec![
        Op::AddClipPlacement {
            track_id: fixture.track,
            placement: ClipPlacement {
                id: placement_b,
                clip_id: clip_a,
                start_tick: 960,
                duration_ticks: 1920,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        },
        Op::SetClipPlacementFade {
            track_id: fixture.track,
            placement_id: placement_b,
            old_fade_in_ticks: None,
            old_fade_out_ticks: None,
            new_fade_in_ticks: Some(fade_in),
            new_fade_out_ticks: None,
        },
    ];
    // A 的淡出：old 从"当前文档"读（op 的硬性前置条件）。
    let placement_a = *fixture
        .project
        .tracks
        .get(&fixture.track)
        .expect("音频轨")
        .clips
        .keys()
        .next()
        .expect("一条摆放");
    // ↑ `keys()` 取的是插入序第一条 = A（`AddClipPlacement` 还没施加）。

    let mut faded = fixture.project.clone();
    for op in ops {
        op.apply(&mut faded).expect("用户路径 op 必须能施加");
    }
    let a_fade_out = Op::SetClipPlacementFade {
        track_id: fixture.track,
        placement_id: placement_a,
        old_fade_in_ticks: None,
        old_fade_out_ticks: None,
        new_fade_in_ticks: None,
        new_fade_out_ticks: Some(fade_out),
    };
    a_fade_out.apply(&mut faded).expect("A 的淡出必须能施加");
    faded.validate().expect("op 路径产出的工程必须仍合法");

    // 正腿：fade 后重叠区被交叉淡化。
    let faded_render = render_snapshot(snapshot_with_pcm(&faded, pcm.clone()), 282);
    let at = |frame: usize| faded_render.left[frame];
    // 重叠区中心 = tick 1440 = 帧 36_000。
    let center = at(36_000).abs();
    let expected = 0.5 * (0.5_f32.sqrt() + 0.5_f32.sqrt());
    assert!(
        (center - expected).abs() < 0.03,
        "实时重叠区中心应为等功率交叉淡化 {expected}，实测 {center}"
    );
    // 非重叠区（A 独占，帧 1000）= 0.5（单声道素材双声道同值累加，无衰减）。
    let solo = at(1_000).abs();
    let expected_solo = 0.5_f32;
    assert!(
        (solo - expected_solo).abs() < 0.02,
        "非重叠区应保持 {expected_solo}，实测 {solo}"
    );

    // 基线：同一夹具 + 摆放 B（op 路径插入）但**不经** fade op ⇒ 重叠区是
    // 硬切相加（两条 0.5 = 1.0）。
    let mut baseline = fixture.project.clone();
    let add_b = Op::AddClipPlacement {
        track_id: fixture.track,
        placement: ClipPlacement {
            id: placement_b,
            clip_id: clip_a,
            start_tick: 960,
            duration_ticks: 1920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    };
    add_b.apply(&mut baseline).expect("基线的摆放 B 必须能施加");
    let plain = render_snapshot(snapshot_with_pcm(&baseline, pcm), 282);
    let plain_center = plain.left[36_000].abs();
    let expected_plain = 1.0_f32;
    assert!(
        (plain_center - expected_plain).abs() < 0.03,
        "无淡化基线应为硬切 {expected_plain}，实测 {plain_center}"
    );
    assert!(
        center < plain_center - 0.1,
        "用户路径 fade 必须把重叠区从 {plain_center} 压到 {center}（交叉淡化真的可达）"
    );
}

/// 一段 440 Hz 单声道正弦 PCM（判据用：音高可直接由零交叉数出）。
fn sine_pcm(frequency: f64, frames: usize, sample_rate: u32) -> AudioPcm {
    let samples: Vec<f32> = (0..frames)
        .map(|frame| {
            let phase = std::f64::consts::TAU * frequency * frame as f64 / f64::from(sample_rate);
            phase.sin() as f32
        })
        .collect();
    AudioPcm::new(Arc::from(samples.into_boxed_slice()), 1, sample_rate)
        .expect("单声道正弦 PCM 必须合法")
}

/// 左声道 `[from, to)` 的零交叉频率估计。
fn zero_crossing_hz(samples: &[f32], sample_rate: u32, from: usize, to: usize) -> f64 {
    let mut previous: Option<f32> = None;
    let mut crossings = 0_u64;
    for sample in &samples[from..to] {
        if *sample == 0.0 {
            continue;
        }
        if previous.is_some_and(|prev| (prev > 0.0) != (*sample > 0.0)) {
            crossings = crossings.saturating_add(1);
        }
        previous = Some(*sample);
    }
    crossings as f64 * f64::from(sample_rate) / (2.0 * (to - from) as f64)
}

/// 把夹具里唯一的音频片段改成给定弹性参数。
fn set_fixture_transform(project: &mut YebanProjectV1, stretch: f32, pitch: f32) {
    let clip = project
        .clip_pool
        .values_mut()
        .find_map(|entry| {
            matches!(entry.content, yeban_model::ClipContent::Audio { .. }).then_some(entry)
        })
        .expect("夹具必须有音频片段");
    let yeban_model::ClipContent::Audio {
        stretch_ratio,
        pitch_shift_cents,
        ..
    } = &mut clip.content
    else {
        unreachable!("上面刚匹配过")
    };
    *stretch_ratio = stretch;
    *pitch_shift_cents = pitch;
}

/// 实时腿验收：拉伸后**时长翻倍**且基频不变；移调后**时长不变**、基频翻倍。
#[test]
fn realtime_stretch_and_pitch_shift_change_duration_and_frequency() {
    let mut fixture = audio_clip_project_at(4_800, 4_800, 0.0);
    let rate = fixture_rate(&fixture.project);
    let start = usize::try_from(
        tick_to_sample(4_800, frames_per_tick(&fixture.project)).expect("tick 换算"),
    )
    .expect("起点帧");
    let base_frames = 120_000usize;

    // ① 2× 拉伸：源 440 Hz / 5 s ⇒ 输出 10 s，基频仍是 440 Hz。
    set_fixture_transform(&mut fixture.project, 2.0, 0.0);
    let pcm = sine_pcm(440.0, base_frames, rate);
    let rendered = render_snapshot(snapshot_with_pcm(&fixture.project, pcm), 3_000);
    let stretched_end = rendered
        .left
        .iter()
        .rposition(|sample| *sample != 0.0)
        .map(|index| index + 1)
        .expect("拉伸后必须仍有输出");
    let stretched_hz = zero_crossing_hz(&rendered.left, rate, start + 2_000, start + 96_000);
    println!(
        "[T-FIX-2005297/RT] 2× 拉伸：起点 {start}，有声终点 {stretched_end}（期望 {}），\
         基频 {stretched_hz:.2} Hz",
        start + 2 * base_frames
    );
    assert!(
        stretched_end >= start + 2 * base_frames - 2_000,
        "2× 拉伸后片段必须覆盖约两倍时长：{stretched_end} vs {}",
        start + 2 * base_frames
    );
    assert!(
        (stretched_hz - 440.0).abs() <= 3.0,
        "纯拉伸不得改变基频：实测 {stretched_hz:.2} Hz"
    );

    // ② +1200 音分：时长仍是 5 s，440 Hz ⇒ 880 Hz。
    let mut pitched = audio_clip_project_at(4_800, 4_800, 0.0);
    set_fixture_transform(&mut pitched.project, 1.0, 1_200.0);
    let rendered = render_snapshot(
        snapshot_with_pcm(&pitched.project, sine_pcm(440.0, base_frames, rate)),
        2_000,
    );
    let pitched_end = rendered
        .left
        .iter()
        .rposition(|sample| *sample != 0.0)
        .map(|index| index + 1)
        .expect("移调后必须仍有输出");
    let pitched_hz = zero_crossing_hz(&rendered.left, rate, start + 2_000, start + 96_000);
    println!(
        "[T-FIX-2005297/RT] +1200 音分：有声终点 {pitched_end}（期望约 {}），\
         基频 {pitched_hz:.2} Hz",
        start + base_frames
    );
    assert!(
        pitched_end <= start + base_frames + 2_000,
        "纯移调不得改变时长：{pitched_end} vs {}",
        start + base_frames
    );
    assert!(
        (pitched_hz - 880.0).abs() <= 6.0,
        "＋1200 音分必须把 440 Hz 移到约 880 Hz：实测 {pitched_hz:.2} Hz"
    );
}

/// T-FIX-636（验收①实时腿）：fade 经**用户路径 op**（[`Op::SetClipPlacementFade`]，
/// 与 GUI 右键菜单 / 检查器提交的同一份 op —— 判据里没有一处直接改摆放字段）
/// 设置后，两条重叠音频摆放的重叠区在**实时**采样路径上被等功率交叉淡化。
///
/// 夹具：A `[0, 1920)` tick、B `[960, 2880)` tick（重叠 `[960, 1920)` = 帧
/// `[24_000, 48_000)`），各设 1 拍（960 tick = 24_000 帧）淡出 / 淡入。
/// 等功率交叉淡化下重叠区中心的和 = `0.5·(√½+√½) ≈ 0.7071`（单声道素材双声道
/// 同值累加、无衰减 —— 与 `placement_fade_ramps_the_realtime_audio_in` 的满值 0.5
/// 同一口径）；无淡化的硬切基线是两条 0.5 直接相加 = `1.0`。
#[test]
fn fades_set_via_the_user_path_op_crossfade_the_realtime_overlap() {
    use yeban_model::ops::Op;
    use yeban_model::project::{ClipPlacement, LoopConfig};

    let fixture = audio_clip_project_at(0, 1920, 0.0);
    let rate = fixture_rate(&fixture.project);
    let pcm = mono_pcm(0.5, 48_000, rate);

    // 摆放 B 也经 **op 路径**插入（`AddClipPlacement`，与任何界面提交的同一份形状）。
    let placement_b = yeban_model::EntityId::new();
    let clip_a = fixture
        .project
        .tracks
        .get(&fixture.track)
        .expect("音频轨")
        .clips
        .values()
        .next()
        .expect("一条摆放")
        .clip_id;
    let fade_in = 960_u64; // 1 拍 = 960 tick = 24_000 帧。
    let fade_out = 960_u64;
    let ops = vec![
        Op::AddClipPlacement {
            track_id: fixture.track,
            placement: ClipPlacement {
                id: placement_b,
                clip_id: clip_a,
                start_tick: 960,
                duration_ticks: 1920,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        },
        Op::SetClipPlacementFade {
            track_id: fixture.track,
            placement_id: placement_b,
            old_fade_in_ticks: None,
            old_fade_out_ticks: None,
            new_fade_in_ticks: Some(fade_in),
            new_fade_out_ticks: None,
        },
    ];
    // A 的淡出：old 从"当前文档"读（op 的硬性前置条件）。
    let placement_a = *fixture
        .project
        .tracks
        .get(&fixture.track)
        .expect("音频轨")
        .clips
        .keys()
        .next()
        .expect("一条摆放");
    // ↑ `keys()` 取的是插入序第一条 = A（`AddClipPlacement` 还没施加）。

    let mut faded = fixture.project.clone();
    for op in ops {
        op.apply(&mut faded).expect("用户路径 op 必须能施加");
    }
    let a_fade_out = Op::SetClipPlacementFade {
        track_id: fixture.track,
        placement_id: placement_a,
        old_fade_in_ticks: None,
        old_fade_out_ticks: None,
        new_fade_in_ticks: None,
        new_fade_out_ticks: Some(fade_out),
    };
    a_fade_out.apply(&mut faded).expect("A 的淡出必须能施加");
    faded.validate().expect("op 路径产出的工程必须仍合法");

    // 正腿：fade 后重叠区被交叉淡化。
    let faded_render = render_snapshot(snapshot_with_pcm(&faded, pcm.clone()), 282);
    let at = |frame: usize| faded_render.left[frame];
    // 重叠区中心 = tick 1440 = 帧 36_000。
    let center = at(36_000).abs();
    let expected = 0.5 * (0.5_f32.sqrt() + 0.5_f32.sqrt());
    assert!(
        (center - expected).abs() < 0.03,
        "实时重叠区中心应为等功率交叉淡化 {expected}，实测 {center}"
    );
    // 非重叠区（A 独占，帧 1000）= 0.5（单声道素材双声道同值累加，无衰减）。
    let solo = at(1_000).abs();
    let expected_solo = 0.5_f32;
    assert!(
        (solo - expected_solo).abs() < 0.02,
        "非重叠区应保持 {expected_solo}，实测 {solo}"
    );

    // 基线：同一夹具 + 摆放 B（op 路径插入）但**不经** fade op ⇒ 重叠区是
    // 硬切相加（两条 0.5 = 1.0）。
    let mut baseline = fixture.project.clone();
    let add_b = Op::AddClipPlacement {
        track_id: fixture.track,
        placement: ClipPlacement {
            id: placement_b,
            clip_id: clip_a,
            start_tick: 960,
            duration_ticks: 1920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    };
    add_b.apply(&mut baseline).expect("基线的摆放 B 必须能施加");
    let plain = render_snapshot(snapshot_with_pcm(&baseline, pcm), 282);
    let plain_center = plain.left[36_000].abs();
    let expected_plain = 1.0_f32;
    assert!(
        (plain_center - expected_plain).abs() < 0.03,
        "无淡化基线应为硬切 {expected_plain}，实测 {plain_center}"
    );
    assert!(
        center < plain_center - 0.1,
        "用户路径 fade 必须把重叠区从 {plain_center} 压到 {center}（交叉淡化真的可达）"
    );
}
