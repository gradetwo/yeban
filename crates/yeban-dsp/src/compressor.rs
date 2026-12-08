//! 前馈式压缩器：软膝静态曲线 + 电平域起振/释放弹道。[ARCH-RT-001] [ARCH-DET-001]
//!
//! **本模块是新写的**。移植源核实结论见本文件末尾的"移植源"一节：
//! 本机（含主工作树与本 worktree）**没有**现成的动态范围压缩器实现可移植。
//!
//! ## 信号链（每样本一次，顺序固定）
//!
//! ```text
//! ① 检波器    ms_in  = max(l², r²)                     ← 立体声联动（linked）
//! ② 平均      ms     = 一阶低通(ms_in, α_det)           ← **对称**平均 ⇒ 电平是"真 RMS"
//! ③ 电平      level_db = 10·log10(max(ms, 10^−12))     ← 正弦 ⇒ 20·log10(A/√2) = RMS dBFS
//! ④ 静态曲线  target   = gain_db_for(level_db, …)      ← 纯函数，逐样本无状态
//! ⑤ 弹道      gain_db  = 一阶低通(target, α_a / α_r)   ← **独立**的起振/释放
//! ⑥ 应用      out      = in · db_to_gain(gain_db) · makeup
//! ```
//!
//! **前馈**（feed-forward）的意思是：增益由**当前**输入电平算出，不看输出。
//! 代价是没有"输入不超阈值"的硬保证；收益是无延迟、无反馈回路。
//!
//! **为什么检波与弹道分成两级**（§3.2 有实测教训）：检波器只负责"这一帧的
//! RMS 功率是多少"，它必须是**对称**平均，否则读数依赖波形（§3.2）。
//! 起振/释放是**增益**的弹道，住在第 ⑤ 级，与检波器的窗口解耦。
//! 这样"电平读数"与"弹道时间"各自都是单一口径，判据可以分别对账。
//!
//! ## 1. 为什么是 RMS 检波而不是峰值检波
//!
//! 两者都在本仓库的合法选择里（任务书把"RMS vs peak"列为设计维度之一）。
//! 选 RMS 的理由是**可验证性**：
//!
//! | 输入（幅度 `A`） | 峰值检波稳态 | RMS 检波稳态 |
//! | :--- | :--- | :--- |
//! | 正弦 | 与 `τ·fs` 的比值有关，且在 `A` 与 `0.637·A` 之间**带纹波** | 精确 `A/√2` |
//! | 阶跃（直流） | `A` | `A` |
//! | 静音 | 0 | 0 |
//!
//! 峰值检波配一阶低通，稳态值取决于波形与时间常数的比值（全波整流的均值是
//! `2A/π ≈ 0.637A`，纹波按 `2f` 衰减）。RMS 检波的稳态对正弦是**精确**的
//! `A/√2`，因此"实测增益衰减"可以直接对着静态曲线的算术去比，差值来源只有
//! 一处（见 §4）。判据要能算清账，这是首要条件。
//!
//! ## 2. 立体声联动用 `max(l², r²)`，不用 `(l² + r²)/2`
//!
//! `max` 有两个性质：
//!
//! 1. **单声道安全**：信号只在左声道（`r = 0`）时读数与居中时**相同**；
//!    `(l² + r²)/2` 会低估 3 dB。
//! 2. **联动**：两声道共享一个增益，声像不被拉开；反相信号（`l = −r`）也测得到。
//!
//! ## 3. 两个时间口径：检波窗口 `detector_s` 与增益弹道 `attack_s`/`release_s`
//!
//! 一阶低通 `y += α·(x − y)`、`α = 1 − exp(−1/(τ·fs))` 的阶跃响应是
//! `y(t) = target·(1 − e^(−t/τ))`。**这一句只对线性域成立**，因此本模块把
//! 两级平滑都放在线性域：第 ② 级在**均方**（线性功率）域，第 ⑤ 级在
//! **线性增益**域 —— 见 §3.1 与 §3.2 的两条实测教训。
//!
//! 三个参数都是 `τ`（秒，时间常数），不是 10%–90% 上升时间：
//!
//! | 参数 | 平滑对象 | 域 | 口径 |
//! | :--- | :--- | :--- | :--- |
//! | [`CompressorParams::detector_s`] | 均方 `ms` | 线性功率 | `t = τ` ⇒ 到达目标功率的 63.2% |
//! | [`CompressorParams::attack_s`] | 增益 `g` | 线性增益（`dB_to_gain` 之后不是线性了，见 §3.2） | 增益向**更小**走时用 |
//! | [`CompressorParams::release_s`] | 增益 `g` | 同上 | 增益向**更大**（回 1.0）走时用 |
//!
//! 因为两级都在线性域，`t = τ` 一律是 **63.2%**，"距稳态 1 dB"一律是
//! **1.585·τ**（`1 − e^(−t/τ) = 10^(−1/10) = 0.7943` ⇒ `t = τ·ln(1/(1−0.7943))`）。
//! 本模块的判据用这两个口径，读数与参数直接可比。
//!
//! ### 3.1 为什么**不**在 dB 域平滑（实测教训一）
//!
//! 第一版实现把 `level_db` 本身做一阶低通。它在静音处**爬得极慢**：
//! `level_db` 从 −120 dBFS 出发，`α = 2.08e-3`，前几步的读数实测是
//! `−119.750 → −119.501 → −119.252 → −119.004`，即每样本约 `0.25 dB`。
//! 原因是 dB 域的阶跃响应不是指数：`−120 + 114·(1 − e^(−t/τ))` 在起点附近的
//! 斜率是 `114/τ` 而不是 `6/τ`，于是"起振比标称值慢约 5 倍"。
//! 均方域没有这个问题。
//!
//! ### 3.2 为什么检波器**不**用非对称的起振/释放（实测教训二）
//!
//! 第二版实现把 `attack_s` / `release_s` 用作**均方**上升/下降的两个系数。
//! 它对直流是对的（实测 `0.5` 直流 ⇒ 均方 `0.24999642` ≈ 0.25），
//! 但对振荡信号**系统性高估**：实测 `A = 0.5`、1 kHz 正弦的均方收敛到
//! **`0.20361449`**，而它的真值是 `A²/2 = 0.125` —— 功率高出 **1.63 倍**
//! （电平 +2.16 dB）。原因是"快起振 + 慢释放"就是一个**准峰值检波器**：
//! 慢释放会把前半个周期的峰值保持到后半个周期。这个偏差**依赖波形与频率**
//! （直流 1.63 倍、方波约 1 倍），算术无法对账。
//!
//! 因此检波器改用**对称**平均（`α_det`，上升与下降同一个系数）。对称一阶低通
//! 的无偏性可以直接算：对周期输入 `x`，稳态满足
//! `E[ms] = E[max(l², r²)]`，与频率无关（残差只有被 `α_det` 衰减的 2f 纹波）。
//! 起振/释放改住到第 ⑤ 级的**增益**弹道上，与检波窗口解耦。
//!
//! ### 3.3 第 ⑤ 级为什么仍在线性域做
//!
//! 增益弹道的目标是第 ④ 级的 `gain_db`（dB）。若直接对 dB 做低通，
//! 会重复 §3.1 的问题（静音处目标 `−120 dB`，dB 域斜率被放大 114/9 ≈ 12.7 倍）。
//! 因此第 ⑤ 级改为对**线性增益** `g = db_to_gain(target_gain_db)` 做一阶低通，
//! 再取 `20·log10(g)`。这样 `t = τ` 仍是 63.2%（在**幅度**意义上），
//! 而静音附近的目标是 `db_to_gain(−120) = 0.0`，没有 dB 域的斜率放大。
//!
//! ⚠ **登记（已知偏差）**：线性增益域的一阶低通在 `g` 接近 0 时，
//! `20·log10(g)` 的 dB 轨迹不是纯指数。所以"增益的起振/释放"在
//! **深压缩**（`g < 0.1`，即 > 20 dB 衰减）时的 dB 读数会比标称 `τ` 略慢。
//! 本模块的判据全部在 ≤ 9 dB 衰减（`g ≥ 0.35`）的范围内测，那里 dB 偏差
//! 已在容差内（见 `attack_and_release_land_on_the_declared_gain_ballistics`）。
//!
//! ### 3.4 第 ② 级为什么是"真 RMS"
//!
//! 对称一阶低通是均值估计器：`E[ms] → E[max(l², r²)]`。对幅度 `A` 的正弦，
//! `E[max(l², r²)] = A²·E[sin²] = A²/2` ⇒ 电平 `10·log10(A²/2) = 20·log10(A/√2)`，
//! 即**真 RMS dBFS**。对直流 `v` 它是 `20·log10|v|`。两个读数都可用手算对账。
//! 残余的 2f 纹波幅度是 `α_det/√(4 − 4α_det + α_det²)` 量级：`τ_det = 5 ms`
//! @48 kHz 时 `α_det = 4.16e-3`，1 kHz 正弦的纹波约 `2.1e-3`（≈ ±0.009 dB）。
//!
//!//! ## 4. 静态曲线（软膝）：阈值 / 比率 / 拐点宽度的确切公式
//!
//! 记 `x` = 输入电平（dBFS）、`T` = [`CompressorParams::threshold_db`]、
//! `R` = [`CompressorParams::ratio`]、`W` = [`CompressorParams::knee_db`]、
//! `o = x − T`（超阈量）：
//!
//! ```text
//! o ≤ −W/2                 ⇒ y = x                                  （膝下，透明）
//! −W/2 < o < +W/2          ⇒ y = x + (1/R − 1)·(o + W/2)² / (2W)     （膝内，二次插值）
//! o ≥ +W/2                 ⇒ y = T + o/R                            （膝上，硬比率）
//! 增益（dB，负 = 衰减）    ⇒ gain_db = y − x
//! ```
//!
//! 三段在 `o = ±W/2` 处**连续**（膝内式在 `o = −W/2` 处等于 `x`、在 `o = +W/2`
//! 处等于 `T + W/(2R)`），且膝内式在 `o = −W/2` 处斜率为 0 ⇒ 阈值处没有折角。
//! 这是 Reiss & McPherson《Audio Effects》的软膝压缩器曲线，属教科书口径。
//! `W = 0`（硬膝）走单独的整数比较分支，避免 `/(2W)` 除零。
//!
//! **两个精确点**（判据据此建立）：
//!
//! - 膝上且 `R → ∞` 时 `gain_db → −o`，即输出电平被钉在 `T`（这是"限制器"的极限）；
//! - 膝上时 `gain_db = (1/R − 1)·o`，与 `T` 无关 ⇒ 增益衰减只依赖**超阈量**与比率。
//!
//! ## 5. 与块切分的关系（[ARCH-DET-001] 的"固定 128 块长"）
//!
//! 本器件**没有**前视缓冲、**没有**延迟线，全部弹道状态只有**两个标量**
//! （`mean_square` 与 `gain_lin`；`level_db` 与 `gain_db` 都是它们的纯函数）。
//! 每个样本只前向依赖上一个样本，
//! 因此 `process_stereo` / `process_mono` 的调用次数与切分方式**不改变任何输出**。
//!
//! ⚠ 这是**构造性**的性质，不是近似：判据 `chunking_does_not_change_output`
//! 对 1 000 个样本按 1 / 3 / 7 / 128 / 999 / 1000 六种切分跑同一输入，
//! 要求输出**逐位相同**。
//! ⚠ 与 `yeban-engine` 的前视限制器（33 帧延迟、`LOOKAHEAD_SAMPLES`）**不同**：
//! 那个器件有延迟并入了 PDC。本器件延迟为 0，见
//! [`Compressor::latency_samples`]。
//!
//! ## 6. 数值边界（⛔ 不许 NaN / Inf）
//!
//! | 输入 | 处理 | 输出 |
//! | :--- | :--- | :--- |
//! | `NaN` 样本 | 归零（与 `yeban-engine` 混音链的 `nan_to_zero` 同口径） | 有限 |
//! | `±∞` 样本 | 归零（`∞² = ∞` 会污染检波器状态） | 有限 |
//! | 0（静音） | 均方 `ms` 钳到 [`POWER_FLOOR`] = `10^−12` ⇒ 电平 = [`MIN_LEVEL_DB`] | 0 |
//! | 超幅（如 `4.0` = +12.04 dBFS） | 走膝上分支，`gain_db = (1/R−1)·o` | 有限 |
//! | `gain_db = −∞`（比率极端） | `db_to_gain` 在 `≤ −120 dB` 处返回 `0.0` | 0，非 NaN |
//! | 参数为 `NaN`/`∞` | [`CompressorParams::sanitised`] 在设置时钳到合法域 | 有限 |
//! | `\|x\| > 2.1e37` **且** makeup > 0 dB | 乘积溢出 ⇒ `output_sample` 归零 | 0 |
//!
//! ⚠ 前两条说的是**写回调用方缓冲**的那一步。只把清洗后的值喂给检波器不够：
//! 检波器干净了，缓冲里却还是原来的 `NaN`。同类的两个器件都写回清洗后的值
//! （[`crate::limiter::Limiter::process_stereo`] 写 `nan_to_zero` 的结果、
//! [`crate::channel_strip::ChannelStrip::process_stereo`] 写
//! [`crate::meter::sanitize_sample`] 的结果），本器件此前是那条表里的例外。
//!
//! [定理] **输出恒为有限数**。证明（每一步的取值域都写出来）：
//!
//! 1. [`finite_or_zero`] ⇒ `l`、`r` 有限；`ms_in = max(l², r²)` 有限且 `≥ 0`。
//! 2. 均方递推 `ms = ms_prev + α_det·(ms_in − ms_prev)`，`α_det ∈ (0, 1)`
//!    （[`one_pole_alpha`] 的 `τ ≥ `[`MIN_TIME_S`]` > 0、`fs ≥ `[`crate::MIN_SAMPLE_RATE`]`），
//!    两个操作数有限 ⇒ `ms` 有限；本步另有 `is_finite` 兜底。而且
//!    `ms_prev = 0` 时 `ms = α_det·ms_in ≥ 0`，`ms_prev > 0` 时它是两个非负数的
//!    凸组合 ⇒ **`ms ≥ 0` 恒成立**（判据 `mean_square_never_leaves_its_domain`）。
//! 3. `level_db = 10·log10(max(ms, `[`POWER_FLOOR`]`))`：实参 `≥ 10^−12`
//!    ⇒ 结果 `≥ −120`，有限。
//! 4. [`gain_db_for`] 是三段分段函数；硬膝分支不需要 `W`，软膝分支的分母
//!    `2W > 0`（该分支只在 `W > 0` 时可达）；`T`、`R` 有限 ⇒ `gain_db` 有限且 `≤ 0`。
//! 5. `db_to_gain(gain_db)` 对任何有限输入返回 `[0, 1]` 内的有限数；增益递推的
//!    结果再经 `.clamp(0.0, 1.0)` ⇒ **`gain_lin ∈ [0, 1]` 是构造性的**；
//!    `makeup_gain ∈ [10^−1.2, 10^1.2]`（`makeup_db` 先经 [`CompressorParams::sanitised`]）
//!    ⇒ 每一步返回的 `gain_lin · makeup_gain` **有限**。
//! 6. **写回**走 `output_sample`：它对乘积再取一次 `finite_or_zero` ⇒
//!    写进缓冲的样本**恒有限**（`NaN`/`±∞` 的输入样本与溢出的乘积都落在这一条里）。
//!    第 5 步的界在这里用来解释**为什么这一步是必要的**：`gain ≤ 10^1.2`，
//!    所以 `|x| > 2.1e37` 的**有限**输入也能让乘积溢出。
//!
//! 判据 `hostile_samples_never_escape_into_the_state`、
//! `a_full_scale_square_wave_never_escapes_the_bound`、
//! `mean_square_never_leaves_its_domain` 与
//! `hostile_blocks_never_write_a_non_finite_sample` 对该证明做反证法检查。
//!
//! ## 7. 实时安全（[ARCH-RT-001] / `MUST-GATE-001`）
//!
//! [`Compressor`] 是**纯标量状态**（`Copy`、无 `Vec`、无 `Box`），
//! [`Compressor::new`] 与 [`Compressor::set_params`] 里没有分配，逐样本路径
//! （`process_gain`）里没有 `Vec`/`Box`/`String`/`format!`/`println!`/锁/`exp`。
//! `α` 与 `exp` 只在参数设置时算一次（与 [`crate::smoothing`] 同一纪律）；
//! 逐样本路径只有两处比较、一次 `log10`、一次 `exp2`（[`crate::math::db_to_gain`]）
//! 与两次乘法；`log2`（[`crate::math::gain_to_db`]）只在出现新的最小增益时跑一次
//! （统计用），以及在 [`Compressor::gain_db`] 被调用方显式读取时跑一次。
//!
//! 块 API 的**写回**（`output_sample`）每个样本各多一次 `is_finite` 分支。
//! 它不加分配、不加锁、不做 I/O ——
//! 运行期由 `crates/yeban-dsp/tests/compressor_rt_zero_alloc.rs` 的
//! `allocations == 0 && deallocations == 0` 读数覆盖（那块判据走的正是
//! [`Compressor::process_stereo`] 与 [`Compressor::process_mono`]）。
//!
//! ## 8. 移植源（核实结论，⛔ 不是猜测）
//!
//! 本机取不到现成的动态范围压缩器实现。核实依据：
//!
//! - `grep -rn 'compress\|Compress\|Compressor' crates/ --include=*.rs` 的命中
//!   **全部**是三类别的东西：文件压缩（`yeban-render/src/als.rs` 的 `flate2::Compression`、
//!   `yeban-model` 的 `UnsupportedCompression`、SHA-256 的 `compress(&block)`）、
//!   以及一个**界面标签**（`yeban-app/src/scene.rs:110` 的设备名常量 `"Compressor"`）。
//!   没有任何一条是音频动态范围压缩。
//! - `grep -rn 'compress\|Compressor\|压缩' docs/ --include=*.md` 的命中同样是
//!   ZIP/deflate 与"工程文件体积压缩"。规范里**没有**压缩器的算法要求。
//! - `docs/ledger/engine-mix-notes.md:470` 明确登记："只有四极梯形低通
//!   （`LadderFilter`）；高通/带通/EQ/**压缩未接**" ⇒ 既有代码里也没有。
//! - 最接近的既有实现是 `yeban-engine/src/mixer.rs` 的 `BusLimiter`
//!   （前视 33 帧 + 立即攻击 + 速率上限释放 + 软膝天花板）。它是**限制器**，
//!   比率是 `∞`、没有阈值以下的比率段、也没有可配置起振时间，**不是**压缩器。
//!   本模块与它的共同点只有"dB 域静态曲线 + 一阶弹道"这一层约定；
//!   本模块**没有**移植它的代码（它在另一个 crate，本票不碰）。
//! - `signalsmith-stretch` 是弹性拉伸库，不含压缩器。
//!
//! 结论：静态曲线取自上述教科书口径，弹道与检波器按本模块 §1–§3 的设计写。
//! 本机**没有** NeuroNote 或任何其它参考实现可引（⛔ 不猜）。

