# ADR-0062 — 磁带饱和（链级饱和器）：参数、位置与 PDC 口径

- **状态**: **Proposed**（待人类批准；本票实现已合入 main：乒乓（ADR-0061）、侧链（ADR-0063）、饱和三项均已落地，原合入顺序句已过期）
- **决定者**: 待人类
- **关联**: `~/workspace/yeban-work/dsp-features-design-20261101.md` §1（设计文档；本 ADR 是它的落地裁决）；
  `ADR-0060`（编号顺延）；`ARCH-PDC-*`（延迟补偿）；`ARCH-DET-*`（确定性）
- **落点**: `crates/yeban-dsp/src/tape.rs`（新器件）＋ `device_param.rs`（`TapeField` 族）＋
  `crates/yeban-render/src/inserts.rs`（离线链）＋ `crates/yeban-engine/src/insert.rs`（实时投影）＋
  `crates/yeban-render/src/automation.rs`（自动化落点）＋ `crates/yeban-mcp/src/effect_params.rs`（MCP 描述）＋
  `crates/yeban-engine/tests/device_param_spellings_pinned.rs`（镜像判据）

## 背景

Nightfall 采样版复盘暴露：本票落地前，采样器轨没有可用的饱和手段（通道条的 `drive` 是滤波器驱动，
只走引擎音源投影，采样器轨不经过；`drive` 也不进链级）。设计文档 §1 给出链级饱和器方案，
本票按建议值实施；实施后链级饱和器覆盖采样器轨（见「决定 · 2」）。

## 决定

### 1. 器件与参数（`§1.2` 表按当前 tape 组补齐，含后续修订）

| 参数 | 拼写（规范／别名） | 范围 | 缺省 | 含义 |
| :--- | :--- | :--- | :--- | :--- |
| 饱和驱动 | `tape_drive` / `saturation_drive` | 0..1 | 0.0 | 曲线 `[pade_tanh(g·(x+asym))/g − pade_tanh(g·asym)/g] / pade_tanh'(g·asym)`（`asym = 0` 时退化为 `pade_tanh(g·x)/g`；见「修订 1」），`g = 1 + 9·drive` |
| 干湿比 | `tape_mix` / `saturation_mix` | 0..1 | 0.0 | 0 = 干路直通 |
| 输出补偿 | `tape_trim_db` / `saturation_trim_db` | −24..+24 dB | 0.0 | 湿路后的补偿增益 |
| 湿路低通 | `tape_hf_hz` / `saturation_hf_hz` | 2000..20000 Hz | 20000 | 一阶低通；≥ 20000 时旁通 |
| 曲线不对称 | `tape_asym` / `saturation_asym` | 0..0.5 | 0.0 | 0 = 对称（纯奇次谐波）；> 0 产生偶次谐波 |
| wow 速率 | `tape_wow_rate_hz` / `saturation_wow_rate_hz` | 0.05..2.0 Hz | 0.5 | 走带慢摆速率；属 P7 调制段 |
| wow 深度 | `tape_wow_depth_ms` / `saturation_wow_depth_ms` | 0..8.0 ms | 0.0 | 延迟峰值偏离；0 = 无 wow |
| flutter 速率 | `tape_flutter_rate_hz` / `saturation_flutter_rate_hz` | 2.0..15.0 Hz | 6.0 | 走带快抖速率；属 P7 调制段 |
| flutter 深度 | `tape_flutter_depth_ms` / `saturation_flutter_depth_ms` | 0..2.0 ms | 0.0 | 延迟峰值偏离；0 = 无 flutter |
| 调制种子 | `tape_seed` / `saturation_seed` | 0..16777215（整数） | 0.0 | 相位与漂移是 `(seed, 帧号)` 的纯函数；同 seed 同输出 |

上表按当前 `crates/yeban-mcp/src/effect_params.rs` 的 tape 组补齐。`§1.2` 原表只有前 4 项；`tape_asym` 是其后“修订 1”，P7 的 wow/flutter/seed 五项是“修订 2”，因此本节按补齐后的表表述，不再沿用原表只有四项的旧标题。

