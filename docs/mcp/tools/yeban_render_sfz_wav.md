<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_render_sfz_wav`

> 规范 ID：`MCP-TOOL-EXT-SFZ-WAV` · 作用域：`app:admin` · 副作用：`disk` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

用已装载的 SFZ 乐器把活跃工程的 MIDI 音符离线渲染成 24-bit WAV 并原子落盘

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `instrumentId` | `integer` | 是 | —（说明未给） | `yeban_load_sfz` 返回的会话内 instrumentId; 未知取值 ⇒ `INVALID_PARAMETER_RANGE` (`sfzInstrumentNotFound`) |
| `velocity` | `integer` | 否 | —（说明未给） | 整段统一的力度覆盖 (0..=127): 给了 ⇒ 每个音符改用这个力度（区域选择 matches_velocity 与增益都随之改变）; 不给 ⇒ 用工程里每个音符自己的力度 |
| `frames` | `integer` | 是 | —（说明未给） | 输出总帧数 (> 0; 上限 172800000 帧 = 1 小时 @48 kHz); 它就是输出时长, 不是估算 |
| `sampleRate` | `integer` | 否 | `48000` | 输出采样率 (Hz): 8000..=192000 的整数; 缺省 48000；越界/非整数 ⇒ `INVALID_PARAMETER_RANGE` (`reason:"sampleRateOutOfRange"`) |
| `toneHz` | `number` | 否 | `440.0` | 内存正弦样本的频率 (Hz); 缺省 440。样本数据来自它（仅当区域没有可用采样文件时才走这条内存正弦回退；调用方给了 samples 时按 SFZ 的 sample= 读文件） |
| `path` | `string` | 是 | —（说明未给） | 输出 WAV 路径 (空串/撞工程文件/撞 .yeban.lock ⇒ `INVALID_PARAMETER_RANGE`)；约束：≤1024 |
| `note` | `integer` | 否 | —（说明未给） | 只在**活跃工程已排程的 MIDI 音符**里筛出这一个音高 (0..=127); 不给 = 不过滤。⛔ 它不是单音试听器: 工程里没有该音高的音符 ⇒ 仍写出合法 WAV 但全部为零帧, 回执会带 `notesEmpty.reason`。若窗口内的音符全部无声（只落在 `sample=*silence` 区域上、或全无区域命中），回执另带 `silentRender`（`reason` 为 `allNotesBuiltinSilence` / `allNotesSilent`）；有任何音符发声时不带该键 |
| `overwrite` | `boolean` | 否 | `false` | Whether to overwrite an existing output file (default false: refuse with CONFLICT/exportTargetExists) |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `NO_ACTIVE_PROJECT`
- `INVALID_PARAMETER_RANGE`
- `IO_ERROR`
- `RENDER_FAILED`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`disk`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
