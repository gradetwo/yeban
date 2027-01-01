<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->
# `yeban_propose_section`

> 规范 ID：`MCP-TOOL-005` · 作用域：`app:admin` · 副作用：`project-state` · 分发类别：编辑类 · 幂等：是 · dryRun：支持

在隔离分支 `ai/proposal-{ulid}` 创建章节配器骨架与声部连接 (材料来源: 工程片段池或乐理生成)。本工具没有裸 `seed`：旋律/和声随机性分别由 `melodySeed`/`harmonySeed` 驱动，同参数+同种子可重现（`yeban_open_project` 的 `seed` 是创建内容对象，不是生成种子）

## 参数

| 参数 | 类型 | 必填 | 默认 | 说明 |
| :--- | :--- | ---: | :--- | :--- |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟：只校验参数/领域合法性，不改状态 |
| `idempotencyKey` | `string` | 否 | 空串=未提供 | 幂等键：同键同参重放回首次缓存（`replayed:true`，与中间编辑无关）；同键异参响亮冲突；空串与纯空白响亮拒绝（不得当作未传、不得作字面共享键）；作用域=工具名+当前工程身份（工程 ID + 规范路径）+键（跨工程同键按新键执行，互不冲突）。例外 `yeban_save_project`：重放先核当前 dirty/digest/磁盘字节，一致才回缓存并在回执 `data` 标 `replayed:true`，期间有新编辑或磁盘已推进则响亮 `idempotencyKeyConflict` 披露 dirty 未写、零落盘（跨进程同口径），保存当前状态须换新键或不带键；约束：≤256；≥1 |
| `sectionName` | `string` | 是 | —（说明未给） | 章节名 (非空; 用于提案分支内的章节标识)；约束：≤200 |
| `stylePreset` | `string` | 是 | —（说明未给） | 风格预设: 合法值见本参数的 enum 数组（来源 yeban-theory::genre::GenreLibrary::ids，总数口径 = enum 数组长度 = GenreLibrary::ids() 的条目数；未知值仍由领域层 STYLE_NOT_FOUND 给出同源清单）；约束：≤200 |
| `bars` | `integer` | 是 | —（说明未给） | 小节数 (正整数; 越界 → `OUT_OF_RANGE`) |
| `scale` | `string` | 否 | —（说明未给） | 音阶；约束：≤200 |
| `materialSource` | `string` | 否 | `"project"` | 材料来源 [ADR-0016]: "project" (缺省) = 从 `clip_pool` 的可用 MIDI 材料装配; "theory" = 由 `yeban-theory` 的走向展开 + 声部连接生成 3/4 声部骨架 (空 `clip_pool` 也可用; 给了它就不再读片段池)。其余取值 ⇒ `INVALID_PARAMETER_RANGE` |
| `progression` | `string` | 否 | `project`（摘自说明） | 自定义走向 (例 "i-VI-III-VII"), 只被 `materialSource:"theory"` 消费, 在缺省 project 模式显式给它 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`), ⛔ 静默忽略; 缺省 = 该流派登记的首选走向, 无登记时兜底 "I-V-vi-IV"。接受两种文本: 罗马数字级数 (在目标调式上展开) 与绝对和弦符号 (例 "Dm7-G7-Cmaj7", 符号自带根音/性质、不依赖调式); 整体先罗马、失败再试符号, 混合写法 ("I-Dm7") 两边都拒。都失败 ⇒ `INVALID_PARAMETER_RANGE` (带 `romanError`/`symbolError`); 声部连接无可行解 ⇒ 同码 (带 `theoryStep`) |
| `includeDrums` | `boolean` | 否 | `false` | 是否追加鼓组声部 [ADR-0017]: 缺省 false。true = 在段落末尾追加 `"{sectionName} · Drums"` 音轨: 鼓点由流派 `GenreRule` 生成, 映射 GM 打击乐键 (底鼓 36 / 军鼓 38 / 踩镲 42 / 吊镲 51), 时值固定 120 tick, 重音取 `velocityMax` 其余取 `velocityMin`, 并直连主总线。两条材料源都支持 (`'project'` 源上 `swingPermille`/`drumBackbeat`/`drumStyle`/`beatGrouping`/`onsetsPerBar`/`drumDensity`/`velocityMin`/`velocityMax` 同样被消费) |
| `includeMelody` | `boolean` | 否 | `false` | 是否追加旋律声部 [ADR-0017]: 缺省 false。true = 在段落末尾追加 `"{sectionName} · Melody"` 音轨: 旋律由 `melody_over_chords` 在当前段落展开的 `ChordSpan` 与流派节奏网格上生成, 音域缺省 `48..=84` (`melodyLower`/`melodyUpper` [ADR-0038]), 跳进上界缺省 12 半音 (`melodyMaxLeap` [ADR-0039]), 取音种子缺省由段落 `EntityId` 派生 (`melodySeed` [ADR-0045]), 和弦音取 `velocityMax` 其余取 `velocityMin`, 并直连主总线。`'project'` 源上和声跨度逐小节从材料判出 (判不出 ⇒ `INVALID_PARAMETER_RANGE` 带 `bar`+`hint`), 且要求 `scale` 显式指名 |
| `drumDensity` | `string` | 否 | `"normal"` | 鼓点密度档位 [ADR-0028]: 缺省 "normal"。"sparse" = 只保留流派鼓型里登记为重音 (`accent`) 的击点; 该流派没有登记重音时 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`)。只允许与 `includeDrums:true` 同给, 否则同码 (带 `hint`); 其余取值同码 (带 `accepted`) |
| `voiceSubdivision` | `integer` | 否 | `1` | 和声声部的节奏切分 [ADR-0033]: 单位 = **每个和弦跨度切成几条** (⛔ 不是每小节击点数, 勿与 `onsetsPerBar` 混同)。取值 1..=16, 缺省 1。N>1 时每个 `ChordSpan` 均匀切成 N 条同音高音符 (力度取 `velocityMin` 档), 最后一条吸收余数 ⇒ 总时值守恒。本参数是**整数**; 若要按声部名分别给切分, 请用相邻的 `voiceSubdivisions` (**对象**, 例 `{"Bass": 8}`), 勿把对象写进本键。只作用于 `materialSource:"theory"` 的和声声部, 只允许与它同给; 否则或越界/非整数 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`/`range`) |
| `voiceSubdivisions` | `object` | 否 | `1`（摘自说明） | 按声部名给值的切分覆盖表 [ADR-0035]： `{"Bass": 8, "Soprano": 1}`。本参数必须是对象；全声部同一切分请用 `voiceSubdivision`（整数 1..=16），勿把整数写进本键。单位与 `voiceSubdivision` 一致 (每个和弦跨度切成几条, 1..=16)。组合规则: 列出的声部用表里的值, **没列出的沿用 `voiceSubdivision`** (缺省 1)。键必须是该风格预设的和声声部名 (含 `"Drums"`/`"Melody"` 在内的非声部名 ⇒ `INVALID_PARAMETER_RANGE` 带 `part`+`allowedParts`, ⛔ 静默忽略); 非整数/越界同码。空对象 `{}` 合法 = 无覆盖。只允许与 `materialSource:"theory"` 同给 |
| `onsetsPerBar` | `integer` | 否 | `该流派拍号一小节的`（摘自说明） | 鼓组与旋律的**每小节**音头数 [ADR-0036]: 单位 = 每小节 (⛔ 与 `voiceSubdivision` 的"每个和弦跨度"不是同一个量)。缺省 = 该流派拍号一小节的 16 分格位数 (4/4⇒16, 3/4⇒12, 2/4⇒8, 6/8⇒12, 7/8⇒14)。下界 1; 上界 = 该拍号格位数 (由 `yeban-theory` 判定), 超过 ⇒ `INVALID_PARAMETER_RANGE` (带 `maxOnsetsPerBar`+`hint`, ⛔ 静默夹紧)。只作用于鼓组与旋律, 要求 `includeDrums` 或 `includeMelody` 至少一条为 true |
| `velocityMin` | `integer` | 否 | `96` | 生成音符的力度**下档** [ADR-0037]: 单位 = MIDI velocity。取值 0..=127, 缺省 96。消费点: 和声声部全部音符 + 鼓的非重音 + 旋律的非和弦音。支持条件: `materialSource:"theory"` 在场, 或鼓/旋律任一在场 (外部素材自身的力度不被覆盖); 既不走 theory 也无鼓/旋律生成时给键 ⇒ `INVALID_PARAMETER_RANGE`; 越界 ⇒ `INVALID_PARAMETER_RANGE`。与 `velocityMax` 的相对界 (`min <= max`) 同在此判定 (⛔ 不支持反重音)。⛔ 不改音符身份: 音符 id 与不传时逐条对齐 |
| `velocityMax` | `integer` | 否 | `112` | 生成音符的力度**上档** (重音档) [ADR-0037]: 单位 = MIDI velocity。取值 0..=127, 缺省 112 = 逐字节维持既有输出。消费点: 鼓 `hit.accent==true` 与旋律 `chord_tone==true` (即既有"重音 112 其余 96"里的那个 112)。约束与拒绝形状同 `velocityMin` (含 `min <= max`); 与 `velocityMin` 相等 ⇒ 全曲单档 (合法, 不视作错误) |
| `melodyLower` | `integer` | 否 | `48` | 旋律声部音高窗口的**下端** [ADR-0038]: 单位 = **MIDI 音高值** (⛔ 不是八度号、⛔ 不是半音偏移)。取值 0..=127, 缺省 48。消费点: 仅旋律生成路径 (`melody_over_chords`); 要求与 `includeMelody:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`)。越界同码; 相对界 (`melodyLower <= melodyUpper`) 同在此判定。窗口内没有该调式的音 ⇒ 由 `yeban-theory` 判定并原样转发 (带 `theoryStep:"melody_over_chords"`)。⛔ 不筛点、⛔ 不改时值: 只有音高变。跳进上界是另一个键 `melodyMaxLeap` [ADR-0039] |
| `melodyUpper` | `integer` | 否 | `84` | 旋律声部音高窗口的**上端** [ADR-0038]: 单位 = MIDI 音高值。取值 0..=127, 缺省 84 (= theory 的 `MELODY_UPPER_BOUND`) ⇒ 逐字节维持既有输出。约束与拒绝形状同 `melodyLower` (含 `melodyLower <= melodyUpper`); 与 `melodyLower` 相等 = 单音音域 (合法: theory 实测把整条旋律压成那一个音高, onset 数不变) |
| `melodyMaxLeap` | `integer` | 否 | `12` | 旋律**相邻两音的跳进上界** [ADR-0039]: 单位 = **半音距离** (⛔ 不是 MIDI 音高值、⛔ 不是八度号)。取值 0..=127, 缺省 12。`0` 合法 = 只允许同音反复。消费点与 `melodyLower`/`melodyUpper` 同一个 (只被 `melody_over_chords` 读取), 要求与 `includeMelody:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 越界同码。⛔ 不筛点、⛔ 不改时值: 只有音高变; 窗口里没有满足上界的音阶音时由 `yeban-theory` 判定并原样转发 (带 `theoryStep`) |
| `melodySeed` | `integer` | 否 | —（说明未给） | 旋律**取音种子** [ADR-0045]: 单位 = 无单位整数 (u64)。同一个数 + 同一组其余参数 ⇒ 同一条旋律 (确定性)。缺省不给 = 沿用由段落 `EntityId` 派生的种子 (**每个段落不同**) ⇒ 契约里不写 `default`/`maximum`。消费点: 仅旋律生成路径, 要求 `includeMelody:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 非整数/负数/浮点同码。换种子改的是**音高选择**与随之的力度档 ⇒ 起点/时值/音符 id 逐条不变; 可行性随种子移动, 无解由 `yeban-theory` 判定并原样转发 (带 `theoryStep`), ⛔ 静默放宽或换种子重试 |
| `harmonySeed` | `integer` | 否 | —（说明未给） | **和声编排种子** [审计 N3]: 单位 = `u64` 整数。缺省不给 = 走向取流派首选、音阶取 `primary_scale`。给了 = `scale` 缺席时音阶改由种子抽取、走向改由种子抽取 (与 `melodySeed` 同一支"换个数再来一版"语义, 消费点不同)。要求 `materialSource:"theory"` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); `progression` 显式给了时种子抽的走向无槽位可消费, 同码 (要固定走向就去掉种子, 要换一版就去掉走向)。本键不兼作鼓种子 (theory 的鼓生成没有种子入参) |
| `harmonyMaxVoiceJump` | `integer` | 否 | `12` | 和声声部相邻和弦间的跳进上界 [ADR-0040]：单位 = 半音距离（同声部前后音高差）。取值 0..=127; 缺省不给 = 不覆盖 theory 出厂值 (3/4 声部同为 12)。消费点: 仅和声生成路径 (`voice_leading::realize`, 3 与 4 声部都接线), 只要求与 `materialSource:"theory"` 同给。越界 ⇒ `INVALID_PARAMETER_RANGE` (带 `field`+`value`+`range`)。`0` 合法 (和弦不动); 某上界在该进行里可不可行随进行移动, 由 `yeban-theory` 判定并原样转发 (带 `theoryStep`), ⛔ 静默放宽。⛔ 不筛和弦、⛔ 不改时值: 只有和声声部音高变。与 `melodyMaxLeap` 是两个键 (那个管旋律线相邻两音) |
| `swingPermille` | `integer` | 否 | —（无固定缺省） | 鼓网格的**摇摆比例** [ADR-0041]: 单位 = **千分比** (每对相邻格位里第二个 onset 向后推移的比例; 500 = 平直不推, 1000 = 推到半个格位)。取值 500..=1000。⛔ 没有固定缺省值: 不给 = 不覆盖该流派登记的摇摆值 (随流派移动) ⇒ 契约里不写 `default`。消费点: 仅鼓轨网格, 要求与 `includeDrums:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 越界同码。⛔ 不筛点、⛔ 不改音色/力度/时值: 只改 `tick`。与 `onsetsPerBar`、`drumDensity` 是不同的轴 |
| `drumBackbeat` | `integer` | 否 | —（说明未给） | 鼓的军鼓落点 [ADR-0043]：单位 = 拍序号（第 0 基；打在能被它整除的拍起点上； `1` = 每一拍都打, ⛔ 不是"不打军鼓"; 3/4 上 `2` = 第 0、2 拍)。取值 1..=该流派拍号的拍数 (上界随拍号移动 ⇒ 契约里不写 `maximum`/`default`)。缺省不给 = 不覆盖 theory 的派生值。消费点: 仅鼓轨, 要求与 `includeDrums:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 越界由本层先拒 (带 `field`+`value`+`range`)。本键会加/筛击点 (与 `swingPermille` 只推 tick 不同)。该落点在此拍号下产不产得出鼓点由 `yeban-theory` 判定并原样转发 (带 `theoryStep`) |
| `drumStyle` | `string` | 否 | —（无固定缺省） | 鼓的**底鼓口径** [ADR-0044]: 单位 = 档位名 (⛔ 数字、⛔ 枚举下标)。`"metric"` = 底鼓落在**组起点**; `"four-on-the-floor"` = 底鼓落在**每一个拍的起点**。候选 = theory 的 `DrumStyle` 词表 (契约 `enum` 与错误载荷 `accepted` 同源生成)。⛔ 没有固定缺省值: 不给 = 不覆盖该流派登记的口径 ⇒ 契约里不写 `default`。消费点: 仅鼓轨, 要求与 `includeDrums:true` 同给, 否则 ⇒ `INVALID_PARAMETER_RANGE` (带 `hint`); 未知取值同码 (带 `accepted`), ⛔ 静默降级成 `metric`。本键只动底鼓。与 `drumBackbeat`/`swingPermille`/`onsetsPerBar`/`drumDensity` 是不同的轴 |
| `beatGrouping` | `array` | 否 | —（说明未给） | 鼓网格的拍内分组 [ADR-0046]：单位 = 拍数序列，逐项 = 该组拍数（非 tick、非 "每小节打几下"); item = 正整数。缺省不给 = 不覆盖拍号自身的度量层级 ⇒ 契约里不写 `default`。合法形状随拍号移动: 逐项 >= 1 且总和 == 该拍号的拍数 (4/4 ⇒ `[4]`/`[2,2]`/`[1,1,1,1]`), 唯一判者是 theory 的 `BeatGrouping::new` ⇒ 契约里不写 `maximum`; 不合法 ⇒ `INVALID_PARAMETER_RANGE` (带 `field`+`value`+`beatsPerBar`), ⛔ 夹紧、⛔ 静默降级。消费点: 仅鼓轨, 要求与 `includeDrums:true` 同给。本键改分派与重量 (组起点决定底鼓与吊镲落点、重音档跟着变), ⛔ 不改网格 |
| `materialClipIds` | `array` | 否 | —（说明未给） | **指名材料表**: 单位 = 片段池条目身份数组 (ULID 字符串, 第 `i` 项喂第 `i` 个声部); item = 实体身份字符串。缺省不给 = 可用材料按 `clip_pool` 顺序轮询分配。长度必须**恰等于**该流派的**和声**声部数 (3 或 4); 每一项必须在 `clip_pool` 里存在且是可用 MIDI 材料 (至少一个音符), 重复项允许。只允许与 `materialSource:"project"` (或缺省) 同给, 与 `progression`/`melodySeed` 等 theory 键互斥 (同给必有一边被静默忽略 ⇒ 响亮拒)。长度不符 ⇒ `INVALID_PARAMETER_RANGE`; 条目不存在或不是可用材料 ⇒ `CLIP_NOT_FOUND` |
| `partTracks` | `array` | 否 | —（说明未给） | **复用既有音轨**: 单位 = 音轨身份数组 (ULID 字符串, 第 `i` 项是第 `i` 个声部的目标音轨); item = 实体身份字符串。缺省不给 = 每个声部新开一条确定性派生轨。长度必须**恰等于**声部总数 (含 `includeDrums`/`includeMelody` 追加的声部); 每一项必须在 `project.tracks` 里存在且是 `TrackKind::Midi`; **不允许重复项**。复用的轨不改名不改电平, 路由按现状补齐 (缺节点/缺边才补)。长度不符/重复 ⇒ `INVALID_PARAMETER_RANGE`; 轨不存在或不是 MIDI 轨 ⇒ `TRACK_NOT_FOUND`。与 `materialClipIds` 正交, 与 `materialSource` 两条路径都可同给 |
| `autoMerge` | `boolean` | 否 | `false` | [ADR-0029]：缺省 false = 只建提案。true = 同次调用内背靠背执行既有 `yeban_merge_proposal` 合并，响应 = 提案回执 ⊕ 合并回执；第二步失败 ⇒ 提案保持 Open，错误 `data` 带 `proposalCreated:true` + `proposalId` + `proposalRemainsOpen:true` |
| `mergeCommitMessage` | `string` | 否 | `同手动合并的既有缺省`（摘自说明） | [ADR-0029]: `autoMerge` 合并提交的信息, 只随 `autoMerge:true` 生效; 缺省同手动合并的既有缺省 `"merge proposal {id}"`；约束：≤2000 |
| `dryRun` | `boolean` | 否 | `false` | 只读模拟校验 |
| `includeOps` | `boolean` | 否 | `false` | 是否回传完整 op 载荷: 缺省 false = 只回结构化字段 (willCreate + opCount/opKinds), true = 额外回传逐条 ops (审查用途) [BASELINE-006] |

## 错误码

调用失败时 `result.error.code` 取下列之一：

- `STYLE_NOT_FOUND`
- `CYCLE_DETECTED`

## 许可清单

- 调用作用域（许可）：`app:admin`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。
- 副作用等级：`project-state`（`sideEffecting: true`）；`dryRun: true` 时只校验、不改状态。
- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。
