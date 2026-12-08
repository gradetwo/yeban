//! 立体声延迟：ping-pong 交叉馈送 + 反馈路径里的高频阻尼。[ARCH-RT-001]
//!
//! Ported from synth-core (MIT, Copyright (c) 2026 GROOVE SYNTH GS-1 contributors)
//! `src/dsp/delay.rs`（含其全部回归测试）。
//!
//! 它取代了 vendored Soundpipe 的延迟：那份是两条各自独立的单声道线加一个焊死的
//! dry+wet 求和，因此无法交叉馈送，回声也永远不会变暗——而这两点正是"拍击回声"
//! 与"能坐进混音里的延迟"之间的差别。
//!
//! 延迟时间的变化是**滑行**而不是跳变：移动的读取抽头会咔哒，而能读小数位置正是
//! 让抽头动起来的前提。
//!
//! ## 与来源的差异
//!
//! 1. `setup(sample_rate)` 改名 [`Delay::configure`]：它做的是分配与初始化，
//!    而不是"设置"，并明确标注**只能在音频回调之外调用** [ARCH-RT-001]；
//! 2. `process` 去掉冗余的 `frames` 参数，改用 `left`/`right` 的较短长度——
//!    来源的 `frames` 允许与切片长度不一致，那会在实时路径上越界 panic；
//! 3. 新增 [`Delay::is_configured`] 与"未配置即直通"的行为约束；
//! 4. 新增判据 `the_delay_time_is_seconds_not_samples`：来源的所有测试都钉在
//!    48 kHz，一个把 48 kHz 写死的实现能全过；这条按 96 kHz 断言回声落点。
//!
//! ## 非有限输入样本（本轮补齐）
//!
//! 延迟线是**递归**的：`line[i] = input + damped(line) · feedback`，`feedback ≤ 0.95`。
//! 一个 `NaN`／`±∞` 样本会被反馈量原样留在环里（`NaN · 0.95 = NaN`、
//! `∞ · 0.95 = ∞`），此后每一条输出都是非有限值，**输入恢复干净也回不来** ——
//! [`Delay::reset`] 是唯一出路。实时路径上无法报错，只能在入口回落。
//!
//! ⇒ [`Delay::process`] 在写进延迟线之前过 `math::finite_or_zero`：`NaN` 与 `±∞`
//! 归 `0.0`，**有限样本逐位不变**（既有音色与既有读数一个比特都不改）。
//! 未配置时的直通**不**经过这个守卫（没有样本进入递归），与 [`Delay::reset`] 的
//! "清历史、不动配置"同一条纪律。
//!
//! ⚠ 守卫**不**覆盖"有限但极大"的输入：`3e38 · 0.95` 仍可能溢出成 `∞`。那条归
//! 调用方的电平口径管（同 `math::finite_or_zero` 的文档）。
//!
//! ⚠ 与 [`crate::convolution`] 的"逐样本净化是调用方的职责"**不矛盾**：卷积核没有
//! 递归状态，`NaN` 写进它的频域延迟线后会在 `partitions` 个块之内被冲掉；
//! 本模块的环是永久的。
//!
//! ## 抽头位置也是历史（本轮补齐）
//!
//! 延迟量不是参数快照，而是**状态**：[`Delay::samples`] 是当前（已滑行的）抽头距离，
//! [`Delay::target`] 是它的目标。这两个量此前只有 [`Delay::configure`] 会归零，
//! [`Delay::reset`] 只清线 —— 于是 `reset()` 之后旧时间被重放：抽头仍停在复位前的
//! 距离上，第一条回声落在**旧**延迟时间处、再按 `TIME_SLEW` 滑向新时间；而同一段输入
//! 喂给一台"刚 `configure` 过"的实例时，抽头是**直接**落在目标时间上的。⇒ 同一组参数、
//! 同一段输入，"中间复位过一次"与"刚建好"得到不同的输出，不是 [ARCH-DET-001] 允许的
//! 可复现输出。
//!
//! ⇒ [`Delay::reset`] 现在把 `samples` 与 `target` 一并归零，复位后的实例与刚
//! [`Delay::configure`] 过的实例**逐帧逐位相同** —— 两个标量写，**逐样本零分配**
//! [ARCH-RT-001]。判据
//! `delay::tests::reset_reproduces_a_freshly_built_device_bit_for_bit`。
//!
//! ⚠ 边界（不隐藏）：本器件**不**在复位时做交叉淡化 —— 线已经清了，所以第一条回声
//! 本来就从静音里长出来；这里改的只是它**落在哪一帧**。要平滑拖动延迟时间的调用方
//! 应照旧依赖 `TIME_SLEW`（不调用 `reset`）。

