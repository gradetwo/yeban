# ADR-0050 — 设备参数的**两张表**（dsp 拼写表 ↔ 共享投影）去重：真问题是"级启用推导（`seen`）住哪一层"，四条路线都要动共享投影口径 ⇒ 人类裁决

- **状态**: **Proposed**（待人类批准；⛔ 集成者代签 —— 本票不改任何代码，只把 S2 落地后剩下的
  那半件事**为什么⛔ 不能机械做完**登记成可批可驳的裁决）
- **决定者**: 待人类裁决（集成者提出）
- **关联**: `ADR-0049`（同族"登记现状、⛔ 自行扩面"的写法）、`ADR-0037`（"给了必须被消费"的耦合规则）、
  `ADR-0028`（离线渲染与实时链的**双路一致性**是本项目最贵的不变式）、
  `MODEL-AST-005`／`ARCH-DET-*`（跨机确定性）、`ARCH-RT-*`（实时回调零分配）、
  任务单 `#267`／`#293`／`#304`（这张表的三次扩容，落点全在 `crates/yeban-dsp/src/device_param.rs`）、
  S2 第一片（本票的**前置**，落地 merge `2c0adaa3`，判据 `crates/yeban-engine/tests/device_param_spellings_pinned.rs`）
- **实现落点**: 若批 `D2`／`D3`／`D4`，落点在 `crates/yeban-dsp/src/device_param.rs`
  的拼写表 ＋ `crates/yeban-mix/src/lib.rs` 的共享投影（`InsertProjection::from_devices`、
  `StripProjection::apply` 等，**构造期**代码，⛔ 音频回调内），
  且都要**同时**动常驻判据 `device_param_spellings_pinned.rs` 的 `FROZEN_STRIP`／`FROZEN_CONV_TOTAL`。批 `D1` ⇒ 零代码。

## 背景（先测后改，AGENTS.md §6）

**这个数字在数什么**：单位＝**个拼写**。同一个"旋钮名 → 器件字段"规则，现在**写在两处**，
本票数的是**两处的条目数、以及它们已经相等/不相等的那一半**。

现读（2026-12-06，共享投影落地之后；原 2026-10-29 读数见 git 历史）：

| 表 | 位置 | 通道条 | 混响 | 卷积 |
| --- | --- | --- | --- | --- |
| **dsp 拼写表**（11 张 `SPELLINGS`，唯一权威） | `crates/yeban-dsp/src/device_param.rs`（符号锚点，见下） | **67** | **9** | **8** |
| **共享投影**（`yeban-mix`，唯一一份） | `crates/yeban-mix/src/lib.rs`（`InsertProjection::from_devices`；strip 手写臂，其余读表） | **67** | **9** | **12** |

11 张 `SPELLINGS` 表（符号锚点，`crates/yeban-dsp/src/device_param.rs`）：`StripField::SPELLINGS` 67、`ReverbField::SPELLINGS` 9、`ConvolutionField::SPELLINGS` 8、`DelayField::SPELLINGS` 15、`SampleDelayField::SPELLINGS` 4、`TapeField::SPELLINGS` 20、`LimiterField::SPELLINGS` 5、`ClipperField::SPELLINGS` 5、`TransientField::SPELLINGS` 2、`CrusherField::SPELLINGS` 3、`NoiseField::SPELLINGS` 5（合计 143）。

- 唯一的已知差集 = 共享投影额外认 **4** 个 **IR 形状键**（`conv_ir_decay_s`／`conv_ir_decay`／`conv_ir_seed`／`conv_ir_stereo`），
  它们**不是**落点（IR 形状在构造期烘焙、⛔ 不可自动化）⇒ 判据把它们登记成
  `IR_SHAPE_NAMES: [&str; 4]`（`device_param_spellings_pinned.rs:32`），并写死"除此以外⛔ 任何差集都算红"。
