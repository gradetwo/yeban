<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_save_preset`

> 规范 ID：`MCP-TOOL-EXT-SAVE-PRESET` · 作用域：`\"track\"` 是处理/混音快照（设备链、发送、推子、声像、静音/独奏、宏），**不捕获**轨道颜色、自动化泳道、片段摆放与文件夹归属，回执 `notCaptured` 会逐项披露。名重复 ⇒ `CONFLICT`（`overwrite:true` 才覆盖）。单份超 64 KiB ⇒ 拒绝保存。`scope: \"instrument\"`（缺省）认轨上实际乐器：内置 synth/modal/drums 的 InternalInstrument 设备链、工厂 SFZ 与 setTrackSampler 绑定的自定义 SFZ（存原样路径+八度覆盖，apply 还原同一乐器；SFZ 文件消失时 apply 响亮报 presetSamplesMissing）；轨上无乐器（空轨/音频轨/总线轨）或宏指向未捕获设备 ⇒ `INVALID_PARAMETER_RANGE` 并说明替代路径。"` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

把当前轨状态另存为一份用户预制：从轨上的 `Preset:` 设备收通道条与四件、从 `SendToAux` 边收发送、取轨宏数组，写进用户预制库，标识 `user:<ulid>`。不改工程、不动提交图谱；要进工程包须保存工程。`scope: "track"` 是处理/混音快照（设备链、发送、推子、声像、静音/独奏、宏），**不捕获**轨道颜色、自动化泳道、片段摆放与文件夹归属，回执 `notCaptured` 会逐项披露。名重复 ⇒ `CONFLICT`（`overwrite:true` 才覆盖）。单份超 64 KiB ⇒ 拒绝保存。`scope: "instrument"`（缺省）认轨上实际乐器：内置 synth/modal/drums 的 InternalInstrument 设备链、工厂 SFZ 与 setTrackSampler 绑定的自定义 SFZ（存原样路径+八度覆盖，apply 还原同一乐器；SFZ 文件消失时 apply 响亮报 presetSamplesMissing）；轨上无乐器（空轨/音频轨/总线轨）或宏指向未捕获设备 ⇒ `INVALID_PARAMETER_RANGE` 并说明替代路径。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `trackId` | `string` | 否 | —（说明未给） | 来源音轨 EntityId（26 字符 ULID）（与 `trackName` / `trackIndex` 三选一或并存） |
| `trackName` | `string` | 否 | —（说明未给） | Target track name (alternative to trackId / trackIndex)；约束：≤200 |
| `trackIndex` | `integer` | 否 | —（说明未给） | Target track 0-based index (alternative to trackId / trackName) |
| `name` | `string` | 是 | —（说明未给） | 预制显示名（非空、非纯空白、不含控制/零宽字符、最多 200 Unicode 码点，空/空白/控制字符 ⇒ `parameterMustBeNonEmpty`、超长 ⇒ `nameTooLong`；用户库内不得重名，除非 `overwrite: true`）；约束：≤Some(crate::domain::notes::MAX_DISPLAY_NAME_CHARS)；≥1 |
| `scope` | `string` | 否 | `"instrument"` | `instrument`（乐器调优，缺省）\| `track`（整轨处理/混音快照：设备链、发送、推子、声像、静音/独奏、宏；不含轨道颜色、自动化、片段、文件夹）；其它值 ⇒ `INVALID_PARAMETER_RANGE` |
| `overwrite` | `boolean` | 否 | `false` | 同名已存在时是否覆盖同一标识的文件（缺省 false = 响亮拒绝，不静默覆盖） |
| `includeAutomation` | `boolean` | 否 | `false` | 可选 (缺省 false，仅 `scope: "track"`): 为 true 时把该轨自动化泳道（TrackVolume/TrackPan/DeviceParam/Macro/MidiCc）一并保存进预制并在应用时恢复 |
| `includeClips` | `boolean` | 否 | `false` | 可选 (缺省 false，仅 `scope: "track"`): 为 true 时把该轨摆放的 MIDI 片段与音符一并保存进预制并在应用时恢复 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `TRACK_NOT_FOUND`
- `CONFLICT`
- `INVALID_PARAMETER_RANGE`
- `NO_ACTIVE_PROJECT`
- `IO_ERROR`

## 许可清单

- 调用作用域（许可）：`\"track\"` 是处理/混音快照（设备链、发送、推子、声像、静音/独奏、宏），**不捕获**轨道颜色、自动化泳道、片段摆放与文件夹归属，回执 `notCaptured` 会逐项披露。名重复 ⇒ `CONFLICT`（`overwrite:true` 才覆盖）。单份超 64 KiB ⇒ 拒绝保存。`scope: \"instrument\"`（缺省）认轨上实际乐器：内置 synth/modal/drums 的 InternalInstrument 设备链、工厂 SFZ 与 setTrackSampler 绑定的自定义 SFZ（存原样路径+八度覆盖，apply 还原同一乐器；SFZ 文件消失时 apply 响亮报 presetSamplesMissing）；轨上无乐器（空轨/音频轨/总线轨）或宏指向未捕获设备 ⇒ `INVALID_PARAMETER_RANGE` 并说明替代路径。"`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
