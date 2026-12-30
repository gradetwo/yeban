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
}

/// 无效 locale 的拒绝信息（语言未知，故中英双语；列全部支持集合）。
#[must_use]
pub fn invalid_locale_message(raw: &str) -> String {
    format!(
        "invalid {LOCALE_ENV} `{raw}`: supported locales are {} (aliases {}); \
         unset {LOCALE_ENV} for the default zh-CN. \
         无效的 {LOCALE_ENV} `{raw}`：支持的语言为 {}（别名 {}）；不设 {LOCALE_ENV} 时默认 zh-CN。",
        Locale::supported_codes().join(", "),
        Locale::ALL
            .iter()
            .map(|locale| locale.alias())
            .collect::<Vec<_>>()
            .join(", "),
        Locale::supported_codes().join(", "),
        Locale::ALL
            .iter()
            .map(|locale| locale.alias())
            .collect::<Vec<_>>()
            .join(", "),
    )
}

/// 本单覆盖的 MCP 文案目录键。覆盖面：`yeban_move_track` 三形
/// （单轨 / `moves` 批量 / `trackOrder`）的错误消息与提示、空数组类
/// （`moves` 空、`yeban_export_stems` 的 `trackIds` 空及其同参类型
/// 错误）、`initialize` instructions。其余工具文案与 tools/list
/// 描述未覆盖，见跟踪 issue。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Msg {
    /// initialize instructions 全文。
    InitializeInstructions,
    /// 三形互斥。
    MoveFormsExclusive,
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
}

impl Msg {
    /// 全部目录键（完整性判据用）。
    pub const ALL: [Self; 44] = [
        Self::InitializeInstructions,
        Self::MoveFormsExclusive,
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
}