use crate::math::finite_or_zero;

/// 延迟线能装下的最长时间（秒）。20 BPM 的四分音符要 3 s，
/// 这条线到此为止，更长的时间会被钳制。
pub const MAX_DELAY_SECONDS: f32 = 2.0;

/// 延迟线长度的硬上限，免得 192 kHz 宿主每声道占 1.5 MB。
/// 在合成器实际运行的采样率下不会触及。
const MAX_DELAY_SAMPLES: usize = 192_000;

/// 延迟时间变化的一极点系数（≈20 ms @48 kHz）。
const TIME_SLEW: f32 = 0.0008;

/// 反馈低通的范围下限：1.0 = 全开，[`DAMP_MIN`] = 重阻尼。
const DAMP_MIN: f32 = 0.05;

/// 延迟参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DelayParams {
    /// 延迟时间（秒）。
    pub time_s: f32,
    /// 回声重复次数对应的反馈量，0..0.95；再高这条线就不衰减了。
    pub feedback: f32,
    /// 叠加到干信号上的湿电平（与被替换掉的延迟同一约定，既有音色因此保持平衡）。
    pub mix: f32,
    /// 0 = 明亮的重复，1 = 每一次重复都失去高频。
    pub damp: f32,
    /// 交叉馈送两个声道，让回声左右交替。
    pub ping_pong: bool,
}

impl DelayParams {
    /// 默认：300 ms、反馈 0.3、湿 0.2、无阻尼、不交叉。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            time_s: 0.3,
            feedback: 0.3,
            mix: 0.2,
            damp: 0.0,
            ping_pong: false,
        }
    }
}

impl Default for DelayParams {
    fn default() -> Self {
        Self::new()
    }
}

/// 立体声延迟线（两条线各自独立，状态互不共享）。
pub struct Delay {
    lines: [Vec<f32>; 2],
    /// 阻尼滤波器的一极点状态，每声道一个。
    damp_state: [f32; 2],
    index: usize,
    /// 当前（已滑行的）与目标的延迟量，单位样本。
    samples: f32,
    target: f32,
    sample_rate: f32,
    ready: bool,
    /// 延迟线与阻尼态全零且尚未收到非零输入：全零块可直接跳过逐样本插值与滤波。
    idle_silent: bool,
}