- 裸 `mix` / `drive` **不是**饱和名字（那是通道条的名字；歧义消解由
  `tape_projection_recognises_only_prefixed_spellings` 钉住）。
- 钳制规则**只有一份**：`TapeParams::sanitised()`（`TapeField::sanitise` 与两处投影都读它，
  ⛔ 不复制上下界）。非有限值归**下界**（与 `CompressorParams::sanitised` 同一条裁决，
  因 `f32::clamp` 对 NaN 是恒等）。
- 曲线复用 `math.rs` 的 `pade_tanh`（⛔ 不另写饱和函数）；小信号增益 ≈ 1（与 drive 无关），
  由 `small_signal_gain_is_approximately_one` 钉住。
- 映射系数 `g = 1 + 9·drive` 是设计文档的**建议值**（设计附录的未验证项之一），
  本票按它实施并由测试钉住；若人类要改系数，改一处（`tape.rs`）＋改测试期望。

### 2. 链位置与建成条件

- 位置：离线链**瞬态塑形之后、比特碾碎之前**（粗口径：通道条之后、Freeverb 之前；离线全序见 `InsertRuntime::process`）；实时链**通道条之后、混响之前**（瞬态／碾碎／削波未接实时池，见 §5）。
- 级建成条件：`tape_drive > 0` **且** `tape_mix > 0`；任一缺省 ⇒ **不建器件**，
  ⛔ 不另设 `enabled` 开关。静态 `tape_mix: 0` 时强制实例化位（`force_saturation`，
  与 `#293` 的 `force_reverb` 同一条缝）让块边界泳道有落点。
- 2x 过采样往返固定：`Oversampler2x`，往返延迟 `OS_LATENCY = 31` 采样（`tape.rs` 的
  `latency_samples()`；冲激峰位判据钉住）。
- 湿路一阶低通只作用于湿路（干路不受 `tape_hf_hz` 影响）；磁滞模型 **v1 不做**
  （列 v2；`tape.rs` 模块文档）。

### 3. PDC 口径（唯一事实源）

> ⚠ **部分被 ADR-0078 取代（2026-12-07）**：内置磁带的延迟自 ADR-0078 起**不再写入**模型
> `DeviceDefinition::latency_samples` 声明，改由离线 `track_latencies` 在累加处按参数推导
> （`tape_latency_frames`）。实时路径**也执行**磁带，但实时计划**不补**这笔延迟；声明字段仍是
> 插件／用户器件延迟的唯一事实源。参数、位置与链序不受影响。下文保留原裁决原文，仅作历史口径。

- 磁带级的完整延迟读数 = `latency_samples`（= 31，过采样往返）**加** `modulation_latency_samples`
  （调制中心延迟，未武装时为 0）：离线 `track_latencies` 经 `tape_latency_frames` 读两者之和
  （逐台求和），**这个和只用于离线补偿，⛔ 不回写模型声明**（ADR-0078）。**实时不补这笔延迟**：
  实时执行饱和但不补 31 帧／调制中心延迟；实时计划只认模型声明（磁带声明为 0），离线推导的
  延迟绝不漏进实时计划（判据 `derived_offline_latencies_do_not_leak_into_the_realtime_plan`，
  见 `snapshot.rs`）。
- MCP 描述（`effect_params.rs` 的 TAPE 组 summary）必须写明 31 采样、wow/flutter 另加调制中心
  延迟，以及「离线 `track_latencies` 推导、实时执行但不补、不写 `latency_samples` 声明」这一条，
  与器件实现同值（⛔ 描述与实现各写一套会漂移）。

### 4. 旧工程逐位不变

- 新级缺省恒等：`TapeParams::DEFAULT`（drive 0 / mix 0）⇒ `is_active()` 为假 ⇒
  旧工程的链里**不出现**饱和级；已写饱和参数的旧工程（本票之前不可能存在，
  因名字是新加的）不在此列。
