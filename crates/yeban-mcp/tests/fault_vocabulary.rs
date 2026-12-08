//! **错误报文的机器可读词表**（`data.reason`）的黄金表与零覆盖普查。
//!
//! ## 为什么要有这一份
//!
//! `mod-sfz` 的一次普查发现"44 个 `Display` 臂里 41 个**零断言**"、
//! `mod-theory` 实测"把 5 条 `Display` 改坏**全绿**"。本 crate 的错误出口
//! 用的是 `data.reason`（机器可读）而不是 `Display`，因此同一类风险在这里的形状是：
//! **一个 `reason` 写下了、也从没有任何判据提到它** —— 改坏它（改名、改条件、
//! 甚至把整条分支删掉换成别的 reason）没有任何东西会红。
//!
//! 本文件把这件事变成机制，用**三条**判据：
//!
//! | 判据 | 性质 | 它挡住的改动 |
//! | :--- | :--- | :--- |
//! | [`the_reason_vocabulary_is_the_published_list`] | 生产区**可分类**的 `reason` 集合 **==** 黄金表 | 偷偷改名 / 新增 / 删除一个 `reason` |
//! | [`every_reason_is_asserted_somewhere`] | 黄金表里的每一个都被**某条判据**提到（少数登记为不可达） | 新增一个零覆盖的 `reason` |
//! | [`every_reason_occurrence_is_classified_or_explicitly_registered`] | 每一次 `"reason"` 出现都必须分类；看不见的**逐条登记** | 换一种扫描器看不见的写法（#340 的盲区） |
//!
//! ⚠ 口径（刻意宽松，因此"零覆盖"是**下界**，不会把已覆盖的误报为缺口）：
//! 判据侧 = 任何一处 `"<reason>"` 字面量出现（`assert_eq!` / `json!` / 注释都算）。
//!
//! ## #340：为什么站点普查是必须的
//!
//! 旧扫描器只认 `"reason": "字面量"`（键后**紧跟**字符串）。生产区里 204 个
//! `"reason"` 键站点中有 **11 个**不是这个形状（变量 / `format!` / `map.insert` /
//! 外部枚举的 `as_str()`），旧实现**静默**漏掉它们 —— 守卫因此"绿"在看不见的地方。
//! 现在每次出现都被分类；`Dynamic`（运行时才定值）与 `ArgumentName`（只是参数名）
//! 必须逐条登记并写明退役条件；`Unclassified` 也必须逐条登记（未登记即红并点名
//! file:line；登记项的出现次数必须精确匹配，见 [`EXEMPT_UNCLASSIFIED_REASON_SITES`]）。
//! 新扫描器解析出了旧实现看不见的两条真实 reason：
//! `placementFieldNotApplicable` / `unknownPlacementField`（词表 144 → 146）。
//!
//! ## 登记为"本平台不可达"的那一个
//!
//! `indexTooLarge` 只在 `usize` 窄于 `u64` 的平台上可达
//! （`read_usize` 做 `usize::try_from(u64)`；64 位平台上这一步**永不失败**）。
//! 因此它在本机与 CI 的 64 位腿上不可观测，**如实登记**而不是硬造一条假判据。

//! ## 冻结摘要与文档表（R70②/R78④：两方向）
//!
//! `reason` 面的**规范文本**（文件按路径排序 → reason 按首次出现顺序 → 键按源码顺序）
//! 的 SHA-256 是下面这个字面量。判据 `the_reason_surface_digest_is_frozen_and_documented`
//! 同时核对**两个方向**：`sha256(规范文本) == 常量` **且** 本表 `contains(常量)`
//! （用 `include_str!` 把本文件读回来）—— 表与代码不许各说各话。
//!
//! | 面 | reason 数 | 规范行数 | SHA-256 |
//! | :--- | ---: | ---: | :--- |
//! | `reason`（**可分类**面：字面量 ＋ 可解析的字面量 `let` ＋ **调用点传播**，含顺序） | 354 | 1670 | `b320446dc3df3d61b9ddb31a96f75e8c3d3c84e6329e8f5ff1259b406e85367c` |
//!
//! ⚠ T-FIX-1086（2026-11-29，活尖端 `495f9102`）：`yeban_render_sfz_wav` 的全静音回执
//! 新增 `silentRender` 对象（`reason` 两值 `allNotesBuiltinSilence` / `allNotesSilent`，
//! 各带 `hint` / `noteFilter` / `notesInWindow` / `notesScheduled` / `notesSilenced` /
//! `notesUnmatched` / `notesUsingBuiltinSilence` / `reason` 8 个同级键）⇒ reason 数
//! 346 → 348、规范行数 1521 → 1539（2 reason 行 ＋ 16 键行）；**新摘要照抄判据自己的报出值**
//! （本表里那一位与 `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⭐ T-FIX-2005347（本支，活尖端 `f1a025ba6`）：6 条新 reason 进入黄金表与规范文本
//! （`addTrackIdMustBeString` / `invalidAddTrackId` —— `domain/notes.rs` 的 AddTrack
//! 身份推导；`renderNotFound` / `renderTaskSpawnFailed` / `renderTaskWorkerPanicked` ——
//! `domain/render_task.rs` 的主渲染任务面；`sampleLibraryMissing` —— `domain/preset.rs`
//! 的样本库缺失）＋ 3 处动态站点逐条登记（`domain/render.rs:2226` 的结构化 nextStep、
//! `domain/render_task.rs:275` 的 `reason.clone()` 转发、`output_schema.rs:530` 的第 3 处
//! 类型声明）⇒ reason 数 385 → 395、规范行数 1773 → 1831；生产区 `.rs` 文件 61 → **62**
//! （新增 `src/domain/name_refs.rs`，T-FIX-563；该提交的钉入值本身已滞后一名，见判据内注释）。
//! **新摘要照抄判据自己的报出值**（本表里那一位与 `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⭐ T-FIX-2005469（本支，活尖端 `acf5882e`）：6 条新 reason 进入黄金表与规范文本
//! （`admRequiresBw64` —— `domain/render.rs` 的 ADM 容器拒绝；`audioClipTransform` /
//! `audioClipTransformOnLoop` —— 音频片段弹性变换与循环上非恒等弹性参数的拒绝；
//! `contributionsRequiresPcmContainer` —— `contributions` 只支持无损 PCM 容器；
//! `lossyEncodeFailed` / `lossyUnsupportedSampleRate` —— 有损编码失败与不支持的导出采样率）
//! ⇒ reason 数 395 → 401、规范行数 1831 → 1868（6 reason 行 ＋ 31 键行）。
//! **新摘要照抄判据自己的报出值**（本表里那一位与 `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⭐ T-FIX-2014456（本支，活尖端 `3a06e8b2`）：`yeban_audition_proposal` 的 5 条新 reason
//! （`auditionNoDifference` / `invalidSeconds` / `missingProposalId` / `proposalNotOpen` /
//! `secondsOutOfRange`，载荷键与 `domain/mod.rs:7458–7522` 的发出点逐一对过）进入黄金表与规范文本
//! ⇒ reason 数 405 → 410、规范行数 1889 → 1909（5 reason 行 ＋ 15 键行）；
//! 另删 `domain/render.rs:2226` 的陈旧动态站点登记（`ignoreStripDevices` 的 `json!(if …)` 已不在
//! 生产区）、`output_schema.rs` 的动态站点登记 3 → 2（`strip_next_step_schema()` 已不在生产区）。
//! **新摘要照抄判据自己的报出值**（本表里那一位与 `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ `ADR-0030`（`yeban_export_stems`）：两条新字面站点 `masterBusTrack` /
//! `notASourceNode`（各带 `trackId` / `name` / `reason` 三个同级键）进入规范文本
//! ⇒ 164 → 166 个 reason、742 → 750 行；**新摘要照抄判据自己的报出值**（本表里那一位
//! 与 `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值 —— 两者不许各说各话）。
//! ⚠ 同一批还把生产区 `.rs` 文件分母从 **44** 推到 **45**（新增 `src/domain/stems.rs`）。
//!
//! ⚠ SVS（`synthesize_singing` / `svs_job`）：16 条新字面站点进入规范文本
//! ⇒ 216 → 232 个 reason、940 → 993 行；生产区 `.rs` 文件分母 45 → 46（新增 `src/domain/svs.rs`）；
//! **新摘要照抄判据自己的报出值**（本表里那一位与 `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//! ⚠ 效果器宿主（本支）：`domain/render.rs` 的 `pluginEffectActivate`（`reason` / `node` 2 键）
//! 与 `pluginEffectLoad`（`reason` / `pluginPath` / `pluginId` 3 键）2 条新字面站点进入规范文本
//! ⇒ 235 → 237 个 reason、1005 → 1012 行（2 reason 行 ＋ 5 键行）；**新摘要照抄判据自己的报出值**
//! （本表里那一位与 `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ 内嵌采样（本支）：新增 `src/domain/embed_samples.rs` ⇒ 生产区 `.rs` 文件 47 → 49
//! （本合入另有 `src/domain/preset.rs`，见下条）；7 处新 `samplerUnreadable` 字面站点
//! （`reason` 键站点 263 → 270），其中渲染腿的绑定哈希非法分支给 `samplerUnreadable` 多一个
//! `embeddedHash` 键 ⇒ reason 数不变（仍是 237）、规范行数 1012 → 1014
//! （本条只多 1 个键行，另 1 行见下条）；**新摘要照抄判据自己的报出值**
//! ⚠ 夜半原生预制线：新增 `src/domain/preset.rs` ⇒ 生产区 `.rs` 文件 47 → 49
//! （与上条合计）；`yeban_save_project` 的收据多 `embeddedPresets` 一键 ⇒ reason 数不变、
//! 1012 → 1014 行（本条只多 1 个键行）；**新摘要照抄判据自己的报出值**
//! （本表里那一位与 `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ 整曲总览图（本支）：新增 `src/domain/song_overview.rs` ⇒ 生产区 `.rs` 文件 48 → 49；
//! 2 处新 `reason` 字面站点（`unknownResolution` 与经 `PROVIDER_UNAVAILABLE_REASON`
//! 常量解析的 `providerUnavailable`，`reason` 键站点 270 → 272）⇒ reason 数 237 → 239、
//! 规范行数 1013 → 1021（2 reason 行 ＋ 6 键行）；**新摘要照抄判据自己的报出值**
//! （本表里那一位与 `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ ARA 宿主（本支）：`domain/mod.rs` 的 `araSessionNotFound` 字面站点（键
//! `reason` / `loadedSessionIds`）⇒ reason 数 239 → 240、规范行数 1022 → 1025
//! （1 reason 行 ＋ 2 键行）；`reason` 键站点 272 → 273、字面站点 261 → 262、
//! 总出现 275 → 276；生产区 `.rs` 文件 50 → 51（新增 `src/domain/ara.rs`，
//! 该文件本身不含 `reason` 键）；**新摘要照抄判据自己的报出值**（本表里那一位与
//! `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ 整曲总览图 Phase 2（本支）：`domain/song_overview.rs` 新增 2 个 reason
//! （`invalidExpectedLevels` 2 处字面站点、`unknownProfile` 1 处）⇒ reason 数
//! 240 → 242、规范行数 1025 → 1032（2 reason 行 ＋ 5 键行：`invalidExpectedLevels`
//! 带 `received` / `reason` / `section` 3 键，`unknownProfile` 带 `accepted` /
//! `reason` 2 键）；`reason` 键站点 273 → 276、字面站点 262 → 265、总出现
//! 276 → 279；新摘要
//! `7dc30cc50e9f77a5b482ee44345e547da301a6f2e619720b35145987f4459d7a`
//! 由本判据的 `left:` 报出值照抄（本表里那一位与
//! `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ OTCP（ADR-0070，本支）：`domain/otcp.rs` 的 `fault_for` 19 个 reason
//! （各带固定键集，合计 19 reason 行 ＋ 56 键行）＋交付待定 `noActiveProject`
//! （`pending` / `reason` 2 键）⇒ reason 数 242 → 262、规范行数 1032 → 1108；
//! `reason` 键站点 276 → 298；生产区 `.rs` 文件 51 → 52（新增 `src/domain/otcp.rs`）。
//! 新摘要 `880b469e6471bf7220cb59c71d3dc1dfa2c0de990b66aa6a942c6d7ded44f5b5`
//! 由本判据的 `left:` 报出值照抄（本表里那一位与
//! `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ 手动相位对齐（本支）：`setTrackDelay` 的 2 处新字面站点
//! （`delayUnitAmbiguous` / `delayUnitRequired`，各带 `field` / `reason` /
//! `unitFields` 3 键）＋ `reject_unknown_keys` 的 2 处新调用点
//! （`unknownSetTrackDelayField` / `unknownSetClipPlacementOffsetField`，
//! 各带 `reason` / `unsupportedFields` / `supportedFields` 3 键）⇒ reason 数
//! 242 → 246、规范行数 1032 → 1048（4 reason 行 ＋ 12 键行）；`reason` 键站点
//! 276 → 280、字面站点 265 → 269、总出现 279 → 283（恒等式仍闭合：280 =
//! 字面 269 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；283 = 280 ＋ 参数名 3）。
//! `setClipPlacementOffset` 复用已有的 `placementTrackNotFound` /
//! `clipPlacementNotFound`（与 `setClipPlacementDuration` 同一载荷形状，
//! 键集不变 ⇒ 不增行）。新摘要
//! `42587d756ab7438beca89f114bc89843fa0d049daaf76a0cfc351a29554ceae4`
//! ⚠ Songmap HTML 报告（本支）：`domain/song_overview.rs` 新增 2 处 `reason`
//! 字面站点（`unknownFormat` 带 `reason` / `accepted` 2 键、
//! `includePngPathRequiresJson` 带 `reason` 1 键）⇒ reason 数 246 → 248、
//! 规范行数 1048 → 1053（2 reason 行 ＋ 3 键行）；`reason` 键站点 280 → 282、
//! 字面站点 269 → 271、总出现 283 → 285；新摘要
//! `66c039bb99aac4b168b9ed7aee3bd1945d3fa6692e8fe502edcfa43008defc18`
//! 由本判据的 `left:` 报出值照抄（本表里那一位与
//! `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ 合入 OTCP × 相位对齐 × HTML（本合入）：三支并集 ⇒ reason 数 248 → 268、
//! 规范行数 1053 → 1129（20 reason 行 ＋ 56 键行）；`reason` 键站点 282 → 304、
//! 字面站点 271 → 293、总出现 285 → 307（恒等式仍闭合：304 = 字面 293 ＋ 可解析
//! `let` 2 ＋ 运行时 6 ＋ 传播 3；307 = 304 ＋ 参数名 3）；生产区 `.rs` 文件
//! 52 → 53（新增 `src/domain/otcp.rs`）。新摘要
//! `656189ceae6bbd48a8b7c14a7cc444ba0eca877de5e4e9371c73a9531bf78233`
//! ⚠ MoveTrack MCP 工具（本合入）：`domain/mod.rs` 的 `plan_move_track` 新增 2 处
//! `reason` 字面站点（`alreadyAtTargetIndex` 4 键 / `masterBusTrackCannotBeMoved`
//! 4 键）⇒ reason 数 268 → 270、规范行数 1129 → 1139（2 reason 行 ＋ 8 键行）；
//! `reason` 键站点 304 → 306、字面站点 293 → 295、总出现 307 → 309；新摘要
//! `ec82ea38b512394533887b993414b6696db473d6a2bdde8703d0e13b675f2eb1`
//! 由本判据的 `left:` 报出值照抄（本表里那一位与
//! `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ Songmap A/B 快照对比（本支）：新增 `src/domain/compare_snapshots.rs` ⇒ 生产区 `.rs` 文件 51 → 52；
//! 2 个新 `reason` 常量（`invalidSnapshot` 4 处字面站点、`snapshotMismatch` 3 处）⇒ reason 数
//! 242 → 244、规范行数 1032 → 1040（2 reason 行 ＋ 6 键行：`invalidSnapshot`
//! 带 `detail` / `reason` / `snapshot` 3 键，`snapshotMismatch` 带 `detail` /
//! `field` / `reason` 3 键）；`reason` 键站点 276 → 283、字面站点 265 → 272、总出现
//! 279 → 286；新摘要
//! `abccf0a7e7596b631c7ddbd8259fed4f24d1c154ecfc75e0c5667c5fe7fd1d04`
//! 由本判据的 `left:` 报出值照抄（本表里那一位与
//! `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ 人性化 ROI clip-ops（本支）：`velocityShapeClip` / `chordStaggerClip`
//! 2 条新 `unknown*ClipField`（`reject_unknown_keys` 传播，各带 `reason` /
//! `supportedFields` / `unsupportedFields` 3 键）⇒ reason 数 272 → 274、
//! 规范行数 1147 → 1155（2 reason 行 ＋ 6 键行）。新摘要
//! `bdc5e7d8b55b499ed6fd1b7269025c87b27d144e7232aac5b85c5c73ddfb13b4`
//! ⚠ 自动相位对齐第二层（本支）：新增 `src/domain/phase_align_auto.rs` ⇒ 生产区
//! `.rs` 文件 54 → 55；8 处新 `reason` 站点（`maxLagOutOfRange` ×2、
//! `sameReferenceAndTarget`、`lowCorrelation`、`compensationOutOfRange`、
//! `trackNotFound` ×2，另 `providerUnavailable` 1 处经 `PROVIDER_UNAVAILABLE_REASON`
//! 常量解析 —— 扫描器把 8 处全计入字面类，字面站点 293 → 301）⇒ reason 数
//! 268 → 272、规范行数 1129 → 1150（4 reason 行 ＋
//! 17 键行）；`reason` 键站点 304 → 312、总出现 307 → 315（315 = 312 ＋ 参数名 3）。
//! 新摘要 `3c81a7022e15130bf2891e5a25e1a101ac917dd8c1d810f952883ebc0dc0b63e`
//! 由本判据的 `left:` 报出值照抄（本表里那一位与
//! `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ `#274`：摘要随"登记位置搬进 provider"重钉（集合不变、顺序变了）；
//! 见 `FROZEN_REASON_SURFACE_SHA256` 的沿革注释。
//! ⚠ `#340`：摘要**只覆盖可分类面**。运行时站点（`format!` / 转发入参 /
//! 外部枚举 `as_str()`）不贡献值，逐条登记在 `EXEMPT_DYNAMIC_REASON_SITES`。
//! ⚠ `#341`：三个 `as_str()` / `format!` 站点退役成 `match` 字面量 ⇒ 运行时站点
//! 9 → 6 处、可分类面 150 → 156 个 reason（摘要同批重钉）。
//!
//! ⚠ 雨窗空轨豁免（本合入）：`domain/stems.rs` 新增 `emptyTrack` 字面站点
//! （`name` / `reason` / `trackId` 3 键）⇒ reason 数 278 → 279、
//! 规范行数 1176 → 1180（1 reason 行 ＋ 3 键行）；`reason` 键站点 321 → 322；
//! 数值按判据报出（新摘要见本表）。
//!
//! ⚠ stdio provider 接线（本支）：真实 provider 自 `yeban-app` 迁入本 crate
//! ⇒ 生产区 `.rs` 文件 55 → 57（新增 `src/song_overview_provider.rs` /
//! `src/phase_align_auto_provider.rs`）；随之迁入 3 处字面站点
//! （`samplerUnreadable` 1 处，键集与既有登记同形 ⇒ 规范行数不变；
//! `renderFailed` 2 处、`cause` / `reason` 2 键，本 crate 生产面新词）
//! ⇒ reason 数 279 → 280、规范行数 1180 → 1183（1 reason 行 ＋ 2 键行）；
//! `reason` 键站点 322 → 325；新摘要照抄判据自己的报出值（见本表）。
//!
//! ⭐ 本支（set_hdcc）继承 main tip 的 `notesEmpty.reason` 新站点
//! （`domain/sfz.rs` 的结构体字段 ⇒ 运行时盲区）⇒ 显式登记第 6 条豁免：
//! 键站点 345 → **346**、总出现 349 → **350**、运行时站点 6 → **7**。
//! ⛔ 不放宽扫描器、⛔ 不把新站点悄悄塞进"可分类"。
//!
//! ⚠ T-FIX-375（本支）：`domain/import_audio.rs` 的导入即拒闸门新增
//! `unsupportedChannelLayout` 1 条字面站点（`channels` / `reason` /
//! `supported` 3 键）⇒ reason 数 308 → **309**、规范行数 1316 → **1320**
//! （1 reason 行 ＋ 3 键行）；`reason` 键站点 372 → **373**、字面站点
//! 353 → **354**、总出现 377 → **378**。新摘要
//! `3506705d233423f180f9b6dd03401deb9e2e58e246553692b63912fb71810699`
//! 由本判据的 `left:` 报出值照抄（本表里那一位与
//! `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ T-FIX-439（本支）：`domain/notes.rs` 的 `reject_fade_on_non_audio_clip` 新增
//! 1 处 `"reason": "placementFieldNotApplicable"` 字面站点（多带 `clipContent` /
//! `clipId` 2 键；该 reason 已存在 ⇒ **reason 数不变** 309）⇒ `reason` 键站点
//! 373 → **374**、字面站点 354 → **355**、总出现 378 → **379**、规范行数
//! 1320 → **1322**（只多 2 个键行）。新摘要
//! `e6f78822136ce2694851e625ca901a0e51d44d8e53d8daa93e8db6991c3df0f3`
//! 由本判据的 `left:` 报出值照抄（本表里那一位与
//! `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。
//!
//! ⚠ T-ISS-MWYVY3CZ-r2（返工，hub seq 18361）：T-FIX-955 的 `point.tick` 解析在
//! `domain/automation.rs:1018` 留下一个动态 `"reason": reason` 站点（`fault`
//! 闭包的入参）。原交付（基线 `08a0c692`，324/1400）已 approved+collected 但贴不
//! 上现行尖端：8a9f8cea（T-FIX-957）先把该站点塞进动态豁免表暂绿，b24f4a1e
//! （T-FIX-964）又改了表状态。返工在活尖端 `b24f4a1e` 上重做：闭包改成具名辅助
//! 函数 `tick_fault`（`reason` 是最后一个形参），8 个调用点各送一个字符串字面
//! 量 ⇒ 六个新 reason（`missingTick` / `nonNumericTick` / `negativeTick` /
//! `nonFiniteTick` / `nonIntegerTick` / `tickOverflow`，各带 `field` /
//! `reason` / `received` / `min` / `max` / `expected` / `nextStep` 7 键）进词表
//! 与载荷表，同时把 8a9f8cea 的临时豁免条目退役 ⇒ reason 数 319 → **325**、
//! 规范行数 1360 → **1408**（6 reason 行 ＋ 42 键行）；`reason` 键站点 377 →
//! **377** 不变（运行时 15 → 14、传播 3 → 4，此消彼长）、总出现 388 → **388**
//! 不变（恒等式仍闭合：377 = 字面 357 ＋ 可解析 `let` 2 ＋ 运行时 14 ＋ 传播
//! 4；388 = 377 ＋ 参数名 9 ＋ 未分类登记 2）。本行计数的旧值 318/1352 是
//! 8a9f8cea 留下的陈旧数（与 `REASON_SURFACE_*` 常量 319/1360 脱节），本次一
//! 并对齐到新常量 325/1408。新摘要
//! `ccaa1e0897d4c649f026c1e132dc28357685dd748977dafb915a43a08a63ff66`
//! 由本判据的 `left:` 报出值照抄（本表里那一位与
//! `FROZEN_REASON_SURFACE_SHA256` 在同一次提交里一起换成新值）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use yeban_mcp::undo_session::read_rust_sources;

/// 本轮开工基线上**生产区**里**可分类**的全部 `reason` 值（排序）：
/// 字面量 ＋ 同函数内可解析的字面量 `let`（#340 起）＋ **调用点传播**出来的入参
/// （2026-10-28 起, 见 [`PROPAGATED_REASON_SITES`]）。⛔ 真看不见的运行时站点不进这张表，
/// 由 [`EXEMPT_DYNAMIC_REASON_SITES`] 逐条登记。
/// 这是黄金表：任何改名 / 新增 / 删除都必须**故意**改这一行。
/// ⭐ T-FIX-960：`domain/render.rs` 的 `master_cap_tests` 曾让旧 `production_region`
/// 把其后的 `"reason": "engineSource"` 字面站点挡在扫描之外；T-FIX-744 改成抹除
/// **全部** `#[cfg(test)]` 条目后，这两处已被生产区自然看到。
///
/// 本表保留为显式审计锚：即使扫描器回归，`engineSource` 仍会被加入集合/载荷，
/// 不会静默丢词。⛔ 它不是放宽口径；新增盲区仍须逐条登记并复核。
///
/// ⭐ pack124 组装尖端重钉（2026-12-08，活尖端 `3d55fb972`）：`63a746631` 把 15 个
/// `reject_*_fields` 统一进 `reject_unknown_keys_full`（`reason` 是第 4 个形参，末参是
/// `hint`），`76ec8b53e` 又把它们宏化（`define_key_rejectors!`）⇒ 调用点传播失效，
/// 56 条 `unknown*Field` / `unknown*ClipField` 从可分类面消失（规范面 410 → 354）。
/// 它们仍是真实运行时输出（宏生成的 rejector 在生产 op 处理里被调用，如
/// `domain/notes.rs:5858` / `:6549`），故不删词：改由本表显式盲区登记，载荷键沿用
/// 各条在 `GOLDEN_REASON_PAYLOADS` 里的既有登记（`_full` 的自定义 `supported*Fields`
/// 与 `hint` 键亦如实保留）。扫描器跟进 `reason` 参数的方案未采纳：`reason` 不是
/// `_full` 的末参，且字面量藏在宏调用里，传播口径要重写，不在本片边界内。
const SCANNER_BLIND_LITERAL_REASONS: [&str; 57] = [
    "engineSource",
    "unknownAddChordField",
    "unknownAddNotesField",
    "unknownAddRoutingNodeField",
    "unknownAddTrackField",
    "unknownChordStaggerClipField",
    "unknownConnectRoutingField",
    "unknownDisconnectRoutingField",
    "unknownDuplicateClipField",
    "unknownHumanizeClipField",
    "unknownInvertClipField",
    "unknownKeySignatureField",
    "unknownMoveDeviceField",
    "unknownQuantizeClipField",
    "unknownRemoveAssetField",
    "unknownRemoveClipField",
    "unknownRemoveDeviceField",
    "unknownRemoveRoutingNodeField",
    "unknownRemoveSceneField",
    "unknownRemoveSectionField",
    "unknownRemoveTrackField",
    "unknownRetrogradeClipField",
    "unknownRoutingGainField",
    "unknownSamplerBindingField",
    "unknownSetAssetField",
    "unknownSetAuthorField",
    "unknownSetClipGainField",
    "unknownSetClipNameField",
    "unknownSetClipPlacementDurationField",
    "unknownSetClipPlacementFadeField",
    "unknownSetClipPlacementLoopField",
    "unknownSetClipPlacementMutedField",
    "unknownSetClipPlacementOffsetField",
    "unknownSetDeviceBypassedField",
    "unknownSetDeviceNameField",
    "unknownSetKeySignatureField",
    "unknownSetLyricsField",
    "unknownSetNoteExpressionField",
    "unknownSetNotePitchShapeField",
    "unknownSetNoteTimingField",
    "unknownSetParamField",
    "unknownSetPitchBendPointField",
    "unknownSetSceneOpField",
    "unknownSetSectionField",
    "unknownSetSectionOpField",
    "unknownSetTempoField",
    "unknownSetTempoPointField",
    "unknownSetTimeSignatureField",
    "unknownSetTimeSignaturePointField",
    "unknownSetTitleField",
    "unknownSetTrackColorField",
    "unknownSetTrackDelayField",
    "unknownSetTrackNameField",
    "unknownSetTrackSamplerField",
    "unknownSetTrackTuneField",
    "unknownTransposeClipField",
    "unknownVelocityShapeClipField",
];

