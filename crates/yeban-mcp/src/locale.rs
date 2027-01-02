//! MCP locale 选择面（T-FIX-2020447）。
//!
//! 选择面是进程环境变量 `YEBAN_LOCALE`（启动时解析一次），不是
//! initialize 工具参数：MCP 服务一进程一会话，语言是部署配置而非
//! 逐调用参数；给 62 个工具 schema 各加 locale 参数只会制造不一致
//! 的会话语言。生效语言在 `initialize` 回显。
//!
//! 支持集合与 app 九语对齐（`crates/yeban-app/src/cli.rs` 的
//! `Language::ALL`：zh-CN 默认、en-US、fr-FR、es-ES、pt-BR、ja-JP、
//! ko-KR、ru-RU、de-DE，另接受 zh/en/fr/es/pt/ja/ko/ru/de 别名）。
//! app 的 PO 词表住在 yeban-app（GUI 栈）内，本 crate 按依赖方向
//! 门禁不得依赖 yeban-app，且词表是 UI 文案而非 MCP 错误文案，
//! 因此这里维护一份 MCP 自己的小目录；未覆盖的文案清单见回执与
//! 跟踪 issue，不得假称全覆盖。
//!
//! 无效取值响亮拒绝并列支持集合，绝不静默忽略；未设时默认 zh-CN，
//! 保持既有默认行为。

/// 环境变量名（唯一选择面）。
pub const LOCALE_ENV: &str = "YEBAN_LOCALE";

/// MCP 会话语言（顺序与 app `Language::ALL` 一致，默认在前）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Locale {
    /// 简体中文（默认；未设 `YEBAN_LOCALE` 时的既有行为）。
    #[default]
    ZhCn,
    /// English (US).
    EnUs,
    /// Français.
    FrFr,
    /// Español.
    EsEs,
    /// Português (Brasil).
    PtBr,
    /// 日本語.
    JaJp,
    /// 한국어.
    KoKr,
    /// Русский.
    RuRu,
    /// Deutsch.
    DeDe,
}

impl Locale {
    /// 全部支持语言（默认在前）。
    pub const ALL: [Self; 9] = [
        Self::ZhCn,
        Self::EnUs,
        Self::FrFr,
        Self::EsEs,
        Self::PtBr,
        Self::JaJp,
        Self::KoKr,
        Self::RuRu,
        Self::DeDe,
    ];

    /// 规范代码（与 app `Language::name` 逐字一致）。
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
            Self::FrFr => "fr-FR",
            Self::EsEs => "es-ES",
            Self::PtBr => "pt-BR",
            Self::JaJp => "ja-JP",
            Self::KoKr => "ko-KR",
            Self::RuRu => "ru-RU",
            Self::DeDe => "de-DE",
        }
    }

    /// 短别名（与 app `Language::aliases` 一致）。
    #[must_use]
    pub const fn alias(self) -> &'static str {
        match self {
            Self::ZhCn => "zh",
            Self::EnUs => "en",
            Self::FrFr => "fr",
            Self::EsEs => "es",
            Self::PtBr => "pt",
            Self::JaJp => "ja",
            Self::KoKr => "ko",
            Self::RuRu => "ru",
            Self::DeDe => "de",
        }
    }

    /// 全部规范代码（`initialize` 回显与拒绝信息共用同一来源）。
    #[must_use]
    pub fn supported_codes() -> Vec<&'static str> {
        Self::ALL.iter().map(|locale| locale.code()).collect()
    }

    /// 解析一个字面值：规范代码或别名，大小写不敏感，`_` 视同 `-`
    /// （兼容 `zh_CN` 写法），首尾空白忽略。未知取值返回 `None`。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().replace('_', "-").to_ascii_lowercase();
        Self::ALL.into_iter().find(|locale| {
            locale.code().to_ascii_lowercase() == normalized || locale.alias() == normalized
        })
    }

    /// 从环境变量原始值解析：`None`（未设）⇒ 默认 zh-CN；
    /// `Some(无效)`（含空串）⇒ `Err(响亮拒绝信息，列支持集合)`。
    pub fn from_env_value(value: Option<&str>) -> Result<Self, String> {
        match value {
            None => Ok(Self::default()),
            Some(raw) => Self::parse(raw).ok_or_else(|| invalid_locale_message(raw)),
        }
    }

    /// 读进程环境 `YEBAN_LOCALE` 并解析（同 [`Self::from_env_value`]）。
    pub fn from_env() -> Result<Self, String> {
        Self::from_env_value(std::env::var(LOCALE_ENV).ok().as_deref())
    }

    /// 取一条目录文案并按顺序替换 `{}` 占位。
    #[must_use]
    pub fn render(self, msg: Msg, args: &[&str]) -> String {
        let template = msg.text(self);
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        let mut index = 0usize;
        while let Some(pos) = rest.find("{}") {
            out.push_str(&rest[..pos]);
            match args.get(index) {
                Some(arg) => out.push_str(arg),
                None => out.push_str("{}"),
            }
            index += 1;
            rest = &rest[pos + 2..];
        }
        out.push_str(rest);
        out
    }

    /// 一位小数 dB 数值按 locale 格式：fr/es/pt/ru/de 用逗号小数点，
    /// 其余用点；`signed` 时恒带符号。单位由文案模板携带（ru 用 дБ）。
    #[must_use]
    pub fn format_db(self, value: f64, signed: bool) -> String {
        let text = if signed {
            format!("{value:+.1}")
        } else {
            format!("{value:.1}")
        };
        match self {
            Self::FrFr | Self::EsEs | Self::PtBr | Self::RuRu | Self::DeDe => {
                text.replace('.', ",")
            }
            Self::ZhCn | Self::EnUs | Self::JaJp | Self::KoKr => text,
        }
    }
}

/// 回显上限（字符数）：超长原值只回显前这么多字符并加省略标记，
/// 避免无界原值两次灌满 stderr（T-FIX-2020939）。
const ECHO_MAX_CHARS: usize = 64;

/// 把用户给的无效原值净化成可安全回显到 stderr 的形式：截断到
/// [`ECHO_MAX_CHARS`] 字符（超出加 `…`），控制字符（含 ANSI 转义的
/// ESC、换行、回车）、双向/零宽格式字符与反引号一律转义为可见的
/// `\u{...}` / `\n` 等字面形式，不让原值着色终端或伪造日志行。
/// 双语两处回显共用这一次净化的结果，不各写一份。
fn sanitized_echo(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars();
    for ch in chars.by_ref().take(ECHO_MAX_CHARS) {
        if ch == '`' {
            out.push_str("\\`");
        } else if ch.is_control()
            || matches!(
                ch,
                '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{feff}'
            )
        {
            out.extend(ch.escape_debug());
        } else {
            out.push(ch);
        }
    }
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// 无效 locale 的拒绝信息（语言未知，故中英双语；列全部支持集合）。
/// 原值经 [`sanitized_echo`] 净化后在双语两处回显同一份结果。
#[must_use]
pub fn invalid_locale_message(raw: &str) -> String {
    let echo = sanitized_echo(raw);
    let codes = Locale::supported_codes().join(", ");
    let aliases = Locale::ALL
        .iter()
        .map(|locale| locale.alias())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "invalid {LOCALE_ENV} `{echo}`: supported locales are {codes} (aliases {aliases}); \
         unset {LOCALE_ENV} for the default zh-CN. \
         无效的 {LOCALE_ENV} `{echo}`：支持的语言为 {codes}（别名 {aliases}）；不设 {LOCALE_ENV} 时默认 zh-CN。"
    )
}

/// MCP 文案目录键。覆盖面：`yeban_move_track` 三形
/// （单轨 / `moves` 批量 / `trackOrder`）的错误消息与提示、空数组类
/// （`moves` 空、`yeban_export_stems` 的 `trackIds` 空及其同参类型
/// 错误；T-FIX-2020563 续补 `ops` 与 ops 批量 id、`points`、
/// `placement.placementIds`、`categories`、`onsets` 的空数组与同参
/// 类型错误）、共享引用解析层 `domain/name_refs.rs` 的 track/clip/
/// section 引用错误与提示（T-FIX-2020661）、`initialize`
/// instructions、恢复层 expected/nextStep.action 英文残留与轨延时/调律越界 detail（T-FIX-2020902）、pendingRenders 三语境 note 与 close 丢弃/pending 警告（T-FIX-2021146）。其余工具文案与 tools/list
/// 描述未覆盖，见跟踪 issue ISS-MY9ZQ5B1-D2583A，不得假称全覆盖。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Msg {
    /// initialize instructions 全文。
    InitializeInstructions,
    /// 三形互斥。
    MoveFormsExclusive,
    /// 三形互斥 nextStep（模板可直放）。
    MoveFormsExclusiveNextStep,
    /// 三形互斥 nextStep（模板含占位符）。
    MoveFormsExclusivePlaceholderNextStep,
    /// `moves` 不是非空数组。
    MovesNotArray,
    /// `moves` 空数组。
    MovesEmpty,
    /// `moves[idx]` 不是对象。
    MovesItemNotObject,
    /// `moves[idx].trackIndex` 不是非负整数。
    MovesTrackIndexInvalid,
    /// `moves[idx].trackIndex` 超出 usize。
    MovesTrackIndexTooLarge,
    /// `moves[idx].trackIndex` 越界。
    MovesTrackIndexOutOfBounds,
    /// trackIndex 顺序解析提示。
    MovesTrackIndexHint,
    /// 并存 track 引用冲突。
    TrackRefConflict,
    /// track 引用冲突提示。
    TrackRefConflictHint,
    /// `moves[idx].newIndex` 缺失或非法。
    MovesNewIndexRequired,
    /// `moves[idx].newIndex` 超出 usize。
    MovesNewIndexTooLarge,
    /// 批量移动全部无操作。
    MovesAllNoop,
    /// `trackOrder` 不是数组。
    TrackOrderNotArray,
    /// `trackOrder` 长度不对。
    TrackOrderLength,
    /// `trackOrder[idx]` 不是字符串。
    TrackOrderItemNotString,
    /// 主总线不能移动。
    MasterBusCannotMove,
    /// 主总线提示（单轨形）。
    MasterBusHint,
    /// 轨道不存在。
    TrackDoesNotExist,
    /// 轨道不存在提示（批量形）。
    TrackNotFoundHint,
    /// 轨道不存在提示（trackOrder 形）。
    TrackOrderNotFoundHint,
    /// `trackOrder` 重复轨道。
    DuplicateInTrackOrder,
    /// 重复轨道提示。
    DuplicateHint,
    /// 已是目标顺序。
    TrackOrderAlready,
    /// 单轨 `newIndex` 必填。
    SingleNewIndexRequired,
    /// 单轨 `newIndex` 超出 usize。
    SingleNewIndexTooLarge,
    /// 已在目标位置。
    AlreadyAtTarget,
    /// 目标位置越界。
    TargetOutOfBounds,
    /// 目标位置越界提示。
    TargetOutOfBoundsHint,
    /// 合法位置为空时的「无」。
    NoValidPosition,
    /// 文件夹子树起始位置越界。
    FolderSubtreeOutOfBounds,
    /// 移动会破坏文件夹树顺序。
    TreeOrderBreak,
    /// 树顺序下一步提示。
    TreeOrderNextStep,
    /// trackOrder 含不存在轨道。
    TrackOrderMissingTrack,
    /// 文件夹父轨不在 trackOrder 中。
    TreeParentMissing,
    /// 子轨排在父轨之前。
    TreeChildBeforeParent,
    /// 文件夹子树不连续。
    TreeSubtreeNotContiguous,
    /// moves[] 未知字段。
    UnknownMoveField,
    /// 未知字段下一步提示。
    UnknownMoveFieldNextStep,
    /// `trackIds` 空数组。
    TrackIdsEmpty,
    /// `trackIds` 项不是 ULID 字符串。
    TrackIdsItemNotUlid,
    /// `trackIds` 项不是合法 ULID。
    TrackIdsItemInvalidUlid,
    /// `trackIds` 不是字符串数组。
    TrackIdsNotArray,
    /// `ops` 不是数组。
    OpsNotArray,
    /// `ops` 空数组。
    OpsEmpty,
    /// ops 批量 id 与单条 id 互斥。
    OpsBatchMutuallyExclusive,
    /// ops 批量 id 不是非空数组。
    OpsBatchNotArray,
    /// ops 批量 id 空数组。
    OpsBatchEmpty,
    /// ops 批量 id 超上限。
    OpsBatchTooLarge,
    /// ops 批量 id 项不是字符串。
    OpsBatchEntryNotString,
    /// `points` 不是数组。
    PointsNotArray,
    /// `points` 长度越界（含空）。
    PointsCountOutOfRange,
    /// `placement.placementIds` 不是数组。
    PlacementIdsNotArray,
    /// `placement.placementIds` 空数组。
    PlacementIdsEmpty,
    /// `categories` 不是字符串数组。
    CategoriesNotArray,
    /// `categories` 项不是字符串。
    CategoriesItemNotString,
    /// `categories` 含未知类别。
    CategoriesUnknown,
    /// `categories` 空数组。
    CategoriesEmpty,
    /// `onsets` 缺失。
    OnsetsRequired,
    /// `onsets` 空数组。
    OnsetsEmpty,
    /// 引用 ULID 不是字符串。
    RefUlidNotString,
    /// 引用 ULID 非法。
    RefUlidInvalid,
    /// 引用名字不是字符串。
    RefNameNotString,
    /// 引用名字为空串。
    RefNameEmpty,
    /// 引用序号不是非负整数。
    RefIndexNotNonNegative,
    /// 引用序号超出 usize。
    RefIndexTooLarge,
    /// 缺少音轨寻址。
    MissingTrackRef,
    /// 并存引用指向不同实体。
    RefConflict,
    /// 引用冲突提示。
    RefConflictHint,
    /// 按名无此音轨。
    TrackNotFoundByName,
    /// 按名无此音轨提示。
    TrackNotFoundByNameHint,
    /// 音轨名多命中。
    AmbiguousTrackName,
    /// 音轨名多命中提示。
    AmbiguousTrackNameHint,
    /// trackIndex 越界（引用解析）。
    TrackIndexOutOfBoundsRef,
    /// trackIndex 越界提示（引用解析）。
    TrackIndexOutOfBoundsRefHint,
    /// 按名无此片段。
    ClipNotFoundByName,
    /// 按名无此片段提示。
    ClipNotFoundByNameHint,
    /// 片段名多命中。
    AmbiguousClipName,
    /// 片段名多命中提示。
    AmbiguousClipNameHint,
    /// clipName 不存在且已给 clipId。
    ClipNameNotExistingWithClipId,
    /// clipName 不存在且已给 clipId 提示。
    ClipNameNotExistingWithClipIdHint,
    /// 按名无此段落。
    SectionNotFoundByName,
    /// 按名无此段落提示。
    SectionNotFoundByNameHint,
    /// 段落名多命中。
    AmbiguousSectionName,
    /// 段落名多命中提示。
    AmbiguousSectionNameHint,
    /// error expected：现有实体 id（T-FIX-2020902）。
    ExpectedExistingEntityId,
    /// error expected：stylePreset 值（T-FIX-2020902）。
    ExpectedStylePreset,
    /// error expected：已打开工程（T-FIX-2020902）。
    ExpectedOpenedProject,
    /// error expected：区间内值（T-FIX-2020902）。
    ExpectedWithinRange,
    /// error expected：满足 schema 的值（T-FIX-2020902）。
    ExpectedSchemaValue,
    /// error expected：已注册工具名（T-FIX-2020902）。
    ExpectedRegisteredTool,
    /// error expected：非空字符串（T-FIX-2020902）。
    ExpectedNonBlankString,
    /// error expected：accepted 参数名（T-FIX-2020902）。
    ExpectedAcceptedArgumentName,
    /// error expected：声明类型（T-FIX-2020902）。
    ExpectedDeclaredType,
    /// nextStep.action：最接近工具重试（T-FIX-2020902）。
    NextStepRetryNearestTool,
    /// nextStep.action：已冻结（T-FIX-2020902）。
    NextStepAlreadyFrozen,
    /// nextStep.action：未冻结（T-FIX-2020902）。
    NextStepNotFrozen,
    /// nextStep.action：删除可选字段（T-FIX-2020902）。
    NextStepRemovedOptional,
    /// nextStep.action：替换嵌套非法值（T-FIX-2020902）。
    NextStepReplacedNested,
    /// nextStep.action：同义工具 op kind（T-FIX-2020902）。
    SynonymUseOpKind,
    /// nextStep.action：同义查询工具（T-FIX-2020902）。
    SynonymQueryProject,
    /// nextStep.action：同义新建工具（T-FIX-2020902）。
    SynonymOpenCreate,
    /// nextStep.action：同义导出工具（T-FIX-2020902）。
    SynonymRenderMaster,
    /// nextStep.action：同义预设工具（T-FIX-2020902）。
    SynonymApplyPreset,
    /// 轨延时越界 detail（T-FIX-2020902）。
    TrackDelayOutOfRange,
    /// 轨调律偏移越界 detail（T-FIX-2020902）。
    TrackTuneOutOfRange,
    /// T-FIX-2020768: localized user-facing message.
    PendingNoOpen,
    /// T-FIX-2020768: localized user-facing message.
    PendingRestoredNote,
    /// T-FIX-2020768: localized user-facing message.
    PendingMemoryEmptyRestored,
    /// T-FIX-2020768: localized user-facing message.
    PendingSaved,
    /// T-FIX-2020768: localized user-facing message.
    PendingSaveSkipped,
    /// T-FIX-2020768: localized user-facing message.
    PendingPersisted,
    /// T-FIX-2020768: localized user-facing message.
    PendingUnpersisted,
    /// 提案归档（合并/拒绝）有尚未落盘的改动。
    ProposalArchiveUnpersisted,
    /// T-FIX-2020768: localized user-facing message.
    PendingRestoredAppend,
    /// T-FIX-2020768: localized user-facing message.
    PendingRemainingList,
    /// T-FIX-2020768: localized user-facing message.
    PendingWriteSiblingConflict,
    /// T-FIX-2020768: localized user-facing message.
    ListNoActiveProject,
    /// T-FIX-2020768: localized user-facing message.
    ListKindEmptyOthers,
    /// T-FIX-2020768: localized user-facing message.
    ListKindEmpty,
    /// T-FIX-2020768: localized user-facing message.
    ListNoOpen,
    /// T-FIX-2020768: localized user-facing message.
    ListKindSummary,
    /// T-FIX-2020768: localized user-facing message.
    ListSummary,
    /// T-FIX-2020768: localized user-facing message.
    ListRestoredAppend,
    /// T-FIX-2020768: localized user-facing message.
    ProposalPersistenceHint,
    /// T-FIX-2020768: localized user-facing message.
    NextStepDryRunPreview,
    /// T-FIX-2020768: localized user-facing message.
    MovesShapeHint,
    /// T-FIX-2020768: localized user-facing message.
    MovesShapeNextStep,
    /// T-FIX-2020768: localized user-facing message.
    MergePersistenceNextStep,
    /// T-FIX-2020768: localized user-facing message.
    RecoveryReadEntitiesNextStep,
    /// T-FIX-2021146: localized user-facing message.
    PendingRendersSaveNote,
    /// T-FIX-2021146: localized user-facing message.
    PendingRendersCloseNote,
    /// T-FIX-2021146: localized user-facing message.
    PendingRendersOpenNote,
    /// T-FIX-2021146: localized user-facing message.
    CloseDiscardDocPreview,
    /// T-FIX-2021146: localized user-facing message.
    CloseDiscardDocActual,
    /// T-FIX-2021146: localized user-facing message.
    CloseDiscardProposalsPreview,
    /// T-FIX-2021146: localized user-facing message.
    CloseDiscardProposalsActual,
    /// close saveFirst:false 将丢弃未落盘的提案归档记录（预览）。
    CloseDiscardArchivePreview,
    /// close saveFirst:false 丢弃了未落盘的提案归档记录（实际）。
    CloseDiscardArchiveActual,
    /// T-FIX-2021146: localized user-facing message.
    CloseDiscardNothing,
    /// T-FIX-2021146: localized user-facing message.
    CloseDiscardWrapper,
    /// T-FIX-2021146: localized user-facing message.
    CloseDiscardPreserved,
    /// T-FIX-2021146: localized user-facing message.
    CloseDiscardRestored,
    /// T-FIX-2021146: localized user-facing message.
    CloseDiscardKeepHint,
    /// T-FIX-2021146: localized user-facing message.
    ClosePendingNoneDiscarded,
    /// T-FIX-2021146: localized user-facing message.
    ClosePendingDiscarded,
    /// T-FIX-2021146: localized user-facing message.
    ClosePendingRestored,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    PendingSiblingNewConflictHint,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    PendingSiblingExistingMainConflictHint,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    PendingSiblingMainlineEditConflictHint,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    PendingSiblingMainlineMoveConflictHint,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    PendingSiblingMergedThisConflictHint,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    PendingSiblingMergeOtherConflictHint,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    MergeConflictNextStep,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    MergeNameConflictNextStep,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    MergeCueConflictNextStep,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    MergeDeviceChainConflictNextStep,
    /// T-FIX-2020776: localized pending/merge/recovery disclosure.
    NextStepReplacedRequired,
    /// T-FIX-2020823: localized pending export/render warnings and validation prose.
    ExportPendingWarning,
    /// T-FIX-2020823: localized pending render warning.
    RenderPendingWarning,
    /// T-FIX-2020823: localized pending render snapshot warning.
    RenderPendingAppearedWarning,
    /// T-FIX-2020823: localized blocking pending render warning.
    RenderPendingBlockingWarning,
    /// T-FIX-2021434: start-time pending resolved before status query.
    RenderPendingResolvedWarning,
    /// T-FIX-2021082: async render start background-task note.
    RenderStartNote,
    /// T-FIX-2021082: async render start dry-run preview note.
    RenderStartDryRunNote,
    /// T-FIX-2021082: async render cancel dry-run preview note.
    RenderCancelDryRunNote,
    /// T-FIX-2021082: render contributions cost note (master only).
    RenderContributionsCostDisabled,
    /// T-FIX-2021082: render contributions cost note (per-track rerenders).
    RenderContributionsCostEnabled,
    /// T-FIX-2021082: async render cancel success note (queued phase).
    RenderCancelQueuedNote,
    /// T-FIX-2021082: async render cancel success note (running phase).
    RenderCancelRunningNote,
    /// T-FIX-2021082: cancelled task snapshot reason (queued phase).
    RenderCancelQueuedReason,
    /// T-FIX-2021082: cancelled task snapshot reason (running phase).
    RenderCancelRunningReason,
    /// T-FIX-2021082: cancelled task corrective hint.
    RenderCancelCorrectiveHint,
    /// T-FIX-2020823: localized tick range order validation detail.
    RangeStartLessEnd,
    /// T-FIX-2020823: localized tick range order recovery action.
    RangeOrderAction,
    /// T-FIX-2020823: localized invalid tick range recovery action.
    RangeTickAction,
    /// T-FIX-2020823: localized sectionName validation detail.
    SectionNameInvalid,
    /// T-FIX-2020823: localized edit no-op warnings.
    NoOpAllSkipped,
    /// T-FIX-2020823: localized edit no-op warning.
    NoOpAllSame,
    /// T-FIX-2020823: localized partial no-op warning.
    NoOpPartiallySkipped,
    /// T-FIX-2020823: localized proposal not-found detail.
    ProposalNotFoundDetail,
    /// T-FIX-2020823: localized proposal not-found recovery action.
    ProposalNotFoundAction,
    /// T-FIX-2020823: localized save-skipped reason.
    SaveSkippedReason,
    /// T-FIX-2020823: localized placeholder replacement suffix.
    PlaceholderSuffix,
    /// T-FIX-2021444: highGainHeadroomRisk 累计增益警告（含 autoMax）。
    HighGainCumulative,
    /// T-FIX-2021444: highGainHeadroomRisk 累计增益警告（无 autoMax，省略该段并披露）。
    HighGainCumulativeNoAuto,
    /// T-FIX-2021444: highGainHeadroomRisk TrackVolume 自动化警告。
    HighGainAutomation,
    /// T-FIX-2021444: highGainHeadroomRisk 导入片段增益警告。
    HighGainImportClip,
}

impl Msg {
    /// 全部目录键（完整性判据用）。
    pub const ALL: [Self; 191] = [
        Self::InitializeInstructions,
        Self::MoveFormsExclusive,
        Self::MoveFormsExclusiveNextStep,
        Self::MoveFormsExclusivePlaceholderNextStep,
        Self::MovesNotArray,
        Self::MovesEmpty,
        Self::MovesItemNotObject,
        Self::MovesTrackIndexInvalid,
        Self::MovesTrackIndexTooLarge,
        Self::MovesTrackIndexOutOfBounds,
        Self::MovesTrackIndexHint,
        Self::TrackRefConflict,
        Self::TrackRefConflictHint,
        Self::MovesNewIndexRequired,
        Self::MovesNewIndexTooLarge,
        Self::MovesAllNoop,
        Self::TrackOrderNotArray,
        Self::TrackOrderLength,
        Self::TrackOrderItemNotString,
        Self::MasterBusCannotMove,
        Self::MasterBusHint,
        Self::TrackDoesNotExist,
        Self::TrackNotFoundHint,
        Self::TrackOrderNotFoundHint,
        Self::DuplicateInTrackOrder,
        Self::DuplicateHint,
        Self::TrackOrderAlready,
        Self::SingleNewIndexRequired,
        Self::SingleNewIndexTooLarge,
        Self::AlreadyAtTarget,
        Self::TargetOutOfBounds,
        Self::TargetOutOfBoundsHint,
        Self::NoValidPosition,
        Self::FolderSubtreeOutOfBounds,
        Self::TreeOrderBreak,
        Self::TreeOrderNextStep,
        Self::TrackOrderMissingTrack,
        Self::TreeParentMissing,
        Self::TreeChildBeforeParent,
        Self::TreeSubtreeNotContiguous,
        Self::UnknownMoveField,
        Self::UnknownMoveFieldNextStep,
        Self::TrackIdsEmpty,
        Self::TrackIdsItemNotUlid,
        Self::TrackIdsItemInvalidUlid,
        Self::TrackIdsNotArray,
        Self::OpsNotArray,
        Self::OpsEmpty,
        Self::OpsBatchMutuallyExclusive,
        Self::OpsBatchNotArray,
        Self::OpsBatchEmpty,
        Self::OpsBatchTooLarge,
        Self::OpsBatchEntryNotString,
        Self::PointsNotArray,
        Self::PointsCountOutOfRange,
        Self::PlacementIdsNotArray,
        Self::PlacementIdsEmpty,
        Self::CategoriesNotArray,
        Self::CategoriesItemNotString,
        Self::CategoriesUnknown,
        Self::CategoriesEmpty,
        Self::OnsetsRequired,
        Self::OnsetsEmpty,
        Self::RefUlidNotString,
        Self::RefUlidInvalid,
        Self::RefNameNotString,
        Self::RefNameEmpty,
        Self::RefIndexNotNonNegative,
        Self::RefIndexTooLarge,
        Self::MissingTrackRef,
        Self::RefConflict,
        Self::RefConflictHint,
        Self::TrackNotFoundByName,
        Self::TrackNotFoundByNameHint,
        Self::AmbiguousTrackName,
        Self::AmbiguousTrackNameHint,
        Self::TrackIndexOutOfBoundsRef,
        Self::TrackIndexOutOfBoundsRefHint,
        Self::ClipNotFoundByName,
        Self::ClipNotFoundByNameHint,
        Self::AmbiguousClipName,
        Self::AmbiguousClipNameHint,
        Self::ClipNameNotExistingWithClipId,
        Self::ClipNameNotExistingWithClipIdHint,
        Self::SectionNotFoundByName,
        Self::SectionNotFoundByNameHint,
        Self::AmbiguousSectionName,
        Self::AmbiguousSectionNameHint,
        Self::ExpectedExistingEntityId,
        Self::ExpectedStylePreset,
        Self::ExpectedOpenedProject,
        Self::ExpectedWithinRange,
        Self::ExpectedSchemaValue,
        Self::ExpectedRegisteredTool,
        Self::ExpectedNonBlankString,
        Self::ExpectedAcceptedArgumentName,
        Self::ExpectedDeclaredType,
        Self::NextStepRetryNearestTool,
        Self::NextStepAlreadyFrozen,
        Self::NextStepNotFrozen,
        Self::NextStepRemovedOptional,
        Self::NextStepReplacedNested,
        Self::SynonymUseOpKind,
        Self::SynonymQueryProject,
        Self::SynonymOpenCreate,
        Self::SynonymRenderMaster,
        Self::SynonymApplyPreset,
        Self::TrackDelayOutOfRange,
        Self::TrackTuneOutOfRange,
        Self::PendingNoOpen,
        Self::PendingRestoredNote,
        Self::PendingMemoryEmptyRestored,
        Self::PendingSaved,
        Self::PendingSaveSkipped,
        Self::PendingPersisted,
        Self::PendingUnpersisted,
        Self::ProposalArchiveUnpersisted,
        Self::PendingRestoredAppend,
        Self::PendingRemainingList,
        Self::PendingWriteSiblingConflict,
        Self::ListNoActiveProject,
        Self::ListKindEmptyOthers,
        Self::ListKindEmpty,
        Self::ListNoOpen,
        Self::ListKindSummary,
        Self::ListSummary,
        Self::ListRestoredAppend,
        Self::ProposalPersistenceHint,
        Self::NextStepDryRunPreview,
        Self::MovesShapeHint,
        Self::MovesShapeNextStep,
        Self::MergePersistenceNextStep,
        Self::RecoveryReadEntitiesNextStep,
        Self::PendingRendersSaveNote,
        Self::PendingRendersCloseNote,
        Self::PendingRendersOpenNote,
        Self::CloseDiscardDocPreview,
        Self::CloseDiscardDocActual,
        Self::CloseDiscardProposalsPreview,
        Self::CloseDiscardProposalsActual,
        Self::CloseDiscardArchivePreview,
        Self::CloseDiscardArchiveActual,
        Self::CloseDiscardNothing,
        Self::CloseDiscardWrapper,
        Self::CloseDiscardPreserved,
        Self::CloseDiscardRestored,
        Self::CloseDiscardKeepHint,
        Self::ClosePendingNoneDiscarded,
        Self::ClosePendingDiscarded,
        Self::ClosePendingRestored,
        Self::PendingSiblingNewConflictHint,
        Self::PendingSiblingExistingMainConflictHint,
        Self::PendingSiblingMainlineEditConflictHint,
        Self::PendingSiblingMainlineMoveConflictHint,
        Self::PendingSiblingMergedThisConflictHint,
        Self::PendingSiblingMergeOtherConflictHint,
        Self::MergeConflictNextStep,
        Self::MergeNameConflictNextStep,
        Self::MergeCueConflictNextStep,
        Self::MergeDeviceChainConflictNextStep,
        Self::NextStepReplacedRequired,
        Self::ExportPendingWarning,
        Self::RenderPendingWarning,
        Self::RenderPendingAppearedWarning,
        Self::RenderPendingBlockingWarning,
        Self::RenderPendingResolvedWarning,
        Self::RenderStartNote,
        Self::RenderStartDryRunNote,
        Self::RenderCancelDryRunNote,
        Self::RenderContributionsCostDisabled,
        Self::RenderContributionsCostEnabled,
        Self::RenderCancelQueuedNote,
        Self::RenderCancelRunningNote,
        Self::RenderCancelQueuedReason,
        Self::RenderCancelRunningReason,
        Self::RenderCancelCorrectiveHint,
        Self::RangeStartLessEnd,
        Self::RangeOrderAction,
        Self::RangeTickAction,
        Self::SectionNameInvalid,
        Self::NoOpAllSkipped,
        Self::NoOpAllSame,
        Self::NoOpPartiallySkipped,
        Self::ProposalNotFoundDetail,
        Self::ProposalNotFoundAction,
        Self::SaveSkippedReason,
        Self::PlaceholderSuffix,
        Self::HighGainCumulative,
        Self::HighGainCumulativeNoAuto,
        Self::HighGainAutomation,
        Self::HighGainImportClip,
    ];