use crate::math::{db_to_gain, sanitise_sample_rate};

/// 电平下限（dBFS）。低于此值的输入按静音处理。
///
/// `−120 dBFS` 与 [`crate::math::db_to_gain`] 的截断点同口径（该函数在
/// `≤ −120 dB` 处返回 `0.0`）。它由 [`POWER_FLOOR`] 派生：
/// `10·log10(10^−12) = −120`。
pub const MIN_LEVEL_DB: f32 = -120.0;

/// 检波器均方的下限（线性功率，无量纲）。
///
/// `10^−12` 正是 `−120 dBFS`。**这条钳位是"状态里永不出现 `−∞`"的实现本体**：
/// 均方域递推（[`Compressor::process_gain`] 的第 ② 步）只接受 `≥` 本值的输入，
/// 因此后面的 `log10` 实参恒 `≥ 10^−12`，`level_db` 恒有限。
/// 用均方域而不是 dB 域做钳位，还带来一个性质：`ms = 0` 出发时
/// `ms' = α·ms_in ≥ 0`，即**均方域自己就维持在 `[0, ∞)`**，钳位只是兜底。
pub const POWER_FLOOR: f32 = 1.0e-12;

/// 阈值合法域的上界（dBFS）。
///
/// 取 `+24`：超过它的阈值等于"永不压缩"，且 `+24 dBFS` 已在任何浮点信号
/// 之上留足余量。
pub const MAX_THRESHOLD_DB: f32 = 24.0;

