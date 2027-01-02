<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_list_instruments`

> 规范 ID：`MCP-TOOL-EXT-LIST-INSTRUMENTS` · 作用域：`app:admin` · 副作用：`read-only` · 分发类别：查询类 · 幂等：是 · dryRun：支持

列出本会话已装载的 SFZ 乐器（会话运行态不落盘，空时返回空数组 + `note`）。装乐器用 `yeban_load_sfz`，绑轨用 `yeban_edit_notes` 的 `insertDevice`。传 `directory` 时改扫磁盘目录（不查会话、不装载；目录不存在 ⇒ `IO_ERROR`）；目录模式支持 `query` 过滤与 `limit`/`offset` 窗口，扫描结果按目录树指纹缓存、树未变不重解析（`refresh:true` 强制重扫）；目录模式默认排除隐藏条目并披露计数、跟随 symlink 目录（环/别名跳过披露）、断链与同文件别名/同内容副本披露，坏 SFZ 以 parseError/valid 标注、零 region 以 warnings:[noRegions] 标注。传 `includeEffectParams:true` 或 `effectGroup` 可同时返回内置效果器参数注册表。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `directory` | `string` | 否 | —（说明未给） | 可选: 目录模式的根目录（磁盘路径）；给出时递归扫描该目录的 SFZ 与 manifest，不查会话 registry；不存在/不是目录 ⇒ `IO_ERROR`；不给 = 会话模式（既有行为）；约束：≤1024 |
| `includeEffectParams` | `boolean` | 否 | `false` | 可选: true 时在同一次会话模式响应里返回引擎认的**全部效果器参数**（`data.effectParams[]`: 规范名 / canonicalName / aliases / unit / min / max / default / doc / group / consumed）与分组表 `data.effectGroups[]`（与 insertDevice 校验同一份词表）。consumed:true = 引擎真的消费；未列出的名字只存储不生效（由 insertDevice 的 warnings 点名）。与 directory 同给 ⇒ INVALID_PARAMETER_RANGE |
| `effectGroup` | `string` | 否 | —（说明未给） | 可选: 只返回某个器件分组的参数（id 逐字取自 effect_params 模块的 EFFECT_GROUPS 常量，如 reverb / eq / channelStrip）；未知分组 ⇒ INVALID_PARAMETER_RANGE（unknownEffectGroup，带 availableGroups）。给出时隐含 includeEffectParams:true |
| `includeArticulations` | `boolean` | 否 | `false` | 可选 (缺省 false): 为 true 时在会话模式响应中附加正式奏法/技法模型 (`articulationSpec`: CC20 四分区与键位开关 12..=17) 与各内置引擎支持的 MIDI CC 矩阵 (`midiCcSupport`) |
| `query` | `string` | 否 | —（说明未给） | 可选（仅目录模式）: 对 SFZ 路径做大小写不敏感子串过滤；只解析命中的乐器，响应带 matchedCount/totalCount。无 directory 时给出 ⇒ INVALID_PARAMETER_RANGE；约束：≤200 |
| `limit` | `integer` | 否 | —（说明未给） | 可选（仅目录模式）: 窗口大小 1..=1000；不给 = 返回全部命中（兼容旧行为）。响应带 hasMore/nextOffset 供续取。无 directory 时给出 ⇒ INVALID_PARAMETER_RANGE；约束：≤1000；≥1 |
| `offset` | `integer` | 否 | `0` | 可选（仅目录模式）: 跳过的命中数（缺省 0，上限 100000）。无 directory 时给出 ⇒ INVALID_PARAMETER_RANGE；约束：≤Some(100_000) |
| `refresh` | `boolean` | 否 | `false` | 可选（仅目录模式）: true 时绕过目录扫描缓存强制重解析；缺省 false，目录树指纹未变时复用缓存条目（响应 cacheHit 点名）。无 directory 时给出 ⇒ INVALID_PARAMETER_RANGE |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `INVALID_PARAMETER_RANGE`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`read-only`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