- **钳制面已经共用**：共享投影收尾走 `ChannelStripParams::sanitised`（`yeban-mix` 的 `InsertProjection::from_devices` 内；strip 一支现读 `lib.rs:250`），
  而 dsp 表的 `sanitised_output_gain_db` 文档明写"任务单 `#267` 起它只是
  [`StripField::sanitise`] 的一个特例（⛔ 不是第二套钳制）"
  ⇒ **本票⛔ 关心数值口径**，那半边 S2 已经合上。

⇒ **名字面已经相等、并被一条常驻判据钉住**。还留着的是两条**没被钉住**的轴：

1. **"名字 → 目标字段"的映射**：判据比的是**臂的左侧**（模式里的字符串字面量集合），
   ⛔ 比臂体右侧。所以"`threshold_db` 两边都认"是钉住的，"`threshold_db` 两边写进**同一个字段**"
   今天**只靠人读**。
2. **"级启用推导"在 dsp 表里没有对应物**：共享投影需要知道**哪些级被写过**
   （`StripProjection::eq.seen` / `filter_seen` / `compressor_seen`，`yeban-mix/src/lib.rs` 的 `StripProjection`，现读 `:326-352`；
   EQ 还要逐频点存 `Option<f32>`，`StripEq` 现读 `:339-352`），而 `StripField::store` 的签名是
   `store(self, params: &mut ChannelStripParams, value: f32)`（`device_param.rs` 的 `StripField::store`）—— **写进一份带默认值的结构体**，
   结构里⛔ "没被写过"这个状态。

## 为什么⛔ 机械替换（三条硬约束，全部现读）

1. **"沉默地启用一条平坦 EQ 会改变输出"** —— `insert.rs:66-72`（模块文档 §4.1）引
   `crates/yeban-dsp/src/channel_strip.rs` 的**实测**：平坦 EQ 仍有 `4.566e-5` 末位舍入、
   `20 kHz` 低通仍有增益 ⇒ 共享投影的口径是"**只有写出了该级旋钮的设备才启用该级**"。
   共享表只给"名字→字段"，⛔ 给"这一级被写过吗"。⇒ 把 `apply` 换成 `StripField::from_name` + `store`
   的那一刻，`seen` 只能从"字段 != 默认值"猜，而该推法已被 `insert.rs` 的 `seen` 口径测试明文排除
   （混响 `:999`／`:1023`、卷积 `:1175`／`:1205`："写一个**恰好等于默认值**的旋钮仍然算一台混响／卷积混响"）。
   需要承接的状态现读有三处：`StripProjection`（`yeban-mix/src/lib.rs:326`，含 `filter_seen:328`／`compressor_seen:329`）
   与 `StripEq:339`（`seen: bool` 在 `:340`，十个字段全是 `Option<f32>`）。
2. **C0 判据把"不认识的名字"变成可听事实** —— `insert.rs:109-124`（§4.3）：
   `crates/yeban-engine/tests/compressor_insert.rs:130-131` 用一台带
   `("reverb_mix", 0.3)` 与 `("filter_cutoff_hz", 800.0)` 的"弄不懂的效果器"断言
   **与没有设备链的工程逐字节相同**；实测"把 `filter_cutoff_hz` 收作别名"会让 C0 变红
   （指纹 `11503627533076961125` ≠ `7952998718812303221`）。⇒ 任何"以共享表为准去扩共享投影"的写法，
   都必须先回答**这个名字要不要继续不认**，而共享表面⛔ 承载"故意不认"这一状态。
   ⚠ 顺带第三条**行号漂移**实例：§4.3 原文的夹具行号已漂移，现读在 **`:130-131`**
   （同型于 `ADR-0004` 写 `project.rs:1673-1676`、现读为 `:3131-3134` 的 `contains_key(&folder_id)` 校验）
   ⇒ 口径不变：**按号取文前先 grep 特征串**。
3. **去重的收益侧只有映射（上面第 1 条轴），⛔ 音频字节** —— 拼写表与共享投影现在**已经被钉成同名集**；
   合并真正的收益是把"写进同一字段"从**人读**升级为**机械**。这是一次**架构整洁性**换
   **共享投影两条口径的重述风险**的交易 ⇒ 属产品/架构裁决，⛔ Agent 自行划算。

