> **时效声明**：本文是基线 `495f9102` 时点的历史快照，**不是当前规范**。活尖端 `190ebe9c` 实测：顶层具名 29 字段（`unknown_fields` 为 flatten 兜底，不计具名）、schema 28 属性、Track 22 字段，
> 且 `tracks.*` 漏的 3 字段已补进 `schemas/project.schema.json`；架构文档伪代码同步（删顶层 `pan_law` 行）落地于 `ae7262aea`，而非 `5a02a39e` 时点。请以当前实现与契约为准。

# 工程文件（`.yeban`）序列化字段 ⇔ docs 一致性审计

> 工作线：`line/audit-project-doc-consistency`（基线 `main` `495f9102a9b147e8a13491ba856740e61cd60730`）
> 性质：**只审计、不改代码、不编译**。本文件即交付物：逐条事实 + 可立线 issue 规格。
> 判定对象：`crates/yeban-model/src/project.rs`（`YebanProjectV1` 及其嵌套结构）
> ⇔ `schemas/project.schema.json`（机器可读契约）⇔ `docs/**` 的活文档。

---

## 0. 一句话结论

**顶层 25 个键、5 个可选键、版本兼容口径三项全对；漂移集中在两处：契约 `tracks.*` 属性表漏了 3 个真实字段，架构文档的 `YebanProjectV1` 伪代码还停在"版本 3 + 顶层 `pan_law`"的旧形态。** 另有 1 个"有写通路、全文档 0 提及"的字段（`tune_offset_cents`）和 3 处文档自述与实现不符。

---

## 1. 已核对通过（先说没问题的，避免把"审计"读成"只找茬"）

| 核对项 | 代码事实 | 契约事实 | 结论 |
| :-- | :-- | :-- | :-- |
| 顶层字段集合 | `YebanProjectV1` 29 个具名字段（30 个 `pub`，其一为 `unknown_fields` `#[serde(flatten)]` 兜底，不计具名；`project.rs:2731-2899`） | `properties` 28 个键 | **差 1 项**：`markers` 仅在代码，不在 schema；其余 28 项逐名对应 |
| 顶层必需性 | 无 `#[serde(default)]` 的 20 个 | 根 `required` 20 键 | **一一对应** |
| 顶层可选性 | 有 `serde(default)` 的 9 个具名字段：`author`／`license`／`attribution`／`key_signature`／`markers`／`track_order`／`take_groups`／`embedded_samples`／`lyrics` | 根 `properties - required` 为 8 个（同名单去 `markers`） | **代码 9 个、schema 8 个**：`markers` 不在 schema，见上行 |
| `audio_config` | 4 字段（`sample_rate`/`block_size`/`bit_depth`/`pan_law`）全必需 | `required` 4，无 `default` | **一致** |
| `metadata` | `description`/`tags` 有 `serde(default)`；两个时间戳必需 | `required` 仅两个时间戳 | **一致** |
| `transport` | 代码 9 字段：3 必需（`metronome_enabled`／`count_in_bars`／`launch_quantization`）+ 6 默认（`metronome_volume`／`punch_in_tick`／`punch_out_tick`／`cycle_start_tick`／`cycle_end_tick`／`playhead_ticks`；`project.rs:465-523`） | `properties` 6 个，`required` 3（与代码 3 必需同名） | **差 3 项**：schema 未声明 `metronome_volume`／`cycle_start_tick`／`cycle_end_tick`（同类 schema 覆盖缺口，本单只刷新数值，不另修 schema） |
| `routing_graph` | `nodes`/`edges` 全必需 | `required` 2 | **一致** |
| `sections[*]` / `scenes[*]` | `sections` 仅 `color` 为 `Option` + skip；`scenes` 三项可选：`color`／`tempo`／`slots`（`SceneV3`，`project.rs:2358-2385`） | 二者均不在顶层 `required`；`scenes` schema required 仅 `id`／`name` | **一致** |
| `clip_pool[*]` | `id`/`name`/`content` 全必需 | `required` 3 | **一致** |
| `assets[*]` | `frames`/`sample_rate` 为 `Option` + skip，其余 5 个必需 | `required` 5，二者不在其中 | **一致** |
| `automation_lanes[*]` | `target`/`points`/`read_enabled`/`write_mode` 全必需 | `required` 4 | **一致** |
| 版本兼容语义 | `schema_version > READER_SCHEMA_VERSION` ⇒ `SchemaVersionTooNew`；`min_reader_version > READER` ⇒ `ReaderTooOld`；**无迁移路径**（`project.rs:2369-2386`） | — | 与 `docs/ledger/model-no-compat-notes.md` §⑥ 一致 |
| 常量取值 | `SCHEMA_VERSION=1`、`READER_SCHEMA_VERSION=1`、`MIN_READER_VERSION=1`、`writer_version=match option_env!("YEBAN_BUILD_VERSION")`（有构建注入时为 `0.0.1+g<12 位提交短 SHA>`，无 build script 时回退 `env!("CARGO_PKG_VERSION")` 即包版本 `0.0.1`；`project.rs:89-92`） | — | 与 §⑥"版本只用于拒绝"一致 |
| 零触点冻结集 | 产品区去注释后 `.rng_seed`/`.audio_config`/`.playhead_ticks` 命中 **0/0/0**；探针 `.routing_graph` 12、`.macros` 5、`.master_bus_track_id` 1 | — | 与 `tests/field_write_reachability.rs` 的 3 元冻结集（`ZERO_TOUCH_FIELDS`）、下界 12/5/1 一致（**不降**）；`metadata`（T-FIX-2005986）、`solo_safe`（pack66）、`folder_id`（T-FIX-2005608）均已因补写者而移出 |

