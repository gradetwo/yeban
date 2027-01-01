<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_load_sfz`

> 规范 ID：`MCP-TOOL-EXT-SFZ-LOAD` · 作用域：`app:admin` · 副作用：`session-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

装载 SFZ v2 乐器并返回区域数与会话内 instrumentId。`data.silentRegionCount` 为静音区域数（缺样本 + 内建静音）。样本读不到时 status 仍是 success，但 `warnings[]` 点名 `sfzSamplesUnreadable`（采样器轨没有正弦回退；全部样本读不到时绑轨整轨静音，部分缺层时仅命中缺层样本的区域静音、其余区域照常发声）。解析器非致命降级逐条进 `warnings[]`；CC 门控普查非 0 时点名 `sfzCcGatedSilence`；样本被预算跳过时 `data.sampleTruncation` 记账。含 keyswitch 门控时 `data.keyswitch` 回读映射（range/mapping/downKeys/upKeys/defaultKey）与开机当前层 `currentLayer`，逐区 `regionDetails[].keyswitch` 点名 swLast/swDefault/swRange/swDown/swUp/swPrevious/label（无门控为 null）。23 个 `fil_type` 全部可装载且全部有 DSP 实现（`unsupportedFilterTypes[]` 恒为空）。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `path` | `string` | 是 | —（说明未给） | 磁盘上的 .sfz 文件路径 (空串/目录/不存在 ⇒ `IO_ERROR` 或 `INVALID_PARAMETER_RANGE`; 联集里没有专门的 SFZ 错误码, 且不许发明)。同一份内容已登记 ⇒ 复用登记项, 响应回报**登记时**的路径 (本次路径只用于读文件算内容摘要, 不改变登记项)；约束：≤1024 |
| `sampleHz` | `number` | 否 | `48000.0` | 样本侧采样率 (Hz); 只进报告 (响应里的 `sampleHz` 回显, dryRun 预览同样回显), 本仓不读采样文件、也不计算播放速率比; 缺省 48000。同一份内容已登记 ⇒ 复用登记项, 本次的取值不生效 (回报登记时的值) |
| `maxSampleFiles` | `integer` | 否 | `1024` | 本次装载最多读多少个**不同**样本文件 (去重后); 缺省 1024, `0` = 不限。真实大库一件乐器就有上百份不同样本, 缺省太小会把音区/力度层砍掉 —— 采样器轨没有正弦回退, 砍掉的音区就是数字静音。截断响亮报告 (`sampleTruncation` 记账 + `sfzSampleBudgetTruncated` 警告 + 逐条 `sampleFailures`), 预算在响应 `sampleLimits` 回显 |
| `maxSampleFrames` | `integer` | 否 | `134217728` | 本次装载最多读入多少帧 (所有文件合计, 按**解码后**规模算); 缺省 134217728, `0` = 不限。旧缺省 8000000 帧只够 181 s 单声道, 而 VSCO-2-CE 的 FHornSus 一件就要 1266 万帧 ⇒ 读数 `regions=29 samples=17 silent=12`。缺省于 2026-11-18 升到 2^27 (= 256 MiB 单文件门以 16-bit 单声道计的帧数), 任何过单文件门的文件必过本门, 本门只约束同轨多文件合计 |
| `initialCc` | `object` | 否 | `{}` | 用户初始 CC (控制器号 → 值, 如 `{"1": 64}`): 与文件 `<control> set_ccN` 并入同一张 CC 种子表 (用户值覆盖文件值), 装载时播种。控制器号与值合法域均为 0..=127, 越界响亮拒绝、⛔ 不钳位。给了它时 `data.ccGateCensus` 按生效种子算, 响应回显 `data.initialCc` |
| `lazy` | `boolean` | 否 | `false` | When true, parse SFZ and validate metadata/CC census without eagerly decoding sample PCM frames (default false). |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`session-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
