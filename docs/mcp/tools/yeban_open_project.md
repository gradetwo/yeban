<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_open_project`

> 规范 ID：`MCP-TOOL-001` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

校验排他锁并打开指定 `.yeban` 工程; `sample` 可打开内置样本的可写副本; `create:true` 时从零建一个可渲染的工程 (主总线在路由图里); 回执恒带 `pendingRenders`：异步 render 是会话内状态不随工程持久化，重开不恢复上一会话未完成 render、旧 renderId 在新会话不可查，本会话 pending 任务逐条披露 stdio 活跃工程每进程独立; 新会话先 yeban_open_project

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `path` | `string` | 否 | —（说明未给） | 工程文件路径 (打开已有容器时必填; 给 `sample` 时可省略, 此时落到临时目录的唯一新文件并回填实际路径)；约束：≤1024 |
| `readOnly` | `boolean` | 否 | `false` | 以只读方式打开 (取共享读锁 SharedRead，不取排他写锁；与存活的排他写者互斥，冲突返回 PROJECT_LOCKED); 与 `sample` 同给 ⇒ `INVALID_PARAMETER_RANGE` (样本总是打开为可写副本) |
| `autoMigrate` | `boolean` | 否 | `false` | 打开含旧版 `Aux -> Aux` 路由边的工程时，在内存中自动迁移为合法 `Bus -> Bus` / 目标路由边后再校验打开（默认 false；不自动改盘，需显式保存） |
| `migrationDryRun` | `boolean` | 否 | `false` | 只读预览旧版 `Aux -> Aux` 路由边的迁移计划（`steps[]`），不打开工程也不改盘 |
| `sample` | `string` | 否 | —（说明未给） | 打开内置样本为**可写副本**: `default` (6 轨演示夹具), `filled` (丰富样本), `empty` (空工程 + 主总线); `demo` 是 `default` 的别名。与 `path` 同给 ⇒ 物化到该新路径; 不给 `path` ⇒ 物化到临时目录的唯一新文件 (回执 `path` 报明实际路径), 该临时副本在 `yeban_close_project` 时自动回收; 要保留请用 `yeban_save_project` 另存。未知名字 ⇒ `INVALID_PARAMETER_RANGE` 并回传 `available` 列表; 目标已存在 ⇒ `CONFLICT`, 绝不覆盖 |
| `create` | `boolean` | 否 | `false` | 从零新建工程 (默认 false = 打开已存在的容器)。缺省创建主总线、MIDI 轨 `Track 1`（−12 dB）和一小节的四音 `Motif`。创建回执的 `data.seed.seedTracks[]` 与 `data.seed.seedClips[]` 列出实际创建的轨道与片段。目标路径已存在 ⇒ `CONFLICT`, 绝不静默覆盖; 与 `readOnly:true` 同给 ⇒ `INVALID_PARAMETER_RANGE`; 不给它时再给 `title`/`bpm`/`timeSignature`/`seed` 里任何一个 ⇒ `INVALID_PARAMETER_RANGE` (`createOnlyParameter`, 绝不静默丢弃) |
| `title` | `string` | 否 | `"Untitled"` | `create:true` 时的工程标题 (缺省 `Untitled`)；约束：≤200 |
| `bpm` | `number` | 否 | `120.0` | `create:true` 时的速度 (BPM, 模型区间 20..=999; 缺省 120) |
| `timeSignature` | `string|object` | 否 | `"4/4"` | `create:true` 时的拍号; **写侧接受两种等价形状**: "N/D" 文本 (例 "3/4"、"6/8") 或对象 {"numerator":3,"denominator":4} (即 `yeban_query_project` 的回读形状, 可原样写回); 缺省 4/4。**读侧**恒为对象 {"numerator":N,"denominator":D}。取值由模型层 `TimeSignature::validate` 判决: 分子 1..=32, 分母 ∈ {1,2,4,8,16,32}; 形状错误 (含对象缺键/未知键/非整数) ⇒ `INVALID_PARAMETER_RANGE` 并给可照抄示例; 取值越界 ⇒ `OUT_OF_RANGE`。不给 `create` 时给它 ⇒ `INVALID_PARAMETER_RANGE` (`createOnlyParameter`) |
| `seed` | `object` | 否 | `MIDI`（摘自说明） | `create:true` 种子内容对象: `{trackCount?: 0..=8, clipName?: string, notes?: [{pitch: 0..=127, durationTicks: >=1, startTick?: >=0, velocity?: 1..=127}], sampler?: string, muted?: boolean, enabled?: boolean}`；未知子键/未知音符键一律拒绝（`unknownSeedField` / `unknownSeedNoteField`）。`trackCount: 0` 只建 Master 轨与路由节点（空工程；不建种子轨、Motif 片段与摆放；`renderReady=false`）；`trackCount: 0` 时给 `sampler` 响亮拒绝（无种子轨可绑）。`trackCount: N` 给每条新建 MIDI 轨各配独立种子片段+摆放（显式 `notes: []` 时只建轨道，`data.seed.seedClips` 为空数组）；`muted: true` 静音种子轨，`enabled: false` 关闭种子片段/轨；`sampler` 是 SFZ 路径，受与 `setTrackSampler` 同一格式守卫（非空、含可见基字、无控制/零宽字符、≤1024 码点、不含 `..` 路径穿越分量），**只绑第一条种子轨**（Track 1；trackCount>1 时其余轨不绑，不静默全绑）；缺省不绑；路径不存在等 preflight 缺失会令 `seed.renderReady=false` 并同步披露到顶层 `warnings`、`missingAudioAssets` 与 `missingAudioAssetCount`。缺省 = MIDI 轨 `Track 1`（−12 dB）+ 四音 `Motif` + 一小节摆放（立即可渲染）。计数：`trackCount` 只数非 Master 轨；query 的 `project` 保留原始 `tracks` 并另给 `nonMasterTrackCount` |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `PROJECT_LOCKED`
- `FILE_NOT_FOUND`
- `CONFLICT`
- `ROUTING_CYCLE_DETECTED`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