---

## 2. 发现（按严重度排序，每条都可直接立线）

### F1（高）契约 `tracks.*` 属性表漏 3 个真实序列化字段

- **代码事实**：`TrackV3`（`project.rs:1509`）共 20 个 `pub` 字段，其中 `delay_samples: Option<i32>`（:1542）、`invert_polarity: Option<bool>`（:1552）、`tune_offset_cents: Option<f64>`（:1568）三者都是 `#[serde(default, skip_serializing_if = "Option::is_none")]`，**会被写入器产出、被读取器读回**。
- **契约事实**：`schemas/project.schema.json` 的 `properties.tracks.additionalProperties.properties` 只有 **17** 个键，上述 3 个**一个都不在**。
- **为什么不报错**：该对象未设 `additionalProperties: false`，多出的键合法通过 ⇒ 不会误拒，但 **schema 是"字段清单"唯一机器可读来源**，按 schema 生成的 SDK／校验器／文档会漏掉这三个字段；`delay_samples` 与 `invert_polarity` 还各有消费者（引擎快照、混音面），漏记会被读成"字段不存在"。
- **issue 规格**：`schema: 补齐 tracks[*] 的 delay_samples / invert_polarity / tune_offset_cents`
  - 范围：只改 `schemas/project.schema.json`（三处 `type` 分别 `integer` / `boolean` / `number`，均**不进** `required`，`description` 写明"缺键=无延时/不反转/无偏移"）。
  - 验收：① `python3 scripts/gates/validate_schemas.py` 绿；② `cargo test -p yeban-model --test schema_ratchet` 9 条判据仍绿（三者都是可选，不得被收进 `required`，否则写入器输出会被判非法）；③ `git diff` 只碰 `schemas/`。
  - 禁改：`crates/**`（本线不改代码）。

### F2（高）`tune_offset_cents`：有写通路、有消费者，全部 197 份 docs **0 提及**

- **代码事实**：字段 `project.rs:1568`；写通路 `SetTrackTune`（`ops.rs:1302-1310`，实写 `:4036`）、MCP `setTrackTune`（`op_schema.rs:888` 明写"写目标音轨的 `tune_offset_cents`（轨级调律偏移）"）、±100 音分钳制（`music.rs:64 TRACK_TUNE_MAX_ABS_CENTS`）、e2e `crates/yeban-mcp/tests/track_tune_e2e.rs`；消费者：引擎快照投影（`snapshot.rs:230/254`）、查询面回读（`notes.rs:15423`）。
- **文档事实**：`docs/**` 197 个 `.md` 全文检索 `tune_offset_cents` **命中 0**；`TrackV3` 其余 19 个字段均至少 3 处提及。
- **影响**：这是**当前唯一一个"可写、影响发声、却没有任何文档"的轨道字段**；接手者只能读代码才知道它存在，且 ADR-0049 的"写面已开放什么"表里也没有它。
- **issue 规格**：`docs: 记录轨级调律偏移 tune_offset_cents（语义/范围/写通路）`
  - 落点：`docs/ledger/app-mixer-notes.md` 或新增 `docs/ledger/track-tune-notes.md`，并在 `docs/adr/ADR-0049-…` 的写面表补一行 `setTrackTune`。
  - 必写四要素：① 单位（音分，`f64`）与绝对值上限（`TRACK_TUNE_MAX_ABS_CENTS = 100`）；② 缺键语义（`None` = 0 音分，`Some(0.0)` 会被规范化回 `None`，见 `ops.rs:4036`）；③ 只作用轨级、不改音符 `pitch`；④ 与工程 `rng_seed` 无关（不引 ADR-0045 的 `melodySeed`）。
  - 验收：文档中字段名与 schema 完全一致；不复制代码实现细节。