/// 比率上界。`1000:1` 之上与 `∞:1`（限制器）在 `f32` 上已无实际差别。
pub const MAX_RATIO: f32 = 1_000.0;

/// 拐点（软膝）宽度上界（dB）。`24 dB` 已覆盖"能听见拐点"的全部用法。
pub const MAX_KNEE_DB: f32 = 24.0;

/// 起振/释放时间常数的下界（秒）。`0.1 ms` 在 48 kHz 下是 4.8 个样本，
/// 再短就等于关闭弹道（且会让 `α` 逼近 1）。
pub const MIN_TIME_S: f32 = 0.000_1;

/// 起振/释放时间常数的上界（秒）。
pub const MAX_TIME_S: f32 = 10.0;

/// makeup（补偿增益）的合法域（dB）。负值合法（允许用压缩器做衰减）。
pub const MAX_MAKEUP_DB: f32 = 24.0;

/// 检波器平均窗口时间常数的默认值（秒）。
///
/// `5 ms` 在 48 kHz 下是 240 个样本。选它的理由：它是"看不见 200 Hz 以下的
/// 检波纹波"与"不拖慢 10 ms 级起振"之间的常用折中。它由
/// [`CompressorParams::DEFAULT`] 使用，并在 [`CompressorParams::sanitised`]
/// 里与起振/释放受同一个合法域约束。
pub const DEFAULT_DETECTOR_S: f32 = 0.005;