impl Delay {
    /// 构造一个**未配置**的实例（直通）。缓冲区在 [`Self::configure`] 里分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lines: [Vec::new(), Vec::new()],
            damp_state: [0.0; 2],
            index: 0,
            samples: 0.0,
            target: 0.0,
            sample_rate: 48_000.0,
            ready: false,
            idle_silent: true,
        }
    }

    /// 按 `sample_rate` 分配两条延迟线 [ARCH-RT-001]。
    ///
    /// **这是本类型唯一会分配的方法**，因此必须在音频回调之外调用一次
    /// （引擎初始化时）。它同时清零时间抽头与阻尼状态。
    pub fn configure(&mut self, sample_rate: f32) {
        let sample_rate = crate::math::sanitise_sample_rate(sample_rate);
        let max = ((MAX_DELAY_SECONDS * sample_rate) as usize).clamp(64, MAX_DELAY_SAMPLES);
        for line in self.lines.iter_mut() {
            line.clear();
            line.resize(max + 2, 0.0);
        }
        self.index = 0;
        self.samples = 0.0;
        self.target = 0.0;
        self.sample_rate = sample_rate;
        self.damp_state = [0.0; 2];
        self.ready = true;
        self.idle_silent = true;
    }

    /// 是否已经过 [`Self::configure`]。
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.ready
    }

    /// 清空延迟线、阻尼状态**与抽头位置**（不重新分配）。
    ///
    /// 抽头（`samples` 与 `target`）同属历史：只清线而留着抽头的话，复位后第一条回声
    /// 会落在**上一次**用过的延迟时间上，并按 `TIME_SLEW` 滑向新的时间 —— 而
    /// [`Self::process`] 的契约是"刚复位 ⇒ **直接**从目标时间开始，而不是从零滑上去"。
    /// 因此这里把两者一并归零，复位后的实例与一台刚 [`Self::configure`] 过的实例在
    /// 逐帧输出上**逐位相同**（判据
    /// `delay::tests::reset_reproduces_a_freshly_built_device_bit_for_bit`）。
    ///
    /// **逐样本零分配**（两个标量写，不经堆）[ARCH-RT-001]。
    pub fn reset(&mut self) {
        for line in self.lines.iter_mut() {
            line.fill(0.0);
        }
        self.damp_state = [0.0; 2];
        self.index = 0;
        self.samples = 0.0;
        self.target = 0.0;
        self.idle_silent = true;
    }

    /// 本实例能产生的最长延迟（秒）。
    #[must_use]
    pub fn max_seconds(&self) -> f32 {
        self.lines[0].len().saturating_sub(2) as f32 / self.sample_rate
    }

    /// 计算一次双声道共用的线性插值抽头位置与小数权（越界用回绕处理，绝不 panic）。
    #[inline]
    fn read_tap(len: usize, index: usize, delay: f32) -> (usize, usize, f32) {
        let mut position = index as f32 - delay;
        while position < 0.0 {
            position += len as f32;
        }
        let mut first = position as usize;
        if first >= len {
            first %= len;
        }
        let second = if first + 1 == len { 0 } else { first + 1 };
        let fraction = position - (position as usize) as f32;
        (first, second, fraction)
    }

    /// 原地处理一个块：湿信号以 `mix` **叠加**到干信号上。
    ///
    /// 长度取 `left`/`right` 的较短者；未配置时直通。全程零分配。
    ///
    /// ⚠ 延迟时间的变化是**滑行**（`TIME_SLEW`）而不是跳变，**除了**刚
    /// [`Self::configure`]／刚 [`Self::reset`] 那一次 —— 那两个入口把抽头归零，
    /// 因此首次处理是"直接落在目标时间上"（见下面的 `samples <= 0.0` 分支）。
    pub fn process(&mut self, params: DelayParams, left: &mut [f32], right: &mut [f32]) {
        if !self.ready || self.lines[0].is_empty() {
            return;
        }
        let len = self.lines[0].len();
        let max = (len - 2) as f32;
        let time = if params.time_s.is_finite() {
            params.time_s.clamp(0.001, self.max_seconds())
        } else {
            0.001
        };
        let target = (time * self.sample_rate).min(max);
        if self.samples <= 0.0 {
            // 首次使用或刚复位：直接从目标时间开始，而不是从零滑上去。
            // 这条不变式由 `configure` 与 `reset` **两个**入口共同维持 —— 两个都把
            // `samples` / `target` 归零（见 `reset` 的文档与判据
            // `delay::tests::reset_reproduces_a_freshly_built_device_bit_for_bit`）。
            self.samples = target;
        }
        self.target = target;
        if self.idle_silent {
            let mut all_zero = true;
            for (&l, &r) in left.iter().zip(right.iter()) {
                if crate::math::finite_or_zero(l) != 0.0 || crate::math::finite_or_zero(r) != 0.0 {
                    all_zero = false;
                    break;
                }
            }
            if all_zero {
                let n = left.len().min(right.len());
                left[..n].fill(0.0);
                right[..n].fill(0.0);
                // 与逐样本路径保持抽头位置同步（首次处理已设 self.samples = target）。
                self.samples = target;
                return;
            }
            self.idle_silent = false;
        }
        let feedback = if params.feedback.is_finite() {
            params.feedback.clamp(0.0, 0.95)
        } else {
            0.0
        };
        let mix = if params.mix.is_finite() {
            params.mix.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let damp = if params.damp.is_finite() {
            params.damp.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let damp_coeff = 1.0 - damp * (1.0 - DAMP_MIN);

        let [line_l, line_r] = &mut self.lines;
        let mut index = self.index;
        let mut damp_l = self.damp_state[0];
        let mut damp_r = self.damp_state[1];
        let ping_pong = params.ping_pong;

        // 稳态整数延迟快路径：无滑行且抽头恰好落在整数帧上，免去逐样本浮点转整数与双倍插值。
        if self.samples == self.target && self.samples == (self.samples as usize) as f32 {
            let offset = (self.samples as usize) % len;
            let mut read_idx = if index >= offset {
                index - offset
            } else {
                index + len - offset
            };
            for (dry_l, dry_r) in left.iter_mut().zip(right.iter_mut()) {
                let input_l = finite_or_zero(*dry_l);
                let input_r = finite_or_zero(*dry_r);
                let delayed_l = line_l[read_idx];
                let delayed_r = line_r[read_idx];

                let dl = damp_l + (delayed_l - damp_l) * damp_coeff;
                let dr = damp_r + (delayed_r - damp_r) * damp_coeff;
                damp_l = if dl.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    dl
                };
                damp_r = if dr.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    dr
                };

                if ping_pong {
                    let mono = (input_l + input_r) * 0.5;
                    let wl = mono + damp_r * feedback;
                    let wr = damp_l * feedback;
                    line_l[index] = if wl.abs() < f32::MIN_POSITIVE {
                        0.0
                    } else {
                        wl
                    };
                    line_r[index] = if wr.abs() < f32::MIN_POSITIVE {
                        0.0
                    } else {
                        wr
                    };
                } else {
                    let wl = input_l + damp_l * feedback;
                    let wr = input_r + damp_r * feedback;
                    line_l[index] = if wl.abs() < f32::MIN_POSITIVE {
                        0.0
                    } else {
                        wl
                    };
                    line_r[index] = if wr.abs() < f32::MIN_POSITIVE {
                        0.0
                    } else {
                        wr
                    };
                }

                *dry_l = input_l + delayed_l * mix;
                *dry_r = input_r + delayed_r * mix;

                index += 1;
                if index == len {
                    index = 0;
                }
                read_idx += 1;
                if read_idx == len {
                    read_idx = 0;
                }
            }
            self.index = index;
            self.damp_state = [damp_l, damp_r];
            return;
        }

        let mut samples = self.samples;
        let target = self.target;
        for (dry_l, dry_r) in left.iter_mut().zip(right.iter_mut()) {
            let input_l = finite_or_zero(*dry_l);
            let input_r = finite_or_zero(*dry_r);
            let (first, second, fraction) = Self::read_tap(len, index, samples);
            let one_minus_frac = 1.0 - fraction;
            let delayed_l = line_l[first] * one_minus_frac + line_l[second] * fraction;
            let delayed_r = line_r[first] * one_minus_frac + line_r[second] * fraction;

            let dl = damp_l + (delayed_l - damp_l) * damp_coeff;
            let dr = damp_r + (delayed_r - damp_r) * damp_coeff;
            damp_l = if dl.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                dl
            };
            damp_r = if dr.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                dr
            };

            if ping_pong {
                let mono = (input_l + input_r) * 0.5;
                let wl = mono + damp_r * feedback;
                let wr = damp_l * feedback;
                line_l[index] = if wl.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    wl
                };
                line_r[index] = if wr.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    wr
                };
            } else {
                let wl = input_l + damp_l * feedback;
                let wr = input_r + damp_r * feedback;
                line_l[index] = if wl.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    wl
                };
                line_r[index] = if wr.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    wr
                };
            }

            *dry_l = input_l + delayed_l * mix;
            *dry_r = input_r + delayed_r * mix;

            index += 1;
            if index == len {
                index = 0;
            }
            samples += (target - samples) * TIME_SLEW;
        }
        self.index = index;
        self.samples = samples;
        self.damp_state = [damp_l, damp_r];
    }
}

impl Default for Delay {
    fn default() -> Self {
        Self::new()
    }
}