### F3（高）架构文档的 `YebanProjectV1` 伪代码是旧形态：版本写成 3、并且**多了一个顶层 `pan_law`**

- **文档事实**：`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:298-310` 的伪代码写
  `schema_version: u32, // 格式主版本 (固定为 3)`、`min_reader_version // 最低兼容读取器版本 (如 3)`、`writer_version // (如 "3.0.0")`，且含一行 **`pub pan_law: PanLaw, // 声相衰减律`**。
- **代码事实**：三个版本常量均为 **1**；`writer_version` 是包版本（当前 `0.0.1`）；**顶层没有 `pan_law`** —— 它住在 `audio_config.pan_law`（`project.rs:355`），且同文件 `:2148` 与 `:345` 明写"没有顶层 `sample_rate`""顶层文档严禁再出现 `sample_rate` 字段"。
- **影响**：这份文档是外部读者理解 `.yeban` 的第一入口，伪代码同时制造两个错误事实（版本 3、顶层 `pan_law`），与同仓库契约、代码、以及本文档自己 `:304` 的注释（"无顶层冗余 sample_rate"）互相打架。
- **issue 规格**：`docs(arch): 修正 YebanProjectV1 伪代码（版本 1 / 去掉顶层 pan_law）`
  - 逐字段对齐 `project.rs:2157-2287`（25 键、顺序不限、可选键注明）；版本示例改 `1` 与 `"0.0.1"`；删除 `pan_law` 行，保留 `audio_config` 的注释。
  - 验收：伪代码字段集与 `YebanProjectV1` 的 `pub` 字段集**逐名相等**（脚本可查）；不引入新的"如 3.x"示例。

### F4（中）`YebanProjectV1` 的文档注释自称"唯一例外 author"，实际有 5 个例外

- **代码事实**：结构体文档注释 `project.rs:2154` 写"**唯一例外**是 `author`"；但同结构内 `key_signature`、`track_order`、`embedded_samples`、`lyrics` 四个字段都带 `#[serde(default)]`（各自都有正当理由：语义默认 + 空表不写出 + 旧工程逐字节不动）。
- **影响**：注释是"缺键会响亮失败"这一严格性承诺的**唯一就地说明**；照它推理的人会以为这 4 个键缺失也必然报错，从而误判一份被截断的文件。
- **issue 规格**：`docs(model): 修正 YebanProjectV1 的必需性注释（author + 4 个 skip-discipline 例外）`
  - 只改注释，给出"5 个例外"名单，并说明四者属"空值即语义默认 + 不写出"这一族，与 `author` 的"自由文本空串"不同族。
  - 验收：注释名单与 `serde(default)` 实点逐一对应；`cargo doc` 无新警告（本线不编译，交给承接线）。

### F5（中）`schema-ratchet` 常设说明头部的"最终形态"数字已过期

- **文档事实**：`docs/ledger/schema-ratchet-notes.md:17-18` 以"**对着最终形态**"的口径钉死 `schemas/project.schema.json` sha256 `5eb3362a…`、根 `required` **18 键**。
- **代码事实**：当前 `sha256 = d6e2369a25229305d4bd855c36c543a05c0844d21cf11344ab0edfb599dac718`，根 `required` **20 键**（可选 5 键：`author`/`embedded_samples`/`key_signature`/`lyrics`/`track_order`）。
- **影响**：该文件是"契约⇔实现必需性"棘轮的**说明书**；头部数字与现实不符会让接手者以为棘轮判据在判另一份契约（判据本身读文件、不受影响，所以是文档问题而非判据问题 —— 这一点要写清，避免误升级为 CI 故障）。
- **issue 规格**：`docs(ledger): schema-ratchet notes 改为"随 main 实时核实"，不再钉 sha/18`
  - 二选一：① 删掉具体 sha 与"18 键"，改为给出复核命令（`sha256sum schemas/project.schema.json` + 从 `required` 计数）；② 更新到当前 sha/20 键，并注明"数字随 main 变动，每轮以命令为准"。
  - 验收：文中不再出现无法复现的"最终形态"断言。

### F6（中）"顶层严禁 `sample_rate`"只是写入侧保证，读取侧会静默接受