/// 压缩器参数。
///
/// 全部字段是 `f32`；单位在字段名里写明（`_db` = dB、`_s` = 秒、`ratio` = 无量纲）。
/// 非法值**不会 panic**：它们经 [`CompressorParams::sanitised`] 钳到合法域，
/// 该函数在 [`Compressor::new`] 与 [`Compressor::set_params`] 里各调用一次。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompressorParams {
    /// 阈值（dBFS）。电平低于它 ⇒ 增益 0 dB。
    pub threshold_db: f32,
    /// 比率 `R ≥ 1`（`4.0` = 4:1）。`1.0` ⇒ 完全透明（`gain_db` 恒为 0）。
    pub ratio: f32,
    /// 软膝宽度（dB）。`0.0` ⇒ 硬膝（在阈值处一个折角）。
    pub knee_db: f32,
    /// 检波器平均窗口的时间常数 `τ`（秒）。**对称**平均，见模块注释 §3.2 / §3.4。
    ///
    /// 它决定"多快能看清当前 RMS"，与起振/释放无关。太短 ⇒ 低频会被检波器
    /// 自身的纹波调制（抽吸）；太长 ⇒ 检波器跟不上瞬态，起振被它拖住。
    /// 默认 5 ms。
    pub detector_s: f32,
    /// 起振时间常数 `τ`（秒）。见模块注释 §3 / §3.3。
    pub attack_s: f32,
    /// 释放时间常数 `τ`（秒）。见模块注释 §3。
    pub release_s: f32,
    /// makeup 补偿增益（dB），在压缩增益**之后**相乘（顺序见模块注释 §5 与 §1）。
    pub makeup_db: f32,
}

impl CompressorParams {
    /// 默认参数：阈值 −12 dBFS、比率 4:1、软膝 6 dB、检波 5 ms、起振 10 ms、
    /// 释放 100 ms、makeup 0 dB。
    ///
    /// **为什么是这一组**：本仓库的规范、ADR 与既有代码**都没有**规定压缩器的默认
    /// 参数（核实过程见模块注释 §8）。这组是数字压缩器的教科书中位值
    /// （Reiss & McPherson 的软膝压缩器示例即 −12 dBFS / 4:1 / 10 ms / 100 ms），
    /// 选用它的理由是**可手算验证**：稳态增益衰减 `= (1 − 1/R)·(x − T)`
    /// `= 0.75·(x + 12) dB`，判据可以直接对账。
    pub const DEFAULT: Self = Self {
        threshold_db: -12.0,
        ratio: 4.0,
        knee_db: 6.0,
        detector_s: DEFAULT_DETECTOR_S,
        attack_s: 0.010,
        release_s: 0.100,
        makeup_db: 0.0,
    };

    /// 返回把每个字段钳到合法域后的副本。**全定义**：任何输入（含 `NaN`/`∞`）都有返回值。
    ///
    /// | 字段 | 合法域 | 低于下界 | 高于上界 | `NaN` |
    /// | :--- | :--- | :--- | :--- | :--- |
    /// | `threshold_db` | `[`[`MIN_LEVEL_DB`]`, `[`MAX_THRESHOLD_DB`]`]` | 下界 | 上界 | **下界** |
    /// | `ratio` | `[1, `[`MAX_RATIO`]`]` | `1` | 上界 | **`1`** |
    /// | `knee_db` | `[0, `[`MAX_KNEE_DB`]`]` | `0` | 上界 | **`0`** |
    /// | `detector_s` / `attack_s` / `release_s` | `[`[`MIN_TIME_S`]`, `[`MAX_TIME_S`]`]` | 下界 | 上界 | **下界** |
    /// | `makeup_db` | `[−`[`MAX_MAKEUP_DB`]`, `+`[`MAX_MAKEUP_DB`]`]` | 下界 | 上界 | **下界** |
    ///
    /// ⚠ `NaN` 一律归到**下界**（不是上界）。`f32::clamp` 对 `NaN` 是**恒等**
    /// （`NaN.clamp(a, b) == NaN`，因为它的实现在两个比较失败时返回 `self`），
    /// 所以单靠 `clamp` 会漏一个 `NaN` 进实时路径。这里每个字段都经
    /// [`clamp_low`]：它先判 `is_finite`，非有限输入直接取该字段的**上界或下界**
    /// （见上表）。选下界而不是上界，是因为"归到下界"在下述每个字段上都是
    /// **保守**的：阈值最低、比率 1（透明）、拐点 0（硬膝）、时间常数最短。
    /// 这条选择是**声明的**，不是浮点边界行为的副作用
    /// （判据 `sanitised_clamps_every_field_into_its_documented_domain` 钉死）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            threshold_db: clamp_low(self.threshold_db, MIN_LEVEL_DB, MAX_THRESHOLD_DB),
            ratio: clamp_low(self.ratio, 1.0, MAX_RATIO),
            knee_db: clamp_low(self.knee_db, 0.0, MAX_KNEE_DB),
            detector_s: clamp_low(self.detector_s, MIN_TIME_S, MAX_TIME_S),
            attack_s: clamp_low(self.attack_s, MIN_TIME_S, MAX_TIME_S),
            release_s: clamp_low(self.release_s, MIN_TIME_S, MAX_TIME_S),
            makeup_db: clamp_low(self.makeup_db, -MAX_MAKEUP_DB, MAX_MAKEUP_DB),
        }
    }
}

