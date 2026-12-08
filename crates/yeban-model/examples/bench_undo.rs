//! `[BASELINE-004]` 的**单步撤销时延**测量（目标 p99 ≤ 0.2 ms）。

use std::time::Instant;

use yeban_model::ops::Op;
use yeban_model::project::AutomationTarget;
use yeban_model::samples::filled_project;

/// 微秒表示（保留三位小数，方便人读）。
fn micros(duration: std::time::Duration) -> f64 {
    duration.as_secs_f64() * 1_000_000.0
}

/// 取一个**真实存在**的参数寻址目标**以及它当前的数值**。
fn first_param_target(project: &yeban_model::project::YebanProjectV1) -> (AutomationTarget, f32) {
    for (track_id, track) in &project.tracks {
        if let Some(device) = track.devices.first()
            && let Some(param) = device.params.first()
        {
            return (
                AutomationTarget::DeviceParam {
                    track_id: *track_id,
                    slot_index: 0,
                    param_index: 0,
                },
                param.value,
            );
        }
    }
    panic!("夹具工程里应当至少有一条带参数设备的音轨");
}

/// 对给定的操作做 `iterations` 次"施加 → 计时逆操作"的采样，返回已排序的样本。
fn sample_undo(
    doc: &mut yeban_model::project::YebanProjectV1,
    op: &Op,
    iterations: usize,
) -> Vec<std::time::Duration> {
    for _ in 0..1_000.min(iterations) {
        op.apply(doc).expect("apply");
        op.apply_inverse(doc).expect("undo");
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        op.apply(doc).expect("apply");
        let started = Instant::now();
        op.apply_inverse(doc).expect("undo");
        samples.push(started.elapsed());
    }
    samples.sort_unstable();
    samples
}

fn report(label: &str, samples: &[std::time::Duration]) {
    let pick = |numerator: usize| samples[(samples.len() - 1) * numerator / 100];
    let p50 = micros(pick(50));
    let p99 = micros(pick(99));
    let max = micros(*samples.last().expect("非空"));
    let mean = micros(
        samples
            .iter()
            .copied()
            .sum::<std::time::Duration>()
            .checked_div(u32::try_from(samples.len()).expect("样本数不大"))
            .expect("非空"),
    );
    println!(
        "BENCH baseline=004 name={label} iterations={} p50_us={p50:.3} p99_us={p99:.3} \
         max_us={max:.3} mean_us={mean:.3} target_p99_us=200.0 verdict={}",
        samples.len(),
        if p99 <= 200.0 {
            "within-target"
        } else {
            "over-target"
        }
    );
}

fn main() {
    let iterations: usize = std::env::args()
        .nth(1)
        .map_or(20_000, |raw| raw.parse().expect("次数必须是整数"));

    let mut doc = filled_project();
    let (target, current) = first_param_target(&doc);
    let next = if (current - 0.75).abs() < f32::EPSILON {
        0.25
    } else {
        0.75
    };

    let set_param = Op::SetParam {
        target,
        old_val: current,
        new_val: next,
    };
    report(
        "undo_set_param",
        &sample_undo(&mut doc, &set_param, iterations),
    );

    let macro_target = doc
        .tracks
        .iter()
        .find(|(_, track)| !track.macros.is_empty())
        .map(|(track_id, track)| (*track_id, track.macros[0].value));
    if let Some((track_id, macro_value)) = macro_target {
        let macro_next = if (macro_value - 0.5).abs() < f32::EPSILON {
            0.25
        } else {
            0.5
        };
        let set_macro = Op::SetMacro {
            track_id,
            macro_index: 0,
            old_val: macro_value,
            new_val: macro_next,
        };
        report(
            "undo_set_macro",
            &sample_undo(&mut doc, &set_macro, iterations),
        );
    }

    let placement = doc
        .tracks
        .iter()
        .flat_map(|(track_id, track)| {
            track
                .clips
                .values()
                .map(move |clip| (*track_id, clip.id, clip.start_tick))
        })
        .next();
    if let Some((track_id, placement_id, start_tick)) = placement {
        let move_clip = Op::MoveClipPlacement {
            track_id,
            placement_id,
            old_start_tick: start_tick,
            new_start_tick: start_tick + 960,
        };
        report(
            "undo_move_clip",
            &sample_undo(&mut doc, &move_clip, iterations),
        );
    }

    let batch = Op::Batch {
        ops: vec![
            set_param,
            Op::SetParam {
                target,
                old_val: next,
                new_val: current,
            },
        ],
        description: "bench: 两步批次的单步撤销".to_owned(),
    };
    report("undo_batch2", &sample_undo(&mut doc, &batch, iterations));

    println!(
        "BENCH baseline=004 note=\"纯计算, 本机 --release 读数有意义; 托管 runner 只给数量级, \
         达标需在指定参考硬件复跑同一命令\""
    );
}
