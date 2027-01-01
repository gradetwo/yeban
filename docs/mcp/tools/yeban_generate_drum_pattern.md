<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_generate_drum_pattern`

> 规范 ID：`MCP-TOOL-EXT-DRUM-GENERATE` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

按 54 种内置风格与乐句角色生成鼓型并落成 MIDI 片段（提案路径，`autoMerge` 可直接落 main），同参数同 `seed` 逐字节复现。`trackId` 缺省时新建鼓轨，目标轨无音源时按风格族装默认鼓组；未知风格 ⇒ `STYLE_NOT_FOUND`（附 `availableStyles`）；响应字段见 outputSchema。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `style` | `string` | 是 | —（说明未给） | 风格预置 id（出厂 54 个：trap/drill/phonk/lofi/boombap/afro-house/guofeng-pop/kpop/house/techno/edm/pop/rock/jazz/funk/city-pop/rnb/hiphop/pluggnb/amapiano/melodic-techno/rage/tech-house/speed-garage/bedroom-pop/anison/jersey-club/baile-funk/reggaeton/afrobeats/drum-and-bass/dubstep/future-bass/hyperpop/mandopop-ballad/indie-rock/synthwave/emo-trap/uk-garage/jungle/trance/hard-techno/neo-soul/g-funk/dream-pop/slap-house/nu-disco/bossa-nova/vinahouse/chinese-slow-shake/vocaloid-rock/three-step/march/orchestral-percussion）；不存在 ⇒ STYLE_NOT_FOUND |
| `loop` | `string` | 否 | `"main_a"` | 乐句角色（缺省 main_a）：intro 引子、main_a 主循环甲、main_b 主循环乙、sparse 简版、busy 繁版、breakdown 间奏、drop 高潮、fill_phrase 过门乐句 |
| `trackId` | `string` | 否 | `新建一条鼓轨`（摘自说明） | 目标音轨 EntityId（26 字符 ULID）；缺省 = 新建一条鼓轨（含到主总线的路由）；音轨不存在 ⇒ TRACK_NOT_FOUND |
| `trackName` | `string` | 否 | —（说明未给） | Target track name (alternative to trackId / trackIndex)；约束：≤200 |
| `trackIndex` | `integer` | 否 | —（说明未给） | Target track 0-based index (alternative to trackId / trackName) |
| `complexity` | `integer` | 否 | `50` | 复杂度 0..=100（缺省 50）：<34 只出核心层、34..=66 加标准层、>=67 全层 + 军鼓鬼音（种子驱动）；越界 ⇒ INVALID_PARAMETER_RANGE |
| `intensity` | `integer` | 否 | `80` | 强度 0..=100（缺省 80）：力度缩放（100 = 预置原力度，0 = 压到 55%）；越界 ⇒ INVALID_PARAMETER_RANGE |
| `swingPermille` | `integer` | 否 | `风格预置定值`（摘自说明） | 摇摆千分比 500..=1000（500 = 平直）；缺省 = 风格预置定值；越界 ⇒ INVALID_PARAMETER_RANGE |
| `seed` | `integer` | 否 | `0` | 生成种子（缺省 0）：同种子 + 同参数 ⇒ 片段逐字节一致；驱动鬼音层 |
| `bars` | `integer` | 否 | `4` | 生成小节数 1..=16（缺省 4；预置 pattern 循环取用）；越界 ⇒ INVALID_PARAMETER_RANGE |
| `fill` | `boolean` | 否 | `true` | 缺省 true = 在结尾使用过门乐句；选择 fill_phrase 时直接生成过门乐句；false = 全程主 pattern |
| `startTick` | `integer` | 否 | `0` | 摆放起始 tick（缺省 0） |
| `includeOps` | `boolean` | 否 | `false` | 是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006] |
| `autoMerge` | `boolean` | 否 | `false` | [ADR-0029]: 缺省 false = 逐字节不变 (只建提案, `pendingMerge:true`)。true = 同一次调用内背靠背执行既有的 `yeban_merge_proposal` 合并实现, 响应 = 提案回执 ⊕ 合并回执 |
| `mergeCommitMessage` | `string` | 否 | `同手动合并的既有缺省`（摘自说明） | [ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `\"merge proposal {id}\"`；约束：≤2000 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `STYLE_NOT_FOUND`
- `TRACK_NOT_FOUND`
- `INVALID_PARAMETER_RANGE`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