impl Default for CompressorParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 静态曲线：给定**输入电平**（dBFS）与参数，返回**输出电平**（dBFS）。纯函数。
///
/// 公式与三段的分界见模块注释 §4。`params` 会先经
/// [`CompressorParams::sanitised`]，因此本函数对任何输入都是全定义的。
///
/// 这是"给定输入与参数 ⇒ 期望电平"的静态参照：实时路径
/// [`Compressor::process_gain`] 用的是 [`gain_db_for`]，两者对同一个
/// `(level_db, params)` 必须给出 `gain_db_for == output_db_for − level_db`。
/// 判据 `static_curve_matches_the_closed_form_on_a_grid` 钉住这条一致性。
#[must_use]
pub fn output_db_for(level_db: f32, params: CompressorParams) -> f32 {
    let p = params.sanitised();
    if !level_db.is_finite() {
        // 静音（−∞）与非法值都归到电平下限：膝下 ⇒ 透明。
        return MIN_LEVEL_DB;
    }
    let level_db = level_db.max(MIN_LEVEL_DB);
    let over = level_db - p.threshold_db;
    if p.knee_db <= 0.0 {
        // 硬膝：整数比较，不需要除法。
        return if over <= 0.0 {
            level_db
        } else {
            p.threshold_db + over / p.ratio
        };
    }
    let half = p.knee_db * 0.5;
    if over <= -half {
        level_db
    } else if over < half {
        let shifted = over + half;
        level_db + (1.0 / p.ratio - 1.0) * shifted * shifted / (2.0 * p.knee_db)
    } else {
        p.threshold_db + over / p.ratio
    }
}

/// 静态曲线：给定**输入电平**（dBFS）与参数，返回**增益**（dB，负值 = 衰减）。纯函数。
///
/// 恒等式：`gain_db_for(x, p) == output_db_for(x, p) − x`（`x ≥ `[`MIN_LEVEL_DB`]`）。
/// 这就是模块注释 §4 的 `gain_db = y − x`，实现上直接用解析式（不做两次 log）。
#[must_use]
pub fn gain_db_for(level_db: f32, params: CompressorParams) -> f32 {
    let p = params.sanitised();
    if !level_db.is_finite() {
        return 0.0;
    }
    let level_db = level_db.max(MIN_LEVEL_DB);
    let over = level_db - p.threshold_db;
    if p.knee_db <= 0.0 {
        return if over <= 0.0 {
            0.0
        } else {
            over / p.ratio - over
        };
    }
    let half = p.knee_db * 0.5;
    if over <= -half {
        0.0
    } else if over < half {
        let shifted = over + half;
        (1.0 / p.ratio - 1.0) * shifted * shifted / (2.0 * p.knee_db)
    } else {
        over / p.ratio - over
    }
}

/// 一阶低通的 `α`：`α = 1 − exp(−1/(τ·fs))`。
///
/// 与 [`crate::smoothing`] 同一纪律：`exp` **只在这里算一次**（参数设置时），
/// 逐样本路径只有一次乘加。`sample_rate` 经 [`sanitise_sample_rate`] 钳制，
/// `time_s` 经 [`MIN_TIME_S`] 钳制 ⇒ `τ·fs > 0` 恒成立，`α` 恒在 `(0, 1)`。
#[must_use]
fn one_pole_alpha(time_s: f32, sample_rate: f32) -> f32 {
    let sample_rate = sanitise_sample_rate(sample_rate);
    let time_s = if time_s.is_finite() {
        time_s.clamp(MIN_TIME_S, MAX_TIME_S)
    } else {
        MIN_TIME_S
    };
    1.0 - libm::expf(-1.0 / (time_s * sample_rate))
}

/// [`one_pole_alpha`] 的**纯 Rust 参照实现**，只用于判据（不在实时路径上）。
///
/// 用 `exp2` 而不是 `exp`：`exp(x) = exp2(x · log2(e))`。判据用它把
/// `α` 的两个独立算式互相对账，这样"`α` 算错了"会变红，而"`exp` 的
/// 最后一位不同"不会（容差见判据）。
#[cfg(test)]
#[must_use]
fn one_pole_alpha_reference(time_s: f32, sample_rate: f32) -> f32 {
    const LOG2_E: f32 = core::f32::consts::LOG2_E;
    let sample_rate = sanitise_sample_rate(sample_rate);
    let time_s = time_s.clamp(MIN_TIME_S, MAX_TIME_S);
    1.0 - (-(LOG2_E / (time_s * sample_rate))).exp2()
}

