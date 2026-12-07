# ADR-0007 — 红线 6 的发行特性措辞分写为两句（`asio` 与其余六个不同类）

- **状态**：**Accepted**（2026-10-15 由人类责任人裁决，选项"分两句写"）
- **相关**：`AGENTS.md` §2 红线 6、`crates/yeban-plugin-host` 的 `[MUST-GATE-013]`、
  `scripts/guards/policy_check.py` 的 `FORBIDDEN_DEFAULT_FEATURES`、台账 R513 起、R590–R591

## 背景

红线 6 原文用**同一句**禁止六个特性默认开启：

> 官方默认 release 构建中严禁默认开启 `mcp-http`、`ui-mcp`、`asio`、`experimental-vst3`、
> `experimental-als-export` 或 `experimental-logic-export`，上述特性仅限在特定开发或测试配置中按需开启

但这六个的**实况不同**（实测）：

| 类 | 特性 | 实况 |
| :--- | :--- | :--- |
| 甲 | `mcp-http`／`ui-mcp-http`／`experimental-als-export`／`experimental-logic-export`／`experimental-logic-import` | **已定义**（各 `Cargo.toml` 有该 feature），且**确实默认关闭**（`ui-mcp` 仅为历史/潜在别名，非实际产品特性） |
| 乙 | **`asio`** | ⚠ **在任何 `Cargo.toml` 里都**尚未定义****；而 `crates/yeban-plugin-host` 的头注释（`[MUST-GATE-013]`）把它表述为**硬禁止**：「仓库内绝不允许出现 Steinberg ASIO SDK 头文件或专有代码」 |
| 丙 | `experimental-vst3` | ⚠ **尚未定义**；属**将来**的特性 |

⇒ 即：原句把「**永不定义**」（乙）与「**将来定义**」（丙）与「**已定义且默认关**」（甲）
写成了同一句。

## 裁决

**把红线 6 分写为两句**：

1. 前**六个**特性：**已定义／将来定义**，一旦定义即**严禁进默认**，仅在显式开发/测试配置中开启；
2. **`asio` 属另一类**：仓库内**绝不允许**出现 Steinberg ASIO SDK 头文件或专有代码 ⇒ **该特性不定义、不引入**。

## 依据

- **`[MUST-GATE-013]`**（`crates/yeban-plugin-host/src/lib.rs:44`）逐字把 ASIO 表述为**硬禁止**，
  而非"将来会有的 feature" —— 红线 6 原句与它**语义不一致**。
- 实测：`asio` 与 `experimental-vst3` **都不在任何 `Cargo.toml` 里**（`grep` 证据）。
- 机械防线**已就位**：`policy_check.py:90` 的 `FORBIDDEN_DEFAULT_FEATURES` **按名预留**两者 ⇒
  「一旦定义就禁入 `default`」这条已经能机械判；故本次只是**措辞澄清**，⛔ **不是新增约束**。

## 代价

- ⚠ **红线 6 从"一条"变成"一条 + 一段说明"** ⇒ 略长；⭐ 换来的是"永不定义"与"将来定义"**不再混同**。
- ✅ **该限度已于 2026-10-15 闭合**：新增守卫 **`G16`**。
- 🔴 **`G16` 已废除（Wang 2026-11-23 裁决，T-FIX-137）**：`G16` 禁止定义
  `experimental-vst3`，但 `experimental-vst3` 是把实验性 VST3 宿主挡在正式版外的
  **唯一隔离手段**；`yeban-render` / `yeban-mcp` / `yeban-app` 无条件依赖
  `yeban-plugin-host`，于是「禁定义」与「宿主必须隔离」在规范上自相矛盾（M3-D2，P0）。
  裁决：**直接废除 `G16` 的限制，不保留**。守卫本体已从 `policy_check.py` 删除；
  G 编号**不重排**（`G17`–`G21` 保持原号），自检改钉为除 `G16` 外的 20 条。
  ⚠ 本 ADR 其余部分（`asio` 永不定义、红线 6 分两句）**不受本次裁决影响**。
- ✅ 本次**措辞分写未改任何守卫逻辑**，⛔ 未新增约束 ⇒ 对 CI 判决**无影响**。

## 推翻方式

人类改判时**更新本文件**（⛔ 不另开一份），并按新裁决改写 `AGENTS.md` §2 红线 6。