- 链非空判定沿用既有口径：投影里有饱和参数即非空（⛔ 不按 `is_active()` 收窄，
  与混响/卷积同一条规则）；运行态丢不活跃级是运行态的事。

### 5. 原后续项：实时执行（已落地，T-FIX-2005298）

**实时 `rt.rs` 池接线已落地**：`EngineRuntime`／`BranchShare` 已有 `armed_tapes` 表＋`tape_pool`＋
`tape` 划痕缓冲＋快照武装＋一条“strip 之后、reverb 之前”的处理级（`rt.rs` 磁带饱和级；组链同款
入口见该文件 lane 段）。实时监听路径**执行**饱和（离线导出也执行）。
**实时不补 31 帧延迟**：实时侧不补偿磁带 31 帧过采样往返延迟（`rt.rs` 注释）；调制武装时的中心延迟
同样只进离线表。**离线补偿**：离线渲染计划把该延迟计入 `tape_latency_frames`（见 §3）。

## 后果

- 采样器轨已获得链级饱和手段（本票已落地）；`drive` 不再是"采样器轨上写了没反应"的名字
  （MCP 描述写明链级与音源级的区别）。
- 侧链接通后有边且已武装的旧工程导出会变（设计文档的声明义务）—— 本票不涉及侧链，
  该声明随侧链票走。
- 实时监听与离线导出的差异只剩延迟补偿一笔：实时执行饱和但不补 31 帧延迟，离线执行且补偿
  （见 §3、§5）；发布说明如实写这一笔，⛔ 不宣称"全链路延迟已对齐"。

## ⭐ 修订 1：`tape_asym` —— 把丢掉的偶次谐波补回来（本票之后）

> 口径同台账第 278 条：**上文原文一字未删**，本节只**追加**并点名被修订的那一条。

**被修订的是**「决定 · 1. 曲线与信号模型」里 `y_sat = pade_tanh(g · x) / g` 的那一条，
以及「后果」里对"奇次谐波"的隐含假设。

### 问题（如实登记的一处音色缺口）

`pade_tanh` 是**奇函数** ⇒ 展开只有奇次项（3f / 5f / …），**没有任何偶次分量**。
磁带"暖"的听感主要来自 **2f**；只有奇次的饱和听上去更"硬"、更像过载而不是磁带。
这一点在本票的 v1 里是明确登记的局限（"饱和从离线链搬进工程时丢掉了 5% 偶次"）。

### 决定

新增参数 **`tape_asym`**（别名 `saturation_asym`，域 `[0, 0.5]`，缺省 `0`），
曲线改成**沿 x 轴平移**的形式：

```text
y_sat = [pade_tanh(g · (x + asym)) / g − pade_tanh(g · asym) / g] / pade_tanh'(g · asym)
```

- **`asym = 0` ⇒ 逐位等于原公式**：`pade_tanh(0) == 0` ⇒ 补偿项恰 `+0.0`，
  而 binary32 下 `a − 0.0` 逐位等于 `a`（含 `a == −0.0`），且工作点斜率恰 `1.0`
  ⇒ 归一化除以 `1.0` 亦逐位恒等 ⇒ 旧工程输出不变；
- **减掉常量是必须的**：不减则 `x = 0` 输出 `pade_tanh(g·asym)/g ≠ 0`，
  整条链带上 DC，下游限幅器要为它让余量（判据 `asym_keeps_silence_silent` 钉住）；
- **不加任何状态、不加延迟**：仍然一次 `pade_tanh` 调用 ＋ 一次减法 ＋ 一次归一化乘法，
  PDC 仍是 31 采样 ⇒ 不影响既有 `latency_samples` 声明。

### 代价（如实登记）