    /// 九语文案，顺序与 [`Locale::ALL`] 一致；`{}` 为顺序占位。
    fn table(self) -> [&'static str; 9] {
        match self {
            Self::InitializeInstructions => [
                "Yeban DAW MCP 服务器。先调 yeban_open_project 打开工程（首次体验可传 sample=\"demo\" 创建示例工程；示例临时副本关闭即删，持久化请调 yeban_save_project(path=...) 另存为正式 .yeban 文件），再用 yeban_query_project 查看轨道/片段/设备；改动经 yeban_edit_notes / yeban_edit_automation 等生成提案，合并前可用 yeban_list_proposals 审阅。所有落盘/导出类工具在 overwrite 缺省时拒绝覆盖已存在目标。",
                "Yeban DAW MCP server. First call yeban_open_project to open a project (for a first try pass sample=\"demo\" to create the demo project; the temporary demo copy is deleted on close, call yeban_save_project(path=...) to persist it as a real .yeban file), then use yeban_query_project to inspect tracks/clips/devices; edits via yeban_edit_notes / yeban_edit_automation etc. create proposals that yeban_list_proposals can review before merging. All file-writing/export tools refuse to overwrite an existing target when overwrite is omitted.",
                "Serveur MCP Yeban DAW. Appelez d'abord yeban_open_project pour ouvrir un projet (pour un premier essai, passez sample=\"demo\" pour créer le projet de démonstration ; la copie temporaire est supprimée à la fermeture, appelez yeban_save_project(path=...) pour la conserver en fichier .yeban) ; puis utilisez yeban_query_project pour inspecter pistes/clips/appareils ; les modifications via yeban_edit_notes / yeban_edit_automation etc. créent des propositions que yeban_list_proposals peut examiner avant fusion. Tous les outils d'écriture/export refusent d'écraser une cible existante si overwrite est omis.",
                "Servidor MCP de Yeban DAW. Primero llama a yeban_open_project para abrir un proyecto (para una primera prueba pasa sample=\"demo\" para crear el proyecto de demostración; la copia temporal se elimina al cerrar, llama a yeban_save_project(path=...) para guardarla como archivo .yeban real); después usa yeban_query_project para ver pistas/clips/dispositivos; los cambios con yeban_edit_notes / yeban_edit_automation etc. crean propuestas que yeban_list_proposals puede revisar antes de fusionar. Todas las herramientas de escritura/exportación se niegan a sobrescribir un destino existente si se omite overwrite.",
                "Servidor MCP do Yeban DAW. Primeiro chame yeban_open_project para abrir um projeto (para uma primeira experiência passe sample=\"demo\" para criar o projeto de demonstração; a cópia temporária é apagada ao fechar, chame yeban_save_project(path=...) para salvá-la como arquivo .yeban real); depois use yeban_query_project para ver faixas/clipes/dispositivos; edições com yeban_edit_notes / yeban_edit_automation etc. criam propostas que yeban_list_proposals pode revisar antes de mesclar. Todas as ferramentas de escrita/exportação recusam sobrescrever um destino existente quando overwrite é omitido.",
                "Yeban DAW MCP サーバー。まず yeban_open_project でプロジェクトを開き（初回は sample=\"demo\" でデモプロジェクトを作成できます。一時コピーは閉じると削除されるため、残す場合は yeban_save_project(path=...) で正式な .yeban ファイルとして保存してください）、次に yeban_query_project でトラック/クリップ/デバイスを確認してください。yeban_edit_notes / yeban_edit_automation 等の編集は提案を生成し、マージ前に yeban_list_proposals で確認できます。overwrite 省略時、すべての書き込み/エクスポート系ツールは既存ターゲットの上書きを拒否します。",
                "Yeban DAW MCP 서버. 먼저 yeban_open_project로 프로젝트를 열고(처음이라면 sample=\"demo\"를 전달해 데모 프로젝트를 만들 수 있습니다. 임시 복사본은 닫을 때 삭제되므로, 유지하려면 yeban_save_project(path=...)로 정식 .yeban 파일로 저장하세요), 그다음 yeban_query_project로 트랙/클립/장치를 확인하세요. yeban_edit_notes / yeban_edit_automation 등의 편집은 제안을 만들며, 병합 전에 yeban_list_proposals로 검토할 수 있습니다. overwrite를 생략하면 모든 쓰기/내보내기 도구는 기존 대상 덮어쓰기를 거부합니다.",
                "MCP-сервер Yeban DAW. Сначала вызовите yeban_open_project, чтобы открыть проект (для первого знакомства передайте sample=\"demo\", чтобы создать демо-проект; временная копия удаляется при закрытии, вызовите yeban_save_project(path=...), чтобы сохранить её как настоящий файл .yeban), затем используйте yeban_query_project для просмотра дорожек/клипов/устройств; правки через yeban_edit_notes / yeban_edit_automation и др. создают предложения, которые yeban_list_proposals может показать перед слиянием. Все инструменты записи/экспорта отказываются перезаписывать существующую цель, если overwrite опущен.",
                "Yeban DAW MCP-Server. Rufen Sie zuerst yeban_open_project auf, um ein Projekt zu öffnen (für einen ersten Versuch übergeben Sie sample=\"demo\", um das Demo-Projekt zu erstellen; die temporäre Kopie wird beim Schließen gelöscht, rufen Sie yeban_save_project(path=...) auf, um sie als echte .yeban-Datei zu speichern), und nutzen Sie dann yeban_query_project für Spuren/Clips/Geräte; Änderungen über yeban_edit_notes / yeban_edit_automation usw. erzeugen Vorschläge, die yeban_list_proposals vor dem Zusammenführen anzeigen kann. Alle schreibenden/Export-Werkzeuge verweigern das Überschreiben eines vorhandenen Ziels, wenn overwrite fehlt.",
            ],
            Self::MoveFormsExclusive => [
                "`moves`、`trackOrder` 与单轨移动字段互斥，只能给一种",
                "`moves`, `trackOrder`, and single-track move fields are mutually exclusive",
                "`moves`, `trackOrder` et les champs de déplacement d'une seule piste sont mutuellement exclusifs",
                "`moves`, `trackOrder` y los campos de movimiento de una sola pista son mutuamente excluyentes",
                "`moves`, `trackOrder` e os campos de movimento de uma única faixa são mutuamente exclusivos",
                "`moves`、`trackOrder`、単一トラック移動フィールドは相互排他的です",
                "`moves`, `trackOrder`, 단일 트랙 이동 필드는 서로 배타적입니다",
                "`moves`, `trackOrder` и поля перемещения одной дорожки взаимоисключающие",
                "`moves`, `trackOrder` und Felder für das Verschieben einer einzelnen Spur schließen sich gegenseitig aus",
            ],
            Self::MoveFormsExclusiveNextStep => [
                "模板只保留一种移动形式，互斥的其它形式已去掉，单轨形缺失的 newIndex 已从你给的 moves/trackOrder 中恢复（如适用）；按模板重试，或改保留另一种形式后重试",
                "The template keeps only one move form; the mutually exclusive other form was dropped, and a missing single-track newIndex was recovered from your moves/trackOrder where applicable. Retry with the template, or keep the other form instead",
                "Le modèle ne conserve qu'une seule forme de déplacement ; l'autre forme mutuellement exclusive a été retirée, et un newIndex manquant de la forme monopiste a été récupéré depuis vos moves/trackOrder le cas échéant. Réessayez avec le modèle, ou conservez plutôt l'autre forme",
                "La plantilla conserva una sola forma de movimiento; se eliminó la otra forma mutuamente excluyente y un newIndex ausente de la forma de una pista se recuperó de tus moves/trackOrder cuando aplicaba. Reintenta con la plantilla o conserva la otra forma",
                "O modelo mantém apenas uma forma de movimento; a outra forma mutuamente exclusiva foi removida, e um newIndex ausente da forma de uma faixa foi recuperado dos seus moves/trackOrder quando aplicável. Tente novamente com o modelo ou mantenha a outra forma",
                "テンプレートは移動形式を1つだけ保持します。相互排他的なもう一方の形式は削除され、単一トラック形式で欠けていた newIndex は該当する場合 moves/trackOrder から復元されました。テンプレートで再試行するか、もう一方の形式を保持してください",
                "템플릿은 이동 형식 하나만 유지합니다. 서로 배타적인 다른 형식은 제거되었고, 단일 트랙 형식에서 누락된 newIndex는 해당되는 경우 moves/trackOrder에서 복원되었습니다. 템플릿으로 다시 시도하거나 다른 형식을 유지하세요",
                "Шаблон сохраняет только одну форму перемещения; взаимоисключающая другая форма удалена, а отсутствующий newIndex формы одной дорожки восстановлен из ваших moves/trackOrder, где это применимо. Повторите с шаблоном или сохраните другую форму",
                "Die Vorlage behält nur eine Verschiebeform; die sich gegenseitig ausschließende andere Form wurde entfernt, und ein fehlendes newIndex der Einzelspurform wurde, wo zutreffend, aus Ihren moves/trackOrder wiederhergestellt. Versuchen Sie es mit der Vorlage erneut oder behalten Sie stattdessen die andere Form",
            ],
            Self::MoveFormsExclusivePlaceholderNextStep => [
                "模板只保留一种移动形式，但必填字段无法从你给的参数恢复，已换成占位符并在 placeholders 中点名（newIndex 没有默认值）；把占位符换成真实值后重试，不要原样重放",
                "The template keeps only one move form, but a required field could not be recovered from your arguments and was replaced with a placeholder named in placeholders (newIndex has no default). Replace the placeholder with a real value, then retry; do not replay it unchanged",
                "Le modèle ne conserve qu'une seule forme de déplacement, mais un champ requis n'a pas pu être récupéré depuis vos arguments et a été remplacé par un placeholder nommé dans placeholders (newIndex n'a pas de valeur par défaut). Remplacez le placeholder par une vraie valeur, puis réessayez ; ne le rejouez pas tel quel",
                "La plantilla conserva una sola forma de movimiento, pero un campo obligatorio no pudo recuperarse de tus argumentos y se reemplazó por un marcador nombrado en placeholders (newIndex no tiene valor predeterminado). Reemplaza el marcador por un valor real y reintenta; no lo repitas tal cual",
                "O modelo mantém apenas uma forma de movimento, mas um campo obrigatório não pôde ser recuperado dos seus argumentos e foi substituído por um placeholder nomeado em placeholders (newIndex não tem padrão). Substitua o placeholder por um valor real e tente novamente; não o repita como está",
                "テンプレートは移動形式を1つだけ保持しますが、必須フィールドを引数から復元できなかったため、placeholders に名前のあるプレースホルダーに置き換えました（newIndex にデフォルトはありません）。プレースホルダーを実際の値に置き換えて再試行してください。そのまま再実行しないでください",
                "템플릿은 이동 형식 하나만 유지하지만 필수 필드를 인수에서 복원할 수 없어 placeholders에 이름이 있는 자리표시자로 교체했습니다(newIndex에는 기본값이 없습니다). 자리표시자를 실제 값으로 바꾼 뒤 다시 시도하세요. 그대로 다시 실행하지 마세요",
                "Шаблон сохраняет только одну форму перемещения, но обязательное поле не удалось восстановить из ваших аргументов, и оно заменено заполнителем, названным в placeholders (у newIndex нет значения по умолчанию). Замените заполнитель реальным значением и повторите; не повторяйте его как есть",
                "Die Vorlage behält nur eine Verschiebeform, aber ein Pflichtfeld konnte nicht aus Ihren Argumenten wiederhergestellt werden und wurde durch einen in placeholders benannten Platzhalter ersetzt (newIndex hat keinen Standardwert). Ersetzen Sie den Platzhalter durch einen echten Wert und versuchen Sie es erneut; spielen Sie ihn nicht unverändert ab",
            ],
            Self::MovesNotArray => [
                "`moves` 必须是非空数组",
                "`moves` must be a non-empty array",
                "`moves` doit être un tableau non vide",
                "`moves` debe ser un arreglo no vacío",
                "`moves` deve ser um array não vazio",
                "`moves` は空でない配列でなければなりません",
                "`moves`는 비어 있지 않은 배열이어야 합니다",
                "`moves` должен быть непустым массивом",
                "`moves` muss ein nicht leeres Array sein",
            ],
            Self::MovesEmpty => [
                "`moves` 不能为空数组",
                "`moves` must not be an empty array",
                "`moves` ne doit pas être un tableau vide",
                "`moves` no debe ser un arreglo vacío",
                "`moves` não deve ser um array vazio",
                "`moves` は空配列であってはなりません",
                "`moves`는 빈 배열이어서는 안 됩니다",
                "`moves` не должен быть пустым массивом",
                "`moves` darf kein leeres Array sein",
            ],
            Self::MovesItemNotObject => [
                "`moves[{}]` 必须是对象",
                "`moves[{}]` must be an object",
                "`moves[{}]` doit être un objet",
                "`moves[{}]` debe ser un objeto",
                "`moves[{}]` deve ser um objeto",
                "`moves[{}]` はオブジェクトでなければなりません",
                "`moves[{}]`는 객체여야 합니다",
                "`moves[{}]` должен быть объектом",
                "`moves[{}]` muss ein Objekt sein",
            ],
            Self::MovesTrackIndexInvalid => [
                "`moves[{}].trackIndex` 必须是非负整数",
                "`moves[{}].trackIndex` must be a non-negative integer",
                "`moves[{}].trackIndex` doit être un entier non négatif",
                "`moves[{}].trackIndex` debe ser un entero no negativo",
                "`moves[{}].trackIndex` deve ser um inteiro não negativo",
                "`moves[{}].trackIndex` は非負整数でなければなりません",
                "`moves[{}].trackIndex`는 음이 아닌 정수여야 합니다",
                "`moves[{}].trackIndex` должен быть неотрицательным целым числом",
                "`moves[{}].trackIndex` muss eine nicht negative Ganzzahl sein",
            ],
            Self::MovesTrackIndexTooLarge => [
                "`moves[{}].trackIndex` 超出 usize 表示范围",
                "`moves[{}].trackIndex` exceeds the usize range",
                "`moves[{}].trackIndex` dépasse la plage usize",
                "`moves[{}].trackIndex` supera el rango usize",
                "`moves[{}].trackIndex` excede o intervalo usize",
                "`moves[{}].trackIndex` が usize の範囲を超えています",
                "`moves[{}].trackIndex`가 usize 범위를 초과합니다",
                "`moves[{}].trackIndex` выходит за диапазон usize",
                "`moves[{}].trackIndex` überschreitet den usize-Bereich",
            ],
            Self::MovesTrackIndexOutOfBounds => [
                "moves[{}].trackIndex {} 越界：显示顺序只有 {} 条轨",
                "moves[{}].trackIndex {} is out of bounds: the display order has only {} track(s)",
                "moves[{}].trackIndex {} est hors limites : l'ordre d'affichage ne compte que {} piste(s)",
                "moves[{}].trackIndex {} está fuera de rango: el orden de visualización solo tiene {} pista(s)",
                "moves[{}].trackIndex {} está fora dos limites: a ordem de exibição tem apenas {} faixa(s)",
                "moves[{}].trackIndex {} が範囲外です：表示順には {} トラックしかありません",
                "moves[{}].trackIndex {}가 범위를 벗어났습니다: 표시 순서에는 트랙이 {}개뿐입니다",
                "moves[{}].trackIndex {} вне диапазона: в порядке отображения только {} дорожек",
                "moves[{}].trackIndex {} ist außerhalb des Bereichs: Die Anzeigereihenfolge hat nur {} Spur(en)",
            ],
            Self::MovesTrackIndexHint => [
                "trackIndex 按 moves 顺序逐项解析（后项看到前项结果），位置不含主总线",
                "trackIndex resolves sequentially in moves order (later items see earlier results); positions exclude the master bus",
                "trackIndex est résolu séquentiellement dans l'ordre de moves (les éléments suivants voient les résultats précédents) ; les positions excluent le bus master",
                "trackIndex se resuelve secuencialmente en el orden de moves (los elementos posteriores ven los resultados anteriores); las posiciones excluyen el bus maestro",
                "trackIndex é resolvido sequencialmente na ordem de moves (itens posteriores veem resultados anteriores); as posições excluem o barramento master",
                "trackIndex は moves の順序で逐次解決されます（後の項目は前の結果を見ます）。位置にマスターバスは含まれません",
                "trackIndex는 moves 순서대로 순차 해결됩니다(뒤 항목은 앞 결과를 봅니다). 위치에는 마스터 버스가 포함되지 않습니다",
                "trackIndex разрешается последовательно в порядке moves (поздние элементы видят ранние результаты); позиции не включают мастер-шину",
                "trackIndex wird sequenziell in moves-Reihenfolge aufgelöst (spätere Einträge sehen frühere Ergebnisse); Positionen schließen den Master-Bus aus",
            ],
            Self::TrackRefConflict => [
                "moves[{}] 并存的 track 引用指向不同实体（不猜）：{} / {}",
                "moves[{}] has coexisting track references pointing to different entities (not guessing): {} / {}",
                "moves[{}] contient des références de piste coexistantes pointant vers des entités différentes (sans deviner) : {} / {}",
                "moves[{}] tiene referencias de pista coexistentes que apuntan a entidades diferentes (sin adivinar): {} / {}",
                "moves[{}] tem referências de faixa coexistentes apontando para entidades diferentes (sem adivinhar): {} / {}",
                "moves[{}] の併存する track 参照が異なるエンティティを指しています（推測しません）：{} / {}",
                "moves[{}]에 공존하는 track 참조가 서로 다른 엔터티를 가리킵니다(추측하지 않음): {} / {}",
                "moves[{}] содержит сосуществующие ссылки на дорожку, указывающие на разные сущности (без догадок): {} / {}",
                "moves[{}] enthält nebeneinander stehende Spur-Referenzen auf verschiedene Entitäten (ohne zu raten): {} / {}",
            ],
            Self::TrackRefConflictHint => [
                "trackId / trackName / trackIndex 只给一个，或确认它们指向同一实体（trackIndex 按顺序解析）",
                "Give only one of trackId / trackName / trackIndex, or confirm they point to the same entity (trackIndex resolves sequentially)",
                "Ne donnez qu'un seul de trackId / trackName / trackIndex, ou confirmez qu'ils pointent vers la même entité (trackIndex est résolu séquentiellement)",
                "Da solo uno de trackId / trackName / trackIndex, o confirma que apuntan a la misma entidad (trackIndex se resuelve secuencialmente)",
                "Dê apenas um de trackId / trackName / trackIndex, ou confirme que apontam para a mesma entidade (trackIndex é resolvido sequencialmente)",
                "trackId / trackName / trackIndex は1つだけ与えるか、同じエンティティを指すことを確認してください（trackIndex は逐次解決）",
                "trackId / trackName / trackIndex 중 하나만 주거나, 같은 엔터티를 가리키는지 확인하세요(trackIndex는 순차 해결)",
                "Укажите только один из trackId / trackName / trackIndex или подтвердите, что они указывают на одну сущность (trackIndex разрешается последовательно)",
                "Geben Sie nur eines von trackId / trackName / trackIndex an oder bestätigen Sie, dass sie auf dieselbe Entität zeigen (trackIndex wird sequenziell aufgelöst)",
            ],
            Self::MovesNewIndexRequired => [
                "`moves[{}].newIndex` 是必填参数（非负整数）",
                "`moves[{}].newIndex` is required (non-negative integer)",
                "`moves[{}].newIndex` est requis (entier non négatif)",
                "`moves[{}].newIndex` es obligatorio (entero no negativo)",
                "`moves[{}].newIndex` é obrigatório (inteiro não negativo)",
                "`moves[{}].newIndex` は必須です（非負整数）",
                "`moves[{}].newIndex`는 필수입니다(음이 아닌 정수)",
                "`moves[{}].newIndex` обязателен (неотрицательное целое число)",
                "`moves[{}].newIndex` ist erforderlich (nicht negative Ganzzahl)",
            ],
            Self::MovesNewIndexTooLarge => [
                "`moves[{}].newIndex` 超出 usize 表示范围",
                "`moves[{}].newIndex` exceeds the usize range",
                "`moves[{}].newIndex` dépasse la plage usize",
                "`moves[{}].newIndex` supera el rango usize",
                "`moves[{}].newIndex` excede o intervalo usize",
                "`moves[{}].newIndex` が usize の範囲を超えています",
                "`moves[{}].newIndex`가 usize 범위를 초과합니다",
                "`moves[{}].newIndex` выходит за диапазон usize",
                "`moves[{}].newIndex` überschreitet den usize-Bereich",
            ],
            Self::MovesAllNoop => [
                "所有请求的移动都使轨道停留在当前位置，没有可移动的位置",
                "all requested moves leave tracks at their current indices",
                "tous les déplacements demandés laissent les pistes à leur position actuelle",
                "todos los movimientos solicitados dejan las pistas en su posición actual",
                "todos os movimentos solicitados deixam as faixas em suas posições atuais",
                "要求されたすべての移動はトラックを現在の位置に留めます",
                "요청된 모든 이동은 트랙을 현재 위치에 그대로 둡니다",
                "все запрошенные перемещения оставляют дорожки на текущих позициях",
                "alle angeforderten Verschiebungen lassen die Spuren an ihren aktuellen Positionen",
            ],
            Self::TrackOrderNotArray => [
                "`trackOrder` 必须是数组",
                "`trackOrder` must be an array",
                "`trackOrder` doit être un tableau",
                "`trackOrder` debe ser un arreglo",
                "`trackOrder` deve ser um array",
                "`trackOrder` は配列でなければなりません",
                "`trackOrder`는 배열이어야 합니다",
                "`trackOrder` должен быть массивом",
                "`trackOrder` muss ein Array sein",
            ],
            Self::TrackOrderLength => [
                "`trackOrder` 必须恰好包含 {} 条非主总线轨（收到 {} 条）",
                "`trackOrder` must contain exactly {} non-master tracks (got {})",
                "`trackOrder` doit contenir exactement {} pistes hors master (reçu {})",
                "`trackOrder` debe contener exactamente {} pistas que no sean el maestro (recibidas {})",
                "`trackOrder` deve conter exatamente {} faixas que não sejam o master (recebidas {})",
                "`trackOrder` にはマスター以外のトラックがちょうど {} 件必要です（{} 件受信）",
                "`trackOrder`에는 마스터가 아닌 트랙이 정확히 {}개 있어야 합니다({}개 받음)",
                "`trackOrder` должен содержать ровно {} дорожек, кроме мастер-шины (получено {})",
                "`trackOrder` muss genau {} Nicht-Master-Spuren enthalten (erhalten {})",
            ],
            Self::TrackOrderItemNotString => [
                "`trackOrder[{}]` 必须是轨道 ID 或名称字符串",
                "`trackOrder[{}]` must be a track ID or name string",
                "`trackOrder[{}]` doit être une chaîne d'ID ou de nom de piste",
                "`trackOrder[{}]` debe ser una cadena con el ID o el nombre de la pista",
                "`trackOrder[{}]` deve ser uma string de ID ou nome de faixa",
                "`trackOrder[{}]` はトラック ID または名前の文字列でなければなりません",
                "`trackOrder[{}]`는 트랙 ID 또는 이름 문자열이어야 합니다",
                "`trackOrder[{}]` должен быть строкой с ID или именем дорожки",
                "`trackOrder[{}]` muss eine Spur-ID- oder Namenszeichenkette sein",
            ],
            Self::MasterBusCannotMove => [
                "音轨 {} 是工程的主总线，主总线不参与显示顺序，不能移动",
                "track {} is the master bus and cannot be moved",
                "la piste {} est le bus master et ne peut pas être déplacée",
                "la pista {} es el bus maestro y no se puede mover",
                "a faixa {} é o barramento master e não pode ser movida",
                "トラック {} はマスターバスであり、移動できません",
                "트랙 {}는 마스터 버스이며 이동할 수 없습니다",
                "дорожка {} — мастер-шина, её нельзя переместить",
                "Spur {} ist der Master-Bus und kann nicht verschoben werden",
            ],
            Self::MasterBusHint => [
                "主总线有固定角色，只移动非主总线音轨",
                "the master bus has a fixed role; move only non-master tracks",
                "le bus master a un rôle fixe ; ne déplacez que les pistes hors master",
                "el bus maestro tiene un rol fijo; mueve solo pistas que no sean el maestro",
                "o barramento master tem papel fixo; mova apenas faixas que não sejam o master",
                "マスターバスには固定の役割があります。マスター以外のトラックだけを移動してください",
                "마스터 버스는 역할이 고정되어 있습니다. 마스터가 아닌 트랙만 이동하세요",
                "у мастер-шины фиксированная роль; перемещайте только дорожки, кроме мастер-шины",
                "der Master-Bus hat eine feste Rolle; verschieben Sie nur Nicht-Master-Spuren",
            ],
            Self::TrackDoesNotExist => [
                "音轨 {} 不存在",
                "track {} does not exist",
                "la piste {} n'existe pas",
                "la pista {} no existe",
                "a faixa {} não existe",
                "トラック {} は存在しません",
                "트랙 {}가 존재하지 않습니다",
                "дорожка {} не существует",
                "Spur {} existiert nicht",
            ],
            Self::TrackNotFoundHint => [
                "用 yeban_query_project 列出音轨 id，或给 trackName/trackIndex 精确指名",
                "list track ids with yeban_query_project, or name the track exactly via trackName/trackIndex",
                "listez les ID de piste avec yeban_query_project, ou nommez la piste exactement via trackName/trackIndex",
                "lista los ID de pista con yeban_query_project, o nombra la pista exactamente con trackName/trackIndex",
                "liste os IDs de faixa com yeban_query_project, ou nomeie a faixa exatamente com trackName/trackIndex",
                "yeban_query_project でトラック id を一覧するか、trackName/trackIndex で正確に指定してください",
                "yeban_query_project로 트랙 id를 나열하거나 trackName/trackIndex로 정확히 지정하세요",
                "перечислите ID дорожек через yeban_query_project или укажите дорожку точно через trackName/trackIndex",
                "Listen Sie Spur-IDs mit yeban_query_project auf oder benennen Sie die Spur exakt über trackName/trackIndex",
            ],
            Self::TrackOrderNotFoundHint => [
                "用 yeban_query_project 列出音轨 id；trackOrder 必须是现有非主总线轨的精确排列",
                "list track ids with yeban_query_project; trackOrder must be an exact permutation of the existing non-master tracks",
                "listez les ID de piste avec yeban_query_project ; trackOrder doit être une permutation exacte des pistes hors master existantes",
                "lista los ID de pista con yeban_query_project; trackOrder debe ser una permutación exacta de las pistas existentes que no sean el maestro",
                "liste os IDs de faixa com yeban_query_project; trackOrder deve ser uma permutação exata das faixas existentes que não sejam o master",
                "yeban_query_project でトラック id を一覧してください。trackOrder は既存のマスター以外のトラックの正確な順列でなければなりません",
                "yeban_query_project로 트랙 id를 나열하세요. trackOrder는 기존 비마스터 트랙의 정확한 순열이어야 합니다",
                "перечислите ID дорожек через yeban_query_project; trackOrder должен быть точной перестановкой существующих дорожек, кроме мастер-шины",
                "Listen Sie Spur-IDs mit yeban_query_project auf; trackOrder muss eine exakte Permutation der vorhandenen Nicht-Master-Spuren sein",
            ],
            Self::DuplicateInTrackOrder => [
                "`trackOrder` 中轨道 `{}` 重复出现",
                "duplicate track `{}` in `trackOrder`",
                "piste `{}` en double dans `trackOrder`",
                "pista `{}` duplicada en `trackOrder`",
                "faixa `{}` duplicada em `trackOrder`",
                "`trackOrder` にトラック `{}` が重複しています",
                "`trackOrder`에 트랙 `{}`가 중복됩니다",
                "дорожка `{}` повторяется в `trackOrder`",
                "Spur `{}` kommt in `trackOrder` doppelt vor",
            ],
            Self::DuplicateHint => [
                "trackOrder 中每条轨只能出现一次；删掉重复项并补齐缺失轨",
                "each track may appear only once in trackOrder; remove the duplicate and add the missing tracks",
                "chaque piste ne peut apparaître qu'une fois dans trackOrder ; supprimez le doublon et ajoutez les pistes manquantes",
                "cada pista solo puede aparecer una vez en trackOrder; elimina el duplicado y añade las pistas que faltan",
                "cada faixa só pode aparecer uma vez em trackOrder; remova a duplicata e adicione as faixas que faltam",
                "trackOrder では各トラックは1回だけ出現できます。重複を削除し、不足分を追加してください",
                "trackOrder에서 각 트랙은 한 번만 나타날 수 있습니다. 중복을 제거하고 누락된 트랙을 추가하세요",
                "каждая дорожка может встречаться в trackOrder только один раз; удалите повтор и добавьте недостающие дорожки",
                "jede Spur darf in trackOrder nur einmal vorkommen; entfernen Sie das Duplikat und ergänzen Sie die fehlenden Spuren",
            ],
            Self::TrackOrderAlready => [
                "轨道已是请求的 `trackOrder` 顺序，没有可移动的位置",
                "tracks are already in the requested `trackOrder`",
                "les pistes sont déjà dans l'ordre `trackOrder` demandé",
                "las pistas ya están en el orden `trackOrder` solicitado",
                "as faixas já estão na ordem `trackOrder` solicitada",
                "トラックはすでに要求された `trackOrder` の順序です",
                "트랙이 이미 요청된 `trackOrder` 순서입니다",
                "дорожки уже в запрошенном порядке `trackOrder`",
                "die Spuren sind bereits in der angeforderten `trackOrder`-Reihenfolge",
            ],
            Self::SingleNewIndexRequired => [
                "`newIndex` 是必填参数",
                "`newIndex` is a required parameter",
                "`newIndex` est un paramètre requis",
                "`newIndex` es un parámetro obligatorio",
                "`newIndex` é um parâmetro obrigatório",
                "`newIndex` は必須パラメータです",
                "`newIndex`는 필수 매개변수입니다",
                "`newIndex` — обязательный параметр",
                "`newIndex` ist ein erforderlicher Parameter",
            ],
            Self::SingleNewIndexTooLarge => [
                "`newIndex` 超出 usize 表示范围",
                "`newIndex` exceeds the usize range",
                "`newIndex` dépasse la plage usize",
                "`newIndex` supera el rango usize",
                "`newIndex` excede o intervalo usize",
                "`newIndex` が usize の範囲を超えています",
                "`newIndex`가 usize 범위를 초과합니다",
                "`newIndex` выходит за диапазон usize",
                "`newIndex` überschreitet den usize-Bereich",
            ],
            Self::AlreadyAtTarget => [
                "音轨 {} 已在位置 {}，没有可移动的位置",
                "track {} is already at index {}; there is nowhere to move it",
                "la piste {} est déjà à la position {} ; il n'y a nulle part où la déplacer",
                "la pista {} ya está en la posición {}; no hay adónde moverla",
                "a faixa {} já está na posição {}; não há para onde movê-la",
                "トラック {} はすでに位置 {} にあります。移動先がありません",
                "트랙 {}가 이미 위치 {}에 있습니다. 이동할 곳이 없습니다",
                "дорожка {} уже на позиции {}; перемещать некуда",
                "Spur {} ist bereits an Position {}; es gibt kein Verschiebeziel",
            ],
            Self::TargetOutOfBounds => [
                "目标位置 {} 越界：显示顺序只有 {} 条轨，合法位置 {}",
                "target index {} is out of bounds: the display order has only {} track(s), valid indices {}",
                "la position cible {} est hors limites : l'ordre d'affichage ne compte que {} piste(s), positions valides {}",
                "la posición destino {} está fuera de rango: el orden de visualización solo tiene {} pista(s), posiciones válidas {}",
                "a posição de destino {} está fora dos limites: a ordem de exibição tem apenas {} faixa(s), posições válidas {}",
                "目標位置 {} が範囲外です：表示順には {} トラックしかなく、合法な位置は {} です",
                "목표 위치 {}가 범위를 벗어났습니다: 표시 순서에는 트랙이 {}개뿐이며 유효한 위치는 {}입니다",
                "целевая позиция {} вне диапазона: в порядке отображения только {} дорожек, допустимые позиции {}",
                "Zielposition {} ist außerhalb des Bereichs: Die Anzeigereihenfolge hat nur {} Spur(en), gültige Positionen {}",
            ],
            Self::TargetOutOfBoundsHint => [
                "`newIndex` 是显示顺序里的绝对位置（不含主总线，0 起）；顺序见 `yeban_query_project` 的显示轨列表",
                "`newIndex` is an absolute position in display order (excluding the master bus, 0-based); see the display track list from `yeban_query_project`",
                "`newIndex` est une position absolue dans l'ordre d'affichage (hors bus master, à partir de 0) ; voir la liste des pistes affichées de `yeban_query_project`",
                "`newIndex` es una posición absoluta en el orden de visualización (sin el bus maestro, desde 0); consulta la lista de pistas de `yeban_query_project`",
                "`newIndex` é uma posição absoluta na ordem de exibição (sem o barramento master, a partir de 0); veja a lista de faixas de `yeban_query_project`",
                "`newIndex` は表示順における絶対位置です（マスターバスを除く、0 起点）。順序は `yeban_query_project` の表示トラック一覧を見てください",
                "`newIndex`는 표시 순서에서의 절대 위치입니다(마스터 버스 제외, 0부터). 순서는 `yeban_query_project`의 표시 트랙 목록을 보세요",
                "`newIndex` — абсолютная позиция в порядке отображения (без мастер-шины, с 0); порядок см. в списке дорожек `yeban_query_project`",
                "`newIndex` ist eine absolute Position in der Anzeigereihenfolge (ohne Master-Bus, ab 0); die Reihenfolge steht in der Spurliste von `yeban_query_project`",
            ],
            Self::NoValidPosition => [
                "无", "none", "aucune", "ninguna", "nenhuma", "なし", "없음", "нет", "keine",
            ],
            Self::FolderSubtreeOutOfBounds => [
                "文件夹 {} 含 {} 轨子树，起始位置 {} 超出最大可放置位置 {}",
                "folder {} has a {}-track subtree; start index {} exceeds the maximum placeable index {}",
                "le dossier {} contient un sous-arbre de {} pistes ; la position de départ {} dépasse la position maximale {}",
                "la carpeta {} tiene un subárbol de {} pistas; la posición inicial {} supera la posición máxima {}",
                "a pasta {} tem uma subárvore de {} faixas; a posição inicial {} excede a posição máxima {}",
                "フォルダ {} は {} トラックのサブツリーを持ち、開始位置 {} が配置可能な最大位置 {} を超えています",
                "폴더 {}는 {}개 트랙의 서브트리를 가지며 시작 위치 {}가 배치 가능한 최대 위치 {}를 초과합니다",
                "папка {} содержит поддерево из {} дорожек; начальная позиция {} превышает максимально допустимую {}",
                "Ordner {} hat einen Teilbaum mit {} Spuren; Startposition {} überschreitet die maximale Position {}",
            ],
            Self::TreeOrderBreak => [
                "移动 {} 到 {} 会破坏文件夹树顺序（父必须先于后代且子树连续）",
                "moving {} to {} would break the folder tree order (parents must precede descendants and subtrees must stay contiguous)",
                "déplacer {} vers {} briserait l'ordre de l'arbre de dossiers (les parents doivent précéder les descendants et les sous-arbres rester contigus)",
                "mover {} a {} rompería el orden del árbol de carpetas (los padres deben preceder a los descendientes y los subárboles deben ser contiguos)",
                "mover {} para {} quebraria a ordem da árvore de pastas (pais devem preceder descendentes e subárvores devem ser contíguas)",
                "{} を {} へ移動するとフォルダツリーの順序が壊れます（親は子孫より前、サブツリーは連続）",
                "{}를 {}로 이동하면 폴더 트리 순서가 깨집니다(부모는 자손보다 앞에, 서브트리는 연속)",
                "перемещение {} на {} нарушит порядок дерева папок (родители должны предшествовать потомкам, поддеревья должны быть непрерывными)",
                "das Verschieben von {} nach {} würde die Ordnerbaum-Reihenfolge brechen (Eltern vor Nachkommen, Teilbäume zusammenhängend)",
            ],
            Self::TreeOrderNextStep => [
                "按文件夹树顺序重排：父轨必须在其后代之前，且同一文件夹的子树必须是连续块；可只移动文件夹根节点由服务端整块移动，或先解除 folder_id",
                "reorder by folder tree order: a parent track must precede its descendants and each folder subtree must be one contiguous block; move only the folder root to move the whole block, or clear folder_id first",
                "réordonnez selon l'arbre de dossiers : une piste parente doit précéder ses descendants et chaque sous-arbre doit former un bloc contigu ; déplacez seulement la racine du dossier pour déplacer tout le bloc, ou effacez d'abord folder_id",
                "reordena según el árbol de carpetas: una pista padre debe preceder a sus descendientes y cada subárbol debe ser un bloque contiguo; mueve solo la raíz de la carpeta para mover todo el bloque, o borra antes folder_id",
                "reordene pela árvore de pastas: uma faixa pai deve preceder seus descendentes e cada subárvore deve ser um bloco contíguo; mova apenas a raiz da pasta para mover o bloco inteiro, ou limpe folder_id antes",
                "フォルダツリー順に並べ替えてください：親トラックは子孫より前、各フォルダのサブツリーは連続ブロック。フォルダルートだけを移動すれば全体が移動します。または先に folder_id を解除してください",
                "폴더 트리 순서로 재배열하세요: 부모 트랙은 자손보다 앞에 있어야 하고 각 폴더 서브트리는 연속 블록이어야 합니다. 폴더 루트만 이동하면 전체 블록이 이동합니다. 또는 먼저 folder_id를 해제하세요",
                "переупорядочьте по дереву папок: родительская дорожка должна предшествовать потомкам, а каждое поддерево должно быть непрерывным блоком; перемещайте только корень папки, чтобы переместить весь блок, или сначала очистите folder_id",
                "ordnen Sie nach Ordnerbaum-Reihenfolge: Eine Elternspur muss vor ihren Nachkommen stehen und jeder Teilbaum ein zusammenhängender Block sein; verschieben Sie nur die Ordnerwurzel für den ganzen Block oder löschen Sie zuerst folder_id",
            ],
            Self::TrackOrderMissingTrack => [
                "trackOrder 包含不存在的轨道 {}",
                "trackOrder contains a track that does not exist: {}",
                "trackOrder contient une piste inexistante : {}",
                "trackOrder contiene una pista que no existe: {}",
                "trackOrder contém uma faixa que não existe: {}",
                "trackOrder に存在しないトラックが含まれています：{}",
                "trackOrder에 존재하지 않는 트랙이 포함되어 있습니다: {}",
                "trackOrder содержит несуществующую дорожку: {}",
                "trackOrder enthält eine nicht existierende Spur: {}",
            ],
            Self::TreeParentMissing => [
                "轨道 {} 的文件夹父轨 {} 不在 trackOrder 中",
                "track {}'s folder parent {} is not in trackOrder",
                "le parent de dossier de la piste {} ({}) n'est pas dans trackOrder",
                "el padre de carpeta de la pista {} ({}) no está en trackOrder",
                "o pai de pasta da faixa {} ({}) não está em trackOrder",
                "トラック {} のフォルダ親 {} が trackOrder にありません",
                "트랙 {}의 폴더 부모 {}가 trackOrder에 없습니다",
                "родительская папка дорожки {} ({}) отсутствует в trackOrder",
                "der Ordner-Elternteil von Spur {} ({}) ist nicht in trackOrder",
            ],
            Self::TreeChildBeforeParent => [
                "轨道 {} 排在其文件夹父轨 {} 之前（位置 {} < 父轨 {}）",
                "track {} is ordered before its folder parent {} (index {} < parent {})",
                "la piste {} est placée avant son parent de dossier {} (position {} < parent {})",
                "la pista {} está antes que su padre de carpeta {} (posición {} < padre {})",
                "a faixa {} está antes de seu pai de pasta {} (posição {} < pai {})",
                "トラック {} がフォルダ親 {} より前にあります（位置 {} < 親 {}）",
                "트랙 {}가 폴더 부모 {}보다 앞에 있습니다(위치 {} < 부모 {})",
                "дорожка {} стоит перед родительской папкой {} (позиция {} < родитель {})",
                "Spur {} steht vor ihrem Ordner-Elternteil {} (Position {} < Elternteil {})",
            ],
            Self::TreeSubtreeNotContiguous => [
                "文件夹 {} 的子树不连续（轨道 {} 在位置 {} 脱离父轨块）",
                "the subtree of folder {} is not contiguous (track {} at index {} leaves the parent block)",
                "le sous-arbre du dossier {} n'est pas contigu (la piste {} à la position {} quitte le bloc parent)",
                "el subárbol de la carpeta {} no es contiguo (la pista {} en la posición {} sale del bloque padre)",
                "a subárvore da pasta {} não é contígua (a faixa {} na posição {} sai do bloco pai)",
                "フォルダ {} のサブツリーが連続していません（トラック {} が位置 {} で親ブロックから離れています）",
                "폴더 {}의 서브트리가 연속되지 않습니다(트랙 {}가 위치 {}에서 부모 블록을 벗어남)",
                "поддерево папки {} не непрерывно (дорожка {} на позиции {} выходит из родительского блока)",
                "der Teilbaum von Ordner {} ist nicht zusammenhängend (Spur {} an Position {} verlässt den Elternblock)",
            ],
            Self::UnknownMoveField => [
                "未知字段 `{}`（yeban_move_track.moves[] 只接受 trackId/trackName/trackIndex/newIndex）",
                "unknown field `{}` (yeban_move_track.moves[] accepts only trackId/trackName/trackIndex/newIndex)",
                "champ inconnu `{}` (yeban_move_track.moves[] n'accepte que trackId/trackName/trackIndex/newIndex)",
                "campo desconocido `{}` (yeban_move_track.moves[] solo acepta trackId/trackName/trackIndex/newIndex)",
                "campo desconhecido `{}` (yeban_move_track.moves[] aceita apenas trackId/trackName/trackIndex/newIndex)",
                "未知のフィールド `{}`（yeban_move_track.moves[] は trackId/trackName/trackIndex/newIndex のみ受け付けます）",
                "알 수 없는 필드 `{}`(yeban_move_track.moves[]는 trackId/trackName/trackIndex/newIndex만 받습니다)",
                "неизвестное поле `{}` (yeban_move_track.moves[] принимает только trackId/trackName/trackIndex/newIndex)",
                "unbekanntes Feld `{}` (yeban_move_track.moves[] akzeptiert nur trackId/trackName/trackIndex/newIndex)",
            ],
            Self::UnknownMoveFieldNextStep => [
                "删除未知字段；移动文件夹请传目标文件夹根轨的 trackId/trackName/trackIndex 与 newIndex，服务端会移动整棵子树",
                "remove the unknown field; to move a folder, pass the folder root track's trackId/trackName/trackIndex and newIndex and the server moves the whole subtree",
                "supprimez le champ inconnu ; pour déplacer un dossier, passez le trackId/trackName/trackIndex de la racine du dossier et newIndex, le serveur déplace tout le sous-arbre",
                "elimina el campo desconocido; para mover una carpeta, pasa el trackId/trackName/trackIndex de la raíz de la carpeta y newIndex, el servidor mueve todo el subárbol",
                "remova o campo desconhecido; para mover uma pasta, passe o trackId/trackName/trackIndex da raiz da pasta e newIndex, o servidor move a subárvore inteira",
                "未知のフィールドを削除してください。フォルダを移動するにはフォルダルートの trackId/trackName/trackIndex と newIndex を渡すと、サーバーがサブツリー全体を移動します",
                "알 수 없는 필드를 제거하세요. 폴더를 이동하려면 폴더 루트 트랙의 trackId/trackName/trackIndex와 newIndex를 전달하면 서버가 서브트리 전체를 이동합니다",
                "удалите неизвестное поле; чтобы переместить папку, передайте trackId/trackName/trackIndex корня папки и newIndex, сервер переместит всё поддерево",
                "entfernen Sie das unbekannte Feld; um einen Ordner zu verschieben, übergeben Sie trackId/trackName/trackIndex der Ordnerwurzel und newIndex, der Server verschiebt den ganzen Teilbaum",
            ],
            Self::TrackIdsEmpty => [
                "`trackIds` 不能为空数组：省略它（或给 null）才是导出全部轨",
                "`trackIds` must not be an empty array: omit it (or pass null) to export all tracks",
                "`trackIds` ne doit pas être un tableau vide : omettez-le (ou passez null) pour exporter toutes les pistes",
                "`trackIds` no debe ser un arreglo vacío: omítelo (o pasa null) para exportar todas las pistas",
                "`trackIds` não deve ser um array vazio: omita-o (ou passe null) para exportar todas as faixas",
                "`trackIds` は空配列であってはなりません：全トラックを書き出すには省略（または null）してください",
                "`trackIds`는 빈 배열이어서는 안 됩니다: 모든 트랙을 내보내려면 생략하거나 null을 전달하세요",
                "`trackIds` не должен быть пустым массивом: опустите его (или передайте null), чтобы экспортировать все дорожки",
                "`trackIds` darf kein leeres Array sein: Lassen Sie es weg (oder übergeben Sie null), um alle Spuren zu exportieren",
            ],
            Self::TrackIdsItemNotUlid => [
                "`trackIds` 的每一项必须是 26 字符 ULID 字符串",
                "every `trackIds` item must be a 26-character ULID string",
                "chaque élément de `trackIds` doit être une chaîne ULID de 26 caractères",
                "cada elemento de `trackIds` debe ser una cadena ULID de 26 caracteres",
                "cada item de `trackIds` deve ser uma string ULID de 26 caracteres",
                "`trackIds` の各項目は 26 文字の ULID 文字列でなければなりません",
                "`trackIds`의 각 항목은 26자 ULID 문자열이어야 합니다",
                "каждый элемент `trackIds` должен быть строкой ULID из 26 символов",
                "jedes Element von `trackIds` muss eine ULID-Zeichenkette mit 26 Zeichen sein",
            ],
            Self::TrackIdsItemInvalidUlid => [
                "`trackIds` 里有一项不是合法 ULID：{}",
                "one `trackIds` item is not a valid ULID: {}",
                "un élément de `trackIds` n'est pas un ULID valide : {}",
                "un elemento de `trackIds` no es un ULID válido: {}",
                "um item de `trackIds` não é um ULID válido: {}",
                "`trackIds` の項目の1つが合法な ULID ではありません：{}",
                "`trackIds` 항목 중 하나가 유효한 ULID가 아닙니다: {}",
                "один элемент `trackIds` не является допустимым ULID: {}",
                "ein Element von `trackIds` ist keine gültige ULID: {}",
            ],
            Self::TrackIdsNotArray => [
                "`trackIds` 必须是字符串数组",
                "`trackIds` must be an array of strings",
                "`trackIds` doit être un tableau de chaînes",
                "`trackIds` debe ser un arreglo de cadenas",
                "`trackIds` deve ser um array de strings",
                "`trackIds` は文字列の配列でなければなりません",
                "`trackIds`는 문자열 배열이어야 합니다",
                "`trackIds` должен быть массивом строк",
                "`trackIds` muss ein Array von Zeichenketten sein",
            ],
            Self::OpsNotArray => [
                "`ops` 必须是数组",
                "`ops` must be an array",
                "`ops` doit être un tableau",
                "`ops` debe ser un arreglo",
                "`ops` deve ser um array",
                "`ops` は配列でなければなりません",
                "`ops`는 배열이어야 합니다",
                "`ops` должен быть массивом",
                "`ops` muss ein Array sein",
            ],
            Self::OpsEmpty => [
                "`ops` 不得为空数组（空操作不是一次编辑请求）",
                "`ops` must not be an empty array (an empty operation list is not an edit request)",
                "`ops` ne doit pas être un tableau vide (une liste d'opérations vide n'est pas une demande de modification)",
                "`ops` no debe ser un arreglo vacío (una lista de operaciones vacía no es una solicitud de edición)",
                "`ops` não deve ser um array vazio (uma lista de operações vazia não é um pedido de edição)",
                "`ops` は空配列であってはなりません（空の操作リストは編集リクエストではありません）",
                "`ops`는 빈 배열이어서는 안 됩니다(빈 작업 목록은 편집 요청이 아닙니다)",
                "`ops` не должен быть пустым массивом (пустой список операций — не запрос на редактирование)",
                "`ops` darf kein leeres Array sein (eine leere Operationsliste ist keine Bearbeitungsanfrage)",
            ],
            Self::OpsBatchMutuallyExclusive => [
                "`ops[{}]`：`{}` 与 `{}` 互斥，只能给一种",
                "`ops[{}]`: `{}` and `{}` are mutually exclusive",
                "`ops[{}]` : `{}` et `{}` sont mutuellement exclusifs",
                "`ops[{}]`: `{}` y `{}` son mutuamente excluyentes",
                "`ops[{}]`: `{}` e `{}` são mutuamente exclusivos",
                "`ops[{}]`：`{}` と `{}` は相互排他的です",
                "`ops[{}]`: `{}`와 `{}`는 서로 배타적입니다",
                "`ops[{}]`: `{}` и `{}` взаимоисключающие",
                "`ops[{}]`: `{}` und `{}` schließen sich gegenseitig aus",
            ],
            Self::OpsBatchNotArray => [
                "`ops[{}].{}` 必须是非空的 ULID 字符串数组",
                "`ops[{}].{}` must be a non-empty array of ULID strings",
                "`ops[{}].{}` doit être un tableau non vide de chaînes ULID",
                "`ops[{}].{}` debe ser un arreglo no vacío de cadenas ULID",
                "`ops[{}].{}` deve ser um array não vazio de strings ULID",
                "`ops[{}].{}` は空でない ULID 文字列の配列でなければなりません",
                "`ops[{}].{}`는 비어 있지 않은 ULID 문자열 배열이어야 합니다",
                "`ops[{}].{}` должен быть непустым массивом строк ULID",
                "`ops[{}].{}` muss ein nicht leeres Array von ULID-Zeichenketten sein",
            ],
            Self::OpsBatchEmpty => [
                "`ops[{}].{}` 不能为空",
                "`ops[{}].{}` must not be empty",
                "`ops[{}].{}` ne doit pas être vide",
                "`ops[{}].{}` no debe estar vacío",
                "`ops[{}].{}` não deve estar vazio",
                "`ops[{}].{}` は空であってはなりません",
                "`ops[{}].{}`는 비어 있어서는 안 됩니다",
                "`ops[{}].{}` не должен быть пустым",
                "`ops[{}].{}` darf nicht leer sein",
            ],
            Self::OpsBatchTooLarge => [
                "`ops[{}].{}` 有 {} 项，超过批量上限 {}；请把选区分成每批至多 {} 个 id 后重试（什么都没应用）",
                "`ops[{}].{}` has {} entries, over the batch limit of {}; split the selection into chunks of at most {} ids and retry (nothing was applied)",
                "`ops[{}].{}` compte {} éléments, au-delà de la limite de lot de {} ; divisez la sélection en groupes d'au plus {} id et réessayez (rien n'a été appliqué)",
                "`ops[{}].{}` tiene {} elementos, por encima del límite de lote de {}; divide la selección en grupos de como máximo {} id y reintenta (no se aplicó nada)",
                "`ops[{}].{}` tem {} itens, acima do limite de lote de {}; divida a seleção em grupos de no máximo {} ids e tente novamente (nada foi aplicado)",
                "`ops[{}].{}` は {} 件で、バッチ上限 {} を超えています。選択を最大 {} 件の id ごとのまとまりに分けて再試行してください（何も適用されていません）",
                "`ops[{}].{}`에 {}개 항목이 있어 배치 상한 {}개를 초과합니다. 선택을 최대 {}개 id 단위로 나누어 다시 시도하세요(아무것도 적용되지 않았습니다)",
                "`ops[{}].{}` содержит {} элементов, что превышает лимит пакета {}; разделите выбор на части не более чем по {} id и повторите (ничего не было применено)",
                "`ops[{}].{}` hat {} Einträge und überschreitet das Batch-Limit von {}; teilen Sie die Auswahl in Gruppen von höchstens {} IDs und versuchen Sie es erneut (es wurde nichts angewendet)",
            ],
            Self::OpsBatchEntryNotString => [
                "`ops[{}].{}` 的每一项必须是字符串",
                "`ops[{}].{}` entries must be strings",
                "les éléments de `ops[{}].{}` doivent être des chaînes",
                "los elementos de `ops[{}].{}` deben ser cadenas",
                "os itens de `ops[{}].{}` devem ser strings",
                "`ops[{}].{}` の各項目は文字列でなければなりません",
                "`ops[{}].{}`의 각 항목은 문자열이어야 합니다",
                "элементы `ops[{}].{}` должны быть строками",
                "Einträge in `ops[{}].{}` müssen Zeichenketten sein",
            ],
            Self::PointsNotArray => [
                "`points` 必须是非空数组，元素为 {tick, value, curve?, pointId?}",
                "`points` must be a non-empty array of {tick, value, curve?, pointId?}",
                "`points` doit être un tableau non vide d'objets {tick, value, curve?, pointId?}",
                "`points` debe ser un arreglo no vacío de objetos {tick, value, curve?, pointId?}",
                "`points` deve ser um array não vazio de objetos {tick, value, curve?, pointId?}",
                "`points` は {tick, value, curve?, pointId?} の空でない配列でなければなりません",
                "`points`는 {tick, value, curve?, pointId?}의 비어 있지 않은 배열이어야 합니다",
                "`points` должен быть непустым массивом объектов {tick, value, curve?, pointId?}",
                "`points` muss ein nicht leeres Array aus {tick, value, curve?, pointId?} sein",
            ],
            Self::PointsCountOutOfRange => [
                "`points` 长度 {} 必须在 1..=10000",
                "`points` length {} must be in 1..=10000",
                "la longueur de `points` ({}) doit être dans 1..=10000",
                "la longitud de `points` ({}) debe estar en 1..=10000",
                "o comprimento de `points` ({}) deve estar em 1..=10000",
                "`points` の長さ {} は 1..=10000 でなければなりません",
                "`points` 길이 {}는 1..=10000 범위여야 합니다",
                "длина `points` ({}) должна быть в диапазоне 1..=10000",
                "die Länge von `points` ({}) muss in 1..=10000 liegen",
            ],
            Self::PlacementIdsNotArray => [
                "`placement.placementIds` 必须是字符串数组，实际收到 {}",
                "`placement.placementIds` must be an array of strings, got {}",
                "`placement.placementIds` doit être un tableau de chaînes, reçu {}",
                "`placement.placementIds` debe ser un arreglo de cadenas, recibido {}",
                "`placement.placementIds` deve ser um array de strings, recebido {}",
                "`placement.placementIds` は文字列の配列でなければなりません（受信：{}）",
                "`placement.placementIds`는 문자열 배열이어야 합니다(받음: {})",
                "`placement.placementIds` должен быть массивом строк, получено {}",
                "`placement.placementIds` muss ein Array von Zeichenketten sein, erhalten {}",
            ],
            Self::PlacementIdsEmpty => [
                "`placement.placementIds` 不能为空数组（批量 move 至少 1 条）",
                "`placement.placementIds` must not be an empty array (a batch move needs at least 1 entry)",
                "`placement.placementIds` ne doit pas être un tableau vide (un déplacement par lot exige au moins 1 élément)",
                "`placement.placementIds` no debe ser un arreglo vacío (un movimiento por lote necesita al menos 1 elemento)",
                "`placement.placementIds` não deve ser um array vazio (um movimento em lote precisa de pelo menos 1 item)",
                "`placement.placementIds` は空配列であってはなりません（バッチ move には少なくとも 1 件必要です）",
                "`placement.placementIds`는 빈 배열이어서는 안 됩니다(배치 move에는 최소 1개 항목이 필요합니다)",
                "`placement.placementIds` не должен быть пустым массивом (пакетное перемещение требует минимум 1 элемент)",
                "`placement.placementIds` darf kein leeres Array sein (ein Batch-Move braucht mindestens 1 Eintrag)",
            ],
            Self::CategoriesNotArray => [
                "`categories` 必须是字符串数组",
                "`categories` must be an array of strings",
                "`categories` doit être un tableau de chaînes",
                "`categories` debe ser un arreglo de cadenas",
                "`categories` deve ser um array de strings",
                "`categories` は文字列の配列でなければなりません",
                "`categories`는 문자열 배열이어야 합니다",
                "`categories` должен быть массивом строк",
                "`categories` muss ein Array von Zeichenketten sein",
            ],
            Self::CategoriesItemNotString => [
                "`categories` 里的每一项必须是字符串",
                "every entry in `categories` must be a string",
                "chaque élément de `categories` doit être une chaîne",
                "cada elemento de `categories` debe ser una cadena",
                "cada item de `categories` deve ser uma string",
                "`categories` の各項目は文字列でなければなりません",
                "`categories`의 각 항목은 문자열이어야 합니다",
                "каждый элемент `categories` должен быть строкой",
                "jeder Eintrag in `categories` muss eine Zeichenkette sein",
            ],
            Self::CategoriesUnknown => [
                "`categories` 含未知类别 `{}`（只认 instrument/strip/effects/sends/macros/mix）",
                "`categories` contains unknown category `{}` (only instrument/strip/effects/sends/macros/mix are recognized)",
                "`categories` contient une catégorie inconnue `{}` (seules instrument/strip/effects/sends/macros/mix sont reconnues)",
                "`categories` contiene una categoría desconocida `{}` (solo se reconocen instrument/strip/effects/sends/macros/mix)",
                "`categories` contém uma categoria desconhecida `{}` (apenas instrument/strip/effects/sends/macros/mix são reconhecidas)",
                "`categories` に未知のカテゴリ `{}` が含まれています（instrument/strip/effects/sends/macros/mix のみ認識）",
                "`categories`에 알 수 없는 범주 `{}`가 있습니다(instrument/strip/effects/sends/macros/mix만 인식)",
                "`categories` содержит неизвестную категорию `{}` (распознаются только instrument/strip/effects/sends/macros/mix)",
                "`categories` enthält eine unbekannte Kategorie `{}` (erkannt werden nur instrument/strip/effects/sends/macros/mix)",
            ],
            Self::CategoriesEmpty => [
                "`categories` 不能为空数组：至少选一类（instrument/strip/effects/sends/macros/mix）；全部省略 = 六类全选",
                "`categories` must not be an empty array: pick at least one category (instrument/strip/effects/sends/macros/mix); omit it entirely to select all six",
                "`categories` ne doit pas être un tableau vide : choisissez au moins une catégorie (instrument/strip/effects/sends/macros/mix) ; omettez-le entièrement pour sélectionner les six",
                "`categories` no debe ser un arreglo vacío: elige al menos una categoría (instrument/strip/effects/sends/macros/mix); omítelo por completo para seleccionar las seis",
                "`categories` não deve ser um array vazio: escolha pelo menos uma categoria (instrument/strip/effects/sends/macros/mix); omita-o por completo para selecionar as seis",
                "`categories` は空配列であってはなりません：少なくとも1つのカテゴリを選んでください（instrument/strip/effects/sends/macros/mix）。全6カテゴリを選ぶには完全に省略してください",
                "`categories`는 빈 배열이어서는 안 됩니다: 최소 하나의 범주를 선택하세요(instrument/strip/effects/sends/macros/mix). 여섯 범주를 모두 선택하려면 완전히 생략하세요",
                "`categories` не должен быть пустым массивом: выберите хотя бы одну категорию (instrument/strip/effects/sends/macros/mix); опустите параметр полностью, чтобы выбрать все шесть",
                "`categories` darf kein leeres Array sein: Wählen Sie mindestens eine Kategorie (instrument/strip/effects/sends/macros/mix); lassen Sie den Parameter ganz weg, um alle sechs zu wählen",
            ],
            Self::OnsetsRequired => [
                "`onsets` 必须是非空的粗 onset 秒数数组",
                "`onsets` must be a non-empty array of coarse onset times in seconds",
                "`onsets` doit être un tableau non vide de temps d'onset approximatifs en secondes",
                "`onsets` debe ser un arreglo no vacío de tiempos de onset aproximados en segundos",
                "`onsets` deve ser um array não vazio de tempos de onset aproximados em segundos",
                "`onsets` は粗い onset 秒数の空でない配列でなければなりません",
                "`onsets`는 대략적인 onset 시간(초)의 비어 있지 않은 배열이어야 합니다",
                "`onsets` должен быть непустым массивом приблизительных времён онсетов в секундах",
                "`onsets` muss ein nicht leeres Array grober Onset-Zeiten in Sekunden sein",
            ],
            Self::OnsetsEmpty => [
                "`onsets` 不能为空数组（没有粗 onset 就没有可提取的段）",
                "`onsets` must not be an empty array (without coarse onsets there are no segments to extract)",
                "`onsets` ne doit pas être un tableau vide (sans onsets approximatifs, il n'y a aucun segment à extraire)",
                "`onsets` no debe ser un arreglo vacío (sin onsets aproximados no hay segmentos que extraer)",
                "`onsets` não deve ser um array vazio (sem onsets aproximados não há segmentos para extrair)",
                "`onsets` は空配列であってはなりません（粗い onset がなければ抽出できる区間がありません）",
                "`onsets`는 빈 배열이어서는 안 됩니다(대략적인 onset이 없으면 추출할 구간이 없습니다)",
                "`onsets` не должен быть пустым массивом (без приблизительных онсетов нет сегментов для извлечения)",
                "`onsets` darf kein leeres Array sein (ohne grobe Onsets gibt es keine zu extrahierenden Segmente)",
            ],
            Self::RefUlidNotString => [
                "`{}` 必须是 26 字符 ULID 字符串",
                "`{}` must be a 26-character ULID string",
                "`{}` doit être une chaîne ULID de 26 caractères",
                "`{}` debe ser una cadena ULID de 26 caracteres",
                "`{}` deve ser uma string ULID de 26 caracteres",
                "`{}` は26文字の ULID 文字列でなければなりません",
                "`{}`는 26자 ULID 문자열이어야 합니다",
                "`{}` должен быть строкой ULID из 26 символов",
                "`{}` muss eine ULID-Zeichenkette mit 26 Zeichen sein",
            ],
            Self::RefUlidInvalid => [
                "`{}` 不是合法 ULID: {}",
                "`{}` is not a valid ULID: {}",
                "`{}` n'est pas un ULID valide : {}",
                "`{}` no es un ULID válido: {}",
                "`{}` não é um ULID válido: {}",
                "`{}` は有効な ULID ではありません: {}",
                "`{}`는 유효한 ULID가 아닙니다: {}",
                "`{}` не является допустимым ULID: {}",
                "`{}` ist keine gültige ULID: {}",
            ],
            Self::RefNameNotString => [
                "`{}` 必须是字符串",
                "`{}` must be a string",
                "`{}` doit être une chaîne",
                "`{}` debe ser una cadena",
                "`{}` deve ser uma string",
                "`{}` は文字列でなければなりません",
                "`{}`는 문자열이어야 합니다",
                "`{}` должен быть строкой",
                "`{}` muss eine Zeichenkette sein",
            ],
            Self::RefNameEmpty => [
                "`{}` 不得为空字符串",
                "`{}` must not be an empty string",
                "`{}` ne doit pas être une chaîne vide",
                "`{}` no debe ser una cadena vacía",
                "`{}` não deve ser uma string vazia",
                "`{}` は空文字列であってはなりません",
                "`{}`는 빈 문자열이어서는 안 됩니다",
                "`{}` не должен быть пустой строкой",
                "`{}` darf keine leere Zeichenkette sein",
            ],
            Self::RefIndexNotNonNegative => [
                "`{}` 必须是非负整数",
                "`{}` must be a non-negative integer",
                "`{}` doit être un entier non négatif",
                "`{}` debe ser un entero no negativo",
                "`{}` deve ser um inteiro não negativo",
                "`{}` は非負整数でなければなりません",
                "`{}`는 음이 아닌 정수여야 합니다",
                "`{}` должен быть неотрицательным целым числом",
                "`{}` muss eine nichtnegative ganze Zahl sein",
            ],
            Self::RefIndexTooLarge => [
                "`{}` 超出 usize 表示范围",
                "`{}` exceeds the usize range",
                "`{}` dépasse la plage de usize",
                "`{}` supera el rango de usize",
                "`{}` excede o intervalo de usize",
                "`{}` は usize の範囲を超えています",
                "`{}`가 usize 범위를 초과합니다",
                "`{}` выходит за диапазон usize",
                "`{}` überschreitet den usize-Bereich",
            ],
            Self::MissingTrackRef => [
                "缺少音轨寻址：`trackId` / `trackName` / `trackIndex` 至少给一个 （按 ULID、按名、按显示序号三选一）",
                "missing track reference: give at least one of `trackId` / `trackName` / `trackIndex` (by ULID, by name, or by display index)",
                "référence de piste manquante : donnez au moins un de `trackId` / `trackName` / `trackIndex` (par ULID, par nom ou par index d'affichage)",
                "falta la referencia de pista: da al menos uno de `trackId` / `trackName` / `trackIndex` (por ULID, por nombre o por índice de visualización)",
                "referência de faixa ausente: informe pelo menos um de `trackId` / `trackName` / `trackIndex` (por ULID, por nome ou por índice de exibição)",
                "トラック参照がありません：`trackId` / `trackName` / `trackIndex` の少なくとも1つを指定してください（ULID、名前、表示インデックスのいずれか）",
                "트랙 참조가 없습니다: `trackId` / `trackName` / `trackIndex` 중 최소 하나를 지정하세요(ULID, 이름, 표시 인덱스 중 하나)",
                "отсутствует ссылка на дорожку: укажите хотя бы одно из `trackId` / `trackName` / `trackIndex` (по ULID, по имени или по отображаемому индексу)",
                "fehlende Spur-Referenz: Geben Sie mindestens eines von `trackId` / `trackName` / `trackIndex` an (per ULID, Name oder Anzeigeindex)",
            ],
            Self::RefConflict => [
                "并存的 {} 引用指向不同实体（不猜）：{}",
                "coexisting {} references point to different entities (not guessing): {}",
                "les références {} coexistantes pointent vers des entités différentes (sans deviner) : {}",
                "las referencias {} coexistentes apuntan a entidades distintas (sin adivinar): {}",
                "as referências {} coexistentes apontam para entidades diferentes (sem adivinhar): {}",
                "併存する {} 参照が異なるエンティティを指しています（推測しません）：{}",
                "함께 제공된 {} 참조가 서로 다른 엔터티를 가리킵니다(추측하지 않음): {}",
                "сосуществующие ссылки {} указывают на разные сущности (без догадок): {}",
                "gleichzeitig gegebene {}-Referenzen zeigen auf verschiedene Entitäten (kein Raten): {}",
            ],
            Self::RefConflictHint => [
                "{} 只给一个，或确认它们指向同一实体",
                "give only one of {}, or confirm they point to the same entity",
                "ne donnez qu'un seul de {}, ou confirmez qu'ils pointent vers la même entité",
                "da solo uno de {}, o confirma que apuntan a la misma entidad",
                "informe apenas um de {}, ou confirme que apontam para a mesma entidade",
                "{} は1つだけ指定するか、同じエンティティを指すことを確認してください",
                "{} 중 하나만 지정하거나, 같은 엔터티를 가리키는지 확인하세요",
                "укажите только одно из {}, либо подтвердите, что они указывают на одну сущность",
                "Geben Sie nur eines von {} an, oder bestätigen Sie, dass sie auf dieselbe Entität zeigen",
            ],
            Self::TrackNotFoundByName => [
                "没有名为 `{}` 的音轨",
                "no track named `{}`",
                "aucune piste nommée `{}`",
                "no hay ninguna pista llamada `{}`",
                "nenhuma faixa chamada `{}`",
                "`{}` という名前のトラックはありません",
                "`{}`라는 이름의 트랙이 없습니다",
                "нет дорожки с именем `{}`",
                "keine Spur mit dem Namen `{}`",
            ],
            Self::TrackNotFoundByNameHint => [
                "用 yeban_query_project 或 get_song_overview 列出音轨名，或给 trackId/trackIndex 精确指名",
                "use yeban_query_project or get_song_overview to list track names, or give trackId/trackIndex to name it exactly",
                "utilisez yeban_query_project ou get_song_overview pour lister les noms de pistes, ou donnez trackId/trackIndex pour la désigner exactement",
                "usa yeban_query_project o get_song_overview para listar los nombres de pista, o da trackId/trackIndex para nombrarla con exactitud",
                "use yeban_query_project ou get_song_overview para listar os nomes das faixas, ou informe trackId/trackIndex para nomeá-la com exatidão",
                "yeban_query_project または get_song_overview でトラック名を一覧するか、trackId/trackIndex で正確に指定してください",
                "yeban_query_project 또는 get_song_overview로 트랙 이름을 나열하거나, trackId/trackIndex로 정확히 지정하세요",
                "используйте yeban_query_project или get_song_overview, чтобы перечислить имена дорожек, либо укажите trackId/trackIndex для точного указания",
                "Listen Sie die Spurnamen mit yeban_query_project oder get_song_overview auf, oder geben Sie trackId/trackIndex für eine genaue Angabe an",
            ],
            Self::AmbiguousTrackName => [
                "音轨名 `{}` 有 {} 个命中，无法唯一确定（不猜）",
                "track name `{}` matches {} tracks and cannot be resolved uniquely (not guessing)",
                "le nom de piste `{}` correspond à {} pistes et ne peut pas être résolu de façon unique (sans deviner)",
                "el nombre de pista `{}` coincide con {} pistas y no puede resolverse de forma única (sin adivinar)",
                "o nome de faixa `{}` corresponde a {} faixas e não pode ser resolvido de forma única (sem adivinhar)",
                "トラック名 `{}` は {} 件に一致し、一意に特定できません（推測しません）",
                "트랙 이름 `{}`가 {}개 트랙과 일치해 하나로 특정할 수 없습니다(추측하지 않음)",
                "имя дорожки `{}` соответствует {} дорожкам и не может быть определено однозначно (без догадок)",
                "Der Spurname `{}` trifft {} Spuren und kann nicht eindeutig aufgelöst werden (kein Raten)",
            ],
            Self::AmbiguousTrackNameHint => [
                "给 trackId 或 trackIndex 精确指名要操作的那一条（index 是显示顺序里的位置，不含主总线）",
                "give trackId or trackIndex to name the exact track to operate on (index is the position in display order, excluding the master bus)",
                "donnez trackId ou trackIndex pour désigner exactement la piste à traiter (index est la position dans l'ordre d'affichage, hors bus principal)",
                "da trackId o trackIndex para nombrar con exactitud la pista a operar (index es la posición en el orden de visualización, sin el bus principal)",
                "informe trackId ou trackIndex para nomear com exatidão a faixa a operar (index é a posição na ordem de exibição, sem o barramento principal)",
                "trackId または trackIndex で操作対象のトラックを正確に指定してください（index は表示順の位置で、マスターバスを含みません）",
                "trackId 또는 trackIndex로 작업할 트랙을 정확히 지정하세요(index는 표시 순서에서의 위치이며 마스터 버스를 제외합니다)",
                "укажите trackId или trackIndex, чтобы точно назвать дорожку для операции (index — позиция в порядке отображения, без главной шины)",
                "Geben Sie trackId oder trackIndex an, um die zu bearbeitende Spur genau zu benennen (index ist die Position in der Anzeigereihenfolge, ohne Master-Bus)",
            ],
            Self::TrackIndexOutOfBoundsRef => [
                "trackIndex {} 越界：显示顺序只有 {} 条轨",
                "trackIndex {} is out of bounds: display order has only {} tracks",
                "trackIndex {} est hors limites : l'ordre d'affichage ne compte que {} pistes",
                "trackIndex {} está fuera de rango: el orden de visualización solo tiene {} pistas",
                "trackIndex {} está fora do intervalo: a ordem de exibição tem apenas {} faixas",
                "trackIndex {} は範囲外です：表示順には {} トラックしかありません",
                "trackIndex {}가 범위를 벗어났습니다: 표시 순서에는 {}개 트랙만 있습니다",
                "trackIndex {} вне диапазона: в порядке отображения всего {} дорожек",
                "trackIndex {} ist außerhalb des Bereichs: Die Anzeigereihenfolge hat nur {} Spuren",
            ],
            Self::TrackIndexOutOfBoundsRefHint => [
                "trackIndex 是显示顺序里的位置（0 起，不含主总线）；用 yeban_query_project 看当前顺序",
                "trackIndex is the position in display order (0-based, excluding the master bus); use yeban_query_project to see the current order",
                "trackIndex est la position dans l'ordre d'affichage (à partir de 0, hors bus principal) ; utilisez yeban_query_project pour voir l'ordre actuel",
                "trackIndex es la posición en el orden de visualización (desde 0, sin el bus principal); usa yeban_query_project para ver el orden actual",
                "trackIndex é a posição na ordem de exibição (a partir de 0, sem o barramento principal); use yeban_query_project para ver a ordem atual",
                "trackIndex は表示順の位置です（0始まり、マスターバスを含みません）。yeban_query_project で現在の順序を確認してください",
                "trackIndex는 표시 순서에서의 위치입니다(0부터, 마스터 버스 제외). yeban_query_project로 현재 순서를 확인하세요",
                "trackIndex — позиция в порядке отображения (с 0, без главной шины); используйте yeban_query_project, чтобы увидеть текущий порядок",
                "trackIndex ist die Position in der Anzeigereihenfolge (0-basiert, ohne Master-Bus); sehen Sie sich die aktuelle Reihenfolge mit yeban_query_project an",
            ],
            Self::ClipNotFoundByName => [
                "没有名为 `{}` 的片段",
                "no clip named `{}`",
                "aucun clip nommé `{}`",
                "no hay ningún clip llamado `{}`",
                "nenhum clipe chamado `{}`",
                "`{}` という名前のクリップはありません",
                "`{}`라는 이름의 클립이 없습니다",
                "нет клипа с именем `{}`",
                "kein Clip mit dem Namen `{}`",
            ],
            Self::ClipNotFoundByNameHint => [
                "用 yeban_query_project 列出片段池条目名，或给 clipId 精确指名",
                "use yeban_query_project to list clip pool entry names, or give clipId to name it exactly",
                "utilisez yeban_query_project pour lister les noms des entrées du pool de clips, ou donnez clipId pour le désigner exactement",
                "usa yeban_query_project para listar los nombres de entradas del pool de clips, o da clipId para nombrarlo con exactitud",
                "use yeban_query_project para listar os nomes das entradas do pool de clipes, ou informe clipId para nomeá-lo com exatidão",
                "yeban_query_project でクリッププールの項目名を一覧するか、clipId で正確に指定してください",
                "yeban_query_project로 클립 풀 항목 이름을 나열하거나, clipId로 정확히 지정하세요",
                "используйте yeban_query_project, чтобы перечислить имена записей пула клипов, либо укажите clipId для точного указания",
                "Listen Sie die Namen der Clip-Pool-Einträge mit yeban_query_project auf, oder geben Sie clipId für eine genaue Angabe an",
            ],
            Self::AmbiguousClipName => [
                "片段名 `{}` 有 {} 个命中，无法唯一确定（不猜）",
                "clip name `{}` matches {} clips and cannot be resolved uniquely (not guessing)",
                "le nom de clip `{}` correspond à {} clips et ne peut pas être résolu de façon unique (sans deviner)",
                "el nombre de clip `{}` coincide con {} clips y no puede resolverse de forma única (sin adivinar)",
                "o nome de clipe `{}` corresponde a {} clipes e não pode ser resolvido de forma única (sem adivinhar)",
                "クリップ名 `{}` は {} 件に一致し、一意に特定できません（推測しません）",
                "클립 이름 `{}`가 {}개 클립과 일치해 하나로 특정할 수 없습니다(추측하지 않음)",
                "имя клипа `{}` соответствует {} клипам и не может быть определено однозначно (без догадок)",
                "Der Clipname `{}` trifft {} Clips und kann nicht eindeutig aufgelöst werden (kein Raten)",
            ],
            Self::AmbiguousClipNameHint => [
                "给 clipId 精确指名要编辑的那一条",
                "give clipId to name the exact clip to edit",
                "donnez clipId pour désigner exactement le clip à modifier",
                "da clipId para nombrar con exactitud el clip a editar",
                "informe clipId para nomear com exatidão o clipe a editar",
                "clipId で編集対象のクリップを正確に指定してください",
                "clipId로 편집할 클립을 정확히 지정하세요",
                "укажите clipId, чтобы точно назвать клип для редактирования",
                "Geben Sie clipId an, um den zu bearbeitenden Clip genau zu benennen",
            ],
            Self::ClipNameNotExistingWithClipId => [
                "`clipName` (`{}`) 在片段池里不存在，且本次已给 `clipId` ({})；`create: false` 时 clipName 只能引用与 clipId 相同的现有片段（新片段标签请配 `create: true`）",
                "`clipName` (`{}`) does not exist in the clip pool, and `clipId` ({}) was also given; with `create: false`, clipName may only reference the same existing clip as clipId (use `create: true` for a new clip label)",
                "`clipName` (`{}`) n'existe pas dans le pool de clips, et `clipId` ({}) a aussi été donné ; avec `create: false`, clipName ne peut référencer que le même clip existant que clipId (utilisez `create: true` pour une nouvelle étiquette de clip)",
                "`clipName` (`{}`) no existe en el pool de clips, y también se dio `clipId` ({}); con `create: false`, clipName solo puede referenciar el mismo clip existente que clipId (usa `create: true` para una etiqueta de clip nuevo)",
                "`clipName` (`{}`) não existe no pool de clipes, e `clipId` ({}) também foi informado; com `create: false`, clipName só pode referenciar o mesmo clipe existente que clipId (use `create: true` para um novo rótulo de clipe)",
                "`clipName` (`{}`) はクリッププールに存在せず、`clipId` ({}) も指定されています。`create: false` の場合、clipName は clipId と同じ既存クリップしか参照できません（新しいクリップラベルには `create: true` を使ってください）",
                "`clipName`(`{}`)이 클립 풀에 없으며 `clipId`({})도 함께 지정되었습니다. `create: false`일 때 clipName은 clipId와 같은 기존 클립만 참조할 수 있습니다(새 클립 레이블에는 `create: true`를 사용하세요)",
                "`clipName` (`{}`) отсутствует в пуле клипов, а `clipId` ({}) также указан; при `create: false` clipName может ссылаться только на тот же существующий клип, что и clipId (используйте `create: true` для новой метки клипа)",
                "`clipName` (`{}`) existiert nicht im Clip-Pool, und `clipId` ({}) wurde ebenfalls angegeben; mit `create: false` darf clipName nur denselben vorhandenen Clip wie clipId referenzieren (verwenden Sie `create: true` für eine neue Clip-Bezeichnung)",
            ],
            Self::ClipNameNotExistingWithClipIdHint => [
                "编辑现有片段时只给 `clipId`（要改名请用片段改名操作）；`create: true` 时 `clipName` 才是新片段标签",
                "when editing an existing clip give only `clipId` (use the clip rename operation to rename); `clipName` is a new clip label only with `create: true`",
                "pour modifier un clip existant, ne donnez que `clipId` (utilisez l'opération de renommage de clip pour renommer) ; `clipName` n'est une nouvelle étiquette de clip qu'avec `create: true`",
                "al editar un clip existente da solo `clipId` (usa la operación de renombrar clip para renombrar); `clipName` es una etiqueta de clip nuevo solo con `create: true`",
                "ao editar um clipe existente informe apenas `clipId` (use a operação de renomear clipe para renomear); `clipName` é um novo rótulo de clipe apenas com `create: true`",
                "既存クリップを編集する場合は `clipId` のみを指定してください（名前変更はクリップ名変更操作を使ってください）。`clipName` が新しいクリップラベルになるのは `create: true` の場合のみです",
                "기존 클립을 편집할 때는 `clipId`만 지정하세요(이름 변경은 클립 이름 변경 작업을 사용하세요). `clipName`은 `create: true`일 때만 새 클립 레이블입니다",
                "при редактировании существующего клипа указывайте только `clipId` (для переименования используйте операцию переименования клипа); `clipName` является новой меткой клипа только при `create: true`",
                "Geben Sie beim Bearbeiten eines vorhandenen Clips nur `clipId` an (verwenden Sie zum Umbenennen die Clip-Umbenennungsoperation); `clipName` ist nur mit `create: true` eine neue Clip-Bezeichnung",
            ],
            Self::SectionNotFoundByName => [
                "没有名为 `{}` 的段落",
                "no section named `{}`",
                "aucune section nommée `{}`",
                "no hay ninguna sección llamada `{}`",
                "nenhuma seção chamada `{}`",
                "`{}` という名前のセクションはありません",
                "`{}`라는 이름의 섹션이 없습니다",
                "нет секции с именем `{}`",
                "kein Abschnitt mit dem Namen `{}`",
            ],
            Self::SectionNotFoundByNameHint => [
                "用 yeban_query_project 列出段落名，或给 sectionId 精确指名",
                "use yeban_query_project to list section names, or give sectionId to name it exactly",
                "utilisez yeban_query_project pour lister les noms de sections, ou donnez sectionId pour la désigner exactement",
                "usa yeban_query_project para listar los nombres de sección, o da sectionId para nombrarla con exactitud",
                "use yeban_query_project para listar os nomes das seções, ou informe sectionId para nomeá-la com exatidão",
                "yeban_query_project でセクション名を一覧するか、sectionId で正確に指定してください",
                "yeban_query_project로 섹션 이름을 나열하거나, sectionId로 정확히 지정하세요",
                "используйте yeban_query_project, чтобы перечислить имена секций, либо укажите sectionId для точного указания",
                "Listen Sie die Abschnittsnamen mit yeban_query_project auf, oder geben Sie sectionId für eine genaue Angabe an",
            ],
            Self::AmbiguousSectionName => [
                "段落名 `{}` 有 {} 个命中，无法唯一确定（不猜）",
                "section name `{}` matches {} sections and cannot be resolved uniquely (not guessing)",
                "le nom de section `{}` correspond à {} sections et ne peut pas être résolu de façon unique (sans deviner)",
                "el nombre de sección `{}` coincide con {} secciones y no puede resolverse de forma única (sin adivinar)",
                "o nome de seção `{}` corresponde a {} seções e não pode ser resolvido de forma única (sem adivinhar)",
                "セクション名 `{}` は {} 件に一致し、一意に特定できません（推測しません）",
                "섹션 이름 `{}`가 {}개 섹션과 일치해 하나로 특정할 수 없습니다(추측하지 않음)",
                "имя секции `{}` соответствует {} секциям и не может быть определено однозначно (без догадок)",
                "Der Abschnittsname `{}` trifft {} Abschnitte und kann nicht eindeutig aufgelöst werden (kein Raten)",
            ],
            Self::AmbiguousSectionNameHint => [
                "给 sectionId 精确指名要取走的那一段",
                "give sectionId to name the exact section to remove",
                "donnez sectionId pour désigner exactement la section à retirer",
                "da sectionId para nombrar con exactitud la sección a retirar",
                "informe sectionId para nomear com exatidão a seção a remover",
                "sectionId で取り除くセクションを正確に指定してください",
                "sectionId로 제거할 섹션을 정확히 지정하세요",
                "укажите sectionId, чтобы точно назвать секцию для удаления",
                "Geben Sie sectionId an, um den zu entfernenden Abschnitt genau zu benennen",
            ],
            Self::ExpectedExistingEntityId => [
                "现有实体的 id",
                "id of an existing entity",
                "id d'une entité existante",
                "id de una entidad existente",
                "id de uma entidade existente",
                "既存エンティティの id",
                "기존 엔터티의 id",
                "id существующей сущности",
                "ID einer vorhandenen Entität",
            ],
            Self::ExpectedStylePreset => [
                "accepted 中 stylePreset 值之一",
                "one of accepted stylePreset values",
                "une des valeurs stylePreset acceptées",
                "uno de los valores stylePreset aceptados",
                "um dos valores stylePreset aceitos",
                "accepted の stylePreset 値のいずれか",
                "accepted의 stylePreset 값 중 하나",
                "одно из принятых значений stylePreset",
                "einer der akzeptierten stylePreset-Werte",
            ],
            Self::ExpectedOpenedProject => [
                "已打开的工程",
                "an opened project",
                "un projet ouvert",
                "un proyecto abierto",
                "um projeto aberto",
                "開かれたプロジェクト",
                "열린 프로젝트",
                "открытый проект",
                "ein geöffnetes Projekt",
            ],
            Self::ExpectedWithinRange => [
                "允许区间内的值",
                "a value within the allowed range",
                "une valeur dans la plage autorisée",
                "un valor dentro del rango permitido",
                "um valor dentro do intervalo permitido",
                "許容範囲内の値",
                "허용 범위 내의 값",
                "значение в допустимом диапазоне",
                "ein Wert innerhalb des zulässigen Bereichs",
            ],
            Self::ExpectedSchemaValue => [
                "满足工具 schema 的值",
                "a value that satisfies the tool schema",
                "une valeur conforme au schéma de l'outil",
                "un valor que cumple el esquema de la herramienta",
                "um valor que satisfaz o esquema da ferramenta",
                "ツール schema を満たす値",
                "도구 schema를 만족하는 값",
                "значение, удовлетворяющее схеме инструмента",
                "ein Wert, der das Werkzeug-Schema erfüllt",
            ],
            Self::ExpectedRegisteredTool => [
                "已注册 yeban_* 工具名之一",
                "one of the registered yeban_* tool names",
                "un des noms d'outils yeban_* enregistrés",
                "uno de los nombres de herramientas yeban_* registrados",
                "um dos nomes de ferramentas yeban_* registrados",
                "登録済み yeban_* ツール名のいずれか",
                "등록된 yeban_* 도구 이름 중 하나",
                "одно из зарегистрированных имён инструментов yeban_*",
                "einer der registrierten yeban_*-Werkzeugnamen",
            ],
            Self::ExpectedNonBlankString => [
                "至少含一个非空白字符的非空字符串",
                "non-empty string with at least one non-whitespace character",
                "chaîne non vide avec au moins un caractère non blanc",
                "cadena no vacía con al menos un carácter no blanco",
                "string não vazia com pelo menos um caractere não branco",
                "空白以外の文字を少なくとも1つ含む空でない文字列",
                "공백이 아닌 문자를 최소 하나 포함하는 비어 있지 않은 문자열",
                "непустая строка хотя бы с одним непробельным символом",
                "nicht leere Zeichenfolge mit mindestens einem Nicht-Leerzeichen",
            ],
            Self::ExpectedAcceptedArgumentName => [
                "accepted 参数名之一",
                "one of accepted argument names",
                "un des noms d'arguments acceptés",
                "uno de los nombres de argumentos aceptados",
                "um dos nomes de argumentos aceitos",
                "accepted の引数名のいずれか",
                "accepted 인수 이름 중 하나",
                "одно из принятых имён аргументов",
                "einer der akzeptierten Argumentnamen",
            ],
            Self::ExpectedDeclaredType => [
                "声明类型的值",
                "value of the declared type",
                "valeur du type déclaré",
                "valor del tipo declarado",
                "valor do tipo declarado",
                "宣言された型の値",
                "선언된 타입의 값",
                "значение объявленного типа",
                "Wert des deklarierten Typs",
            ],
            Self::NextStepRetryNearestTool => [
                "补齐必填 inputSchema 参数后，用最接近的已注册工具重试",
                "retry with the nearest registered tool after filling its required inputSchema arguments",
                "réessayez avec l'outil enregistré le plus proche après avoir rempli ses arguments inputSchema requis",
                "reintenta con la herramienta registrada más cercana tras completar sus argumentos inputSchema obligatorios",
                "tente novamente com a ferramenta registrada mais próxima após preencher seus argumentos inputSchema obrigatórios",
                "必須の inputSchema 引数を埋めてから、最も近い登録済みツールで再試行してください",
                "필수 inputSchema 인수를 채운 뒤 가장 가까운 등록 도구로 다시 시도하세요",
                "повторите с ближайшим зарегистрированным инструментом, заполнив его обязательные аргументы inputSchema",
                "Wiederholen Sie mit dem nächstgelegenen registrierten Werkzeug, nachdem Sie dessen erforderliche inputSchema-Argumente ausgefüllt haben",
            ],
            Self::NextStepAlreadyFrozen => [
                "该轨已冻结；先调用 yeban_unfreeze_track，不要重放 yeban_freeze_track",
                "track is already frozen; call yeban_unfreeze_track first instead of replaying yeban_freeze_track",
                "la piste est déjà gelée ; appelez d'abord yeban_unfreeze_track au lieu de rejouer yeban_freeze_track",
                "la pista ya está congelada; llama primero a yeban_unfreeze_track en vez de repetir yeban_freeze_track",
                "a faixa já está congelada; chame yeban_unfreeze_track primeiro em vez de repetir yeban_freeze_track",
                "トラックはすでにフリーズされています。yeban_freeze_track を再実行せず、まず yeban_unfreeze_track を呼んでください",
                "트랙이 이미 동결되어 있습니다. yeban_freeze_track를 다시 실행하지 말고 먼저 yeban_unfreeze_track를 호출하세요",
                "дорожка уже заморожена; сначала вызовите yeban_unfreeze_track вместо повторного yeban_freeze_track",
                "Die Spur ist bereits eingefroren; rufen Sie zuerst yeban_unfreeze_track auf, statt yeban_freeze_track zu wiederholen",
            ],
            Self::NextStepNotFrozen => [
                "该轨未冻结；先调用 yeban_freeze_track (autoMerge:true)",
                "track is not frozen; call yeban_freeze_track (autoMerge:true) first",
                "la piste n'est pas gelée ; appelez d'abord yeban_freeze_track (autoMerge:true)",
                "la pista no está congelada; llama primero a yeban_freeze_track (autoMerge:true)",
                "a faixa não está congelada; chame yeban_freeze_track (autoMerge:true) primeiro",
                "トラックはフリーズされていません。まず yeban_freeze_track (autoMerge:true) を呼んでください",
                "트랙이 동결되어 있지 않습니다. 먼저 yeban_freeze_track(autoMerge:true)를 호출하세요",
                "дорожка не заморожена; сначала вызовите yeban_freeze_track (autoMerge:true)",
                "Die Spur ist nicht eingefroren; rufen Sie zuerst yeban_freeze_track (autoMerge:true) auf",
            ],
            Self::NextStepRemovedOptional => [
                "已删除被拒的可选字段 `{}`（走默认值）；要自定义请给合法值",
                "removed rejected optional `{}` (default applies); supply a valid value to customize it",
                "champ optionnel rejeté `{}` supprimé (valeur par défaut) ; fournissez une valeur valide pour le personnaliser",
                "se eliminó el campo opcional rechazado `{}` (se aplica el valor predeterminado); da un valor válido para personalizarlo",
                "campo opcional rejeitado `{}` removido (vale o padrão); informe um valor válido para personalizar",
                "拒否された任意フィールド `{}` を削除しました（デフォルトが適用されます）。カスタマイズするには有効な値を指定してください",
                "거부된 선택 필드 `{}`를 제거했습니다(기본값 적용). 사용자 지정하려면 유효한 값을 지정하세요",
                "удалено отклонённое необязательное поле `{}` (действует значение по умолчанию); укажите допустимое значение для настройки",
                "Abgelehntes optionales Feld `{}` entfernt (Standard gilt); geben Sie einen gültigen Wert zur Anpassung an",
            ],
            Self::NextStepReplacedNested => [
                "已把非法的 `{}` 换成合法值 {}；重试前请核对调整",
                "replaced invalid nested `{}` with legal value {}; review and adjust before retrying",
                "`{}` imbriqué invalide remplacé par la valeur légale {} ; vérifiez et ajustez avant de réessayer",
                "se reemplazó `{}` anidado no válido por el valor legal {}; revisa y ajusta antes de reintentar",
                "`{}` aninhado inválido substituído pelo valor legal {}; revise e ajuste antes de tentar novamente",
                "不正なネスト `{}` を合法値 {} に置き換えました。再試行前に確認・調整してください",
                "잘못된 중첩 `{}`를 합법 값 {}(으)로 교체했습니다. 다시 시도하기 전에 확인하고 조정하세요",
                "недействительное вложенное `{}` заменено допустимым значением {}; проверьте и скорректируйте перед повторной попыткой",
                "Ungültiges verschachteltes `{}` durch zulässigen Wert {} ersetzt; prüfen und anpassen vor dem Wiederholen",
            ],
            Self::SynonymUseOpKind => [
                "用 {} 的 op kind `{}`",
                "use {} with op kind `{}`",
                "utilisez {} avec le kind d'op `{}`",
                "usa {} con el kind de op `{}`",
                "use {} com o kind de op `{}`",
                "{} の op kind `{}` を使ってください",
                "{}의 op kind `{}`를 사용하세요",
                "используйте {} с kind операции `{}`",
                "Verwenden Sie {} mit dem Op-Kind `{}`",
            ],
            Self::SynonymQueryProject => [
                "用 {} 读取工程状态与音轨",
                "use {} to read project state and tracks",
                "utilisez {} pour lire l'état du projet et les pistes",
                "usa {} para leer el estado del proyecto y las pistas",
                "use {} para ler o estado do projeto e as faixas",
                "{} でプロジェクト状態とトラックを読んでください",
                "{}로 프로젝트 상태와 트랙을 읽으세요",
                "используйте {} для чтения состояния проекта и дорожек",
                "Verwenden Sie {}, um Projektstatus und Spuren zu lesen",
            ],
            Self::SynonymOpenCreate => [
                "用 {} 并带 create:true",
                "use {} with create:true",
                "utilisez {} avec create:true",
                "usa {} con create:true",
                "use {} com create:true",
                "{} に create:true を付けて使ってください",
                "{}에 create:true를 붙여 사용하세요",
                "используйте {} с create:true",
                "Verwenden Sie {} mit create:true",
            ],
            Self::SynonymRenderMaster => [
                "用 {} 导出 WAV/BW64/FLAC/MP3/OGG",
                "use {} to export WAV/BW64/FLAC/MP3/OGG",
                "utilisez {} pour exporter WAV/BW64/FLAC/MP3/OGG",
                "usa {} para exportar WAV/BW64/FLAC/MP3/OGG",
                "use {} para exportar WAV/BW64/FLAC/MP3/OGG",
                "{} で WAV/BW64/FLAC/MP3/OGG をエクスポートしてください",
                "{}로 WAV/BW64/FLAC/MP3/OGG를 내보내세요",
                "используйте {} для экспорта WAV/BW64/FLAC/MP3/OGG",
                "Verwenden Sie {} zum Exportieren von WAV/BW64/FLAC/MP3/OGG",
            ],
            Self::SynonymApplyPreset => [
                "用 {} 应用预设",
                "use {} to apply a preset",
                "utilisez {} pour appliquer un preset",
                "usa {} para aplicar un preset",
                "use {} para aplicar um preset",
                "{} でプリセットを適用してください",
                "{}로 프리셋을 적용하세요",
                "используйте {} для применения пресета",
                "Verwenden Sie {} zum Anwenden eines Presets",
            ],
            Self::TrackDelayOutOfRange => [
                "轨延时 {} 采样超出 -{}..={}",
                "track delay {} samples out of range -{}..={}",
                "délai de piste {} échantillons hors plage -{}..={}",
                "retardo de pista {} muestras fuera de rango -{}..={}",
                "atraso de faixa {} amostras fora do intervalo -{}..={}",
                "トラック遅延 {} サンプルが -{}..={} の範囲外です",
                "트랙 딜레이 {} 샘플이 -{}..={} 범위를 벗어났습니다",
                "задержка дорожки {} сэмплов вне диапазона -{}..={}",
                "Spurverzögerung {} Samples außerhalb des Bereichs -{}..={}",
            ],
            Self::TrackTuneOutOfRange => [
                "轨调律偏移 {} 音分超出 -{}..={}",
                "track tune {} cents out of range -{}..={}",
                "accord de piste {} cents hors plage -{}..={}",
                "afinación de pista {} cents fuera de rango -{}..={}",
                "afinação de faixa {} cents fora do intervalo -{}..={}",
                "トラック調律 {} セントが -{}..={} の範囲外です",
                "트랙 튜닝 {} 센트가 -{}..={} 범위를 벗어났습니다",
                "настройка дорожки {} центов вне диапазона -{}..={}",
                "Spurstimmung {} Cent außerhalb des Bereichs -{}..={}",
            ],
            Self::PendingNoOpen => [
                "当前没有未合并提案。",
                "There are no unmerged proposals.",
                "Il n'y a aucune proposition non fusionnée.",
                "No hay propuestas sin fusionar.",
                "Não há propostas não mescladas.",
                "未マージの提案はありません。",
                "병합되지 않은 제안이 없습니다.",
                "Нет неслитых предложений.",
                "Es gibt keine nicht zusammengeführten Vorschläge.",
            ],
            Self::PendingRestoredNote => [
                "{} 条已保存提案的合并/拒绝尚未落盘（见 restoredProposalIds）；磁盘仍保留其未合并状态，保存前关闭并重开工程将恢复为未合并。先 yeban_save_project 落盘合并/拒绝结果。",
                "{} saved proposal merge/reject operations are not persisted yet (see restoredProposalIds); disk still keeps them as unmerged, and closing and reopening before saving restores them as unmerged. Call yeban_save_project first to persist the merge/reject results.",
                "{} fusions/rejets de propositions enregistrées ne sont pas encore écrits sur disque (voir restoredProposalIds) ; le disque les conserve non fusionnées, et fermer puis rouvrir avant d'enregistrer les restaure comme non fusionnées. Appelez d'abord yeban_save_project pour persister les résultats de fusion/rejet.",
                "{} fusiones/rechazos de propuestas guardadas aún no se han persistido (ver restoredProposalIds); el disco las mantiene sin fusionar, y cerrar y reabrir antes de guardar las restaura como no fusionadas. Llama primero a yeban_save_project para persistir los resultados de fusión/rechazo.",
                "{} mesclagens/rejeições de propostas salvas ainda não foram gravadas em disco (veja restoredProposalIds); o disco ainda as mantém não mescladas, e fechar e reabrir antes de salvar as restaura como não mescladas. Chame yeban_save_project primeiro para gravar os resultados de mesclagem/rejeição.",
                "保存済み提案のマージ/拒否 {} 件がまだ永続化されていません（restoredProposalIds 参照）。ディスクには未マージ状態のまま残っており、保存前に閉じて開き直すと未マージとして復元されます。先に yeban_save_project でマージ/拒否結果を保存してください。",
                "저장된 제안의 병합/거부 {}건이 아직 디스크에 저장되지 않았습니다(restoredProposalIds 참조). 디스크에는 아직 병합되지 않은 상태로 남아 있으며, 저장 전에 닫았다 다시 열면 미병합 상태로 복원됩니다. 먼저 yeban_save_project로 병합/거부 결과를 저장하세요.",
                "Результаты слияния/отклонения {} сохранённых предложений ещё не записаны на диск (см. restoredProposalIds); на диске они остаются неслитыми, и закрытие с повторным открытием до сохранения восстановит их как неслитые. Сначала вызовите yeban_save_project, чтобы сохранить результаты.",
                "{} Zusammenführungen/Ablehnungen gespeicherter Vorschläge sind noch nicht auf der Festplatte gespeichert (siehe restoredProposalIds); auf der Festplatte bleiben sie nicht zusammengeführt, und Schließen und erneutes Öffnen vor dem Speichern stellt sie als nicht zusammengeführt wieder her. Rufen Sie zuerst yeban_save_project auf, um die Ergebnisse zu speichern.",
            ],
            Self::PendingMemoryEmptyRestored => [
                "当前内存中没有未合并提案，但{}",
                "There are no unmerged proposals in memory, but {}",
                "Il n'y a aucune proposition non fusionnée en mémoire, mais {}",
                "No hay propuestas sin fusionar en memoria, pero {}",
                "Não há propostas não mescladas na memória, mas {}",
                "メモリ内に未マージの提案はありませんが、{}",
                "메모리에 병합되지 않은 제안은 없지만 {}",
                "В памяти нет неслитых предложений, но {}",
                "Im Speicher gibt es keine nicht zusammengeführten Vorschläge, aber {}",
            ],
            Self::PendingSaved => [
                "本次保存已持久化未合并提案段；主分支文档内容未被提案改变，合并后才进主分支。",
                "This save persisted the unmerged-proposal segment; the main-branch document is unchanged by proposals until they are merged.",
                "Cette sauvegarde a persisté le segment des propositions non fusionnées ; le document de la branche principale n'est pas modifié par les propositions avant leur fusion.",
                "Esta guardado persistió el segmento de propuestas sin fusionar; el documento de la rama principal no cambia por las propuestas hasta fusionarlas.",
                "Este salvamento persistiu o segmento de propostas não mescladas; o documento da branch principal não é alterado pelas propostas até serem mescladas.",
                "この保存で未マージ提案セグメントを永続化しました。提案はマージされるまでメインブランチの文書を変更しません。",
                "이번 저장으로 미병합 제안 섹션이 영구 저장되었습니다. 제안은 병합되기 전까지 메인 브랜치 문서를 변경하지 않습니다.",
                "Это сохранение записало сегмент неслитых предложений; документ основной ветки не изменяется предложениями до их слияния.",
                "Dieses Speichern hat das Segment nicht zusammengeführter Vorschläge gespeichert; das Dokument des Hauptzweigs wird durch Vorschläge erst nach dem Zusammenführen geändert.",
            ],
            Self::PendingSaveSkipped => [
                "本次保存未写盘（内存与磁盘一致）；磁盘上已含同一未合并提案段。主分支文档内容未被提案改变，合并后才进主分支。",
                "This save did not write to disk (memory matches disk); disk already contains the same unmerged-proposal segment. The main-branch document is unchanged by proposals until they are merged.",
                "Cette sauvegarde n'a pas écrit sur disque (la mémoire correspond au disque) ; le disque contient déjà le même segment de propositions non fusionnées. Le document de la branche principale n'est pas modifié par les propositions avant leur fusion.",
                "Esta guardado no escribió en disco (memoria y disco coinciden); el disco ya contiene el mismo segmento de propuestas sin fusionar. El documento de la rama principal no cambia por las propuestas hasta fusionarlas.",
                "Este salvamento não gravou em disco (memória e disco coincidem); o disco já contém o mesmo segmento de propostas não mescladas. O documento da branch principal não é alterado pelas propostas até serem mescladas.",
                "この保存ではディスクに書き込みませんでした（メモリとディスクは一致）。ディスクには同じ未マージ提案セグメントが既に含まれています。提案はマージされるまでメインブランチの文書を変更しません。",
                "이번 저장은 디스크에 쓰지 않았습니다(메모리와 디스크가 일치). 디스크에는 동일한 미병합 제안 섹션이 이미 포함되어 있습니다. 제안은 병합되기 전까지 메인 브랜치 문서를 변경하지 않습니다.",
                "Это сохранение ничего не записало на диск (память совпадает с диском); на диске уже есть тот же сегмент неслитых предложений. Документ основной ветки не изменяется предложениями до их слияния.",
                "Dieses Speichern hat nicht auf die Festplatte geschrieben (Speicher und Festplatte stimmen überein); die Festplatte enthält bereits dasselbe Segment nicht zusammengeführter Vorschläge. Das Dokument des Hauptzweigs wird durch Vorschläge erst nach dem Zusammenführen geändert.",
            ],
            Self::PendingPersisted => [
                "未合并提案已随上次保存落盘；主分支文档内容未被提案改变，合并后才进主分支。",
                "The unmerged proposals were persisted with the last save; the main-branch document is unchanged by proposals until they are merged.",
                "Les propositions non fusionnées ont été persistées lors de la dernière sauvegarde ; le document de la branche principale n'est pas modifié par les propositions avant leur fusion.",
                "Las propuestas sin fusionar se persistieron con el último guardado; el documento de la rama principal no cambia por las propuestas hasta fusionarlas.",
                "As propostas não mescladas foram persistidas no último salvamento; o documento da branch principal não é alterado pelas propostas até serem mescladas.",
                "未マージ提案は前回の保存で永続化済みです。提案はマージされるまでメインブランチの文書を変更しません。",
                "미병합 제안은 지난 저장으로 영구 저장되었습니다. 제안은 병합되기 전까지 메인 브랜치 문서를 변경하지 않습니다.",
                "Неслитые предложения были сохранены при последнем сохранении; документ основной ветки не изменяется предложениями до их слияния.",
                "Die nicht zusammengeführten Vorschläge wurden mit dem letzten Speichern gespeichert; das Dokument des Hauptzweigs wird durch Vorschläge erst nach dem Zusammenführen geändert.",
            ],
            Self::PendingUnpersisted => [
                "未合并提案尚未落盘；保存工程时随提案段持久化。主分支文档内容未被提案改变，合并后才进主分支。",
                "The unmerged proposals are not persisted yet; saving the project persists them in the proposal segment. The main-branch document is unchanged by proposals until they are merged.",
                "Les propositions non fusionnées ne sont pas encore persistées ; l'enregistrement du projet les persiste dans le segment des propositions. Le document de la branche principale n'est pas modifié par les propositions avant leur fusion.",
                "Las propuestas sin fusionar aún no están persistidas; al guardar el proyecto se persisten en el segmento de propuestas. El documento de la rama principal no cambia por las propuestas hasta fusionarlas.",
                "As propostas não mescladas ainda não foram persistidas; salvar o projeto persiste o segmento de propostas. O documento da branch principal é alterado pelas propostas até serem mescladas.",
                "未マージ提案はまだ永続化されていません。プロジェクトを保存すると提案セグメントに永続化されます。提案はマージされるまでメインブランチの文書を変更しません。",
                "미병합 제안은 아직 디스크에 저장되지 않았습니다. 프로젝트를 저장하면 제안 섹션에 영구 저장됩니다. 제안은 병합되기 전까지 메인 브랜치 문서를 변경하지 않습니다.",
                "Неслитые предложения ещё не сохранены; при сохранении проекта они записываются в сегмент предложений. Документ основной ветки не изменяется предложениями до их слияния.",
                "Die nicht zusammengeführten Vorschläge sind noch nicht gespeichert; beim Speichern des Projekts werden sie im Vorschlagssegment persistiert. Das Dokument des Hauptzweigs wird durch Vorschläge erst nach dem Zusammenführen geändert.",
            ],
            Self::ProposalArchiveUnpersisted => [
                "提案归档（已合并/已拒绝记录）有尚未落盘的改动；先调用 yeban_save_project 落盘归档，重开后 reason/resolution 才会保留。",
                "Proposal archive changes (merged/rejected records) are not persisted yet; call yeban_save_project first to persist the archive so reason/resolution survive reopen.",
                "Des modifications de l'archive des propositions (enregistrements fusionnés/rejetés) ne sont pas encore persistées ; appelez d'abord yeban_save_project pour persister l'archive afin que reason/resolution survivent à la réouverture.",
                "Los cambios del archivo de propuestas (registros fusionados/rechazados) aún no están persistidos; llama primero a yeban_save_project para persistir el archivo y que reason/resolution sobrevivan al reabrir.",
                "Alterações do arquivo de propostas (registros mesclados/rejeitados) ainda não foram persistidas; chame yeban_save_project primeiro para persistir o arquivo, assim reason/resolution sobrevivem ao reabrir.",
                "提案アーカイブ（マージ済み/却下済み記録）に未永続化の変更があります。先に yeban_save_project でアーカイブを保存すると、再オープン後も reason/resolution が保持されます。",
                "제안 아카이브(병합/거부 기록)에 아직 저장되지 않은 변경이 있습니다. 먼저 yeban_save_project로 아카이브를 저장해야 다시 열어도 reason/resolution이 유지됩니다.",
                "Изменения архива предложений (объединённые/отклонённые записи) ещё не сохранены; сначала вызовите yeban_save_project, чтобы сохранить архив и reason/resolution пережили повторное открытие.",
                "Änderungen am Vorschlagsarchiv (zusammengeführte/abgelehnte Einträge) sind noch nicht gespeichert; rufen Sie zuerst yeban_save_project auf, damit reason/resolution beim erneuten Öffnen erhalten bleiben.",
            ],
            Self::PendingRestoredAppend => [
                "另有{}",
                " Also: {}",
                " De plus : {}",
                " Además: {}",
                " Além disso: {}",
                " さらに{}",
                " 추가로 {}",
                " Кроме того: {}",
                " Außerdem: {}",
            ],
            Self::PendingRemainingList => [
                "以上提案仍未合并；conflict=true 的已与当前主分支冲突，需拒绝后按当前状态重新提案。",
                "These proposals are still unmerged; those with conflict=true conflict with the current main branch and must be rejected and re-proposed from the current state.",
                "Ces propositions ne sont toujours pas fusionnées ; celles avec conflict=true sont en conflit avec la branche principale actuelle et doivent être rejetées puis reproposées depuis l'état actuel.",
                "Estas propuestas siguen sin fusionar; las marcadas con conflict=true entran en conflicto con la rama principal actual y deben rechazarse y volver a proponerse desde el estado actual.",
                "Estas propostas ainda não foram mescladas; as com conflict=true entram em conflito com a branch principal atual e devem ser rejeitadas e propostas novamente a partir do estado atual.",
                "上記の提案はまだ未マージです。conflict=true の提案は現在のメインブランチと衝突しているため、拒否して現在の状態から再提案してください。",
                "위 제안들은 아직 병합되지 않았습니다. conflict=true인 제안은 현재 메인 브랜치와 충돌하므로 거부한 뒤 현재 상태에서 다시 제안해야 합니다.",
                "Эти предложения всё ещё не слиты; предложения с conflict=true конфликтуют с текущей основной веткой, их нужно отклонить и предложить заново из текущего состояния.",
                "Diese Vorschläge sind weiterhin nicht zusammengeführt; solche mit conflict=true stehen im Konflikt mit dem aktuellen Hauptzweig und müssen abgelehnt und aus dem aktuellen Zustand neu vorgeschlagen werden.",
            ],
            Self::PendingWriteSiblingConflict => [
                "未合并提案尚未落盘；conflict=true 的提案已与当前主分支或兄弟提案冲突（见 conflictWith / siblingConflictProposalIds），继续前先拒绝并按当前状态重新提案。",
                "The unmerged proposals are not persisted yet; proposals with conflict=true conflict with the current main branch or sibling proposals (see conflictWith / siblingConflictProposalIds). Reject them and propose again from the current state before continuing.",
                "Les propositions non fusionnées ne sont pas encore persistées ; celles avec conflict=true sont en conflit avec la branche principale actuelle ou des propositions sœurs (voir conflictWith / siblingConflictProposalIds). Rejetez-les et reproposez depuis l'état actuel avant de continuer.",
                "Las propuestas sin fusionar aún no están persistidas; las marcadas con conflict=true entran en conflicto con la rama principal actual o propuestas hermanas (ver conflictWith / siblingConflictProposalIds). Recházalas y vuelve a proponer desde el estado actual antes de continuar.",
                "As propostas não mescladas ainda não foram persistidas; as com conflict=true entram em conflito com a branch principal atual ou propostas irmãs (veja conflictWith / siblingConflictProposalIds). Rejeite-as e proponha novamente a partir do estado atual antes de continuar.",
                "未マージ提案はまだ永続化されていません。conflict=true の提案は現在のメインブランチまたは兄弟提案と衝突しています（conflictWith / siblingConflictProposalIds 参照）。続行する前に拒否し、現在の状態から再提案してください。",
                "미병합 제안은 아직 디스크에 저장되지 않았습니다. conflict=true인 제안은 현재 메인 브랜치 또는 형제 제안과 충돌합니다(conflictWith / siblingConflictProposalIds 참조). 계속하기 전에 거부하고 현재 상태에서 다시 제안하세요.",
                "Неслитые предложения ещё не сохранены; предложения с conflict=true конфликтуют с текущей основной веткой или соседними предложениями (см. conflictWith / siblingConflictProposalIds). Отклоните их и предложите заново из текущего состояния, прежде чем продолжать.",
                "Die nicht zusammengeführten Vorschläge sind noch nicht gespeichert; Vorschläge mit conflict=true stehen im Konflikt mit dem aktuellen Hauptzweig oder Geschwistervorschlägen (siehe conflictWith / siblingConflictProposalIds). Lehnen Sie sie ab und schlagen Sie sie aus dem aktuellen Zustand neu vor, bevor Sie fortfahren.",
            ],
            Self::ListNoActiveProject => [
                "当前没有活跃工程，未合并提案随工程保存；先打开工程再列提案。",
                "No active project. Unmerged proposals are saved with the project; open a project before listing proposals.",
                "Aucun projet actif. Les propositions non fusionnées sont enregistrées avec le projet ; ouvrez un projet avant de lister les propositions.",
                "No hay proyecto activo. Las propuestas sin fusionar se guardan con el proyecto; abre un proyecto antes de listar propuestas.",
                "Não há projeto ativo. As propostas não mescladas são salvas com o projeto; abra um projeto antes de listar propostas.",
                "アクティブなプロジェクトがありません。未マージ提案はプロジェクトとともに保存されます。提案を一覧する前にプロジェクトを開いてください。",
                "활성 프로젝트가 없습니다. 미병합 제안은 프로젝트와 함께 저장됩니다. 제안을 나열하기 전에 프로젝트를 여세요.",
                "Нет активного проекта. Неслитые предложения сохраняются вместе с проектом; откройте проект перед просмотром предложений.",
                "Kein aktives Projekt. Nicht zusammengeführte Vorschläge werden mit dem Projekt gespeichert; öffnen Sie ein Projekt, bevor Sie Vorschläge auflisten.",
            ],
            Self::ListKindEmptyOthers => [
                "当前没有未合并的 `{}` 类提案; 但其他类别仍有 {} 个未合并提案 (openCount 为全部未合并数, 不带 kind 再列可看全量)。",
                "No unmerged proposals of kind `{}`; other kinds still have {} unmerged proposals (openCount counts all unmerged proposals; list without kind to see them all).",
                "Aucune proposition non fusionnée de type `{}` ; d'autres types ont encore {} propositions non fusionnées (openCount compte toutes les propositions non fusionnées ; listez sans kind pour tout voir).",
                "No hay propuestas sin fusionar de tipo `{}`; otros tipos aún tienen {} propuestas sin fusionar (openCount cuenta todas las propuestas sin fusionar; lista sin kind para verlas todas).",
                "Não há propostas não mescladas do tipo `{}`; outros tipos ainda têm {} propostas não mescladas (openCount conta todas as propostas não mescladas; liste sem kind para ver todas).",
                "`{}` 種類の未マージ提案はありません。ただし他の種類には未マージ提案が {} 件あります（openCount は全未マージ数です。kind なしで一覧すると全件確認できます）。",
                "`{}` 종류의 미병합 제안은 없습니다. 하지만 다른 종류에는 미병합 제안이 {}개 있습니다(openCount는 전체 미병합 수이며 kind 없이 나열하면 전체를 볼 수 있습니다).",
                "Предложений типа `{}` без слияния нет; других типов по-прежнему {} неслитых предложений (openCount считает все неслитые; просмотрите без kind, чтобы увидеть все).",
                "Keine nicht zusammengeführten Vorschläge vom Typ `{}`; andere Typen haben noch {} nicht zusammengeführte Vorschläge (openCount zählt alle nicht zusammengeführten Vorschläge; ohne kind auflisten, um alle zu sehen).",
            ],
            Self::ListKindEmpty => [
                "当前没有未合并的 `{}` 类提案。",
                "No unmerged proposals of kind `{}`.",
                "Aucune proposition non fusionnée de type `{}`.",
                "No hay propuestas sin fusionar de tipo `{}`.",
                "Não há propostas não mescladas do tipo `{}`.",
                "`{}` 種類の未マージ提案はありません。",
                "`{}` 종류의 미병합 제안이 없습니다.",
                "Неслитых предложений типа `{}` нет.",
                "Keine nicht zusammengeführten Vorschläge vom Typ `{}`.",
            ],
            Self::ListNoOpen => [
                "当前没有未合并的提案。",
                "There are no unmerged proposals.",
                "Il n'y a aucune proposition non fusionnée.",
                "No hay propuestas sin fusionar.",
                "Não há propostas não mescladas.",
                "未マージの提案はありません。",
                "병합되지 않은 제안이 없습니다.",
                "Неслитых предложений нет.",
                "Es gibt keine nicht zusammengeführten Vorschläge.",
            ],
            Self::ListKindSummary => [
                "kind=`{}` 过滤后 {} 个, 全部未合并 {} 个 (openCount); 用 `yeban_merge_proposal` 合并 (需要 proposalId), 或 `yeban_reject_proposal` 拒绝。",
                "kind=`{}` filter matched {}; total unmerged {} (openCount); use `yeban_merge_proposal` to merge (proposalId required) or `yeban_reject_proposal` to reject.",
                "Filtre kind=`{}` : {} résultat(s) ; total non fusionné : {} (openCount) ; utilisez `yeban_merge_proposal` pour fusionner (proposalId requis) ou `yeban_reject_proposal` pour rejeter.",
                "Filtro kind=`{}`: {} resultados; total sin fusionar: {} (openCount); usa `yeban_merge_proposal` para fusionar (se requiere proposalId) o `yeban_reject_proposal` para rechazar.",
                "Filtro kind=`{}`: {} resultados; total não mesclado: {} (openCount); use `yeban_merge_proposal` para mesclar (proposalId obrigatório) ou `yeban_reject_proposal` para rejeitar.",
                "kind=`{}` のフィルタ結果は {} 件、未マージ合計 {} 件（openCount）。`yeban_merge_proposal` でマージ（proposalId 必須）、`yeban_reject_proposal` で拒否できます。",
                "kind=`{}` 필터 결과 {}건, 전체 미병합 {}건(openCount). `yeban_merge_proposal`로 병합(proposalId 필요)하거나 `yeban_reject_proposal`로 거부하세요.",
                "Фильтр kind=`{}`: {} шт.; всего неслитых: {} (openCount); используйте `yeban_merge_proposal` для слияния (требуется proposalId) или `yeban_reject_proposal` для отклонения.",
                "Filter kind=`{}`: {} Treffer; insgesamt nicht zusammengeführt: {} (openCount); nutzen Sie `yeban_merge_proposal` zum Zusammenführen (proposalId erforderlich) oder `yeban_reject_proposal` zum Ablehnen.",
            ],
            Self::ListSummary => [
                "共 {} 个未合并的提案; 用 `yeban_merge_proposal` 合并 (需要 proposalId), 或 `yeban_reject_proposal` 拒绝。",
                "There are {} unmerged proposals; use `yeban_merge_proposal` to merge (proposalId required) or `yeban_reject_proposal` to reject.",
                "Il y a {} propositions non fusionnées ; utilisez `yeban_merge_proposal` pour fusionner (proposalId requis) ou `yeban_reject_proposal` pour rejeter.",
                "Hay {} propuestas sin fusionar; usa `yeban_merge_proposal` para fusionar (se requiere proposalId) o `yeban_reject_proposal` para rechazar.",
                "Há {} propostas não mescladas; use `yeban_merge_proposal` para mesclar (proposalId obrigatório) ou `yeban_reject_proposal` para rejeitar.",
                "未マージの提案が {} 件あります。`yeban_merge_proposal` でマージ（proposalId 必須）、`yeban_reject_proposal` で拒否できます。",
                "병합되지 않은 제안이 {}개 있습니다. `yeban_merge_proposal`로 병합(proposalId 필요)하거나 `yeban_reject_proposal`로 거부하세요.",
                "Неслитых предложений: {}; используйте `yeban_merge_proposal` для слияния (требуется proposalId) или `yeban_reject_proposal` для отклонения.",
                "Es gibt {} nicht zusammengeführte Vorschläge; nutzen Sie `yeban_merge_proposal` zum Zusammenführen (proposalId erforderlich) oder `yeban_reject_proposal` zum Ablehnen.",
            ],
            Self::ListRestoredAppend => [
                " 另有 {} 条已保存提案的合并/拒绝尚未落盘（persisted=false，见 restoredProposalIds）；磁盘仍保留其未合并状态，保存前关闭并重开工程将恢复为未合并。先 yeban_save_project 落盘合并/拒绝结果。",
                " Also, {} saved proposal merge/reject operations are not persisted yet (persisted=false, see restoredProposalIds); disk still keeps them unmerged, and closing and reopening before saving restores them as unmerged. Call yeban_save_project first to persist the merge/reject results.",
                " De plus, {} fusions/rejets de propositions enregistrées ne sont pas encore écrits sur disque (persisted=false, voir restoredProposalIds) ; le disque les conserve non fusionnées, et fermer puis rouvrir avant d'enregistrer les restaure comme non fusionnées. Appelez d'abord yeban_save_project pour persister les résultats de fusion/rejet.",
                " Además, {} fusiones/rechazos de propuestas guardadas aún no se han persistido (persisted=false, ver restoredProposalIds); el disco las mantiene sin fusionar, y cerrar y reabrir antes de guardar las restaura como no fusionadas. Llama primero a yeban_save_project para persistir los resultados de fusión/rechazo.",
                " Além disso, {} mesclagens/rejeições de propostas salvas ainda não foram gravadas em disco (persisted=false, veja restoredProposalIds); o disco ainda as mantém não mescladas, e fechar e reabrir antes de salvar as restaura como não mescladas. Chame yeban_save_project primeiro para gravar os resultados de mesclagem/rejeição.",
                " さらに、保存済み提案のマージ/拒否 {} 件がまだ永続化されていません（persisted=false、restoredProposalIds 参照）。ディスクには未マージ状態のまま残っており、保存前に閉じて開き直すと未マージとして復元されます。先に yeban_save_project でマージ/拒否結果を保存してください。",
                " 추가로 저장된 제안의 병합/거부 {}건이 아직 디스크에 저장되지 않았습니다(persisted=false, restoredProposalIds 참조). 디스크에는 아직 병합되지 않은 상태로 남아 있으며, 저장 전에 닫았다 다시 열면 미병합 상태로 복원됩니다. 먼저 yeban_save_project로 병합/거부 결과를 저장하세요.",
                " Кроме того, результаты слияния/отклонения {} сохранённых предложений ещё не записаны на диск (persisted=false, см. restoredProposalIds); на диске они остаются неслитыми, и закрытие с повторным открытием до сохранения восстановит их как неслитые. Сначала вызовите yeban_save_project, чтобы сохранить результаты.",
                " Außerdem sind {} Zusammenführungen/Ablehnungen gespeicherter Vorschläge noch nicht auf der Festplatte gespeichert (persisted=false, siehe restoredProposalIds); auf der Festplatte bleiben sie nicht zusammengeführt, und Schließen und erneutes Öffnen vor dem Speichern stellt sie als nicht zusammengeführt wieder her. Rufen Sie zuerst yeban_save_project auf, um die Ergebnisse zu speichern.",
            ],
            Self::ProposalPersistenceHint => [
                "未合并提案随工程保存落盘（proposals.json），保存后重开工程会恢复、可继续合并/拒绝，无需先合并；未保存就结束会话则丢失：先 yeban_save_project 落盘，要合并再 yeban_merge_proposal",
                "Unmerged proposals are persisted with the project (proposals.json); after saving, reopening restores them so you can merge/reject without merging first; ending the session unsaved loses them: call yeban_save_project to persist, then yeban_merge_proposal to merge.",
                "Les propositions non fusionnées sont persistées avec le projet (proposals.json) ; après l'enregistrement, la réouverture les restaure pour permettre fusion/rejet sans fusionner d'abord ; fermer sans enregistrer les perd : appelez yeban_save_project pour persister, puis yeban_merge_proposal pour fusionner.",
                "Las propuestas sin fusionar se persisten con el proyecto (proposals.json); tras guardar, reabrir las restaura para fusionar/rechazar sin fusionar primero; cerrar sin guardar las pierde: llama a yeban_save_project para persistir y luego a yeban_merge_proposal para fusionar.",
                "As propostas não mescladas são persistidas com o projeto (proposals.json); após salvar, reabrir as restaura para mesclar/rejeitar sem mesclar antes; encerrar sem salvar perde-as: chame yeban_save_project para persistir e depois yeban_merge_proposal para mesclar.",
                "未マージ提案はプロジェクトとともに永続化されます（proposals.json）。保存後に開き直すと復元され、先にマージせずにマージ/拒否を続けられます。保存せずに終了すると失われるため、yeban_save_project で保存し、マージする場合は yeban_merge_proposal を呼んでください。",
                "미병합 제안은 프로젝트와 함께 영구 저장됩니다(proposals.json). 저장 후 다시 열면 복원되어 먼저 병합하지 않고도 병합/거부를 계속할 수 있습니다. 저장하지 않고 세션을 끝내면 사라지므로 yeban_save_project로 저장한 뒤 병합하려면 yeban_merge_proposal을 호출하세요.",
                "Неслитые предложения сохраняются вместе с проектом (proposals.json); после сохранения повторное открытие восстанавливает их, чтобы можно было сливать/отклонять без предварительного слияния; завершение сессии без сохранения их теряет: вызовите yeban_save_project для сохранения, затем yeban_merge_proposal для слияния.",
                "Nicht zusammengeführte Vorschläge werden mit dem Projekt gespeichert (proposals.json); nach dem Speichern stellt erneutes Öffnen sie wieder her, sodass Sie ohne vorheriges Zusammenführen zusammenführen/ablehnen können; Beenden ohne Speichern verliert sie: rufen Sie yeban_save_project zum Speichern und dann yeban_merge_proposal zum Zusammenführen auf.",
            ],
            Self::NextStepDryRunPreview => [
                "dryRun 预览没有创建提案；用 dryRun: false 重新调用同一工具创建提案，再调用 yeban_merge_proposal",
                "dryRun preview created no proposal; re-run the same tool with dryRun: false to create a proposal, then call yeban_merge_proposal",
                "L'aperçu dryRun n'a créé aucune proposition ; relancez le même outil avec dryRun: false pour créer une proposition, puis appelez yeban_merge_proposal",
                "La vista previa dryRun no creó ninguna propuesta; vuelve a llamar a la misma herramienta con dryRun: false para crear una propuesta y luego llama a yeban_merge_proposal",
                "A prévia dryRun não criou proposta; chame a mesma ferramenta novamente com dryRun: false para criar uma proposta e depois chame yeban_merge_proposal",
                "dryRun プレビューでは提案が作成されませんでした。dryRun: false で同じツールを再実行して提案を作成し、その後 yeban_merge_proposal を呼んでください",
                "dryRun 미리보기는 제안을 만들지 않았습니다. dryRun: false로 같은 도구를 다시 호출해 제안을 만든 뒤 yeban_merge_proposal을 호출하세요",
                "Предпросмотр dryRun не создал предложение; повторно вызовите тот же инструмент с dryRun: false, чтобы создать предложение, затем вызовите yeban_merge_proposal",
                "Die dryRun-Vorschau hat keinen Vorschlag erstellt; rufen Sie dasselbe Werkzeug mit dryRun: false erneut auf, um einen Vorschlag zu erstellen, und rufen Sie dann yeban_merge_proposal auf",
            ],
            Self::MovesShapeHint => [
                "moves 必须是非空数组，每项带音轨寻址（trackId/trackName/trackIndex 三选一）与 newIndex；先用 yeban_query_project 查真实音轨 id，不要原样重放占位符",
                "`moves` must be a non-empty array; each item needs track addressing (one of trackId/trackName/trackIndex) and newIndex; use yeban_query_project to look up real track ids first, and do not replay placeholders unchanged",
                "`moves` doit être un tableau non vide ; chaque élément doit porter un adressage de piste (trackId/trackName/trackIndex au choix) et newIndex ; utilisez d'abord yeban_query_project pour trouver les vrais id de pistes, ne rejouez pas les placeholders tels quels",
                "`moves` debe ser un arreglo no vacío; cada elemento debe incluir direccionamiento de pista (uno de trackId/trackName/trackIndex) y newIndex; usa primero yeban_query_project para consultar los id reales de pista y no repitas los marcadores tal cual",
                "`moves` deve ser um array não vazio; cada item precisa de endereçamento de faixa (um de trackId/trackName/trackIndex) e newIndex; use yeban_query_project para consultar os ids reais de faixa primeiro e não repita os placeholders como estão",
                "`moves` は非空配列で、各項目にトラック指定（trackId/trackName/trackIndex のいずれか）と newIndex が必要です。先に yeban_query_project で実際のトラック id を確認し、プレースホルダーをそのまま再実行しないでください",
                "`moves`는 비어 있지 않은 배열이어야 하며, 각 항목에 트랙 지정(trackId/trackName/trackIndex 중 하나)과 newIndex가 필요합니다. 먼저 yeban_query_project로 실제 트랙 id를 확인하고 자리표시자를 그대로 다시 실행하지 마세요",
                "`moves` должен быть непустым массивом; каждый элемент должен содержать адресацию дорожки (один из trackId/trackName/trackIndex) и newIndex; сначала используйте yeban_query_project, чтобы узнать реальные id дорожек, и не повторяйте заполнители как есть",
                "`moves` muss ein nicht leeres Array sein; jedes Element braucht eine Spur-Adressierung (eines von trackId/trackName/trackIndex) und newIndex; ermitteln Sie zuerst mit yeban_query_project die echten Spur-IDs und spielen Sie Platzhalter nicht unverändert erneut ab",
            ],
            Self::MovesShapeNextStep => [
                "把 moves[0].trackId 换成真实音轨 ULID（或改用 trackName/trackIndex 寻址）、moves[0].newIndex 换成目标位置后重试；不要原样重放占位符",
                "Replace moves[0].trackId with a real track ULID (or use trackName/trackIndex addressing) and moves[0].newIndex with the target position, then retry; do not replay placeholders unchanged",
                "Remplacez moves[0].trackId par un vrai ULID de piste (ou utilisez trackName/trackIndex) et moves[0].newIndex par la position cible, puis réessayez ; ne rejouez pas les placeholders tels quels",
                "Reemplaza moves[0].trackId por un ULID real de pista (o usa trackName/trackIndex) y moves[0].newIndex por la posición destino, luego reintenta; no repitas los marcadores tal cual",
                "Substitua moves[0].trackId por um ULID real de faixa (ou use trackName/trackIndex) e moves[0].newIndex pela posição de destino, depois tente novamente; não repita os placeholders como estão",
                "moves[0].trackId を実際のトラック ULID（または trackName/trackIndex）に、moves[0].newIndex を目標位置に置き換えて再試行してください。プレースホルダーをそのまま再実行しないでください",
                "moves[0].trackId를 실제 트랙 ULID(또는 trackName/trackIndex)로, moves[0].newIndex를 대상 위치로 바꾼 뒤 다시 시도하세요. 자리표시자를 그대로 다시 실행하지 마세요",
                "Замените moves[0].trackId на реальный ULID дорожки (или используйте trackName/trackIndex), а moves[0].newIndex на целевую позицию и повторите; не повторяйте заполнители как есть",
                "Ersetzen Sie moves[0].trackId durch eine echte Spur-ULID (oder nutzen Sie trackName/trackIndex) und moves[0].newIndex durch die Zielposition, dann erneut versuchen; spielen Sie Platzhalter nicht unverändert erneut ab",
            ],
            Self::MergePersistenceNextStep => [
                "合并只改活跃工程内存态；调用 yeban_save_project 落盘后再结束会话",
                "Merging only changes the active project in memory; call yeban_save_project to persist before ending the session",
                "La fusion ne modifie que l'état en mémoire du projet actif ; appelez yeban_save_project pour enregistrer avant de terminer la session",
                "La fusión solo cambia el estado en memoria del proyecto activo; llama a yeban_save_project para persistir antes de terminar la sesión",
                "A mesclagem só altera o estado em memória do projeto ativo; chame yeban_save_project para gravar antes de encerrar a sessão",
                "マージはアクティブなプロジェクトのメモリ状態のみを変更します。セッションを終了する前に yeban_save_project を呼んで保存してください",
                "병합은 활성 프로젝트의 메모리 상태만 변경합니다. 세션을 끝내기 전에 yeban_save_project를 호출해 저장하세요",
                "Слияние изменяет только состояние активного проекта в памяти; вызовите yeban_save_project, чтобы сохранить, прежде чем завершать сеанс",
                "Das Zusammenführen ändert nur den Speicherzustand des aktiven Projekts; rufen Sie yeban_save_project auf, um vor dem Beenden der Sitzung zu speichern",
            ],
            Self::RecoveryReadEntitiesNextStep => [
                "先读当前工程的 entities/tracks/clips，确认目标 id 后重试",
                "First read the current project's entities/tracks/clips to confirm the target id, then retry",
                "Lisez d'abord entities/tracks/clips du projet actuel pour confirmer l'id cible, puis réessayez",
                "Primero lee entities/tracks/clips del proyecto actual para confirmar el id objetivo y luego reintenta",
                "Primeiro leia entities/tracks/clips do projeto atual para confirmar o id alvo e depois tente novamente",
                "まず現在のプロジェクトの entities/tracks/clips を読んで対象 id を確認してから再試行してください",
                "먼저 현재 프로젝트의 entities/tracks/clips를 읽어 대상 id를 확인한 뒤 다시 시도하세요",
                "Сначала прочитайте entities/tracks/clips текущего проекта, чтобы подтвердить целевой id, затем повторите",
                "Lesen Sie zuerst entities/tracks/clips des aktuellen Projekts, um die Ziel-ID zu bestätigen, und versuchen Sie es dann erneut",
            ],
            Self::PendingRendersSaveNote => [
                "未完成异步 render 不随工程保存落盘；保存工程不会等待或取消它。在它 done 前结束会话/进程将放弃该任务、输出文件可能不生成，新会话重开工程无法恢复旧 renderId。用 yeban_render_master_status 等待完成，或用 yeban_render_master_cancel 取消排队中或运行中的任务（取消后不落盘）。",
                "Unfinished async renders are not persisted with the project save; saving neither waits for nor cancels them. Ending the session/process before done abandons the task, the output file may never be written, and a new session cannot recover the old renderId. Wait with yeban_render_master_status, or cancel queued/running tasks with yeban_render_master_cancel (cancelled tasks write no file).",
                "Les rendus asynchrones inachevés ne sont pas persistés avec la sauvegarde du projet ; sauvegarder ne les attend ni ne les annule. Terminer la session/le processus avant done abandonne la tâche, le fichier de sortie peut ne jamais être écrit, et une nouvelle session ne peut pas récupérer l'ancien renderId. Attendez avec yeban_render_master_status, ou annulez les tâches en file/en cours avec yeban_render_master_cancel (aucun fichier écrit après annulation).",
                "Los renders asíncronos sin terminar no se persisten con el guardado del proyecto; guardar no los espera ni los cancela. Terminar la sesión/el proceso antes de done abandona la tarea, el archivo de salida puede no generarse y una sesión nueva no puede recuperar el renderId anterior. Espera con yeban_render_master_status o cancela las tareas en cola/en curso con yeban_render_master_cancel (al cancelar no se escribe archivo).",
                "Renders assíncronos inacabados não são persistidos com o salvamento do projeto; salvar não os aguarda nem os cancela. Encerrar a sessão/o processo antes de done abandona a tarefa, o arquivo de saída pode nunca ser gravado e uma nova sessão não recupera o renderId antigo. Aguarde com yeban_render_master_status ou cancele tarefas na fila/em execução com yeban_render_master_cancel (cancelar não grava arquivo).",
                "未完了の非同期レンダーはプロジェクト保存では永続化されません。保存しても待機もキャンセルもされません。done 前にセッション/プロセスを終了するとタスクは破棄され、出力ファイルが生成されない場合があり、新しいセッションでは旧 renderId を復旧できません。yeban_render_master_status で完了を待つか、yeban_render_master_cancel でキュー中/実行中のタスクをキャンセルしてください（キャンセル後はファイルに書きません）。",
                "미완료 비동기 렌더는 프로젝트 저장과 함께 영속되지 않습니다. 저장해도 기다리거나 취소하지 않습니다. done 전에 세션/프로세스를 종료하면 작업이 버려지고 출력 파일이 생성되지 않을 수 있으며, 새 세션에서는 이전 renderId를 복구할 수 없습니다. yeban_render_master_status로 완료를 기다리거나 yeban_render_master_cancel로 대기/실행 중 작업을 취소하세요(취소하면 파일을 쓰지 않습니다).",
                "Незавершённые асинхронные рендеры не сохраняются вместе с проектом; сохранение не ждёт и не отменяет их. Завершение сеанса/процесса до done бросает задачу, выходной файл может не появиться, а новый сеанс не восстановит старый renderId. Дождитесь завершения через yeban_render_master_status или отмените задачи в очереди/выполнении через yeban_render_master_cancel (после отмены файл не пишется).",
                "Unvollständige asynchrone Renders werden mit dem Projekt nicht persistiert; Speichern wartet nicht auf sie und bricht sie nicht ab. Das Beenden der Sitzung/des Prozesses vor done verwirft die Aufgabe, die Ausgabedatei entsteht möglicherweise nie, und eine neue Sitzung kann die alte renderId nicht wiederherstellen. Warten Sie mit yeban_render_master_status oder brechen Sie wartende/laufende Aufgaben mit yeban_render_master_cancel ab (nach Abbruch wird keine Datei geschrieben).",
            ],
            Self::PendingRendersCloseNote => [
                "关闭工程不会等待、取消或持久化未完成异步 render；同会话内仍可用旧 renderId 查询，但结束会话/进程将放弃该任务、输出文件可能不生成，新会话重开工程无法恢复旧 renderId。用 yeban_render_master_status 等待完成，或用 yeban_render_master_cancel 取消排队中或运行中的任务（取消后不落盘）。",
                "Closing the project neither waits for, cancels, nor persists unfinished async renders; the old renderId stays queryable within this session, but ending the session/process abandons the task, the output file may never be written, and a new session cannot recover the old renderId. Wait with yeban_render_master_status, or cancel queued/running tasks with yeban_render_master_cancel (cancelled tasks write no file).",
                "Fermer le projet n'attend, n'annule ni ne persiste les rendus asynchrones inachevés ; l'ancien renderId reste consultable dans cette session, mais terminer la session/le processus abandonne la tâche, le fichier de sortie peut ne jamais être écrit, et une nouvelle session ne peut pas récupérer l'ancien renderId. Attendez avec yeban_render_master_status, ou annulez les tâches en file/en cours avec yeban_render_master_cancel (aucun fichier écrit après annulation).",
                "Cerrar el proyecto no espera, no cancela ni persiste los renders asíncronos sin terminar; el renderId anterior sigue consultable en esta sesión, pero terminar la sesión/el proceso abandona la tarea, el archivo de salida puede no generarse y una sesión nueva no puede recuperar el renderId anterior. Espera con yeban_render_master_status o cancela las tareas en cola/en curso con yeban_render_master_cancel (al cancelar no se escribe archivo).",
                "Fechar o projeto não aguarda, não cancela nem persiste renders assíncronos inacabados; o renderId antigo continua consultável nesta sessão, mas encerrar a sessão/o processo abandona a tarefa, o arquivo de saída pode nunca ser gravado e uma nova sessão não recupera o renderId antigo. Aguarde com yeban_render_master_status ou cancele tarefas na fila/em execução com yeban_render_master_cancel (cancelar não grava arquivo).",
                "プロジェクトを閉じても未完了の非同期レンダーは待機・キャンセル・永続化されません。同一セッション内では旧 renderId で照会できますが、セッション/プロセスを終了するとタスクは破棄され、出力ファイルが生成されない場合があり、新しいセッションでは旧 renderId を復旧できません。yeban_render_master_status で完了を待つか、yeban_render_master_cancel でキュー中/実行中のタスクをキャンセルしてください（キャンセル後はファイルに書きません）。",
                "프로젝트를 닫아도 미완료 비동기 렌더를 기다리거나 취소하거나 영속하지 않습니다. 같은 세션에서는 이전 renderId로 조회할 수 있지만, 세션/프로세스를 종료하면 작업이 버려지고 출력 파일이 생성되지 않을 수 있으며 새 세션에서는 이전 renderId를 복구할 수 없습니다. yeban_render_master_status로 완료를 기다리거나 yeban_render_master_cancel로 대기/실행 중 작업을 취소하세요(취소하면 파일을 쓰지 않습니다).",
                "Закрытие проекта не ждёт, не отменяет и не сохраняет незавершённые асинхронные рендеры; старый renderId доступен для запроса в этом сеансе, но завершение сеанса/процесса бросает задачу, выходной файл может не появиться, а новый сеанс не восстановит старый renderId. Дождитесь завершения через yeban_render_master_status или отмените задачи в очереди/выполнении через yeban_render_master_cancel (после отмены файл не пишется).",
                "Das Schließen des Projekts wartet nicht auf unvollständige asynchrone Renders, bricht sie nicht ab und persistiert sie nicht; die alte renderId bleibt in dieser Sitzung abfragbar, aber das Beenden der Sitzung/des Prozesses verwirft die Aufgabe, die Ausgabedatei entsteht möglicherweise nie, und eine neue Sitzung kann die alte renderId nicht wiederherstellen. Warten Sie mit yeban_render_master_status oder brechen Sie wartende/laufende Aufgaben mit yeban_render_master_cancel ab (nach Abbruch wird keine Datei geschrieben).",
            ],
            Self::PendingRendersOpenNote => [
                "异步 render 是会话内状态，不随工程文件持久化：重开工程不会恢复上一会话未完成的 render，旧 renderId 在新会话不可查询/不可取消，需要结果请重新启动渲染。本会话内仍 pending 的任务列在 renders，可用 yeban_render_master_status 继续查询。",
                "Async renders are session-only state and are not persisted in the project file: reopening does not restore unfinished renders from a previous session, and old renderIds cannot be queried or cancelled in a new session; start the render again if you need the result. Tasks still pending in this session are listed in renders and can be checked with yeban_render_master_status.",
                "Les rendus asynchrones sont un état de session, non persisté dans le fichier projet : rouvrir ne restaure pas les rendus inachevés d'une session précédente, et les anciens renderId ne peuvent être ni consultés ni annulés dans une nouvelle session ; relancez le rendu si vous avez besoin du résultat. Les tâches encore en attente dans cette session sont listées dans renders et consultables via yeban_render_master_status.",
                "Los renders asíncronos son estado de sesión y no se persisten en el archivo del proyecto: reabrir no restaura los renders sin terminar de una sesión anterior, y los renderId anteriores no se pueden consultar ni cancelar en una sesión nueva; vuelve a iniciar el render si necesitas el resultado. Las tareas aún pendientes en esta sesión están en renders y se consultan con yeban_render_master_status.",
                "Renders assíncronos são estado de sessão e não são persistidos no arquivo do projeto: reabrir não restaura renders inacabados de uma sessão anterior, e renderIds antigos não podem ser consultados nem cancelados numa nova sessão; inicie o render de novo se precisar do resultado. Tarefas ainda pendentes nesta sessão estão em renders e podem ser consultadas com yeban_render_master_status.",
                "非同期レンダーはセッション内状態で、プロジェクトファイルには永続化されません。再度開いても前セッションの未完了レンダーは復旧せず、旧 renderId は新しいセッションでは照会もキャンセルもできません。結果が必要ならレンダーを再開してください。本セッションで pending のタスクは renders に列挙され、yeban_render_master_status で照会できます。",
                "비동기 렌더는 세션 내 상태이며 프로젝트 파일에 영속되지 않습니다. 다시 열어도 이전 세션의 미완료 렌더는 복구되지 않고, 이전 renderId는 새 세션에서 조회하거나 취소할 수 없습니다. 결과가 필요하면 렌더를 다시 시작하세요. 이 세션에서 pending인 작업은 renders에 나열되며 yeban_render_master_status로 조회할 수 있습니다.",
                "Асинхронные рендеры — состояние сеанса и не сохраняются в файле проекта: повторное открытие не восстанавливает незавершённые рендеры предыдущего сеанса, а старые renderId нельзя запросить или отменить в новом сеансе; запустите рендер заново, если нужен результат. Задачи, всё ещё ожидающие в этом сеансе, перечислены в renders и доступны через yeban_render_master_status.",
                "Asynchrone Renders sind Sitzungszustand und werden nicht in der Projektdatei persistiert: Erneutes Öffnen stellt unvollständige Renders einer früheren Sitzung nicht wieder her, und alte renderIds können in einer neuen Sitzung weder abgefragt noch abgebrochen werden; starten Sie den Render erneut, wenn Sie das Ergebnis brauchen. In dieser Sitzung noch ausstehende Aufgaben stehen in renders und sind über yeban_render_master_status abfragbar.",
            ],
            Self::CloseDiscardDocPreview => [
                "将丢弃未保存的工程文档编辑",
                "will discard unsaved project document edits",
                "rejettera les modifications non enregistrées du document du projet",
                "descartará las ediciones no guardadas del documento del proyecto",
                "descartará as edições não salvas do documento do projeto",
                "未保存のプロジェクトドキュメント編集を破棄します",
                "저장되지 않은 프로젝트 문서 편집을 버립니다",
                "будут отброшены несохранённые правки документа проекта",
                "wird nicht gespeicherte Projekt-Dokumentänderungen verwerfen",
            ],
            Self::CloseDiscardDocActual => [
                "丢弃了未保存的工程文档编辑",
                "discarded unsaved project document edits",
                "a rejeté les modifications non enregistrées du document du projet",
                "descartó las ediciones no guardadas del documento del proyecto",
                "descartou as edições não salvas do documento do projeto",
                "未保存のプロジェクトドキュメント編集を破棄しました",
                "저장되지 않은 프로젝트 문서 편집을 버렸습니다",
                "отброшены несохранённые правки документа проекта",
                "nicht gespeicherte Projekt-Dokumentänderungen verworfen",
            ],
            Self::CloseDiscardProposalsPreview => [
                "将丢弃 {} 条未保存的未合并提案（见 discardedProposalIds）",
                "will discard {} unsaved unmerged proposal(s) (see discardedProposalIds)",
                "rejettera {} proposition(s) non fusionnée(s) non enregistrée(s) (voir discardedProposalIds)",
                "descartará {} propuesta(s) sin fusionar no guardada(s) (ver discardedProposalIds)",
                "descartará {} proposta(s) não mesclada(s) não salva(s) (ver discardedProposalIds)",
                "未保存の未マージ提案 {} 件を破棄します（discardedProposalIds 参照）",
                "저장되지 않은 미병합 제안 {}건을 버립니다(discardedProposalIds 참조)",
                "будут отброшены несохранённые неслитые предложения: {} (см. discardedProposalIds)",
                "wird {} nicht gespeicherte, nicht zusammengeführte Vorschläge verwerfen (siehe discardedProposalIds)",
            ],
            Self::CloseDiscardProposalsActual => [
                "丢弃了 {} 条未保存的未合并提案（见 discardedProposalIds）",
                "discarded {} unsaved unmerged proposal(s) (see discardedProposalIds)",
                "a rejeté {} proposition(s) non fusionnée(s) non enregistrée(s) (voir discardedProposalIds)",
                "descartó {} propuesta(s) sin fusionar no guardada(s) (ver discardedProposalIds)",
                "descartou {} proposta(s) não mesclada(s) não salva(s) (ver discardedProposalIds)",
                "未保存の未マージ提案 {} 件を破棄しました（discardedProposalIds 参照）",
                "저장되지 않은 미병합 제안 {}건을 버렸습니다(discardedProposalIds 참조)",
                "отброшены несохранённые неслитые предложения: {} (см. discardedProposalIds)",
                "{} nicht gespeicherte, nicht zusammengeführte Vorschläge verworfen (siehe discardedProposalIds)",
            ],
            Self::CloseDiscardArchivePreview => [
                "将丢弃 {} 条未落盘的提案归档（合并/拒绝）记录",
                "will discard {} unsaved proposal archive (merge/reject) record(s)",
                "rejettera {} enregistrement(s) d'archive de proposition (fusion/rejet) non enregistré(s)",
                "descartará {} registro(s) de archivo de propuestas (fusión/rechazo) no guardado(s)",
                "descartará {} registro(s) de arquivo de propostas (mesclagem/rejeição) não salvo(s)",
                "未保存の提案アーカイブ（マージ/却下）記録 {} 件を破棄します",
                "저장되지 않은 제안 아카이브(병합/거부) 기록 {}건을 버립니다",
                "будут отброшены несохранённые записи архива предложений (слияние/отклонение): {}",
                "wird {} nicht gespeicherte Archiv-Einträge von Vorschlägen (Zusammenführen/Ablehnen) verwerfen",
            ],
            Self::CloseDiscardArchiveActual => [
                "丢弃了 {} 条未落盘的提案归档（合并/拒绝）记录",
                "discarded {} unsaved proposal archive (merge/reject) record(s)",
                "a rejeté {} enregistrement(s) d'archive de proposition (fusion/rejet) non enregistré(s)",
                "descartó {} registro(s) de archivo de propuestas (fusión/rechazo) no guardado(s)",
                "descartou {} registro(s) de arquivo de propostas (mesclagem/rejeição) não salvo(s)",
                "未保存の提案アーカイブ（マージ/却下）記録 {} 件を破棄しました",
                "저장되지 않은 제안 아카이브(병합/거부) 기록 {}건을 버렸습니다",
                "отброшены несохранённые записи архива предложений (слияние/отклонение): {}",
                "{} nicht gespeicherte Archiv-Einträge von Vorschlägen (Zusammenführen/Ablehnen) verworfen",
            ],
            Self::CloseDiscardNothing => [
                "saveFirst:false 未丢弃未保存的工程文档编辑，也未丢弃未保存的未合并提案。",
                "saveFirst:false discarded no unsaved project document edits and no unsaved unmerged proposals.",
                "saveFirst:false n'a rejeté ni modifications non enregistrées du document du projet, ni propositions non fusionnées non enregistrées.",
                "saveFirst:false no descartó ediciones no guardadas del documento del proyecto ni propuestas sin fusionar no guardadas.",
                "saveFirst:false não descartou edições não salvas do documento do projeto nem propostas não mescladas não salvas.",
                "saveFirst:false は未保存のプロジェクトドキュメント編集も未保存の未マージ提案も破棄していません。",
                "saveFirst:false는 저장되지 않은 프로젝트 문서 편집도, 저장되지 않은 미병합 제안도 버리지 않았습니다.",
                "saveFirst:false не отбросил несохранённые правки документа проекта и несохранённые неслитые предложения.",
                "saveFirst:false hat weder nicht gespeicherte Projekt-Dokumentänderungen noch nicht gespeicherte, nicht zusammengeführte Vorschläge verworfen.",
            ],
            Self::CloseDiscardWrapper => [
                "saveFirst:false {}；这些改动无法从本次会话恢复。",
                "saveFirst:false {}; these changes cannot be recovered from this session.",
                "saveFirst:false {} ; ces modifications ne peuvent pas être récupérées depuis cette session.",
                "saveFirst:false {}; estos cambios no se pueden recuperar desde esta sesión.",
                "saveFirst:false {}; estas alterações não podem ser recuperadas desta sessão.",
                "saveFirst:false {}。これらの変更は本セッションから復旧できません。",
                "saveFirst:false {}; 이 변경 사항은 이 세션에서 복구할 수 없습니다.",
                "saveFirst:false {}; эти изменения нельзя восстановить из этого сеанса.",
                "saveFirst:false {}; diese Änderungen können aus dieser Sitzung nicht wiederhergestellt werden.",
            ],
            Self::CloseDiscardPreserved => [
                "{} 条已落盘的未合并提案保留，重开工程后恢复。",
                "{} persisted unmerged proposal(s) are kept and restored on reopen.",
                "{} proposition(s) non fusionnée(s) persistée(s) sont conservées et restaurées à la réouverture.",
                "Se conservan {} propuesta(s) sin fusionar persistida(s) y se restauran al reabrir.",
                "{} proposta(s) não mesclada(s) persistida(s) são mantidas e restauradas ao reabrir.",
                "永続化済みの未マージ提案 {} 件は保持され、再度開くと復旧します。",
                "영속된 미병합 제안 {}건은 유지되며 다시 열면 복구됩니다.",
                "Сохранённые неслитые предложения ({}) сохранены и восстановятся при повторном открытии.",
                "{} persistierte, nicht zusammengeführte Vorschläge bleiben erhalten und werden beim erneuten Öffnen wiederhergestellt.",
            ],
            Self::CloseDiscardRestored => [
                "{} 条保存后已合并/拒绝的提案未落盘该状态，重开工程后会重新出现为未合并（见 restoredProposalIds）。",
                "{} proposal(s) merged/rejected after the last save were not persisted in that state and will reappear as unmerged on reopen (see restoredProposalIds).",
                "{} proposition(s) fusionnée(s)/rejetée(s) après la dernière sauvegarde n'ont pas été persistées dans cet état et réapparaîtront comme non fusionnées à la réouverture (voir restoredProposalIds).",
                "{} propuesta(s) fusionada(s)/rechazada(s) tras el último guardado no se persistieron en ese estado y reaparecerán sin fusionar al reabrir (ver restoredProposalIds).",
                "{} proposta(s) mesclada(s)/rejeitada(s) após o último salvamento não foram persistidas nesse estado e reaparecerão como não mescladas ao reabrir (ver restoredProposalIds).",
                "前回保存後にマージ/拒否された提案 {} 件はその状態が永続化されておらず、再度開くと未マージとして再び現れます（restoredProposalIds 参照）。",
                "마지막 저장 후 병합/거부된 제안 {}건은 그 상태가 영속되지 않아 다시 열면 미병합으로 다시 나타납니다(restoredProposalIds 참조).",
                "Предложения, слитые/отклонённые после последнего сохранения ({}), не сохранены в этом состоянии и при повторном открытии снова появятся как неслитые (см. restoredProposalIds).",
                "{} nach dem letzten Speichern zusammengeführte/abgelehnte Vorschläge wurden in diesem Zustand nicht persistiert und erscheinen beim erneuten Öffnen wieder als nicht zusammengeführt (siehe restoredProposalIds).",
            ],
            Self::CloseDiscardKeepHint => [
                "如需保留请改用 saveFirst:true 或先调用 yeban_save_project。",
                "To keep them, use saveFirst:true or call yeban_save_project first.",
                "Pour les conserver, utilisez saveFirst:true ou appelez d'abord yeban_save_project.",
                "Para conservarlos, usa saveFirst:true o llama primero a yeban_save_project.",
                "Para mantê-las, use saveFirst:true ou chame yeban_save_project antes.",
                "保持する場合は saveFirst:true を使うか、先に yeban_save_project を呼んでください。",
                "유지하려면 saveFirst:true를 사용하거나 먼저 yeban_save_project를 호출하세요.",
                "Чтобы сохранить их, используйте saveFirst:true или сначала вызовите yeban_save_project.",
                "Zum Behalten saveFirst:true verwenden oder zuerst yeban_save_project aufrufen.",
            ],
            Self::ClosePendingNoneDiscarded => [
                "saveFirst:false 关闭未丢弃未合并提案：{} 条已落盘提案保留，重开工程后恢复。",
                "saveFirst:false close discarded no unmerged proposals: {} persisted proposal(s) are kept and restored on reopen.",
                "La fermeture saveFirst:false n'a rejeté aucune proposition non fusionnée : {} proposition(s) persistée(s) sont conservées et restaurées à la réouverture.",
                "El cierre saveFirst:false no descartó propuestas sin fusionar: se conservan {} propuesta(s) persistida(s) y se restauran al reabrir.",
                "O fechamento saveFirst:false não descartou propostas não mescladas: {} proposta(s) persistida(s) são mantidas e restauradas ao reabrir.",
                "saveFirst:false のクローズは未マージ提案を破棄していません。永続化済み提案 {} 件は保持され、再度開くと復旧します。",
                "saveFirst:false 닫기는 미병합 제안을 버리지 않았습니다. 영속된 제안 {}건은 유지되며 다시 열면 복구됩니다.",
                "Закрытие saveFirst:false не отбросило неслитые предложения: сохранённые предложения ({}) сохранены и восстановятся при повторном открытии.",
                "Schließen mit saveFirst:false hat keine nicht zusammengeführten Vorschläge verworfen: {} persistierte Vorschläge bleiben erhalten und werden beim erneuten Öffnen wiederhergestellt.",
            ],
            Self::ClosePendingDiscarded => [
                "saveFirst:false 关闭丢弃了 {} 条未保存的未合并提案（见 discardedProposalIds）；{} 条已落盘提案保留，重开工程后恢复。",
                "saveFirst:false close discarded {} unsaved unmerged proposal(s) (see discardedProposalIds); {} persisted proposal(s) are kept and restored on reopen.",
                "La fermeture saveFirst:false a rejeté {} proposition(s) non fusionnée(s) non enregistrée(s) (voir discardedProposalIds) ; {} proposition(s) persistée(s) sont conservées et restaurées à la réouverture.",
                "El cierre saveFirst:false descartó {} propuesta(s) sin fusionar no guardada(s) (ver discardedProposalIds); se conservan {} propuesta(s) persistida(s) y se restauran al reabrir.",
                "O fechamento saveFirst:false descartou {} proposta(s) não mesclada(s) não salva(s) (ver discardedProposalIds); {} proposta(s) persistida(s) são mantidas e restauradas ao reabrir.",
                "saveFirst:false のクローズは未保存の未マージ提案 {} 件を破棄しました（discardedProposalIds 参照）。永続化済み提案 {} 件は保持され、再度開くと復旧します。",
                "saveFirst:false 닫기는 저장되지 않은 미병합 제안 {}건을 버렸습니다(discardedProposalIds 참조). 영속된 제안 {}건은 유지되며 다시 열면 복구됩니다.",
                "Закрытие saveFirst:false отбросило несохранённые неслитые предложения: {} (см. discardedProposalIds); сохранённые предложения ({}) сохранены и восстановятся при повторном открытии.",
                "Schließen mit saveFirst:false hat {} nicht gespeicherte, nicht zusammengeführte Vorschläge verworfen (siehe discardedProposalIds); {} persistierte Vorschläge bleiben erhalten und werden beim erneuten Öffnen wiederhergestellt.",
            ],
            Self::ClosePendingRestored => [
                "{} 条已保存提案的合并/拒绝尚未落盘（persisted=false，见 restoredProposalIds）；重开工程将恢复为未合并。",
                "The merge/rejection of {} saved proposal(s) is not yet persisted (persisted=false, see restoredProposalIds); reopening restores them as unmerged.",
                "La fusion/le rejet de {} proposition(s) enregistrée(s) n'est pas encore persisté (persisted=false, voir restoredProposalIds) ; la réouverture les restaure comme non fusionnées.",
                "La fusión/el rechazo de {} propuesta(s) guardada(s) aún no se ha persistido (persisted=false, ver restoredProposalIds); al reabrir vuelven a estar sin fusionar.",
                "A mesclagem/rejeição de {} proposta(s) salva(s) ainda não foi persistida (persisted=false, ver restoredProposalIds); ao reabrir elas voltam como não mescladas.",
                "保存済み提案 {} 件のマージ/拒否はまだ永続化されていません（persisted=false、restoredProposalIds 参照）。再度開くと未マージに戻ります。",
                "저장된 제안 {}건의 병합/거부는 아직 영속되지 않았습니다(persisted=false, restoredProposalIds 참조). 다시 열면 미병합으로 돌아갑니다.",
                "Слияние/отклонение сохранённых предложений ({}) ещё не сохранено (persisted=false, см. restoredProposalIds); при повторном открытии они вернутся как неслитые.",
                "Das Zusammenführen/Ablehnen von {} gespeicherten Vorschlägen ist noch nicht persistiert (persisted=false, siehe restoredProposalIds); beim erneuten Öffnen sind sie wieder nicht zusammengeführt.",
            ],
            Self::PendingSiblingNewConflictHint => [
                "新提案与既有未合并提案存在顺序依赖的互斥：某种合并顺序下先合并的一条会使另一条与主分支冲突、不能原样合并（另一顺序可能两条都可合并）；继续前按能双合并的顺序处理，或先处理冲突提案并按当前状态重新提案",
                "The new proposal and an existing unmerged proposal are order-dependently exclusive: in one merge order the first merged makes the other conflict with the main branch and unable to merge as-is (the other order may let both merge); merge in the order that lets both land, or handle the conflicting proposal and re-propose against the current state before continuing",
                "La nouvelle proposition et une proposition non fusionnée existante sont mutuellement exclusives selon l'ordre : dans un ordre de fusion, la première fusionnée empêche l'autre de fusionner telle quelle avec la branche principale (l'autre ordre peut laisser les deux fusionner) ; fusionnez dans l'ordre qui laisse les deux passer, ou résolvez la proposition en conflit et recréez-la selon l'état actuel avant de continuer",
                "La nueva propuesta y una propuesta sin fusionar existente son excluyentes según el orden: en un orden de fusión, la primera fusionada hace que la otra entre en conflicto con la rama principal y no pueda fusionarse tal cual (el otro orden puede permitir ambas); fusiona en el orden que permita ambas, o resuelve la propuesta en conflicto y vuelve a proponer según el estado actual antes de continuar",
                "A nova proposta e uma proposta não mesclada existente são exclusivas conforme a ordem: em uma ordem de mesclagem, a primeira mesclada faz a outra entrar em conflito com o ramo principal e não poder ser mesclada como está (a outra ordem pode permitir ambas); mescle na ordem que permite ambas, ou trate a proposta em conflito e proponha novamente conforme o estado atual antes de continuar",
                "新しい提案と既存の未マージ提案は順序依存で競合しています。あるマージ順序では先にマージした方がもう一方をメインブランチと競合させ、そのままではマージできなくなります（逆順では両方マージできる場合があります）。両方が通る順序でマージするか、続行する前に競合提案を処理し、現在の状態に基づいて再提案してください",
                "새 제안과 기존 미병합 제안은 순서에 따라 서로 배타적입니다. 한 병합 순서에서는 먼저 병합한 쪽이 다른 쪽을 메인 브랜치와 충돌하게 만들어 그대로는 병합할 수 없게 합니다(반대 순서에서는 둘 다 병합될 수 있습니다). 둘 다 가능한 순서로 병합하거나, 계속하기 전에 충돌 제안을 처리하고 현재 상태에 맞게 다시 제안하세요",
                "Новое предложение и существующее неслитое предложение взаимоисключающие в зависимости от порядка: при одном порядке слияния первое слитое приводит второе к конфликту с основной веткой и невозможности слить его как есть (обратный порядок может позволить слить оба); сливайте в порядке, допускающем оба, или обработайте конфликтующее предложение и создайте новое по текущему состоянию перед продолжением",
                "Der neue Vorschlag und ein vorhandener nicht zusammengeführter Vorschlag schließen sich reihenfolgeabhängig aus: In einer Reihenfolge gerät der andere nach dem ersten Zusammenführen in Konflikt mit dem Hauptzweig und lässt sich nicht unverändert zusammenführen (die andere Reihenfolge kann beide zulassen); führen Sie in der Reihenfolge zusammen, die beide zulässt, oder behandeln Sie den Konfliktsvorschlag und schlagen Sie anhand des aktuellen Zustands neu vor, bevor Sie fortfahren",
            ],
            Self::PendingSiblingExistingMainConflictHint => [
                "已有未合并提案与当前主分支冲突、不能原样合并；继续前先 yeban_reject_proposal 拒绝并按当前状态重新提案",
                "An existing unmerged proposal conflicts with the current main branch and cannot be merged as-is; reject it with yeban_reject_proposal and re-propose against the current state before continuing",
                "Une proposition non fusionnée existante est en conflit avec la branche principale actuelle et ne peut pas être fusionnée telle quelle ; rejetez-la avec yeban_reject_proposal et recréez-la selon l'état actuel avant de continuer",
                "Una propuesta sin fusionar existente entra en conflicto con la rama principal actual y no puede fusionarse tal cual; recházala con yeban_reject_proposal y vuelve a proponer según el estado actual antes de continuar",
                "Uma proposta não mesclada existente entra em conflito com o ramo principal atual e não pode ser mesclada como está; rejeite-a com yeban_reject_proposal e proponha novamente conforme o estado atual antes de continuar",
                "既存の未マージ提案が現在のメインブランチと競合しており、そのままではマージできません。続行する前に yeban_reject_proposal で却下し、現在の状態に基づいて再提案してください",
                "기존 미병합 제안이 현재 메인 브랜치와 충돌하여 그대로는 병합할 수 없습니다. 계속하기 전에 yeban_reject_proposal로 거부하고 현재 상태에 맞게 다시 제안하세요",
                "Существующее неслитое предложение конфликтует с текущей основной веткой и не может быть слито как есть; отклоните его через yeban_reject_proposal и создайте новое по текущему состоянию перед продолжением",
                "Ein vorhandener nicht zusammengeführter Vorschlag steht im Konflikt mit dem aktuellen Hauptzweig und lässt sich nicht unverändert zusammenführen; lehnen Sie ihn mit yeban_reject_proposal ab und schlagen Sie anhand des aktuellen Zustands neu vor, bevor Sie fortfahren",
            ],
            Self::PendingSiblingMainlineEditConflictHint => [
                "主分支落地本次编辑后，以上未合并提案已与当前主分支冲突、不能原样合并；继续前先 yeban_reject_proposal 拒绝并按当前状态重新提案",
                "After the main branch applied this edit, the unmerged proposal(s) above now conflict with the current main branch and cannot be merged as-is; reject them with yeban_reject_proposal and re-propose against the current state before continuing",
                "Après l'application de cette modification sur la branche principale, la ou les propositions non fusionnées ci-dessus sont désormais en conflit avec la branche principale et ne peuvent pas être fusionnées telles quelles ; rejetez-les avec yeban_reject_proposal et recréez-les selon l'état actuel avant de continuer",
                "Tras aplicar esta edición en la rama principal, la(s) propuesta(s) sin fusionar anteriores ahora entran en conflicto con la rama principal actual y no pueden fusionarse tal cual; recházalas con yeban_reject_proposal y vuelve a proponer según el estado actual antes de continuar",
                "Após a aplicação desta edição no ramo principal, a(s) proposta(s) não mesclada(s) acima agora entram em conflito com o ramo principal atual e não podem ser mescladas como estão; rejeite-as com yeban_reject_proposal e proponha novamente conforme o estado atual antes de continuar",
                "メインブランチに今回の編集を反映した後、上記の未マージ提案は現在のメインブランチと競合し、そのままではマージできなくなりました。続行する前に yeban_reject_proposal で却下し、現在の状態に基づいて再提案してください",
                "메인 브랜치에 이번 편집을 반영한 후 위의 미병합 제안이 현재 메인 브랜치와 충돌하여 그대로는 병합할 수 없게 되었습니다. 계속하기 전에 yeban_reject_proposal로 거부하고 현재 상태에 맞게 다시 제안하세요",
                "После применения этой правки в основной ветке указанные выше неслитые предложения теперь конфликтуют с текущей основной веткой и не могут быть слиты как есть; отклоните их через yeban_reject_proposal и создайте новые по текущему состоянию перед продолжением",
                "Nachdem die Hauptzweig-Änderung angewendet wurde, stehen die oben genannten nicht zusammengeführten Vorschläge nun im Konflikt mit dem aktuellen Hauptzweig und lassen sich nicht unverändert zusammenführen; lehnen Sie sie mit yeban_reject_proposal ab und schlagen Sie anhand des aktuellen Zustands neu vor, bevor Sie fortfahren",
            ],
            Self::PendingSiblingMainlineMoveConflictHint => [
                "主分支落地本次移动后，以上未合并提案已与当前主分支冲突、不能原样合并；继续前先 yeban_reject_proposal 拒绝并按当前状态重新提案",
                "After the main branch applied this move, the unmerged proposal(s) above now conflict with the current main branch and cannot be merged as-is; reject them with yeban_reject_proposal and re-propose against the current state before continuing",
                "Après l'application de ce déplacement sur la branche principale, la ou les propositions non fusionnées ci-dessus sont désormais en conflit avec la branche principale et ne peuvent pas être fusionnées telles quelles ; rejetez-les avec yeban_reject_proposal et recréez-les selon l'état actuel avant de continuer",
                "Tras aplicar este movimiento en la rama principal, la(s) propuesta(s) sin fusionar anteriores ahora entran en conflicto con la rama principal actual y no pueden fusionarse tal cual; recházalas con yeban_reject_proposal y vuelve a proponer según el estado actual antes de continuar",
                "Após a aplicação desta movimentação no ramo principal, a(s) proposta(s) não mesclada(s) acima agora entram em conflito com o ramo principal atual e não podem ser mescladas como estão; rejeite-as com yeban_reject_proposal e proponha novamente conforme o estado atual antes de continuar",
                "メインブランチに今回の移動を反映した後、上記の未マージ提案は現在のメインブランチと競合し、そのままではマージできなくなりました。続行する前に yeban_reject_proposal で却下し、現在の状態に基づいて再提案してください",
                "메인 브랜치에 이번 이동을 반영한 후 위의 미병합 제안이 현재 메인 브랜치와 충돌하여 그대로는 병합할 수 없게 되었습니다. 계속하기 전에 yeban_reject_proposal로 거부하고 현재 상태에 맞게 다시 제안하세요",
                "После применения этого перемещения в основной ветке указанные выше неслитые предложения теперь конфликтуют с текущей основной веткой и не могут быть слиты как есть; отклоните их через yeban_reject_proposal и создайте новые по текущему состоянию перед продолжением",
                "Nachdem die Hauptzweig-Verschiebung angewendet wurde, stehen die oben genannten nicht zusammengeführten Vorschläge nun im Konflikt mit dem aktuellen Hauptzweig und lassen sich nicht unverändert zusammenführen; lehnen Sie sie mit yeban_reject_proposal ab und schlagen Sie anhand des aktuellen Zustands neu vor, bevor Sie fortfahren",
            ],
            Self::PendingSiblingMergedThisConflictHint => [
                "本条提案已合并；以上仍未合并的兄弟提案已与当前主分支冲突、不能原样合并；继续前先 yeban_reject_proposal 拒绝并按当前状态重新提案",
                "This proposal has been merged; the still-unmerged sibling proposal(s) above now conflict with the current main branch and cannot be merged as-is; reject them with yeban_reject_proposal and re-propose against the current state before continuing",
                "Cette proposition a été fusionnée ; la ou les propositions sœurs encore non fusionnées ci-dessus sont désormais en conflit avec la branche principale et ne peuvent pas être fusionnées telles quelles ; rejetez-les avec yeban_reject_proposal et recréez-les selon l'état actuel avant de continuer",
                "Esta propuesta se fusionó; la(s) propuesta(s) hermana(s) aún sin fusionar anteriores ahora entran en conflicto con la rama principal actual y no pueden fusionarse tal cual; recházalas con yeban_reject_proposal y vuelve a proponer según el estado actual antes de continuar",
                "Esta proposta foi mesclada; a(s) proposta(s) irmã(s) ainda não mesclada(s) acima agora entram em conflito com o ramo principal atual e não podem ser mescladas como estão; rejeite-as com yeban_reject_proposal e proponha novamente conforme o estado atual antes de continuar",
                "この提案はマージされました。上記のまだ未マージの兄弟提案は現在のメインブランチと競合し、そのままではマージできません。続行する前に yeban_reject_proposal で却下し、現在の状態に基づいて再提案してください",
                "이 제안은 병합되었습니다. 위의 아직 미병합인 형제 제안이 현재 메인 브랜치와 충돌하여 그대로는 병합할 수 없습니다. 계속하기 전에 yeban_reject_proposal로 거부하고 현재 상태에 맞게 다시 제안하세요",
                "Это предложение объединено; указанные выше всё ещё неслитые родственные предложения теперь конфликтуют с текущей основной веткой и не могут быть слиты как есть; отклоните их через yeban_reject_proposal и создайте новые по текущему состоянию перед продолжением",
                "Dieser Vorschlag wurde zusammengeführt; die oben genannten noch nicht zusammengeführten Geschwistervorschläge stehen nun im Konflikt mit dem aktuellen Hauptzweig und lassen sich nicht unverändert zusammenführen; lehnen Sie sie mit yeban_reject_proposal ab und schlagen Sie anhand des aktuellen Zustands neu vor, bevor Sie fortfahren",
            ],
            Self::PendingSiblingMergeOtherConflictHint => [
                "合并本条后，以上兄弟提案已与当前主分支冲突、不能原样合并；用 yeban_reject_proposal 拒绝后按当前状态重新提案",
                "After merging this proposal, the sibling proposal(s) above now conflict with the current main branch and cannot be merged as-is; reject them with yeban_reject_proposal and then re-propose against the current state",
                "Après la fusion de cette proposition, la ou les propositions sœurs ci-dessus sont désormais en conflit avec la branche principale et ne peuvent pas être fusionnées telles quelles ; rejetez-les avec yeban_reject_proposal puis recréez-les selon l'état actuel",
                "Tras fusionar esta propuesta, la(s) propuesta(s) hermana(s) anteriores ahora entran en conflicto con la rama principal actual y no pueden fusionarse tal cual; recházalas con yeban_reject_proposal y luego vuelve a proponer según el estado actual",
                "Após mesclar esta proposta, a(s) proposta(s) irmã(s) acima agora entram em conflito com o ramo principal atual e não podem ser mescladas como estão; rejeite-as com yeban_reject_proposal e depois proponha novamente conforme o estado atual",
                "この提案をマージした後、上記の兄弟提案は現在のメインブランチと競合し、そのままではマージできません。yeban_reject_proposal で却下してから現在の状態に基づいて再提案してください",
                "이 제안을 병합한 후 위의 형제 제안이 현재 메인 브랜치와 충돌하여 그대로는 병합할 수 없습니다. yeban_reject_proposal로 거부한 다음 현재 상태에 맞게 다시 제안하세요",
                "После слияния этого предложения указанные выше родственные предложения конфликтуют с текущей основной веткой и не могут быть слиты как есть; отклоните их через yeban_reject_proposal и затем создайте новые по текущему состоянию",
                "Nach dem Zusammenführen dieses Vorschlags stehen die oben genannten Geschwistervorschläge nun im Konflikt mit dem aktuellen Hauptzweig und lassen sich nicht unverändert zusammenführen; lehnen Sie sie mit yeban_reject_proposal ab und schlagen Sie dann anhand des aktuellen Zustands neu vor",
            ],
            Self::MergeConflictNextStep => [
                "核对该提案的 conflict/baseCommitMoved；确认真冲突后 reject 该提案并按当前状态重新提案，不要原样重试 merge",
                "Check this proposal's conflict/baseCommitMoved; after confirming a true conflict, reject the proposal and re-propose against the current state instead of retrying merge unchanged",
                "Vérifiez conflict/baseCommitMoved de cette proposition ; après confirmation d'un vrai conflit, rejetez-la et recréez-la selon l'état actuel au lieu de relancer merge tel quel",
                "Revisa conflict/baseCommitMoved de esta propuesta; tras confirmar un conflicto real, recházala y vuelve a proponer según el estado actual en lugar de reintentar merge tal cual",
                "Verifique conflict/baseCommitMoved desta proposta; após confirmar um conflito real, rejeite-a e proponha novamente conforme o estado atual em vez de repetir merge como está",
                "この提案の conflict/baseCommitMoved を確認し、真の競合と確認できたら提案を却下して現在の状態に基づいて再提案してください。merge をそのまま再試行しないでください",
                "이 제안의 conflict/baseCommitMoved를 확인한 뒤 실제 충돌이면 제안을 거부하고 현재 상태에 맞게 다시 제안하세요. merge를 그대로 재시도하지 마세요",
                "Проверьте conflict/baseCommitMoved этого предложения; убедившись в реальном конфликте, отклоните предложение и создайте новое по текущему состоянию, не повторяя merge как есть",
                "Prüfen Sie conflict/baseCommitMoved dieses Vorschlags; lehnen Sie das Proposal nach Bestätigung eines echten Konflikts ab und schlagen Sie anhand des aktuellen Zustands neu vor, statt merge unverändert erneut zu versuchen",
            ],
            Self::MergeNameConflictNextStep => [
                "核对该提案的 conflict/baseCommitMoved；腾出名字后重试 merge，或 reject 该提案并换名重新提案",
                "Check this proposal's conflict/baseCommitMoved; free up the name and retry merge, or reject the proposal and re-propose with a different name",
                "Vérifiez conflict/baseCommitMoved de cette proposition ; libérez le nom et relancez merge, ou rejetez la proposition et recréez-la avec un autre nom",
                "Revisa conflict/baseCommitMoved de esta propuesta; libera el nombre y reintenta merge, o rechaza la propuesta y vuelve a proponer con otro nombre",
                "Verifique conflict/baseCommitMoved desta proposta; libere o nome e repita merge, ou rejeite a proposta e proponha novamente com outro nome",
                "この提案の conflict/baseCommitMoved を確認し、名前を空けてから merge を再試行するか、提案を却下して別の名で再提案してください",
                "이 제안의 conflict/baseCommitMoved를 확인한 뒤 이름을 비우고 merge를 재시도하거나 제안을 거부하고 다른 이름으로 다시 제안하세요",
                "Проверьте conflict/baseCommitMoved этого предложения; освободите имя и повторите merge либо отклоните предложение и создайте новое с другим именем",
                "Prüfen Sie conflict/baseCommitMoved dieses Vorschlags; geben Sie den Namen frei und versuchen Sie merge erneut, oder lehnen Sie das Proposal ab und schlagen Sie mit einem anderen Namen neu vor",
            ],
            Self::MergeCueConflictNextStep => [
                "核对该提案的 conflict/baseCommitMoved；腾出编号后重试 merge，或 reject 该提案并换号重新提案",
                "Check this proposal's conflict/baseCommitMoved; free up the cue number and retry merge, or reject the proposal and re-propose with a different number",
                "Vérifiez conflict/baseCommitMoved de cette proposition ; libérez le numéro de cue et relancez merge, ou rejetez la proposition et recréez-la avec un autre numéro",
                "Revisa conflict/baseCommitMoved de esta propuesta; libera el número de cue y reintenta merge, o rechaza la propuesta y vuelve a proponer con otro número",
                "Verifique conflict/baseCommitMoved desta proposta; libere o número de cue e repita merge, ou rejeite a proposta e proponha novamente com outro número",
                "この提案の conflict/baseCommitMoved を確認し、キュー番号を空けてから merge を再試行するか、提案を却下して別の番号で再提案してください",
                "이 제안의 conflict/baseCommitMoved를 확인한 뒤 큐 번호를 비우고 merge를 재시도하거나 제안을 거부하고 다른 번호로 다시 제안하세요",
                "Проверьте conflict/baseCommitMoved этого предложения; освободите номер cue и повторите merge либо отклоните предложение и создайте новое с другим номером",
                "Prüfen Sie conflict/baseCommitMoved dieses Vorschlags; geben Sie die Cue-Nummer frei und versuchen Sie merge erneut, oder lehnen Sie das Proposal ab und schlagen Sie mit einer anderen Nummer neu vor",
            ],
            Self::MergeDeviceChainConflictNextStep => [
                "核对该提案的 conflict/baseCommitMoved；确认后 reject 该提案并按当前设备链重新提案，不要原样重试 merge",
                "Check this proposal's conflict/baseCommitMoved; after confirming, reject the proposal and re-propose against the current device chain instead of retrying merge unchanged",
                "Vérifiez conflict/baseCommitMoved de cette proposition ; après confirmation, rejetez-la et recréez-la selon la chaîne d'appareils actuelle au lieu de relancer merge tel quel",
                "Revisa conflict/baseCommitMoved de esta propuesta; tras confirmarlo, recházala y vuelve a proponer según la cadena de dispositivos actual en lugar de reintentar merge tal cual",
                "Verifique conflict/baseCommitMoved desta proposta; após confirmar, rejeite-a e proponha novamente conforme a cadeia de dispositivos atual em vez de repetir merge como está",
                "この提案の conflict/baseCommitMoved を確認し、確認後に提案を却下して現在のデバイスチェーンに基づいて再提案してください。merge をそのまま再試行しないでください",
                "이 제안의 conflict/baseCommitMoved를 확인한 뒤 제안을 거부하고 현재 장치 체인에 맞게 다시 제안하세요. merge를 그대로 재시도하지 마세요",
                "Проверьте conflict/baseCommitMoved этого предложения; после подтверждения отклоните его и создайте новое по текущей цепочке устройств, не повторяя merge как есть",
                "Prüfen Sie conflict/baseCommitMoved dieses Vorschlags; lehnen Sie das Proposal nach Bestätigung ab und schlagen Sie anhand der aktuellen Gerätekette neu vor, statt merge unverändert erneut zu versuchen",
            ],
            Self::NextStepReplacedRequired => [
                "已把非法的必填字段 `{}` 换成占位符；请填入合法值后重试",
                "Replaced invalid required field `{}` with a placeholder; fill in a valid value before retrying",
                "Le champ requis invalide `{}` a été remplacé par un espace réservé ; saisissez une valeur valide avant de réessayer",
                "Se reemplazó el campo obligatorio no válido `{}` por un marcador; introduce un valor válido antes de reintentar",
                "O campo obrigatório inválido `{}` foi substituído por um marcador; preencha um valor válido antes de tentar novamente",
                "無効な必須フィールド `{}` をプレースホルダーに置き換えました。有効な値を入力してから再試行してください",
                "잘못된 필수 필드 `{}`를 자리표시자로 바꿨습니다. 유효한 값을 입력한 뒤 다시 시도하세요",
                "Недопустимое обязательное поле `{}` заменено заполнителем; укажите допустимое значение и повторите попытку",
                "Das ungültige Pflichtfeld `{}` wurde durch einen Platzhalter ersetzt; tragen Sie einen gültigen Wert ein und versuchen Sie es erneut",
            ],
            Self::ExportPendingWarning => [
                "本次导出只含主分支内容，未包含未合并提案；合并提案后需重新导出。",
                "This export contains only the main branch and excludes unmerged proposals; merge the proposals and export again.",
                "Cet export ne contient que la branche principale et n'inclut pas les propositions non fusionnées ; fusionnez-les puis exportez à nouveau.",
                "Esta exportación solo contiene la rama principal y no incluye propuestas sin fusionar; fusiona las propuestas y vuelve a exportar.",
                "Esta exportação contém apenas a rama principal e não inclui propostas não mescladas; mescle as propostas e exporte novamente.",
                "このエクスポートにはメインブランチの内容のみが含まれ、未マージの提案は含まれていません。提案をマージしてから再エクスポートしてください。",
                "이 내보내기에는 메인 브랜치 내용만 포함되며 병합되지 않은 제안은 포함되지 않습니다. 제안을 병합한 뒤 다시 내보내세요.",
                "Этот экспорт содержит только основную ветку и не включает неслитые предложения; объедините предложения и экспортируйте снова.",
                "Dieser Export enthält nur den Hauptzweig und keine nicht zusammengeführten Vorschläge; führen Sie die Vorschläge zusammen und exportieren Sie erneut.",
            ],
            Self::RenderPendingWarning => [
                "本次渲染只含主分支内容，未包含未合并提案；合并提案后需重新渲染。",
                "This render contains only the main branch and excludes unmerged proposals; merge the proposals and render again.",
                "Ce rendu ne contient que la branche principale et n'inclut pas les propositions non fusionnées ; fusionnez-les puis relancez le rendu.",
                "Esta renderización solo contiene la rama principal y no incluye propuestas sin fusionar; fusiona las propuestas y vuelve a renderizar.",
                "Esta renderização contém apenas a rama principal e não inclui propostas não mescladas; mescle as propostas e renderize novamente.",
                "このレンダリングにはメインブランチの内容のみが含まれ、未マージの提案は含まれていません。提案をマージしてから再レンダリングしてください。",
                "이 렌더링에는 메인 브랜치 내용만 포함되며 병합되지 않은 제안은 포함되지 않습니다. 제안을 병합한 뒤 다시 렌더링하세요.",
                "Этот рендер содержит только основную ветку и не включает неслитые предложения; объедините предложения и выполните рендеринг снова.",
                "Dieses Rendering enthält nur den Hauptzweig und keine nicht zusammengeführten Vorschläge; führen Sie die Vorschläge zusammen und rendern Sie erneut.",
            ],
            Self::RenderPendingAppearedWarning => [
                "本次渲染按启动时快照只含主分支内容；启动后新增的未合并提案未包含在本次渲染中，合并提案后需重新渲染。",
                "This render reflects the snapshot at start and contains only the main branch; unmerged proposals added after start are not included—merge proposals and render again.",
                "Ce rendu reflète l'instantané de démarrage et ne contient que la branche principale ; les propositions non fusionnées ajoutées après le démarrage ne sont pas incluses — fusionnez-les puis relancez le rendu.",
                "Esta renderización refleja la instantánea del inicio y solo contiene la rama principal; las propuestas sin fusionar añadidas después del inicio no se incluyen: fusiónalas y vuelve a renderizar.",
                "Esta renderização reflete o instantâneo do início e contém apenas a rama principal; propostas não mescladas adicionadas após o início não estão incluídas — mescle-as e renderize novamente.",
                "このレンダリングは開始時のスナップショットに基づきメインブランチの内容のみを含みます。開始後に追加された未マージの提案は含まれていません。提案をマージしてから再レンダリングしてください。",
                "이 렌더링은 시작 시 스냅샷을 기준으로 메인 브랜치 내용만 포함하며, 시작 후 추가된 병합되지 않은 제안은 포함되지 않습니다. 제안을 병합한 뒤 다시 렌더링하세요.",
                "Этот рендер основан на снимке на момент запуска и содержит только основную ветку; неслитые предложения, добавленные после запуска, не включены — объедините их и выполните рендеринг снова.",
                "Dieses Rendering basiert auf dem Schnappschuss beim Start und enthält nur den Hauptzweig; nach dem Start hinzugefügte nicht zusammengeführte Vorschläge sind nicht enthalten – führen Sie sie zusammen und rendern Sie erneut.",
            ],
            Self::RenderPendingBlockingWarning => [
                "主分支没有可闻的排程内容（音符与音频片段均为 0），且仍有未合并提案；本次渲染为空，先合并提案再渲染。",
                "The main branch has no audible arranged content (0 notes and 0 audio clips) and still has unmerged proposals; this render is empty—merge proposals first, then render.",
                "La branche principale ne contient aucun contenu audible arrangé (0 note et 0 clip audio) et il reste des propositions non fusionnées ; ce rendu est vide — fusionnez d'abord les propositions, puis relancez le rendu.",
                "La rama principal no tiene contenido audible arreglado (0 notas y 0 clips de audio) y aún hay propuestas sin fusionar; esta renderización está vacía: fusiona primero las propuestas y luego renderiza.",
                "A rama principal não tem conteúdo audível arranjado (0 notas e 0 clipes de áudio) e ainda há propostas não mescladas; esta renderização está vazia — mescle as propostas primeiro e depois renderize.",
                "メインブランチには可聴な配置内容（ノート 0、オーディオクリップ 0）がなく、未マージの提案が残っています。今回のレンダリングは空です。先に提案をマージしてからレンダリングしてください。",
                "메인 브랜치에 들을 수 있는 배치 콘텐츠(노트 0, 오디오 클립 0)가 없고 병합되지 않은 제안이 남아 있습니다. 이번 렌더링은 비어 있습니다. 먼저 제안을 병합한 뒤 렌더링하세요.",
                "В основной ветке нет слышимого аранжированного содержимого (0 нот и 0 аудиоклипов), но остались неслитые предложения; этот рендер пуст — сначала объедините предложения, затем выполните рендеринг.",
                "Der Hauptzweig enthält kein hörbares arrangiertes Material (0 Noten, 0 Audioclips) und es gibt noch nicht zusammengeführte Vorschläge; dieses Rendering ist leer – führen Sie zuerst die Vorschläge zusammen und rendern Sie dann.",
            ],
            Self::RenderPendingResolvedWarning => [
                "本次渲染启动时有未合并提案，未包含其内容；当前已无未合并提案，如需包含已处置提案的内容请重新渲染。",
                "This render started with unmerged proposals and excludes their content; no unmerged proposals remain now—render again to include the resolved proposals' content.",
                "Ce rendu a démarré avec des propositions non fusionnées et exclut leur contenu ; il ne reste aucune proposition non fusionnée — relancez le rendu pour inclure le contenu des propositions traitées.",
                "Esta renderización comenzó con propuestas sin fusionar y excluye su contenido; ya no quedan propuestas sin fusionar: vuelve a renderizar para incluir el contenido de las propuestas resueltas.",
                "Esta renderização começou com propostas não mescladas e exclui o conteúdo delas; não restam propostas não mescladas — renderize novamente para incluir o conteúdo das propostas resolvidas.",
                "このレンダリングは未マージの提案がある状態で開始され、その内容を含みません。現在未マージの提案はありません。処理済み提案の内容を含めるには再レンダリングしてください。",
                "이 렌더링은 병합되지 않은 제안이 있는 상태에서 시작되어 그 내용을 포함하지 않습니다. 현재 병합되지 않은 제안은 없습니다. 처리된 제안의 내용을 포함하려면 다시 렌더링하세요.",
                "Этот рендер начался при наличии неслитых предложений и не включает их содержимое; сейчас неслитых предложений не осталось — выполните рендеринг снова, чтобы включить содержимое обработанных предложений.",
                "Dieses Rendering begann mit nicht zusammengeführten Vorschlägen und schließt deren Inhalt aus; es sind keine nicht zusammengeführten Vorschläge mehr vorhanden – rendern Sie erneut, um den Inhalt der bearbeiteten Vorschläge einzuschließen.",
            ],
            Self::RenderStartNote => [
                "渲染在后台运行。请用本 renderId 调用 yeban_render_master_status 查询进度；切勿根据客户端超时推断渲染已完成。默认渲染并发为 1（FIFO）：单次渲染已使用全部可用核心，因此排队启动会立即返回，批量总耗时与串行同步渲染一致。仍处于 phase=queued 的任务可用 yeban_render_master_cancel 取消（不会写入任何文件）。",
                "The render runs in the background. Query yeban_render_master_status with this renderId; never infer completion from a client timeout. Default render concurrency is 1 (FIFO): one render already uses all available cores, so queued starts return immediately and batch wall time matches serial sync renders. A task still in phase=queued can be cancelled with yeban_render_master_cancel (no file is written).",
                "Le rendu s'exécute en arrière-plan. Interrogez yeban_render_master_status avec ce renderId ; ne déduisez jamais la fin d'un délai d'attente client. La concurrence de rendu par défaut est 1 (FIFO) : un rendu utilise déjà tous les cœurs disponibles, les démarrages en file reviennent donc immédiatement et le temps mural du lot correspond aux rendus synchrones séquentiels. Une tâche encore en phase=queued peut être annulée avec yeban_render_master_cancel (aucun fichier n'est écrit).",
                "La renderización se ejecuta en segundo plano. Consulta yeban_render_master_status con este renderId; nunca deduzcas que ha terminado por un tiempo de espera del cliente. La concurrencia de renderización predeterminada es 1 (FIFO): una renderización ya usa todos los núcleos disponibles, por lo que los inicios en cola vuelven de inmediato y el tiempo total del lote coincide con las renderizaciones síncronas en serie. Una tarea que siga en phase=queued puede cancelarse con yeban_render_master_cancel (no se escribe ningún archivo).",
                "A renderização é executada em segundo plano. Consulte yeban_render_master_status com este renderId; nunca deduza a conclusão a partir de um timeout do cliente. A concorrência de renderização padrão é 1 (FIFO): uma renderização já usa todos os núcleos disponíveis, então os inícios na fila retornam imediatamente e o tempo total do lote equivale às renderizações síncronas em série. Uma tarefa ainda em phase=queued pode ser cancelada com yeban_render_master_cancel (nenhum arquivo é escrito).",
                "レンダリングはバックグラウンドで実行されます。この renderId で yeban_render_master_status を呼び出して状態を確認してください。クライアントのタイムアウトから完了を推測しないでください。既定のレンダリング同時実行数は 1（FIFO）です。1 回のレンダリングですべての利用可能なコアを使用するため、キューに入った開始はすぐに戻り、バッチ全体の実時間は直列の同期レンダリングと同じになります。phase=queued のままのタスクは yeban_render_master_cancel でキャンセルできます（ファイルは書き込まれません）。",
                "렌더링은 백그라운드에서 실행됩니다. 이 renderId로 yeban_render_master_status를 호출해 확인하십시오. 클라이언트 타임아웃만으로 완료를 추정하지 마십시오. 기본 렌더링 동시성은 1(FIFO)입니다. 한 번의 렌더링이 이미 모든 사용 가능한 코어를 사용하므로 대기 중인 시작은 즉시 반환되고 일괄 처리의 전체 실제 시간은 순차 동기 렌더링과 같습니다. 아직 phase=queued인 작업은 yeban_render_master_cancel로 취소할 수 있습니다(파일이 기록되지 않음).",
                "Рендеринг выполняется в фоновом режиме. Запрашивайте состояние через yeban_render_master_status с этим renderId; никогда не заключайте о завершении по тайм-ауту клиента. По умолчанию параллелизм рендеринга равен 1 (FIFO): один рендер уже использует все доступные ядра, поэтому запуски в очереди возвращаются сразу, а общее время пакета совпадает с последовательными синхронными рендерами. Задачу в состоянии phase=queued можно отменить через yeban_render_master_cancel (файл не записывается).",
                "Das Rendern läuft im Hintergrund. Fragen Sie yeban_render_master_status mit dieser renderId ab; schließen Sie niemals aus einem Client-Timeout auf den Abschluss. Die standardmäßige Render-Parallelität ist 1 (FIFO): Ein Rendern nutzt bereits alle verfügbaren Kerne, daher kehren gestartete Warteschlangeneinträge sofort zurück und die Gesamtwandzeit des Stapels entspricht seriellen synchronen Renderings. Eine Aufgabe im Zustand phase=queued kann mit yeban_render_master_cancel abgebrochen werden (es wird keine Datei geschrieben).",
            ],
            Self::RenderStartDryRunNote => [
                "dryRun 只做校验与预览；不会启动后台渲染任务，也不会写入文件。",
                "dryRun validates and previews only; it does not start a background render task and does not write a file.",
                "dryRun se contente de valider et de prévisualiser ; il ne démarre aucune tâche de rendu en arrière-plan et n'écrit aucun fichier.",
                "dryRun solo valida y previsualiza; no inicia ninguna tarea de renderización en segundo plano ni escribe ningún archivo.",
                "dryRun apenas valida e visualiza; não inicia uma tarefa de renderização em segundo plano nem grava arquivo algum.",
                "dryRun は検証とプレビューのみを行います。バックグラウンドのレンダリング タスクを開始せず、ファイルも書き込みません。",
                "dryRun은 검증과 미리보기만 수행합니다. 백그라운드 렌더링 작업을 시작하지 않으며 파일도 쓰지 않습니다.",
                "dryRun только проверяет и показывает предпросмотр; он не запускает фоновую задачу рендеринга и не записывает файл.",
                "dryRun validiert und zeigt nur eine Vorschau; es startet keine Hintergrund-Renderaufgabe und schreibt keine Datei.",
            ],
            Self::RenderCancelDryRunNote => [
                "dryRun 只做校验；仅当任务仍处于 phase=queued 时才接受取消，随后 state/phase 变为 cancelled，且不会写入文件。",
                "dryRun validates only; cancellation is accepted only while the task is still phase=queued, then state/phase become cancelled and no file is written.",
                "dryRun valide uniquement ; l'annulation n'est acceptée que tant que la tâche est encore en phase=queued, puis state/phase passent à cancelled et aucun fichier n'est écrit.",
                "dryRun solo valida; la cancelación solo se acepta mientras la tarea siga en phase=queued; después state/phase pasan a cancelled y no se escribe ningún archivo.",
                "dryRun apenas valida; o cancelamento só é aceito enquanto a tarefa ainda está em phase=queued; depois state/phase passam a cancelled e nenhum arquivo é gravado.",
                "dryRun は検証のみを行います。キャンセルはタスクがまだ phase=queued の間だけ受け付けられ、その後 state/phase は cancelled になり、ファイルは書き込まれません。",
                "dryRun은 검증만 수행합니다. 취소는 작업이 아직 phase=queued일 때만 허용되며, 이후 state/phase가 cancelled가 되고 파일은 기록되지 않습니다.",
                "dryRun только проверяет параметры; отмена принимается только пока задача находится в phase=queued, после чего state/phase становятся cancelled и файл не записывается.",
                "dryRun validiert nur; die Stornierung wird nur akzeptiert, solange sich die Aufgabe noch in phase=queued befindet, danach werden state/phase cancelled und keine Datei geschrieben.",
            ],
            Self::RenderContributionsCostDisabled => [
                "contributions=false：仅主母带渲染一次，不进行逐轨贡献渲染。",
                "contributions=false: one master render; no per-track contribution renders.",
                "contributions=false : un seul rendu du master ; aucun rendu de contribution par piste.",
                "contributions=false: una solo renderización del máster; no se realizan renderizaciones de contribución por pista.",
                "contributions=false: apenas uma renderização do master; nenhuma renderização de contribuição por faixa.",
                "contributions=false: マスターのレンダリングを 1 回だけ行い、トラックごとのコントリビューション レンダリングは行いません。",
                "contributions=false: 마스터 렌더링 한 번만 수행하며 트랙별 기여 렌더링은 하지 않습니다.",
                "contributions=false: один рендер мастер-шины; рендеры вклада по дорожкам не выполняются.",
                "contributions=false: ein Master-Render; keine Beitrags-Renderings pro Spur.",
            ],
            Self::RenderContributionsCostEnabled => [
                "contributions=true 会增加一次基线渲染，并为每条未静音的非主总线轨各增加一次单轨静音渲染；主母带渲染本身不变。开销随轨道数增长，可能超过客户端的请求超时时间。",
                "contributions=true adds one baseline render plus one mute-one-track render per unmuted non-master track; the master render itself is unchanged. Cost grows with the track count and can exceed a client's request timeout.",
                "contributions=true ajoute un rendu de référence plus un rendu avec une seule piste étouffée par piste non maître non muette ; le rendu master lui-même est inchangé. Le coût augmente avec le nombre de pistes et peut dépasser le délai d'attente de la requête client.",
                "contributions=true añade una renderización de referencia más una renderización con una sola pista silenciada por cada pista no maestra no silenciada; la renderización del máster en sí no cambia. El costo crece con el número de pistas y puede superar el tiempo de espera de la solicitud del cliente.",
                "contributions=true adiciona uma renderização de referência mais uma renderização com uma única faixa silenciada para cada faixa não mestre não silenciada; a renderização do master em si não muda. O custo cresce com o número de faixas e pode exceder o timeout da solicitação do cliente.",
                "contributions=true は、ベースライン レンダリング 1 回に加えて、ミュートされていない非マスター トラックごとに 1 トラックだけミュートしたレンダリングを 1 回追加します。マスター レンダリング自体は変わりません。コストはトラック数に比例して増え、クライアントのリクエスト タイムアウトを超える可能性があります。",
                "contributions=true는 기준 렌더링 1회에 더해 음소거되지 않은 비마스터 트랙마다 한 트랙만 음소거한 렌더링을 1회 추가합니다. 마스터 렌더링 자체는 변하지 않습니다. 비용은 트랙 수에 따라 증가하며 클라이언트 요청 타임아웃을 초과할 수 있습니다.",
                "contributions=true добавляет один базовый рендер и по одному рендеру с приглушением одной дорожки для каждой не приглушённой не-мастер дорожки; сам мастер-рендер не меняется. Затраты растут с числом дорожек и могут превысить тайм-аут запроса клиента.",
                "contributions=true fügt zusätzlich einen Basis-Render sowie pro nicht stummgeschalteter Nicht-Master-Spur einen Render mit einer stummgeschalteten Spur hinzu; der Master-Render selbst bleibt unverändert. Der Aufwand wächst mit der Spurzahl und kann das Zeitlimit der Client-Anfrage überschreiten.",
            ],
            Self::RenderCancelQueuedNote => [
                "任务在排队阶段（尚未取得运行位）被取消：不会开始渲染、不会创建或覆盖输出路径；可用 yeban_render_master_status 查询 cancelled 终态。",
                "The task was cancelled while queued (it had not acquired a render slot): rendering will not start and the output path will not be created or overwritten; query the cancelled terminal state with yeban_render_master_status.",
                "La tâche a été annulée en file d'attente (elle n'avait pas obtenu de créneau de rendu) : le rendu ne démarrera pas et le chemin de sortie ne sera ni créé ni écrasé ; interrogez l'état terminal cancelled avec yeban_render_master_status.",
                "La tarea se canceló mientras estaba en cola (aún no había obtenido un turno de renderización): no se iniciará la renderización y no se creará ni sobrescribirá la ruta de salida; consulta el estado terminal cancelled con yeban_render_master_status.",
                "A tarefa foi cancelada enquanto estava na fila (ainda não havia obtido um slot de renderização): a renderização não começará e o caminho de saída não será criado nem sobrescrito; consulte o estado terminal cancelled com yeban_render_master_status.",
                "タスクはキュー待ちの段階（まだ実行枠を取得していない状態）でキャンセルされました。レンダリングは開始されず、出力パスも作成・上書きされません。cancelled の終了状態は yeban_render_master_status で確認できます。",
                "작업이 대기열 단계(아직 실행 슬롯을 얻지 못한 상태)에서 취소되었습니다. 렌더링이 시작되지 않고 출력 경로도 생성하거나 덮어쓰지 않습니다. cancelled 종료 상태는 yeban_render_master_status로 확인하세요.",
                "Задача отменена в очереди (она ещё не получила слот рендеринга): рендеринг не начнётся, а путь вывода не будет создан или перезаписан; проверьте конечное состояние cancelled через yeban_render_master_status.",
                "Die Aufgabe wurde in der Warteschlange abgebrochen (sie hatte noch keinen Renderplatz erhalten): Das Rendern beginnt nicht und der Ausgabepfad wird weder erstellt noch überschrieben; fragen Sie den Endzustand cancelled mit yeban_render_master_status ab.",
            ],
            Self::RenderCancelRunningNote => [
                "任务在运行中被取消：已停止后台渲染、未创建或覆盖输出路径（临时文件清理）；可用 yeban_render_master_status 查询 cancelled 终态。",
                "The task was cancelled while running: background rendering has stopped, and the output path was not created or overwritten (temporary files cleaned up); query the cancelled terminal state with yeban_render_master_status.",
                "La tâche a été annulée en cours d'exécution : le rendu en arrière-plan s'est arrêté et le chemin de sortie n'a été ni créé ni écrasé (fichiers temporaires nettoyés) ; interrogez l'état terminal cancelled avec yeban_render_master_status.",
                "La tarea se canceló mientras se ejecutaba: la renderización en segundo plano se detuvo y la ruta de salida no se creó ni se sobrescribió (archivos temporales limpiados); consulta el estado terminal cancelled con yeban_render_master_status.",
                "A tarefa foi cancelada durante a execução: a renderização em segundo plano foi interrompida e o caminho de saída não foi criado nem sobrescrito (arquivos temporários limpos); consulte o estado terminal cancelled com yeban_render_master_status.",
                "タスクは実行中にキャンセルされました。バックグラウンド レンダリングは停止し、出力パスは作成も上書きもされていません（一時ファイルは削除済み）。cancelled の終了状態は yeban_render_master_status で確認できます。",
                "작업이 실행 중에 취소되었습니다. 백그라운드 렌더링이 중지되었고 출력 경로는 생성되거나 덮어쓰이지 않았습니다(임시 파일 정리됨). cancelled 종료 상태는 yeban_render_master_status로 확인하세요.",
                "Задача отменена во время выполнения: фоновый рендеринг остановлен, путь вывода не создан и не перезаписан (временные файлы очищены); проверьте конечное состояние cancelled через yeban_render_master_status.",
                "Die Aufgabe wurde während der Ausführung abgebrochen: Das Hintergrund-Rendern wurde gestoppt und der Ausgabepfad weder erstellt noch überschrieben (temporäre Dateien bereinigt); fragen Sie den Endzustand cancelled mit yeban_render_master_status ab.",
            ],
            Self::RenderCancelQueuedReason => [
                "渲染任务在排队阶段被取消；未开始渲染、未创建或覆盖输出文件",
                "The render task was cancelled while queued; rendering did not start and no output file was created or overwritten",
                "La tâche de rendu a été annulée en file d'attente ; le rendu n'a pas commencé et aucun fichier de sortie n'a été créé ou écrasé",
                "La tarea de renderización se canceló en la cola; la renderización no comenzó y no se creó ni sobrescribió ningún archivo de salida",
                "A tarefa de renderização foi cancelada na fila; a renderização não começou e nenhum arquivo de saída foi criado ou sobrescrito",
                "レンダリング タスクはキュー待ちの段階でキャンセルされました。レンダリングは開始されず、出力ファイルも作成・上書きされていません",
                "렌더링 작업이 대기열 단계에서 취소되었습니다. 렌더링이 시작되지 않았고 출력 파일도 생성하거나 덮어쓰지 않았습니다",
                "Задача рендеринга отменена в очереди; рендеринг не начался, выходной файл не создан и не перезаписан",
                "Die Renderaufgabe wurde in der Warteschlange abgebrochen; das Rendern hat nicht begonnen und es wurde keine Ausgabedatei erstellt oder überschrieben",
            ],
            Self::RenderCancelRunningReason => [
                "渲染任务在运行中被取消；已停止渲染、未创建或覆盖输出文件",
                "The render task was cancelled while running; rendering stopped and no output file was created or overwritten",
                "La tâche de rendu a été annulée en cours d'exécution ; le rendu s'est arrêté et aucun fichier de sortie n'a été créé ou écrasé",
                "La tarea de renderización se canceló durante la ejecución; la renderización se detuvo y no se creó ni sobrescribió ningún archivo de salida",
                "A tarefa de renderização foi cancelada durante a execução; a renderização parou e nenhum arquivo de saída foi criado ou sobrescrito",
                "レンダリング タスクは実行中にキャンセルされました。レンダリングは停止し、出力ファイルも作成・上書きされていません",
                "렌더링 작업이 실행 중에 취소되었습니다. 렌더링이 중지되었고 출력 파일도 생성하거나 덮어쓰지 않았습니다",
                "Задача рендеринга отменена во время выполнения; рендеринг остановлен, выходной файл не создан и не перезаписан",
                "Die Renderaufgabe wurde während der Ausführung abgebrochen; das Rendern wurde gestoppt und es wurde keine Ausgabedatei erstellt oder überschrieben",
            ],
            Self::RenderCancelCorrectiveHint => [
                "已取消的 renderId 不会落盘；需要结果请重新调用 yeban_render_master_start。",
                "A cancelled renderId never writes a file; call yeban_render_master_start again if you need a result.",
                "Un renderId annulé n'écrit jamais de fichier ; rappelez yeban_render_master_start si vous avez besoin d'un résultat.",
                "Un renderId cancelado nunca escribe un archivo; vuelve a llamar a yeban_render_master_start si necesitas un resultado.",
                "Um renderId cancelado nunca grava um arquivo; chame yeban_render_master_start novamente se precisar de um resultado.",
                "キャンセルされた renderId はファイルを書き込みません。結果が必要な場合は yeban_render_master_start を再度呼び出してください。",
                "취소된 renderId는 파일을 쓰지 않습니다. 결과가 필요하면 yeban_render_master_start를 다시 호출하세요.",
                "Отменённый renderId никогда не записывает файл; если нужен результат, снова вызовите yeban_render_master_start.",
                "Eine abgebrochene renderId schreibt niemals eine Datei; rufen Sie yeban_render_master_start erneut auf, wenn Sie ein Ergebnis benötigen.",
            ],
            Self::RangeStartLessEnd => [
                "`startTick` = {} 必须小于 `endTick` = {}（区间是左闭右开的 [startTick, endTick)）",
                "`startTick` = {} must be less than `endTick` = {} (range is half-open [startTick, endTick))",
                "`startTick` = {} doit être inférieur à `endTick` = {} (la plage est semi-ouverte [startTick, endTick))",
                "`startTick` = {} debe ser menor que `endTick` = {} (el intervalo es semiabierto [startTick, endTick))",
                "`startTick` = {} deve ser menor que `endTick` = {} (o intervalo é semiaberto [startTick, endTick))",
                "`startTick` = {} は `endTick` = {} より小さくなければなりません（範囲は左閉右開 [startTick, endTick)）",
                "`startTick` = {}는 `endTick` = {}보다 작아야 합니다(범위는 왼쪽 닫힘·오른쪽 열림 [startTick, endTick))",
                "`startTick` = {} должен быть меньше `endTick` = {} (интервал полуоткрытый [startTick, endTick))",
                "`startTick` = {} muss kleiner als `endTick` = {} sein (Bereich ist halboffen [startTick, endTick))",
            ],
            Self::RangeOrderAction => [
                "区间为空或反转：模板保留原 `startTick`/`endTick`（或 section 选择器）并标 needsReplacement。把区间改成非空的 `startTick < endTick` 后重试；不要原样重放，也不要删掉 `startTick`——那会导出 `[0, endTick)` 另一段音频",
                "Empty or reversed range: the template preserves the original `startTick`/`endTick` (or section selector) and is marked needsReplacement. Set a non-empty `startTick < endTick` range and retry; do not replay unchanged and do not remove `startTick`—that would export a different `[0, endTick)` range",
                "Plage vide ou inversée : le modèle conserve les `startTick`/`endTick` d'origine (ou le sélecteur de section) et porte needsReplacement. Choisissez une plage non vide `startTick < endTick` puis réessayez ; ne rejouez pas tel quel et ne supprimez pas `startTick`, cela exporterait une autre plage `[0, endTick)`",
                "Intervalo vacío o invertido: la plantilla conserva los `startTick`/`endTick` originales (o el selector de sección) y se marca needsReplacement. Cambia a un intervalo no vacío `startTick < endTick` y vuelve a intentarlo; no lo repitas tal cual ni elimines `startTick`, eso exportaría otro intervalo `[0, endTick)`",
                "Intervalo vazio ou invertido: o modelo preserva os `startTick`/`endTick` originais (ou o seletor de seção) e é marcado needsReplacement. Defina um intervalo não vazio `startTick < endTick` e tente novamente; não repita como está nem remova `startTick` — isso exportaria outro intervalo `[0, endTick)`",
                "範囲が空または逆転しています。テンプレートは元の `startTick`/`endTick`（または section セレクター）を保持し needsReplacement を付けています。`startTick < endTick` の非空範囲に直して再試行してください。そのまま再実行したり `startTick` を削除したりしないでください（別の `[0, endTick)` 範囲をエクスポートしてしまいます）",
                "범위가 비어 있거나 반전되었습니다. 템플릿은 원래 `startTick`/`endTick`(또는 section 선택자)을 유지하고 needsReplacement로 표시합니다. 비어 있지 않은 `startTick < endTick` 범위로 바꾼 뒤 다시 시도하세요. 그대로 다시 실행하거나 `startTick`을 지우지 마세요. 다른 `[0, endTick)` 범위를 내보내게 됩니다",
                "Диапазон пуст или перевёрнут: шаблон сохраняет исходные `startTick`/`endTick` (или селектор section) и помечен needsReplacement. Укажите непустой диапазон `startTick < endTick` и повторите; не отправляйте запрос как есть и не удаляйте `startTick` — это экспортирует другой диапазон `[0, endTick)`",
                "Bereich ist leer oder umgekehrt: Die Vorlage behält die ursprünglichen `startTick`/`endTick` (oder den section-Selektor) und ist mit needsReplacement markiert. Setzen Sie einen nicht leeren Bereich `startTick < endTick` und versuchen Sie es erneut; nicht unverändert erneut senden und `startTick` nicht entfernen – das würde einen anderen Bereich `[0, endTick)` exportieren",
            ],
            Self::RangeTickAction => [
                "区间 tick 不合法：模板保留原值并标 needsReplacement。把该字段改成 ≥ 0 的整数 tick 且保证 `startTick < endTick` 后重试；不要原样重放，模板不会替你把 `endTick` 填成 0 或删掉该字段",
                "Invalid range tick: the template preserves the original value and is marked needsReplacement. Change the field to an integer tick >= 0 with `startTick < endTick` and retry; do not replay unchanged—the template will not fill `endTick` with 0 or drop the field for you",
                "Tick de plage invalide : le modèle conserve la valeur d'origine et porte needsReplacement. Remplacez ce champ par un tick entier >= 0 avec `startTick < endTick` puis réessayez ; ne rejouez pas tel quel — le modèle ne remplacera pas `endTick` par 0 ni ne supprimera le champ",
                "Tick de intervalo no válido: la plantilla conserva el valor original y se marca needsReplacement. Cambia el campo a un tick entero >= 0 con `startTick < endTick` y vuelve a intentarlo; no lo repitas tal cual: la plantilla no rellenará `endTick` con 0 ni eliminará el campo",
                "Tick de intervalo inválido: o modelo preserva o valor original e é marcado needsReplacement. Altere o campo para um tick inteiro >= 0 com `startTick < endTick` e tente novamente; não repita como está — o modelo não preencherá `endTick` com 0 nem removerá o campo",
                "範囲 tick が不正です。テンプレートは元の値を保持し needsReplacement を付けています。該当フィールドを 0 以上の整数 tick に直し `startTick < endTick` を満たしてから再試行してください。そのまま再実行しないでください。テンプレートが `endTick` を 0 にしたりフィールドを削除したりすることはありません",
                "범위 tick이 잘못되었습니다. 템플릿은 원래 값을 유지하고 needsReplacement로 표시합니다. 해당 필드를 0 이상의 정수 tick으로 바꾸고 `startTick < endTick`을 보장한 뒤 다시 시도하세요. 그대로 다시 실행하지 마세요. 템플릿이 `endTick`을 0으로 채우거나 필드를 삭제하지 않습니다",
                "Недопустимый tick диапазона: шаблон сохраняет исходное значение и помечен needsReplacement. Замените поле на целый tick >= 0 с условием `startTick < endTick` и повторите; не отправляйте как есть — шаблон не подставит `endTick` = 0 и не удалит поле",
                "Ungültiger Bereichs-Tick: Die Vorlage behält den ursprünglichen Wert und ist mit needsReplacement markiert. Ändern Sie das Feld in einen ganzzahligen Tick >= 0 mit `startTick < endTick` und versuchen Sie es erneut; nicht unverändert erneut senden – die Vorlage setzt `endTick` nicht auf 0 und entfernt das Feld nicht",
            ],
            Self::SectionNameInvalid => [
                "`sectionName` 必须是非空字符串（空串、纯空白、纯组合标记等无可见基字文本或含控制/零宽字符都不允许）",
                "`sectionName` must be a non-empty string (no empty string, whitespace-only or combining-mark-only text without a visible base character, and no control or zero-width characters)",
                "`sectionName` doit être une chaîne non vide (ni chaîne vide, ni espaces, ni marques combinantes sans caractère de base visible, ni caractères de contrôle ou de largeur nulle)",
                "`sectionName` debe ser una cadena no vacía (no se permiten cadenas vacías, solo espacios, marcas combinadas sin carácter base visible ni caracteres de control o de ancho cero)",
                "`sectionName` deve ser uma string não vazia (não são permitidos string vazia, apenas espaços, marcas combinatórias sem caractere base visível nem caracteres de controle ou de largura zero)",
                "`sectionName` は空でない文字列でなければなりません（空文字列、空白のみ、可視の基本文字を持たない結合文字のみ、制御文字やゼロ幅文字は許可されません）",
                "`sectionName`은 비어 있지 않은 문자열이어야 합니다(빈 문자열, 공백만, 보이는 기본 문자가 없는 결합 문자만, 제어 문자나 너비 0 문자는 허용되지 않음)",
                "`sectionName` должен быть непустой строкой (не допускаются пустая строка, только пробелы, только комбинируемые символы без видимой базовой буквы, управляющие символы и символы нулевой ширины)",
                "`sectionName` muss eine nicht leere Zeichenkette sein (leere Zeichenketten, nur Leerzeichen, nur kombinierende Zeichen ohne sichtbares Basiszeichen sowie Steuer- oder Nullbreitenzeichen sind unzulässig)",
            ],
            Self::NoOpAllSkipped => [
                "{} 条操作与当前工程状态相同，已全部跳过（no-op）；未创建历史提交",
                "{} operation(s) already match the current project state and were all skipped (no-op); no history commit was created",
                "{} opération(s) correspondent déjà à l'état actuel du projet et ont toutes été ignorées (no-op) ; aucun commit d'historique n'a été créé",
                "{} operación(es) ya coinciden con el estado actual del proyecto y se omitieron todas (no-op); no se creó ningún commit de historial",
                "{} operação(ões) já correspondem ao estado atual do projeto e foram todas ignoradas (no-op); nenhum commit de histórico foi criado",
                "{} 件の操作は現在のプロジェクト状態と同じのため、すべてスキップされました（no-op）。履歴コミットは作成されていません",
                "{}개 작업이 현재 프로젝트 상태와 동일하여 모두 건너뛰었습니다(no-op). 기록 커밋이 생성되지 않았습니다",
                "{} операций уже совпадают с текущим состоянием проекта и все пропущены (no-op); запись в историю не создана",
                "{} Vorgänge entsprechen bereits dem aktuellen Projektzustand und wurden alle übersprungen (no-op); es wurde kein Verlaufseintrag erstellt",
            ],
            Self::NoOpAllSame => [
                "所有操作都与当前工程状态相同，未创建历史提交",
                "All operations already match the current project state; no history commit was created",
                "Toutes les opérations correspondent déjà à l'état actuel du projet ; aucun commit d'historique n'a été créé",
                "Todas las operaciones ya coinciden con el estado actual del proyecto; no se creó ningún commit de historial",
                "Todas as operações já correspondem ao estado atual do projeto; nenhum commit de histórico foi criado",
                "すべての操作は現在のプロジェクト状態と同じです。履歴コミットは作成されていません",
                "모든 작업이 현재 프로젝트 상태와 동일합니다. 기록 커밋이 생성되지 않았습니다",
                "Все операции уже совпадают с текущим состоянием проекта; запись в историю не создана",
                "Alle Vorgänge entsprechen bereits dem aktuellen Projektzustand; es wurde kein Verlaufseintrag erstellt",
            ],
            Self::NoOpPartiallySkipped => [
                "{} 条操作与当前工程状态相同，已跳过（no-op）",
                "{} operation(s) already match the current project state and were skipped (no-op)",
                "{} opération(s) correspondent déjà à l'état actuel du projet et ont été ignorées (no-op)",
                "{} operación(es) ya coinciden con el estado actual del proyecto y se omitieron (no-op)",
                "{} operação(ões) já correspondem ao estado atual do projeto e foram ignoradas (no-op)",
                "{} 件の操作は現在のプロジェクト状態と同じのため、スキップされました（no-op）",
                "{}개 작업이 현재 프로젝트 상태와 동일하여 건너뛰었습니다(no-op)",
                "{} операций уже совпадают с текущим состоянием проекта и пропущены (no-op)",
                "{} Vorgänge entsprechen bereits dem aktuellen Projektzustand und wurden übersprungen (no-op)",
            ],
            Self::ProposalNotFoundDetail => [
                "提案不存在: {}（当前有 {} 个未合并的提案，见 knownProposals / yeban_list_proposals）",
                "Proposal not found: {} ({} unmerged proposal(s) currently exist; see knownProposals / yeban_list_proposals)",
                "Proposition introuvable : {} ({} proposition(s) non fusionnée(s) existent actuellement ; voir knownProposals / yeban_list_proposals)",
                "Propuesta no encontrada: {} (actualmente hay {} propuesta(s) sin fusionar; consulta knownProposals / yeban_list_proposals)",
                "Proposta não encontrada: {} (há {} proposta(s) não mesclada(s) atualmente; veja knownProposals / yeban_list_proposals)",
                "提案が見つかりません: {}（現在、未マージの提案が {} 件あります。knownProposals / yeban_list_proposals を参照してください）",
                "제안을 찾을 수 없습니다: {} (현재 병합되지 않은 제안이 {}개 있습니다. knownProposals / yeban_list_proposals 참고)",
                "Предложение не найдено: {} (сейчас есть {} неслитых предложений; см. knownProposals / yeban_list_proposals)",
                "Vorschlag nicht gefunden: {} (derzeit gibt es {} nicht zusammengeführte Vorschläge; siehe knownProposals / yeban_list_proposals)",
            ],
            Self::ProposalNotFoundAction => [
                "先列未合并提案，确认 proposalId 后重试",
                "List unmerged proposals first, confirm proposalId, then retry",
                "Listez d'abord les propositions non fusionnées, confirmez proposalId, puis réessayez",
                "Primero lista las propuestas sin fusionar, confirma proposalId y vuelve a intentarlo",
                "Liste primeiro as propostas não mescladas, confirme proposalId e tente novamente",
                "先に未マージの提案を一覧し、proposalId を確認してから再試行してください",
                "먼저 병합되지 않은 제안을 나열하고 proposalId를 확인한 뒤 다시 시도하세요",
                "Сначала перечислите неслитые предложения, подтвердите proposalId и повторите попытку",
                "Listen Sie zuerst die nicht zusammengeführten Vorschläge auf, bestätigen Sie proposalId und versuchen Sie es erneut",
            ],
            Self::SaveSkippedReason => [
                "内存状态与磁盘一致; 传 force: true 可强制落盘",
                "In-memory state matches disk; pass force: true to force saving",
                "L'état en mémoire correspond au disque ; passez force: true pour forcer l'enregistrement",
                "El estado en memoria coincide con el disco; pasa force: true para forzar el guardado",
                "O estado em memória corresponde ao disco; passe force: true para forçar a gravação",
                "メモリ上の状態はディスクと一致しています。force: true を渡すと強制的に保存できます",
                "메모리 상태가 디스크와 일치합니다. force: true를 전달하면 강제로 저장할 수 있습니다",
                "Состояние в памяти совпадает с диском; передайте force: true, чтобы принудительно сохранить",
                "Der Zustand im Speicher entspricht dem Datenträger; übergeben Sie force: true, um das Speichern zu erzwingen",
            ],
            Self::PlaceholderSuffix => [
                "⛔ arguments 里的占位符（{}）必须替换成真实值后才能调用；不要原样重放，执行面会拒绝",
                "⛔ placeholders in arguments ({}) must be replaced with real values before calling; do not replay unchanged, execution will reject it",
                "⛔ les espaces réservés dans arguments ({}) doivent être remplacés par de vraies valeurs avant l'appel ; ne rejouez pas tel quel, l'exécution le refusera",
                "⛔ los marcadores en arguments ({}) deben sustituirse por valores reales antes de llamar; no lo repitas tal cual, la ejecución lo rechazará",
                "⛔ os marcadores em arguments ({}) devem ser substituídos por valores reais antes de chamar; não repita como está, a execução recusará",
                "⛔ arguments 内のプレースホルダー（{}）を実際の値に置き換えてから呼び出してください。そのまま再実行すると実行側で拒否されます",
                "⛔ arguments의 자리표시자({})를 실제 값으로 바꾼 뒤 호출해야 합니다. 그대로 다시 실행하면 실행 측에서 거부합니다",
                "⛔ заполнители в arguments ({}) необходимо заменить реальными значениями перед вызовом; не повторяйте запрос как есть — исполнение его отклонит",
                "⛔ Platzhalter in arguments ({}) müssen vor dem Aufruf durch echte Werte ersetzt werden; nicht unverändert erneut senden, die Ausführung wird dies ablehnen",
            ],
            Self::HighGainCumulative => [
                "可听轨道 `{}` 的累计正增益提升为 +{} dB（推子 {} dB、autoMax {} dB、片段 +{} dB、设备 +{} dB）；设备内部上限可能硬削波，或主输出可能削波",
                "audible track `{}` has +{} dB cumulative positive gain boost (fader {} dB, autoMax {} dB, clip +{} dB, devices +{} dB); internal device ceilings may hard-clip or the master may clip",
                "la piste audible `{}` a un gain positif cumulé de +{} dB (fader {} dB, autoMax {} dB, clip +{} dB, appareils +{} dB) ; les plafonds internes des appareils peuvent écrêter durement ou le master peut écrêter",
                "la pista audible `{}` tiene un aumento de ganancia positiva acumulada de +{} dB (fader {} dB, autoMax {} dB, clip +{} dB, dispositivos +{} dB); los techos internos de los dispositivos pueden recortar bruscamente o el master puede recortar",
                "a faixa audível `{}` tem aumento de ganho positivo acumulado de +{} dB (fader {} dB, autoMax {} dB, clipe +{} dB, dispositivos +{} dB); os tetos internos dos dispositivos podem clipar com dureza ou o master pode clipar",
                "可聴トラック `{}` の累積正ゲインブーストは +{} dB です（フェーダー {} dB、autoMax {} dB、クリップ +{} dB、デバイス +{} dB）。デバイス内部の上限でハードクリップするか、マスターがクリップする可能性があります",
                "들리는 트랙 `{}`의 누적 양의 게인 부스트는 +{} dB입니다(페이더 {} dB, autoMax {} dB, 클립 +{} dB, 장치 +{} dB). 장치 내부 상한에서 하드 클리핑되거나 마스터가 클리핑될 수 있습니다",
                "слышимая дорожка `{}` имеет суммарное положительное усиление +{} дБ (фейдер {} дБ, autoMax {} дБ, клип +{} дБ, устройства +{} дБ); внутренние потолки устройств могут жёстко клиппировать, или мастер может клиппировать",
                "die hörbare Spur `{}` hat eine kumulative positive Verstärkung von +{} dB (Fader {} dB, autoMax {} dB, Clip +{} dB, Geräte +{} dB); interne Gerätegrenzen können hart clippen oder der Master kann clippen",
            ],
            Self::HighGainCumulativeNoAuto => [
                "可听轨道 `{}` 的累计正增益提升为 +{} dB（推子 {} dB、片段 +{} dB、设备 +{} dB；无自动化音量最大值）；设备内部上限可能硬削波，或主输出可能削波",
                "audible track `{}` has +{} dB cumulative positive gain boost (fader {} dB, clip +{} dB, devices +{} dB; no automation volume maximum); internal device ceilings may hard-clip or the master may clip",
                "la piste audible `{}` a un gain positif cumulé de +{} dB (fader {} dB, clip +{} dB, appareils +{} dB ; aucun maximum de volume d'automation) ; les plafonds internes des appareils peuvent écrêter durement ou le master peut écrêter",
                "la pista audible `{}` tiene un aumento de ganancia positiva acumulada de +{} dB (fader {} dB, clip +{} dB, dispositivos +{} dB; sin máximo de volumen de automatización); los techos internos de los dispositivos pueden recortar bruscamente o el master puede recortar",
                "a faixa audível `{}` tem aumento de ganho positivo acumulado de +{} dB (fader {} dB, clipe +{} dB, dispositivos +{} dB; sem máximo de volume de automação); os tetos internos dos dispositivos podem clipar com dureza ou o master pode clipar",
                "可聴トラック `{}` の累積正ゲインブーストは +{} dB です（フェーダー {} dB、クリップ +{} dB、デバイス +{} dB。自動化ボリュームの最大値なし）。デバイス内部の上限でハードクリップするか、マスターがクリップする可能性があります",
                "들리는 트랙 `{}`의 누적 양의 게인 부스트는 +{} dB입니다(페이더 {} dB, 클립 +{} dB, 장치 +{} dB. 자동화 볼륨 최대값 없음). 장치 내부 상한에서 하드 클리핑되거나 마스터가 클리핑될 수 있습니다",
                "слышимая дорожка `{}` имеет суммарное положительное усиление +{} дБ (фейдер {} дБ, клип +{} дБ, устройства +{} дБ; максимума громкости автоматизации нет); внутренние потолки устройств могут жёстко клиппировать, или мастер может клиппировать",
                "die hörbare Spur `{}` hat eine kumulative positive Verstärkung von +{} dB (Fader {} dB, Clip +{} dB, Geräte +{} dB; kein Automations-Lautstärkemaximum); interne Gerätegrenzen können hart clippen oder der Master kann clippen",
            ],
            Self::HighGainAutomation => [
                "TrackVolume 自动化写入 +{} dB（超过 +{} dB 余量风险阈值）；导出前请确认主输出峰值",
                "TrackVolume automation writes +{} dB (above the +{} dB headroom-risk threshold); verify the master peak before export",
                "l'automation TrackVolume écrit +{} dB (au-dessus du seuil de risque de marge de +{} dB) ; vérifiez le pic du master avant l'export",
                "la automatización TrackVolume escribe +{} dB (por encima del umbral de riesgo de margen de +{} dB); verifica el pico del master antes de exportar",
                "a automação TrackVolume grava +{} dB (acima do limiar de risco de margem de +{} dB); verifique o pico do master antes de exportar",
                "TrackVolume オートメーションの書き込みは +{} dB です（+{} dB のヘッドルームリスク閾値を超過）。エクスポート前にマスターピークを確認してください",
                "TrackVolume 자동화가 +{} dB를 기록합니다(+{} dB 헤드룸 위험 임계값 초과). 내보내기 전에 마스터 피크를 확인하세요",
                "автоматизация TrackVolume записывает +{} дБ (выше порога риска запаса +{} дБ); проверьте пик мастера перед экспортом",
                "die TrackVolume-Automation schreibt +{} dB (über der Headroom-Risikoschwelle von +{} dB); prüfen Sie vor dem Export den Master-Pegel",
            ],
            Self::HighGainImportClip => [
                "导入的音频片段 gainDb 为 +{} dB（超过 +{} dB 余量风险阈值）；导出前请确认主输出峰值",
                "imported audio clip has gainDb +{} dB (above the +{} dB headroom-risk threshold); verify the master peak before export",
                "le clip audio importé a un gainDb de +{} dB (au-dessus du seuil de risque de marge de +{} dB) ; vérifiez le pic du master avant l'export",
                "el clip de audio importado tiene gainDb +{} dB (por encima del umbral de riesgo de margen de +{} dB); verifica el pico del master antes de exportar",
                "o clipe de áudio importado tem gainDb +{} dB (acima do limiar de risco de margem de +{} dB); verifique o pico do master antes de exportar",
                "インポートしたオーディオクリップの gainDb は +{} dB です（+{} dB のヘッドルームリスク閾値を超過）。エクスポート前にマスターピークを確認してください",
                "가져온 오디오 클립의 gainDb는 +{} dB입니다(+{} dB 헤드룸 위험 임계값 초과). 내보내기 전에 마스터 피크를 확인하세요",
                "импортированный аудиоклип имеет gainDb +{} дБ (выше порога риска запаса +{} дБ); проверьте пик мастера перед экспортом",
                "der importierte Audioclip hat gainDb +{} dB (über der Headroom-Risikoschwelle von +{} dB); prüfen Sie vor dem Export den Master-Pegel",
            ],
        }
    }