/// 把手里的样本归到有限值：`NaN` 与 `±∞` ⇒ `0.0`。
///
/// 与 `yeban-engine` 混音链的 `nan_to_zero` 的区别只有一条：那个保留 `±∞`
/// （因为限制器的上界证明需要它），本器件把 `±∞` 也归零——`∞² = ∞` 会
/// 污染检波器状态，而检波器没有像限制器那样的"窗口峰值"兜底。
#[inline]
#[must_use]
fn finite_or_zero(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

/// 计算**写回调用方缓冲**的那一个样本：`input · gain`，乘积非有限时归零。
///
/// 这是模块注释 §6 那条"输出恒有限"在**块 API** 上的落点。**一次**清洗管住两个来源：
///
/// 1. **非有限的输入样本**：`NaN` / `±∞` ⇒ 乘积非有限 ⇒ `0.0`。
///    只把清洗后的值喂给检波器是**不够**的 —— 那样算出来的增益虽然有限，
///    写回缓冲的却仍是原样本，器件于是把上游的数值事故原样交给了下游。
///    同类的两个器件都**不**把原样本写回：[`crate::limiter::Limiter::process_stereo`]
///    把 `nan_to_zero` 之后的值写进环形缓冲，
///    [`crate::channel_strip::ChannelStrip::process_stereo`] 把
///    `sanitize_sample` 之后的值写回切片。本器件此前是那条表里的例外。
/// 2. **乘积溢出**：`gain` 的合法上限是
///    `db_to_gain(`[`MAX_MAKEUP_DB`]`) = 10^(24/20) ≈ 15.85`，因此
///    `|input| > f32::MAX / 15.85 ≈ 2.1e37` 的**有限**输入乘上它仍会溢出成 `±∞`。
///
/// `gain` 由 [`Compressor::process_gain`] 返回，它恒有限（`gain_lin` 钳在
/// `[0, 1]`、`makeup_gain` 由钳过的 dB 值算出），所以**只清洗乘积**就够。
/// ⚠ 实测：把输入**单独**先清洗一次（`finite_or_zero(finite_or_zero(input) * gain)`）
/// **没有任何判据会变红** —— 那两个式子在 `gain` 有限的全部取值上相等
/// （`NaN · g = NaN`、`±∞ · g = ±∞`，两者都被外层归零），因此本实现不做那次
/// 不可观测的冗余清洗。这条按"没红的注入要报出来"登记。
///
/// 对**有限**输入且乘积有限的样本，本函数逐位恒等（[`finite_or_zero`] 对有限值
/// 返回同一个值）⇒ 既有输出一个字不改。判据
/// `finite_block_inputs_are_bit_identical_to_input_times_gain` 对 `±0.0`／
/// 次正规数／`f32::MAX`／`f32::MIN` 逐位钉住这一条。
#[inline]
#[must_use]
fn output_sample(input: f32, gain: f32) -> f32 {
    finite_or_zero(input * gain)
}

/// 钳到 `[low, high]`，且**非有限输入一律归到 `low`**。
///
/// 与 `f32::clamp` 的差别是本函数存在的**唯一**理由：`clamp` 对 `NaN` 是恒等
/// （`NaN.clamp(a, b) == NaN`），于是 `NaN` 会穿过参数钳制进入实时路径。
/// 这里先判 `is_finite`，`NaN` 与 `±∞` 都取 `low`。
///
/// 前提：`low <= high` 且两者有限。本模块的调用点全部满足（5 组常量）。
#[inline]
#[must_use]
fn clamp_low(value: f32, low: f32, high: f32) -> f32 {
    if value.is_finite() {
        value.clamp(low, high)
    } else {
        low
    }
}

/// 前馈式立体声联动压缩器。全部状态是**标量**，`Copy`，无堆分配 [ARCH-RT-001]。
///
/// ```
/// use yeban_dsp::compressor::{Compressor, CompressorParams};
///
/// let mut comp = Compressor::new(CompressorParams::DEFAULT, 48_000.0);
/// assert_eq!(comp.latency_samples(), 0);
///
/// // 膝下 ⇒ 增益 0 dB ⇒ 输出与输入逐位相同。
/// let mut buf = [0.1f32; 128];
/// comp.process_mono(&mut buf);
/// assert!(buf.iter().all(|s| (*s - 0.1).abs() < 1e-6));
///
/// // 膝上 ⇒ 增益为负，且输出**永远**不超过输入（压缩只能衰减）。
/// let mut loud = [4.0f32; 128];
/// comp.process_mono(&mut loud);
/// assert!(comp.gain_db() < 0.0);
/// assert!(loud.iter().all(|s| *s <= 4.0));
/// // 稳态读数由 `a_known_sine_…` 与 `over_full_scale_input_stays_finite`
/// // 两条判据钉住（这里只跑 128 帧，起振还没走完）。
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Compressor {
    /// 钳到合法域的参数。逐样本路径从这里读阈值/比率/拐点/makeup（只读）。
    params: CompressorParams,
    sample_rate: f32,
    /// 检波器平均系数（对称，模块注释 §3.2）。
    alpha_detector: f32,
    /// 增益弹道系数（增益向更小走）。
    alpha_attack: f32,
    /// 增益弹道系数（增益向更大走）。
    alpha_release: f32,
    /// 光滑后的输入**均方**（线性功率，`≥` [`POWER_FLOOR`]）。弹道状态在这里。
    mean_square: f32,
    /// 下拐点以下的安全功率阈值（`10^((threshold - knee/2)/10) * 0.999`）。
    /// `mean_square <= knee_low_power` 时静态曲线恒为 `0 dB`（线性目标恒 `1.0`），
    /// 逐样本路径直接跳过 `log10f` 与 `exp2f`。
    knee_low_power: f32,
    /// 本帧的压缩增益（线性，`[0, 1]`）。**弹道状态在这一级**。
    ///
    /// dB 读数（[`Self::gain_db`]）由它**按需**派生（`gain_to_db` 的 `log2`
    /// 只在 getter 里跑，不在逐样本路径上）。旧实现曾在这里存一份每样本
    /// 更新的 `gain_db: f32`，那是逐样本一次 `log2` 的来源，已删除。
    gain_lin: f32,
    /// 全程出现过的**最小**线性增益（`≤ 1`）。`max_reduction_db` 由它派生：
    /// `-gain_to_db(x)` 关于 `x` 单调递减 ⇒
    /// `max(-gain_db) = -gain_to_db(min_gain_lin)`，逐样本只需一次比较。
    min_gain_lin: f32,
    /// makeup 的线性增益，由 `params.makeup_db` 派生（构造期算好）。
    makeup_gain: f32,
    /// 全程出现过的最大增益衰减（dB，`≥ 0`）＝ `-gain_to_db(min_gain_lin)`。
    max_reduction_db: f32,
    /// 被压过的样本数（`gain_lin < 1` 的样本）。
    reductions: u64,
    /// 已处理样本数（按声道计）。
    processed: u64,
}

impl Compressor {
    /// 建一个压缩器。参数经 [`CompressorParams::sanitised`] 钳制。
    ///
    /// **调用时机**：控制面（非实时路径）。它可以分配（本实现不分配），
    /// 但 [ARCH-RT-001] 只约束逐样本路径。
    #[must_use]
    pub fn new(params: CompressorParams, sample_rate: f32) -> Self {
        let params = params.sanitised();
        let sample_rate = sanitise_sample_rate(sample_rate);
        let knee_low_db = params.threshold_db - params.knee_db * 0.5;
        let knee_low_power = libm::powf(10.0, knee_low_db / 10.0) * 0.999;
        Self {
            params,
            sample_rate,
            alpha_detector: one_pole_alpha(params.detector_s, sample_rate),
            alpha_attack: one_pole_alpha(params.attack_s, sample_rate),
            alpha_release: one_pole_alpha(params.release_s, sample_rate),
            mean_square: 0.0,
            knee_low_power,
            gain_lin: 1.0,
            min_gain_lin: 1.0,
            makeup_gain: db_to_gain(params.makeup_db),
            max_reduction_db: 0.0,
            reductions: 0,
            processed: 0,
        }
    }

    /// 换参数。参数经 [`CompressorParams::sanitised`] 钳制；`α` 在这里重算（`exp` **不在**逐样本路径上）。
    ///
    /// ⚠ **弹道状态不重置**：`mean_square` / `level_db` / `gain_lin` 保持原值，
    /// 因此换阈值时不会出现阶跃。若新阈值低于当前 `level_db`，均方仍按原轨迹演化，
    /// 增益随之在**释放**时间常数内爬回 0（增益由均方**唯一**决定）。
    /// ⚠ makeup 是**立即**生效的乘数（没有 ramp）。实时改 makeup 会产生阶跃；
    /// 需要无爆音地推 makeup 时，应把平滑放在调用方（例如
    /// [`crate::smoothing::ParamSmoother`]），或按模块注释 §5 的纪律只在
    /// 块边界改参数。这条限制是**登记项**，不是遗漏。
    pub fn set_params(&mut self, params: CompressorParams) {
        self.params = params.sanitised();
        self.alpha_detector = one_pole_alpha(self.params.detector_s, self.sample_rate);
        self.alpha_attack = one_pole_alpha(self.params.attack_s, self.sample_rate);
        self.alpha_release = one_pole_alpha(self.params.release_s, self.sample_rate);
        let knee_low_db = self.params.threshold_db - self.params.knee_db * 0.5;
        self.knee_low_power = libm::powf(10.0, knee_low_db / 10.0) * 0.999;
        self.makeup_gain = db_to_gain(self.params.makeup_db);
    }

    /// 换采样率并重算 `α`。**实时路径**上允许调用（无分配、无 `exp` 之外的调用）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sanitise_sample_rate(sample_rate);
        self.alpha_detector = one_pole_alpha(self.params.detector_s, self.sample_rate);
        self.alpha_attack = one_pole_alpha(self.params.attack_s, self.sample_rate);
        self.alpha_release = one_pole_alpha(self.params.release_s, self.sample_rate);
    }

    /// 检波功率已归底且增益回归单位（静音输入下输出与内部状态均不再变化）。
    #[inline]
    pub(crate) fn is_idle_silent(&self) -> bool {
        self.mean_square <= POWER_FLOOR && self.gain_lin == 1.0
    }

    /// 清空弹道状态与统计（`mean_square` 回到 0、`level_db` 回到 [`MIN_LEVEL_DB`]、
    /// `gain_lin` 回到 1（⇒ [`Self::gain_db`] 回到 0 dB）。
    pub fn reset(&mut self) {
        self.mean_square = 0.0;
        self.gain_lin = 1.0;
        self.min_gain_lin = 1.0;
        self.max_reduction_db = 0.0;
        self.reductions = 0;
        self.processed = 0;
    }

    /// 当前参数（已钳到合法域）。
    #[must_use]
    pub const fn params(&self) -> CompressorParams {
        self.params
    }

    /// 当前采样率（Hz）。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// **延迟 = 0 样本**。本器件没有前视缓冲与延迟线，因此不进 PDC 表。
    ///
    /// ⚠ 与 `yeban-engine` 的前视限制器（33 帧）**不同**。这条是本器件的契约。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        0
    }

    /// 光滑后的输入均方估计（线性功率，`≥ 0`）。它是本器件唯一的弹道状态。
    #[must_use]
    pub const fn mean_square(&self) -> f32 {
        self.mean_square
    }

    /// 由 [`Self::mean_square`] 派生的输入电平估计（dBFS，`≥` [`MIN_LEVEL_DB`]）。
    #[must_use]
    pub fn level_db(&self) -> f32 {
        10.0 * libm::log10f(self.mean_square.max(POWER_FLOOR))
    }

    /// 当前**压缩**增益（dB，`≤ 0`）。**不含** makeup。
    ///
    /// 由 [`Self::gain_lin`] **按需**换算（一次 `log2`）；逐样本路径不再为它
    /// 付 `log2`（见 [`Self::process_gain`]）。
    #[must_use]
    pub fn gain_db(&self) -> f32 {
        crate::math::gain_to_db(self.gain_lin)
    }

    /// 当前**总**增益（dB）＝ 压缩增益 + makeup。
    #[must_use]
    pub fn total_gain_db(&self) -> f32 {
        crate::math::gain_to_db(self.gain_lin * self.makeup_gain)
    }

    /// 当前压缩增益的线性值（`0 ≤ g ≤ 1`）。
    #[must_use]
    pub const fn gain_linear(&self) -> f32 {
        self.gain_lin
    }

    /// 当前 makeup 的线性值。
    #[must_use]
    pub const fn makeup_linear(&self) -> f32 {
        self.makeup_gain
    }

    /// 全程最大增益衰减（dB，`≥ 0`）。
    #[must_use]
    pub const fn max_reduction_db(&self) -> f32 {
        self.max_reduction_db
    }

    /// 被压过的样本数（`gain_db < 0` 的样本）。
    #[must_use]
    pub const fn reduction_count(&self) -> u64 {
        self.reductions
    }

    /// 已处理样本数（按**声道**计；立体声块计 2 次）。
    #[must_use]
    pub const fn processed_samples(&self) -> u64 {
        self.processed
    }

    /// 推进检波器与弹道（步骤 ②–⑥），返回该帧的**总线性增益**。
    ///
    /// `ms_in` 是本帧的检波器输入**均方**（`max(l², r²)` 的联动口径，见模块注释 §2）。
    /// 调用方决定它来自哪一路：[`Self::process_gain`] 喂节目信号，
    /// [`Self::process_gain_with_key`] 喂键信号。步骤 ②–⑥ 在此**只写一份**，
    /// 因此两条路径除检波器输入外逐位相同（判据钉住）。
    #[inline]
    fn advance(&mut self, ms_in: f32) -> f32 {
        // ② 检波器平均：**对称**均方域一阶低通（模块注释 §3.2 / §3.4）。
        //    显式累加形式；均方是两个非负数的凸组合 ⇒ 恒 `≥ 0`，永不出现 −∞ / NaN。
        let mean_square = self.mean_square + self.alpha_detector * (ms_in - self.mean_square);
        self.mean_square = if mean_square.is_finite() && mean_square >= f32::MIN_POSITIVE {
            mean_square
        } else {
            0.0
        };

        // ③④⑤ 阈值下拐点以下直接免掉 `log10f` 与 `exp2f`（静态曲线恒为 0 dB ⇒ 目标增益恒 1.0）。
        let ms_clamped = self.mean_square.max(POWER_FLOOR);
        let target_gain = if self.params.ratio <= 1.0 || ms_clamped <= self.knee_low_power {
            1.0
        } else {
            let level_db = 10.0 * libm::log10f(ms_clamped);
            let target_gain_db = gain_db_for(level_db, self.params);
            if target_gain_db == 0.0 {
                1.0
            } else {
                db_to_gain(target_gain_db)
            }
        };
        let alpha_gain = if target_gain < self.gain_lin {
            self.alpha_attack
        } else {
            self.alpha_release
        };
        let gain_lin = self.gain_lin + alpha_gain * (target_gain - self.gain_lin);
        self.gain_lin = if gain_lin.is_finite() {
            let clamped = gain_lin.clamp(0.0, 1.0);
            if target_gain == 1.0 && clamped == self.gain_lin {
                1.0
            } else {
                clamped
            }
        } else {
            0.0
        };
        // 增益衰减统计（`max_reduction_db`）：`-gain_to_db(x)` 关于 `x` 单调递减 ⇒
        // `max(-gain_db) = -gain_to_db(min gain_lin)`。逐样本只需一次比较，
        // `log2` 只在出现**新的最小增益**时跑一次（与旧代码逐样本 `max` 的存值
        // 逐位一致，含 `gain_lin = 0 ⇒ reduction = +inf` 的边界）。
        if self.gain_lin < self.min_gain_lin {
            self.min_gain_lin = self.gain_lin;
            self.max_reduction_db = -crate::math::gain_to_db(self.gain_lin);
        }

        if self.gain_lin < 1.0 {
            self.reductions = self.reductions.saturating_add(1);
        }
        self.processed = self.processed.saturating_add(1);

        // ⑥ 应用：本器件是**逐声道**器件。检波器联动、增益共享，但每个声道
        //    各自乘同一个增益 ⇒ 声像不被拉开（模块注释 §2）。
        self.gain_lin * self.makeup_gain
    }

    /// 推进**一个立体声帧**的检波器与弹道，返回该帧的**总线性增益**——
    /// 但检波器输入取自**键信号**（侧链），而不是正在压缩的那一路。
    ///
    /// 除步骤 ① 的输入来源外，其余与 [`Self::process_gain`] **逐字同**
    /// （共用 [`Self::advance`]）。键信号**不进混音**：返回的增益仍由调用方
    /// 乘到节目信号上（[`crate::channel_strip`] 的键模式与此同口径）。
    /// 键的 `NaN`/`±∞` 同样归零 ⇒ 返回值恒有限。
    #[inline]
    pub fn process_gain_with_key(&mut self, key_left: f32, key_right: f32) -> f32 {
        let kl = finite_or_zero(key_left);
        let kr = finite_or_zero(key_right);

        // ① 检波器：立体声联动，见模块注释 §2——输入是键，不是节目。
        let ms_in = (kl * kl).max(kr * kr);

        self.advance(ms_in)
    }

    /// 推进**一个立体声帧**的检波器与弹道，返回该帧的**总线性增益**。
    ///
    /// ⚠ 这是本器件唯一的逐样本内核。它**只**推进状态并返回 `g`；
    /// 把 `g` 乘到信号上由调用方做（[`Self::process_stereo`] /
    /// [`Self::process_mono`]）。返回 `g` 而不是"压缩后的样本"，是为了让
    /// 立体声与单声道两条路径共用**同一个** `g`，从而逐位一致。
    ///
    /// `NaN`/`±∞` 输入被归零（见 [`finite_or_zero`]）⇒ 返回值恒有限。
    /// **逐样本无分配**：里面只有乘、加、`log10` 与比较；`log2` 只在出现新的
    /// 最小增益时跑一次（[`Self::max_reduction_db`] 的统计用）。
    #[inline]
    pub fn process_gain(&mut self, left: f32, right: f32) -> f32 {
        let l = finite_or_zero(left);
        let r = finite_or_zero(right);

        // ① 检波器：立体声联动，见模块注释 §2。
        let ms_in = (l * l).max(r * r);

        self.advance(ms_in)
    }

    /// 原地处理一个立体声块（两个切片必须等长）。
    ///
    /// - 逐样本**无分配**、无锁、无 I/O、无 `exp`。
    /// - 共享一个增益（立体声联动），因此声像不被拉开。
    /// - 两个切片长度不等时只处理 `min(len)` 个帧（**不 panic**），并返回该帧数。
    /// - 空切片 ⇒ 空操作，返回 0。
    /// - 写回的是 `output_sample` 的结果：`NaN`/`±∞` 的**输入样本**归零、
    ///   乘积溢出也归零 ⇒ **输出缓冲里不会出现非有限值**（模块注释 §6）。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        let frames = left.len().min(right.len());
        if self.mean_square == 0.0
            && self.gain_lin == 1.0
            && left[..frames]
                .iter()
                .zip(right[..frames].iter())
                .all(|(&l, &r)| finite_or_zero(l) == 0.0 && finite_or_zero(r) == 0.0)
        {
            left[..frames].fill(0.0);
            right[..frames].fill(0.0);
            self.processed = self.processed.saturating_add(frames as u64);
            return frames;
        }
        let (left, right) = (&mut left[..frames], &mut right[..frames]);
        for frame in 0..frames {
            let gain = self.process_gain(left[frame], right[frame]);
            left[frame] = output_sample(left[frame], gain);
            right[frame] = output_sample(right[frame], gain);
        }
        // `process_gain` 每帧记 1；立体声帧是**两个**声道 ⇒ 这里补上另一声道。
        // 这样 `processed_samples()` 的口径就是"按声道计"，与 `process_mono` 一致。
        self.processed = self.processed.saturating_add(frames as u64);
        frames
    }

    /// 原地处理一个**单声道**块。
    ///
    /// 检波器按"同一路喂给两个输入"计算 ⇒ `max(l², l²) = l²`，与
    /// [`Self::process_stereo`] 传入两条相同声道时**逐位一致**（判据钉死）。
    ///
    /// 返回处理的样本数（即 `samples.len()`）。逐样本**无分配**。
    /// 写回口径与 [`Self::process_stereo`] 相同（`output_sample`）。
    pub fn process_mono(&mut self, samples: &mut [f32]) -> usize {
        if self.mean_square == 0.0
            && self.gain_lin == 1.0
            && samples.iter().all(|&s| finite_or_zero(s) == 0.0)
        {
            samples.fill(0.0);
            self.processed = self.processed.saturating_add(samples.len() as u64);
            return samples.len();
        }
        for sample in samples.iter_mut() {
            let gain = self.process_gain(*sample, *sample);
            *sample = output_sample(*sample, gain);
        }
        samples.len()
    }
}

impl Default for Compressor {
    /// [`CompressorParams::DEFAULT`] @ 48 kHz。
    fn default() -> Self {
        Self::new(CompressorParams::DEFAULT, 48_000.0)
    }
}
