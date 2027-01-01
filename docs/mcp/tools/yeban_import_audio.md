<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_import_audio`

> 规范 ID：`MCP-TOOL-EXT-IMPORT-AUDIO` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

把会话资产池里的哈希或磁盘音频文件登记成 clip_pool 音频条目, 并在**同一个 Op::Batch** 里用 Op::SetAsset 声明工程 assets 索引 (许可/原路径/字节数, 由 yeban-decode 的 asset_index 产出); 给了 trackId 就在同一次调用里摆放 (Op::AddClipPlacement)。缺失资产原位重链: 给 relinkMissingAssetHash (缺失哈希) + path (原文件新位置), 服务端校验文件 SHA-256 相等后补池并更新索引 originalPath, 不新增 clip, name/license 可省略; 哈希不符响亮拒绝 (relinkHashMismatch, stateChanged:false)。普通池内导入的文件若与缺失资产同哈希, 自动走同一重链 (data.relink.mode=implicitSameHash) 而非新增重复 clip; 导入后仍有缺失时响应带 missingAssetsRemain 警告与 missingAudioAssets 清单

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `name` | `string` | 是 | —（说明未给） | 片段显示名 (非空, minLength 1)；约束：≥1 |
| `assetHash` | `string` | 否 | —（说明未给） | 已在会话 CAS 池 (assets/{sha256}) 里的资产哈希; 与 `path` 恰好给一个 |
| `path` | `string` | 否 | —（说明未给） | 磁盘音频文件路径 (WAV/FLAC/OGG); 与 `assetHash` 恰好给一个；约束：≤1024 |
| `license` | `string` | 是 | —（说明未给） | 资产许可标识 (非空, 逐条可查); 必须在白名单里 (现读 assets/samples/manifest.json 的 licence_whitelist)， 否则结构化拒绝 (licenseNotAllowed); 清单读不到也拒绝 (licenseWhitelistUnavailable, ⛔ 绝不放行)；约束：≥1 |
| `relinkMissingAssetHash` | `string` | 否 | —（说明未给） | 缺失资产重链: 工程缺失音频资产的 SHA-256 (取自打开/保存响应的 missingAudioAssets[].asset); 必须与 `path` 同给且文件字节哈希须与之相等, 相等则原位补池重链 (不新增 clip, missing 归零可保存), 不符响亮拒绝且不改状态。重链形态下 `name`/`license` 可省略 (保留既有 clip 名与索引许可), 且不得给 assetHash/trackId/clipId/gainDb/摆放参数 |
| `gainDb` | `number` | 否 | `0.0` | 片段增益 (dB); 默认 0.0 |
| `clipId` | `string` | 否 | —（说明未给） | 片段的显式 EntityId; 缺省由 (来源, 名字, 增益) 确定性派生 |
| `trackId` | `string` | 否 | —（说明未给） | 目标音轨 EntityId (26 字符 ULID); 给了就摆放, 不给就只登记 (片段在母带里不会出现) |
| `startTick` | `integer` | 否 | `0` | 摆放起点 (tick); 默认 0 (只在给了 trackId 时有效) |
| `durationTicks` | `integer` | 否 | `由素材全长换算`（摘自说明） | 摆放时值 (tick, >= 1, 剪辑边界); 缺省由素材全长换算 ceil(frames * PPQ * bpm / (sampleRate * 60)) (只在给了 trackId 时有效) |
| `placementId` | `string` | 否 | —（说明未给） | 摆放的显式 EntityId; 缺省由 (片段, 音轨, 起点) 确定性派生 (只在给了 trackId 时有效) |
| `muted` | `boolean` | 否 | `false` | 摆放是否静音; 默认 false (只在给了 trackId 时有效) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `ENTITY_NOT_FOUND`
- `FILE_NOT_FOUND`
- `IO_ERROR`
- `INVALID_PARAMETER_RANGE`
- `RENDER_FAILED`
- `CONFLICT`
- `TRACK_NOT_FOUND`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