## 四条可选路线（⛔ 本票不建议任何一条）

- **D1｜不去重，改钉第二条轴**（零结构改动）：保留两张表，把常驻判据从"臂左侧名字集合相等"
  扩成"**名字 → 规范字段**相等"—— 具体形态：给 dsp 表加一个纯查询
  `StripField::target_field(self) -> &'static str`（返回如 `"compressor.threshold_db"`），
  共享投影侧**同一提交里**为每个臂人工标注 `// pin: compressor.threshold_db`，判据比对两侧的标注表。
  ⚠ 代价：新增一层**注释即证据**的口径（注释漂了会红 ⇒ 这正是目的）。收益：两条轴都钉住，
  共享投影语义一行⛔ 动。
- **D2｜给共享表加"层级"元数据**：`StripField` 增 `level()`（`Gain`/`Eq`/`Filter`/`Compressor`），
  共享投影的 `apply` 改为 `from_name → store`，`seen` 由 `level()` 推导。
  ⚠ 要把 §4.3 的"故意不认"表达出来（表里得加"仅离线可认"这一档），否则共享投影⛔ 不再是投影、
  而是**被 dsp 表覆盖**——那是听感变更。
- **D3｜共享投影改成集合式**（`BTreeMap<StripField, f32>` 存"写过的字段"）：
  `seen` = 集合非空、级启用 = 该级有无成员 ⇒ 语义**精确**保留，名字表唯一。
  ⚠ 落在**构造期**（`yeban_mix::InsertProjection::from_devices`，控制线程、允许分配），
  所以⛔ 撞实时红线；但会改变 `StripProjection` 的迭代顺序依赖（`BTreeMap` 按字段序 ⇒ 与今天的
  臂顺序**同结果吗**？要实测：今天的臂对同一字段重复写是"后写覆盖"，集合式必须显式裁决覆盖顺序）。
- **D4｜把整张投影搬进 dsp**（含 `seen`/级启用推导），实时与离线都调同一个投影器：
  最彻底，也最贵 —— dsp 要承接 §4.1/§4.3 两条**共享投影侧裁决**。注：`yeban-render`
  的静态投影已不存在——离线侧现委托唯一的共享投影（`yeban_mix::InsertProjection::from_devices`），
  "两套投影是否本来就该相同"的前提已由共享落地回答，⛔ 再作独立第三张表排队。
  ⚠ 搬之前仍要先有一份"dsp 是否应承接 `seen` 推导"的答案（本票⛔ 假定应承接，也⛔ 假定不应）。

## 闭环与判据

- 无论批哪条，`device_param_spellings_pinned.rs` 的 `FROZEN_STRIP = 67`（`:40`）与
  `FROZEN_CONV_TOTAL = 12`（`:41`）都会变 ⇒ **该判据按设计变红**是预期的，实现片必须**同时**更新棘轮读数并在报文里说明来源，
  ⛔ 悄悄放宽（`AGENTS.md` §6.3 第 4 条：判据名没出现＝没跑到，红/绿都要逐名读）。
- C0（`compressor_insert.rs:130-131` 那条逐字节断言）是任何 `D2`／`D4` 的**第一道闸**：
  实现片必须先证明它仍绿，⛔ 改它的期望值（§4.3 的裁决原文："本票不修改它的期望值"）。

## 影响面

- 代码：⛔ 本票 0 行（纯设计登记）。
- 契约：批 `D2`/`D3`/`D4` ⇒ `ADR-0028` 的双路一致性叙事要重新表述一遍（离线/实时共用一个投影器）；
  批 `D1` ⇒ 只动判据与注释面。
- 队列位置：这是 S2 的**正片**。"第三张表"（`yeban-render` 侧的静态投影）的前提已删——
  离线侧现委托唯一的共享投影，⛔ 再作独立一张表排队。