    fn text(self, locale: Locale) -> &'static str {
        let index = Locale::ALL
            .iter()
            .position(|candidate| *candidate == locale)
            .expect("locale in ALL");
        self.table()[index]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_nine_codes_and_aliases() {
        for locale in Locale::ALL {
            assert_eq!(Locale::parse(locale.code()), Some(locale));
            assert_eq!(Locale::parse(locale.alias()), Some(locale));
        }
        assert_eq!(Locale::parse("EN_us"), Some(Locale::EnUs));
        assert_eq!(Locale::parse(" zh "), Some(Locale::ZhCn));
        assert_eq!(Locale::parse("xx-YY"), None);
        assert_eq!(Locale::parse(""), None);
    }

    #[test]
    fn unset_is_default_and_invalid_is_loud() {
        assert_eq!(Locale::from_env_value(None), Ok(Locale::ZhCn));
        let err = Locale::from_env_value(Some("xx")).expect_err("invalid rejected");
        for code in Locale::supported_codes() {
            assert!(err.contains(code), "rejection lists {code}: {err}");
        }
        assert!(Locale::from_env_value(Some("")).is_err());
    }

    #[test]
    fn invalid_echo_is_truncated_and_escaped_in_both_languages() {
        // 超长：5000 个 x 只回显前 64 字符 + 省略标记，双语两处一致，
        // 整条信息有界且支持集合仍完整列出。
        let long = "x".repeat(5000);
        let err = Locale::from_env_value(Some(&long)).expect_err("overlong rejected");
        assert!(
            !err.contains(&"x".repeat(ECHO_MAX_CHARS + 1)),
            "echo must be truncated: {} bytes",
            err.len()
        );
        assert_eq!(
            err.matches(&format!("`{}…`", "x".repeat(ECHO_MAX_CHARS)))
                .count(),
            2,
            "both language sites echo the same truncated value: {err}"
        );
        assert!(
            err.len() < 1024,
            "message stays bounded: {} bytes",
            err.len()
        );
        for code in Locale::supported_codes() {
            assert!(err.contains(code), "rejection lists {code}: {err}");
        }

        // ANSI/控制字符：ESC 不得原样进信息，转义为可见字面形式。
        let ansi = "\u{1b}[31mred\u{1b}[0m";
        let err = Locale::from_env_value(Some(ansi)).expect_err("ansi rejected");
        assert!(
            !err.contains('\u{1b}'),
            "raw ESC must not pass through: {err:?}"
        );
        assert_eq!(err.matches("\\u{1b}[31mred\\u{1b}[0m").count(), 2, "{err}");

        // 换行/回车：不得伪造日志行，转义为 \n / \r 字面形式，
        // 整条信息保持单行。
        let err = Locale::from_env_value(Some("a\nb\r\nc")).expect_err("newline rejected");
        assert!(
            !err.contains('\n') && !err.contains('\r'),
            "single line: {err:?}"
        );
        assert_eq!(err.matches("`a\\nb\\r\\nc`").count(), 2, "{err}");

        // 正常无效值：原样回显两次（不截断、不转义），仍列支持集合。
        let err = Locale::from_env_value(Some("xx")).expect_err("invalid rejected");
        assert_eq!(err.matches("`xx`").count(), 2, "{err}");
    }