- **小信号增益下降** `pade_tanh'(g·asym)`（`drive = 0.06`、`asym = 0.3` 时 **−1.61 dB**，
  复算：`g = 1.54`，`g·asym = 0.462`，斜率 `0.831`）⇒ **已自动补偿**（`#347`）：曲线除以
  工作点斜率 `pade_tanh'(g·asym)`（`tape.rs` 的 `normalise = 1.0 / slope`），小信号增益恒 `1`；
  `tape_trim_db` 只作作者的手动配平，不再承担补偿。原“不自动补偿”的说法已过期：归一化只把增益
  拉回 `1`，不改谐波结构，两个旋钮仍正交。
- 奇次也会变（工作点离开零点的直接后果）：实测 `asym = 0.3` 时 3f 从 `3.37e-2`
  降到 `2.71e-2`（**−1.9 dB**），而 2f 从 `1.27e-6` 升到 `6.08e-2`（**＋93.6 dB**）
  ⇒ 判据钉的是「2f 至少高 20 dB」＋「2f **超过** 3f」（"暖"的机械特征），
  ⛔ 不是"奇次不许动"（那在数学上不成立）。
- `tape_asym` **只在级建成时生效**（`drive > 0` 且 `mix > 0`，见「级建成条件」）——
  曲线是 `tanh(g·x)` 而 `g` 只由 `drive` 决定 ⇒ `drive = 0` 时级本来就不建。
  这是既有建成条件的直接后果，本票**不为它开口子**。

### 判据

`crates/yeban-dsp/src/tape.rs` 的 `asym_creates_the_second_harmonic_that_pade_tanh_cannot`
／`asym_keeps_silence_silent`／`asym_zero_is_the_pre_change_curve`／
`asym_does_not_change_the_small_signal_level`（`#347`：归一化后小信号电平不变），
以及 `crates/yeban-engine/tests/device_param_spellings_pinned.rs` 的行为判据
`the_shared_saturation_recognises_every_dsp_tape_spelling`（遍历 `TapeField::SPELLINGS`
逐名验证被共享饱和投影认下，现读 **20 拼写／10 字段**；`TapeProjection` 只剩该文件
文档头的历史提及，不再是被扫的实现）。

## ⭐ 修订 2：P7 wow/flutter/seed —— 走带调制段的五个参数

> **生效版本**：P7（2026-11-19）。自该修订起，`crates/yeban-mcp/src/effect_params.rs` 的 tape 组为 **10 个规范名 / 20 个拼写**；本节补齐的是 `§1.2` 原表与“修订 1”之后的五个 P7 参数。

P7 给磁带级加入一条**种子化走带调制延迟线**（饱和之后、整段干湿混合一起过），新增五项：

- `tape_wow_rate_hz`（别名 `saturation_wow_rate_hz`）：wow 速率，`0.05..2.0 Hz`，缺省 `0.5`；
- `tape_wow_depth_ms`（别名 `saturation_wow_depth_ms`）：wow 深度，`0..8.0 ms`，缺省 `0.0`；
- `tape_flutter_rate_hz`（别名 `saturation_flutter_rate_hz`）：flutter 速率，`2.0..15.0 Hz`，缺省 `6.0`；
- `tape_flutter_depth_ms`（别名 `saturation_flutter_depth_ms`）：flutter 深度，`0..2.0 ms`，缺省 `0.0`；
- `tape_seed`（别名 `saturation_seed`）：调制种子，`0..16777215` 的整数，缺省 `0.0`。

行为口径：wow/flutter 任一深度 `> 0` ⇒ 调制段接入，并在 2x 过采样往返延迟之外再增加中心延迟；两个深度全为 `0` ⇒ 调制段不存在、输出逐位等于接入前且不增加延迟。相位与漂移都是 `(seed, 帧号)` 的纯函数，同 seed 同渲染逐位一致，不携带运行期 PRNG 状态。它们与 `tape_drive` / `tape_mix` 的建成条件无关，但级不建成时整段都不执行。

本节只补文档账：实现落点仍以 `crates/yeban-dsp/src/tape.rs` 与 `crates/yeban-mcp/src/effect_params.rs` 为准；不改变 DSP 参数与契约。
