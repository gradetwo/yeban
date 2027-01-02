<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_edit_automation`

> 规范 ID：`MCP-TOOL-EXT-AUTOMATION` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

读某条自动化泳道的点与值（唯一求值入口）并写入一个点（Op，可逆）。给 `point` 时**本调用直接提交**到当前文档（`OpOrigin::McpEdit`）：⛔ 不创建提案、没有 `proposalId`、不需要 `yeban_merge_proposal`；成功响应 `data.applied` 为 `true`。冻结轨拒绝一切自动化写入（所有 lane 一致，`CONFLICT` + `reason:"trackFrozen"` + 解冻 nextStep，未写入任何点；只读仍可），须先 `yeban_unfreeze_track`。遮蔽：有自动化值时用自动化值，静态值被遮蔽（不叠加）；无自动化值时退回静态值。工程文件里泳道 `points` 是「点 id → 点对象」的对象映射（⛔ 不是数组）；本工具的读响应把点报成 `lane.points[]` 数组。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `trackId` | `string` | 否 | —（说明未给） | 目标音轨 EntityId (26 字符 ULID)（⭐ T-FIX-563：也可改用 `trackName` / `trackIndex` 按名/按序号寻址，见同名参数；三者三选一或并存，并存必须指向同一条轨，不一致响亮拒绝；解析出的身份随回执 `data.resolvedIds.trackId` 回显） |
| `trackName` | `string` | 否 | —（说明未给） | 按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份；约束：≤200 |
| `trackIndex` | `integer` | 否 | —（说明未给） | 按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份 |
| `lane` | `string` | 是 | —（说明未给） | 自动化目标变体名: TrackVolume \| TrackPan \| SendGain \| DeviceParam \| Macro \| MidiCc (与 project.json 同一份词汇表; 不接受别名)。固有值域: `TrackVolume`/`SendGain` 为 [-60, +24] dB, `TrackPan` 为 [-1, 1], `Macro` 为 [0, 1], `MidiCc` 点值为 0..=127; `DeviceParam` 无固有值域 (由目标设备参数自身决定) |
| `edgeId` | `string` | 否 | —（说明未给） | SendGain 必需: 路由边 EntityId |
| `controller` | `integer` | 否 | —（说明未给） | MidiCc 必需: MIDI 控制器号 0..=127 (128..=255 由模型对账拒绝, >255 形状拒绝); 点值域为 0..=127 |
| `channel` | `integer` | 否 | `沿用本轨通道`（摘自说明） | MidiCc 可选: MIDI 通道 0..=15 (缺省沿用本轨通道; 越界 invalidMidiChannel 拒绝) |
| `slotIndex` | `integer` | 否 | `0` | DeviceParam: 设备链插槽下标 (默认 0) |
| `paramIndex` | `integer` | 否 | `0` | DeviceParam: 参数下标 (默认 0) |
| `paramName` | `string` | 否 | —（说明未给） | DeviceParam: 按参数名寻址 (与 paramIndex 二选一或并存; 并存必须指向同一个参数, 不一致响亮拒绝; 名字不存在时报错并列出该设备可用名全集)。落盘目标仍是下标形态; 成功响应以 resolvedParamName 回显落点规范名；约束：≤200 |
| `macroIndex` | `integer` | 否 | `0` | Macro: 宏下标 (默认 0) |
| `ticks` | `array` | 否 | —（说明未给） | 要读取自动化值的 tick 列表 (保持给定顺序; 最多 256 个) |
| `point` | `object` | 否 | —（说明未给） | 要写入的一个点 {tick, value, curve?}; curve 只认 Linear \| Exponential \| Logarithmic \| SCurve \| Hold \| Step (与模型 CurveType 同一份词汇表, 不接受别名；Hold 保持起点值到下一节点、Step 在起点立即跳到终点值), 省略时按 Linear; 不给 point / points = 只读调用 (一位都不改) |
| `points` | `array` | 否 | —（说明未给） | Batch array of automation points [{tick, value, curve?, pointId?}, ...]; mutually exclusive with point. Committed atomically as one commit. `curve` 只认 Linear \| Exponential \| Logarithmic \| SCurve \| Hold \| Step（Hold 保持起点值到下一节点、Step 在起点立即跳到终点值；省略沿用已有点曲线或按 Linear）。同批重复 tick 会整批拒绝（不做 last-wins 覆盖）；points 非 tick 升序也会整批拒绝（pointsNotSortedInBatch，不静默重排） |
| `pointsOffset` | `integer` | 否 | `0` | 响应 lane.points / writtenPoints 分页起点（缺省 0；与 pointsLimit 配合可全量枚举 >64 点） |
| `pointsLimit` | `integer` | 否 | `64` | 响应 lane.points / writtenPoints 分页窗口大小（缺省 64，范围 1..=10000；截断时 warnings 给 nextPointsOffset） |
| `pointId` | `string` | 否 | —（说明未给） | 点的显式 EntityId; 也可放在 `point.pointId`（二者同时给必须一致）；缺省由 (目标, tick) 确定性派生 (同一 tick 重复写 = 更新同一点) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `TRACK_NOT_FOUND`
- `ENTITY_NOT_FOUND`
- `INDEX_OUT_OF_BOUNDS`
- `OUT_OF_RANGE`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
