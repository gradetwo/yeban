# 设备参数计数现读条目（2026-11-29）

> 来源：T-FIX-1574 审计 F6（ISS-MX1PT44B-3AABDD）→ T-FIX-1672。
> 本条目只记录 2026-11-29 在基线 `495f9102a9b147e8a13491ba856740e61cd60730`
> （main 尖端）上的实测读数。**历史条目一律不改写**——下表所列过期数字
> 仍留在原处，本条目只登记"现读是多少、旧数错在哪"。

## 现读（2026-11-29，基线 495f9102）

| 表 | 拼写 | 字段/条目 | 核对位置 |
| --- | --- | --- | --- |
| `APPLIED_DEVICE_PARAM_NAMES`（自动化落点名单） | **133** | **81 字段** | `crates/yeban-render/src/automation.rs:1094`（名单本体）；模块注释 `:42` 与判据 `:3792`、`:3857` 均已写 133/81，一致 |
| dsp 合流表（`DeviceParamField` 各族 `SPELLINGS` 之和） | **137** | **83 字段** | `crates/yeban-dsp/src/device_param.rs`（11 张 `SPELLINGS` 表，11 个 `ALL` 表；`DeviceParamField` 枚举 `:1626`，`from_name` `:1674` 起） |
| `effect_params`（MCP 效果器参数表） | **141** | **86 条目** | `crates/yeban-mcp/src/effect_params.rs:1032`（`EFFECT_GROUPS`，15 组 86 条目）；`recognised_names()` `:1076`（条目名 + 别名 = 141） |

## 两张表差 4 拼写的原因（不是误差）

dsp 合流表 137 拼写 vs 自动化名单 133 拼写，差额恰为采样延迟 4 拼写 /
2 字段（`sample_delay_samples` / `sample_delay` /
`sample_delay_invert` / `sample_delay_polarity_invert`）：

- 族内表 `SampleDelayField::SPELLINGS`（4 拼写）与 `ALL`（2 字段）早已存在；
- 但 `DeviceParamField::from_name`（`:1674` 起）未串联该族，自动化名单
  也未收录——即 T-FIX-1574 审计 F1（ISS-MX1PSSNW-4CF051）。
- 修复 T-FIX-1667 已提交（未合入 main）：合入后自动化名单变为
  **137 拼写 / 83 字段**，与 dsp 合流表一致。下一次现读条目以合入后
  的 main 为准重测，不要沿用本条目的 133/81。

## 已过期、留待原处不要改写的记录

| 位置 | 旧数 | 现读 | 说明 |
| --- | --- | --- | --- |
| `docs/adr/ADR-0050-device-param-table-dedup-and-seen-semantics.md:93` | `FROZEN_COUNTS = (41, 6, 11)` | 现行判据 `crates/yeban-engine/tests/device_param_spellings_pinned.rs:60` 已是 `(61, 9, 12, 20)`（四元组；注释写明历次棘轮：通道条 51→53→61、卷积 11→12、混响 6→9、磁带 10→20） | ADR 是历史裁决原文，不改写；棘轮以判据文件为准 |
| 同上 `:29` | `IR_SHAPE_NAMES: [&str; 3]` | 现行判据同文件 `:43` 已是 4 键（`conv_ir_decay_s` / `conv_ir_decay` / `conv_ir_seed` / `conv_ir_stereo`） | 同上 |
| `docs/ledger/feature-alignment.md:153`（G14b 注） | `recognised_names()` "58 个拼写 = 32 规范名 + 26 别名" | 现为 **141 拼写**（86 条目名 + 55 别名） | 2026-10-27 的就地加注原文，不改写 |
| `docs/ledger/phase-status.md:13120` | "`recognised_names().len() = 58` = 32＋26" | 同上，**141** | 历史读数原文，不改写 |
| `docs/DEVELOPMENT_LEDGER.md:15485` | 以 `FROZEN_COUNTS = (41, 6, 11)` 为棘轮 | 现行棘轮 `(61, 9, 12, 20)`，见上 | 历史登记原文，不改写 |
| `docs/ledger/app-zimmer-ui-notes.md:545` 引用的旧模块注释 | "78 个拼写 = 43 个字段" | 现为 **133/81**（自动化名单） | 旧模块注释本身已被更新；此处引文是历史，不改写 |

简报所载历史读数 41/55/78：41 见 ADR-0050 `:93` 的 `FROZEN_COUNTS`
首元，78 见上表末行的旧模块注释；55 为其间的历史中间读数，未在
现行代码与台账中找到逐字出处，本条目不替它背书——三个数一律视为
已被上表"现读"取代的历史值。

## 核对方法

- 拼写数：对名单/表本体做机械计数（正则提取引号内名字去重后计数），
  非人工目测。`recognised_names()` 141 = 86 条目名 + 55 别名；
  `APPLIED` 133 经 `automation.rs:3792` 的求和式
  `61 + 9 + 8 + 15 + 20 + 5 + 5 + 2 + 3 + 5 = 133` 交叉核对一致；
  dsp 137 经 11 张 `SPELLINGS` 表求和交叉核对一致。
