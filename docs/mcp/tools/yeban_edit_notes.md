<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_edit_notes`

> 规范 ID：`MCP-TOOL-006` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

**本调用永远写入隔离提案分支，必须 `yeban_merge_proposal` 才落到 main**（缺省只建提案；`autoMerge:true` 时本次内合并）。易错点：效果器参数名拼错（编辑距离 ≤ 2）解析期 `INVALID_PARAMETER_RANGE`（`unknownEffectParam`，带最近邻建议）；更远的未知名字接受但不生效，逐条报 `data.warnings[]`。`insertDevice` 装到无可发声源轨时另报 `deviceOnSilentTrack`；`InternalEffect` 零已识别参数（名字只是标签）报 `internalEffectNoArmingParams`，`InternalInstrument` 落非 MIDI 轨（插入与 `setParam`）报 `internalInstrumentOnNonMidiTrack`，单台 `device.params` 上限 512 条（超限 `deviceParamsTooMany` 整批拒绝）。内置音色走 `insertDevice` + `device.kind:"InternalInstrument"；鼓机五个 `*_note` 只写一部分 ⇒ `INVALID_PARAMETER_RANGE`（`incompleteDrumNoteMap`）。【G5 音色发现性（ADR-0027 D4）】波形下标：`osc1_wave`/`osc2_wave` 取 `ENGINE_WAVE_RECIPES` 下标，0=hollow、1=organ、2=vocal、3=metallic、4=glass、5=sine、6=saw、7=square、8=triangle。引擎消费名（`CONSUMED_INSTRUMENT_PARAMS`，37 个）：cutoff_hz、cutoff、resonance、res、drive、osc1_wave、osc2_wave、osc1_level、osc1_detune_cents、osc2_level、osc2_detune_cents、attack_s、decay_s、sustain、release_s、lfo_wave、lfo_rate_hz、lfo_depth、lfo_target、filter_env_attack_s、filter_env_decay_s、filter_env_sustain、filter_env_release_s、filter_env_depth（写入校验：osc1/2_level 0..=1；osc1/2_detune_cents ±4800；osc1/2_wave 整数 0..=8；lfo_wave 整数 0..=3；lfo_rate_hz 0..=100；lfo_depth 0..=1200；lfo_target 整数 0=Pitch/1=Amplitude/2=Cutoff；包络时间 0..=60s；sustain 0..=1；filter_env_depth 0..=4 八度；越界/非整数枚举 ⇒ `deviceParamOutOfRange`）；模态乐器（识别键 `modal_model`，0 弦 / 1 梁 / 2 膜 / 3 板）：modal_model、modal_excitation、modal_damping、modal_damping_slope、modal_stiffness、modal_mix、modal_aspect、modal_excitation_x、modal_excitation_y、modal_pickup_x、modal_pickup_y、modal_coupling、modal_coupling_ratio；耦合物理建模西方引擎（识别键 `modal_preset` 整数 0..=7）：modal_preset、modal_morph_target、modal_morph（0..=1）、timbre_brightness/timbre_warmth/timbre_hardness/timbre_decay（-1..=1）；耦合物理建模民乐/唐乐（识别键 `folk_preset` 整数 0..=38）：folk_preset、folk_morph_target、folk_morph（0..=1）、folk_brightness/folk_warmth/folk_expressiveness/folk_air_rosin（-1..=1）。鼓组键名（`consumes_drum_param`）：5 个必备 `*_note`（kick_note、snare_note、closed_hat_note、open_hat_note、clap_note）+ 9 个可选扩展键（rim_note、tom_low_note、tom_mid_note、tom_high_note、crash_note、ride_note、cowbell_note、shaker_note、bass808_note）与 kit 旋钮。非采样器轨上引擎已消费的音色参数编辑**不再**报 `deviceChainDsp`（采样器轨仍按 D3 注册；外部设备宿主例外见 ADR-0069/T-FIX-417）。

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `trackId` | `string` | 否 | —（说明未给） | 音轨 EntityId (26 字符 ULID); **按 `ops[].kind` 条件必需**: 批内每条自带 `ops[].trackId`、或为 `removeTrack`/`addTrack`/`duplicateTrack`/路由级形态 (寻址在 `nodeId`/`edgeId`) 时顶层可省略；`setParam`/`setTrackMute`/`setTrackSolo`/`setTrackPolarity`/`setTrackDelay`/`setTrackTune`/`insertDevice`/`removeDevice` 可用 `ops[].trackId` 逐条点名, 省缺回退顶层；`setTrackName`/`setTrackColor` 的 `ops[].trackId` 必填。需要而缺 ⇒ `INVALID_PARAMETER_RANGE` (`reason: "trackIdRequired"`): 设备形态点名 `ops[i].trackId`; 其余点名顶层 `trackId`、`requiredByKinds` 与 `opIndex`。顶层与逐条不一致时以逐条为准；⭐ T-FIX-563：顶层也可用 `trackName` / `trackIndex`（与 `trackId` 三选一或并存，并存必须同一条轨；解析出的身份回显在 `data.resolvedIds.trackId`）。`addTrack` 的逐条 `trackId` 可省略，派生值见 `data.createdTrackIds`；显式身份重复时返回 `CONFLICT` |
| `clipId` | `string` | 否 | —（说明未给） | 片段 EntityId; **按 `ops[].kind` 条件必需**: 只有读它的形态需要 —— 音符形态 (清单以 `domain::notes::ENVELOPE_CLIP_KINDS` 为准)、池级 `removeClip`, 以及 `placement` 在场 / `create:true` 时（批量 move/remove、delta 或纯跨轨 move 的 `placement` 按全工程唯一 placementId 定位，除外）。其余形态不读它: 省略即可, 给了也忽略。需要而缺 ⇒ `INVALID_PARAMETER_RANGE` (`reason:"clipIdRequired"`, 带 `requiredByKinds`)。逐 kind 口径见 `ops.items` 各分支的 `x-envelope.clipId`。`create:true` 时它是**将要新建的**片段身份 (池里已有 ⇒ `CONFLICT`)；省略 (含显式 `null`) ⇒ 服务端按 (`trackId`, 音符内容) 确定性派生, 新身份经 `willCreate.clipPoolEntries[].id` 回传。内容相同的再次创建命中同一身份而 `CONFLICT` —— 要建第二份请显式给 `clipId`；⭐ T-FIX-563：`create:false` 时也可用 `clipName` 按名寻址（与 `clipId` 二选一或并存，并存必须指向同一片段；名字不存在/同名多片段/空串都响亮拒绝，不猜；解析出的身份回显在 `data.resolvedIds.clipId`）；省略 (含显式 `null`) ⇒ 服务端按 (`trackId`, 音符内容) 确定性派生 (`domain::notes::mint_create_clip_id`)，新身份经回执 `willCreate.clipPoolEntries[].id` 回传；同请求 dryRun 预览与真调用同一身份 |
| `ops` | `array` | 是 | —（说明未给） | 操作列表 (NoteOp 数组): 逐 `kind` 的形状、必填键与封闭性见本参数 `items` 的 `oneOf` 分支; `insertDevice` 的效果器参数名/单位/值域见该分支的 `device.params.items`。封闭形态上多余的键一律 `INVALID_PARAMETER_RANGE` (⛔ 静默丢弃)。顶层 `clipId` 只在读它的形态上必需 (见 `clipId` 参数)。批量加音: `addChord` 一次写一个和弦 (`notes` 各音共享起点，起点不齐 ⇒ `chordStartTickMismatch`，`data.opIndex` 点名第几组)，`addNotes` 一次写一批音符 (各音起点独立); 两者都展开成 per-note 的 `add`，折算 tick 在回执 `data.addedNotes` 回显。最小示例: `[{"kind":"add","note":{"startTick":0,"pitch":60,"durationTicks":480}}]` ⭐ 身份口径：`sceneId` 仍由调用方给出；`clipId`（`create:true` 省略时）与 `deviceId`（`insertDevice` 省略时）可由服务端派生，派生值分别经 `willCreate.clipPoolEntries[].id` 与 `insertedDeviceIds` 回传。⭐ 批量上限（T-FIX-2020312）：传输层单请求上限 1048576 字节（1 MiB，stdio 单行 / HTTP 请求体），整条序列化请求须在其内，超限整批拒绝、无部分施加。安全分块：每调用 ≤4096 条普通 move/add 类 op、请求行控制在 ~512KiB 内，载荷大的 op（长文本/大 params）再减小；分块即多次调用，每块各自建提案/提交，autoMerge 时逐块合并。⭐ 时间轴波纹：`{"kind":"insertTime","atTick":…,"deltaTicks":…}` 一次调用原子平移 atTick 及之后的 placements、sections、automation 点、tempo/拍号映射点、歌词行、标记与和弦标注（单提交、撤销一步还原；跨界 section 尾部同步并在 warnings 报告；越界/重叠整批拒绝） |
| `create` | `boolean` | 否 | `false` | 新建 MIDI 片段池条目（`clipId` 可省，省略时确定性派生；缺省 false = 编辑已有片段）。`create:true` 时 `ops` 允许 `add`/`addNotes`/`addChord` (批量加音展开为 per-note add；空批拒绝)、纯音轨元数据 `setTrackName`/`setTrackColor` 与不依赖片段内容的音轨级 `setParam` (`TrackVolume`/`TrackPan`；`DeviceParam` ⇒ 拒绝) —— 与 `Op::AddClip` 同批原子施加；身份已存在 ⇒ `CONFLICT`，其他 kind ⇒ `INVALID_PARAMETER_RANGE`；指向不存在的轨 ⇒ 整批拒绝。可与 `placement` 同给。示例: `ops:[{"kind":"add","note":{"startTick":0,"pitch":60,"durationTicks":480}}]` —— 音符必须包在 `{kind:"add", note:{...}}` 里; 裸音符对象会被拒绝（`bareNoteNeedsAddWrapper`） |
| `clipName` | `string` | 否 | `Clip`（摘自说明） | `create:true` 时的片段名 (缺省时为 `Clip`; 只是给人看的标签, 不参与身份; 显式给名与 `setClipName` 同守卫：空/纯空白/含控制或零宽字符 ⇒ `parameterMustBeNonEmpty` 响亮拒绝、超 200 码点 ⇒ `nameTooLong`，不静默改名)。`create:false` 时是**按名寻址**（与 `clipId` 二选一；并存必须指向同一片段，不一致响亮拒绝；名字不存在时响亮报错；同名多条片段时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.clipId` 回显解析出的身份；约束：≤Some(crate::domain::notes::MAX_DISPLAY_NAME_CHARS) |
| `trackName` | `string` | 否 | —（说明未给） | 按音轨名寻址（与 `trackId` / `trackIndex` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；名字不存在时响亮报错；同名多条轨时响亮报错并给候选，不猜；空字符串响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份；约束：≤Some(crate::domain::notes::MAX_DISPLAY_NAME_CHARS) |
| `trackIndex` | `integer` | 否 | —（说明未给） | 按显示位置寻址（`display_track_ids` 里的位置，不含主总线；与 `trackId` / `trackName` 三选一或并存；并存必须指向同一条轨，不一致响亮拒绝；越界响亮拒绝）。成功响应以 `resolvedIds.trackId` 回显解析出的身份 |
| `expectedRevision` | `integer` | 否 | —（说明未给） | 可选乐观并发护栏（兼容别名 `snapshotRevision`）：先经 `yeban_query_project` 读取 `data.snapshotRevision`，修改前传入同一值。若期间工程已变化（陈旧读），本次调用在规划前以 `CONFLICT` / `reason:"revisionMismatch"` 响亮拒绝，`data` 回显 `expectedRevision`、`actualRevision`、`snapshotRevision` 且 `proposedWriteDiscarded:true`，工程不变；重新读取最新状态并重算 ops 后重试。省略 = 不校验版本号；约束：别名 `snapshotRevision` |
| `placement` | `object` | 否 | `add`（摘自说明） | 摆放编辑，`kind` 缺省 `add`：`add` 把 `clipId` 摆到 `trackId`（`placement.trackId?` 与顶层不一致 ⇒ `INVALID_PARAMETER_RANGE`/`placementTrackIdMismatch`；省略用顶层）。键：`startTick?`(0)、`durationTicks?`(缺省片段长度，推不出必填)、`placementId?`(确定性派生；派生 id 已被其他内容占用时自动铸新 id，显式 id 冲突仍响亮拒绝)、`muted?`/`loopEnabled?`(false)、`loopStartTick?`/`loopEndTick?`、`fadeInTicks?`/`fadeOutTicks?`(仅音频，MIDI 拒绝，和≤`durationTicks`)。`move`={kind,placementId,startTick}（或批量 `{kind,placementIds,deltaTick}`：整组原子校验、任一 id 无效整批点名拒绝、一个提交，可省略 `clipId`/`trackId`；任一形态加目标 `trackId` 即跨轨移动，纯跨轨可省 `startTick`/`deltaTick` 起点不变，目标轨不存在/非内容轨整批拒绝）；`swap`={kind,placementId,otherPlacementId} 一次互换两条已有摆放的位置（起点+所在轨，无需临时槽）；`remove`={kind,placementId}（或批量 `{kind,placementIds}`：整批原子、任一 id 无效整批拒绝且 `stateChanged:false`、一步 undo 整批恢复，可省略 `clipId`/`trackId`）；`sourceStart`={kind,placementId,sourceStartSamples} 只改音频素材内起点；`resize`={kind,placementId,durationTicks} 改时长（0/淡化越界/不存在⇒拒绝且不变）。已有摆放编辑按全工程唯一 `placementId` 定位（共享 clip 多轨摆放可省略顶层 `trackId`）；若同时给顶层 `trackId` 必须指向该摆放实际所在轨（否则 `placementNotFound` 并回显 `actualTrackId`）。同轨摆放区间重叠（`add`/`move`/`swap`/`resize`）允许但回执 `warnings` 明示 `placementOverlap`（`sameStart` 标出同 start），不静默。多余键⇒`INVALID_PARAMETER_RANGE`；move/swap/remove 的 `clipId` 须等于引用片段（`placementClipMismatch`）；全工程无摆放⇒`ENTITY_NOT_FOUND`；与 `create:true` 同给只能 `add`。批量 move/remove 成功回执带 `placementResults` 逐项披露（placementId/success/action、受影响 cue 的 cueNumber/cueName、重叠冲突 overlaps[].otherPlacementId；至多 8 条，`placementResultCount` 为总数、`placementResultsTruncated` 标截断，structuredContent 同步带），不得只看聚合计数与 warningCodes |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等重放键: 同键同参第二次调用返回 `{"replayed":true,"response":…}` 信封 (契约 `definitions.ReplayedToolResponse`)，中间有其它编辑也不作废、不重复执行；空串与纯空白响亮拒绝；约束：≤256；≥1 |
| `includeOps` | `boolean` | 否 | `false` | 是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006] |
| `autoMerge` | `boolean` | 否 | `false` | [ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true` |
| `mergeCommitMessage` | `string` | 否 | `同手动合并的既有缺省`（摘自说明） | [ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `"merge proposal {id}"`；约束：≤2000 |
| `gestureId` | `string` | 否 | —（说明未给） | 拖拽手势身份（T-FIX-2020313）：与 `gesturePhase` 同给且须 `autoMerge:true`。同 id 的多步 move 只预览施加、不写历史，end 时合成一次提案+合并提交（一步撤销整段拖拽），cancel 回滚全部预览。手势期间其它写调用（含保存）响亮拒绝，只读查询/渲染可看预览；约束：≤200 |
| `gesturePhase` | `string` | 否 | —（说明未给） | 手势阶段：`move`（带非空 ops 或 placement move，预览累积）/ `end`（可带最后一步 ops/placement 或空 ops，一次记账；净位移为零不写历史）/ `cancel`（不带 ops/placement，回滚预览） |

## `ops[].kind` 分支（`ops.items.oneOf`，65 个）

> 源自 `schemas/mcp-tools.schema.json`（注册表源码只有顶层参数，逐 kind 形状在 Schema 里）。`kind` 取下列常量之一；未列出 ⇒ `INVALID_PARAMETER_RANGE`。「必填键」省略即缺字段 ⇒ `INVALID_PARAMETER_RANGE`；括号内为类型/值域。

| `kind` | 必填键（除 `kind`） | 可选键 | 多余键 |
| :--- | :--- | :--- | :--- |
| `add` | `note`（object） | —（无） | 接受 |
| `addChord` | `notes`（array） | —（无） | 拒绝 |
| `addNotes` | `notes`（array） | —（无） | 拒绝 |
| `delete` | `noteId`（string，长度 26–26） | `clipId`（string，长度 26–26） | 接受 |
| `move` | `noteId`（string，长度 26–26）、`deltaTick`（integer）、`deltaPitch`（integer，-128–127） | —（无） | 接受 |
| `velocity` | `noteId`（string，长度 26–26）、`velocity`（integer，0–127） | —（无） | 接受 |
| `setNoteTiming` | `noteId`（string，长度 26–26）、`startTick`（integer，≥0）、`durationTicks`（integer，≥1） | —（无） | 拒绝 |
| `setNoteExpression` | `noteId`（string，长度 26–26）、`probability`（number\|null，0–1）、`ratchet`（integer\|null，1–16）、`microTimingTicks`（integer\|null，-240–240） | —（无） | 拒绝 |
| `setNotePitchShape` | `noteId`（string，长度 26–26）、`newPitchBendCurve`（array）、`newSlide`（—） | —（无） | 拒绝 |
| `setPitchBendPoint` | `noteId`（string，长度 26–26）、`tick`（integer，≥0）、`cents`（integer\|null，-1200–1200） | —（无） | 拒绝 |
| `setNoteDetune` | `noteId`（string，长度 26–26）、`detuneCents`（number\|null，-1200–1200） | —（无） | 拒绝 |
| `transposeClip` | `deltaPitch`（integer，-128–127） | —（无） | 拒绝 |
| `quantizeClip` | `gridTicks`（integer，≥1） | `strengthPermille`（integer，0–1000） | 拒绝 |
| `invertClip` | —（无） | `axisPitch`（integer，0–127） | 拒绝 |
| `retrogradeClip` | —（无） | —（无） | 拒绝 |
| `humanizeClip` | `seed`（integer，≥0） | `arAlphaPermille`（integer，0–950）、`model`（string，枚举 `uniform` / `structured`）、`timeJitterTicks`（integer，≥0）、`timingStdTicks`（integer，≥0）、`velocityJitter`（integer，0–127）、`velocityStd`（integer，≥0） | 拒绝 |
| `velocityShapeClip` | `seed`（integer，≥0） | `accentMin`（integer，2–127）、`comfortMax`（integer，1–127）、`comfortMin`（integer，1–127）、`ghostMax`（integer，1–127）、`ghostMin`（integer，1–127）、`jitter`（integer，0–20）、`strengthPermille`（integer，0–1000） | 拒绝 |
| `chordStaggerClip` | `seed`（integer，≥0）、`staggerTicks`（integer，1–240） | `direction`（string，枚举 `up` / `down`）、`jitterTicks`（integer，0–240） | 拒绝 |
| `duplicateClip` | —（无） | `durationTicks`（integer，≥0）、`name`（string，长度 1–∞）、`newClipId`（string，长度 26–26）、`startTick`（integer，≥0）、`trackId`（string，长度 26–26） | 拒绝 |
| `insertDevice` | `trackId`（string，长度 26–26）、`device`（object） | `slotIndex`（integer，≥0） | 拒绝 |
| `removeDevice` | `trackId`（string，长度 26–26）、`deviceId`（string，长度 26–26） | —（无） | 拒绝 |
| `setParam` | `lane`（string，枚举 `TrackVolume` / `TrackPan` / `DeviceParam`） | `paramIndex`（integer，≥0）、`paramName`（string，长度 0–200）、`slotIndex`（integer，≥0）、`deviceId`（string，长度 26–26）、`trackId`（string，长度 26–26）、`delta`（number）、`value`（number） | 拒绝 |
| `setTrackMute` | `value`（boolean） | `trackId`（string，长度 26–26） | 拒绝 |
| `setTrackSolo` | `value`（boolean） | `trackId`（string，长度 26–26） | 拒绝 |
| `setTrackPolarity` | `value`（boolean） | `trackId`（string，长度 26–26） | 拒绝 |
| `setTrackDelay` | —（无） | `delayMs`（number）、`delaySamples`（integer，-4800–4800）、`trackId`（string，长度 26–26） | 拒绝 |
| `setTrackTune` | `tuneCents`（number，-100–100） | `trackId`（string，长度 26–26） | 拒绝 |
| `setTransportConfig` | `metronomeEnabled`（boolean）、`countInBars`（integer，0–2）、`launchQuantization`（string，枚举 `Off` / `Bar` / `TwoBars` / `FourBars` / `EightBars` / `HalfBeat` / `QuarterBeat` / `EighthBeat`） | `metronomeVolume`（integer，0–100） | 拒绝 |
| `setTempo` | `bpm`（number，20–999） | —（无） | 拒绝 |
| `setClipPlacementDuration` | `trackId`（string，长度 26–26）、`placementId`（string，长度 26–26）、`durationTicks`（integer，≥1） | —（无） | 拒绝 |
| `setClipPlacementFade` | `trackId`（string，长度 26–26）、`placementId`（string，长度 26–26） | `fadeInTicks`（integer\|null，≥1）、`fadeOutTicks`（integer\|null，≥1） | 拒绝 |
| `setClipPlacementOffset` | `trackId`（string，长度 26–26）、`placementId`（string，长度 26–26）、`offsetSamples`（integer，-4800–4800） | —（无） | 拒绝 |
| `setTrackColor` | `trackId`（string，长度 26–26）、`color`（string\|null） | —（无） | 拒绝 |
| `setTrackSampler` | `sampler`（string\|null\|object） | `trackId`（string，长度 26–26） | 拒绝 |
| `setClipPlacementMuted` | `trackId`（string，长度 26–26）、`placementId`（string，长度 26–26）、`muted`（boolean） | —（无） | 拒绝 |
| `setClipPlacementSolo` | `trackId`（string，长度 26–26）、`placementId`（string，长度 26–26）、`solo`（boolean） | —（无） | 拒绝 |
| `setClipPlacementLoop` | `trackId`（string，长度 26–26）、`placementId`（string，长度 26–26）、`loopEnabled`（boolean）、`loopStartTick`（integer，≥0）、`loopEndTick`（integer，≥0） | —（无） | 拒绝 |
| `setDeviceBypassed` | `trackId`（string，长度 26–26）、`deviceId`（string，长度 26–26）、`bypassed`（boolean） | —（无） | 拒绝 |
| `setDeviceName` | `trackId`（string，长度 26–26）、`deviceId`（string，长度 26–26）、`name`（string，长度 1–∞） | —（无） | 拒绝 |
| `setClipName` | `clipId`（string，长度 26–26）、`name`（string，长度 1–∞） | —（无） | 拒绝 |
| `setClipGain` | `clipId`（string，长度 26–26）、`gainDb`（number，-96–24） | —（无） | 拒绝 |
| `setTrackName` | `trackId`（string，长度 26–26）、`name`（string，长度 1–∞） | —（无） | 拒绝 |
| `setAuthor` | `author`（string，长度 0–200） | —（无） | 拒绝 |
| `setTitle` | `title`（string，长度 0–200） | —（无） | 拒绝 |
| `setLyrics` | —（无） | `lines`（array）、`lrcText`（string） | 拒绝 |
| `setTimeSignature` | `timeSignature`（string\|object） | —（无） | 拒绝 |
| `setKeySignature` | `keySignature`（object\|null） | —（无） | 拒绝 |
| `setTempoPoint` | `tick`（integer，≥1）、`bpm`（number\|null，20–999） | —（无） | 拒绝 |
| `setTimeSignaturePoint` | `tick`（integer，≥1）、`timeSignature`（string\|object\|null） | —（无） | 拒绝 |
| `setAutomationLane` | `lane`（object） | —（无） | 接受 |
| `removeAutomationPoint` | `point`（object） | —（无） | 拒绝 |
| `removeClip` | —（无） | —（无） | 拒绝 |
| `removeAsset` | `assetHash`（string，长度 64–64） | —（无） | 拒绝 |
| `setAsset` | `assetHash`（string，长度 64–64） | `license`（string，长度 1–∞）、`originalPath`（string，长度 1–∞） | 拒绝 |
| `removeTrack` | `trackId`（string，长度 26–26） | —（无） | 拒绝 |
| `setRoutingGain` | `edgeId`（string，长度 26–26）、`value`（number\|null） | —（无） | 拒绝 |
| `connectRouting` | `edgeId`（string，长度 26–26）、`sourceNode`（string，长度 26–26）、`destinationNode`（string，长度 26–26）、`edgeKind`（string，枚举 `TrackToBus` / `BusToMaster` / `SendToAux` / `Sidechain`） | `gainDb`（number\|null） | 拒绝 |
| `disconnectRouting` | `edgeId`（string，长度 26–26） | —（无） | 拒绝 |
| `addTrack` | `name`（string，长度 1–∞）、`trackKind`（string，枚举 `Midi` / `Audio` / `AuxReturn` / `Master`） | `trackId`（string，长度 26–26） | 拒绝 |
| `addRoutingNode` | `nodeId`（string，长度 26–26） | —（无） | 拒绝 |
| `removeRoutingNode` | `nodeId`（string，长度 26–26） | —（无） | 拒绝 |
| `removeSection` | —（无） | `sectionId`（string，长度 26–26）、`sectionName`（string，长度 1–∞） | 拒绝 |
| `removeScene` | `sceneId`（string，长度 26–26） | —（无） | 拒绝 |
| `setSection` | `section`（object） | —（无） | 拒绝 |
| `setScene` | `scene`（object） | —（无） | 拒绝 |

## `placement.kind` 分支（`placement.oneOf`，5 个）

> 源自 `schemas/mcp-tools.schema.json`（注册表源码只有顶层参数，逐 kind 形状在 Schema 里）。`kind` 取下列常量之一；未列出 ⇒ `INVALID_PARAMETER_RANGE`。「必填键」省略即缺字段 ⇒ `INVALID_PARAMETER_RANGE`；括号内为类型/值域。

| `kind` | 必填键（除 `kind`） | 可选键 | 多余键 |
| :--- | :--- | :--- | :--- |
| `add` | —（无） | `durationTicks`（integer，≥1）、`fadeInTicks`（integer，≥1）、`fadeOutTicks`（integer，≥1）、`loopEnabled`（boolean）、`loopEndTick`（integer，≥0）、`loopStartTick`（integer，≥0）、`muted`（boolean）、`placementId`（string，长度 26–26）、`sourceStartSamples`（integer，≥0）、`startTick`（integer，≥0）、`trackId`（string，长度 26–26） | 拒绝 |
| `move` | `placementId`（string，长度 26–26）、`startTick`（integer，≥0） | —（无） | 拒绝 |
| `remove` | `placementId`（string，长度 26–26） | —（无） | 拒绝 |
| `sourceStart` | `placementId`（string，长度 26–26）、`sourceStartSamples`（integer，≥0） | —（无） | 拒绝 |
| `resize` | `placementId`（string，长度 26–26）、`durationTicks`（integer，≥1） | —（无） | 拒绝 |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `CLIP_NOT_FOUND`
- `OUT_OF_RANGE`
- `CONFLICT`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