    #[test]
    fn catalog_complete_in_all_nine() {
        for msg in Msg::ALL {
            for locale in Locale::ALL {
                assert!(
                    !msg.text(locale).trim().is_empty(),
                    "{msg:?} missing {locale:?}"
                );
            }
        }
    }

    #[test]
    fn render_replaces_placeholders_in_order() {
        assert_eq!(
            Locale::EnUs.render(Msg::MovesEmpty, &[]),
            "`moves` must not be an empty array"
        );
        assert_eq!(
            Locale::ZhCn.render(Msg::MovesTrackIndexOutOfBounds, &["0", "9", "3"]),
            "moves[0].trackIndex 9 越界：显示顺序只有 3 条轨"
        );
    }

    #[test]
    fn high_gain_messages_localized_and_no_none_db() {
        // zh-CN 累计形态（autoMax 缺失）：中文、无 None、点小数。
        let zh = Locale::ZhCn.render(
            Msg::HighGainCumulativeNoAuto,
            &[
                "Lead",
                &Locale::ZhCn.format_db(12.0, false),
                &Locale::ZhCn.format_db(12.0, true),
                &Locale::ZhCn.format_db(0.0, false),
                &Locale::ZhCn.format_db(0.0, false),
            ],
        );
        assert!(zh.contains("累计正增益") && zh.contains("+12.0 dB"), "{zh}");
        assert!(zh.contains("无自动化音量最大值"), "{zh}");
        assert!(!zh.contains("None"), "{zh}");
        // de-DE 同形态：德文、逗号小数、无 None，且与 zh/en 逐字不同。
        let de = Locale::DeDe.render(
            Msg::HighGainCumulativeNoAuto,
            &[
                "Lead",
                &Locale::DeDe.format_db(12.0, false),
                &Locale::DeDe.format_db(12.0, true),
                &Locale::DeDe.format_db(0.0, false),
                &Locale::DeDe.format_db(0.0, false),
            ],
        );
        assert!(de.contains("kumulative positive Verstärkung"), "{de}");
        assert!(
            de.contains("+12,0 dB") && de.contains("kein Automations"),
            "{de}"
        );
        assert!(!de.contains("None") && de != zh, "{de}");
        // 九语两形态均非英文固定串（en 除外）且不含 None/Some。
        for locale in Locale::ALL {
            for msg in [
                Msg::HighGainCumulative,
                Msg::HighGainCumulativeNoAuto,
                Msg::HighGainAutomation,
                Msg::HighGainImportClip,
            ] {
                let text = msg.text(locale);
                assert!(!text.contains("None") && !text.contains("Some("), "{text}");
                if locale != Locale::EnUs {
                    assert_ne!(text, msg.text(Locale::EnUs), "{msg:?} {locale:?}");
                }
            }
        }
        assert_eq!(Locale::RuRu.format_db(-1.5, true), "-1,5");
        assert_eq!(Locale::JaJp.format_db(6.0, false), "6.0");
    }
}