- 字段数：`APPLIED` 81 经判据 `:3857`（81 个字段各一条）交叉核对；
  dsp 83 = 11 个 `ALL` 表字段数之和。

## 现读（2026-12-06，基线 b14d4435）

> 来源：T-FIX-2006649（审计 T-AUDIT-20261206-119）。
> 本条目只记录 2026-12-06 在基线 `b14d443548aed0de9d101bf9cca8681e0dfb6722`
> （main 尖端）上的实测读数。**历史条目一律不改写**——上方 2026-11-29
> 条目原封不动，本条目只登记"现读是多少、旧数错在哪"。

| 表 | 拼写 | 字段/条目 | 核对位置 |
| --- | --- | --- | --- |
| `APPLIED_DEVICE_PARAM_NAMES`（自动化落点名单） | **143** | **86 字段** | `crates/yeban-render/src/automation.rs:1097`（名单本体 `:1097–:1258`）；模块注释 `:42` 与判据 `:3864` 均已写 143/86，一致 |
| dsp 合流表（`DeviceParamField` 各族 `SPELLINGS` 之和） | **143** | **86 字段** | `crates/yeban-dsp/src/device_param.rs`（11 张 `SPELLINGS` 表，11 个 `ALL` 表；`DeviceParamField::from_name` `:1708`，已串联采样延迟族 `:1720`） |
| `effect_params`（MCP 效果器参数表） | **147** | **89 条目名 + 58 别名** | `crates/yeban-mcp/src/effect_params.rs:1064`（`EFFECT_GROUPS`，15 组 89 条目）；`recognised_names()` `:1108`（条目名 + 别名 = 147） |

## 本次现读与 2026-11-29 条目的差额（不是误差）

- 自动化名单 133/81 → **143/86**：通道条拼写 61 → 67，加采样延迟 4 拼写 / 2 字段（`sample_delay_samples` / `sample_delay` / `sample_delay_invert` / `sample_delay_polarity_invert`）。判据求和式现为 `67 + 9 + 8 + 15 + 20 + 5 + 5 + 2 + 3 + 5 + 4 = 143`（`automation.rs:3864`）。
- dsp 合流表 137/83 → **143/86**：与自动化名单**已一致**。2026-11-29 条目所记"两张表差 4 拼写"（T-FIX-1574 审计 F1，`from_name` 未串联采样延迟族）已消除：`DeviceParamField::from_name`（`device_param.rs:1720`）现已串联 `SampleDelayField::from_name`。2026-11-29 条目预测的"合入后 137/83"已被后续新增超越，现读以实测为准。
- `recognised_names()` 141 → **147**：条目名 86 → 89，别名 55 → 58（`effect_params.rs:1108` 实测；89 名与 58 别名无重叠）。
- 旧 `FROZEN_COUNTS = (61, 9, 12, 20)` 元组**已不存在**：`crates/yeban-engine/tests/device_param_spellings_pinned.rs` 全文 0 命中，`crates/` 全仓 0 命中。现行棘轮以命名常量为准：`FROZEN_STRIP = 67`（同文件 `:40`，strip 手写臂数）与 `FROZEN_CONV_TOTAL = 12`（同文件 `:41`，卷积 8 标量 + 4 IR 形状）；`:60` 仍是 `fn apply_arm_names`。
- `IR_SHAPE_NAMES` 仍为 **4 键**（`conv_ir_decay_s` / `conv_ir_decay` / `conv_ir_seed` / `conv_ir_stereo`），现行行号 `device_param_spellings_pinned.rs:32`（2026-11-29 条目所引 `:43` 已漂移）。

## 核对方法（本次）

- 全部数字由 `check_t2006649.py`（仓外一次性脚本，未随仓库提交）对开工活尖端 `b14d4435` 机械实测产出（正则提取引号内名字去重后计数，`ALL`/`SPELLINGS` 表逐表求和），非人工目测，未手抄审计数字。
- `APPLIED` 143 经判据 `:3864` 的求和式交叉核对一致；dsp 143 经 11 张 `SPELLINGS` 表求和交叉核对一致；字段 86 经 11 个 `ALL` 表求和交叉核对一致（通道条 35、混响 6、卷积 4、延迟 9、采样延迟 2、磁带 10、限制器 5、削波 5、瞬态 2、碾碎 3、噪声 5）。
- `recognised_names()` 147 = 89 条目名 + 58 别名（`EFFECT_GROUPS` 15 组：通道条 10、EQ 10、滤波 3、动态 7、动态 EQ 5、混响 6、卷积 7、延迟 9、磁带 10、限制器 5、削波 5、采样延迟 2、瞬态 2、碾碎 3、噪声 5）。