- **文档事实**：`project.rs:345`"顶层文档**严禁**再出现 `sample_rate` 字段"、`:2148`"**没有**顶层 `sample_rate`"；`ADR-0049` 亦以此为前提（`project.rs:2479-2491` 的常驻测试）。
- **代码事实**：`YebanProjectV1` **未加** `#[serde(deny_unknown_fields)]`（全文件仅 `:868` 的 `AutomationValueDomain` 用了它）；`serde_json::from_value` 会**静默忽略**手改文件里的顶层 `sample_rate`／`pan_law`。现有常驻测试只证明"默认工程**序列化输出**不含该键"，不证明"读取会拒绝"。
- **影响**：口径二义。文档读者以为"出现即失败"，实际是"出现即忽略"，且被忽略的可能是用户以为生效的采样率设置 —— 静默错误比响亮失败更贵。
- **issue 规格**：`decision: 顶层未知键要不要 deny_unknown_fields`（先裁后改，⛔ 由 agent 直接加）
  - 需要人类裁决：加 `deny_unknown_fields` 会破坏"旧文件/前向兼容"（未来版本新增顶层键 → 旧读取器变拒绝），与 ADR-0001 D43 的"响亮失败"精神一致但与"可演进"冲突。
  - 若裁"不加"：改文档措辞为"本写入器**不产出**顶层 `sample_rate`；读取器**忽略**未知顶层键"。
  - 若裁"加"：需同时评估前向兼容与 `min_reader_version` 语义，并补一条"顶层 `sample_rate` ⇒ 读失败"的判据。
  - 验收：文档与实现二者取一，且有一条判据钉住所选口径。

### F7（低）ADR-0049 的"现读"计数与行号整体过期

- **文档事实**：`ADR-0049` 写 `SELECTORS: [&str; 28]`（`view.rs:36`）、`op_schema.rs` 的 `kind` "共 **53** 个"。
- **代码事实**：现为 `SELECTORS: [&str; 34]`（`view.rs:43`）；`kind("…")` 去重后 **61** 个。
- **性质**：ADR 是**时点证据**，Proposed 状态未变；本条**不建议按"错误"修**，建议在 ADR 头部加一行"本文计数为 `be8e1492` 时点读数，现读以命令为准"，避免后续每轮都当缺陷重报。
- **issue 规格**：`docs(adr): ADR-0049 头部加"时点读数"免责一行`（不动裁决内容、不改状态）。

---

## 3. 明确**不**立线的观察

- `docs/DEVELOPMENT_LEDGER.md`、`docs/ledger/phase-status.md` 里大量"28 项/53 个"等数字属**历史日志**，按仓库惯例应原地保留，⛔ 不回改（回改会破坏审计链）。
- `schemas/project.schema.json` 未给 `author` 的 `default`：schema 层可选 + 代码 `serde(default)` 已一致，补 `default: ""` 只是锦上添花，不单独立线。
- `TrackV3` 的 `automation_lanes` 用自定义 `serde(with = "automation_lane_map")` 序列化成**数组**（JSON 对象键必须是字符串），与 schema 的 `type: array` + `oneOf` 目标形状一致，**不是**漂移。

---

## 4. 复现命令（全部只读）

```bash
# 基线
git rev-parse HEAD            # 495f9102a9b147e8a13491ba856740e61cd60730

# 契约 ⇔ 代码 键集合
python3 -c "
import json
s=json.load(open('schemas/project.schema.json'))
print(len(s['properties']), len(s['required']), sorted(set(s['properties'])-set(s['required'])))
print(sorted(s['properties']['tracks']['additionalProperties']['properties']))
"

# 全 docs 提及计数（0 即 F2）
grep -rn "tune_offset_cents" docs | wc -l

# 契约指纹（对照 F5）
sha256sum schemas/project.schema.json

# 写面探针（对照 §1 最后一行）
grep -c 'kind("' crates/yeban-mcp/src/op_schema.rs
```

---

## 5. 交付边界

- 本文件**只新增一份 notes**；`crates/**`、`schemas/**`、既有 docs **一字未改**。
- 未编译、未跑 `cargo test`：本节点（4 GB / 2 vCPU，无 swap）无法在墙钟内完成 workspace codegen；F1 的验收命令留给承接线在大机执行，本回执如实计 `tests 0/0`。
- 七个 issue 规格均可直接抄成任务单；其中 F6 需要人类裁决（标 `decision:`），F1 必须先于任何"按 schema 生成"的下游工作。