/// 与上表配套的载荷形状（两处站点 `json!` 第一层键的并集）。
const SCANNER_BLIND_LITERAL_PAYLOADS: [(&str, &[&str]); 57] = [
    ("engineSource", &["cause", "hint", "reason"]),
    (
        "unknownAddChordField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownAddNotesField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownAddRoutingNodeField",
        &[
            "hint",
            "reason",
            "supportedAddRoutingNodeFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownAddTrackField",
        &[
            "hint",
            "reason",
            "supportedAddTrackFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownChordStaggerClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownConnectRoutingField",
        &[
            "hint",
            "reason",
            "supportedConnectRoutingFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownDisconnectRoutingField",
        &[
            "hint",
            "reason",
            "supportedDisconnectRoutingFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownDuplicateClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownHumanizeClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownInvertClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownKeySignatureField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownMoveDeviceField",
        &[
            "hint",
            "reason",
            "supportedMoveDeviceFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownQuantizeClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownRemoveAssetField",
        &[
            "hint",
            "reason",
            "supportedRemoveAssetFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveClipField",
        &[
            "hint",
            "reason",
            "supportedRemoveClipFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveDeviceField",
        &[
            "hint",
            "reason",
            "supportedRemoveDeviceFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveRoutingNodeField",
        &[
            "hint",
            "reason",
            "supportedRemoveRoutingNodeFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveSceneField",
        &[
            "hint",
            "reason",
            "supportedRemoveSceneFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveSectionField",
        &[
            "hint",
            "reason",
            "supportedRemoveSectionFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveTrackField",
        &[
            "hint",
            "reason",
            "supportedRemoveTrackFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRetrogradeClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownRoutingGainField",
        &[
            "hint",
            "reason",
            "supportedRoutingGainFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownSamplerBindingField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetAssetField",
        &[
            "hint",
            "reason",
            "supportedSetAssetFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownSetAuthorField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipGainField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipNameField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipPlacementDurationField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipPlacementFadeField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipPlacementLoopField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipPlacementMutedField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipPlacementOffsetField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetDeviceBypassedField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetDeviceNameField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetKeySignatureField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetLyricsField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetNoteExpressionField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetNotePitchShapeField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetNoteTimingField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetParamField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetPitchBendPointField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetSceneOpField",
        &[
            "hint",
            "reason",
            "supportedSetSceneOpFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownSetSectionField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetSectionOpField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTempoField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTempoPointField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTimeSignatureField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTimeSignaturePointField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTitleField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTrackColorField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTrackDelayField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTrackNameField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTrackSamplerField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTrackTuneField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownTransposeClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownVelocityShapeClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
];

pub const GOLDEN_REASONS: [&str; 407] = [
    // ⭐ T-FIX-2005347：`domain/notes.rs` 的 AddTrack 身份推导 —— 未给 `trackId` 时
    // 先校验其类型，非字符串即拒（`addTrackIdMustBeString`）。
    "addTrackIdMustBeString",
    // ⭐ T-FIX-2005469：`domain/render.rs:2503` 的 ADM 容器拒绝（`adm` 只能写 BW64）。
    "admRequiresBw64",
    "allNotesBuiltinSilence",
    "allNotesSilent",
    "araSessionLimitReached",
    "araSessionNotFound",
    "assetDecodeFailed",
    "assetDeclaredDifferently",
    "assetInUse",
    "assetNotFound",
    "assetPatchIsEmpty",
    "assetNotInPool",
    // ⭐ T-FIX-2005469：音频片段弹性变换（`domain/render.rs:6796` 等 3 处字面站点）
    // 与循环上带非恒等弹性参数的拒绝（`domain/render.rs:7515`）。
    "audioClipTransform",
    "audioClipTransformOnLoop",
    // ⭐ T-FIX-2014456：`yeban_audition_proposal` 的 5 条新 reason（`domain/mod.rs:7458–7522`
    // 的发出点；载荷键与发出点逐一对过，见 `GOLDEN_REASON_PAYLOADS`）。
    "auditionNoDifference",
    "automationLaneNotFound",
    "automationPointNotFound",
    "automationTickAmbiguous",
    "bpmOutOfRange",
    // ⭐ `ADR-0019`：`setPitchBendPoint` 的 `cents` 只收整数音分。
    "centsMustBeInteger",
    "chordStartTickMismatch",
    // ⭐ MCP-TOOL-003：`setTempoPoint` / `setTimeSignaturePoint` 的三条字面站点
    // （tick 0 必拒、删除不存在的映射点必点名）。`unknownSetTempoPointField` /
    // `unknownSetTimeSignaturePointField` **不在**本表：它们作为参数传给
    // `reject_unknown_keys`，扫描器把它登记为**动态站点**（同族的
    // `unknownSetKeySignatureField` 等也是这个待遇）。
    "tempoMapZeroTick",
    "tempoPointNotFound",
    "timeSignaturePointNotFound",
    "clipAlreadyExists",
    "clipFadeOutOfRange",
    "clipIdRequired",
    "createIsNotReadOnly",
    "createOnlyParameter",
    // ⭐ `ADR-0018`：`create: true` 与 `placement` 同给时，`kind` 只能是 `add`。
    "createPlacementKindMustBeAdd",
    "createRequiresAddOps",
    // ⭐ 批量合入 batch1（T-FIX-1090）：悬空片段引用的导出拒绝。
    "danglingClip",
    // ⭐ 手动相位对齐第一层：`setTrackDelay` 的两个单位二选一。
    "delayUnitAmbiguous",
    "delayUnitRequired",
    "deviceIdAlreadyInTrack",
    "deviceNameRequired",
    "deviceNotFound",
    "deviceSlotOutOfRange",
    "deviceTrackNotFound",
    "placementTrackNotFound",
    "clipPlacementNotFound",
    // ⭐ 自动相位对齐第二层：补偿后的轨延时超出 ±4800 采用窗。
    "compensationOutOfRange",
    // ⭐ T-FIX-2005469：`contributions` 只支持无损 PCM 容器（`domain/render.rs:2915`）。
    "contributionsRequiresPcmContainer",
    "domainMustBeObjectOrNull",
    "duplicateClipPlacementPairRequired",
    "duplicateLaneTarget",
    "duplicateNoteId",
    "duplicateNoteInBatch",
    "duplicateSceneTarget",
    "durationNotDerivable",
    "edgeIdRequired",
    // ⭐ 空轨分轨豁免（本支）：`yeban_export_stems` 对"没有 clip、也没有采样器"的轨
    // 不出静音文件，改用这条 reason 在 `skippedTracks[]` 里点名（⛔ 不静默丢轨）。
    "emptyNoteBatch",
    "emptyTrack",
    // ⭐ 批量合入 batch1（T-FIX-1090）：SMF 编码器拒绝。
    "encoderRejected",
    // ⭐ T-FIX-960：两处生产字面站点被早期 `#[cfg(test)]` 截断挡在扫描外，
    // 由 SCANNER_BLIND_LITERAL_REASONS 显式登记补进集合（见文件内常量注释）。
    "engineSource",
    // ⭐ `#290`：形态 A 的宿主口没有接上（形态 B / 引擎未起来）。
    "engineUnavailable",
    "framesExceedCap",
    // ⭐ Songmap HTML 报告（本支）：`format: "html"` 与 `include_png_path: true`
    // 同给 ⇒ HTML 报告没有 `pngPath` 槽位。
    "includePngPathRequiresJson",
    // ⭐ P2-3：鼓机键位写了但没写全（五个 `*_note` 缺一）在写入侧被拒。
    "incompleteDrumNoteMap",
    "indexTooLarge",
    // ⭐ T-FIX-2005347：`domain/notes.rs` 的 AddTrack 身份推导 —— 给了 `trackId`
    // 但不是合法 ULID 即拒（`invalidAddTrackId`）。
    "invalidAddTrackId",
    "invalidDeviceDefinition",
    // ⭐ Songmap Phase 2（本支）：`expected_levels` 形状 / 取值非法。
    "invalidExpectedLevels",
    // ⭐ `#290`：`sceneId` 不是合法 ULID。
    "invalidSceneId",
    "invalidSeconds",
    "invalidSnapshot",
    "laneMustBeString",
    "lanePropertiesNotApplicableToPointRemoval",
    "latencyOutOfRange",
    "licenseNotAllowed",
    "licenseRequired",
    "licenseWhitelistUnavailable",
    // ⭐ B7（本支）：`yeban_list_instruments` 目录模式的 4 处路径失败站点。
    "listDirectoryEmpty",
    "listDirectoryNotDirectory",
    "listDirectoryNotFound",
    "listDirectoryReadFailed",
    // ⭐ T-FIX-2012551：循环展开物化超上限（2af8c46ae；`domain/render.rs` 1 处 ＋
    // `song_overview_provider.rs` 2 处）。
    "loopExpansionTooLarge",
    // ⭐ T-FIX-2005469：有损编码失败（`domain/render.rs:5340`）与不支持的导出采样率
    // （`domain/render.rs:2615`）。
    "lossyEncodeFailed",
    "lossyUnsupportedSampleRate",
    // ⭐ 自动相位对齐第二层：|ρ| < 0.3，峰值不可信，不施加补偿。
    "lowCorrelation",
    // ⭐ 本票：`setLyrics` 的 5 处新字面站点（`lines` 形态 2 处 ＋ 二选一 2 处 ＋
    // `lrcText` 编译期解析 1 处）与 1 处传播站点（`unknownSetLyricsField` 经
    // `reject_unknown_keys` 传播）。
    "lyricLineMustBeObject",
    "lyricsFormAmbiguous",
    "lyricsFormRequired",
    "lyricsLinesMustBeArray",
    "lyricsParseFailed",
    "masterBusNodeCannotBeRemoved",
    "masterBusTrackCannotBeRemoved",
    // ⭐ MoveTrack MCP 工具（本支）：移主总线音轨被拒（与移除主总线音轨同形）。
    "masterBusTrackCannotBeMoved",
    // ⭐ `ADR-0030`：`yeban_export_stems` 的 D4 豁免点名（主总线 / 路由图里的非源节点轨）。
    "masterBusTrack",
    "notASourceNode",
    // ⭐ T-FIX-1932（本支，返工）：AuxReturn 总线缺省不导（与单喂入源轨逐字节重复）。
    "auxReturnBus",
    // ⭐ 冻结 S4（本支补登）：解冻未冻结的轨被拒（生产站点 `domain/mod.rs:6955` 已在，黄金表漏登）。
    "notFrozen",
    // ⭐ 批量合入 batch1（T-FIX-1090）：无可导出 MIDI 内容。
    "noMidiContent",
    // ⭐ 自动相位对齐第二层：`maxLagMs` 非有限正数，或换算后超出 ±4800 采用窗。
    "maxLagOutOfRange",
    "midiInputAmbiguousPort",
    "midiInputConnectFailed",
    "midiInputEmptyPortName",
    "midiInputFeatureDisabled",
    "midiInputHostUnavailable",
    "midiInputNoPorts",
    "midiInputNoSuchPortIndex",
    "midiInputPortRequired",
    "midiInputPortTypeMismatch",
    "midiInputSecondsOutOfRange",
    "midiInputSecondsTypeMismatch",
    "midiInputUnknownPort",
    // ⭐ [G18]：`parse_scale` 的单边输入结构化拒绝（`domain/section_build.rs`）。
    "missingField",
    "missingMode",
    "missingProposalId",
    "missingSpaceOrMode",
    "missingTick",
    "missingTonic",
    "moveRequiresPlacementId",
    "moveRequiresStartTick",
    "negativeTick",
    "nonFiniteTick",
    // ⭐ 批量合入 batch1（T-FIX-1392）：音轨级参数非有限值。
    "nonFiniteParamValue",
    "nonFiniteValue",
    "nonIntegerTick",
    "nonNumericTick",
    "paramIndexOutOfRange",
    // ⭐ DeviceParam 按名寻址 (P0-2 残留): 名字不存在 / 同名歧义 / 双给不一致 /
    // 名字不是字符串。解析入口只有一处 (`resolve_device_param_address`),
    // `yeban_edit_automation` 与 `setParam` 共用。
    "paramNameAmbiguous",
    "paramNameIndexMismatch",
    "paramNameMustBeString",
    "paramNameNotFound",
    // ⭐ 批量合入 batch1（T-FIX-1392）：音轨级参数越界。
    "paramValueOutOfRange",
    "pcmBudgetExceeded",
    // ⭐ `ADR-0019`：删除一个不存在的弯音点必须点名 tick（同 `tempoPointNotFound`）。
    "pitchBendPointNotFound",
    "placementAlreadyAtStartTick",
    // ⭐ MoveTrack MCP 工具（本支）：目标位置就是当前位置 ⇒ 无操作可做。
    "alreadyAtTargetIndex",
    // ⭐ 冻结 S4（本支补登）：重复冻结被拒（生产站点 `domain/mod.rs:6920` 已在，黄金表漏登）。
    "alreadyFrozen",
    "placementAlreadyExists",
    "placementClipMismatch",
    // ⭐ T-FIX-726：摆放引用的片段不在片段池里，改淡入淡出必须响亮拒绝。
    "placementClipNotFound",
    // ⭐ 批量合入 batch1（T-FIX-1424）：resize 缺 durationTicks。
    "placementDurationTicksRequired",
    // ⭐ `#340`：这两条 reasons 一直在生产区里，只是旧扫描器**看不见** ——
    // 它们经 `"reason": reason` 给出（`let reason = ...`），旧实现只认
    // `"reason": "字面量"`。现在由可解析的 `let` 抽出，词表因此 144 → 146
    // （增的是**真实存在**的词，不是发明；两条都有 `src` 判据断言）。
    "placementFieldNotApplicable",
    "placementIdConflict",
    "placementNotFound",
    "placementWithoutTrack",
    // ⭐ 批量合入 batch1（T-FIX-1090）：PPQ 两类导出拒绝。
    "ppqMismatch",
    "ppqUnrepresentable",
    "pluginPathNotAllowed",
    "pointAddressIsAmbiguous",
    "pointAddressRequired",
    "projectAlreadyExists",
    "proposalNotFound",
    "proposalNotOpen",
    "providerUnavailable",
    "quantizeGridMustBeNonZero",
    "removeClipIsNotPlacement",
    "removeClipTakesNoOtherOps",
    "removeRequiresPlacementId",
    "removeTakesNoProperties",
    "removeTrackIsNotPlacement",
    "removeTrackTakesNoOtherOps",
    // ⭐ stdio provider 接线（本支）：真实 provider 自 `yeban-app` 迁入本 crate
    // 后，它报渲染失败用的 `renderFailed`（带 `cause`）进入本 crate 的生产面。
    "renderFailed",
    // ⭐ T-FIX-2005347：`domain/render_task.rs` 的主渲染任务面 —— 状态查询未知
    // renderId（`renderNotFound`）、后台线程启动失败（`renderTaskSpawnFailed`）、
    // 后台线程 panic（`renderTaskWorkerPanicked`）。
    "renderNotFound",
    "renderTaskSpawnFailed",
    "renderTaskWorkerPanicked",
    "routingEdgeAlreadyExists",
    "routingEdgeDuplicate",
    "routingEdgeNotFound",
    "routingNodeAlreadyExists",
    "routingNodeNotFound",
    // ⭐ 自动相位对齐第二层：基准轨与目标轨是同一条轨。
    "sameReferenceAndTarget",
    // ⭐ T-FIX-2005347：`domain/preset.rs` 的样本库缺失 —— 预置引用了不存在的
    // 样本库时以 `sampleLibraryMissing` 代替六条 FileNotFound 行。
    "sampleLibraryMissing",
    // ⭐ 八度覆盖线（2026-11-19）：`setTrackSampler` 对象形的覆盖值非法。
    "samplerOctaveOverrideMustBeOctaveStep",
    "samplerUnreadable",
    "sceneAlreadyExists",
    // ⭐ `#290`：`sceneId` 缺失 / 队列满 / 场景 tempo 越界。
    "sceneIdRequired",
    "sceneLaunchQueueFull",
    "sceneNameRequiredWhenCreating",
    "sceneNotFound",
    "sceneTempoMustBeNumberOrNull",
    "sceneTempoOutOfRange",
    "sectionAlreadyExists",
    "sectionNameRequiredWhenCreating",
    "sectionTickMustBeUnsignedInteger",
    "sectionNotFound",
    "sfzInstrumentNotFound",
    "sfzNotUtf8",
    "sfzParseFailed",
    "sfzPathIsDirectory",
    "sfzReadFailed",
    "slotOutOfRange",
    "snapshotMismatch",
    "sourceAmbiguous",
    "sourceMissing",
    "staticLaneNotApplicable",
    "tempoUnusable",
    "tickOverflow",
    "trackNotFound",
    "unknownAddChordField",
    "unknownAddNotesField",
    "unknownAddTrackField",
    "unknownAddRoutingNodeField",
    "unknownConnectRoutingField",
    "unknownDeviceField",
    "unknownDeviceKind",
    "unknownDeviceParamField",
    "unknownDisconnectRoutingField",
    "unknownEffectParam",
    "unknownFlagField",
    // ⭐ Songmap HTML 报告（本支）：`format` 只接受 `json` / `html`。
    "unknownFormat",
    "unknownInsertDeviceField",
    "unknownLaneField",
    "unknownLaneTarget",
    "unknownLaunchQuantization",
    "unknownMoveDeviceField",
    // ⭐ `#340`：同 `placementFieldNotApplicable`，经 `"reason": reason` 隐藏在
    // `let reason = if ... { ... } else { ... }` 后面；现在被可解析 `let` 抽出。
    "unknownPlacementField",
    "unknownPlacementKind",
    "unknownPointField",
    "unknownPointRemovalField",
    // ⭐ Songmap Phase 2（本支）：`profile` 档名不在三档内。
    "unknownProfile",
    "unknownRemoveAssetField",
    "unknownRemoveClipField",
    "unknownRemoveDeviceField",
    "unknownRemoveRoutingNodeField",
    "unknownRemoveSceneField",
    "unknownRemoveSectionField",
    "unknownRemoveTrackField",
    "unknownResolution",
    "unknownRoutingGainField",
    "unknownSetAssetField",
    "unknownSetSceneField",
    "unknownSetSceneOpField",
    "unknownRoutingKind",
    "unknownStaticLane",
    "unknownTransportConfigField",
    "unknownWriteMode",
    "unknownTrackKind",
    "trackAlreadyExists",
    "valueMustBeBoolean",
    "valueMustBeNumberOrNull",
    "valueMustBeNumber",
    "valueMustBeNonEmptyString",
    "valueMustBeString",
    "valueMustBeUnsignedInteger",
    "valueMustBeUnsignedIntegerOrNull",
    "valueOutOfRange",
    "writeModeMustBeString",
    // ⭐ **调用点传播片**（2026-10-28）：以下 43 条以前是**运行时盲区**（登记在
    // `EXEMPT_DYNAMIC_REASON_SITES`），现在由 [`PROPAGATED_REASON_SITES`] 从辅助函数的
    // **调用点实参**传播出来 ⇒ 进词表。27 个 `reject_unknown_keys` 的 `unknown*Field`
    // ＋ 8 个 `read_non_empty_string` 的空串理由 ＋ 8 个同参数的非字符串理由
    // （`…MustBeNonEmptyStringMustBeString`：入参本身已带后缀, 拼接又加一次 —— 真实输出, 如实登记）。
    "unknownChordStaggerClipField",
    "unknownDuplicateClipField",
    "unknownHumanizeClipField",
    "unknownInvertClipField",
    "unknownKeySignatureField",
    "unknownQuantizeClipField",
    "unknownRetrogradeClipField",
    "unknownSamplerBindingField",
    "unknownSetAuthorField",
    "unknownSetClipGainField",
    "unknownSetClipNameField",
    "unknownSetClipPlacementDurationField",
    "unknownSetClipPlacementFadeField",
    "unknownSetClipPlacementLoopField",
    "unknownSetClipPlacementMutedField",
    "unknownSetClipPlacementOffsetField",
    "unknownSetDeviceBypassedField",
    "unknownSetDeviceNameField",
    "unknownSetKeySignatureField",
    "unknownSetLyricsField",
    "unknownSetNoteExpressionField",
    "unknownSetNotePitchShapeField",
    "unknownSetNoteTimingField",
    "unknownSetPitchBendPointField",
    "unknownSetSectionField",
    "unknownSetSectionOpField",
    "unknownSetTempoField",
    "unknownSetTempoPointField",
    "unknownSetTimeSignatureField",
    "unknownSetTimeSignaturePointField",
    "unknownSetTitleField",
    "unknownSetTrackColorField",
    "unknownSetTrackDelayField",
    "unknownSetTrackNameField",
    "unknownSetTrackSamplerField",
    "unknownSetTrackTuneField",
    "unknownTransposeClipField",
    "unknownVelocityShapeClipField",
    "assetLicenseMustBeNonEmptyString",
    "assetOriginalPathMustBeNonEmptyString",
    "duplicateClipNameMustBeNonEmptyString",
    "sceneColorMustBeNonEmptyString",
    "sceneNameMustBeNonEmptyString",
    "sectionColorMustBeNonEmptyString",
    "sectionNameMustBeNonEmptyString",
    "trackColorMustBeNonEmptyString",
    "trackSamplerMustBeNonEmptyString",
    "assetLicenseMustBeNonEmptyStringMustBeString",
    "assetOriginalPathMustBeNonEmptyStringMustBeString",
    "duplicateClipNameMustBeNonEmptyStringMustBeString",
    "sceneColorMustBeNonEmptyStringMustBeString",
    "sceneNameMustBeNonEmptyStringMustBeString",
    "sectionColorMustBeNonEmptyStringMustBeString",
    "sectionNameMustBeNonEmptyStringMustBeString",
    "trackColorMustBeNonEmptyStringMustBeString",
    "trackSamplerMustBeNonEmptyStringMustBeString",
    // ⭐ SVS：`domain/svs.rs` 新增的 19 条字面量 reason（服务地址校验 6 条、响应上限 1 条、请求/任务/回执/音频 4 条、
    // 服务故障 4 条、任务失败/未完成/回执缺件 4 条——其中 `serviceUrlBadPort` 占 2 站点、
    // `svsJobNotFound` 占 2 站点、`serviceBadResponse` 占 5 站点；另两处 `"reason": reason`
    // 变量站点见 `EXEMPT_DYNAMIC_REASON_SITES` 的 SVS 登记项，不贡献值）。
    "jobNotCompleted",
    "receiptNotReady",
    "serviceBadJson",
    "serviceBadResponse",
    "serviceHttp",
    "serviceResponseTooLarge",
    "serviceUnreachable",
    "serviceUrlBadPort",
    "serviceUrlControlChars",
    "serviceUrlNoHost",
    "serviceUrlNotHttp",
    "serviceUrlNotLoopback",
    "svsAudioNotFound",
    "svsJobFailed",
    "svsJobNotFound",
    "svsPartNotInReceipt",
    "svsRequestEncodeFailed",
    "svsTakeNotInReceipt",
    // ⭐ OTCP（ADR-0070）：`domain/otcp.rs` 的 `fault_for` 是 19 个 reason 的唯一发射点；
    // 每个 reason 恰一个 `json!` 载荷（`apply_deliver` 的 `mark_delivered` 失败出口
    // 复用 `otcpServerGone` 的同一键集，不另增键）。
    "otcpBusy",
    "otcpContentGone",
    "otcpDialogCommits",
    "otcpDoubleCorrection",
    "otcpJobNotFound",
    "otcpMeasureFailed",
    "otcpModalBlocked",
    "otcpNoEditor",
    "otcpNotConfigured",
    "otcpNotReady",
    "otcpNotesUnavailable",
    "otcpRenderFailed",
    "otcpRevisionConflict",
    "otcpServerGone",
    "otcpSourceLicenseMissing",
    "otcpSourceNotWav",
    "otcpStereoUnsupported",
    "otcpTimeGridUnsupported",
    "otcpUnsupportedBuild",
    // ⭐ OTCP 交付待定（成功路径的 info reason，但形状是标识符 ⇒ 进主表）：
    // 无活跃工程时 `yeban_correct_pitch_job` 只回 `delivery.pending`，
    // 键集是 {pending, reason}。
    "noActiveProject",
    // ⭐ T-FIX-957：同一音符第二次删除的可区分冲突（`data.reason`）。
    "noteAlreadyDeleted",
    // ⭐ T-FIX-249（本支）：保存 / 投放侧 5 条已存在但黄金表漏登的 reason。
    // `alreadyDelivered` / `dryRun` 是 OTCP 「交付」子对象的说明性字段（形状
    // `{ready:false, reason}`，因标识符形状 ⇒ 进主表）；`path_unresolved` /
    // `sfz_missing` / `sample_missing` 是保存侧 `missingSamples.items[]` 的
    // 分类（`sampler_binding_warnings` 的三个出口）。
    "alreadyDelivered",
    "dryRun",
    "path_unresolved",
    "sample_missing",
    "sfz_missing",
    // ⭐ T-FIX-375（本支）：`domain/import_audio.rs` 的导入即拒闸门（声道数 > 2
    // 在任何 op 之前拒绝）新增 `unsupportedChannelLayout`（载荷
    // `channels` / `reason` / `supported`；`src/domain/import_audio.rs` 的
    // `more_than_two_channels_are_refused_at_import_time` 已断言该 reason）。
    "unsupportedChannelLayout",
    // ⭐ 批量合入 batch1（T-FIX-1090）：拍号分母非 2 的幂。
    "unsupportedTimeSignature",
    // ⭐ T-FIX-885（2026-11-27 活尖端 6a3375f2 普查）：本批新增 20 条已发射的 reason
    // （`bareNoteNeedsAddWrapper` / `opsValidationFailed` / `unknownProposalKind` 等）；
    // 同批删除 11 条在本尖端已无字面站点的旧词，净增 9 条。
    "bareNoteNeedsAddWrapper",
    "createAndSample",
    "cursorProjectMismatch",
    "effectParamsWithDirectory",
    "invalidPlacementTrackId",
    "missingAudioAsset",
    "opsValidationFailed",
    "parameterMustBeString",
    "pathOrSampleRequired",
    "placementAlreadyAtSourceStart",
    "placementTrackIdMismatch",
    "readOnlyProject",
    "sampleIsNotReadOnly",
    "saveAsTargetExists",
    "sourceStartNotAudio",
    "sourceStartRequired",
    "trackIdRequired",
    "unknownEffectGroup",
    "unknownProposalKind",
    "unknownSample",
    // ⭐ 批量合入 batch1（T-FIX-1424）：resize 时长为 0。
    "zeroPlacementDuration",
    // ⭐ 批量合入 batch3/4：占位符拒绝、SFZ 独占组冲突、空参数值。
    "laneChokeConflict",
    "parameterMustBeNonEmpty",
    "placeholderArgument",
    // ⭐ T-FIX-1154：预制乐器样本全缺失/解析失败时拒绝套用。
    "presetSamplesMissing",
    // ⭐ T-FIX-744（本支）：分区修正后暴露的既有 reason（逐条按代码为准补登）。
    "assetChannelLayout",
    "assetHashMismatch",
    "assetMissing",
    "capacityFramesExceedCap",
    "drainBatchExceedCap",
    "insecureHttpService",
    "invalidOutDir",
    "loudnessTargetMissed",
    "missingNoteDuration",
    "missingOutDir",
    "missingRenderFormat",
    "missingTrackKind",
    "notADirectory",
    "parentDirectoryMissing",
    "pluginActivate",
    "pluginEffectActivate",
    "pluginEffectLoad",
    "pluginLoad",
    "recordDrainFailed",
    "recordRingCapacityReserveFailed",
    "rolledBack",
    "sampleRateUnsupported",
    "secondsExceedCap",
    "secondsOutOfRange",
    "serviceHttpsError",
    "svsUnsupportedMethod",
    "targetLufsOutOfRange",
    "totalFramesExceedCap",
    "unknownSetParamField",
    "unsupportedRenderFormat",
    "vst3GuiOnly",
    // ⭐ T-FIX-563：名字/序号寻址的 8 个新故障词（`domain/name_refs.rs`）。
    "ambiguousClipName",
    "ambiguousSectionName",
    "ambiguousTrackName",
    "clipNotFoundByName",
    "sectionNotFoundByName",
    "sectionRefConflict",
    "trackIndexOutOfBounds",
    "trackNotFoundByName",
];

/// 本平台（64 位 `usize`）**不可达**的 `reason`，逐条给机械理由。
///
/// 这张表要**刻意**维护：新增一个条目就是新增一处"没有判据能提到它"的登记。
pub const UNREACHABLE_ON_THIS_PLATFORM: [(&str, &str); 1] = [(
    "indexTooLarge",
    "`read_usize` 做 `usize::try_from(u64)`：64 位平台上 usize == u64 ⇒ 永不失败；\
     32 位平台上可达（因此不删这条防御，只登记）",
)];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// 生产区 = 去掉**所有** `#[cfg(test)]` 条目后的文本。
///
/// ⚠ 历史实现“第一个 `#[cfg(test)]` 行之前”是错的：生产文件允许在中间放一个
/// 小型测试模块（`domain/render.rs` 的 `master_cap_tests`），它后面的生产代码
/// 仍必须被普查。旧实现从那里截断，会把中段之后的生产站点静默漏掉。
///
/// 新口径：
/// * `#[cfg(test)]` 标注的 `mod` / `fn` / `use` 等**整条**抹成空格（保留换行 ⇒ 行号不漂）；
/// * 其余文本一位不动（包括测试属性之间的生产代码）。
fn production_region(text: &str) -> String {
    region_outside_cfg_test(text)
}

/// 与 T-FIX-744 修复前同口径的**本地**遗留规则（只用于红对照，不参与生产扫描）：
/// 首个 `#[cfg(test)]` 行 → EOF。修复前的 `test_region` 就是它。
fn legacy_test_region(text: &str) -> String {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if !inside && line.trim_start().starts_with("#[cfg(test)]") {
            inside = true;
        }
        if inside {
            out.push(line);
        }
    }
    out.join("\n")
}

/// T-FIX-744 红对照：中段测试模块**之后**的生产 reason 不得算作“已断言”。
///
/// 合成样本里 `afterOnly` 只在测试模块之后的生产代码出现，`testOnly` 只在测试里出现。
/// 旧的“首个 cfg(test) → EOF”会把 `afterOnly` 错算进测试区（所以本判据在旧实现上
/// 直接红）；新 `test_region` 只保留真正的 `#[cfg(test)]` 条目，`production_region`
/// 则保留测试模块之后的生产代码。
#[test]
fn a_reason_only_in_production_after_an_inline_test_module_is_not_counted_as_asserted() {
    let text = "fn before() {\n    let _ = serde_json::json!({\"reason\": \"beforeOnly\"});\n}\n\
                #[cfg(test)]\nmod tests {\n    #[test]\n    fn asserts() {\n        \
                assert_eq!(serde_json::json!({\"reason\": \"testOnly\"})[\"reason\"], \"testOnly\");\n    }\n}\n\
                fn after() {\n    let _ = serde_json::json!({\"reason\": \"afterOnly\"});\n}\n";
    let legacy = legacy_test_region(text);
    assert!(
        legacy.contains("\"afterOnly\""),
        "红对照前提失败：旧规则本就该把测试模块之后的生产代码算进测试区"
    );
    let tests = test_region(text);
    assert!(
        tests.contains("\"testOnly\""),
        "真正的测试条目必须保留在测试区"
    );
    assert!(
        !tests.contains("\"afterOnly\""),
        "测试模块之后的生产 reason 不得算作已断言（旧实现会在这里绿）"
    );
    assert!(
        production_region(text).contains("\"afterOnly\""),
        "测试模块之后的生产代码必须仍在生产区"
    );
    assert!(
        !production_region(text).contains("\"testOnly\""),
        "测试条目的 reason 不得混进生产区"
    );
}

/// [`production_region`] 与 [`test_region`] 的共用分区。
///
/// `keep_test = false` ⇒ 测试条目抹空（生产区）；`true` ⇒ 只剩测试条目（测试区）。
/// 两边**互补**且都保留换行，所以 `production ∪ test` 覆盖全文（空白分隔符除外），
/// 不会再把中段测试之后的生产代码算进测试区。
fn region_outside_cfg_test(text: &str) -> String {
    masked_region(text, &cfg_test_ranges(text), false)
}

fn masked_region(text: &str, ranges: &[(usize, usize)], keep_test: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut range_index = 0usize;
    for (index, character) in text.char_indices() {
        while range_index < ranges.len() && index >= ranges[range_index].1 {
            range_index += 1;
        }
        let in_test = range_index < ranges.len()
            && index >= ranges[range_index].0
            && index < ranges[range_index].1;
        if character != '\n' && (in_test != keep_test) {
            out.push(' ');
        } else {
            out.push(character);
        }
    }
    out
}

/// 全文里所有 `#[cfg(test)]` 条目的字节区间（⛔ 不是“首个标记 → EOF”）。
fn cfg_test_ranges(text: &str) -> Vec<(usize, usize)> {
    let mask = skipped_offsets(text);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut line_start = 0usize;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#[cfg(test)]") {
            let attribute_end = line_start + (line.len() - trimmed.len()) + "#[cfg(test)]".len();
            if let Some(end) = cfg_test_item_end(text, attribute_end, &mask) {
                ranges.push((line_start, end));
            }
        }
        line_start += line.len();
    }
    ranges
}

/// `#[cfg(test)]` 之后那一条 item 的结束字节（`;` 或配对 `{ … }` 之后）。
///
/// 忽略注释 / 字符串里的括号（`skipped_offsets` 与扫描器共用同一份区间掩码）。
fn cfg_test_item_end(text: &str, from: usize, mask: &[bool]) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        if !is_skipped(mask, index) {
            match bytes[index] {
                b';' => return Some(index + 1),
                b'{' => {
                    let mut depth = 0usize;
                    while index < bytes.len() {
                        if !is_skipped(mask, index) {
                            match bytes[index] {
                                b'{' => depth += 1,
                                b'}' => {
                                    depth = depth.saturating_sub(1);
                                    if depth == 0 {
                                        return Some(index + 1);
                                    }
                                }
                                _ => {}
                            }
                        }
                        index += 1;
                    }
                    return None;
                }
                _ => {}
            }
        }
        index += 1;
    }
    None
}

/// 测试区 = **只**保留真正的 `#[cfg(test)]` 条目，其余位置抹空（保留换行）。
///
/// ⚠ 历史实现“首个 `#[cfg(test)]` 行 → EOF”在文件中间有测试模块时会把后面全部
/// 生产代码算进测试区；`every_reason_is_asserted_somewhere` 因此可能把“生产里出现过”
/// 误当“测试断言过”。现在与 [`production_region`] 互补（T-FIX-744）。
fn test_region(text: &str) -> String {
    masked_region(text, &cfg_test_ranges(text), true)
}

/// [`reasons_in`] 的一次扫描结果。
///
/// ⚠ 为什么**必须**把"拒掉"也报出来：字符集过滤（见下）是**静默**的 ——
/// 一个带 `-` / `.` / `/` 的 reason 值会被**直接丢掉**，而不是变红。
/// 今天之所以还不算事故，只因为那条判据是**双向**的（丢一条 ⇒ `removed` 非空）；
/// 但"今天恰好被另一条判据兜住"⛔ 不等于"这里不静默"。
///
/// ⭐ 本仓口径：**代理失效 ⇒ 加强**（⛔ 不是放宽）。因此这里**保留**字符集，
/// 只把"拒掉了几条、分别是什么"变成**显式读数**，由判据
/// `the_reason_character_filter_rejects_nothing` 断言为 0。
struct Reasons {
    /// 通过字符集过滤的 reason（判据比对用的那个集合）。
    accepted: BTreeSet<String>,
    /// 被字符集**拒掉**的 reason 字面量（合法字母数字下划线之外）＋ 出处 ＋ 原因。
    rejected: Vec<(String, String, &'static str)>,
}

// ---------------------------------------------------------------------------
// #340：`"reason"` **站点**扫描器
// ---------------------------------------------------------------------------
//
// 旧实现只认 `"reason": "字面量"`：键后面必须**紧跟**一个字符串字面量。
// 于是这些真实形状被**静默忽略**（不是报错，是当它不存在）：
//
//   * `"reason": reason`（变量 / 函数参数 / 枚举 `as_str()`）
//   * `"reason": format!("{kind}RequiresPlacementId")`
//   * `preview.insert("reason".to_owned(), Value::from(reason.clone()))`
//   * `"reason": error.as_str()`
//
// 一个看不见的站点会让"词表一致"变成假绿。现在每个 `"reason"` 出现都必须落到
// 下面**六类**之一；`Dynamic`（运行时才算得出来）与 `ArgumentName`（只是参数名）
// 必须**逐条**登记，`Unclassified`（没有已知形状）也必须逐条登记；未登记项直接
// 判红并点名 file:line。
//
// ⭐ 2026-10-28 的**调用点传播片**把第三类 `Propagated` 补了进来：辅助函数把**自己的
// 入参**转给 `json!` 时, 值不再算"运行时才定" —— 扫描器读**调用点**的最后一个实参
// 就能定值（口径与限制见 [`PROPAGATED_REASON_SITES`] 上方那段）。

/// 一次 `"reason"` 出现的分类结果。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReasonOccurrenceKind {
    /// 值表达式是字符串字面量（直接写，或经 `Value::from(...)`）。
    Literal(String),
    /// 值由同一个函数里的 `let` 绑定，且初始式是单个字面量或 `if cond { "a" } else { "b" }`。
    Resolved(Vec<String>),
    /// 值是运行时算出来的（转发入参 / `format!` / 外部枚举的 `as_str()`），扫描器看不见。
    Dynamic(String),
    /// ⭐ 值是**调用点送进来的字面量入参**：本文件按辅助函数名把它**传播**回站点
    /// （见 [`PROPAGATED_REASON_SITES`]）。字段＝（辅助函数名, 固定后缀, 值集合）。
    /// 与 `Resolved` 的区别：那个的值在**同一个函数**里，这个的值来自**别的函数**的调用点。
    Propagated(String, String, Vec<String>),
    /// `"reason"` 是**参数名 / 入参键名**，不是 `data.reason` 的值键。
    ArgumentName(String),
    /// 没有任何已知形状 ⇒ 未登记时必须红（带 file:line）。
    Unclassified(String),
}

impl ReasonOccurrenceKind {
    /// 这条站点贡献的 reason 值；看不见的值**不贡献**（由 census 判据点名）。
    fn values(&self) -> Vec<String> {
        match self {
            Self::Literal(value) => vec![value.clone()],
            Self::Resolved(values) => values.clone(),
            Self::Propagated(_helper, _suffix, values) => values.clone(),
            Self::Dynamic(_) | Self::ArgumentName(_) | Self::Unclassified(_) => Vec::new(),
        }
    }
}

/// 生产区里一次 `"reason"` 出现：位置 ＋ 分类。
struct ReasonOccurrence {
    path: String,
    line: usize,
    offset: usize,
    kind: ReasonOccurrenceKind,
}

/// 把绝对路径折成 `src/` 之后的相对路径（豁免表按它匹配）。
fn relative_to_src(path: &str) -> String {
    // ⚠ **必须先归一化分隔符**：`Path` 在 Windows 上渲染成 `D:\a\...\src\domain\notes.rs`，
    // 而登记表用的是正斜杠相对路径（`domain/notes.rs`）。少了这一步，`rfind("/src/")` 返回
    // `None` ⇒ 退化成**整条绝对路径** ⇒ 每一条登记都对不上 ⇒ 普查在 Windows 上**全红**，
    // 而在 macOS/Linux 上全绿（2026-10-26 实测：`#340` 合并后 Windows 腿红了三次，
    // 而本地与 Linux 一直是绿的）。这类缺陷**本机永远抓不到**，所以判据必须喂它一条
    // 合成的 Windows 路径（见 `relative_to_src_normalises_windows_separators`）。
    let normalized = path.replace('\\', "/");
    normalized.rfind("/src/").map_or_else(
        || normalized.clone(),
        |at| normalized[at + "/src/".len()..].to_owned(),
    )
}

/// `relative_to_src` 在**两种分隔符**下必须给出同一个相对路径。
///
/// ⚠ 这条判据存在的唯一目的，是让**本机**（macOS/Linux）抓住一个**只在 Windows 上**
/// 出现的缺陷。`#340` 的普查在 Windows 上全红、在本机与 Linux 上全绿 —— 因为 `Path`
/// 在 Windows 上渲染成反斜杠，而登记表用正斜杠。本机跑不到 Windows ⇒ **喂它一条合成的
/// Windows 路径**，把平台差异变成一条不依赖平台的断言。
#[test]
fn relative_to_src_normalises_windows_separators() {
    assert_eq!(
        relative_to_src("/repo/crates/yeban-mcp/src/domain/notes.rs"),
        "domain/notes.rs",
        "正斜杠路径"
    );
    assert_eq!(
        relative_to_src(r"D:\a\yeban\yeban\crates\yeban-mcp\src\domain\notes.rs"),
        "domain/notes.rs",
        "Windows 绝对路径必须与正斜杠路径给出同一个相对路径"
    );
    assert_eq!(
        relative_to_src(r"crates\yeban-mcp\src\tools.rs"),
        "tools.rs",
        "Windows 相对路径"
    );
    // 不含 `/src/` 的路径：归一化后原样返回，⛔ panic、⛔ 不吞
    assert_eq!(relative_to_src(r"D:\a\b\Cargo.toml"), "D:/a/b/Cargo.toml");
}

/// 扫出 `"reason"` 的**每一次**出现并分类（注释／字符串内部不算）。
fn reason_occurrences(
    path: &str,
    text: &str,
    consts: &BTreeMap<String, String>,
) -> Vec<ReasonOccurrence> {
    let bytes = text.as_bytes();
    let needle = b"\"reason\"";
    let mask = skipped_offsets(text);
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(offset) = find(&bytes[from..], needle) {
        let at = from + offset;
        from = at + 1;
        // ⭐ R94：命中的 `"reason"` 若落在注释／字符串**内部** ⇒ 跳过。
        if is_skipped(&mask, at) {
            continue;
        }
        let mut cursor = at + needle.len();
        while cursor < bytes.len() && (bytes[cursor] == b' ' || bytes[cursor] == b'\t') {
            cursor += 1;
        }
        let kind = if bytes.get(cursor) == Some(&b':') {
            classify_value_expr(take_value_expr(text, cursor + 1), &text[..at], text, consts)
        } else if text[cursor..].starts_with("=>") {
            // 样本夹具按**参数名** `reason` 匹配，右侧是夹具入参，不是 `data.reason`。
            ReasonOccurrenceKind::ArgumentName(trimmed_line(text, at))
        } else if text[cursor..].starts_with(".to_owned()") {
            let mut next = cursor + ".to_owned()".len();
            while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if bytes.get(next) == Some(&b',') {
                classify_value_expr(take_value_expr(text, next + 1), &text[..at], text, consts)
            } else {
                ReasonOccurrenceKind::Unclassified(trimmed_line(text, at))
            }
        } else if bytes.get(cursor) == Some(&b',') && text[..at].trim_end().ends_with("insert(") {
            classify_value_expr(take_value_expr(text, cursor + 1), &text[..at], text, consts)
        } else if bytes.get(cursor) == Some(&b']') {
            let mut next = cursor + 1;
            while next < bytes.len() && (bytes[next] == b' ' || bytes[next] == b'\t') {
                next += 1;
            }
            if bytes.get(next) == Some(&b'=') && bytes.get(next + 1) != Some(&b'=') {
                classify_value_expr(take_value_expr(text, next + 1), &text[..at], text, consts)
            } else {
                ReasonOccurrenceKind::ArgumentName(trimmed_line(text, at))
            }
        } else if matches!(bytes.get(cursor), Some(&b',') | Some(&b')') | Some(&b';')) {
            ReasonOccurrenceKind::ArgumentName(trimmed_line(text, at))
        } else {
            ReasonOccurrenceKind::Unclassified(trimmed_line(text, at))
        };
        out.push(ReasonOccurrence {
            path: path.to_owned(),
            line: line_number(text, at),
            offset: at,
            kind,
        });
    }
    out
}

/// 从 `start` 起取一个**值表达式**：到顶层 `,` / `;` / 闭括号 / 换行为止。
fn take_value_expr(text: &str, start: usize) -> &str {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut index = start;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b',' | b';' if depth == 0 => break,
            b'\n' if depth == 0 => break,
            _ => {}
        }
        index += 1;
    }
    text[start..index].trim()
}

/// 给值表达式分类；看不见的值统一带上**规范化后的原表达式**（豁免表按它匹配）。
///
/// ⭐ `region` 是**整段被扫描的源码**（`prefix` 只有站点**之前**的部分）：
/// 转发入参要靠**调用点**才能定值，而调用点通常在站点的**后面**。少了这一位，
/// `"reason": reason` 只能永远登记成运行时盲区（`#340` 的 `EXEMPT_DYNAMIC_REASON_SITES`）。
fn classify_value_expr(
    expr: &str,
    prefix: &str,
    region: &str,
    consts: &BTreeMap<String, String>,
) -> ReasonOccurrenceKind {
    match classify_value_inner(expr, prefix, region, consts) {
        ReasonOccurrenceKind::Dynamic(_) => ReasonOccurrenceKind::Dynamic(normalize_expr(expr)),
        other => other,
    }
}

fn classify_value_inner(
    expr: &str,
    prefix: &str,
    region: &str,
    consts: &BTreeMap<String, String>,
) -> ReasonOccurrenceKind {
    let expr = expr.trim();
    if let Some(inner) = direct_value_from_argument(expr) {
        return classify_value_inner(inner, prefix, region, consts);
    }
    // ⭐ 唯一的**组合**形状 `format!("{<入参>}<固定后缀>")`：后缀是字面量、入参可传播
    // ⇒ 值集合 = 调用点字面量各加同一个后缀。其余 `format!` 仍然看不见（⇒ `Dynamic`）。
    if let Some((ident, suffix)) = format_reason_composition(expr)
        && let Some((helper, values)) = propagated_reasons(prefix, region, expr, ident, suffix)
    {
        return ReasonOccurrenceKind::Propagated(helper.to_owned(), suffix.to_owned(), values);
    }
    if expr.starts_with("format!(") {
        return ReasonOccurrenceKind::Dynamic(String::new());
    }
    if expr.starts_with('"') {
        if let Some((value, consumed)) = parse_string_literal(expr)
            && expr[consumed..].trim().is_empty()
        {
            return ReasonOccurrenceKind::Literal(value);
        }
        return ReasonOccurrenceKind::Dynamic(String::new());
    }
    let ident_end = expr
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .unwrap_or(expr.len());
    let ident = &expr[..ident_end];
    if !is_simple_ident(ident) {
        return ReasonOccurrenceKind::Dynamic(String::new());
    }
    let rest = expr[ident_end..].trim();
    if let Some(method) = rest.strip_prefix('.') {
        let method = method.trim_start();
        if let Some(after) = method
            .strip_prefix("clone()")
            .or_else(|| method.strip_prefix("to_owned()"))
            && after.trim().is_empty()
        {
            return resolve_reason_ident(ident, prefix, region, consts);
        }
        return ReasonOccurrenceKind::Dynamic(String::new());
    }
    if !rest.is_empty() {
        return ReasonOccurrenceKind::Dynamic(String::new());
    }
    resolve_reason_ident(ident, prefix, region, consts)
}

/// `Value::from(<arg>)` ⇒ `<arg>`（只接受**整个表达式**就是这一次调用）。
fn direct_value_from_argument(expr: &str) -> Option<&str> {
    let inner = expr.strip_prefix("Value::from(")?.strip_suffix(')')?;
    let inner = inner.trim();
    (!inner.is_empty()).then_some(inner)
}

/// 常量优先，其次同函数内的字面量 `let`，再次**调用点传播**；都不是 ⇒ `Dynamic`（⛔ 不猜）。
fn resolve_reason_ident(
    ident: &str,
    prefix: &str,
    region: &str,
    consts: &BTreeMap<String, String>,
) -> ReasonOccurrenceKind {
    if let Some(value) = consts.get(ident) {
        return ReasonOccurrenceKind::Literal(value.clone());
    }
    if let Some(values) = local_literal_binding(prefix, ident) {
        return ReasonOccurrenceKind::Resolved(values);
    }
    if let Some((helper, values)) = propagated_reasons(prefix, region, ident, ident, "") {
        return ReasonOccurrenceKind::Propagated(helper.to_owned(), String::new(), values);
    }
    ReasonOccurrenceKind::Dynamic(String::new())
}

/// 解析一个 Rust 字符串字面量（含转义），返回（值, 消耗的字节数）。
fn parse_string_literal(text: &str) -> Option<(String, usize)> {
    let mut chars = text.char_indices();
    let (_, first) = chars.next()?;
    if first != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '"' => return Some((out, index + 1)),
            '\\' => {
                let (_, escaped) = chars.next()?;
                match escaped {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn normalize_expr(expr: &str) -> String {
    expr.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn line_number(text: &str, at: usize) -> usize {
    text[..at].bytes().filter(|byte| *byte == b'\n').count() + 1
}

fn trimmed_line(text: &str, at: usize) -> String {
    let start = text[..at].rfind('\n').map_or(0, |index| index + 1);
    let end = text[at..].find('\n').map_or(text.len(), |index| at + index);
    text[start..end].trim().to_owned()
}

fn is_simple_ident(value: &str) -> bool {
    let mut bytes = value.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_alphabetic() || first == b'_' => {}
        _ => return false,
    }
    bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// 最近的同名 `let`（同一函数内）若初始式**只由字面量组成**，返回其中的字面量。
///
/// 只接受两种形状：①单个字面量；②`if <ident> { "a" } else { "b" }`。
/// 其余（调用、`format!`、变量转发）一律算 `Dynamic` —— 宁可红，⛔ 不猜。
fn local_literal_binding(prefix: &str, ident: &str) -> Option<Vec<String>> {
    let needle = format!("let {ident}");
    let mut found: Option<Vec<String>> = None;
    let mut from = 0usize;
    while let Some(offset) = prefix[from..].find(&needle) {
        let at = from + offset;
        from = at + needle.len();
        let after = at + needle.len();
        let boundary_ok = prefix[after..]
            .chars()
            .next()
            .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'));
        if !boundary_ok {
            continue;
        }
        if crosses_function_boundary(prefix, at) {
            // ⚠ 这里曾经是 `break`：先遇到**上一个函数**里的同名 `let` 就停，
            // 于是站点所在函数里的 `let`（在后面的行）永远轮不到 ⇒
            // `unknownPlacementField` 被静默漏掉（#340 第一轮实测红）。
            // 正确的做法是**跳过**跨函数的候选，继续往后找到同函数的那一个。
            continue;
        }
        // 最近的同名绑定说了算；它是动态的 ⇒ ⛔ 不许回退到更早的字面量绑定。
        found = let_initializer(prefix, after).and_then(literal_only_values);
    }
    found
}

fn crosses_function_boundary(prefix: &str, at: usize) -> bool {
    prefix[at..].lines().skip(1).any(|line| {
        let line = line.trim_start();
        line.starts_with("fn ")
            || line.starts_with("pub fn ")
            || line.starts_with("pub(crate) fn ")
            || line.starts_with("async fn ")
            || line.starts_with("const fn ")
    })
}

/// `let <ident> [ : 类型 ] = <初始式> ;` ⇒ 初始式。
fn let_initializer(prefix: &str, after_ident: usize) -> Option<&str> {
    let bytes = prefix.as_bytes();
    let mut index = after_ident;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    if bytes.get(index) == Some(&b':') {
        // 跳过类型标注（类型里不会出现 `=`）。
        index += 1;
        while index < bytes.len() && bytes[index] != b'=' {
            index += 1;
        }
    }
    if bytes.get(index) != Some(&b'=') {
        return None;
    }
    index += 1;
    let start = index;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => depth -= 1,
            b';' if depth == 0 => return Some(prefix[start..index].trim()),
            _ => {}
        }
        index += 1;
    }
    None
}

fn literal_only_values(init: &str) -> Option<Vec<String>> {
    let init = init.trim();
    if init.starts_with('"') {
        let (value, consumed) = parse_string_literal(init)?;
        return init[consumed..].trim().is_empty().then(|| vec![value]);
    }
    let rest = init.strip_prefix("if ")?;
    let brace = rest.find('{')?;
    if !is_simple_ident(rest[..brace].trim()) {
        return None;
    }
    let (first, consumed) = take_braced_block(&rest[brace..])?;
    let after = rest[brace + consumed..].trim_start();
    let after = after.strip_prefix("else")?.trim_start();
    let (second, consumed) = take_braced_block(after)?;
    if !after[consumed..].trim().is_empty() {
        return None;
    }
    let mut values = literal_block_values(first)?;
    values.extend(literal_block_values(second)?);
    Some(values)
}

fn take_braced_block(text: &str) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'{') {
        return None;
    }
    let mut depth = 0i32;
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&text[1..index], index + 1));
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn literal_block_values(block: &str) -> Option<Vec<String>> {
    let block = block.trim();
    let (value, consumed) = parse_string_literal(block)?;
    block[consumed..].trim().is_empty().then(|| vec![value])
}

// ---------------------------------------------------------------------------
// ⭐ 调用点传播：把"转发入参"的 reason 从**盲区**折回**可分类面**
// ---------------------------------------------------------------------------
//
// `EXEMPT_DYNAMIC_REASON_SITES` 原来登记着两类站点：辅助函数把**自己的入参**原样
// 转给 `json!`，或 `format!("{reason}MustBeString")` 在入参后面拼固定后缀。
// 扫描器只看站点**之前**的文本（`prefix`），因此调用点在后面时它什么都看不见。
// 本节的口径：
//
// * 站点所在函数的**最后一个形参**必须就是那个入参名（⛔ 不是别的同名变量）；
// * 该辅助函数在**同一份被扫描文本**里的每个调用点，最后一个实参必须是**字符串字面量**；
// * 表里登记的 `call_sites` / `literals` 是**全 crate 生产区**的读数，由
//   `the_propagated_reason_sites_publish_their_call_site_literals` 逐条核对
//   ⇒ 将来在**别的文件**里加一个调用点，本文件的调用点数就对不上 ⇒ 站点退回
//   `Dynamic` ⇒ 普查立刻点名"未登记的动态站点"（⛔ 不是静默少几个值）。

/// 一条**由调用点传播**的 `"reason"` 站点（`#340` 的退役成果：从盲区清单搬进可分类面）。
struct PropagatedReasonSite {
    /// `src/` 之后的路径。
    file: &'static str,
    /// **规范化**后的值表达式（与 `EXEMPT_DYNAMIC_REASON_SITES` 同一口径, 便于对照）。
    expr: &'static str,
    /// 该表达式在本文件里**传播成功**的站点数。
    occurrences: usize,
    /// 承载这个入参的辅助函数名。
    helper: &'static str,
    /// `format!` 的固定后缀；直接转发 ⇒ 空串。
    suffix: &'static str,
    /// 该辅助函数在**全 crate 生产区**的调用点数。
    call_sites: usize,
    /// 每个调用点的最后一个实参（字面量）加上 `suffix` 之后的**全部不重复值**（排序）
    /// ＝ 这一条站点贡献的 reason 词表。
    literals: &'static [&'static str],
}

/// ⭐ 实测 **3 个站点 / 2 个辅助函数 / 18 个调用点**（pack124 组装尖端重钉 2026-12-08：
/// `reject_unknown_keys` 条目退役，见下；`read_non_empty_string` 10 个调用点、
/// `tick_fault` 8 个调用点；`MustBeString` 后缀条目与前者共用调用点）
/// ⭐ 实测（旧值，2026-10-29）**4 个站点 / 3 个辅助函数 / 48 个调用点**（2026-10-29 审计 `N10/N11/N16b` 的 5 个整片段 op 各加 1 个 `reject_unknown_keys` 调用点＝25→30；`duplicateClip` 的 `name` 加 1 个 `read_non_empty_string` 调用点＝8→9；T-ISS-MWYVY3CZ-r2：`parse_point_tick` 的 `fault` 闭包改成具名辅助函数 `tick_fault`，8 个调用点送 6 个字面量 `reason`＝新增 1 个站点 / 1 个辅助函数 / 8 个调用点）。
///
/// 这三条以前登记在 `EXEMPT_DYNAMIC_REASON_SITES`（运行时盲区），现在值**可分类**：
/// 词表因此从 162 涨到 **210**（＋30 个 `unknown*Field` ＋9 个 `*MustBeNonEmptyString`
/// ＋9 个 `*MustBeNonEmptyStringMustBeString`；另有 2 个**字面**站点
/// `quantizeGridMustBeNonZero` / `duplicateClipPlacementPairRequired` 直接进词表 ⇒ 212）。
///
/// ⚠ 那 8 个 `…MustBeString` 是**真实运行时输出**：`read_non_empty_string` 的入参本身
/// 已经带 `MustBeNonEmptyString` 后缀，非字符串分支又在后面拼 `MustBeString` ⇒
/// `sceneNameMustBeNonEmptyStringMustBeString`。本片只**如实登记**，⛔ 不改这些词
/// （改了就是改对客户端可见的故障契约，另案）。
const PROPAGATED_REASON_SITES: [PropagatedReasonSite; 3] = [
    PropagatedReasonSite {
        file: "domain/notes.rs",
        expr: "reason",
        occurrences: 1,
        helper: "read_non_empty_string",
        suffix: "",
        call_sites: 10,
        literals: &[
            "assetLicenseMustBeNonEmptyString",
            "assetOriginalPathMustBeNonEmptyString",
            "duplicateClipNameMustBeNonEmptyString",
            "sceneColorMustBeNonEmptyString",
            "sceneNameMustBeNonEmptyString",
            "sectionColorMustBeNonEmptyString",
            "sectionNameMustBeNonEmptyString",
            "trackColorMustBeNonEmptyString",
            "trackSamplerMustBeNonEmptyString",
        ],
    },
    PropagatedReasonSite {
        file: "domain/notes.rs",
        expr: "format!(\"{reason}MustBeString\")",
        occurrences: 1,
        helper: "read_non_empty_string",
        suffix: "MustBeString",
        call_sites: 10,
        literals: &[
            "assetLicenseMustBeNonEmptyStringMustBeString",
            "assetOriginalPathMustBeNonEmptyStringMustBeString",
            "duplicateClipNameMustBeNonEmptyStringMustBeString",
            "sceneColorMustBeNonEmptyStringMustBeString",
            "sceneNameMustBeNonEmptyStringMustBeString",
            "sectionColorMustBeNonEmptyStringMustBeString",
            "sectionNameMustBeNonEmptyStringMustBeString",
            "trackColorMustBeNonEmptyStringMustBeString",
            "trackSamplerMustBeNonEmptyStringMustBeString",
        ],
    },
    // ⭐ T-ISS-MWYVY3CZ-r2：`point.tick` 解析的六种拒绝（T-FIX-955 的 `fault` 闭包
    // 原先是动态站点 `domain/automation.rs:1018`，值静态看不见；8a9f8cea
    // （T-FIX-957）把它塞进动态豁免表暂绿，本支改成传播并把那条豁免退役）。
    // 闭包改成具名辅助函数 `tick_fault`（`reason` 是最后一个形参），8 个调用点
    // 各送一个字符串字面量 ⇒ 值可分类，搬进传播表；⛔ 不要退回动态站点豁免——
    // 那会让六个真实运行时 reason 掉出词表、摘要与断言覆盖，改名都不会红。
    PropagatedReasonSite {
        file: "domain/automation.rs",
        expr: "reason",
        occurrences: 1,
        helper: "tick_fault",
        suffix: "",
        call_sites: 8,
        literals: &[
            "missingTick",
            "negativeTick",
            "nonFiniteTick",
            "nonIntegerTick",
            "nonNumericTick",
            "tickOverflow",
        ],
    },
];

/// 整行开头是不是**函数声明**（与 `crosses_function_boundary` 同一口径）。
fn is_function_head(trimmed: &str) -> bool {
    [
        "fn ",
        "pub fn ",
        "pub(crate) fn ",
        "pub async fn ",
        "async fn ",
        "const fn ",
    ]
    .iter()
    .any(|prefix| trimmed.starts_with(*prefix))
}

/// `format!("{<ident>}<固定后缀>")` ⇒ (`ident`, 后缀)。
///
/// 只认**这一个**形状：`}` 之后到闭合引号之间⛔ 再出现 `{` / `}`。
/// 其余 `format!`（多个插值、插值里带表达式）仍然看不见 ⇒ 照旧 `Dynamic`。
fn format_reason_composition(expr: &str) -> Option<(&str, &str)> {
    let body = expr.strip_prefix("format!(\"{")?.strip_suffix("\")")?;
    let (ident, suffix) = body.split_once('}')?;
    if !is_simple_ident(ident) || suffix.contains('{') || suffix.contains('}') {
        return None;
    }
    Some((ident, suffix))
}

/// 从 `open`（必须指向 `(`）起做括号配对，返回（平衡内容, 闭括号之后的下标）。
fn balanced_parens(text: &str, open: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let mut depth = 0i32;
    let mut index = open;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&text[open + 1..index], index + 1));
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// 顶层逗号切分（括号／字符串内部的逗号不算分隔）。
fn split_top_level_arguments(content: &str) -> Vec<&str> {
    let bytes = content.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => depth -= 1,
            b',' if depth == 0 => {
                out.push(content[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    let tail = content[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

/// 站点**所在函数**的声明（名字 ＋ 形参表原文）：`prefix` 里最后一个整行开头的 `fn`。
fn enclosing_function(prefix: &str) -> Option<(&str, &str)> {
    let mut hit: Option<usize> = None;
    let mut offset = 0usize;
    for line in prefix.lines() {
        if is_function_head(line.trim_start()) {
            hit = Some(offset);
        }
        offset += line.len() + 1;
    }
    let tail = &prefix[hit?..];
    let after_keyword = "fn ".len() + tail.find("fn ")?;
    let rest = &tail[after_keyword..];
    let open = rest.find('(')?;
    let name = rest[..open].trim();
    is_simple_ident(name).then_some(())?;
    let (params, _) = balanced_parens(rest, open)?;
    Some((name, params))
}

/// 一次 `helper(...)` 调用点：位置、最后一个实参原文、解析出的字面量。
struct HelperCallSite {
    line: usize,
    argument: String,
    literal: Option<String>,
}

/// `region` 里对 `helper` 的**全部调用点**（声明行、注释、字符串内部都不算）。
fn helper_call_sites(region: &str, helper: &str) -> Vec<HelperCallSite> {
    let mask = skipped_offsets(region);
    // ⚠ 形状检查必须看**整行**：`region[..at]` 在声明行只剩 `"fn "`（针从名字开始）,
    // 用那一段判形状 ⇒ 声明被当成调用点（实测 26 = 25 真调用 ＋ 1 声明 ⇒ 传播整体失效）。
    let needle = format!("{helper}(");
    let (bytes, needle) = (region.as_bytes(), needle.as_bytes());
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(offset) = find(&bytes[from..], needle) {
        let at = from + offset;
        from = at + 1;
        if is_skipped(&mask, at) {
            continue;
        }
        if is_function_head(&trimmed_line(region, at)) {
            continue;
        }
        let Some((content, _)) = balanced_parens(region, at + helper.len()) else {
            continue;
        };
        let Some(argument) = split_top_level_arguments(content).last().copied() else {
            continue;
        };
        let literal = match parse_string_literal(argument) {
            Some((value, consumed)) if argument[consumed..].trim().is_empty() => Some(value),
            _ => None,
        };
        out.push(HelperCallSite {
            line: line_number(region, at),
            argument: normalize_expr(argument),
            literal,
        });
    }
    out
}

/// ⭐ 由调用点把转发入参 `ident` 折成它的值集合；任一条契约不满足 ⇒ `None`（⇒ 仍算 `Dynamic`）。
///
/// `expr` 是站点的**值表达式原文**（未规范化）：登记表的 `expr` 列把它钉成第三道闸 ——
/// 同名辅助函数＋同后缀，但站点写成别的形状（例如中间多包了一层 `to_string()`）就不再传播。
fn propagated_reasons(
    prefix: &str,
    region: &str,
    expr: &str,
    ident: &str,
    suffix: &str,
) -> Option<(&'static str, Vec<String>)> {
    let (helper, params) = enclosing_function(prefix)?;
    let normalized = normalize_expr(expr);
    let entry = PROPAGATED_REASON_SITES.iter().find(|entry| {
        entry.helper == helper && entry.suffix == suffix && entry.expr == normalized
    })?;
    let last_parameter = *split_top_level_arguments(params).last()?;
    let parameter_name = last_parameter.split(':').next()?.trim();
    if parameter_name != ident {
        return None;
    }
    let sites = helper_call_sites(region, helper);
    if sites.iter().any(|site| site.literal.is_none()) {
        return None;
    }
    // ⭐ T-FIX-1042：调用点计数/词表登记只做**独立判据**，⛔ 不再让一处过期的
    // `call_sites` 把整组转发值都折成 `Dynamic`。扫描器先把真实字面量收全，
    // 由 `the_propagated_reason_sites_publish_their_call_site_literals` 对账
    // 登记；这样登记漂移会响亮点名，而不是静默少 30+ 个 reason。
    let mut values: Vec<String> = sites
        .iter()
        .filter_map(|site| site.literal.clone())
        .map(|value| format!("{value}{suffix}"))
        .collect();
    values.sort();
    values.dedup();
    Some((entry.helper, values))
}

/// 生产区里 `helper` 的**声明**形参表原文（⛔ 调用点、注释、字符串内部都不算）。
fn function_parameters<'a>(region: &'a str, helper: &str) -> Option<&'a str> {
    let mask = skipped_offsets(region);
    let needle = format!("{helper}(");
    let (bytes, needle) = (region.as_bytes(), needle.as_bytes());
    let mut from = 0usize;
    while let Some(offset) = find(&bytes[from..], needle) {
        let at = from + offset;
        from = at + 1;
        if is_skipped(&mask, at) {
            continue;
        }
        if !is_function_head(&trimmed_line(region, at)) {
            continue;
        }
        let (params, _) = balanced_parens(region, at + helper.len())?;
        return Some(params);
    }
    None
}

/// 生产区里的 `const NAME: &str = "字面量";`（`pub` / `pub(crate)` 也收）。
///
/// ⚠ 按**名字**解析、不看模块路径：两个模块里同名常量会取后者。本仓今天没有
/// reason 由常量给出（这条路径由 `the_reason_site_scanner_classifies_every_known_shape`
/// 的合成样本覆盖）；真出现同名歧义时，把它改成带模块路径的键。
fn string_constants(files: &[(String, String)]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (_path, text) in files {
        for line in production_region(text).lines() {
            let line = line.trim();
            let body = line
                .strip_prefix("pub(crate) const ")
                .or_else(|| line.strip_prefix("pub const "))
                .or_else(|| line.strip_prefix("const "));
            let Some(body) = body else { continue };
            let Some((name, rest)) = body.split_once(':') else {
                continue;
            };
            if !is_simple_ident(name.trim()) {
                continue;
            }
            let Some(eq) = rest.find('=') else { continue };
            let value_expr = rest[eq + 1..].trim();
            let Some((value, consumed)) = parse_string_literal(value_expr) else {
                continue;
            };
            if value_expr[consumed..].trim() == ";" {
                out.insert(name.trim().to_owned(), value);
            }
        }
    }
    out
}

/// 抽出全部**可分类**的 reason 值，并**分别**报出接受与拒掉的数量。
///
/// 看不见的站点（`Dynamic` / `ArgumentName`）在这里不贡献值；由
/// `every_reason_occurrence_is_classified_or_explicitly_registered` 逐条点名。
fn reasons_in(source: &str, text: &str, consts: &BTreeMap<String, String>) -> Reasons {
    let mut accepted = BTreeSet::new();
    let mut rejected: Vec<(String, String, &'static str)> = Vec::new();
    for occurrence in reason_occurrences(source, text, consts) {
        for value in occurrence.kind.values() {
            if !value.is_empty()
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                accepted.insert(value);
            } else {
                let why = if value.is_empty() {
                    "emptyReasonValue"
                } else {
                    "reasonValueOutsideTheAlphanumericUnderscoreSet"
                };
                rejected.push((value, source.to_owned(), why));
            }
        }
    }
    Reasons { accepted, rejected }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .find(|index| &haystack[*index..*index + needle.len()] == needle)
}

// ---------------------------------------------------------------------------
// #340：看不见的站点**逐条登记**（⛔ 不是静默过滤）
// ---------------------------------------------------------------------------

/// 一条**运行时才算得出来**的 `"reason"` 站点。
///
/// 这些站点的值不是字面量：可能是**调用方送进来的入参**、`format!` 拼出来的、
/// 或**另一个 crate 的枚举**回答的。扫描器不猜 —— 逐条登记，并由
/// [`every_reason_occurrence_is_classified_or_explicitly_registered`] 断言
/// "实测站点集合 == 这张表**逐条**相等"（多一个、少一个、次数变了都红）。
struct DynamicReasonSite {
    /// `src/` 之后的路径（如 `domain/notes.rs`）。
    file: &'static str,
    /// **规范化**后的值表达式（空白折叠成单空格）。
    expr: &'static str,
    /// 该表达式在本文件出现的次数。
    occurrences: usize,
    /// 值从哪来（为什么静态看不见）。
    forwards: &'static str,
    /// 什么改动能让这一条**退役**（从表里删掉）。
    retires_when: &'static str,
}

/// 生产区实测 **14 次出现 / 8 个 distinct 表达式**（T-FIX-885 于 2026-11-27 在
/// 活尖端 `6a3375f2` 重测：`output_schema` 的类型声明 2 次、`item.reason` 4 次，
/// `domain/mod.rs` 的 `reason` 2 次，其余 7 个表达式各 1 次）。⭐ 十工具面
/// （`#176` 扩到十）在 `output_schema.rs` 加了**一处 schema 类型声明** ——
/// 该表达式**不产出任何值**（它只把值域声明成 `string`），词源仍是
/// `domain/mod.rs` 的 `apply_reject`。剩下每一条都是**真的**静态看不见。
///
/// ⚠ 这张表是**显式盲区清单**，不是"这些值不重要"：每一条都写清值从哪来、怎么退役。
/// ⛔ 不许为了让判据变绿而把新的动态站点塞进来 —— 能给出常量/枚举的，先给出名字。
const EXEMPT_DYNAMIC_REASON_SITES: [DynamicReasonSite; 13] = [
    DynamicReasonSite {
        file: "domain/mod.rs",
        expr: "Value::from(reason.clone())",
        occurrences: 1,
        forwards: "`Plan::Reject` 预览里的 `reason`：这是 `yeban_reject_proposal` **调用方送进来的\
                   入参**（用户数据），不是本层产出的故障词。",
        retires_when: "把 `Plan::Reject.reason` 换成闭合枚举（每个值一个常量）；在此之前它没有\
                       可冻结的词汇表。",
    },
    DynamicReasonSite {
        file: "domain/mod.rs",
        expr: "reason",
        occurrences: 2,
        forwards: "`apply_reject` 的 `reason` 参数（入库的用户数据，经响应原样返回）与 \
                   `sampler_binding_warnings` 的动态分类分支（`sample_missing` 之外的 \
                   `path_unresolved` / `sfz_missing`，值来自运行时候选分类）各 1 处。",
        retires_when: "两处都改成闭合枚举/常量（或扫描器能解析分类枚举）时退役。",
    },
    DynamicReasonSite {
        file: "domain/notes.rs",
        expr: "reason",
        occurrences: 1,
        forwards: "`resolved.unresolved_reason()`：词由**别的 crate**（`yeban_render::inserts::\
                   UnresolvedReason`）的 `as_str()` 给出。它的三个取值今天**已经**以字面量站点\
                   出现在词表里（`trackNotFound` / `slotOutOfRange` / `paramIndexOutOfRange`），\
                   但本站点静态看不见 —— 传播需要跨 crate 的枚举读数，不在本片边界内。",
        retires_when: "扫描器能解析跨 crate 的 `enum ...::as_str()` 匹配表时退役（届时这三个值\
                       的贡献已由字面量站点覆盖, 本条只是重复）。",
    },
    // ⭐ 十工具面（`#176` 扩到十）新增：这是**广播面**的站点，⛔ 与前三条同类（运行时值）。
    // ⭐ T-FIX-2005347：`strip_next_step_schema()`（T-FIX-2005124）是第 3 处同形声明，出现 2 → 3。
    // ⭐ T-FIX-2014456：`strip_next_step_schema()` 已不在生产区，出现 3 → 2。
    DynamicReasonSite {
        file: "output_schema.rs",
        expr: "{\"type\": \"string\"}",
        occurrences: 2,
        forwards: "两处 **outputSchema 类型声明**（`json!` 里 `reason` 键后面的那个类型节点）：\
                   `missing_sample_items()`（保存侧 `missingSamples.items[]` 与提案侧 \
                   `samplerWarnings[]` 共用）与 `reject_proposal()`。⇒ 本站点**一个值都不产出**：\
                   它只声明\"那个 `reason` 是字符串\"。真正的值由 `domain/mod.rs` 的 \
                   `sampler_binding_warnings` / `apply_reject` 站点给出（各自的值/分类在本表\
                   或 `GOLDEN_REASONS` 上登记）。",
        retires_when: "把这两条声明改成**闭合词表**（`\"enum\": [...]` 或 `\"const\"`）⇒ 本站点成为\
                       可解析的字面站点，本登记项必须删掉；或者 schema 不再广播 `reason` 键\
                       （长形状去掉）同理退役。",
    },
    // ⭐ T-FIX-249：保存侧 / 提案侧缺样本条目（同一个 `embed_samples::MissingSample`
    // 形状）在 `domain/mod.rs` 的 4 个 `json!` 站点把 `item.reason` 原样播出。
    DynamicReasonSite {
        file: "domain/mod.rs",
        expr: "item.reason",
        occurrences: 4,
        forwards: "`MissingSample.reason` 是 `String`（由 `embed_samples::collect` 在运行时按\
                   路径/SFZ/样本三种失败分类写入，值分别是 `path_unresolved` / `sfz_missing` / \
                   `sample_missing`）；四个站点（保存预览、提案预览、提案回执、保存回执）\
                   都原样转发同一个字段 ⇒ 静态扫描器只看见 `item.reason`，看不见值。",
        retires_when: "把 `MissingSample.reason` 改成闭合枚举，且四个站点都用同一份 `as_str()`\
                       字面表（或扫描器能解析该枚举）时退役；届时这三条值由字面站点覆盖，\
                       本登记项必须删掉。",
    },
    // ⭐ SVS：`domain/svs.rs` 里两处 `"reason": reason` 变量站点（同一 (file, expr) 键，出现 2 次）。
    DynamicReasonSite {
        file: "domain/svs.rs",
        expr: "reason",
        occurrences: 2,
        forwards: "`io_fault` 的 `match`（TimedOut ⇒ `serviceTimeout` / ConnectionRefused|NotFound ⇒ \\\n                   `serviceUnreachable` / 其余 ⇒ `serviceIoError`；其中 `serviceUnreachable` 已有字面量站点）\\\n                   与 `param_fault` 的 `reason` 入参（47 个调用点送进来的字面量校验词，40 个不同值）\\\n                   ⇒ 扫描器看不见运行时的值：`match` 不在可解析 `let` 形状内（只认单个字面量与 \\\n                   `if/else`），`reason` 又不是 `param_fault` 的最后一个入参（末参是 `message`），调用点传播不适用。",
        retires_when: "`io_fault` 改成字面量 `if/else` 链或闭合枚举，且 `param_fault` 的 `reason` 改成最后一个入参\\\n                       并登记调用点传播时退役（届时两处都成为可分类站点，本登记项必须删掉）。",
    },
    // ⭐ `notesEmpty` 的可选原因（继承 main tip 的新站点；与 set_hdcc 语义无关，
    // 但它让全量判据红，故在本支显式登记 ⛔ 不放宽扫描器）：
    DynamicReasonSite {
        file: "domain/sfz.rs",
        expr: "reason",
        occurrences: 1,
        forwards: "`render_sfz_wav` 的 `notesEmpty.reason` 来自 `self.empty_schedule_reason`\
                   （`Option<&'static str>` 字段，由装载/排程路径在运行时写入）再 \
                   `unwrap_or(\"noNotesInWindow\")`；扫描器只认单个字面量 / 可解析 `let` / \
                   `if` 链，看不见结构体字段。",
        retires_when: "把 `empty_schedule_reason` 改成闭合枚举（每个值一个 `as_str()` 常量）\
                       且扫描器能解析该字段的赋值时退役；在此之前它没有可冻结的词表。",
    },
    // ⭐ T-FIX-744：`production_region` 修正后暴露的两处运行时站点。
    DynamicReasonSite {
        file: "domain/mod.rs",
        expr: "issue.reason.warning_reason()",
        occurrences: 1,
        forwards: "`probe.issues` 的采样预检告警把 `issue.reason` 经 `warning_reason()` \
                   转成字符串后放进 `json!` 的 `reason` 键；具体值是运行时按样本/路径失败\
                   分类算出的，静态扫描器只看见方法调用。",
        retires_when: "把 `ProbeIssue.reason` 改成闭合枚举，或在扫描器能解析\
                       `warning_reason()` 的匹配表时退役。",
    },
    DynamicReasonSite {
        file: "domain/render.rs",
        expr: "reason",
        occurrences: 2,
        forwards: "插件状态解码/恢复失败的两处 `render_failed` 把 `reason` 形参原样放进 \
                   `json!`；值由上游运行时故障分类传入，扫描器只看见形参。",
        retires_when: "把这两处改成闭合枚举常量，或让 `reason` 成为可传播的尾参时退役。",
    },
    DynamicReasonSite {
        file: "recovery.rs",
        expr: "Value::from(value)",
        occurrences: 1,
        forwards: "模块内 `fn reason(data, value)` 的唯一写入点：`value` 是调用方传入的\
                   已分类 reason（`reason_for_code` 或领域实现给出），扫描器只看见形参。",
        retires_when: "把该 helper 内联到所有调用点、每个调用点给字面量，或扫描器支持\
                       通用 `&str` 末参传播时退役。",
    },
    // ⭐ T-FIX-563：`combine()` 里并存引用冲突的 reason 由 `format!` 在运行时拼接。
    DynamicReasonSite {
        file: "domain/name_refs.rs",
        expr: "format!(\"{kind}RefConflict\")",
        occurrences: 1,
        forwards: "`combine()` 里并存引用冲突的 `reason`：`kind`（Track / Clip / Section）运行时才确定，\
                   三个取值（`trackRefConflict` / `clipRefConflict` / `sectionRefConflict`）由 \
                   `format!` 拼出；扫描器只认字面量 / 可解析 `let` / `if` 链，看不见 `format!` 的拼接。\
                   其中 `sectionRefConflict` 在 `domain/notes.rs` 的 RemoveSection 解析臂另有一处字面站点。",
        retires_when: "把 `combine()` 的冲突 `reason` 按 kind 分写成三处字面量（或 `kind` 改成闭合枚举\
                       且扫描器能解析 `format!` 拼接）时退役。",
    },
    // ⭐ T-FIX-2005347：`domain/render_task.rs:275` 把已存失败原因原样转出。
    DynamicReasonSite {
        file: "domain/render_task.rs",
        expr: "reason.clone()",
        occurrences: 1,
        forwards: "`mark_failed` 存下的失败原因（`failure_from_fault` 的领域故障信封，`spawn_failure_reason` / \
                   `panic_reason` 的 `renderTaskSpawnFailed` / `renderTaskWorkerPanicked` 在内）在 \
                   `render_task_status` 里原样放进 `json!` 的 `reason` 键；值由运行时的任务失败分类决定，\
                   扫描器只看见 `clone()`。",
        retires_when: "把该转发点改成闭合枚举常量（或扫描器能解析 `mark_failed` 的入参传播）时退役。",
    },
    // ⭐ pack124 组装尖端重钉（2026-12-08）：`reject_unknown_keys_full` 体内唯一的
    // `"reason"` 站点（`domain/notes.rs:7013`）。`reason` 是该函数的第 4 个形参
    // （末参是 `hint`），调用点传播不适用；值由 56 条宏化 rejector 与 33 处直接
    // 调用点送进来的字面量给出（见 `SCANNER_BLIND_LITERAL_REASONS` 的登记）。
    DynamicReasonSite {
        file: "domain/notes.rs",
        expr: "Value::from(reason)",
        occurrences: 1,
        forwards: "`reject_unknown_keys_full` 的 `reason` 形参（调用方送进来的字面量，见上）；\
                   本站点只是把它原样放进 `json!` 的 `reason` 键。",
        retires_when: "把 `reason` 改成 `reject_unknown_keys_full` 的最后一个形参并登记调用点传播，\
                       或扫描器能解析宏调用 `define_key_rejectors!` 的字面量时退役。",
    },
];

/// `recovery` 的 `.entry("reason".to_owned())` 是扫描器尚未认识的字面键插入形状：
/// 它不是扫描器的已知 `insert` / 索引赋值 / `json!` 值键，分类器只能报 `Unclassified`。
/// 这类站点必须逐条登记，且出现次数精确匹配；其它任何未分类写法仍然直接红。
struct UnclassifiedReasonSite {
    file: &'static str,
    context: &'static str,
    occurrences: usize,
    why: &'static str,
}

const EXEMPT_UNCLASSIFIED_REASON_SITES: [UnclassifiedReasonSite; 1] = [UnclassifiedReasonSite {
    file: "recovery.rs",
    context: "data.entry(\"reason\".to_owned())",
    occurrences: 2,
    why: "`enrich_error` 按 `reason_for_code(&code)` 补领域失败 reason（`or_insert_with`），\
              `enrich_impl_error` 补 `implementationError`；两处都先构造 `\"reason\"` 键再由\
              `entry` 写入值，扫描器只认识 `insert(\"reason\", value)` / 索引赋值，故当前\
              形状无法从值侧分类。",
}];

/// 一处 `"reason"` 只是**参数名 / 入参键名**（⛔ 不是 `data.reason` 值键）的出现。
struct ReasonArgumentNameUse {
    file: &'static str,
    /// 该行里必须出现的稳定片段（同一行可能有别的 `"reason"`）。
    marker: &'static str,
    occurrences: usize,
    why: &'static str,
}

/// 生产区实测 **9 处**（2026-10-25 #340 开工 3 处；2026-11-14 B2 加第 4 处；
/// 2026-11-24 T-FIX-249 加第 5 处；T-FIX-885 在活尖端 `6a3375f2` 再加 `recovery.rs`
/// 的 3 处读取与 `domain/notes.rs` 的 1 处字段名清单）：它们都不是故障数据的 reason 值。
const REASON_ARGUMENT_NAME_USES: [ReasonArgumentNameUse; 10] = [
    ReasonArgumentNameUse {
        file: "output_schema.rs",
        marker: "\"required\": [\"trackId\", \"binding\", \"sample\", \"reason\", \"detail\"]",
        occurrences: 1,
        why: "T-FIX-249：`missing_sample_items()` 的 outputSchema **必填键名清单**里的 \
              `reason`；它只声明字段名，不产出值。真正的值由 `domain/mod.rs` 的 \
              `sampler_binding_warnings` 站点给出（已登记为动态站点）。",
    },
    ReasonArgumentNameUse {
        file: "tools.rs",
        // T-FIX-2003068：`reason` 加了 maxLength 上界后由 `param("reason", "string", …)`
        // 改为多行 `bounded_param(\n "reason",\n "string", …)`。marker 落到参数名自身
        // （该形态在本文件唯一），两种构造都能命中，避免误判参数名消失。
        marker: "\"reason\",",
        occurrences: 1,
        why: "`yeban_reject_proposal` 的**工具参数名**（`MCP-TOOL` 契约里的入参），不是 `data.reason`。",
    },
    ReasonArgumentNameUse {
        file: "samples.rs",
        marker: "\"reason\" => Value::from(",
        occurrences: 1,
        why: "规范样本按**参数名**匹配 `reason`，右侧是夹具入参（`织体过密`），不是故障词。",
    },
    ReasonArgumentNameUse {
        file: "domain/mod.rs",
        marker: "arg_str(call, \"reason\")",
        occurrences: 1,
        why: "读取调用方入参的**键名** `reason`；值本身由调用方给出，不是本层的词。",
    },
    ReasonArgumentNameUse {
        file: "domain/mod.rs",
        marker: "data.get(\"reason\")",
        occurrences: 1,
        why: "B2（2026-11-14）：`with_unsaved_change_stats` 按**已构造失败**的 \
              `data.reason` 判别要不要并入未保存编辑统计，读的是键名；值 \
              （`samplerUnreadable`）有自己的字面站点（`domain/embed_samples.rs`），\
              不是本层的词。",
    },
    // ⭐ T-FIX-885：recovery 层的 3 处 `data.get("reason")` 读取（键名，不是产出值）。
    ReasonArgumentNameUse {
        file: "recovery.rs",
        marker: "let reason = data.get(\"reason\")",
        occurrences: 2,
        why: "`infer_path` 读取已构造失败数据的 reason 以推断字段路径；输入是调用方\
              或 `enrich_error` 已写入的值，不是本层新词。",
    },
    ReasonArgumentNameUse {
        file: "recovery.rs",
        marker: "\"ENTITY_NOT_FOUND\" => match data.get(\"reason\")",
        occurrences: 1,
        why: "`entity_candidates` 按 reason 选择候选实体；同样是读取已有失败数据。",
    },
    ReasonArgumentNameUse {
        file: "recovery.rs",
        marker: "if data.get(\"reason\")",
        occurrences: 2,
        why: "`next_step_for_domain` 按 `opsValidationFailed` 选择重试模板；读取键名。",
    },
    // ⭐ T-FIX-885：`notes.rs` 的字段名校验数组。
    ReasonArgumentNameUse {
        file: "domain/notes.rs",
        marker: "for key in [\"reason\"",
        occurrences: 1,
        why: "`unknown*Field` 的字段名清单把 `reason` 作为被校验的键名，不产出值。",
    },
    ReasonArgumentNameUse {
        file: "domain/mod.rs",
        marker: "\"parameter\": \"reason\"",
        occurrences: 1,
        why: "T-FIX-1104：空 reason 拒绝的载荷用 `parameter` 点名被拒的**参数名** `reason`；它是参数身份，不是 `data.reason` 的值。",
    },
];

// 站点普查的冻结读数。口径：`production_region` 里 `"reason"` 的**出现次数**
// （不是行数：一行里可能有两个；也不是 distinct 值数）。新增/删除任何站点都必须
// **故意**改这些数 —— 这是"看全了"这件事本身的机械契约。
// ⭐ [G18]：`domain/section_build.rs` 的三条单边输入结构化拒绝（`missingTonic` /
// `missingMode` / `missingSpaceOrMode`）各为一处字面 `"reason"` 键站点
// ⇒ 出现 221 → 224、键站点 218 → 221、字面站点 210 → 213。
// ⭐ `ADR-0030`：`domain/stems.rs` 的 `SkippedTrack::to_value()` 两个 `json!` 分支
// 各为一处字面 `"reason"` 键站点（`masterBusTrack` / `notASourceNode`）
// ⇒ 出现 224 → 226、键站点 221 → **223**（CI Run `40487059733` 的 `left:` 实测值）、
// 字面站点 213 → **215**（由恒等式 223 = 字面 215 ＋ 可解析 `let` 2 ＋ 运行时 6 收敛，
// 而 2 与 6 由本文件下方两条断言各自钉住 —— ⛔ 不是手点数出来的）。
// ⭐ **调用点传播片**（2026-10-28）：⛔ 不改**出现数**（生产区一个字符没动），
// 只将 3 处运行时站点**重新分类**成 `Propagated` ⇒ 恒等式换成
// 223 = 字面 215 ＋ 可解析 `let` 2 ＋ 运行时 3 ＋ 传播 3（四条读数各由一条断言钉住）。
// ⭐ 整片段 op 片（2026-10-29）：`quantizeClip`/`duplicateClip` 的 3 处新字面
// `"reason"` 键站点（`quantizeGridMustBeNonZero` / `duplicateClipPlacementPairRequired`
// / `clipAlreadyExists` 复用）⇒ 出现 226 → 229、键站点 223 → 226、字面站点 215 → 218。
// ⭐ **十工具广播片**（`#176` 扩到十，2026-10-29）：`output_schema.rs` 的
// `reject_proposal()` 里 `"reason": {"type": "string"}` 是一处**键站点**（值 = 类型节点 ⇒
// 扫描器归为 `Dynamic`，已逐条登记进 [`EXEMPT_DYNAMIC_REASON_SITES`] 第四条）
// ⇒ 运行时站点 3 → **4**、键站点 226 → **227**、出现 229 → **230**
// （恒等式仍闭合：227 = 字面 218 ＋ 可解析 `let` 2 ＋ 运行时 4 ＋ 传播 3；
// 230 = 227 ＋ 参数名 3。⚠ 字面/`let`/传播/参数名四条读数**一个都没动** ——
// 本片在生产区只加了这一条）。
// ⭐ VST3 乐器宿主一期（本支）：`domain/render.rs` 的 `pluginLoad` / `pluginActivate`
// 与 `domain/mod.rs` 的 `pluginLoadFailed` 3 处新字面 `"reason"` 键站点
// ⇒ 出现 230 → 233、键站点 227 → 230、字面站点 218 → 221
// （恒等式仍闭合：230 = 字面 221 ＋ 可解析 `let` 2 ＋ 运行时 4 ＋ 传播 3；
// 233 = 230 ＋ 参数名 3。）
// SVS：恒等式仍闭合：258 = 字面 247 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；
// 261 = 258 ＋ 参数名 3（字面 +29 站点、运行时 +2 站点）。
// 合入树（插件宿主一期 ＋ SVS）：插件 3 处新字面键站点（`pluginLoad` /
// `pluginActivate` / `pluginLoadFailed`）⇒ 字面 247 → 250、键站点 258 → 261、
// 总出现 261 → 264；恒等式仍闭合：261 = 字面 250 ＋ 可解析 `let` 2 ＋
// 运行时 6 ＋ 传播 3；264 = 261 ＋ 参数名 3。
// ⭐ 效果器宿主（本支）：`domain/render.rs` 的 `pluginEffectActivate` / `pluginEffectLoad`
// 内嵌采样（本支）：7 处新 `samplerUnreadable` 字面站点 ⇒ 出现 266 → 273、
// 键站点 263 → 270、字面站点 252 → 259
// （恒等式仍闭合：270 = 字面 259 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；
// 273 = 270 ＋ 参数名 3。）
// 整曲总览图（本支）：`domain/song_overview.rs` 的 `unknownResolution` 字面站点与
// `providerUnavailable`（经 `PROVIDER_UNAVAILABLE_REASON` 常量解析的字面站点）
// ⇒ 出现 273 → 275、键站点 270 → 272、字面站点 259 → 261
// （恒等式仍闭合：272 = 字面 261 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；
// 275 = 272 ＋ 参数名 3。）
// 2 处新字面 `"reason"` 键站点 ⇒ 出现 264 → 266、键站点 261 → 263、字面站点 250 → 252
// （恒等式仍闭合：263 = 字面 252 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；
// 266 = 263 ＋ 参数名 3。）
// ARA 宿主（本支）：`domain/mod.rs` 的 `araSessionNotFound` 字面站点 ⇒
// 出现 275 → 276、键站点 272 → 273、字面站点 261 → 262
// （恒等式仍闭合：273 = 字面 262 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；
// 276 = 273 ＋ 参数名 3。）
// 整曲总览图 Phase 2（本支）：`domain/song_overview.rs` 的 `invalidExpectedLevels`
// 2 处字面站点与 `unknownProfile` 1 处 ⇒ 出现 276 → 279、键站点 273 → 276、
// 字面站点 262 → 265（恒等式仍闭合：276 = 字面 265 ＋ 可解析 `let` 2 ＋
// 运行时 6 ＋ 传播 3；279 = 276 ＋ 参数名 3。）
// 手动相位对齐（本支）：`domain/notes.rs` 的 `delayUnitAmbiguous` /
// `delayUnitRequired` 2 处字面站点与 `reject_unknown_keys` 的 2 处新调用点 ⇒
// 出现 279 → 283、键站点 276 → 280、字面站点 265 → 269（恒等式仍闭合：280 =
// 字面 269 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；283 = 280 ＋ 参数名 3。）
// 传播站点仍为 3（新增的是同一共享助手的调用点，不是新站点）。
// Songmap HTML 报告（本支）：`domain/song_overview.rs` 的 `unknownFormat` 与
// `includePngPathRequiresJson` 各 1 处字面站点 ⇒ 出现 283 → 285、键站点 280 → 282、
// 字面站点 269 → 271（恒等式仍闭合：282 = 字面 271 ＋ 可解析 `let` 2 ＋
// 运行时 6 ＋ 传播 3；285 = 282 ＋ 参数名 3。）
// 合入 OTCP × 相位对齐 × HTML（本合入）：OTCP 支 `domain/otcp.rs` 的 22 处新字面站点
// ⇒ 出现 285 → 307、键站点 282 → 304、字面站点 271 → 293（恒等式仍闭合：304 =
// 字面 293 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；307 = 304 ＋ 参数名 3。）
// MoveTrack MCP 工具（本合入）：`domain/mod.rs` 的 `plan_move_track` 新增 2 处
// `reason` 字面站点（`alreadyAtTargetIndex` / `masterBusTrackCannotBeMoved`）
// ⇒ 出现 307 → 309、键站点 304 → 306、字面站点 293 → 295
// （恒等式仍闭合：306 = 字面 295 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；
// 309 = 306 ＋ 参数名 3。）
// 自动相位对齐（本合入）：`domain/phase_align_auto.rs` 新增 8 处
// `reason` 字面站点 ⇒ 出现 316 → 324、键站点 313 → 321、字面站点 302 → 310
// （恒等式仍闭合：321 = 字面 310 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；
// 324 = 321 ＋ 参数名 3。）
// 雨窗空轨豁免（本合入）：`domain/stems.rs` 新增 1 处 `emptyTrack`
// 字面站点 ⇒ 出现 324 → 325、键站点 321 → 322、字面站点 310 → 311
// （恒等式仍闭合：322 = 字面 311 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；
// 325 = 322 ＋ 参数名 3。）
// DeviceParam 按名寻址（本合入）：`domain/automation.rs` 的唯一解析入口新增
// 8 处字面站点（4 条新 reason 与 `trackNotFound` / `slotOutOfRange` /
// `paramIndexOutOfRange` 的同入口发射点）；另 `domain/render.rs` 新增 1 处
// `incompleteDrumNoteMap` 渲染预警 ⇒ 出现 325 → 334、键站点 322 → 331、
// 字面站点 311 → 320（恒等式仍闭合：331 = 字面 320 ＋ 可解析 `let` 2 ＋
// 运行时 6 ＋ 传播 3；334 = 331 ＋ 参数名 3。）
// stdio provider 接线（本合入）：真实 provider 自 `yeban-app` 迁入本 crate
// （新增 `src/song_overview_provider.rs` / `src/phase_align_auto_provider.rs`），
// 随之迁入 3 处字面站点（`samplerUnreadable` 1 处、`renderFailed` 2 处）
// ⇒ 出现 334 → 337、键站点 331 → 334、字面站点 320 → 323
// （恒等式仍闭合：334 = 字面 323 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；
// 337 = 334 ＋ 参数名 3。）
// 本票（MidiCc ＋ lyrics）：`setLyrics` 的 5 处新字面站点 ＋ `parse_static_lane`
// 的 MidiCc 臂复用既有 `staticLaneNotApplicable` 1 处新字面站点 ⇒ 出现 337 → 343、
// 键站点 334 → 340、字面站点 323 → 329（恒等式仍闭合：340 = 字面 329 ＋ 可解析
// `let` 2 ＋ 运行时 6 ＋ 传播 3；343 = 340 ＋ 参数名 3。）
// B2（2026-11-14）：`with_unsaved_change_stats` 的 `data.get("reason")` 是第 4 处
// **参数名**站点（已登记进 [`REASON_ARGUMENT_NAME_USES`]）⇒ 参数名 3 → 4、
// 总出现 343 → 344（键站点 340 不动；344 = 340 ＋ 参数名 4）。
// B7（本支）：`yeban_list_instruments` 目录模式在 `domain/mod.rs` 新增 5 处
// 字面站点（`listDirectoryEmpty` / `listDirectoryNotDirectory` /
// `listDirectoryNotFound` 各 1 处、`listDirectoryReadFailed` 2 处）⇒ 出现
// 344 → 349、键站点 340 → 345、字面站点 329 → 334（恒等式仍闭合：
// 345 = 字面 334 ＋ 可解析 `let` 2 ＋ 运行时 6 ＋ 传播 3；349 = 345 ＋ 参数名 4）。
// ⭐ T-FIX-249（2026-11-24，`4ab08005` 实测）：把黄金表漏登的 5 条 reason 与
// 缺样本载荷补齐后，扫描器读数在本尖端为 字面 353 ＋ `let` 2 ＋ 运行时 12 ＋
// 传播 3 ＝ 键站点 **370**；总出现 **375** ＝ 370 ＋ 参数名 **5**。运行时 12
// 由本文件 [`EXEMPT_DYNAMIC_REASON_SITES`] 的 7 个 distinct 表达式逐条登记
// （output_schema 类型声明 2 次、`item.reason` 4 次、其余各 1 次）。
// ⛔ 这些数是**实测**的规模契约，不是从历史增量手推的。
//
// ⭐ T-FIX-1042（2026-11-28，活尖端 `0b6aa570`）：先复现 6 红。根因不是区间掩码本身，
// 而是 `PROPAGATED_REASON_SITES` 的 `reject_unknown_keys` 登记仍写 `call_sites: 38`
// （`addChord` / `addNotes` 两个新调用点未登记，实测 40）⇒ `propagated_reasons` 的
// `sites.len() != entry.call_sites` 守卫直接返回 `None`，37 个 `unknown*Field`
// 全部从可分类面消失（读数 326 → 293）。把登记重钉为 40、补 `unknownAddChordField` /
// `unknownAddNotesField` 后，词表再补 3 条新 reason（`chordStartTickMismatch` /
// `duplicateNoteInBatch` / `emptyNoteBatch`）⇒ 黄金表 325 → **330**。
// 实测：字面 362 ＋ 可解析 `let` 2 ＋ 运行时 14 ＋ 传播 4 ＝ 键站点 **382**；
// 总出现 **393** ＝ 382 ＋ 参数名 9 ＋ 未分类登记 2。
// ⭐ T-FIX-1086（2026-11-29，活尖端 `495f9102`）：`sfz.rs` 的 `silent_reason`
// 两分支字面量绑定（`if all_builtin_silence { "allNotesBuiltinSilence" } else
// { "allNotesSilent" }`）⇒ 可解析 `let` 2 → 3、键站点 397 → 398、总出现
// 411 → 412（恒等式仍闭合：398 = 字面 377 ＋ 可解析 3 ＋ 运行时 14 ＋ 传播 4；
// 412 = 398 ＋ 参数名 12 ＋ 未分类登记 2）。
// ⭐ 2026-11-30 CI 修复（main 普查）：`read_required_u64_at_least_one` 新增字面站点
// ⇒ 字面 377 → 378、键站点 398 → 399、总出现 412 → 413（399 = 378 ＋ 3 ＋ 14 ＋ 4）。
// ⭐ T-FIX-744（本支，79550b3 实测）：`production_region` 改为抹除全部 `#[cfg(test)]`
// 条目后，原本被首个测试模块截断的生产站点重新进入扫描：
// ⭐ T-FIX-563：名字/序号寻址新增 13 个字面站点、17 个键站点、2 个参数名站点
// ⇒ 出现 464 → **483**，键站点 450 → **467**（= 字面 440 ＋ 可解析 let 3 ＋ 运行时 20 ＋ 传播 4），
// 参数名 14、未分类 2（483 = 467 ＋ 14 ＋ 2）。数值均取自
// `print_fault_vocabulary_metrics` 的实测读数，不手算。
// ⭐ T-FIX-2005347（本支，活尖端 `f1a025ba6`）：出现 474 → **491**、键站点 460 → **477**、
// 字面站点 435 → **449**（＋14：6 条新 reason 的字面站点 ＋ T-FIX-563 的 name_refs.rs 7 处 ＋
// notes.rs 的 sectionRefConflict 字面站点 1 处）、运行时 18 → **21**（＋3：render.rs:2226 的
// json!(if …) 站点、render_task.rs:275 的 reason.clone() 转发、output_schema.rs:530 的第 3 处
// 类型声明）。恒等式仍闭合：477 = 字面 449 ＋ 可解析 `let` 3 ＋ 运行时 21 ＋ 传播 4；
// 491 = 477 ＋ 参数名 12 ＋ 未分类登记 2。数值均取自 `print_fault_vocabulary_metrics` 的实测读数，不手算。
// ⭐ T-FIX-2005469（本支，活尖端 `acf5882e`）：出现 491 → **499**、键站点 477 → **485**、
// 字面站点 449 → **457**（＋8：6 条新 reason 的字面站点 —— `audioClipTransform` 3 处，
// 其余 5 条各 1 处）。恒等式仍闭合：485 = 字面 457 ＋ 可解析 `let` 3 ＋ 运行时 21 ＋ 传播 4；
// 499 = 485 ＋ 参数名 12 ＋ 未分类登记 2。数值均取自 `print_fault_vocabulary_metrics` 的实测读数，不手算。
// ⭐ T-FIX-2004882（本支，返工 T-FIX-1932，活尖端 `5a02a39e`）：出现 499 → **502**、
// 键站点 485 → **488**、字面站点 457 → **460**（＋3：`auxReturnBus` 1 处字面站点 ＋
// 补登冻结 S4 的 `alreadyFrozen` / `notFrozen` 各 1 处 —— 后两者生产站点在尖端已在、
// 黄金表漏登，基线实测 `left:` 键站点 487、reason 数 403）。恒等式仍闭合：
// 488 = 字面 460 ＋ 可解析 `let` 3 ＋ 运行时 21 ＋ 传播 4；502 = 488 ＋ 参数名 12 ＋
// 未分类登记 2。数值以本判据的 `left:` 报出值为准（⛔ 不手算）。
// ⭐ T-FIX-2012551（本支，活尖端 `0ce6d8e0`）：出现 502 → **505**、
// 键站点 488 → **491**、字面站点 460 → **463**（＋3：`loopExpansionTooLarge` 的
// 3 处字面站点 —— `domain/render.rs` 1 处 ＋ `song_overview_provider.rs` 2 处；
// 该 reason 由 2af8c46ae“循环展开物化上限”合入）。恒等式仍闭合：
// 491 = 字面 463 ＋ 可解析 `let` 3 ＋ 运行时 21 ＋ 传播 4；505 = 491 ＋ 参数名 12 ＋
// 未分类登记 2。数值以本判据的 `left:` 报出值与 `print_fault_vocabulary_metrics` 为准（⛔ 不手算）。
// ⭐ T-FIX-2014456（本支，活尖端 `3a06e8b2`）：出现 505 → **509**、
// 键站点 491 → **495**、字面站点 463 → **469**（＋6：`yeban_audition_proposal` 的 5 条新 reason
// 的字面站点 —— `invalidSeconds` 2 处，其余 4 条各 1 处）、运行时 21 → **19**（－2：
// `domain/render.rs:2226` 的 `json!(if …)` 站点与 `output_schema.rs` 的第 3 处类型声明
// 已不在生产区）。恒等式仍闭合：495 = 字面 469 ＋ 可解析 `let` 3 ＋ 运行时 19 ＋ 传播 4；
// 509 = 495 ＋ 参数名 12 ＋ 未分类登记 2。数值以本判据的 `left:` 报出值与 `print_fault_vocabulary_metrics` 为准（⛔ 不手算）。
// ⭐ pack124 组装尖端重钉（2026-12-08，活尖端 `3d55fb972`，metrics 实测）：出现 509 → **494**、
// 键站点 495 → **480**、字面站点 469 → **454**（－15：组装尖端实测值，源于基线之后 Fault 简写
// 重构等生产区改动收拢字面站点；本钉只取实测值，不逐站手算）、运行时 19 → **20**（＋1：`reject_unknown_keys_full` 体内的
// `Value::from(reason)` 动态站点）、传播 4 → **3**（－1：`reject_unknown_keys` 传播条目退役，
// 只剩 `read_non_empty_string` 2 处与 `tick_fault` 1 处）。恒等式仍闭合：
// 480 = 字面 454 ＋ 可解析 `let` 3 ＋ 运行时 20 ＋ 传播 3；494 = 480 ＋ 参数名 12 ＋ 未分类登记 2。
const REASON_OCCURRENCES_TOTAL: usize = 494;
// ⭐ T-FIX-885（2026-11-27，活尖端 `6a3375f2`）：字面 356 ＋ 可解析 `let` 2 ＋
// 运行时 14 ＋ 传播 3 ＝ 键站点 375；总出现 386 ＝ 375 ＋ 参数名 9 ＋
// 未分类登记 2（`recovery.rs` 的 `.entry("reason".to_owned())`，见
// [`EXEMPT_UNCLASSIFIED_REASON_SITES`]）。
// ⭐ T-ISS-MWYVY3CZ-r2（2026-11-27，活尖端 `b24f4a1e`，hub seq 18361 返工）：
// 8a9f8cea（T-FIX-957）给 `domain/automation.rs:1018` 的动态站点加的豁免条目退役，
// `tick_fault` 传播 3 → 4 ⇒ 运行时 15 → 14、键站点 377 → 377、总出现 388 → 388；
// 字面 / 可解析 `let` / 参数名 / 未分类登记数都不变。
// ⭐ MCP-TOOL-003：键站点 208 → 216、字面站点 200 → 208 —— 新形态在
// `domain/notes.rs` / `tools.rs` 里新增的 8 处字面 `"reason"` 站点
// （tick 0、`bpmOutOfRange` 复用、`tempoPointNotFound`、`timeSignaturePointNotFound`
// 与描述文本里的键形状；逐文件拆分以扫描器读数为准，此处不手数）。
const REASON_KEY_SITES_TOTAL: usize = 480;
const REASON_LITERAL_SITES_TOTAL: usize = 454;
const REASON_RESOLVED_SITES_TOTAL: usize = 3;
const REASON_DYNAMIC_SITES_TOTAL: usize = 20;
const REASON_PROPAGATED_SITES_TOTAL: usize = 3;
const REASON_ARGUMENT_NAME_TOTAL: usize = 12;

/// 把"看不见的站点"折成失败字符串：未登记的 `Dynamic` / `ArgumentName` /
/// 任何 `Unclassified` **都点名 file:line**；陈旧的登记项同样变红。
fn unexplained_reason_sites(occurrences: &[ReasonOccurrence]) -> Vec<String> {
    let mut failures = Vec::new();
    let mut dynamic: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut propagated: BTreeMap<(String, String, String), Vec<usize>> = BTreeMap::new();
    let mut arguments = vec![0usize; REASON_ARGUMENT_NAME_USES.len()];
    let mut unclassified: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for occurrence in occurrences {
        let file = relative_to_src(&occurrence.path);
        match &occurrence.kind {
            ReasonOccurrenceKind::Dynamic(expr) => dynamic
                .entry((file, expr.clone()))
                .or_default()
                .push(occurrence.line),
            ReasonOccurrenceKind::Propagated(helper, suffix, _values) => propagated
                .entry((file, helper.clone(), suffix.clone()))
                .or_default()
                .push(occurrence.line),
            ReasonOccurrenceKind::ArgumentName(context) => {
                let matched = REASON_ARGUMENT_NAME_USES.iter().position(|entry| {
                    entry.file == file.as_str() && context.contains(entry.marker)
                });
                match matched {
                    Some(index) => arguments[index] += 1,
                    None => failures.push(format!(
                        "{file}:{} 的 `\"reason\"` 只是参数名, 但没有登记（{context}）",
                        occurrence.line
                    )),
                }
            }
            ReasonOccurrenceKind::Unclassified(context) => unclassified
                .entry((file, context.clone()))
                .or_default()
                .push(occurrence.line),
            ReasonOccurrenceKind::Literal(_) | ReasonOccurrenceKind::Resolved(_) => {}
        }
    }
    for ((file, expr), lines) in &dynamic {
        let at = lines.first().copied().unwrap_or_default();
        match EXEMPT_DYNAMIC_REASON_SITES
            .iter()
            .find(|entry| entry.file == file.as_str() && entry.expr == expr)
        {
            None => failures.push(format!(
                "{file}:{at} 的动态 `\"reason\"` 站点 `{expr}` 没有登记（出现 {} 次）",
                lines.len()
            )),
            Some(entry) if entry.occurrences != lines.len() => failures.push(format!(
                "{file}:{at} 的动态 `\"reason\"` 站点 `{expr}` 出现 {} 次，登记 {} 次",
                lines.len(),
                entry.occurrences
            )),
            Some(_) => {}
        }
    }
    for entry in EXEMPT_DYNAMIC_REASON_SITES {
        if !dynamic.contains_key(&(entry.file.to_owned(), entry.expr.to_owned())) {
            failures.push(format!(
                "{} 的登记项 `{}` 已经不存在（陈旧豁免, 必须删掉）",
                entry.file, entry.expr
            ));
        }
        assert!(
            !entry.forwards.trim().is_empty() && !entry.retires_when.trim().is_empty(),
            "`{}` 的动态站点登记必须写清值从哪来**且**怎么退役",
            entry.expr
        );
    }
    for ((file, context), lines) in &unclassified {
        let at = lines.first().copied().unwrap_or_default();
        match EXEMPT_UNCLASSIFIED_REASON_SITES
            .iter()
            .find(|entry| entry.file == file.as_str() && entry.context == context)
        {
            None => failures.push(format!(
                "{file}:{at} 无法归类 `\"reason\"` 站点（{context}）",
            )),
            Some(entry) if entry.occurrences != lines.len() => failures.push(format!(
                "{file}:{at} 的未分类 `\"reason\"` 站点 `{context}` 出现 {} 次，登记 {} 次",
                lines.len(),
                entry.occurrences
            )),
            Some(_) => {}
        }
    }
    for entry in EXEMPT_UNCLASSIFIED_REASON_SITES {
        if !unclassified.contains_key(&(entry.file.to_owned(), entry.context.to_owned())) {
            failures.push(format!(
                "{} 的未分类登记项 `{}` 已经不存在（陈旧豁免, 必须删掉）",
                entry.file, entry.context
            ));
        }
        assert!(
            !entry.why.trim().is_empty(),
            "`{}` 的未分类站点登记必须写清原因",
            entry.context
        );
    }
    for entry in PROPAGATED_REASON_SITES {
        let key = (
            entry.file.to_owned(),
            entry.helper.to_owned(),
            entry.suffix.to_owned(),
        );
        match propagated.get(&key) {
            None => failures.push(format!(
                "{} 的传播登记 `{}`（后缀 `{}`）已经没有站点（陈旧, 必须删掉或恢复调用点）",
                entry.file, entry.helper, entry.suffix
            )),
            Some(lines) if entry.occurrences != lines.len() => failures.push(format!(
                "{} 的传播站点 `{}`（后缀 `{}`）出现 {} 次，登记 {} 次",
                entry.file,
                entry.helper,
                entry.suffix,
                lines.len(),
                entry.occurrences
            )),
            Some(_) => {}
        }
        // 表自身的一致性（⛔ 不靠手数）：排序、去重、非空、标识符形状、值不多于调用点。
        let mut sorted = entry.literals.to_vec();
        sorted.sort();
        sorted.dedup();
        assert_eq!(
            sorted, entry.literals,
            "传播表 `{}`（后缀 `{}`）的 `literals` 必须**排序且去重**",
            entry.helper, entry.suffix
        );
        assert!(
            entry
                .literals
                .iter()
                .all(|value| is_identifier_reason(value)),
            "传播表 `{}` 里有不是标识符形状的值, 会被字符集静默拒掉",
            entry.helper
        );
        assert!(
            entry.call_sites >= entry.literals.len() && !entry.literals.is_empty(),
            "传播表 `{}`：调用点数必须 ≥ 去重后的值数, 且值集合非空",
            entry.helper
        );
    }
    for (index, entry) in REASON_ARGUMENT_NAME_USES.iter().enumerate() {
        assert!(!entry.why.trim().is_empty(), "参数名登记必须带理由");
        if arguments[index] != entry.occurrences {
            failures.push(format!(
                "{} 的参数名 `\"reason\"`（marker `{}`）出现 {} 次，登记 {} 次",
                entry.file, entry.marker, arguments[index], entry.occurrences
            ));
        }
    }
    failures
}

// ⭐ **显式豁免**：允许被字符集过滤**拒掉**的 reason 形态（每条带理由）。
///
/// 与 `EXEMPT_SCHEMA_KEYS` / `KNOWN_UNREACHABLE` 同型：⛔ 不许为了让判据变绿而
/// **放宽** [`reasons_in`] 的字符集 —— 那是把守卫减弱。若将来真出现一种**合法**的
/// 被拒形态（例如某个理由故意带 `.`），就在这里逐条登记并写明理由。
///
/// ⚠ **不是空的**（本条曾误写「今天为空」，与紧随其后的定长数组自相矛盾、已更正）：
/// 实测**有 7 条 distinct / 9 次出现**的 reason 值落在 `[A-Za-z0-9_]` **之外**，
/// 故逐条登记并给理由（见下）。
/// ⭐ 教训：这种「今天为空／全部如何如何」的自述**会随代码演进而变成假话**，而它读起来像保证。
const EXEMPT_REJECTED_REASONS: [(&str, &str); 8] = [
    // ⚠ **实测是 7 条 distinct / 9 次出现**（`织体过密` 出现 2 次、`T-FIX-725 fixture`
    // 出现 2 次）—— 逐条带理由
    // （读数是判据自己 `eprintln!` 报出来的，⛔ 不是我猜的）。
    //
    // ⭐ **它们全都不是故障词表里的词**，而是**另一个面**的数据；字符集把它们排除在
    // 词表之外是**正确**的（若把它们塞进 `GOLDEN_REASONS`，那是把非词表字符串污染词表）。
    // ⚠ 且其中 6 条**已经**落在**摘要面**里（`reason_surface_in` 不按字符集过滤）⇒
    // 改它们会被摘要判据抓住；因此本清单**不是**唯一的保护。
    (
        "no-history",
        "`yeban_undo` 的**响应数据** `reason`（`domain/mod.rs`）：这是「为什么不能撤销」的\
         回答，⛔ 不是故障词表的词。它已在**摘要面**里。",
    ),
    (
        "no-redo",
        "`yeban_redo` 的**响应数据** `reason`（`domain/mod.rs`）：同上，⛔ 不是词表的词。\
         它已在**摘要面**里。",
    ),
    (
        "织体过密",
        "**测试夹具**里 `yeban_reject_proposal` 的 `reason` **入参**（`domain/mod.rs` 的测试区）：\
         这是调用方送进来的**数据**，不是本层产出的词。它已在**摘要面**里。",
    ),
    (
        "反悔",
        "同上的测试夹具数据（`domain/mod.rs` 的测试区）。它已在**摘要面**里。",
    ),
    (
        "内存状态与磁盘一致; 传 force: true 可强制落盘",
        "`yeban_save_project` 的一条**诊断人话**（`domain/mod.rs`）：它带 `;` 与空格 ⇒ \
         落在字符集之外。⛔ 不是词表的词，但它已在**摘要面**里。",
    ),
    (
        "T-FIX-725 fixture",
        "T-FIX-725 的**测试夹具值**（`domain/mod.rs` 测试区）：故意构造一个字符集外的\
         reason，用来证明过滤路径确实拒掉它；不是生产词表的词。",
    ),
    (
        "",
        "**测试夹具**里 `yeban_reject_proposal` 的空 `reason` **入参**（`domain/mod.rs` 的测试区）：T-FIX-1104 判据故意送空串验证响亮拒绝，不是生产词表的词。",
    ),
    (
        "  \t\n  ",
        "同上的纯空白 `reason` 测试入参（`domain/mod.rs` 的测试区）：故意构造字符集外的值验证拒绝，不是生产词表的词。",
    ),
];

/// ⭐ 字符集过滤**不允许**静默丢东西：被 [`reasons_in`] 拒掉的 reason 必须为 **0**。
///
/// ## 为什么必须有它
///
/// `reasons_in` 只接受"非空 ＋ 全在 `[A-Za-z0-9_]`"的值 —— 一个带 `-` / `.` / `/`
/// 的 reason 会被**直接丢掉**。今天之所以没变成事故，只因为
/// `the_reason_vocabulary_is_the_published_list` 是**双向**的（丢一条 ⇒ `removed`
/// 非空）；⚠ 但"今天恰好被另一条判据兜住"⛔ 不等于"这里不静默"：本判据把
/// **拒掉的数量**变成**显式读数**并断言为 0。
///
/// ⛔ 正解是把**静默**变**响亮**，⛔ 不是放宽字符集（那是减弱守卫）。
///
/// 注入（实测红）：在任意一条 reason 字面量里插一个 `.` ⇒ 这里报出那一条并变红。
#[test]
fn the_reason_character_filter_rejects_nothing() {
    let files = read_rust_sources(&[manifest_dir().join("src")]);
    assert!(!files.is_empty(), "必须真的读到源码");
    let consts = string_constants(&files);

    let mut rejected: Vec<(String, String, &'static str)> = Vec::new();
    let mut accepted_total = 0usize;
    for (_path, text) in &files {
        // ⚠ 生产区与测试区**都**要扫：过滤在两处是同一条代码路径。
        for region in [production_region(text), test_region(text)] {
            let scanned = reasons_in(_path, &region, &consts);
            accepted_total += scanned.accepted.len();
            rejected.extend(scanned.rejected);
        }
    }

    // ⚠ "抽不到东西"必须响亮失败（第 41 条）：一个失灵的扫描器会让下面"拒掉 0 条"
    // 永远成立。这里断言**接受侧**真的非空。
    assert!(
        accepted_total > 0,
        "接受侧抽出了 0 条 reason —— 扫描路径已失灵, ⛔ 不许静默通过"
    );

    let exempt: std::collections::BTreeSet<&str> = EXEMPT_REJECTED_REASONS
        .iter()
        .map(|(value, _)| *value)
        .collect();
    for (value, reason) in EXEMPT_REJECTED_REASONS {
        assert!(
            !reason.trim().is_empty(),
            "豁免项 `{value}` 必须带**非空**理由"
        );
    }
    // 豁免清单自己不得重复（重复会让"实测 distinct 条数"与清单长度对不上）。
    assert_eq!(
        exempt.len(),
        EXEMPT_REJECTED_REASONS.len(),
        "豁免清单不得有重复项"
    );
    let unexplained: Vec<&(String, String, &'static str)> = rejected
        .iter()
        .filter(|(value, _, _)| !exempt.contains(value.as_str()))
        .collect();
    assert!(
        unexplained.is_empty(),
        "被**字符集**静默拒掉的 reason（⛔ 不是放宽字符集, 而是修值或显式豁免）: {unexplained:?} \
         ⇒ 接受 {accepted_total} 条 / 拒掉 {} 条",
        rejected.len()
    );

    // 逐条读数：实测被拒的 **distinct** 值必须**恰好**等于豁免清单（多一条少一条都红）。
    let rejected_distinct: std::collections::BTreeSet<&str> = rejected
        .iter()
        .map(|(value, _, _)| value.as_str())
        .collect();
    assert_eq!(
        rejected_distinct.len(),
        EXEMPT_REJECTED_REASONS.len(),
        "被字符集拒掉的 **distinct** 值必须恰好等于豁免清单 \
         (接受 {accepted_total} 条 / 拒掉 {} 次出现 / {} 个 distinct)",
        rejected.len(),
        rejected_distinct.len()
    );
}

#[test]
fn the_reason_vocabulary_is_the_published_list() {
    let files = read_rust_sources(&[manifest_dir().join("src")]);
    assert!(!files.is_empty(), "必须真的读到源码");
    let consts = string_constants(&files);
    let mut found = BTreeSet::new();
    for (path, text) in &files {
        found.extend(reasons_in(path, &production_region(text), &consts).accepted);
    }
    // ⭐ T-FIX-960：显式盲区登记补进扫描集合（不是放宽口径，也不是静默忽略）。
    found.extend(
        SCANNER_BLIND_LITERAL_REASONS
            .iter()
            .map(|reason| (*reason).to_owned()),
    );
    let golden: BTreeSet<String> = GOLDEN_REASONS.iter().map(|r| (*r).to_owned()).collect();
    let added: Vec<&String> = found.difference(&golden).collect();
    let removed: Vec<&String> = golden.difference(&found).collect();
    assert!(
        added.is_empty() && removed.is_empty(),
        "生产区的 `reason` 词表与黄金表不一致。\n新增（要登记进 GOLDEN_REASONS）: {added:?}\n\
         消失（要删掉或改名）: {removed:?}"
    );
    assert_eq!(found.len(), GOLDEN_REASONS.len());
}

#[test]
fn every_reason_is_asserted_somewhere() {
    let src = read_rust_sources(&[manifest_dir().join("src")]);
    let tests = read_rust_sources(&[manifest_dir().join("tests")]);
    let consts = string_constants(&src);
    // 判据侧 = 单元判据区 + 集成判据文件（**宽松**：出现字面量即算"提到"）。
    let mut mentioned: BTreeSet<String> = BTreeSet::new();
    for (path, text) in &src {
        mentioned.extend(reasons_in(path, &test_region(text), &consts).accepted);
        for reason in GOLDEN_REASONS {
            if test_region(text).contains(&format!("\"{reason}\"")) {
                mentioned.insert(reason.to_owned());
            }
        }
    }
    for (_path, text) in &tests {
        for reason in GOLDEN_REASONS {
            if text.contains(&format!("\"{reason}\"")) {
                mentioned.insert(reason.to_owned());
            }
        }
    }
    let registered: BTreeSet<&str> = UNREACHABLE_ON_THIS_PLATFORM
        .iter()
        .map(|(r, _)| *r)
        .collect();
    let missing: Vec<&str> = GOLDEN_REASONS
        .iter()
        .copied()
        .filter(|reason| !mentioned.contains(*reason) && !registered.contains(reason))
        .collect();
    assert!(
        missing.is_empty(),
        "这些 `reason` 没有任何判据提到（要么补断言，要么登记进 \
         UNREACHABLE_ON_THIS_PLATFORM 并给机械理由）: {missing:?}"
    );
    // 登记表里的每一条都必须有非空理由，而且必须**真的**在黄金表里。
    for (reason, why) in UNREACHABLE_ON_THIS_PLATFORM {
        assert!(!why.is_empty(), "`{reason}` 的登记理由不得为空");
        assert!(GOLDEN_REASONS.contains(&reason), "`{reason}` 不在黄金表里");
    }
}

/// 每条 `reason` 在生产区**字面 `json!` 对象**里带的同级键（排序）。
/// ⚠ 口径：只收字面 `json!` 里的键；运行时 `map.insert(...)` 加进去的键不在内。
/// 空数组 = 该 reason 的 `data` 里**没有**同级键（或 Data 由别的构造方式给出）。
pub const GOLDEN_REASON_PAYLOADS: [(&str, &[&str]); 407] = [
    // ⭐ T-FIX-2005347：键取自 `domain/notes.rs:7775` 的字面站点（实测）。
    (
        "addTrackIdMustBeString",
        &["expected", "field", "hint", "opIndex", "reason"],
    ),
    (
        // ⭐ T-FIX-2005469：键取自 `domain/render.rs:2503` 的字面站点（实测）。
        "admRequiresBw64",
        &["expected", "field", "reason", "receivedFormat"],
    ),
    (
        "allNotesBuiltinSilence",
        &[
            "hint",
            "noteFilter",
            "notesInWindow",
            "notesScheduled",
            "notesSilenced",
            "notesUnmatched",
            "notesUsingBuiltinSilence",
            "reason",
        ],
    ),
    (
        "allNotesSilent",
        &[
            "hint",
            "noteFilter",
            "notesInWindow",
            "notesScheduled",
            "notesSilenced",
            "notesUnmatched",
            "notesUsingBuiltinSilence",
            "reason",
        ],
    ),
    ("araSessionLimitReached", &["current", "limit", "reason"]),
    ("araSessionNotFound", &["loadedSessionIds", "reason"]),
    (
        // ⭐ T-FIX-885：本尖端只余四处字面站点；`asset` / 编码器帧数不再由
        // `json!` 第一层给出（历史登记已随站点消失）。
        "assetDecodeFailed",
        &[
            "asset",
            "decodeError",
            "detail",
            "encoderDelayFrames",
            "encoderPaddingFrames",
            "reason",
            "sourceFrames",
            "specId",
        ],
    ),
    // ⭐ `#290`：形态 A 的宿主口没有接上。
    (
        // ⭐ T-FIX-960：两处生产字面站点在 `domain/render.rs` 的**早期小型
        // `#[cfg(test)] mod master_cap_tests` 之后**，被 production_region 的
        // "首个 cfg(test) 即截断"口径挡在扫描外；经显式盲区登记补进扫描集合。
        "engineSource",
        &["cause", "hint", "reason"],
    ),
    (
        "engineUnavailable",
        &["form", "hint", "hostAttached", "reason"],
    ),
    (
        "assetDeclaredDifferently",
        &["asset", "existing", "hint", "reason", "requested"],
    ),
    (
        "assetInUse",
        &["assetHash", "clipCount", "clipIds", "hint", "reason"],
    ),
    ("assetNotFound", &["assetHash", "hint", "reason"]),
    ("assetPatchIsEmpty", &["hint", "mutableFields", "reason"]),
    ("assetNotInPool", &["asset", "hint", "reason"]),
    (
        // ⭐ T-FIX-2005469：键取自 `domain/render.rs:6796` 的字面站点（实测；另两处只带 `reason`）。
        "audioClipTransform",
        &[
            "channels",
            "pitchShiftCents",
            "reason",
            "sampleRate",
            "stretchRatio",
        ],
    ),
    (
        // ⭐ T-FIX-2005469：键取自 `domain/render.rs:7515` 的字面站点（实测）。
        "audioClipTransformOnLoop",
        &[
            "clipId",
            "pitchShiftCents",
            "placementId",
            "reason",
            "stretchRatio",
        ],
    ),
    // ⭐ T-FIX-2014456：键取自 `domain/mod.rs:7522` 的字面站点（实测）。
    ("auditionNoDifference", &["proposalId", "reason"]),
    ("automationLaneNotFound", &["lane", "reason"]),
    (
        "automationPointNotFound",
        &["lane", "pointId", "reason", "tick"],
    ),
    (
        "automationTickAmbiguous",
        &["candidatePointIds", "lane", "reason", "tick"],
    ),
    ("bpmOutOfRange", &["max", "min", "reason", "received"]),
    // ⭐ `ADR-0019`：`cents` 只收整数音分（键按源码顺序）。
    ("centsMustBeInteger", &["field", "reason", "received"]),
    (
        "chordStartTickMismatch",
        &[
            "chordStartTick",
            "kind",
            "noteIndex",
            "opIndex",
            "reason",
            "startTick",
        ],
    ),
    // ⭐ MCP-TOOL-003：三条新字面站点的载荷形状（键按**源码顺序**）。
    (
        "tempoMapZeroTick",
        &["field", "reason", "tick", "expected", "received"],
    ),
    ("tempoPointNotFound", &["reason", "tick", "hint"]),
    ("timeSignaturePointNotFound", &["reason", "tick", "hint"]),
    ("clipAlreadyExists", &["clipId", "hint", "reason"]),
    (
        "clipFadeOutOfRange",
        &["durationTicks", "fadeInTicks", "fadeOutTicks", "reason"],
    ),
    ("createIsNotReadOnly", &["reason"]),
    ("clipIdRequired", &["hint", "reason", "requiredByKinds"]),
    ("createOnlyParameter", &["parameters", "reason"]),
    (
        // ⭐ `ADR-0018`：`create: true` 时 `placement.kind` 只能是 `add`。
        "createPlacementKindMustBeAdd",
        &[
            "field",
            "hint",
            "placementKind",
            "reason",
            "supportedPlacementKinds",
        ],
    ),
    (
        "createRequiresAddOps",
        &["reason", "received", "supportedKindsWhenCreating"],
    ),
    (
        // ⭐ 手动相位对齐第一层：`setTrackDelay` 的两个单位二选一。
        "delayUnitAmbiguous",
        &["field", "reason", "unitFields"],
    ),
    ("delayUnitRequired", &["field", "reason", "unitFields"]),
    (
        "deviceIdAlreadyInTrack",
        &["deviceId", "existingSlotIndex", "hint", "reason", "trackId"],
    ),
    ("deviceNameRequired", &["field", "reason"]),
    ("deviceNotFound", &["deviceId", "hint", "reason", "trackId"]),
    (
        "deviceSlotOutOfRange",
        &["field", "hint", "len", "reason", "value"],
    ),
    ("deviceTrackNotFound", &["hint", "reason", "trackId"]),
    ("placementTrackNotFound", &["hint", "reason", "trackId"]),
    (
        "clipPlacementNotFound",
        &["hint", "placementId", "reason", "trackId"],
    ),
    (
        // ⭐ 自动相位对齐第二层：单一站点的全键。
        "compensationOutOfRange",
        &[
            "compensationSamples",
            "delaySamplesAfter",
            "delaySamplesBefore",
            "limitSamples",
            "reason",
            "trackId",
        ],
    ),
    (
        // ⭐ T-FIX-2005469：键取自 `domain/render.rs:2915` 的字面站点（实测）。
        "contributionsRequiresPcmContainer",
        &["field", "hint", "reason", "received", "supportedFormats"],
    ),
    ("domainMustBeObjectOrNull", &["field", "reason"]),
    (
        "duplicateClipPlacementPairRequired",
        &["reason", "startTick", "trackId"],
    ),
    ("duplicateLaneTarget", &["lane", "reason"]),
    ("duplicateNoteId", &["noteId", "reason"]),
    (
        "duplicateNoteInBatch",
        &[
            "durationTicks",
            "kind",
            "noteIndex",
            "opIndex",
            "pitch",
            "reason",
            "startTick",
        ],
    ),
    ("duplicateSceneTarget", &["hint", "reason", "sceneId"]),
    (
        "durationNotDerivable",
        &["clipId", "field", "isMidi", "reason"],
    ),
    ("edgeIdRequired", &["field", "reason"]),
    ("framesExceedCap", &["frames", "maxFrames", "reason"]),
    // ⭐ Songmap HTML 报告（本支）：`format: "html"` 与 `include_png_path: true`
    // 同给 ⇒ 只带 `reason` 一键。
    ("includePngPathRequiresJson", &["reason"]),
    // ⭐ P2-3：鼓机键位不全的写入拒绝（点名缺的键与已写的键）。
    (
        "incompleteDrumNoteMap",
        &[
            "deviceName",
            "hint",
            "missingNoteNames",
            "presentNoteNames",
            "reason",
        ],
    ),
    ("indexTooLarge", &["field", "reason", "value"]),
    // ⭐ T-FIX-2005347：键取自 `domain/notes.rs:7791` 的字面站点（实测）。
    (
        "invalidAddTrackId",
        &["expected", "field", "hint", "opIndex", "reason", "received"],
    ),
    ("invalidDeviceDefinition", &["deviceId", "reason"]),
    // ⭐ Songmap Phase 2（本支）：两处出口的键并集（形状非法只带 `received`，
    // 取值非法多带 `section`）。
    ("invalidExpectedLevels", &["received", "reason", "section"]),
    // ⭐ `#290`：非法 `sceneId`。
    ("invalidSceneId", &["hint", "reason", "sceneId"]),
    // ⭐ T-FIX-2014456：键取自 `domain/mod.rs:7488` 与 `:7498` 两处字面站点的并集（实测）。
    ("invalidSeconds", &["field", "reason", "received"]),
    ("invalidSnapshot", &["detail", "reason", "snapshot"]),
    ("laneMustBeString", &["allowed", "field", "reason"]),
    (
        "lanePropertiesNotApplicableToPointRemoval",
        &["reason", "supportedPointFields", "unsupportedFields"],
    ),
    ("latencyOutOfRange", &["field", "max", "reason", "value"]),
    (
        "licenseNotAllowed",
        &["allowedLicenses", "hint", "license", "reason"],
    ),
    ("licenseRequired", &["field", "hint", "reason"]),
    ("licenseWhitelistUnavailable", &["detail", "hint", "reason"]),
    // ⭐ B7（本支）：目录模式路径失败的载荷（键集 = 各字面 `json!` 对象的同级键）。
    ("listDirectoryEmpty", &["reason"]),
    ("listDirectoryNotDirectory", &["directory", "reason"]),
    ("listDirectoryNotFound", &["directory", "ioError", "reason"]),
    (
        "listDirectoryReadFailed",
        &["directory", "ioError", "reason"],
    ),
    (
        // ⭐ T-FIX-2012551：键取自 2af8c46ae 的 3 处字面站点（实测；`domain/render.rs` 1 处
        // 6 键 ＋ `song_overview_provider.rs` 2 处 2 键，合并 7 键）。
        "loopExpansionTooLarge",
        &[
            "cause",
            "clipId",
            "limit",
            "noteId",
            "placementId",
            "reason",
            "requested",
        ],
    ),
    (
        // ⭐ T-FIX-2005469：键取自 `domain/render.rs:5340` 的字面站点（实测）。
        "lossyEncodeFailed",
        &[
            "detail",
            "field",
            "reason",
            "received",
            "sampleRate",
            "supportedFormats",
        ],
    ),
    (
        // ⭐ T-FIX-2005469：键取自 `domain/render.rs:2615` 的字面站点（实测）。
        "lossyUnsupportedSampleRate",
        &[
            "field",
            "hint",
            "reason",
            "received",
            "supportedFormats",
            "supportedSampleRates",
        ],
    ),
    (
        // ⭐ 自动相位对齐第二层。
        "lowCorrelation",
        &["correlation", "lagSamples", "reason", "threshold"],
    ),
    ("lyricLineMustBeObject", &["field", "reason"]),
    ("lyricsFormAmbiguous", &["reason"]),
    ("lyricsFormRequired", &["reason"]),
    ("lyricsLinesMustBeArray", &["field", "reason"]),
    ("lyricsParseFailed", &["reason"]),
    (
        "masterBusNodeCannotBeRemoved",
        &["hint", "masterBusTrackId", "nodeId", "reason"],
    ),
    (
        "masterBusTrackCannotBeRemoved",
        &["hint", "masterBusTrackId", "reason", "trackId"],
    ),
    (
        "masterBusTrackCannotBeMoved",
        &["hint", "masterBusTrackId", "reason", "trackId"],
    ),
    ("emptyNoteBatch", &["kind", "opIndex", "reason"]),
    // ⭐ 空轨分轨豁免（本支）：同形三键。
    ("emptyTrack", &["name", "reason", "trackId"]),
    // ⭐ `ADR-0030`：`yeban_export_stems` 的 `skippedTracks[]` 两条豁免登记（同形三键）。
    ("masterBusTrack", &["name", "reason", "trackId"]),
    ("notASourceNode", &["name", "reason", "trackId"]),
    (
        // ⭐ T-FIX-1932（本支，返工）：键取自 `domain/stems.rs` 的 `auxReturnBus` 字面站点（实测）。
        "auxReturnBus",
        &["hint", "name", "reason", "trackId"],
    ),
    (
        // ⭐ 冻结 S4（本支补登）：键取自 `domain/mod.rs:6955` 的字面站点（实测）。
        "notFrozen",
        &["hint", "reason", "trackId"],
    ),
    (
        // ⭐ 自动相位对齐第二层：两处站点的并集
        // （非有限分支只有 `maxLagMs` / `reason` 两键）。
        "maxLagOutOfRange",
        &[
            "limitSamples",
            "maxLagMs",
            "maxLagSamples",
            "reason",
            "sampleRateHz",
        ],
    ),
    (
        "midiInputAmbiguousPort",
        &["candidates", "field", "reason", "requested"],
    ),
    ("midiInputConnectFailed", &["port", "reason"]),
    ("midiInputEmptyPortName", &["field", "hint", "reason"]),
    // T-FIX-1980：加 `errorKind: buildFeatureRequired` 把"构建缺 feature"与
    // 硬件冲突在字段面区分开（⛔ 仍是契约 CONFLICT 码，不发明新码）。
    (
        "midiInputFeatureDisabled",
        &["errorKind", "feature", "hint", "port", "reason"],
    ),
    ("midiInputHostUnavailable", &["port", "reason"]),
    ("midiInputNoPorts", &["ports", "reason"]),
    (
        "midiInputNoSuchPortIndex",
        &["field", "ports", "reason", "requested"],
    ),
    ("midiInputPortRequired", &["field", "ports", "reason"]),
    ("midiInputPortTypeMismatch", &["field", "reason"]),
    (
        "midiInputSecondsOutOfRange",
        &["default", "field", "maxInclusive", "minExclusive", "reason"],
    ),
    ("midiInputSecondsTypeMismatch", &["field", "reason"]),
    (
        "midiInputUnknownPort",
        &["field", "ports", "reason", "requested"],
    ),
    // ⭐ [G18]：三条单边拒绝的字面 `json!` 同级键（排序表）。
    (
        "missingField",
        &[
            "allowed", "expected", "field", "hint", "max", "min", "reason",
        ],
    ),
    ("missingMode", &["example", "modes", "note", "reason"]),
    // ⭐ T-FIX-2014456：键取自 `domain/mod.rs:7458` 的字面站点（实测）。
    ("missingProposalId", &["field", "hint", "reason"]),
    ("missingSpaceOrMode", &["modes", "noteNames", "reason"]),
    (
        "missingTick",
        &[
            "expected", "field", "max", "min", "nextStep", "reason", "received",
        ],
    ),
    ("missingTonic", &["example", "mode", "noteNames", "reason"]),
    (
        "moveRequiresPlacementId",
        &["field", "hint", "placementKind", "reason"],
    ),
    (
        "moveRequiresStartTick",
        &["field", "placementKind", "reason"],
    ),
    (
        "negativeTick",
        &[
            "expected", "field", "max", "min", "nextStep", "reason", "received",
        ],
    ),
    (
        "nonFiniteTick",
        &[
            "expected", "field", "max", "min", "nextStep", "reason", "received",
        ],
    ),
    (
        "nonFiniteValue",
        &["field", "narrowedToF32", "reason", "value"],
    ),
    (
        "nonIntegerTick",
        &[
            "expected", "field", "max", "min", "nextStep", "reason", "received",
        ],
    ),
    (
        "nonNumericTick",
        &[
            "expected", "field", "max", "min", "nextStep", "reason", "received",
        ],
    ),
    (
        "paramIndexOutOfRange",
        &[
            "availableParamNames",
            "field",
            "hint",
            "paramCount",
            "paramIndex",
            "reason",
            "slotIndex",
            "trackId",
            "validRange",
        ],
    ),
    // ⭐ DeviceParam 按名寻址 (P0-2 残留): 解析失败的载荷面。四个 reason 都由
    // 唯一解析入口 (`resolve_device_param_address`) 或其参数读取处发出。
    (
        "paramNameAmbiguous",
        &[
            "availableParamNames",
            "deviceId",
            "field",
            "hint",
            "matchingIndices",
            "paramName",
            "reason",
            "slotIndex",
            "trackId",
        ],
    ),
    (
        "paramNameIndexMismatch",
        &[
            "availableParamNames",
            "deviceId",
            "field",
            "hint",
            "paramIndex",
            "paramName",
            "paramNameAtIndex",
            "paramNameIndices",
            "reason",
            "slotIndex",
            "trackId",
        ],
    ),
    ("paramNameMustBeString", &["field", "reason", "received"]),
    (
        "paramNameNotFound",
        &[
            "availableParamNames",
            "deviceId",
            "field",
            "hint",
            "paramName",
            "reason",
            "slotIndex",
            "trackId",
        ],
    ),
    (
        "pcmBudgetExceeded",
        &["budget", "budgetDetail", "budgetGate", "reason"],
    ),
    // ⭐ `ADR-0019`：删除不存在的弯音点（键按源码顺序）。
    ("pitchBendPointNotFound", &["reason", "tick", "hint"]),
    (
        "placementAlreadyAtStartTick",
        &[
            "hint",
            "placementId",
            "placementKind",
            "reason",
            "startTick",
            "trackId",
        ],
    ),
    (
        "alreadyAtTargetIndex",
        &["newIndex", "oldIndex", "reason", "trackId"],
    ),
    (
        // ⭐ 冻结 S4（本支补登）：键取自 `domain/mod.rs:6920` 的字面站点（实测）。
        "alreadyFrozen",
        &["hint", "reason", "trackId"],
    ),
    (
        "placementAlreadyExists",
        &["hint", "placementId", "reason", "trackId"],
    ),
    (
        "placementClipMismatch",
        &[
            "clipId",
            "placementClipId",
            "placementId",
            "placementKind",
            "reason",
            "trackId",
        ],
    ),
    (
        "placementClipNotFound",
        &["clipId", "placementId", "reason"],
    ),
    // ⭐ `#340`：旧扫描器看不见 `"reason": reason`，这两条因此从未进过载荷表。
    // 键集合取自它们共同的 `json!` 对象（`reject_placement_fields` / 循环区间拒答）。
    // T-FIX-439：同一个 `reason` 在 `reject_fade_on_non_audio_clip` 上也出现，
    // 那一处多带 `clipContent` / `clipId`（"哪个片段/什么内容"必须能定位）⇒ 载荷面取并集。
    (
        "placementFieldNotApplicable",
        &[
            "clipContent",
            "clipId",
            "field",
            "hint",
            "placementKind",
            "reason",
            "supportedPlacementFields",
        ],
    ),
    (
        "placementIdConflict",
        &[
            "existing",
            "hint",
            "placementId",
            "reason",
            "requested",
            "trackId",
        ],
    ),
    (
        "placementNotFound",
        &[
            "hint",
            "placementCount",
            "placementId",
            "placementKind",
            "reason",
            "trackId",
        ],
    ),
    ("placementWithoutTrack", &["field", "reason"]),
    ("pluginPathNotAllowed", &["pluginPath", "reason"]),
    (
        "pointAddressIsAmbiguous",
        &["addressFields", "field", "reason"],
    ),
    (
        "pointAddressRequired",
        &["addressFields", "field", "reason"],
    ),
    ("projectAlreadyExists", &["path", "reason"]),
    (
        "proposalNotFound",
        &[
            "knownCount",
            "knownProposals",
            "listTool",
            "proposalId",
            "reason",
        ],
    ),
    // ⭐ T-FIX-2014456：键取自 `domain/mod.rs:7477` 的字面站点（实测）。
    ("proposalNotOpen", &["proposalId", "reason", "status"]),
    (
        "providerUnavailable",
        &["form", "hint", "providerAttached", "reason"],
    ),
    ("quantizeGridMustBeNonZero", &["field", "reason"]),
    ("removeClipIsNotPlacement", &["hint", "reason"]),
    ("removeClipTakesNoOtherOps", &["hint", "opKinds", "reason"]),
    (
        "removeRequiresPlacementId",
        &["field", "hint", "placementKind", "reason"],
    ),
    (
        "removeTakesNoProperties",
        &["field", "properties", "reason"],
    ),
    ("removeTrackIsNotPlacement", &["hint", "reason", "trackId"]),
    (
        "removeTrackTakesNoOtherOps",
        &["hint", "opKinds", "reason", "trackId"],
    ),
    ("renderFailed", &["cause", "reason"]),
    // ⭐ T-FIX-2005347：键取自 `domain/mod.rs:9547`（`renderNotFound`）与
    // `domain/render_task.rs:376` / `:388`（`renderTaskWorkerPanicked` /
    // `renderTaskSpawnFailed`）的字面站点（实测）。
    (
        "renderNotFound",
        &["correctiveHint", "knownRenderIds", "reason", "renderId"],
    ),
    (
        "renderTaskSpawnFailed",
        &["code", "correctiveHint", "data", "message"],
    ),
    (
        "renderTaskWorkerPanicked",
        &["code", "correctiveHint", "data", "message"],
    ),
    ("routingEdgeAlreadyExists", &["edgeId", "hint", "reason"]),
    (
        "routingEdgeDuplicate",
        &[
            "destinationNode",
            "edgeId",
            "edgeKind",
            "existingEdgeId",
            "hint",
            "reason",
            "sourceNode",
        ],
    ),
    ("routingEdgeNotFound", &["edgeId", "hint", "reason"]),
    ("routingNodeAlreadyExists", &["hint", "nodeId", "reason"]),
    ("routingNodeNotFound", &["hint", "nodeId", "reason"]),
    ("sceneAlreadyExists", &["hint", "reason", "sceneId"]),
    // ⭐ `#290`：缺 `sceneId` / 队列满。
    ("sceneIdRequired", &["hint", "reason"]),
    (
        "sceneLaunchQueueFull",
        &["capacity", "hostAttached", "pending", "reason"],
    ),
    (
        "sceneNameRequiredWhenCreating",
        &["field", "hint", "reason"],
    ),
    (
        "sceneNotFound",
        &["hint", "reason", "sceneCount", "sceneId"],
    ),
    (
        "sceneTempoMustBeNumberOrNull",
        &["field", "reason", "received"],
    ),
    // ⭐ `#290`：场景 tempo 覆盖越界 / 非有限。
    ("sceneTempoOutOfRange", &["reason", "sceneId", "tempoBpm"]),
    ("sectionAlreadyExists", &["hint", "reason", "sectionId"]),
    (
        "sectionNameRequiredWhenCreating",
        &["field", "hint", "reason"],
    ),
    (
        "sectionTickMustBeUnsignedInteger",
        &["field", "reason", "received"],
    ),
    ("sectionNotFound", &["hint", "reason", "sectionId"]),
    (
        "sfzInstrumentNotFound",
        &["instrumentId", "loadedInstruments", "reason"],
    ),
    ("sfzNotUtf8", &["path", "reason", "validUpTo"]),
    ("sfzParseFailed", &["parser", "reason"]),
    ("sfzPathIsDirectory", &["path", "reason"]),
    ("sfzReadFailed", &["ioError", "path", "reason"]),
    // ⭐ `#221`：音轨绑定的采样器定义文件读不到/解析不了（渲染期唯一的新 reason）。
    // ⭐ 内嵌腿：绑定哈希非法时载荷多一个 `embeddedHash` 键（见 `render.rs`）。
    (
        // ⭐ 自动相位对齐第二层。
        "sameReferenceAndTarget",
        &["reason", "trackId"],
    ),
    // ⭐ T-FIX-2005347：键取自 `domain/preset.rs:552` 的字面站点（实测）。
    (
        "sampleLibraryMissing",
        &[
            "affectedPresetCount",
            "affectedPresetIds",
            "download",
            "downloadEntry",
            "downloadSize",
            "downloadSizeBytes",
            "libraryRoot",
            "message",
            "missing",
            "reason",
            "size",
            "sizeBytes",
        ],
    ),
    (
        // ⭐ 八度覆盖线（2026-11-19）：覆盖值非法（非八度步）。
        "samplerOctaveOverrideMustBeOctaveStep",
        &["field", "reason", "received"],
    ),
    (
        // ⭐ T-FIX-885：本尖端只余一条字面站点（`path` / `reason`）；调用点
        // 另行补的 `cause` / `hint` / `resolvedPath` / `tried` 不在 `json!`
        // 第一层，已随站点迁出本表。
        "samplerUnreadable",
        &[
            "cause",
            "embeddedHash",
            "hint",
            "installDir",
            "manifest",
            "missingCount",
            "missingExamples",
            "missingSfz",
            "nextSteps",
            "package",
            "path",
            "reason",
            "resolvedPath",
            "sampleLibraryEnv",
            "sampleLibraryRoot",
            "tried",
        ],
    ),
    (
        "slotOutOfRange",
        &[
            "field",
            "hint",
            "paramIndex",
            "reason",
            "slotCount",
            "slotIndex",
            "trackId",
            "validRange",
        ],
    ),
    (
        "snapshotMismatch",
        &["detail", "field", "reason", "snapshot_a", "snapshot_b"],
    ),
    ("sourceAmbiguous", &["reason"]),
    ("sourceMissing", &["reason"]),
    (
        "staticLaneNotApplicable",
        &["allowed", "field", "reason", "received"],
    ),
    (
        "tempoUnusable",
        &["bpm", "field", "frames", "reason", "sampleRate"],
    ),
    (
        "tickOverflow",
        &[
            "expected", "field", "max", "min", "nextStep", "reason", "received",
        ],
    ),
    ("trackNotFound", &["hint", "reason", "trackId"]),
    (
        "unknownDeviceField",
        &[
            "hint",
            "reason",
            "supportedDeviceFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownConnectRoutingField",
        &[
            "hint",
            "reason",
            "supportedConnectRoutingFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownAddRoutingNodeField",
        &[
            "hint",
            "reason",
            "supportedAddRoutingNodeFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownAddChordField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownAddNotesField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownAddTrackField",
        &[
            "hint",
            "reason",
            "supportedAddTrackFields",
            "unsupportedFields",
        ],
    ),
    ("unknownDeviceKind", &["reason", "supportedDeviceKinds"]),
    (
        "unknownDeviceParamField",
        &[
            "hint",
            "reason",
            "supportedDeviceParamFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownDisconnectRoutingField",
        &[
            "hint",
            "reason",
            "supportedDisconnectRoutingFields",
            "unsupportedFields",
        ],
    ),
    (
        // ⭐ #175：拼错的设备参数名（编辑距离 ≤ 2）在写入侧被拒时的载荷。
        "unknownEffectParam",
        &[
            "deviceName",
            "hint",
            "reason",
            "suggestions",
            "unrecognisedParams",
        ],
    ),
    (
        "unknownFlagField",
        &["hint", "reason", "supportedFlagFields", "unsupportedFields"],
    ),
    // ⭐ Songmap HTML 报告（本支）：`format` 取非法值 ⇒ 带 `accepted` 一键。
    ("unknownFormat", &["accepted", "reason"]),
    (
        "unknownInsertDeviceField",
        &[
            "hint",
            "reason",
            "supportedDeviceFields",
            "supportedInsertDeviceFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownLaneField",
        &["hint", "reason", "supportedLaneFields", "unsupportedFields"],
    ),
    (
        "unknownLaneTarget",
        &["allowed", "field", "note", "reason", "received"],
    ),
    (
        "unknownLaunchQuantization",
        &["allowed", "field", "reason", "received"],
    ),
    (
        "unknownMoveDeviceField",
        &[
            "hint",
            "reason",
            "supportedMoveDeviceFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownPlacementField",
        &[
            "field",
            "hint",
            "placementKind",
            "reason",
            "supportedPlacementFields",
        ],
    ),
    (
        "unknownPlacementKind",
        &[
            "field",
            "hint",
            "reason",
            "supportedPlacementKinds",
            "value",
        ],
    ),
    (
        "unknownPointField",
        &["reason", "supportedPointFields", "unsupportedFields"],
    ),
    (
        "unknownPointRemovalField",
        &[
            "hint",
            "reason",
            "supportedPointRemovalFields",
            "unsupportedFields",
        ],
    ),
    // ⭐ Songmap Phase 2（本支）：`profile` 档名不在三档内。
    ("unknownProfile", &["accepted", "reason"]),
    (
        "unknownRemoveAssetField",
        &[
            "hint",
            "reason",
            "supportedRemoveAssetFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveClipField",
        &[
            "hint",
            "reason",
            "supportedRemoveClipFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveDeviceField",
        &[
            "hint",
            "reason",
            "supportedRemoveDeviceFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveRoutingNodeField",
        &[
            "hint",
            "reason",
            "supportedRemoveRoutingNodeFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveSceneField",
        &[
            "hint",
            "reason",
            "supportedRemoveSceneFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveSectionField",
        &[
            "hint",
            "reason",
            "supportedRemoveSectionFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownRemoveTrackField",
        &[
            "hint",
            "reason",
            "supportedRemoveTrackFields",
            "unsupportedFields",
        ],
    ),
    ("unknownResolution", &["accepted", "reason"]),
    (
        "unknownRoutingGainField",
        &[
            "hint",
            "reason",
            "supportedRoutingGainFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownSetAssetField",
        &[
            "hint",
            "reason",
            "supportedSetAssetFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownSetSceneField",
        &[
            "hint",
            "reason",
            "supportedSetSceneFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownSetSceneOpField",
        &[
            "hint",
            "reason",
            "supportedSetSceneOpFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownStaticLane",
        &["allowed", "field", "note", "reason", "received"],
    ),
    (
        "unknownRoutingKind",
        &["allowed", "field", "reason", "received"],
    ),
    (
        "unknownTrackKind",
        &["allowed", "field", "reason", "received"],
    ),
    (
        "unknownTransportConfigField",
        &[
            "reason",
            "supportedTransportConfigFields",
            "unsupportedFields",
        ],
    ),
    (
        "unknownWriteMode",
        &["allowed", "field", "reason", "received"],
    ),
    ("trackAlreadyExists", &["hint", "reason", "trackId"]),
    ("valueMustBeBoolean", &["field", "reason", "received"]),
    ("valueMustBeNumberOrNull", &["field", "reason", "received"]),
    ("valueMustBeNumber", &["field", "reason"]),
    (
        "valueMustBeNonEmptyString",
        &["field", "reason", "received"],
    ),
    ("valueMustBeString", &["field", "reason", "received"]),
    (
        "valueMustBeUnsignedInteger",
        &["field", "reason", "expected", "received"],
    ),
    (
        "valueMustBeUnsignedIntegerOrNull",
        &["field", "reason", "received"],
    ),
    ("writeModeMustBeString", &["allowed", "field", "reason"]),
    ("valueOutOfRange", &["field", "max", "reason", "received"]),
    // ⭐ **调用点传播片**（2026-10-28）：43 条由调用点传播出来的 reason, 载荷键**实测**
    // （`reject_unknown_keys` 的那 27 条带 `supportedFields` / `unsupportedFields`；
    // `read_non_empty_string` 的空串分支只有 `field`, 非字符串分支多一条 `received`）。
    (
        "unknownChordStaggerClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownDuplicateClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownHumanizeClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownInvertClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownKeySignatureField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownQuantizeClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownRetrogradeClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetAuthorField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipGainField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipNameField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipPlacementDurationField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipPlacementFadeField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipPlacementLoopField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipPlacementMutedField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetClipPlacementOffsetField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetDeviceBypassedField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetDeviceNameField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetKeySignatureField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetLyricsField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetNoteExpressionField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetNotePitchShapeField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetNoteTimingField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetPitchBendPointField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetSectionField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetSectionOpField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTempoField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTempoPointField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTimeSignatureField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTimeSignaturePointField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTitleField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTrackColorField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTrackDelayField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTrackNameField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSamplerBindingField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTrackSamplerField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownSetTrackTuneField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownTransposeClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unknownVelocityShapeClipField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    ("assetLicenseMustBeNonEmptyString", &["field", "reason"]),
    (
        "assetOriginalPathMustBeNonEmptyString",
        &["field", "reason"],
    ),
    (
        "duplicateClipNameMustBeNonEmptyString",
        &["field", "reason"],
    ),
    ("sceneColorMustBeNonEmptyString", &["field", "reason"]),
    ("sceneNameMustBeNonEmptyString", &["field", "reason"]),
    ("sectionColorMustBeNonEmptyString", &["field", "reason"]),
    ("sectionNameMustBeNonEmptyString", &["field", "reason"]),
    ("trackColorMustBeNonEmptyString", &["field", "reason"]),
    ("trackSamplerMustBeNonEmptyString", &["field", "reason"]),
    (
        "assetLicenseMustBeNonEmptyStringMustBeString",
        &["field", "reason", "received"],
    ),
    (
        "assetOriginalPathMustBeNonEmptyStringMustBeString",
        &["field", "reason", "received"],
    ),
    (
        "duplicateClipNameMustBeNonEmptyStringMustBeString",
        &["field", "reason", "received"],
    ),
    (
        "sceneColorMustBeNonEmptyStringMustBeString",
        &["field", "reason", "received"],
    ),
    (
        "sceneNameMustBeNonEmptyStringMustBeString",
        &["field", "reason", "received"],
    ),
    (
        "sectionColorMustBeNonEmptyStringMustBeString",
        &["field", "reason", "received"],
    ),
    (
        "sectionNameMustBeNonEmptyStringMustBeString",
        &["field", "reason", "received"],
    ),
    (
        "trackColorMustBeNonEmptyStringMustBeString",
        &["field", "reason", "received"],
    ),
    (
        "trackSamplerMustBeNonEmptyStringMustBeString",
        &["field", "reason", "received"],
    ),
    // ⭐ SVS：与 `GOLDEN_REASONS` 的 SVS 批同批（同级键 = 各字面 `json!` 对象的并集）。
    ("jobNotCompleted", &["job_id", "reason", "status"]),
    ("receiptNotReady", &["detail", "job_id", "reason"]),
    ("serviceBadJson", &["reason"]),
    ("serviceBadResponse", &["reason"]),
    ("serviceHttp", &["httpStatus", "reason"]),
    ("serviceResponseTooLarge", &["reason"]),
    ("serviceUnreachable", &["reason"]),
    ("serviceUrlBadPort", &["field", "reason"]),
    ("serviceUrlControlChars", &["field", "reason"]),
    ("serviceUrlNoHost", &["field", "reason"]),
    ("serviceUrlNotHttp", &["field", "reason"]),
    ("serviceUrlNotLoopback", &["field", "reason"]),
    ("svsAudioNotFound", &["job_id", "part", "reason", "take"]),
    ("svsJobFailed", &["error", "job_id", "reason"]),
    ("svsJobNotFound", &["job_id", "reason"]),
    (
        "svsPartNotInReceipt",
        &["availableParts", "job_id", "part", "reason"],
    ),
    ("svsRequestEncodeFailed", &["reason"]),
    ("svsTakeNotInReceipt", &["job_id", "part", "reason", "take"]),
    // ⭐ OTCP（ADR-0070）：键集与 `domain/otcp.rs` 的 `fault_for` 逐臂一致
    // （已排序，含 "reason"；`otcpMeasureFailed` 的 `measurement` 是整块
    // `error.data`，不是展开后的量测字段）。
    ("otcpBusy", &["job_id", "reason"]),
    ("otcpContentGone", &["content_id", "job_id", "reason"]),
    ("otcpDialogCommits", &["dialogs", "job_id", "reason"]),
    ("otcpDoubleCorrection", &["device_id", "reason", "track_id"]),
    ("otcpJobNotFound", &["job_id", "reason"]),
    ("otcpMeasureFailed", &["job_id", "measurement", "reason"]),
    ("otcpModalBlocked", &["dialogs", "job_id", "reason"]),
    ("otcpNoEditor", &["job_id", "reason"]),
    ("otcpNotConfigured", &["reason"]),
    ("otcpNotReady", &["job_id", "reason"]),
    ("otcpNotesUnavailable", &["content_id", "job_id", "reason"]),
    (
        "otcpRenderFailed",
        &["block", "job_id", "note_gap", "reason", "self_test"],
    ),
    ("otcpRevisionConflict", &["job_id", "reason"]),
    ("otcpServerGone", &["job_id", "reason"]),
    (
        "otcpSourceLicenseMissing",
        &["asset", "clip_id", "reason", "track_id"],
    ),
    (
        "otcpSourceNotWav",
        &["clip_id", "detail", "reason", "track_id"],
    ),
    (
        "otcpStereoUnsupported",
        &["channels", "clip_id", "reason", "track_id"],
    ),
    ("otcpTimeGridUnsupported", &["job_id", "reason"]),
    (
        "otcpUnsupportedBuild",
        &["build_commit", "job_id", "missing_capabilities", "reason"],
    ),
    ("noActiveProject", &["pending", "reason"]),
    (
        "noteAlreadyDeleted",
        &[
            "alreadyDeleted",
            "clipId",
            "nextStep",
            "noteId",
            "reason",
            "stateChanged",
            "trackId",
        ],
    ),
    // ⭐ T-FIX-249：OTCP 交付子对象（`domain/otcp.rs`）与保存侧缺样本分类
    // （`domain/mod.rs` 的 `sampler_binding_warnings`，三处字面站点同键集）。
    ("alreadyDelivered", &["ready", "reason"]),
    ("dryRun", &["ready", "reason"]),
    (
        "path_unresolved",
        &["binding", "detail", "kind", "reason", "sample", "trackId"],
    ),
    (
        // ⭐ T-FIX-885：去重计数 / 示例 / 阻断位 / 外取提示进入同形载荷。
        "sample_missing",
        &[
            "binding", "blocking", "count", "detail", "examples", "hint", "kind", "reason",
            "sample", "trackId",
        ],
    ),
    (
        "sfz_missing",
        &["binding", "detail", "kind", "reason", "sample", "trackId"],
    ),
    // ⭐ T-FIX-375（本支）：`domain/import_audio.rs` 的导入即拒闸门（声道数 > 2
    // 在任何 op 之前拒绝；`yeban_import_audio` 的 `plan`，见
    // `more_than_two_channels_are_refused_at_import_time`）。
    (
        "unsupportedChannelLayout",
        &["channels", "reason", "supported"],
    ),
    // ⭐ T-FIX-885（活尖端 6a3375f2）：新增的 20 条 reason 的实测载荷。
    ("bareNoteNeedsAddWrapper", &["hint", "reason"]),
    ("createAndSample", &["reason", "sample"]),
    ("cursorProjectMismatch", &["hint", "op", "reason"]),
    ("effectParamsWithDirectory", &["hint", "reason"]),
    ("invalidPlacementTrackId", &["field", "reason", "value"]),
    ("missingAudioAsset", &["missingAssets", "reason"]),
    (
        "opsValidationFailed",
        &[
            "errorCount",
            "errors",
            "field",
            "path",
            "reason",
            "retryable",
            "stateChanged",
        ],
    ),
    (
        "parameterMustBeString",
        &["parameter", "reason", "received"],
    ),
    ("pathOrSampleRequired", &["availableSamples", "reason"]),
    (
        "placementAlreadyAtSourceStart",
        &[
            "placementId",
            "placementKind",
            "reason",
            "sourceStartSamples",
            "trackId",
        ],
    ),
    (
        "placementTrackIdMismatch",
        &[
            "envelopeTrackId",
            "field",
            "hint",
            "placementTrackId",
            "reason",
        ],
    ),
    (
        "readOnlyProject",
        &["hint", "path", "reason", "saveAsParameter"],
    ),
    ("sampleIsNotReadOnly", &["reason", "sample"]),
    ("saveAsTargetExists", &["path", "reason"]),
    (
        "sourceStartNotAudio",
        &["clipId", "field", "hint", "placementKind", "reason"],
    ),
    ("sourceStartRequired", &["field", "placementKind", "reason"]),
    (
        "trackIdRequired",
        &["hint", "missing", "opIndex", "reason", "requiredByKinds"],
    ),
    (
        "unknownEffectGroup",
        &["availableGroups", "effectGroup", "hint", "reason"],
    ),
    (
        "unknownProposalKind",
        &["accepted", "field", "reason", "received"],
    ),
    ("unknownSample", &["available", "reason", "sample"]),
    // ⭐ 批量合入 batch1：新 reason 的载荷形状（键按源码顺序）。
    (
        "danglingClip",
        &[
            "reason", "field", "track", "clip", "trackId", "clipId", "hint", "nextStep",
        ],
    ),
    (
        "encoderRejected",
        &["reason", "field", "encoderError", "hint", "nextStep"],
    ),
    ("noMidiContent", &["reason", "hint", "nextStep"]),
    ("nonFiniteParamValue", &["reason"]),
    ("paramValueOutOfRange", &["reason", "value"]),
    (
        "placementDurationTicksRequired",
        &["reason", "field", "placementKind"],
    ),
    (
        "ppqMismatch",
        &["reason", "field", "projectPpq", "encoderPpq", "hint"],
    ),
    (
        "ppqUnrepresentable",
        &["reason", "field", "ppq", "received", "expected", "hint"],
    ),
    (
        "unsupportedTimeSignature",
        &[
            "reason",
            "field",
            "denominator",
            "received",
            "expected",
            "hint",
            "nextStep",
        ],
    ),
    ("zeroPlacementDuration", &["reason", "field", "value"]),
    (
        "laneChokeConflict",
        &["reason", "presetId", "trackId", "detail", "hint"],
    ),
    (
        "parameterMustBeNonEmpty",
        &["reason", "parameter", "expected"],
    ),
    (
        "placeholderArgument",
        &["reason", "field", "placeholder", "hint"],
    ),
    (
        "presetSamplesMissing",
        &[
            "reason",
            "presetId",
            "trackId",
            "instrumentSfz",
            "declaredSampleCount",
            "presentSampleCount",
            "missingSampleCount",
            "missingSampleExamples",
            "parseError",
            "proposalCreated",
            "nextStep",
        ],
    ),
    // ⭐ T-FIX-744：分区修正后暴露的既有 reason 的代码载荷（键集照抄生产 `json!`）。
    (
        "assetChannelLayout",
        &[
            "asset",
            "reason",
            "sourceChannels",
            "supported",
            "targetChannels",
        ],
    ),
    ("assetHashMismatch", &["actual", "asset", "bytes", "reason"]),
    (
        "assetMissing",
        &["asset", "declaredInIndex", "hint", "reason"],
    ),
    (
        "capacityFramesExceedCap",
        &["actual", "argument", "max", "min", "reason"],
    ),
    (
        "drainBatchExceedCap",
        &["actual", "argument", "max", "min", "reason"],
    ),
    (
        "insecureHttpService",
        &["field", "message", "reason", "severity"],
    ),
    (
        "invalidOutDir",
        &["expected", "field", "hint", "reason", "received"],
    ),
    (
        "loudnessTargetMissed",
        &[
            "achievedIntegratedLufs",
            "algorithm",
            "appliedGainDb",
            "deltaLu",
            "gainBound",
            "measuredIntegratedLufs",
            "measurementNote",
            "reachability",
            "reachableIntegratedLufs",
            "reason",
            "reasonKind",
            "suggestedTrimDb",
            "targetLufs",
            "toleranceLu",
            "truePeakCeilingDbtp",
        ],
    ),
    (
        "missingNoteDuration",
        &["expected", "field", "hint", "min", "reason"],
    ),
    ("missingOutDir", &["expected", "field", "hint", "reason"]),
    (
        "missingRenderFormat",
        &["expected", "field", "hint", "reason", "supportedFormats"],
    ),
    (
        "missingTrackKind",
        &["allowed", "expected", "field", "hint", "reason"],
    ),
    (
        "notADirectory",
        &[
            "expected",
            "field",
            "hint",
            "notADirectory",
            "reason",
            "received",
        ],
    ),
    (
        "parentDirectoryMissing",
        &["field", "nextStep", "parent", "path", "reason"],
    ),
    ("pluginActivate", &["pluginId", "pluginPath", "reason"]),
    ("pluginEffectActivate", &["node", "reason"]),
    ("pluginEffectLoad", &["pluginId", "pluginPath", "reason"]),
    ("pluginLoad", &["pluginId", "pluginPath", "reason"]),
    ("recordDrainFailed", &["ioError", "reason"]),
    (
        "recordRingCapacityReserveFailed",
        &["capacityFrames", "channels", "reason"],
    ),
    (
        "rolledBack",
        &["action", "applied", "detail", "failedAt", "reason"],
    ),
    (
        "sampleRateUnsupported",
        &["actual", "allowed", "argument", "max", "min", "reason"],
    ),
    ("secondsExceedCap", &["maxSeconds", "reason", "seconds"]),
    // ⭐ T-FIX-2014456：键取自 `domain/mod.rs:7511` 的字面站点（实测）。
    ("secondsOutOfRange", &["field", "max", "min", "reason"]),
    ("serviceHttpsError", &["reason"]),
    ("svsUnsupportedMethod", &["reason"]),
    (
        "targetLufsOutOfRange",
        &["detail", "expected", "maxLufs", "minLufs", "reason"],
    ),
    (
        "totalFramesExceedCap",
        &[
            "argument",
            "maxTotalFrames",
            "minTotalFrames",
            "reason",
            "requestedFrames",
            "sampleRate",
            "seconds",
        ],
    ),
    (
        "unknownSetParamField",
        &["reason", "supportedFields", "unsupportedFields"],
    ),
    (
        "unsupportedRenderFormat",
        &[
            "expected",
            "field",
            "hint",
            "reason",
            "received",
            "supportedFormats",
        ],
    ),
    ("vst3GuiOnly", &["decision", "reason", "tool"]),
    // ⭐ T-FIX-563：名字/序号寻址的故障载荷 + `nextStep` 的 5 条指引人话。
    (
        "ambiguousClipName",
        &["candidates", "clipName", "hint", "reason"],
    ),
    (
        "ambiguousSectionName",
        &["candidates", "hint", "reason", "sectionName"],
    ),
    (
        "ambiguousTrackName",
        &["candidates", "hint", "reason", "trackName"],
    ),
    ("clipNotFoundByName", &["clipName", "hint", "reason"]),
    ("sectionNotFoundByName", &["hint", "reason", "sectionName"]),
    ("sectionRefConflict", &["hint", "reason"]),
    (
        "trackIndexOutOfBounds",
        &["hint", "reason", "trackCount", "trackIndex"],
    ),
    ("trackNotFoundByName", &["hint", "reason", "trackName"]),
];

/// **非标识符形状**的 `reason` 值（成功路径上的说明性字段），3 条。
///
/// 为什么单列一张表：上面 315 条的黄金表按口径只收**标识符形状**
/// （`[A-Za-z0-9_]+`）的值 —— 那是"错误分类用的机器可读 reason"。生产区里另有 3 个
/// `"reason"` 是**人话/带连字符**的（`no-history` / `no-redo` / 一条中文说明），
/// 它们同样进 `data`，改了没有任何东西会红。本表把它们也钉住，并**如实登记口径边界**。
pub const GOLDEN_INFO_REASON_PAYLOADS: [(&str, &[&str]); 3] = [
    ("no-history", &["reason", "undoable"]),
    ("no-redo", &["reason", "redoable"]),
    (
        "内存状态与磁盘一致; 传 force: true 可强制落盘",
        &[
            "bytes",
            "durabilityWarning",
            "embeddedPresets",
            "format",
            "missingSamples",
            "path",
            "projectDigest",
            "reason",
            "saved",
            "skipped",
        ],
    ),
];
/// 标识符形状（错误分类用的 `reason`）。
fn is_identifier_reason(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// 每条 `reason` 的**同级 `data` 键**（只收字面 `json!` 对象里的键）。
///
/// 口径（与 [`GOLDEN_REASON_PAYLOADS`] 的表头逐字一致）：
/// * 生产区里每一处 `"reason": "<字面量>"` 都算一次采样点；
/// * 以该点**向前最近的 `json!(`** 为容器，用括号配对取出整个对象字面量；
/// * 只收**对象第一层**的字符串键（`depth == 2`：一层是 `json!(` 的圆括号，一层是
///   `{`）；
/// * 运行时 `map.insert(...)` 加进去的键**不在内**（那种形状的 reason 会读成空集，
///   本文件把它如实登记为 `&[]`）。
///
/// **全文区间掩码**（R94）：注释区间与字符串**内部**的字节下标为 `true`。
///
/// 口径：**开/闭引号不掩**（否则针自身的引号会被判成"在串里"，扫描器就再也读不到东西 ——
/// 本文件第五批实测：把引号一起掩掉，reason 数变成 0）；**换行永不掩**（否则行号与行结构
/// 都会漂移）；**只标区间、不删字符**（不用"抹掉内容"代替"跳过区间"，那会改变表达式语义 ⇒ 假红）。
fn skipped_offsets(text: &str) -> Vec<bool> {
    let bytes = text.as_bytes();
    let mut mask = vec![false; bytes.len()];
    let mut index = 0usize;
    let mut in_string = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if byte == b'\\' {
                if index + 1 < bytes.len() {
                    mask[index + 1] = true;
                }
                index += 2;
                continue;
            }
            if byte == b'"' {
                in_string = false;
                index += 1;
                continue;
            }
            if byte != b'\n' {
                mask[index] = true;
            }
            index += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            index += 1;
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            while index < bytes.len() && bytes[index] != b'\n' {
                mask[index] = true;
                index += 1;
            }
            continue;
        }
        index += 1;
    }
    mask
}

/// 该字节是否落在注释／字符串**内部**（越界按"不在"处理）。
fn is_skipped(mask: &[bool], at: usize) -> bool {
    mask.get(at).copied().unwrap_or(false)
}

/// 每条 reason 的**字面 `json!` 同级键**（#340：值只取**可分类**的站点）。
///
/// 值来源与 [`reasons_in`] 完全同一条扫描器：字面量 ＋ 同函数内可解析的字面量 `let`
/// ＋ **调用点传播**。看不见的站点（`Dynamic` / `ArgumentName`）不贡献值 —— 它们由
/// `every_reason_occurrence_is_classified_or_explicitly_registered` 逐条点名，
/// ⛔ 不是在这里静默丢掉。
fn reason_payloads(
    text: &str,
    consts: &BTreeMap<String, String>,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for occurrence in reason_occurrences("<payload>", text, consts) {
        let keys = text[..occurrence.offset]
            .rfind("json!(")
            .map_or_else(BTreeSet::new, |open| {
                json_object_keys(&text[open + "json!".len()..])
            });
        for reason in occurrence.kind.values() {
            out.entry(reason).or_default().extend(keys.iter().cloned());
        }
    }
    out
}

/// 从 `(` 开始做括号配对，取出**对象第一层**的字符串键。
///
/// 只吃 `(` / `{` / `[` 三种开括号（对象字面量与数组都会出现），并在遇到字符串时
/// 走一个小状态机处理 `\\` 转义 —— 与 `code_without_literals` 同一条口径。
fn json_object_keys(from_open_paren: &str) -> BTreeSet<String> {
    let bytes = from_open_paren.as_bytes();
    let mut keys = BTreeSet::new();
    let mut depth = 0i32;
    let mut index = 0usize;
    let mut current: Option<String> = None;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
                if let Some(text) = current.as_mut() {
                    text.push(char::from(byte));
                }
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
                // 是不是键：后面第一个非空白必须紧跟 `:`，且正好在对象第一层。
                let mut next = index + 1;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
                if depth == 2
                    && next < bytes.len()
                    && bytes[next] == b':'
                    && let Some(text) = current.take()
                {
                    keys.insert(text);
                }
                current = None;
            } else if let Some(text) = current.as_mut() {
                text.push(char::from(byte));
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                current = Some(String::new());
            }
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        index += 1;
    }
    keys
}

#[test]
fn the_reason_payload_shape_is_the_published_table() {
    let files = read_rust_sources(&[manifest_dir().join("src")]);
    let consts = string_constants(&files);
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_path, text) in &files {
        for (reason, keys) in reason_payloads(&production_region(text), &consts) {
            found.entry(reason).or_default().extend(keys);
        }
    }
    // ⭐ T-FIX-960：与词表判据同一份显式盲区登记，载荷键也由同一常量给出。
    for (reason, keys) in SCANNER_BLIND_LITERAL_PAYLOADS {
        found
            .entry((*reason).to_owned())
            .or_default()
            .extend(keys.iter().map(|key| (*key).to_owned()));
    }
    let golden: BTreeMap<String, BTreeSet<String>> = GOLDEN_REASON_PAYLOADS
        .iter()
        .map(|(reason, keys)| {
            (
                (*reason).to_owned(),
                keys.iter().map(|key| (*key).to_owned()).collect(),
            )
        })
        .collect();
    let info: BTreeMap<String, BTreeSet<String>> = GOLDEN_INFO_REASON_PAYLOADS
        .iter()
        .map(|(reason, keys)| {
            (
                (*reason).to_owned(),
                keys.iter().map(|key| (*key).to_owned()).collect(),
            )
        })
        .collect();
    let mut diffs: Vec<String> = Vec::new();
    let compare = |table: &BTreeMap<String, BTreeSet<String>>,
                   found: &BTreeMap<String, BTreeSet<String>>,
                   diffs: &mut Vec<String>| {
        for (reason, keys) in table {
            match found.get(reason) {
                None => diffs.push(format!("`{reason}` 在生产区找不到了")),
                Some(actual) if actual != keys => {
                    let missing: Vec<&String> = keys.difference(actual).collect();
                    let extra: Vec<&String> = actual.difference(keys).collect();
                    diffs.push(format!("`{reason}`: 缺 {missing:?} / 多 {extra:?}"));
                }
                Some(_) => {}
            }
        }
        for reason in found.keys() {
            if !table.contains_key(reason) {
                diffs.push(format!("`{reason}` 没登记进黄金表"));
            }
        }
    };
    // 按**形状**分成两张表：标识符形状（错误分类）与说明性形状（成功路径）。
    let (ident_found, info_found): (BTreeMap<_, _>, BTreeMap<_, _>) = found
        .iter()
        .partition(|(reason, _keys)| is_identifier_reason(reason));
    let ident_found: BTreeMap<String, BTreeSet<String>> = ident_found
        .into_iter()
        .map(|(reason, keys)| (reason.clone(), keys.clone()))
        .collect();
    let info_found: BTreeMap<String, BTreeSet<String>> = info_found
        .into_iter()
        .map(|(reason, keys)| (reason.clone(), keys.clone()))
        .collect();
    compare(&golden, &ident_found, &mut diffs);
    compare(&info, &info_found, &mut diffs);
    assert!(
        diffs.is_empty(),
        "`reason` 的**载荷面**与黄金表不一致（集合对 ≠ 载荷对）：\n{}",
        diffs.join("\n")
    );
    // 三张表必须覆盖同一个全集，且两张载荷表加起来就是全集。
    assert_eq!(ident_found.len(), GOLDEN_REASONS.len());
    assert_eq!(GOLDEN_REASON_PAYLOADS.len(), GOLDEN_REASONS.len());
    assert_eq!(info_found.len(), GOLDEN_INFO_REASON_PAYLOADS.len());
    assert_eq!(
        ident_found.len() + info_found.len(),
        found.len(),
        "两张载荷表必须**恰好**覆盖生产区的全部 `reason`"
    );
}

/// **`reason` 面的冻结摘要**（R70②：`assert_eq!(第一次, 第二次)` 是**自比**，
/// 不是字节契约 —— 字节契约必须钉**字面摘要**）。
///
/// ⚠ 文档表（两方向之二）：本字面量必须同时出现在**本文件的模块文档表**里，
/// 判据用 `include_str!` 把本文件读回来核对（表与代码不许各说各话）。
/// 规范形式：**文件按路径排序** → 每个 `reason` 按**首次出现**顺序 →
/// 每个键按**源码顺序**（只收字面 `json!` 对象第一层的键）。
///
/// ⭐ OTCP（ADR-0070）重钉：`domain/otcp.rs` 的 `fault_for` 19 个 reason ＋
/// 交付待定 `noActiveProject` ⇒ reason 数 242 → 262、规范行数 1032 → 1108、
/// `reason` 键站点 276 → 298、生产区文件 51 → 52。新摘要
/// `880b469e6471bf7220cb59c71d3dc1dfa2c0de990b66aa6a942c6d7ded44f5b5`
/// 由判据自己报出后照抄。
///
/// ⭐ `#274` 重钉：采样器轨的读盘失败登记从 `build_source` **搬进** provider
/// （`prepare_sampler_track`），并新增两条"没有武装记录 / 没有摊平表"的
/// `engineSource` 失败 ⇒ `reason` 的**首次出现顺序**变了（**集合不变**：
/// `engineSource` / `samplerUnreadable` 都是既有词），摘要因此按判据要求逐位更新。
/// 新摘要由判据自己报出后照抄（`18b8b4cb…`）。
///
/// ⭐ `#290` 重钉：新增 `yeban_launch_scene` ⇒ 5 个新 reason
/// （`engineUnavailable` / `invalidSceneId` / `sceneIdRequired` /
/// `sceneLaunchQueueFull` / `sceneTempoOutOfRange`）＋ `sceneNotFound` 多一个
/// `sceneCount` 键 ⇒ 148 个 reason / 668 行；新摘要
/// `480018afbd8c47dd9db4c4d3d4ffb4e082748ecbe44e3638547a2bbb8f9dd22a`
/// 同样由判据自己报出后照抄。
///
/// ⭐ `#340` 重钉：扫描器开始解析 `"reason": reason` 的**字面量 `let`**
/// （`let reason = "..."` / `let reason = if cond { "a" } else { "b" }`）⇒
/// 两条一直存在、但旧摘要**看不见**的 reason 进入规范文本：
/// `placementFieldNotApplicable` / `unknownPlacementField` ⇒ 148 → 150 个 reason、
/// 668 → 680 行（两条各带 5 个同级键）。这是**真实增读**，不是新增词：
/// 两条都有 `src` 判据断言（`notes.rs` 的 `inapplicable_and_misspelled_...` 等）。
/// 看不见的运行时站点（9 处 `Dynamic`）**不进**规范文本，由站点普查登记 ——
/// 本摘要因此是"**可分类**面"的字节契约，不是全集的伪装。新摘要
/// `6f13316b51ef974e2443a909c4eb9fdeeaf97139b11fef6da5365de4de40e259`
/// 由判据自己报出后照抄。
///
/// ⭐ `#341` 重钉：三个 `Dynamic` 站点退役成 `match` 字面量
/// （`import_audio.rs` 的 `error.as_str()`、`notes.rs` 的 `reason.as_str()` 与
/// `format!("{kind}RequiresPlacementId")`）⇒ 它们**一直产出**的 6 条 reason 第一次
/// 进入规范文本：`sourceMissing` / `sourceAmbiguous` / `slotOutOfRange` /
/// `paramIndexOutOfRange` / `moveRequiresPlacementId` / `removeRequiresPlacementId`
/// ⇒ 150 → 156 个 reason、680 → 706 行。新摘要
/// `36f254b59f3b307b9b3d0d2dc198cc9ac9a4ef9bd0783ce6871fb58d80a34e67`
/// 由判据自己报出后照抄。
///
/// ⭐ MCP-TOOL-003 重钉：`setTempoPoint` / `setTimeSignaturePoint` 落地 ⇒
/// 3 条新字面站点进入规范文本（`tempoMapZeroTick` × 3 处站点、
/// `tempoPointNotFound` / `timeSignaturePointNotFound` 各 1 处）
/// ⇒ 156 → 159 个 reason、706 → 717 行。新摘要
/// `5328f2d48db9937ccb00457aaf33d88b0c876b5493dd8e388eb82f17478546b8`
/// 由判据自己报出后照抄。
///
/// ⭐ `ADR-0018` 重钉：`yeban_edit_notes` 的 `create: true` + `placement` 组合放行 ⇒
/// `placementIsNotCreation` 退役、`createPlacementKindMustBeAdd` 登场
/// （reason 集合大小不变，仍是 159；新 reason 带 5 个同级键 ⇒ 717 → 720 行）。
/// 新摘要 `554c947ed735a9d3ce7712a65ed5e7bb21341d450eb97caca78f3e7ebaacc537`
/// 由判据自己报出后照抄。
///
/// ⭐ `ADR-0019` 重钉：`setPitchBendPoint` 落地 ⇒ 2 条新字面站点进入规范文本
/// （`centsMustBeInteger` / `pitchBendPointNotFound`，各带 3 个同级键）
/// ⇒ 159 → 161 个 reason、720 → 728 行。新摘要
/// `c5056c369e24f34a11ab7349d5af96f4a552f6431c1ebe9a8b18353c6635514d`
/// 由判据自己报出后照抄。
///
/// ⭐ `[G18]` 重钉：`parse_scale` 的单边输入结构化拒绝（`missingTonic` 4 键 /
/// `missingMode` 4 键 / `missingSpaceOrMode` 3 键，加 3 条 reason 行）
/// ⇒ 161 → 164 个 reason、728 → 742 行。新摘要
/// `59a44770d9b2fabba520fbcf08530534b61e69076809b87552d5c0aca08c38e6`
/// 由判据 `the_reason_surface_digest_is_frozen_and_documented`（CI Run 40462481785）
/// 报出后照抄。
///
/// ⭐ `ADR-0030` 重钉：新增 `src/domain/stems.rs` 的两条字面站点
/// （`masterBusTrack` / `notASourceNode`，各带 `trackId` / `name` / `reason` 三键）
/// ⇒ 164 → 166 个 reason、742 → 750 行。**摘要同批必须一起换**（上一批只换了
/// 两个规模读数，摘要留在 `[G18]` 那一位 ⇒ CI Run `40487059733` 三条判据当场红，
/// 而这正是本判据存在的理由：它宁可红，也不许"计数对了而字节没对"）。
/// 新摘要 `2df60826b5d11ed38bb979073bc3910125dcfb5ca2eacd3e232bfc223f7b0ea1`
/// 由该 run 里 `the_reason_surface_digest_is_frozen_and_documented` 的 `left:`
/// 报出后照抄（⛔ 不手算）。
///
/// ⭐ **调用点传播片**（2026-10-28）重钉：41 个传播出来的 reason 进入规范文本
/// （25 条带 `reason`/`supportedFields`/`unsupportedFields` 三键、8 条带 `field`/`reason`
/// 两键、8 条带 `field`/`reason`/`received` 三键 ⇒ ＋41 行 ＋115 键行）
/// ⇒ 166 → **207** 个 reason、750 → **906** 行。
/// 新摘要由**同一份扫描器代码**在零依赖侧算出：`/tmp/yeban_probe` 把本文件的顶层条目
/// **逐字**抽出来跑（⛔ 不重写逻辑），先用**改前**的码在**改前**的 `src/` 上复现
/// `2df60826…` / 166 / 750 证明探针忠实, 再用**改后**的码在**同一个** `src/` 上算出新值
/// （`src/` 的生产区一个字节没动 ⇒ 两位差值只可能来自扫描器）。
///
/// ⭐ **整片段 op 片**（2026-10-29）重钉：`quantizeClip`/`duplicateClip` 等 5 个新
/// op 引入 **9 个新 reason 词**（5 条 `unknown*ClipField` 经 `reject_unknown_keys`
/// 传播、2 条 `duplicateClipNameMustBeNonEmptyString*[` `MustBeString]` 经
/// `read_non_empty_string` 传播、2 条字面 `quantizeGridMustBeNonZero` /
/// `duplicateClipPlacementPairRequired`）⇒ 207 → **216** 个 reason。
/// 新摘要由本判据的 `left:` 报出值照抄（⛔ 不手算）。
///
/// ⭐ Songmap HTML 报告（本支）重钉：`unknownFormat` / `includePngPathRequiresJson`
/// 2 条新字面站点进入规范文本 ⇒ 242 → **244** 个 reason、1032 → **1037** 行
/// （2 reason 行 ＋ 3 键行）。新摘要
/// `527e2f8dfc77c51366d4eb8f50b0b5e21107d843a946a01d2e64fb4e2d32a6f2`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
///
/// ⭐ **夜半原生预制线**（2026-11-07）重钉：`yeban_save_project` 的收据多 `embeddedPresets`
/// 一键 ⇒ reason 数不变（237）、1012 → **1013** 行。新摘要
/// `fdfcf05e5d1df9e29ff0bc016d5d2c938f448a888c5e91b8d43c20c9d0eec76f`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
///
/// ⭐ **MoveTrack MCP 工具**（2026-11-11）重钉：`domain/mod.rs` 的 `plan_move_track`
/// 新增 2 条新字面站点（`alreadyAtTargetIndex` 4 键 / `masterBusTrackCannotBeMoved`
/// 4 键）⇒ 242 → **244** 个 reason、1032 → **1042** 行（2 reason 行 ＋ 8 键行）。
/// 新摘要由本判据的 `left:` 报出值照抄（⛔ 不手算）。
///
/// ⭐ **人性化 ROI clip-ops 线**（本支）重钉：`velocityShapeClip` / `chordStaggerClip`
/// 2 条新 `unknown*ClipField`（`reject_unknown_keys` 传播）⇒ 272 → **274** 个 reason、
/// 1147 → **1155** 行（2 reason 行 ＋ 6 键行）。新摘要
/// `bdc5e7d8b55b499ed6fd1b7269025c87b27d144e7232aac5b85c5c73ddfb13b4`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
///
/// ⭐ **主干合入相位对齐自动层**（2026-11-12，并集重钉）：clip-ops 的 2 条 ＋ 自动层
/// 的 4 条 ⇒ 274 → **278** 个 reason、1155 → **1176** 行（4 reason 行 ＋ 17 键行）。
/// 新摘要 `9426f748765eb5971bb414fc75281d496980ba2f10bbbd9ba5cd5d451be8b2ac`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
///
/// ⭐ **雨窗空轨豁免**（本合入）重钉：`emptyTrack` 1 reason ＋ 3 键
/// ⇒ 278 → **279** 个 reason、1176 → **1180** 行。数值按判据报出；
/// 新摘要 `83addccf310f1e7a18fec794ba0f757a374f95fb05f8ef02bee6cdcdf9703c9f`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
///
/// ⭐ **P2-3 鼓机键位闸门**（本合入）重钉：`incompleteDrumNoteMap` 1 reason ＋ 5 键
/// （`deviceName` / `hint` / `missingNoteNames` / `presentNoteNames` / `reason`）
/// ⇒ 279 → **280** 个 reason、1180 → **1186** 行。数值按判据报出；
/// 新摘要 `b6cebe4adac260ccef7b03281de278fc08c6311386797ebf133a17a61ee5bd81`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
///
/// ⭐ **DeviceParam 按名寻址**（本合入，P0-2 残留）重钉：唯一解析入口
/// `resolve_device_param_address` 的 4 条新 reason（`paramNameNotFound` /
/// `paramNameAmbiguous` / `paramNameIndexMismatch` / `paramNameMustBeString`）
/// 进入规范文本，另 `slotOutOfRange` / `paramIndexOutOfRange` 在该入口多两个
/// 发射站点 ⇒ 280 → **284** 个 reason、1186 → **1227** 行。另同批补齐响度施加线（F3）漏更新的
/// `loudnessTargetMissed` 载荷行（实发 13 键，表里只登记了旧 7 键）。
/// 新摘要 `b46a50c45fe75d7abadfb656a9e07acf2f5805809a60f0943af7aeccdd4695ea`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⭐ **stdio provider 接线**（本合入）重钉：真实 provider 迁入带进新词
/// `renderFailed`（`cause` / `reason` 2 键）⇒ 284 → **285** 个 reason、
/// 1227 → **1230** 行（1 reason 行 ＋ 2 键行；同批迁入的 `samplerUnreadable`
/// 站点键集与既有登记同形，不增行）。新摘要
/// `b46a50c45fe75d7abadfb656a9e07acf2f5805809a60f0943af7aeccdd4695ea`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⚠ B8 轨级 master tune（本支）：`setTrackTune` 的 1 条新 `unknown*Field`
/// （`reject_unknown_keys` 传播，带 `reason` / `supportedFields` /
/// `unsupportedFields` 3 键）⇒ reason 数 291 → **292**、规范行数 1246 → **1250**
/// （1 reason 行 ＋ 3 键行；`reject_unknown_keys` 调用点 36 → 37、
/// 出现/键/字面总数不变：传播站点不计入那三处总数）。新摘要
/// `62daafd11c2244d8f3e5e400e9a19f0f55412599c5072189ae659fbc59ed695c`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⚠ B7（本支）：`yeban_list_instruments` 目录模式新增 4 条字面站点
/// （`listDirectoryEmpty` 1 键、`listDirectoryNotDirectory` 2 键、
/// `listDirectoryNotFound` / `listDirectoryReadFailed` 各 3 键）⇒ reason 数
/// 292 → **296**、规范行数 1250 → **1263**（4 reason 行 ＋ 9 键行）。新摘要
/// `56c3519da0d49e5422c39d720abe70039aa7e51c31118ca7da2ec4af91d23d74`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⚠ 八度覆盖线（2026-11-19，fix-on-main 登记）：`setTrackSampler` 对象形新增
/// 2 条 reason（`unknownSamplerBindingField` 传播 ＋ `samplerOctaveOverrideMustBeOctaveStep`
/// 字面，各 1 reason 行 ＋ 3 键行）⇒ reason 数 296 → **298**、规范行数
/// 1263 → **1271**。新摘要由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⚠ T-FIX-49（2026-11-22）：`loudnessTargetMissed` 的载荷新增
/// `reachableIntegratedLufs` / `reachability` 两键（可达响度上限与"目标不可达"
/// 诊断；`mix < 1` 时点名干声绕过削波器）⇒ reason 数不变（303），规范行数
/// 1286 → **1288**（2 键行）。新摘要由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⚠ T-FIX-249（本支）：保存侧缺样本分类 `path_unresolved` / `sfz_missing` /
/// `sample_missing` 与 OTCP 交付说明 `alreadyDelivered` / `dryRun` 五条**一直**
/// 在生产区发射、黄金表却漏登（词表 299 → **304**、含 4 条说明性 reason 的
/// 规范面 303 → **308**）；`Skipped` 回执多带 `missingSamples` 一键 ⇒ 规范行数
/// 1288 → **1316**（5 reason 行 ＋ 22 键行 ＋ 1 键行）。新摘要
/// `624242d068ccc9a0b4d693950e4b7ef19a2cfeab1cde224a3391bfc607b4de27`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⚠ T-FIX-375（本支）：`domain/import_audio.rs` 的导入即拒闸门新增
/// `unsupportedChannelLayout` 1 条字面站点（`channels` / `reason` /
/// `supported` 3 键）⇒ reason 数 308 → **309**、规范行数 1316 → **1320**
/// （1 reason 行 ＋ 3 键行）；`reason` 键站点 372 → **373**、字面站点
/// 353 → **354**、总出现 377 → **378**。新摘要
/// `3506705d233423f180f9b6dd03401deb9e2e58e246553692b63912fb71810699`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
///
/// ⚠ T-FIX-439（本支）：`domain/notes.rs` 的 `reject_fade_on_non_audio_clip` 新增
/// 1 处 `"reason": "placementFieldNotApplicable"` 字面站点（多带 `clipContent` /
/// `clipId` 2 键；该 reason 已存在 ⇒ reason 数不变）⇒ `reason` 键站点 373 → **374**、
/// 字面站点 354 → **355**、总出现 378 → **379**、规范行数 1320 → **1322**
/// （只多 2 个键行）。新摘要
/// `e6f78822136ce2694851e625ca901a0e51d44d8e53d8daa93e8db6991c3df0f3`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⚠ T-FIX-885（2026-11-27，活尖端 `6a3375f2`）：按实际生产面重新普查
/// ⇒ reason 数 309 → **318**（新增 20 条、退出 11 条，净 +9；信息型 reason
/// 4 → 3）、规范行数 1322 → **1352**、生产区 `.rs` 文件 57 → **58**。
/// 新摘要 `27e8fb1de65c930a411e68c202ebada5a84b9b04b67584ee3aca96b11e17e8cb`
/// 由临时取数判据报出后照抄（⛔ 不手算）。
/// ⚠ 第十二栈（main 修复）：登记 `presetSamplesMissing`（T-FIX-1154）、注销
/// `ignoredStripParams`（后槽位通道条改走提案侧 blocking 警告）⇒ reason 数
/// 348 不变、规范行数 1539 → **1541**。新摘要由本判据的 `left:` 报出值照抄。
/// ⭐ T-FIX-2005347（本支，活尖端 `f1a025ba6`）：reason 数 385 → **395**、规范行数
/// 1773 → **1831**（6 条新 reason 的字面站点 ＋ T-FIX-563 的 name_refs.rs 7 处字面站点
/// 及 notes.rs 的 sectionRefConflict 字面站点 —— 上次钉入时分母已滞后一名，本次对齐）。
/// 新摘要由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⭐ T-FIX-2005469（本支，活尖端 `acf5882e`）：reason 数 395 → **401**、规范行数
/// 1831 → **1868**（6 条新 reason 的字面站点：`admRequiresBw64` / `audioClipTransform` /
/// `audioClipTransformOnLoop` / `contributionsRequiresPcmContainer` / `lossyEncodeFailed` /
/// `lossyUnsupportedSampleRate`，6 reason 行 ＋ 31 键行）。
/// 新摘要由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⭐ T-FIX-2004882（本支，返工 T-FIX-1932，活尖端 `5a02a39e`）：reason 数 401 → **404**、
/// 规范行数 1868 → **1881**（3 条新 reason 的字面站点：冻结 S4 的 `alreadyFrozen` /
/// `notFrozen` 各 3 键 ＋ `auxReturnBus` 4 键，3 reason 行 ＋ 10 键行）。
/// 新摘要 `7c898207b5951d2eb4b8262ad6c022d8296bf9e77e57d116843d1906a8946b42`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⭐ T-FIX-2012551（本支，活尖端 `0ce6d8e0`）：reason 数 404 → **405**、
/// 规范行数 1881 → **1889**（1 条新 reason `loopExpansionTooLarge` 的 3 处字面站点：
/// `domain/render.rs` 1 处 6 键（reason/requested/limit/placementId/clipId/noteId）
/// ＋ `song_overview_provider.rs` 2 处 2 键（reason/cause），合并 7 键，
/// 1 reason 行 ＋ 7 键行；该 reason 由 2af8c46ae“循环展开物化上限”合入）。
/// 新摘要 `201033e13b8a83631c08783f55f02d4deb2ab96ec32dae4ffcebcfa50267e249`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
/// ⭐ T-FIX-2014456（本支，活尖端 `3a06e8b2`）：reason 数 405 → **410**、
/// 规范行数 1889 → **1909**（5 条新 reason `auditionNoDifference` / `invalidSeconds` /
/// `missingProposalId` / `proposalNotOpen` / `secondsOutOfRange` 的字面站点：5 reason 行 ＋
/// 15 键行；另 `domain/render.rs:2226` 的 `json!(if …)` 动态站点与 `output_schema.rs` 的第 3 处
/// 类型声明已不在生产区，不影响规范文本）。
/// 新摘要 `546b087d08a5cc925ca693a57bf18710ac89537a681cb28276ccb0680916582e`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
///
/// ⭐ pack124 组装尖端重钉（2026-12-08，活尖端 `3d55fb972`，`cargo test -p yeban-mcp
/// --test fault_vocabulary -- --ignored --nocapture` 实测）：`63a746631` / `76ec8b53e`
/// 之后调用点传播失效，56 条 `unknown*` reason 改由 `SCANNER_BLIND_LITERAL_REASONS`
/// 显式盲区登记（词表与载荷不变），规范面只含扫描器可见部分 ⇒ reason 数 410 → **354**、
/// 规范行数 1909 → **1670**、新摘要
/// `b320446dc3df3d61b9ddb31a96f75e8c3d3c84e6329e8f5ff1259b406e85367c`
/// 由本判据的 `left:` 报出值照抄（⛔ 不手算）。
pub const FROZEN_REASON_SURFACE_SHA256: &str =
    "b320446dc3df3d61b9ddb31a96f75e8c3d3c84e6329e8f5ff1259b406e85367c";

/// ⭐ T-FIX-744（本支，活尖端 79550b3）：`production_region` / `test_region` 改成
/// 抹除/只保留全部 `#[cfg(test)]` 条目后，冻结面暴露此前被首个测试模块截断的
/// 生产代码：reason 数 348 → **378**、规范行数 1546 → **1740**。新摘要
/// `4ee69fb1e139be51a2be8d6001f9cc52869ca9219c816f2c8c6e1d8eec92b236`
/// 由本判据 `left:` 报出值照抄。
///
/// 规范形式里的 reason 数 / 规范行数（与摘要一起构成"两端"读数）。
pub const REASON_SURFACE_REASONS: usize = 354;
/// 规范行数（每个 reason 一行 ＋ 每个键一行）。
pub const REASON_SURFACE_LINES: usize = 1670;

/// 单文件里的 `reason` 面：**保留出现顺序**的 `(reason, keys)`。
///
/// 与 [`reason_payloads`] 的唯一区别是"顺序"：那个返回 `BTreeMap`（排序 ⇒
/// 对键序不敏感），这个保留源码顺序 ⇒ 对**键序**敏感（摘要要的就是这一位）。
///
/// #340：值来源与 [`reasons_in`] 同一条扫描器，因此**可解析的字面量 `let`** 与
/// **调用点传播**（`"reason": reason`）都进这份规范文本；⛔ 真看不见的运行时站点
/// 由站点普查点名为**豁免**、不贡献值 —— 摘要因此是"**可分类**的 reason 面"，
/// 不是一个假装完整的全集（2026-10-28：3 处转发站点从豁免搬进传播 ⇒ 摘要重钉）。
fn reason_surface_in(text: &str, consts: &BTreeMap<String, String>) -> Vec<(String, Vec<String>)> {
    let region = production_region(text);
    let mut order: Vec<(String, Vec<String>)> = Vec::new();
    for occurrence in reason_occurrences("<surface>", &region, consts) {
        let keys = region[..occurrence.offset]
            .rfind("json!(")
            .map_or_else(Vec::new, |open| {
                json_object_key_order(&region[open + "json!".len()..])
            });
        for reason in occurrence.kind.values() {
            match order.iter_mut().find(|(name, _keys)| *name == reason) {
                Some((_name, merged)) => {
                    for key in &keys {
                        if !merged.contains(key) {
                            merged.push(key.clone());
                        }
                    }
                }
                None => order.push((reason, keys.clone())),
            }
        }
    }
    order
}

/// 与 [`json_object_keys`] 同一条括号配对／字符串状态机，但**保留顺序与重复**。
fn json_object_key_order(from_open_paren: &str) -> Vec<String> {
    let bytes = from_open_paren.as_bytes();
    let mut keys: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut index = 0usize;
    let mut current: Option<String> = None;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
                if let Some(text) = current.as_mut() {
                    text.push(char::from(byte));
                }
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
                let mut next = index + 1;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
                if depth == 2
                    && next < bytes.len()
                    && bytes[next] == b':'
                    && let Some(text) = current.take()
                {
                    keys.push(text);
                }
                current = None;
            } else if let Some(text) = current.as_mut() {
                text.push(char::from(byte));
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                current = Some(String::new());
            }
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        index += 1;
    }
    keys
}

/// 把整个生产区折成**规范文本**（跨文件按路径排序，键序保留）。
fn reason_surface(files: &[(String, String)]) -> String {
    let consts = string_constants(files);
    let mut order: Vec<(String, Vec<String>)> = Vec::new();
    let mut sorted: Vec<&(String, String)> = files.iter().collect();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    for (_path, text) in sorted {
        for (reason, keys) in reason_surface_in(text, &consts) {
            match order.iter_mut().find(|(name, _keys)| *name == reason) {
                Some((_name, merged)) => {
                    for key in keys {
                        if !merged.contains(&key) {
                            merged.push(key);
                        }
                    }
                }
                None => order.push((reason, keys)),
            }
        }
    }
    let mut lines: Vec<String> = Vec::new();
    for (reason, keys) in order {
        lines.push(reason);
        for key in keys {
            lines.push(format!("  {key}"));
        }
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// **R70②/R78④ 两端判据**：`sha256(规范文本) == 字面常量` **且** `文档表.contains(常量)`。
///
/// 为什么需要它：上一批的 `reason` 两张黄金表是**集合/载荷**契约（`BTreeMap` 排序），
/// 它们对**键序**不敏感 —— 把 `json!` 里两个键换个位置，语义表全绿而交付字节已经变了。
/// 本判据把整个 `reason` 面的规范文本（含**键序**）冻成字面摘要。
///
/// R56（先喂已知红＋已知绿）写在判据体内：① 同一份文本算两次必须相同（已知绿）；
/// ② 改 1 个字符 ⇒ 摘要必变（已知红）；③ 交换一个三行块的顺序 ⇒ 摘要必变（已知红，
/// 且证明摘要对键序敏感 —— 这正是语义表抓不到的那一位）。
///
/// 注入（实测红）：① 把某个 `json!` 里两个键**换个位置** ⇒ **只有本条红**
/// （语义两张表全绿）＝ 独有牙；② 改一个 reason 字面量 ⇒ 本条 ＋ 两张语义表红。
#[test]
fn the_reason_surface_digest_is_frozen_and_documented() {
    let files: Vec<(String, String)> = read_rust_sources(&[manifest_dir().join("src")]);
    // #176：新增 `src/output_schema.rs` ⇒ 40 → 41（`reason` 面的规范文本不含 reason 键，摘要不变）。
    // #271：新增 `src/domain/sample_roots.rs` ⇒ 41 → 42（同样不含 `reason` 键，摘要逐位不变）
    // #345：新增 `src/domain/import_midi.rs` ⇒ 43 → 44（同样不含 `reason` 键，摘要逐位不变）
    // `ADR-0030`：新增 `src/domain/stems.rs` ⇒ 44 → 45，**这次带两条新字面站点**
    // （`masterBusTrack` / `notASourceNode`）⇒ 摘要同批重钉。
    // SVS：新增 `src/domain/svs.rs` ⇒ 45 → 46，带 16 条新字面站点（29 处字面出现）与 2 处
    // 动态变量站点（`io_fault` 的 `match` 与 `param_fault` 的入参，见豁免登记）⇒ 摘要同批重钉。
    // 插件宿主一期：新增 `pluginLoad` / `pluginActivate` / `pluginLoadFailed` 3 条
    // reason（各带 `pluginId` / `pluginPath` / `reason` 3 键）⇒ reason 数 232 → 235、
    // 规范行数 993 → 1005（3 reason 行 ＋ 9 键行）、摘要同批重钉。
    // 效果器宿主（本支）：新增 `pluginEffectActivate`（`reason` / `node` 2 键）与
    // `pluginEffectLoad`（`reason` / `pluginPath` / `pluginId` 3 键）⇒ reason 数 235 → 237、
    // 规范行数 1005 → 1012（2 reason 行 ＋ 5 键行）、摘要同批重钉。
    // P2：新增 `src/domain/sfz_stream.rs` ⇒ 46 → 47（同样不含 `reason` 键，摘要逐位不变）。
    // 内嵌采样（本支）：新增 `src/domain/embed_samples.rs` ⇒ 47 → 49
    // （本合入另有 `src/domain/preset.rs`，见下条），带 7 处新
    // `samplerUnreadable` 字面站点（`reason` 键站点 263 → 270），其中渲染腿的
    // 绑定哈希非法分支给 `samplerUnreadable` 多一个 `embeddedHash` 键 ⇒
    // 规范行数 1012 → 1014（本条只多 1 个键行）、摘要同批重钉。
    // 夜半原生预制线：新增 `src/domain/preset.rs` ⇒ 47 → 49（与上条合计）；
    // `yeban_save_project` 的收据多 `embeddedPresets` 一键 ⇒ 规范行数 1012 → 1014
    // （本条只多 1 个键行）、摘要同批重钉。
    // 整曲总览图（本支）：新增 `src/domain/song_overview.rs` ⇒ 49 → 50，带 2 处新
    // `reason` 字面站点（`unknownResolution` 与经常量解析的 `providerUnavailable`）
    // ⇒ reason 数 237 → 239、规范行数 1014 → 1022（2 reason 行 ＋ 6 键行）、摘要同批重钉。
    // ARA 宿主（本支）：新增 `src/domain/ara.rs` ⇒ 50 → 51（该文件本身不含 `reason`
    // 键）；另 `src/domain/mod.rs` 新增 1 处 `araSessionNotFound` 字面站点（键
    // `reason` / `loadedSessionIds`）⇒ reason 数 239 → 240、规范行数 1022 → 1025
    // （1 reason 行 ＋ 2 键行）、摘要同批重钉。
    // 人性化引擎 v2（本支）：新增 `src/domain/humanize.rs` ⇒ 51 → 52（该文件本身不含
    // `reason` 键；摘要逐位不变）。
    // 手动相位对齐（本支）：`setTrackDelay` 的 2 处新字面站点与
    // `reject_unknown_keys` 的 2 处新调用点 ⇒ reason 数 242 → 246、规范行数
    // 1032 → 1048（4 reason 行 ＋ 12 键行）、摘要同批重钉。
    // ⇒ 本条只证明"分母变了一位"。
    // OTCP（本支）：新增 `src/domain/otcp.rs` ⇒ 52 → 53（该文件带 `reason` 键，摘要同批重钉）。
    // 自动相位对齐（本支）：新增 `src/domain/phase_align_auto.rs` ⇒ 54 → 55（该文件带 `reason` 键，摘要同批重钉）。
    // stdio provider 接线（本支）：新增 `src/song_overview_provider.rs` 与
    // `src/phase_align_auto_provider.rs`（自 yeban-app 迁入）⇒ 55 → 57（两文件都带 `reason` 键，摘要同批重钉）。
    // T-FIX-1145：新增 `src/domain/export_logic.rs` 与 `src/domain/export_als.rs`
    // ⇒ 58 → 60（两文件都**不含** `reason` 键；摘要逐位不变）。
    // T-FIX-2004726：新增 `src/domain/render_task.rs`（该文件带 `reason` 键；该提交未改分母断言）。
    // ⭐ T-FIX-563：新增 `src/domain/name_refs.rs`（带 `reason` 键）⇒ 断言 60 → 61，但真值已是 62
    // （上次摘要钉亦以 61 文件计，滞后一名）。
    // ⭐ T-FIX-2005347（本支）：分母对齐真值 62；reason 数 385 → 395、规范行数 1773 → 1831、摘要同批重钉。
    // ⭐ T-FIX-2006322（本支）：新增 `src/domain/export_musicxml.rs` 与
    // `src/domain/import_musicxml.rs` ⇒ 62 → 64（两文件均不含 `reason`
    // 键；摘要逐位不变）。
    // ⭐ T-FIX-2006632（本支）：新增 `src/dispatch_timing.rs` ⇒ 64 → 65（该文件不含
    // `reason` 键；摘要逐位不变）。
    assert_eq!(files.len(), 65, "生产区 `.rs` 文件数（规范形式的分母之一）");
    let canonical = reason_surface(&files);
    let digest = yeban_model::AssetHash::of_bytes(canonical.as_bytes())
        .as_str()
        .to_owned();

    // ① 已知绿：真源码的规范文本必须等于冻结的字面摘要。
    assert_eq!(
        digest, FROZEN_REASON_SURFACE_SHA256,
        "`reason` 面的规范文本摘要漂移了（改判据前先把新摘要写进常量**和**文档表）"
    );
    // ② 两方向之二：本文件的**文档表**必须包含同一个字面摘要。
    let own_source = include_str!("fault_vocabulary.rs");
    assert!(
        own_source.contains(FROZEN_REASON_SURFACE_SHA256),
        "文档表里没有这个摘要（表与代码各说各话）"
    );
    // ③ 已知绿（幂等）：同一份文本算两次必须相同。
    assert_eq!(
        digest,
        yeban_model::AssetHash::of_bytes(canonical.as_bytes()).as_str()
    );
    // ④ 已知红（1 个字符）：摘要必须变。
    let mut flipped = canonical.clone();
    flipped.replace_range(0..1, "X");
    assert_ne!(flipped, canonical, "翻转必须真的改了文本");
    assert_ne!(
        digest,
        yeban_model::AssetHash::of_bytes(flipped.as_bytes()).as_str(),
        "摘要对 1 个字符的改动必须敏感"
    );
    // ⑤ 已知红（键序）：交换一个真实存在的三行块 ⇒ 摘要必须变。
    let swapped = canonical.replacen(
        "  field\n  value\n  reason\n",
        "  value\n  field\n  reason\n",
        1,
    );
    assert_ne!(
        swapped, canonical,
        "规范文本里必须真有那个可交换的三行块（否则这条自证是空的）"
    );
    assert_ne!(
        digest,
        yeban_model::AssetHash::of_bytes(swapped.as_bytes()).as_str(),
        "摘要必须对**键序**敏感（语义表抓不到的那一位）"
    );
    // ⑥ 规范形式的两个规模读数。
    assert_eq!(
        canonical
            .lines()
            .filter(|line| !line.starts_with("  "))
            .count(),
        REASON_SURFACE_REASONS,
        "reason 数"
    );
    assert_eq!(canonical.lines().count(), REASON_SURFACE_LINES, "规范行数");
}

/// **R94：三个扫描器都跳过"注释区间"与"字符串内部"**。
///
/// 为什么需要它：原来三个扫描器只跳过"整行以 `//` 开头"，因此
/// ① 行尾注释里的引文、② 字符串字面量里的 `"reason": "x"` 都会被**当成真站点**。
/// 本判据先喂**合成样本**（已知红／已知绿），再回读真源码的两个规模读数。
///
/// 注入（实测红）：把 `is_skipped` 的判断删掉 ⇒ 合成样本读出 `fakeInString`/`fakeInComment`，红。
#[test]
fn the_reason_scanners_skip_comments_and_string_intervals() {
    // ⭐ R94 的两个已知红形态都在这一份样本里：行尾注释 ＋ 字符串字面量。
    let sample = "fn f() {\n    // 文档里写 \"reason\": \"fakeInComment\",\n    \
                  let s = \"示例: \\\"reason\\\": \\\"fakeInString\\\"\";\n    \
                  let data = serde_json::json!({ \"reason\": \"realOne\" });\n}\n";
    let consts = BTreeMap::new();
    let scanned = reasons_in("<sample>", sample, &consts);
    assert!(
        scanned.rejected.is_empty(),
        "合成样本里的 reason 都落在字符集内, ⛔ 不该有被拒的: {:?}",
        scanned.rejected
    );
    let found = scanned.accepted;
    assert_eq!(
        found.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["realOne"],
        "只有真站点该被读到（注释与字符串里的引文必须跳过）"
    );
    let payloads = reason_payloads(sample, &consts);
    assert_eq!(payloads.len(), 1, "载荷扫描器同样只该看到一个 reason");
    assert!(payloads.contains_key("realOne"));
    let surface = reason_surface_in(sample, &consts);
    assert_eq!(surface.len(), 1, "规范形式同理");
    assert_eq!(surface[0].0, "realOne");

    // 已知绿：区间掩码**不改变**真源码的读数（规模与内容都必须一致）。
    let files = read_rust_sources(&[manifest_dir().join("src")]);
    let canonical = reason_surface(&files);
    assert_eq!(
        canonical
            .lines()
            .filter(|line| !line.starts_with("  "))
            .count(),
        REASON_SURFACE_REASONS,
        "reason 数不得因为掩码而变"
    );
    assert_eq!(
        canonical.lines().count(),
        REASON_SURFACE_LINES,
        "规范行数不得变"
    );
    assert_eq!(
        yeban_model::AssetHash::of_bytes(canonical.as_bytes()).as_str(),
        FROZEN_REASON_SURFACE_SHA256,
        "加入区间掩码后摘要必须**逐位不变**（否则就是掩码改变了口径）"
    );
}

/// #340 已知形状的**全量自证**：旧扫描器只认 `"reason": "字面量"`，本判据把
/// 变量 / `format!` / 常量 / `map.insert`（两种） / `]=` / `]==` / `=>` / `Value::from` / 参数名逐个喂给它。
///
/// 已知红（实测）：把 [`reason_occurrences`] 换回旧实现 ⇒
/// `local_two` / `REASON_CONST` / `either` / `map.insert` 等读不到，本判据红。
/// 已知红（实测）：把 `resolve_reason_ident` 的常量分支删掉 ⇒ `constThree` 变
/// `Dynamic`，本判据红。
#[test]
fn the_reason_site_scanner_classifies_every_known_shape() {
    let sample = "const REASON_CONST: &str = \"constThree\";\n\
fn f(flag: bool) {\n\
    let local_two = \"localTwo\";\n\
    let either = if flag { \"branchA\" } else { \"branchB\" };\n\
    let dynamic = pick();\n\
    let _ = serde_json::json!({ \"reason\": \"literalOne\" });\n\
    map.insert(\"reason\".to_owned(), Value::from(\"mapFour\"));\n\
    map.insert(\"reason\", \"fromInsertBare\");\n\
    obj[\"reason\"] = Value::from(\"fromIndexAssign\");\n\
    let _ = obj[\"reason\"] == \"literal\";\n\
    let _ = match key { \"reason\" => Value::from(arg), _ => Value::Null };\n\
    let _ = serde_json::json!({ \"reason\": local_two });\n\
    let _ = serde_json::json!({ \"reason\": REASON_CONST });\n\
    let _ = serde_json::json!({ \"reason\": either });\n\
    let _ = serde_json::json!({ \"reason\": dynamic });\n\
    let _ = serde_json::json!({ \"reason\": format!(\"{prefix}Suffix\") });\n\
    param(\"reason\", \"string\", true, \"说明\");\n\
}\n";
    let consts = string_constants(&[("<sample>".to_owned(), sample.to_owned())]);
    assert_eq!(
        consts.get("REASON_CONST").map(String::as_str),
        Some("constThree"),
        "常量解析器必须真的读到 `const NAME: &str = \"...\";`"
    );
    let occurrences = reason_occurrences("<sample>", sample, &consts);
    assert_eq!(occurrences.len(), 12, "样本里恰好 12 次 `\"reason\"` 出现");
    let kind_at = |line: usize| {
        occurrences
            .iter()
            .find(|occurrence| occurrence.line == line)
            .map(|occurrence| occurrence.kind.clone())
    };
    assert_eq!(
        kind_at(6),
        Some(ReasonOccurrenceKind::Literal("literalOne".to_owned()))
    );
    assert_eq!(
        kind_at(7),
        Some(ReasonOccurrenceKind::Literal("mapFour".to_owned()))
    );
    assert_eq!(
        kind_at(8),
        Some(ReasonOccurrenceKind::Literal("fromInsertBare".to_owned()))
    );
    assert_eq!(
        kind_at(9),
        Some(ReasonOccurrenceKind::Literal("fromIndexAssign".to_owned()))
    );
    assert!(
        matches!(kind_at(10), Some(ReasonOccurrenceKind::ArgumentName(_))),
        "obj[\"reason\"] == ... 判定必须归到 ArgumentName (line 410 ]== 穿透到 ] 分支)"
    );
    assert!(
        matches!(kind_at(11), Some(ReasonOccurrenceKind::ArgumentName(_))),
        "\"reason\" => ... match 模式匹配必须归到 ArgumentName (line 394 => 分支)"
    );
    assert_eq!(
        kind_at(12),
        Some(ReasonOccurrenceKind::Resolved(vec!["localTwo".to_owned()]))
    );
    assert_eq!(
        kind_at(13),
        Some(ReasonOccurrenceKind::Literal("constThree".to_owned()))
    );
    assert_eq!(
        kind_at(14),
        Some(ReasonOccurrenceKind::Resolved(vec![
            "branchA".to_owned(),
            "branchB".to_owned()
        ]))
    );
    assert_eq!(
        kind_at(15),
        Some(ReasonOccurrenceKind::Dynamic("dynamic".to_owned()))
    );
    assert_eq!(
        kind_at(16),
        Some(ReasonOccurrenceKind::Dynamic(
            "format!(\"{prefix}Suffix\")".to_owned()
        ))
    );
    assert!(
        matches!(kind_at(17), Some(ReasonOccurrenceKind::ArgumentName(_))),
        "参数名 `reason` 必须归到 ArgumentName, ⛔ 不是故障词"
    );

    // 判据侧的读数：可分类的值真的进了词表；看不见的值**没有**被编造。
    let scanned = reasons_in("<sample>", sample, &consts);
    assert_eq!(
        scanned.accepted,
        [
            "branchA",
            "branchB",
            "constThree",
            "fromIndexAssign",
            "fromInsertBare",
            "literalOne",
            "localTwo",
            "mapFour"
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>(),
        "可解析的值必须全部进词表"
    );
    assert!(
        !scanned.accepted.contains("dynamic")
            && !scanned.accepted.contains("Suffix")
            && !scanned.accepted.contains("literal")
            && !scanned.accepted.contains("arg"),
        "运行时拼接的值与参数名 ⛔ 不许被当成字面量"
    );
}

/// #340 的**牙齿**：一个旧扫描器看不见、新扫描器也归类不了的站点必须**红**。
///
/// 覆盖双重防线：
/// 1. 未登记的动态站点（`{ "reason": pick_reason() }`，归为 `Dynamic`），必须报"没有登记"并点名 file:line；
/// 2. 真正的 `Unclassified` 站点（由 [`reason_occurrences`] 两个未分类分支构造）：
///    - 分支 (a)（line 404）：`.to_owned()` 后面未接逗号（如 `let key = "reason".to_owned();`）；
///    - 分支 (b)（line 419）：其它未知语法（如 `let matched = key == "reason" && ready;`）。
///
///    这两类站点 `values()` 必须为空（不污染词表），且 [`unexplained_reason_sites`] 必须点名
///    file:line 并报"无法归类 `\"reason\"` 站点（<行上下文>）"。
#[test]
fn an_unclassifiable_reason_site_is_red_naming_file_and_line() {
    // 1. 未登记的动态站点（Dynamic 分支）
    let dynamic_sample =
        "fn f() {\n    let data = serde_json::json!({ \"reason\": pick_reason() });\n}\n";
    let dynamic_occurrences = reason_occurrences(
        "crates/yeban-mcp/src/domain/example.rs",
        dynamic_sample,
        &BTreeMap::new(),
    );
    assert_eq!(dynamic_occurrences.len(), 1);
    assert_eq!(dynamic_occurrences[0].line, 2);
    assert!(
        matches!(&dynamic_occurrences[0].kind, ReasonOccurrenceKind::Dynamic(expr) if expr == "pick_reason()"),
        "带有 `:` 但非常量的动态站点必须归类为 Dynamic: {:?}",
        dynamic_occurrences[0].kind
    );
    assert!(
        dynamic_occurrences[0].kind.values().is_empty(),
        "动态站点的 values() 必须为空"
    );
    let dynamic_failures = unexplained_reason_sites(&dynamic_occurrences);
    assert!(
        dynamic_failures.iter().any(|failure| {
            failure.contains("domain/example.rs:2")
                && failure.contains("没有登记")
                && failure.contains("pick_reason()")
        }),
        "未登记的动态站点必须**带 file:line 与'没有登记'**变红: {dynamic_failures:?}"
    );

    // 2. 真正无法归类的站点 分支 (a)：.to_owned() 后面不是逗号
    let unclassified_branch_a_sample = "fn f() {\n    let key = \"reason\".to_owned();\n}\n";
    let occurrences_a = reason_occurrences(
        "crates/yeban-mcp/src/domain/example.rs",
        unclassified_branch_a_sample,
        &BTreeMap::new(),
    );
    assert_eq!(occurrences_a.len(), 1);
    assert_eq!(occurrences_a[0].line, 2);
    assert_eq!(
        occurrences_a[0].kind,
        ReasonOccurrenceKind::Unclassified("let key = \"reason\".to_owned();".to_owned())
    );
    assert!(
        occurrences_a[0].kind.values().is_empty(),
        "无法归类的站点 values() 必须为空"
    );
    let failures_a = unexplained_reason_sites(&occurrences_a);
    let expected_failure_a =
        "domain/example.rs:2 无法归类 `\"reason\"` 站点（let key = \"reason\".to_owned();）";
    assert!(
        failures_a
            .iter()
            .any(|failure| failure == expected_failure_a),
        ".to_owned() 未接逗号的未分类站点必须生成点名 file:line 的红条 `{expected_failure_a}`: {failures_a:?}"
    );

    // 3. 真正无法归类的站点 分支 (b)：后面是其它未知 token（例如 &&）
    let unclassified_branch_b_sample =
        "fn f(key: &str, ready: bool) {\n    let matched = key == \"reason\" && ready;\n}\n";
    let occurrences_b = reason_occurrences(
        "crates/yeban-mcp/src/domain/example.rs",
        unclassified_branch_b_sample,
        &BTreeMap::new(),
    );
    assert_eq!(occurrences_b.len(), 1);
    assert_eq!(occurrences_b[0].line, 2);
    assert_eq!(
        occurrences_b[0].kind,
        ReasonOccurrenceKind::Unclassified("let matched = key == \"reason\" && ready;".to_owned())
    );
    assert!(
        occurrences_b[0].kind.values().is_empty(),
        "无法归类的站点 values() 必须为空"
    );
    let failures_b = unexplained_reason_sites(&occurrences_b);
    let expected_failure_b = "domain/example.rs:2 无法归类 `\"reason\"` 站点（let matched = key == \"reason\" && ready;）";
    assert!(
        failures_b
            .iter()
            .any(|failure| failure == expected_failure_b),
        "其它未知语法的未分类站点必须生成点名 file:line 的红条 `{expected_failure_b}`: {failures_b:?}"
    );
}

/// 针对 #340 遗留的覆盖面缺口：自证 `ReasonOccurrenceKind::Unclassified` 的两个分支，
/// 以及所有关键语法分支（`=>`、裸 `insert`、`]=`、`]==`）。
#[test]
fn unclassified_reason_sites_and_all_key_syntaxes_are_covered() {
    let sample = "fn syntax_coverage() {\n\
    let to_owned_standalone = \"reason\".to_owned();\n\
    let other_token = key == \"reason\" && ready;\n\
    let _ = match key { \"reason\" => Value::from(arg), _ => Value::Null };\n\
    map.insert(\"reason\", \"fromInsertBare\");\n\
    obj[\"reason\"] = Value::from(\"fromIndexAssign\");\n\
    let _ = obj[\"reason\"] == \"literal\";\n\
}\n";
    let consts = BTreeMap::new();
    let occurrences = reason_occurrences("crates/yeban-mcp/src/domain/example.rs", sample, &consts);
    assert_eq!(occurrences.len(), 6, "覆盖 6 种边界语法的 6 处 reason 出现");

    // 1. .to_owned() 后面不是逗号 -> Unclassified
    assert_eq!(
        occurrences[0].kind,
        ReasonOccurrenceKind::Unclassified(
            "let to_owned_standalone = \"reason\".to_owned();".to_owned()
        )
    );
    assert!(occurrences[0].kind.values().is_empty());

    // 2. 其它非已知 token（&&） -> Unclassified
    assert_eq!(
        occurrences[1].kind,
        ReasonOccurrenceKind::Unclassified(
            "let other_token = key == \"reason\" && ready;".to_owned()
        )
    );
    assert!(occurrences[1].kind.values().is_empty());

    // 3. => match 分支 -> ArgumentName
    assert_eq!(
        occurrences[2].kind,
        ReasonOccurrenceKind::ArgumentName(
            "let _ = match key { \"reason\" => Value::from(arg), _ => Value::Null };".to_owned()
        )
    );
    assert!(occurrences[2].kind.values().is_empty());

    // 4. insert("reason", ...) -> Literal
    assert_eq!(
        occurrences[3].kind,
        ReasonOccurrenceKind::Literal("fromInsertBare".to_owned())
    );
    assert_eq!(
        occurrences[3].kind.values(),
        vec!["fromInsertBare".to_owned()]
    );

    // 5. obj["reason"] = ... -> Literal
    assert_eq!(
        occurrences[4].kind,
        ReasonOccurrenceKind::Literal("fromIndexAssign".to_owned())
    );
    assert_eq!(
        occurrences[4].kind.values(),
        vec!["fromIndexAssign".to_owned()]
    );

    // 6. obj["reason"] == ... -> ArgumentName
    assert_eq!(
        occurrences[5].kind,
        ReasonOccurrenceKind::ArgumentName("let _ = obj[\"reason\"] == \"literal\";".to_owned())
    );
    assert!(occurrences[5].kind.values().is_empty());

    // 两个 Unclassified 站点经 unexplained_reason_sites 均精确变红
    let failures = unexplained_reason_sites(&occurrences[0..2]);
    let expected_failure_1 = "domain/example.rs:2 无法归类 `\"reason\"` 站点（let to_owned_standalone = \"reason\".to_owned();）";
    let expected_failure_2 = "domain/example.rs:3 无法归类 `\"reason\"` 站点（let other_token = key == \"reason\" && ready;）";
    assert!(
        failures.iter().any(|f| f == expected_failure_1),
        "分支 1 必须精确生成'无法归类'报错: {failures:?}"
    );
    assert!(
        failures.iter().any(|f| f == expected_failure_2),
        "分支 2 必须精确生成'无法归类'报错: {failures:?}"
    );
}

/// #340 的反向自证：换上**字面量**的新 reason 仍然必须被词表判据抓住。
#[test]
fn a_reason_outside_the_frozen_set_is_still_a_violation() {
    let sample =
        "fn f() {\n    let _ = serde_json::json!({ \"reason\": \"notFrozenAnywhere\" });\n}\n";
    let scanned = reasons_in("<sample>", sample, &BTreeMap::new());
    assert!(scanned.rejected.is_empty());
    let golden: BTreeSet<String> = GOLDEN_REASONS
        .iter()
        .map(|reason| (*reason).to_owned())
        .collect();
    let added: Vec<&str> = scanned
        .accepted
        .difference(&golden)
        .map(String::as_str)
        .collect();
    assert_eq!(
        added,
        vec!["notFrozenAnywhere"],
        "冻结集之外的字面量必须被报成新增（这条判据证明词表比较没有失灵）"
    );
}

/// #340 的**站点普查**：生产区每一次 `"reason"` 出现都必须可分类，
/// 或逐条登记在三张显式表（[`EXEMPT_DYNAMIC_REASON_SITES`] /
/// [`REASON_ARGUMENT_NAME_USES`] / [`EXEMPT_UNCLASSIFIED_REASON_SITES`]）里。
///
/// 为什么这是 #340 的核心：旧扫描器在"值不是字面量"时**什么都不说** ——
/// 它不报错、不计数、不列清单，于是词表绿在一个它没看见的站台上。
/// 本判据让"看不见"必须**有人签字**：新站点 ⇒ 红并点名 file:line；
/// 旧登记项消失 ⇒ 红（陈旧豁免）。
///
/// 注入（实测红）：在 `automation.rs` 的生产区里加
/// `json!({ "reason": dynamic_reason })`（`dynamic_reason` 来自 `String::from(...)`）⇒
/// 旧守卫 6/6 全绿；本判据红并点名 `domain/automation.rs:855`。
#[test]
fn every_reason_occurrence_is_classified_or_explicitly_registered() {
    let files = read_rust_sources(&[manifest_dir().join("src")]);
    assert!(!files.is_empty(), "必须真的读到源码");
    let consts = string_constants(&files);
    let mut occurrences = Vec::new();
    for (path, text) in &files {
        occurrences.extend(reason_occurrences(path, &production_region(text), &consts));
    }

    // 先把"看不见的站点"变成失败读数（带 file:line），再报规模 —— 顺序很重要：
    // 只报计数的话，新站点的位置还得二次搜索。
    let failures = unexplained_reason_sites(&occurrences);
    assert!(
        failures.is_empty(),
        "站点分类失败（新站点必须可分类或**逐条**登记）:\n{}",
        failures.join("\n")
    );

    let literal = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::Literal(_)))
        .count();
    let resolved = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::Resolved(_)))
        .count();
    let dynamic = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::Dynamic(_)))
        .count();
    let propagated = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::Propagated(..)))
        .count();
    let argument = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::ArgumentName(_)))
        .count();
    let unclassified = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::Unclassified(_)))
        .count();

    let registered_unclassified: usize = EXEMPT_UNCLASSIFIED_REASON_SITES
        .iter()
        .map(|entry| entry.occurrences)
        .sum();
    assert_eq!(
        unclassified, registered_unclassified,
        "`Unclassified` 只能包含逐条登记并精确匹配的站点（上面已经逐条点名）"
    );
    assert_eq!(
        literal + resolved + dynamic + propagated,
        REASON_KEY_SITES_TOTAL,
        "`\"reason\"` **键站点**数（值键 + insert/索引赋值）"
    );
    assert_eq!(
        argument, REASON_ARGUMENT_NAME_TOTAL,
        "`\"reason\"` **参数名**出现数"
    );
    assert_eq!(
        literal + resolved + dynamic + propagated + argument + unclassified,
        REASON_OCCURRENCES_TOTAL,
        "`\"reason\"` 总出现数（键站点 + 参数名 + 未分类）"
    );
    assert_eq!(
        literal, REASON_LITERAL_SITES_TOTAL,
        "字面量值站点数（直接字面量或 `Value::from(\"…\")`）"
    );
    assert_eq!(
        resolved, REASON_RESOLVED_SITES_TOTAL,
        "可解析 `let` 站点数（`let reason = ...`）"
    );
    assert_eq!(dynamic, REASON_DYNAMIC_SITES_TOTAL, "已登记的运行时站点数");
    assert_eq!(
        propagated, REASON_PROPAGATED_SITES_TOTAL,
        "由**调用点**传播出值的站点数（⛔ 不是盲区, 见 `PROPAGATED_REASON_SITES`）"
    );
}

/// ⭐ **传播表自身的牙**：逐条核对 [`PROPAGATED_REASON_SITES`] 的四个读数
/// （声明唯一 ＋ 最后一个形参是 `reason: &str` ＋ 全 crate 调用点数 ＋ 每个调用点的
/// 最后一个实参都是**字符串字面量** ＋ 由此折出的值集合与登记表逐位相等）。
///
/// 为什么单独立一条：站点普查只核对**站点数** —— 调用点的最后一个实参一旦从字面量
/// 变成变量，扫描器会**退回** `Dynamic`，普查只能报"未登记的动态站点"（**结果**红）。
/// 本条报的是**原因**：点名哪一个辅助函数的哪一个调用点不再可传播。
#[test]
fn the_propagated_reason_sites_publish_their_call_site_literals() {
    let files = read_rust_sources(&[manifest_dir().join("src")]);
    for entry in PROPAGATED_REASON_SITES {
        let mut declared: Vec<(&String, &String)> = Vec::new();
        for (path, text) in &files {
            if function_parameters(&production_region(text), entry.helper).is_some() {
                declared.push((path, text));
            }
        }
        let locations: Vec<String> = declared
            .iter()
            .map(|(path, _text)| relative_to_src(path))
            .collect();
        assert_eq!(
            declared.len(),
            1,
            "`{}` 的声明应当**恰好一处**（实测 {locations:?}）；两处同名 ⇒ 传播按名字取值会串味",
            entry.helper
        );
        let (path, text) = declared[0];
        let production = production_region(text);
        let params = function_parameters(&production, entry.helper).expect("上面已经筛出声明");
        let last_parameter = split_top_level_arguments(params)
            .last()
            .copied()
            .unwrap_or_default();
        assert_eq!(
            normalize_expr(last_parameter),
            "reason: &str",
            "`{path}` 里 `{}` 的最后一个形参必须是 `reason: &str`（传播按**位置**取实参）",
            entry.helper
        );

        let mut sites: Vec<(String, HelperCallSite)> = Vec::new();
        for (call_path, call_text) in &files {
            let region = production_region(call_text);
            for site in helper_call_sites(&region, entry.helper) {
                sites.push((relative_to_src(call_path), site));
            }
        }
        assert_eq!(
            sites.len(),
            entry.call_sites,
            "`{}` 的调用点数与登记表不一致（登记 {}, 实测 {}）",
            entry.helper,
            entry.call_sites,
            sites.len()
        );
        let not_literal: Vec<String> = sites
            .iter()
            .filter(|(_file, site)| site.literal.is_none())
            .map(|(file, site)| {
                format!("{}:{} 的最后一个实参 `{}`", file, site.line, site.argument)
            })
            .collect();
        assert!(
            not_literal.is_empty(),
            "`{}` 有调用点的最后一个实参**不是**字符串字面量, 传播因此失效: {not_literal:?}",
            entry.helper
        );
        let mut values: Vec<String> = sites
            .iter()
            .filter_map(|(_file, site)| site.literal.clone())
            .map(|value| format!("{value}{}", entry.suffix))
            .collect();
        values.sort();
        values.dedup();
        assert_eq!(
            values, entry.literals,
            "`{}`（后缀 `{}`）传播出来的词表与登记表不一致",
            entry.helper, entry.suffix
        );
        for value in entry.literals {
            assert!(
                GOLDEN_REASONS.iter().any(|reason| reason == value),
                "传播出来的 `{value}` 没有登记进 `GOLDEN_REASONS`"
            );
        }
    }
}

/// 冻结表机械读数（忽略测试，不参与门禁）：
/// `cargo test -p yeban-mcp --test fault_vocabulary -- --ignored --nocapture print_fault_vocabulary_metrics`
#[test]
#[ignore = "regeneration aid: print frozen-table metrics"]
fn print_fault_vocabulary_metrics() {
    let files = read_rust_sources(&[manifest_dir().join("src")]);
    let consts = string_constants(&files);
    let mut reasons = BTreeSet::new();
    let mut payloads: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut occurrences = Vec::new();
    for (path, text) in &files {
        let production = production_region(text);
        reasons.extend(reasons_in(path, &production, &consts).accepted);
        for (reason, keys) in reason_payloads(&production, &consts) {
            payloads.entry(reason).or_default().extend(keys);
        }
        occurrences.extend(reason_occurrences(path, &production, &consts));
    }
    let canonical = reason_surface(&files);
    let literal = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::Literal(_)))
        .count();
    let resolved = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::Resolved(_)))
        .count();
    let dynamic = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::Dynamic(_)))
        .count();
    let propagated = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::Propagated(..)))
        .count();
    let argument = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::ArgumentName(_)))
        .count();
    let unclassified = occurrences
        .iter()
        .filter(|occurrence| matches!(occurrence.kind, ReasonOccurrenceKind::Unclassified(_)))
        .count();
    println!("METRIC files={}", files.len());
    println!(
        "METRIC reasons={} accepted={} canonical={} lines={} digest={}",
        reasons.len(),
        reasons.len(),
        canonical
            .lines()
            .filter(|line| !line.starts_with("  "))
            .count(),
        canonical.lines().count(),
        yeban_model::AssetHash::of_bytes(canonical.as_bytes()).as_str()
    );
    println!(
        "METRIC occurrences={} literal={} resolved={} dynamic={} propagated={} argument={} unclassified={}",
        occurrences.len(),
        literal,
        resolved,
        dynamic,
        propagated,
        argument,
        unclassified
    );
    println!(
        "REASONS_JSON={}",
        serde_json::to_string(&reasons).expect("serialize reasons")
    );
    println!(
        "PAYLOADS_JSON={}",
        serde_json::to_string(&payloads).expect("serialize payloads")
    );
}
