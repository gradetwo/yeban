//! 插件与 ARA 面板的**纯 Rust 侧**（GUI 补齐批 2，T-FIX-83）。
//!
//! 本模块只做三件事：
//!
//! 1. 把 `yeban_plugin_host` 的扫描 / 验证加载 / ARA 会话包成 GUI 可消费的
//!    结果行 —— 扫描失败是**行上的数据**，不是把整个面板打断；
//! 2. 把 MCP 工具现有的**校验口径与错误原文**原样接过来（路径准入门、
//!    `kind` 词表、`tempoBpm` / `loopIterations` / `blockFrames` 值域），
//!    ⛔ 不另造第二套规则；
//! 3. 保存 ARA 会话 registry（最多 64 条，与 MCP 同一个上限）。
//!
//! 界面侧只读本模块产出的行文本；Slint 写属性全在 [`crate::host::wire_plugin_panel`]。
//! 本模块不碰 Slint、不碰工程文件；插件装载的 `Op::InsertDevice` 由宿主提交。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use yeban_decode::limits::{ara_decode_budget, ara_preflight};
use yeban_decode::{DecodeOptions, decode_path};
use yeban_model::{AssetHash, DeviceDefinition, DeviceKind, EntityId, PluginBinding};
use yeban_plugin_host::ara::{AraClip, AraClipKind, AraPlacement, AraSession};
use yeban_plugin_host::{Host, PluginInstance, PluginKind, PluginState, ScanScope};

use crate::cli::Language;
use crate::save::write_file_atomically;
use crate::settings::{self, PluginStatusEntry};

/// ARA 会话同时存活的上限；与 MCP `MAX_ARA_SESSIONS` 同一个数。
pub const MAX_ARA_SESSIONS: usize = 64;

/// 小于这个长度的 wav 在 UI 线程绑定（测试夹具与短素材，毫秒级）；
/// 超过则走后台线程，⛔ 不让长音频冻结窗口。
pub const ARA_ASYNC_MIN_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// UI 线程侧的预算先行检查（与工作线程内 `decode_wav_to_pcm` 同一函数）。
///
/// # Errors
///
/// 文件读不了或超 ARA 专属预算时返回给用户的完整原因。
pub fn ara_bind_preflight(path: &Path, active_bytes: u64) -> Result<u64, String> {
    let len = std::fs::metadata(path)
        .map_err(|error| format!("音频文件 `{}` 读不了: {error}", path.display()))?
        .len();
    ara_preflight(len, active_bytes).map_err(|error| format!("{error}: {}", path.display()))
}

/// 插件装载的执行口径（T-FIX-338，T-FIX-2005304 修订）。
///
/// CLAP 效果器每轨首台由 GUI 在控制线程装载/激活，经引擎的
/// [`yeban_engine::external::ExternalEffect`] 在实时播放里按块执行；
/// VST3 仍是“仅登记”，实时播放不执行。离线导出与整曲预览执行已装载的插件链
/// （每轨一台乐器 + 全部效果器）。本常量是面板提示的**唯一**来源：
/// 打开面板时与装载成功后都显示它，⛔ 不在 Slint 里另写一份（两份迟早漂移）。
pub const PLUGIN_REGISTRATION_NOTE: &str = "CLAP 效果器在实时播放中执行（每轨首台）；VST3 仅登记，实时播放不执行，离线导出与整曲预览执行已装载的插件链（每轨一台乐器 + 全部效果器）。";

/// 在 `lang` 下的插件登记说明。中文态直接返回常量；其余八语不得残留中文。
#[must_use]
pub fn plugin_registration_note_in(lang: Language) -> &'static str {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => PLUGIN_REGISTRATION_NOTE,
        EnUs => {
            "CLAP effects execute during live playback (first per track); VST3 is registration only and is not executed live; offline export and full-song preview run the loaded plugin chain (one instrument + all effects per track)."
        }
        FrFr => {
            "Les effets CLAP s'exécutent pendant la lecture en direct (le premier par piste) ; VST3 est seulement enregistré et ne s'exécute pas en direct ; l'export hors ligne et la prévisualisation exécutent la chaîne de plugins chargés (un instrument + tous les effets par piste)."
        }
        EsEs => {
            "Los efectos CLAP se ejecutan durante la reproducción en directo (el primero por pista); VST3 solo se registra y no se ejecuta en directo; la exportación sin conexión y la vista previa ejecutan la cadena de plugins cargados (un instrumento + todos los efectos por pista)."
        }
        PtBr => {
            "Efeitos CLAP são executados durante a reprodução ao vivo (o primeiro por faixa); VST3 é apenas registrado e não é executado ao vivo; a exportação offline e a prévia executam a cadeia de plugins carregados (um instrumento + todos os efeitos por faixa)."
        }
        JaJp => {
            "CLAP エフェクトはリアルタイム再生中に実行されます（各トラックの先頭のみ）。VST3 は登録のみでリアルタイム実行されません。オフライン書き出しと曲全体のプレビューでは、読み込まれたプラグインチェーン（トラックごとに1つの楽器＋すべてのエフェクト）を実行します。"
        }
        KoKr => {
            "CLAP 효과는 실시간 재생 중에 실행됩니다(트랙당 첫 번째만). VST3는 등록만 되며 실시간으로 실행되지 않습니다. 오프라인 내보내기와 곡 전체 미리보기에서는 로드된 플러그인 체인(트랙당 악기 1개 + 모든 이펙트)을 실행합니다."
        }
        RuRu => {
            "Эффекты CLAP выполняются при воспроизведении в реальном времени (первый на дорожку); VST3 только регистрируется и не выполняется в реальном времени; при офлайн-экспорте и предпросмотре выполняется цепочка загруженных плагинов (один инструмент + все эффекты на дорожку)."
        }
        DeDe => {
            "CLAP-Effekte werden während der Live-Wiedergabe ausgeführt (der erste pro Spur); VST3 wird nur registriert und nicht live ausgeführt; Offline-Export und Vorschau führen die geladene Plug-in-Kette aus (ein Instrument + alle Effekte pro Spur)."
        }
    }
}

/// 插件崩溃隔离风险声明（T-FIX-339）：用户可见提示的**唯一**文本来源。
///
/// 扫描 / 验证已放进子进程（探针），坏插件在此时崩溃不带走应用；但渲染期
/// `process` / `process_audio` 仍在调用线程直接调插件虚表，未验证的第三方插件
/// 仍可能卡死音频线程或使应用崩溃（phase 2 进程外实例 + watchdog 未落地）。
/// ⛔ 不在 Slint 里另写一份（两份迟早漂移）。
pub const PLUGIN_CRASH_RISK_NOTE: &str =
    "扫描/验证已在独立进程隔离；渲染期插件仍进程内执行，未验证的第三方插件可能导致应用崩溃。";

/// 在 `lang` 下的插件崩溃风险说明。中文态与旧常量逐字相同；其余八语不得残留中文。
#[must_use]
pub fn plugin_crash_risk_note_in(lang: Language) -> &'static str {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => PLUGIN_CRASH_RISK_NOTE,
        EnUs => {
            "Scanning/validation is isolated in a separate process; during rendering the plugin still runs in-process, so an unverified third-party plugin may crash the application."
        }
        FrFr => {
            "L'analyse et la validation sont isolées dans un processus séparé ; pendant le rendu, le plugin s'exécute toujours dans le processus de l'application, donc un plugin tiers non vérifié peut faire planter l'application."
        }
        EsEs => {
            "El escaneo y la validación están aislados en un proceso aparte; durante la renderización el plugin sigue ejecutándose dentro del proceso, por lo que un plugin de terceros no verificado puede bloquear o cerrar la aplicación."
        }
        PtBr => {
            "A verificação e a validação são isoladas em um processo separado; durante a renderização o plugin ainda é executado no processo, então um plugin de terceiros não verificado pode travar ou fechar o aplicativo."
        }
        JaJp => {
            "スキャンと検証は別プロセスで隔離されていますが、レンダリング時はプラグインがプロセス内で実行されるため、未検証のサードパーティ製プラグインがアプリをクラッシュさせる可能性があります。"
        }
        KoKr => {
            "스캔과 검증은 별도 프로세스에서 격리되지만, 렌더링 중에는 플러그인이 프로세스 내에서 실행되므로 검증되지 않은 타사 플러그인이 앱을 충돌시킬 수 있습니다."
        }
        RuRu => {
            "Сканирование и проверка изолированы в отдельном процессе; во время рендеринга плагин всё ещё выполняется внутри процесса, поэтому непроверенный сторонний плагин может привести к сбою приложения."
        }
        DeDe => {
            "Scannen und Prüfen sind in einem separaten Prozess isoliert; beim Rendern läuft das Plugin jedoch weiterhin im Prozess, daher kann ein nicht geprüftes Drittanbieter-Plugin die Anwendung zum Absturz bringen."
        }
    }
}

/// 扫描结果的一行：一个类一行；模块级失败时类名为空单独一行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginRow {
    /// 模块路径。
    pub path: String,
    /// 厂商名（读不到为空串）。
    pub vendor: String,
    /// 类名；模块级失败时为空串。
    pub class_name: String,
    /// 类标识（十六进制；模块级失败时为空串）。
    pub class_id: String,
    /// `instrument` / `effect` / `unknown`。
    pub kind: String,
    /// 该类探针是否可用。
    pub usable: bool,
    /// 控制器／兼容类（T-FIX-819）：不是失败，统计单列“跳过”。
    pub skipped: bool,
    /// 失败原因原文；可用时为 `None`。
    pub error: Option<String>,
    /// 模块是否带 ARA factory。
    pub ara: bool,
    /// T-FIX-2002209：用户在设置里禁用/忽略本插件（模块级或类级）。
    /// 禁用行是合成的保留行，可重新启用；不计入可用或失败。
    pub disabled: bool,
}

impl PluginRow {
    /// 行标题：类名优先，模块级失败时退到文件名。
    #[must_use]
    pub fn title(&self) -> String {
        if self.class_name.is_empty() {
            Path::new(&self.path).file_name().map_or_else(
                || self.path.clone(),
                |name| name.to_string_lossy().into_owned(),
            )
        } else {
            self.class_name.clone()
        }
    }

    /// 行副标题：厂商 / 类别 / ARA 能力。
    #[must_use]
    pub fn meta(&self) -> String {
        self.meta_in(crate::host::current_language())
    }

    /// 在 `lang` 下的行副标题。厂商名与 ARA 不译；类别词按九语映射。
    #[allow(clippy::match_same_arms)]
    #[must_use]
    pub fn meta_in(&self, lang: Language) -> String {
        use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        let mut parts = Vec::new();
        if !self.vendor.is_empty() {
            parts.push(self.vendor.clone());
        }
        // T-FIX-819：控制器／兼容类单列一类（九语闭表，与 instrument/effect 同制式）。
        let kind_key = if self.skipped {
            "skipped"
        } else {
            self.kind.as_str()
        };
        parts.push(
            match (kind_key, lang) {
                ("skipped", ZhCn) => "控制器／兼容类",
                ("skipped", EnUs) => "Controller/Compat class",
                ("skipped", FrFr) => "Classe contrôleur/compatibilité",
                ("skipped", EsEs) => "Clase controlador/compatibilidad",
                ("skipped", PtBr) => "Classe controlador/compatibilidade",
                ("skipped", JaJp) => "コントローラー／互換クラス",
                ("skipped", KoKr) => "컨트롤러／호환 클래스",
                ("skipped", RuRu) => "Класс контроллера/совместимости",
                ("skipped", DeDe) => "Controller-/Kompatibilitätsklasse",
                ("instrument", ZhCn) => "乐器",
                ("instrument", EnUs) => "Instrument",
                ("instrument", FrFr) => "Instrument",
                ("instrument", EsEs) => "Instrumento",
                ("instrument", PtBr) => "Instrumento",
                ("instrument", JaJp) => "楽器",
                ("instrument", KoKr) => "악기",
                ("instrument", RuRu) => "Инструмент",
                ("instrument", DeDe) => "Instrument",
                ("effect", ZhCn) => "效果器",
                ("effect", EnUs) => "Effect",
                ("effect", FrFr) => "Effet",
                ("effect", EsEs) => "Efecto",
                ("effect", PtBr) => "Efeito",
                ("effect", JaJp) => "エフェクト",
                ("effect", KoKr) => "효과",
                ("effect", RuRu) => "Эффект",
                ("effect", DeDe) => "Effekt",
                (_, ZhCn) => "类型未知",
                (_, EnUs) => "Unknown type",
                (_, FrFr) => "Type inconnu",
                (_, EsEs) => "Tipo desconocido",
                (_, PtBr) => "Tipo desconhecido",
                (_, JaJp) => "種類不明",
                (_, KoKr) => "유형 미상",
                (_, RuRu) => "Неизвестный тип",
                (_, DeDe) => "Unbekannter Typ",
            }
            .to_owned(),
        );
        if self.ara {
            parts.push("ARA".to_owned());
        }
        parts.join(" · ")
    }

    /// 行状态：可用 / 失败原文。
    #[must_use]
    pub fn state(&self) -> String {
        self.state_in(crate::host::current_language())
    }

    /// 在 `lang` 下的行状态。错误原文保留，失败前缀本地化。
    #[allow(clippy::match_same_arms)]
    #[must_use]
    pub fn state_in(&self, lang: Language) -> String {
        use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        if self.disabled {
            return match lang {
                ZhCn => "已禁用",
                EnUs => "Disabled",
                FrFr => "Désactivé",
                EsEs => "Desactivado",
                PtBr => "Desativado",
                JaJp => "無効",
                KoKr => "비활성화됨",
                RuRu => "Отключено",
                DeDe => "Deaktiviert",
            }
            .to_owned();
        }
        if self.usable {
            return match lang {
                ZhCn => "可用",
                EnUs => "Available",
                FrFr => "Disponible",
                EsEs => "Disponible",
                PtBr => "Disponível",
                JaJp => "利用可能",
                KoKr => "사용 가능",
                RuRu => "Доступно",
                DeDe => "Verfügbar",
            }
            .to_owned();
        }
        // T-FIX-819：控制器／兼容类不是失败，状态前缀本地化为“跳过”。
        if self.skipped {
            let reason = self.error.as_deref().unwrap_or(match lang {
                ZhCn => "控制器／兼容类（VST3 正常现象）",
                EnUs => "Controller/compat class (normal for VST3)",
                FrFr => "Classe contrôleur/compatibilité (cas normal pour VST3)",
                EsEs => "Clase controlador/compatibilidad (normal en VST3)",
                PtBr => "Classe controlador/compatibilidade (normal no VST3)",
                JaJp => "コントローラー／互換クラス（VST3 では正常）",
                KoKr => "컨트롤러／호환 클래스(VST3에서는 정상)",
                RuRu => "Класс контроллера/совместимости (норма для VST3)",
                DeDe => "Controller-/Kompatibilitätsklasse (bei VST3 normal)",
            });
            let prefix = match lang {
                ZhCn => "跳过",
                EnUs => "Skipped",
                FrFr => "Ignoré",
                EsEs => "Omitido",
                PtBr => "Ignorado",
                JaJp => "スキップ",
                KoKr => "건너뜀",
                RuRu => "Пропущено",
                DeDe => "Übersprungen",
            };
            return format!("{prefix}: {reason}");
        }
        let reason = self.error.as_deref().unwrap_or(match lang {
            ZhCn => "没有失败原因（探针未给出）",
            EnUs => "No failure reason (probe did not provide one)",
            FrFr => "Aucune raison d'échec (le sondeur n'en a pas fourni)",
            EsEs => "Sin motivo de fallo (la sonda no lo proporcionó)",
            PtBr => "Sem motivo de falha (a sonda não forneceu)",
            JaJp => "失敗理由なし（プローブが提供しませんでした）",
            KoKr => "실패 이유 없음(프로브가 제공하지 않음)",
            RuRu => "Причина сбоя не указана (зонд не предоставил)",
            DeDe => "Kein Fehlergrund (Probe hat keinen geliefert)",
        });
        let prefix = match lang {
            ZhCn => "失败",
            EnUs => "Failed",
            FrFr => "Échec",
            EsEs => "Error",
            PtBr => "Falha",
            JaJp => "失敗",
            KoKr => "실패",
            RuRu => "Ошибка",
            DeDe => "Fehler",
        };
        format!("{prefix}: {reason}")
    }
}

/// 一次扫描的汇总。
#[derive(Clone, Debug, Default)]
pub struct ScanReport {
    /// 逐类行。
    pub rows: Vec<PluginRow>,
    /// 可用行数。
    pub usable: usize,
    /// 失败行数（不含控制器／兼容类跳过）。
    pub failed: usize,
    /// 控制器／兼容类跳过行数（T-FIX-819）。
    pub skipped: usize,
    /// 用户禁用/忽略的插件行数（T-FIX-2002209）；不计入失败。
    pub disabled: usize,
    /// 扫描覆盖范围（T-FIX-817）：0 行时用它给出“扫了哪里”的响亮提示。
    pub scope: ScanScope,
    /// GUI 额外目录里**不存在**的路径（T-FIX-2003169）：即使默认路径解析出插件，
    /// 也必须在状态行里逐条点名，不能让拼错的目录被静默吞掉。
    pub missing_roots: Vec<std::path::PathBuf>,
}

impl ScanReport {
    /// 从逐类行生成汇总；`failed` 只算真正不能实例化的处理器，
    /// 控制器／兼容类单列 [`Self::skipped`]（T-FIX-819）。
    #[must_use]
    pub fn from_rows(rows: Vec<PluginRow>, scope: ScanScope) -> Self {
        let usable = rows
            .iter()
            .filter(|row| row.usable && !row.disabled)
            .count();
        let skipped = rows
            .iter()
            .filter(|row| row.skipped && !row.disabled)
            .count();
        let disabled = rows.iter().filter(|row| row.disabled).count();
        let failed = rows.len().saturating_sub(usable + skipped + disabled);
        Self {
            rows,
            usable,
            failed,
            skipped,
            disabled,
            scope,
            missing_roots: Vec::new(),
        }
    }

    /// 面板扫描状态行：总数、可用、失败与跳过口径一句话说清；
    /// 任何不存在的额外扫描路径都逐条点名（默认不能静默）。
    #[must_use]
    pub fn status_text(&self) -> String {
        let base = if self.disabled > 0 {
            format!(
                "扫描 {} 个类：{} 可用，{} 失败，{} 跳过（控制器／兼容类），{} 已禁用",
                self.rows.len(),
                self.usable,
                self.failed,
                self.skipped,
                self.disabled
            )
        } else if self.skipped == 0 {
            format!(
                "扫描 {} 个类：{} 可用，{} 失败",
                self.rows.len(),
                self.usable,
                self.failed
            )
        } else {
            format!(
                "扫描 {} 个类：{} 可用，{} 失败，{} 跳过（控制器／兼容类）",
                self.rows.len(),
                self.usable,
                self.failed,
                self.skipped
            )
        };
        if self.missing_roots.is_empty() {
            base
        } else {
            let paths = self
                .missing_roots
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join("、");
            format!(
                "{base}。{} 个额外扫描目录不存在，已跳过：{paths}",
                self.missing_roots.len()
            )
        }
    }
}

// ── T-FIX-2002208：classId 去重 + 失败台账持久化 ──────────────────────────

/// T-FIX-2004126：把失败行稳定置顶，保证损坏插件的失败行在扫描结束后第一屏可见。
///
/// 失败口径与 [`ScanReport::from_rows`] 一致：`!usable && !skipped`。只调整顺序，
/// 不改行内容与计数；`sort_by_key` 是稳定排序，失败行之间、非失败行之间都保持
/// 扫描原顺序（界面不跳位）。
///
/// T-FIX-2002209：已禁用行不参与失败置顶 —— 它们是用户状态行，留在最后
/// （原补丁的“禁用行放在最后”）；否则每次扫描都会把禁用行顶到第一屏。
pub fn prioritize_failed_rows(rows: &mut [PluginRow]) {
    rows.sort_by_key(|row| row.usable || row.skipped || row.disabled);
}

/// 同一 `class_id` 的多行按此规则塌成一行（纯函数，红对照可先红）。
///
/// 背景（T-FIX-2002141 审计）：同一个 classId 常因**多路径 / 符号链接**在扫描里
/// 出现多行 ⇒ 面板重复、且坏插件的一行被好插件的同 id 行掩盖。规则：
/// * `class_id` 为空（模块级失败，没有身份）⇒ 先按 VST3 bundle 收敛：同一个
///   `Xxx.vst3` 的内外层条目塌成一行（外层的 `Unknown type` 失败行只是目录级
///   幽灵，见 [`vst3_bundle_key`]）；同一 bundle 里另有可用 class 时，外层失败行
///   直接丢掉 —— 失败行只留给真正装不上的插件（T-FIX-2005546）；
/// * 不认识的路径（取不出 `.vst3` 分量）⇒ 每行按 `path` 各自保留，⛔ 不去重
///   （不同坏文件不能互相吞掉）；
/// * 同 id 且**有可用行** ⇒ 只留第一条可用行（可用的那个才是真相；其余路径是同一类）；
/// * 同 id 全失败 ⇒ 只留第一条，但把 `crash_count`（同类失败出现次数）累加进
///   `error` 文本（⛔ 不静默丢"坏了几次"这个读数）；
/// * 保留首次出现的顺序（稳定去重，界面行不跳位）。
#[must_use]
pub fn dedup_rows_by_class_id(rows: Vec<PluginRow>) -> Vec<PluginRow> {
    use std::collections::{HashMap, HashSet};
    let mut out: Vec<PluginRow> = Vec::new();
    // class_id → (out 下标, 该类累计失败行数)
    let mut seen: HashMap<String, (usize, usize)> = HashMap::new();
    // VST3 bundle → (out 下标, 该 bundle 空 classId 失败行累计数)
    let mut bundle_failures: HashMap<String, (usize, usize)> = HashMap::new();
    // 出现过可用行的 bundle ⇒ 外层的「Unknown type」失败行是幽灵行
    let mut usable_bundles: HashSet<String> = HashSet::new();
    for row in rows {
        if row.usable {
            usable_bundles.extend(vst3_bundle_key(&row.path));
        }
        if row.class_id.is_empty() {
            if row.disabled {
                out.push(row);
                continue;
            }
            // 模块级失败没有 classId；但同一 bundle 的内外层条目先按 bundle 收敛。
            let Some(key) = vst3_bundle_key(&row.path) else {
                // 不是 VST3 bundle 路径 ⇒ 各自保留（按 path 区分）。
                out.push(row);
                continue;
            };
            if let Some(&(index, count)) = bundle_failures.get(&key) {
                let next = count.saturating_add(1);
                bundle_failures.insert(key, (index, next));
                let base = out[index]
                    .error
                    .clone()
                    .unwrap_or_else(|| "未知失败".to_owned());
                out[index].error = Some(format!("{base}（同一 bundle 外层条目累计 {next} 条）"));
            } else {
                bundle_failures.insert(key, (out.len(), 1));
                out.push(row);
            }
            continue;
        }
        if row.disabled {
            // T-FIX-2002209：合成的“已禁用”行不是扫描产物，不能塌进失败行
            // （否则同 classId 的失败行会把它吞掉、重新启用入口就没了）。
            out.push(row);
            continue;
        }
        if let Some(&(index, failures)) = seen.get(&row.class_id) {
            if row.usable && !out[index].usable {
                // 后来出现了可用副本 ⇒ 用可用的替换原失败行（可用是真相）。
                // class_id 先取出来（row 随后被 move），failures 不重置：曾经失败过几次是事实。
                let id = row.class_id.clone();
                out[index] = row;
                seen.insert(id, (index, failures));
            } else if !row.usable {
                // 同 id 又失败一次 ⇒ 累加计数，并写进行状态（⛔ 不静默）。
                let next = failures.saturating_add(1);
                seen.insert(row.class_id.clone(), (index, next));
                let base = out[index]
                    .error
                    .clone()
                    .unwrap_or_else(|| "未知失败".to_owned());
                out[index].error = Some(format!("{base}（同类失败累计 {next} 次）"));
            }
            // 后来是可用行、当前也已可用 ⇒ 完全重复，丢弃。
            continue;
        }
        let failures = usize::from(!row.usable);
        seen.insert(row.class_id.clone(), (out.len(), failures));
        out.push(row);
    }
    // 同一 bundle 已有可用 class ⇒ 外层失败行只是目录级幽灵，丢掉。
    let mut drop: HashSet<usize> = HashSet::new();
    for (key, (index, _)) in &bundle_failures {
        if usable_bundles.contains(key) {
            drop.insert(*index);
        }
    }
    if !drop.is_empty() {
        out = out
            .into_iter()
            .enumerate()
            .filter(|(index, _)| !drop.contains(index))
            .map(|(_, row)| row)
            .collect();
    }
    out
}

/// 从插件路径取 **VST3 bundle 根**，用于识别「同一 bundle 的内外层条目」。
///
/// Windows 的 VST3 扫描会同时枚举 `<Name>.vst3` 目录与
/// `<Name>.vst3/Contents/<arch>/<Name>.vst3` 二进制：外层目录拿不到 classId
/// （面板显示 `Unknown type` 的失败行），内层二进制才有可实例化的 class。
/// 判 bundle 只看路径里**第一个**以 `.vst3` 结尾的分量（大小写与 `\`/`/`
/// 分隔符都不敏感），这样内外层落到同一个键。
///
/// 取不出 `.vst3` 分量（例如 `.dll` 或普通路径）⇒ `None`：不认识就不猜。
#[must_use]
fn vst3_bundle_key(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/").to_ascii_lowercase();
    let mut parts = normalized.split('/');
    let mut prefix: Vec<&str> = Vec::new();
    for part in &mut parts {
        prefix.push(part);
        if part.ends_with(".vst3") {
            return Some(prefix.join("/"));
        }
    }
    None
}

/// 一个 classId 的持久化失败记录（T-FIX-2002208）。
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PluginFailureRecord {
    /// 最近一次扫描的结果文本（`"usable"` / 失败原文 / `"skipped"`）。
    pub last_result: String,
    /// 连续失败次数（成功一次归零）。
    pub crash_count: u32,
}

/// 插件失败台账：按 classId 记 `last_result` / `crash_count`，落盘 JSON。
///
/// 面板关闭后不再丢失败记录：下一次扫描仍是全量 dlopen（崩溃隔离的子进程里，
/// ⛔ 不在本单改扫描策略），但**结果**进台账并可查，重复 classId 由
/// [`dedup_rows_by_class_id`] 收敛成一行。
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PluginFailureLedger {
    /// classId（十六进制）→ 失败记录。
    #[serde(default)]
    pub records: std::collections::BTreeMap<String, PluginFailureRecord>,
}

impl PluginFailureLedger {
    /// 从 JSON 文件读台账；文件不存在 / 损坏 ⇒ 空台账（⛔ 不崩溃、不静默丢别的字段）。
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// 把台账原子写回 JSON 文件（复用唯一落盘实现）。
    ///
    /// # Errors
    /// 序列化 / 落盘失败原样返回。
    pub fn save(&self, path: &Path) -> Result<(), crate::save::SaveError> {
        let text =
            serde_json::to_string_pretty(self).map_err(|error| crate::save::SaveError::Io {
                path: path.to_path_buf(),
                action: "序列化插件失败台账",
                source: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
            })?;
        write_file_atomically(text.as_bytes(), path).map(|_| ())
    }

    /// 用一次扫描结果更新台账：失败 `crash_count+1`，成功归零。
    /// 返回更新后的台账（不可变风格，便于判据直接比对）。
    ///
    /// T-FIX-2002209：合成的“已禁用”行不是扫描结果 —— 它没有被探针过，
    /// 不能记成失败（否则用户一禁用，台账里该类的 crash_count 就每扫一次
    /// 涨一次）。禁用行跳过，台账只记真实探针结果。
    #[must_use]
    pub fn updated_from(mut self, rows: &[PluginRow]) -> Self {
        for row in rows {
            if row.disabled {
                continue;
            }
            if row.class_id.is_empty() {
                continue;
            }
            let entry = self.records.entry(row.class_id.clone()).or_default();
            let result = if row.usable {
                "usable".to_owned()
            } else if row.skipped {
                "skipped".to_owned()
            } else {
                row.error.clone().unwrap_or_else(|| "失败".to_owned())
            };
            entry.crash_count = if row.usable || row.skipped {
                0
            } else {
                entry.crash_count.saturating_add(1)
            };
            entry.last_result = result;
        }
        self
    }
}

/// 插件失败台账路径：`settings.json` 同目录的 `plugin-failures.json`。
/// 独立于设置文件本身 ⇒ 台账读写失败不污染语言 / 设备等设置。
#[must_use]
pub fn failure_ledger_path() -> PathBuf {
    crate::settings::settings_path().with_file_name("plugin-failures.json")
}

/// 扫描本机插件；`extra_paths` 是 GUI 的“额外目录”文本，多个用 `;` 分隔。
///
/// 不存在的目录被底层扫描器跳过，但**不再静默**：额外目录里的缺失路径进
/// [`ScanReport::missing_roots`]，并在状态行逐条点名（T-FIX-2003169）。
///
/// T-FIX-2002208：产出先按 classId 去重，再把失败结果写入台账（best-effort：
/// 台账落盘失败只写控制面日志，⛔ 不影响扫描结果本身）。
#[must_use]
pub fn scan(extra_paths: &str) -> ScanReport {
    let mut paths = Host::default_search_paths();
    // T-FIX-2005304：CLAP 是 GUI 第二格式；标准 CLAP 根与额外目录一视同仁。
    paths.extend(Host::default_clap_search_paths());
    let mut extra_roots: Vec<PathBuf> = Vec::new();
    for piece in extra_paths.split(';') {
        let trimmed = piece.trim();
        if !trimmed.is_empty() {
            let root = PathBuf::from(trimmed);
            extra_roots.push(root.clone());
            paths.push(root);
        }
    }
    let blacklist = settings::plugin_status();
    let report = scan_paths_with_blacklist(&paths, &blacklist);
    // T-FIX-2003169：只点名 GUI 额外目录里不存在的路径（默认路径中的空目录
    // 是平台常态，不为它们刷屏）；即使默认路径已解析出插件也要报。
    let missing_roots: Vec<PathBuf> = extra_roots
        .into_iter()
        .filter(|root| !root.is_dir())
        .collect();
    // T-FIX-2002208：先按 classId 去重（重复路径/符号链接塌成一行），
    // 再把失败结果写进台账（best-effort：落盘失败只记日志，不影响扫描结果）。
    let deduped_rows = dedup_rows_by_class_id(report.rows.clone());
    let ledger_path = failure_ledger_path();
    let updated = PluginFailureLedger::load(&ledger_path).updated_from(&deduped_rows);
    if let Err(error) = updated.save(&ledger_path) {
        eprintln!("PLUGIN-FAILURE-LEDGER state=save-failed error={error}");
    }
    // 计数必须从去重后的行重算（⛔ 不沿用 scan_paths 的旧计数，否则重复项
    // 塌掉后 status_text 仍报旧总数 —— 那是"报告与界面不一致"的假绿）。
    let mut result = ScanReport::from_rows(deduped_rows, report.scope);
    // 必须在 from_rows **之后**写：它会新建 ScanReport（missing_roots 默认空）。
    result.missing_roots = missing_roots;
    result
}

/// 扫描**给定路径集合**，不叠加 [`Host::default_search_paths`]。
///
/// 生产入口 [`scan`] 负责合并默认搜索路径与 GUI 的额外目录；单元测试用本函数
/// 只扫临时目录，避免开发机默认路径下的真插件把行数断言污染成偶发失败。
#[cfg(test)]
fn scan_paths(paths: &[PathBuf]) -> ScanReport {
    scan_paths_with_blacklist(paths, &[])
}

/// 某条类级记录是否命中一个具体类（T-FIX-2002209；纯函数）。
///
/// 模块级记录（`class_id` 为空）不在这里匹配：它走 Host 的路径跳过。
fn class_is_disabled(blacklist: &[PluginStatusEntry], path: &str, class_id: &str) -> bool {
    blacklist.iter().any(|entry| {
        entry.disabled
            && entry.path == path
            && !entry.class_id.is_empty()
            && entry.class_id.eq_ignore_ascii_case(class_id)
    })
}

/// 同路径是否有类级禁用（模块级失败行要让位给合成禁用行）。
fn any_class_disabled_on_path(blacklist: &[PluginStatusEntry], path: &str) -> bool {
    blacklist
        .iter()
        .any(|entry| entry.disabled && !entry.class_id.is_empty() && entry.path == path)
}

/// 扫描给定路径并应用插件禁用表（T-FIX-2002209）。
///
/// 规则：
/// - `class_id` 为空的条目是**模块级禁用**：把路径交给
///   [`Host::scan_with_scope_skipping`]，在候选 dlopen/探针前剔除；
/// - `class_id` 非空的条目是**类级禁用**：模块仍要加载才能知道类，但该类
///   行从结果中过滤，最后补一条合成“已禁用”行供重新启用。
///
/// 合成的禁用行不依赖本次扫描成功：即使插件包已删除/路径已失效，用户仍能看到
/// 自己禁用过什么并取消禁用。
fn scan_paths_with_blacklist(paths: &[PathBuf], blacklist: &[PluginStatusEntry]) -> ScanReport {
    let skip_paths: Vec<String> = blacklist
        .iter()
        .filter(|entry| entry.disabled && entry.class_id.is_empty())
        .map(|entry| entry.path.clone())
        .collect();
    let (mut descriptors, scope) = Host::scan_with_scope_skipping(paths, &skip_paths);
    // T-FIX-2005304：CLAP 扫描与 VST3 结果并表；失败行同样进面板（可见错误）。
    descriptors.extend(Host::scan_clap_skipping(paths, &skip_paths));
    let mut rows = Vec::new();
    for descriptor in descriptors {
        if descriptor.classes.is_empty() {
            // 模块级失败行也不能绕过类级过滤：同路径只要有一条类级禁用，
            // 保留模块失败行反而会让用户以为仍会重扫失败。
            let class_level_disabled = any_class_disabled_on_path(blacklist, &descriptor.path);
            if class_level_disabled {
                continue;
            }
            rows.push(PluginRow {
                path: descriptor.path,
                vendor: descriptor.vendor,
                class_name: String::new(),
                class_id: String::new(),
                kind: "unknown".to_owned(),
                usable: false,
                skipped: false,
                error: descriptor.error,
                ara: descriptor.ara.is_some(),
                disabled: false,
            });
            continue;
        }
        for class in descriptor.classes {
            let class_id = tuid_hex(&class.id);
            let class_disabled = class_is_disabled(blacklist, &descriptor.path, &class_id);
            if class_disabled {
                continue;
            }
            rows.push(PluginRow {
                path: descriptor.path.clone(),
                vendor: descriptor.vendor.clone(),
                class_name: class.name,
                class_id,
                kind: match class.kind {
                    PluginKind::Instrument => "instrument",
                    PluginKind::Effect => "effect",
                    PluginKind::Unknown => "unknown",
                }
                .to_owned(),
                usable: class.error.is_none(),
                skipped: class.non_component,
                error: class.error,
                ara: descriptor.ara.is_some(),
                disabled: false,
            });
        }
    }
    // 禁用行放在最后：它们不是本次扫描产物，但必须是可操作、可恢复的。
    for entry in blacklist.iter().filter(|entry| entry.disabled) {
        rows.push(PluginRow {
            path: entry.path.clone(),
            vendor: entry.vendor.clone(),
            class_name: entry.class_name.clone(),
            class_id: entry.class_id.clone(),
            kind: entry.kind.clone(),
            usable: false,
            skipped: false,
            error: None,
            ara: false,
            disabled: true,
        });
    }
    ScanReport::from_rows(rows, scope)
}

/// 插件路径准入门：与 MCP `guard_plugin_path` 同一条 [`Host::validate_plugin_path`]。
///
/// # Errors
///
/// 形态不对、路径不存在或不在任何插件根内；返回的字符串以
/// `插件路径校验失败，拒绝加载:` 开头（与 MCP 原文一致）。
pub fn guard_plugin_path(path: &str) -> Result<(), String> {
    Host::validate_plugin_path(path)
        .map(|_| ())
        .map_err(|error| format!("插件路径校验失败，拒绝加载: {error}"))
}

/// CLAP 选择入口的路径门：保留扩展名、存在性、文件类型与规范化检查，
/// 但**不**要求落在 VST3 插件根内。
///
/// CLAP 走 GUI 进程内实例，扫描入口本来就接受用户显式给出的目录
/// （见 [`scan_paths`]）；装载必须与扫描同一口径，否则扫描能列出、装载却被
/// VST3 的根 containment 挡回。⛔ 不把这个放宽用于 `.vst3`／平台动态库。
///
/// # Errors
///
/// 为空、后缀不是 `.clap`、不存在、不是文件或规范化失败时返回可读错误。
fn guard_clap_path(path: &str) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("CLAP 插件路径为空：请选择一个 .clap 文件".to_owned());
    }
    let candidate = Path::new(path);
    let is_clap = candidate
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("clap"));
    if !is_clap {
        return Err(format!("不是 .clap 文件: {path}"));
    }
    if !candidate.is_file() {
        return Err(format!("CLAP 插件路径不存在或不是文件: {path}"));
    }
    candidate
        .canonicalize()
        .map(|_| ())
        .map_err(|error| format!("CLAP 插件路径规范化失败（{path}）: {error}"))
}

/// JSFX 选择入口的路径门（GUI 专用；MCP 不接 VST3，见 T-FIX-362 的关单裁决）。
///
/// 规则：必须存在、必须是文件、后缀必须是 `.jsfx`（大小写不敏感）；通过后返回
/// **规范化绝对路径**（ysfx 的 `path` 属性要求完整路径）。
///
/// # Errors
///
/// 不存在 / 不是文件 / 后缀不对 / 规范化失败 ⇒ 带原文的响亮错误。
pub fn guard_jsfx_path(path: &str) -> Result<String, String> {
    if path.trim().is_empty() {
        return Err("JSFX 路径为空：请选择一个 .jsfx 文件".to_owned());
    }
    let candidate = Path::new(path);
    if !candidate.exists() {
        return Err(format!("JSFX 文件不存在: {path}"));
    }
    if !candidate.is_file() {
        return Err(format!("JSFX 路径不是文件: {path}"));
    }
    let is_jsfx = candidate
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("jsfx"));
    if !is_jsfx {
        return Err(format!("不是 .jsfx 文件: {path}"));
    }
    std::fs::canonicalize(candidate)
        .map(|absolute| absolute.to_string_lossy().into_owned())
        .map_err(|error| format!("JSFX 路径规范化失败: {error}"))
}

/// 写一个 JUCE `ValueTree` 字符串：UTF-8 后跟 NUL（无长度前缀）。
fn vt_write_string(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(text.as_bytes());
    out.push(0);
}

/// JUCE `OutputStream::writeCompressedInt`（非负值；7 字节上限内）。
///
/// 低字节在前，首字节是字节数（负数会置 0x80；本处只写非负值）。
fn vt_write_compressed_int(out: &mut Vec<u8>, value: i32) {
    let mut un = value.unsigned_abs();
    let mut data = [0u8; 5];
    let mut num = 0usize;
    while un > 0 && num < 4 {
        num += 1;
        data[num] = (un & 0xFF) as u8;
        un >>= 8;
    }
    let mut first = num as u8;
    if value < 0 {
        first |= 0x80;
    }
    out.push(first);
    out.extend_from_slice(&data[1..=num]);
}

/// JUCE `var` 的整数编码：长度 5（压缩串 + marker + int32），小端 `int32`。
fn vt_write_var_int(out: &mut Vec<u8>, value: i32) {
    vt_write_compressed_int(out, 5);
    out.push(1); // varMarker_Int
    out.extend_from_slice(&value.to_le_bytes());
}

/// JUCE `var` 的字符串编码：压缩长度 = UTF-8 字节数 + 2（含 NUL 与 marker），
/// marker 5，随后 UTF-8 与 NUL。
fn vt_write_var_string(out: &mut Vec<u8>, text: &str) {
    let len = text.len() + 1;
    vt_write_compressed_int(out, i32::try_from(len + 1).unwrap_or(i32::MAX));
    out.push(5); // varMarker_String
    vt_write_string(out, text);
}

/// 构造 ysfx 的最小 VST3 状态：`ValueTree("ysfx")` 只带 `version=1` 与 `path`。
///
/// 这正是 ysfx `setStateInformation` 认的格式（`plugin/processor.cpp`）：
/// 没有 `state` 子节点时按路径重新加载 JSFX 本体，滑块取默认值。
#[must_use]
pub fn ysfx_state_blob(jsfx_path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    vt_write_string(&mut out, "ysfx");
    vt_write_compressed_int(&mut out, 2); // 两个属性：version / path
    vt_write_string(&mut out, "version");
    vt_write_var_int(&mut out, 1);
    vt_write_string(&mut out, "path");
    vt_write_var_string(&mut out, jsfx_path);
    vt_write_compressed_int(&mut out, 0); // 没有子节点
    out
}

/// 装载 ysfx 并把所选 JSFX 以 VST3 `setState` 注入，返回**规范状态**的设备定义。
///
/// 只有 GUI 侧会调用；MCP 的 `yeban_load_plugin` 保持 `state: Vec::new()` 不动
/// （T-FIX-362 已关单，MCP 不接 VST3）。注入后立刻 `save_state`，把插件自己写回的
/// 状态（而不是我们手搓的 blob）落进 [`PluginBinding::state`]，保证重载一致。
///
/// # Errors
///
/// 路径门失败、所选插件不是 ysfx、`setState`/`getState` 失败；⛔ 不静默回退到空宿主。
pub fn load_device_with_jsfx(
    path: &str,
    class: Option<&str>,
    kind: &str,
    jsfx_path: &str,
) -> Result<DeviceDefinition, String> {
    // T-FIX-2005304 验收：CLAP 与扫描同口径（见 `guard_clap_path`）；
    // `.vst3`／平台动态库继续走 VST3 根 containment。
    let is_clap = std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("clap"));
    if is_clap {
        guard_clap_path(path)?;
    } else {
        guard_plugin_path(path)?;
    }
    // ⭐ T-FIX-2004125：GUI「装载到当前轨」与离线导出共用同一句隔离预检。
    // 平台没有共享内存后端（或探针定位不到）⇒ 在**登记成功之前**响亮拒绝，
    // 而不是先把设备写进工程、等导出才 exit 5；⛔ 不回退进程内。
    // CLAP 只走 GUI 进程内实例（本单边界），没有 VST3 的进程外隔离探针；
    // ⛔ 不能拿 VST3 预检把 CLAP 挡在门外，也不能把 CLAP 冒充成隔离子进程。
    if !is_clap {
        yeban_plugin_host::isolated::isolation_preflight()
            .map_err(|error| format!("插件装载失败（进程外隔离，未回退进程内）: {error}"))?;
    }
    let absolute_jsfx = guard_jsfx_path(jsfx_path)?;
    let class_name = class.unwrap_or_default();
    if !class_name.to_ascii_lowercase().contains("ysfx") {
        return Err(format!(
            "所选插件不是 ysfx（class={class_name}），拒绝注入 JSFX"
        ));
    }
    let (mut instance, device_kind): (Box<dyn PluginInstance>, DeviceKind) = match kind {
        "instrument" => (
            Host::load(path, class).map_err(|error| format!("插件验证加载失败: {error}"))?,
            DeviceKind::ExternalInstrument,
        ),
        "effect" => (
            Host::load_effect(path, class).map_err(|error| format!("插件验证加载失败: {error}"))?,
            DeviceKind::ExternalEffect,
        ),
        other => {
            return Err(format!(
                "`kind` 只能是 instrument 或 effect，实为 `{other}`"
            ));
        }
    };
    let blob = ysfx_state_blob(&absolute_jsfx);
    instance
        .restore_state(&PluginState {
            processor: blob,
            controller: Vec::new(),
        })
        .map_err(|error| format!("ysfx 注入 JSFX 失败（{absolute_jsfx}）: {error}"))?;
    let state = instance
        .save_state()
        .map_err(|error| format!("ysfx 状态回读失败（注入未落盘）: {error}"))?
        .encode();
    let instance_name = instance.name().to_owned();
    Ok(DeviceDefinition {
        id: EntityId::new(),
        name: instance_name.clone(),
        kind: device_kind,
        bypassed: false,
        params: Vec::new(),
        latency_samples: instance.latency_samples(),
        plugin: Some(PluginBinding {
            path: path.to_owned(),
            class: Some(class.map_or(instance_name, str::to_owned)),
            state,
        }),
    })
}

/// 验证加载一个插件并返回将落进工程的设备定义。
///
/// `kind` 只能是 `instrument` / `effect`；其它值在路径门之后响亮拒绝，
/// 错误原文与 MCP `yeban_load_plugin` 的 `kind` 校验一致。
///
/// # 执行口径（T-FIX-338）
///
/// 本函数只做**验证加载**：实例在返回前被丢弃，落进工程的只有设备定义
/// （名、延迟、插件绑定与装载时刻的状态快照）。实时播放不执行该插件
/// （见 [`PLUGIN_REGISTRATION_NOTE`]）；离线导出与整曲预览执行已装载的插件链
/// （每轨一台乐器 + 全部效果器）。
///
/// # Errors
///
/// 路径门失败、`kind` 非法、宿主验证加载失败、`save_state` 抓取失败；加载失败返回
/// `插件验证加载失败: {HostError}` 或 `插件状态抓取失败…`，⛔ 不回退到任何默认插件，
/// ⛔ 也不把空状态写进工程（T-FIX-2003168）。
pub fn load_device(
    path: &str,
    class: Option<&str>,
    kind: &str,
) -> Result<DeviceDefinition, String> {
    // T-FIX-2005304 验收：CLAP 与扫描同口径（见 `guard_clap_path`）；
    // `.vst3`／平台动态库继续走 VST3 根 containment。
    let is_clap = std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("clap"));
    if is_clap {
        guard_clap_path(path)?;
    } else {
        guard_plugin_path(path)?;
    }
    // ⭐ T-FIX-2004125：GUI「装载到当前轨」与离线导出共用同一句隔离预检。
    // 平台没有共享内存后端（或探针定位不到）⇒ 在**登记成功之前**响亮拒绝，
    // 而不是先把设备写进工程、等导出才 exit 5；⛔ 不回退进程内。
    // CLAP 只走 GUI 进程内实例（本单边界），没有 VST3 的进程外隔离探针；
    // ⛔ 不能拿 VST3 预检把 CLAP 挡在门外，也不能把 CLAP 冒充成隔离子进程。
    if !is_clap {
        yeban_plugin_host::isolated::isolation_preflight()
            .map_err(|error| format!("插件装载失败（进程外隔离，未回退进程内）: {error}"))?;
    }
    let (mut instance, device_kind): (Box<dyn PluginInstance>, DeviceKind) = match kind {
        "instrument" => (
            Host::load(path, class).map_err(|error| format!("插件验证加载失败: {error}"))?,
            DeviceKind::ExternalInstrument,
        ),
        "effect" => (
            Host::load_effect(path, class).map_err(|error| format!("插件验证加载失败: {error}"))?,
            DeviceKind::ExternalEffect,
        ),
        other => {
            return Err(format!(
                "`kind` 只能是 instrument 或 effect，实为 `{other}`"
            ));
        }
    };
    let instance_name = instance.name().to_owned();
    // ⭐ T-FIX-345：装载即抓一次插件自己的状态（处理器 + 控制器 blob），随设备
    // 绑定一起进工程。当前 GUI 还没有常驻插件编辑器 ⇒ 这里抓到的是**装载时刻**
    // 的状态；将来编辑器持有活实例后，保存工程前应再调用同一个 `save_state`。
    // ⭐ T-FIX-2003168：抓取失败**拒绝装载**，不把 `Vec::new()` 的空状态写进工程。
    // stderr 在 GUI 里看不见；失败必须沿 `Result` 回到 `on_plugin_load` 的错误条，
    // 否则用户会看到"已装载"、重开工程却回默认。
    let state = instance
        .save_state()
        .map_err(|error| {
            format!(
                "插件状态抓取失败（{instance_name}，拒绝装载；否则工程会保存空状态、重开回默认）: {error}"
            )
        })?
        .encode();
    Ok(DeviceDefinition {
        id: EntityId::new(),
        name: instance_name.clone(),
        kind: device_kind,
        bypassed: false,
        params: Vec::new(),
        latency_samples: instance.latency_samples(),
        plugin: Some(PluginBinding {
            path: path.to_owned(),
            class: Some(class.map_or(instance_name, str::to_owned)),
            state,
        }),
    })
}

/// ARA 会话 registry（GUI 面板持有的那一份；与 MCP `Domain` 的 registry 互不共享）。
pub struct AraRegistry {
    sessions: BTreeMap<String, AraSession>,
    /// T-FIX-352：每个会话解码前的保守驻留估计（跨 take/restore 保留，
    /// 渲染期间会话仍驻留内存），用于总量闸门。
    bytes: BTreeMap<String, u64>,
    next_id: u64,
}

impl Default for AraRegistry {
    fn default() -> Self {
        Self::with_next_id(1)
    }
}

impl AraRegistry {
    /// 以指定起始序号建表（GUI 异步绑定在工作线程预备会话时用，
    /// 回到 UI 线程再按同一 id 登记，⛔ 不撞号）。
    #[must_use]
    pub fn with_next_id(next_id: u64) -> Self {
        Self {
            sessions: BTreeMap::new(),
            bytes: BTreeMap::new(),
            next_id,
        }
    }

    /// 当前全部会话的驻留字节估计（总量闸门的输入）。
    #[must_use]
    pub fn active_bytes(&self) -> u64 {
        self.bytes.values().copied().sum()
    }

    /// 下一个将分配的会话 id 序号（异步绑定工作线程据此预备会话）。
    #[must_use]
    pub const fn next_id_value(&self) -> u64 {
        self.next_id
    }

    /// 把工作线程预备好的会话按 id 登记进本 registry（UI 线程专用）。
    pub fn adopt(&mut self, id: String, session: AraSession, bytes: u64) {
        self.next_id = self.next_id.max(
            id.strip_prefix("ara-")
                .and_then(|n| n.parse().ok())
                .unwrap_or(0)
                + 1,
        );
        self.sessions.insert(id.clone(), session);
        self.bytes.insert(id, bytes);
    }

    /// 已登记会话数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// 是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// 已登记会话 id 清单（按 id 升序）。
    #[must_use]
    pub fn ids(&self) -> Vec<String> {
        self.sessions.keys().cloned().collect()
    }

    /// ⭐ 清空全部会话（T-FIX-349 的工程边界；与 MCP 的 `ara_sessions.clear()` 同义）。
    /// 旧 sessionId 从此不再存在 ⇒ 查询/渲染都会明确失败，⛔ 不跨工程复用。
    pub fn clear(&mut self) {
        self.sessions.clear();
        self.bytes.clear();
    }

    /// 从 registry 取出一个会话（渲染后台线程移动用）。
    #[must_use]
    pub fn take(&mut self, id: &str) -> Option<AraSession> {
        self.sessions.remove(id)
    }

    /// 把会话放回 registry（渲染结束 / 失败恢复用）。
    pub fn restore(&mut self, id: String, session: AraSession) {
        self.sessions.insert(id, session);
    }

    /// 绑定一段音频 wav 到 ARA 插件；返回新会话摘要。
    ///
    /// # Errors
    ///
    /// 会话上限、路径门、wav 解码、速度 / 循环值域或插件 ARA 会话打开失败。
    #[allow(clippy::too_many_arguments)]
    pub fn bind(
        &mut self,
        plugin_path: &str,
        plugin_id: Option<&str>,
        wav_path: &str,
        tempo_bpm: f64,
        loop_iterations: usize,
        muted: bool,
    ) -> Result<AraSummary, String> {
        if self.sessions.len() >= MAX_ARA_SESSIONS {
            return Err(format!(
                "ARA 会话数已达上限 {MAX_ARA_SESSIONS}，请先解绑（yeban_ara_unbind）再绑定"
            ));
        }
        guard_plugin_path(plugin_path)?;
        if !tempo_bpm.is_finite() || tempo_bpm <= 0.0 {
            return Err("`tempoBpm` 须为有限正数".to_owned());
        }
        if loop_iterations == 0 {
            return Err("`loopIterations` 须 ≥ 1".to_owned());
        }
        let wav = PathBuf::from(wav_path);
        let reserved = decode_wav_to_pcm(&wav, self.active_bytes())?;
        let pcm = reserved.pcm;
        let estimated_bytes = reserved.estimated_bytes;
        let frames = pcm.frames();
        let sample_rate = pcm.sample_rate;
        let id = format!("ara-{}", self.next_id);
        let clip_name = wav
            .file_stem()
            .map_or_else(|| id.clone(), |stem| stem.to_string_lossy().into_owned());
        let clip = AraClip {
            name: clip_name,
            persistent_id: format!("{id}-clip"),
            kind: AraClipKind::Audio,
            pcm,
            tempo_bpm,
        };
        let session = AraSession::open(
            plugin_path,
            plugin_id,
            clip,
            AraPlacement {
                loop_iterations,
                muted,
            },
        )
        .map_err(|error| format!("ARA 操作失败: {error}"))?;
        let factory = session.factory_info().clone();
        self.next_id = self.next_id.saturating_add(1);
        self.sessions.insert(id.clone(), session);
        self.bytes.insert(id.clone(), estimated_bytes);
        Ok(AraSummary {
            id,
            factory_name: factory.plug_in_name,
            factory_version: factory.version,
            frames,
            sample_rate,
            loop_iterations,
            muted,
        })
    }

    /// 查询会话分析与内容状态；会话不存在时错误原文与 MCP 一致（带已登记 id）。
    ///
    /// # Errors
    ///
    /// 会话不存在，或插件分析状态读取失败。
    pub fn query(&self, id: &str) -> Result<String, String> {
        let session = self.sessions.get(id).ok_or_else(|| self.not_found(id))?;
        let available = session
            .analysis_available()
            .map_err(|error| format!("ARA 操作失败: {error}"))?;
        let (notes, notes_error) = match session.notes() {
            Ok(notes) => (Some(notes.len()), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let (head_seconds, tail_seconds) = session
            .head_tail()
            .map_err(|error| format!("ARA 操作失败: {error}"))?;
        let notes_label = match notes {
            Some(count) => format!("{count} 个音符"),
            None => format!(
                "音符不可用: {}",
                notes_error.unwrap_or_else(|| "插件未返回原因".to_owned())
            ),
        };
        Ok(format!(
            "{} v{} · 分析 {} · region {} · head {:.3}s / tail {:.3}s · {}",
            session.factory_info().plug_in_name,
            session.factory_info().version,
            if available { "可用" } else { "未完成" },
            session.region_count(),
            head_seconds,
            tail_seconds,
            notes_label,
        ))
    }

    fn not_found(&self, id: &str) -> String {
        format!(
            "没有 ARA 会话 `{id}`（已登记：{}）",
            if self.sessions.is_empty() {
                "无".to_owned()
            } else {
                self.sessions.keys().cloned().collect::<Vec<_>>().join(", ")
            }
        )
    }
}

/// 绑定成功后的会话摘要（进 UI 行 / 回执）。
#[derive(Clone, Debug, PartialEq)]
pub struct AraSummary {
    /// 会话 id。
    pub id: String,
    /// factory 名。
    pub factory_name: String,
    /// factory 版本。
    pub factory_version: String,
    /// 片段帧数。
    pub frames: u64,
    /// 片段采样率。
    pub sample_rate: f64,
    /// 循环次数。
    pub loop_iterations: usize,
    /// 是否静音。
    pub muted: bool,
}

/// 渲染结果摘要。
#[derive(Clone, Debug, PartialEq)]
pub struct AraRenderSummary {
    /// 会话 id。
    pub session_id: String,
    /// 输出路径。
    pub out_path: String,
    /// 帧数。
    pub frames: usize,
    /// 峰值。
    pub peak: f32,
    /// 非零帧数。
    pub nonzero_frames: usize,
    /// WAV 字节数。
    pub bytes: usize,
    /// 文档 blob 字节数。
    pub blob_bytes: usize,
    /// 文档 blob SHA-256。
    pub blob_sha256: String,
}

/// 校验 `blockFrames` 文本：缺省 1024，范围 1..=4096；错误原文与 MCP 一致。
///
/// # Errors
///
/// 不是整数、为 0 或超过 4096。
pub fn parse_block_frames(text: &str) -> Result<usize, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(1024);
    }
    let value: u64 = text
        .parse()
        .map_err(|_| format!("`blockFrames` 必须是非负整数, 实际收到 {text:?}"))?;
    if !(1..=4096).contains(&value) {
        return Err("`blockFrames` 须在 1..=4096 内".to_owned());
    }
    usize::try_from(value).map_err(|_| "`blockFrames` 超出范围".to_owned())
}

/// 解析 ARA 速度文本：缺省 120，须为有限正数；错误原文与 MCP 一致。
///
/// # Errors
///
/// 不是数字、非有限或 ≤ 0。
pub fn parse_tempo(text: &str) -> Result<f64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(120.0);
    }
    let value: f64 = text.parse().map_err(|_| "`tempoBpm` 须为数字".to_owned())?;
    if !value.is_finite() || value <= 0.0 {
        return Err("`tempoBpm` 须为有限正数".to_owned());
    }
    Ok(value)
}

/// 解析 ARA 循环次数文本：缺省 1，须 ≥ 1；错误原文与 MCP 一致。
///
/// # Errors
///
/// 不是整数、为 0 或超出 `usize`。
pub fn parse_loop_iterations(text: &str) -> Result<usize, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(1);
    }
    let value: u64 = text
        .parse()
        .map_err(|_| format!("`loopIterations` 必须是非负整数, 实际收到 {text:?}"))?;
    if value == 0 {
        return Err("`loopIterations` 须 ≥ 1".to_owned());
    }
    let value = usize::try_from(value).map_err(|_| "`loopIterations` 超出范围".to_owned())?;
    // ⭐ T-FIX-351：与 MCP / 宿主共用同一个上限常量（`yeban_plugin_host::ara::MAX_LOOP_ITERATIONS`）。
    // 超限在这里就报错（状态栏可见），⛔ 不要放进后台再让宿主 OOM。
    if value > yeban_plugin_host::ara::MAX_LOOP_ITERATIONS {
        return Err(format!(
            "`loopIterations` 须 ≤ {}（收到 {value}）",
            yeban_plugin_host::ara::MAX_LOOP_ITERATIONS
        ));
    }
    Ok(value)
}

/// 渲染一个已绑定会话到 f32 立体声 WAV（原子落盘），返回摘要。
///
/// 会话必须已在 registry 中；本函数不移动会话（GUI 的异步腿先 `take` 再在
/// 后台线程调用 [`render_taken`]）。
///
/// # Errors
///
/// 会话不存在、`blockFrames` 越界、渲染 / 编码 / 落盘失败；错误原文前缀
/// 与 MCP `yeban_ara_render` 的 `ARA 操作失败:` 一致。
pub fn render(
    registry: &mut AraRegistry,
    id: &str,
    out_path: &str,
    block_frames: usize,
) -> Result<AraRenderSummary, String> {
    if !registry.sessions.contains_key(id) {
        return Err(registry.not_found(id));
    }
    let session = registry
        .sessions
        .get_mut(id)
        .expect("会话存在性上一行已校验");
    render_session(session, id, out_path, block_frames)
}

/// 后台渲染腿：会话已被 [`AraRegistry::take`] 取出，渲染后由调用方放回。
///
/// # Errors
///
/// 与 [`render`] 相同。
pub fn render_taken(
    session: &mut AraSession,
    id: &str,
    out_path: &str,
    block_frames: usize,
) -> Result<AraRenderSummary, String> {
    render_session(session, id, out_path, block_frames)
}

fn render_session(
    session: &mut AraSession,
    id: &str,
    out_path: &str,
    block_frames: usize,
) -> Result<AraRenderSummary, String> {
    if !(1..=4096).contains(&block_frames) {
        return Err("`blockFrames` 须在 1..=4096 内".to_owned());
    }
    let out = PathBuf::from(out_path);
    if !out.parent().is_some_and(Path::is_dir) {
        return Err(format!(
            "目标父目录不存在: {}",
            out.parent().unwrap_or(Path::new("")).display()
        ));
    }
    let total_frames = session.clip_frames();
    let rendered = session
        .render(total_frames, block_frames)
        .map_err(|error| format!("ARA 操作失败: {error}"))?;
    let sample_rate = session.clip_sample_rate() as u32;
    let format = yeban_render::rf64::PcmFormat::float(2, sample_rate, 32);
    if rendered.left.len() != rendered.right.len() {
        return Err(format!(
            "左右声道不等长（{} vs {}），无法编码 WAV",
            rendered.left.len(),
            rendered.right.len()
        ));
    }
    let mut interleaved = Vec::with_capacity(rendered.left.len().saturating_mul(2));
    for (left, right) in rendered.left.iter().zip(rendered.right.iter()) {
        interleaved.push(*left);
        interleaved.push(*right);
    }
    let temp = out.with_file_name(format!(
        ".{}.tmp-{}",
        out.file_name().map_or_else(
            || "ara-render".to_owned(),
            |name| name.to_string_lossy().into_owned()
        ),
        EntityId::new().to_canonical_string()
    ));
    if let Err(error) = yeban_render::wav::write_plain_wav(
        &temp,
        &format,
        &yeban_render::dither::PcmBuffer::Float32(interleaved),
    ) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("ARA 渲染编码失败: {error}"));
    }
    let bytes = match std::fs::read(&temp) {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            return Err(format!("ARA 渲染临时文件读取失败: {error}"));
        }
    };
    if let Err(error) = std::fs::remove_file(&temp) {
        eprintln!("[yeban-app] ARA 渲染临时文件清理失败: {error}");
    }
    write_file_atomically(&bytes, &out)
        .map_err(|error| format!("ARA 渲染结果落盘失败: {error}"))?;
    let blob = session
        .store_blob()
        .map_err(|error| format!("ARA 操作失败: {error}"))?;
    Ok(AraRenderSummary {
        session_id: id.to_owned(),
        out_path: out.display().to_string(),
        frames: rendered.left.len(),
        peak: rendered.peak(),
        nonzero_frames: rendered.nonzero_frames(),
        bytes: bytes.len(),
        blob_bytes: blob.len(),
        blob_sha256: AssetHash::of_bytes(&blob).as_str().to_owned(),
    })
}

/// 一次 ARA 解码的结构化结果：PCM + 解码前算出的驻留估计。
pub struct AraDecoded {
    /// 解码出的非交错 PCM。
    pub pcm: yeban_plugin_host::PcmData,
    /// 预算先行检查算出的驻留字节（供 registry 计入总量）。
    pub estimated_bytes: u64,
}

fn decode_wav_to_pcm(path: &Path, active_bytes: u64) -> Result<AraDecoded, String> {
    let file_bytes = std::fs::metadata(path)
        .map_err(|error| format!("音频文件 `{}` 读不了: {error}", path.display()))?
        .len();
    // T-FIX-352：在解码分配之前过 ARA 专属预算，⛔ 不静默截断。
    let estimated_bytes = ara_preflight(file_bytes, active_bytes)
        .map_err(|error| format!("{error}: {}", path.display()))?;
    let options = DecodeOptions {
        budget: ara_decode_budget(),
        ..DecodeOptions::default()
    };
    let asset = decode_path(path, &options)
        .map_err(|error| format!("音频解码失败 {}: {error}", path.display()))?;
    let channels = asset.channels() as usize;
    let frames = asset.frame_count() as usize;
    let samples = asset.samples();
    if channels == 0 || samples.len() < frames.saturating_mul(channels) {
        return Err(format!(
            "解码产物自相矛盾 {}: 声道 {} 帧 {} 样本 {}",
            path.display(),
            channels,
            frames,
            samples.len()
        ));
    }
    let mut columns: Vec<Vec<f32>> = vec![Vec::with_capacity(frames); channels];
    for frame in 0..frames {
        for (channel, column) in columns.iter_mut().enumerate() {
            column.push(samples[frame * channels + channel]);
        }
    }
    Ok(AraDecoded {
        pcm: yeban_plugin_host::PcmData {
            channels: columns,
            sample_rate: f64::from(asset.sample_rate()),
        },
        estimated_bytes,
    })
}

fn tuid_hex(id: &yeban_plugin_host::types::Tuid) -> String {
    // `Tuid` 是 `[u8; 16]`；类标识按 MCP 的同一十六进制口径展示。
    id.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-tfix83-{tag}-{}",
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("临时目录");
        dir
    }

    fn row(class_id: &str, path: &str, usable: bool, error: Option<&str>) -> PluginRow {
        PluginRow {
            path: path.to_owned(),
            vendor: String::new(),
            class_name: format!("Class-{class_id}"),
            class_id: class_id.to_owned(),
            kind: "effect".to_owned(),
            usable,
            skipped: false,
            error: error.map(str::to_owned),
            ara: false,
            // T-FIX-2002209：本夹具的行默认未禁用（2002208 时代的 helper，
            // 原补丁基线之后才有 disabled 字段）。
            disabled: false,
        }
    }

    /// T-FIX-2005304：GUI 面板扫描必须列出 CLAP，且装载走同一 `load_device`。
    #[test]
    fn gui_scan_lists_clap_and_load_device_builds_definition() {
        let dir = temp_dir("clap-gui");
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../yeban-plugin-host/tests/fixtures/fixture_clap_plugin.rs");
        let out = dir.join("fixture.clap");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
        let output = std::process::Command::new(rustc)
            .args([
                "--crate-type",
                "cdylib",
                "--edition",
                "2021",
                "-o",
                out.to_str().expect("产物路径"),
                source.to_str().expect("夹具路径"),
            ])
            .output()
            .expect("启动 rustc");
        assert!(
            output.status.success(),
            "GUI CLAP 夹具编译失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report = scan_paths(std::slice::from_ref(&dir));
        assert_eq!(report.rows.len(), 2, "两类应各一行: {:?}", report.rows);
        assert!(
            report
                .rows
                .iter()
                .all(|row| row.path == out.to_string_lossy())
        );
        assert!(
            report
                .rows
                .iter()
                .any(|row| row.kind == "instrument" && row.class_name == "Fixture CLAP Synth")
        );
        assert!(
            report
                .rows
                .iter()
                .any(|row| row.kind == "effect" && row.class_name == "Fixture CLAP Gain")
        );
        let definition = load_device(
            out.to_str().expect("路径"),
            Some("Fixture CLAP Synth"),
            "instrument",
        )
        .expect("GUI 应装载 CLAP 乐器");
        assert_eq!(definition.name, "Fixture CLAP Synth");
        assert_eq!(definition.kind, DeviceKind::ExternalInstrument);
        assert!(definition.plugin.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2005304 验收：坏 CLAP 在 GUI 扫描里给可见错误，装载也响亮失败。
    #[test]
    fn gui_bad_clap_reports_visible_error() {
        let dir = temp_dir("clap-gui-bad");
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../yeban-plugin-host/tests/fixtures/fixture_clap_bad.rs");
        let out = dir.join("fixture_bad.clap");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
        let output = std::process::Command::new(rustc)
            .args([
                "--crate-type",
                "cdylib",
                "--edition",
                "2021",
                "-o",
                out.to_str().expect("产物路径"),
                source.to_str().expect("夹具路径"),
            ])
            .output()
            .expect("启动 rustc");
        assert!(
            output.status.success(),
            "坏 CLAP 夹具编译失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report = scan_paths(std::slice::from_ref(&dir));
        assert_eq!(
            report.rows.len(),
            1,
            "坏插件应留一行可见错误: {:?}",
            report.rows
        );
        let error = report.rows[0].error.as_deref().unwrap_or_default();
        assert!(error.contains("CLAP"), "扫描错误应点名 CLAP: {error}");
        assert!(!report.rows[0].usable);
        let load_error = load_device(out.to_str().expect("路径"), None, "effect")
            .expect_err("坏 CLAP 装载必须失败");
        assert!(
            load_error.contains("CLAP"),
            "装载错误应点名 CLAP: {load_error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2002208 红对照：同 classId 多路径/符号链接 ⇒ 塌成一行。
    #[test]
    fn dedup_collapses_same_class_id_from_multiple_paths() {
        let rows = vec![
            row("ABCD", "/a/plugin.vst3", false, Some("dlopen 失败")),
            row("ABCD", "/link/plugin.vst3", false, Some("dlopen 失败")),
            row("EF01", "/b/other.vst3", true, None),
        ];
        let deduped = dedup_rows_by_class_id(rows);
        assert_eq!(deduped.len(), 2, "两个 classId ⇒ 两行（重复路径塌掉）");
        assert_eq!(deduped[0].class_id, "ABCD");
        assert!(
            deduped[0]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("累计 2 次")),
            "同类失败次数必须可见，⛔ 不静默: {:?}",
            deduped[0].error
        );
        assert_eq!(deduped[1].class_id, "EF01");
    }

    /// 同 classId 中出现一个可用副本 ⇒ 保留可用的（可用是真相）。
    #[test]
    fn dedup_prefers_a_usable_copy_over_failed_ones() {
        let rows = vec![
            row("ABCD", "/a/plugin.vst3", false, Some("坏")),
            row("ABCD", "/b/plugin.vst3", true, None),
        ];
        let deduped = dedup_rows_by_class_id(rows);
        assert_eq!(deduped.len(), 1);
        assert!(deduped[0].usable, "可用副本必须胜出");
        assert_eq!(deduped[0].path, "/b/plugin.vst3");
    }

    /// 模块级失败（class_id 空）⛔ 不去重：不同坏文件不能互相吞。
    #[test]
    fn dedup_keeps_module_level_failures_without_class_id() {
        let rows = vec![
            row("", "/a/broken1.vst3", false, Some("坏1")),
            row("", "/b/broken2.vst3", false, Some("坏2")),
        ];
        assert_eq!(dedup_rows_by_class_id(rows).len(), 2);
    }

    /// T-FIX-2005546：同一个 VST3 bundle 的「外层目录」与「内层二进制」都失败时，
    /// 空 classId 的失败行按 bundle 收敛成一行，并保留「累计几条」的读数。
    #[test]
    fn dedup_collapses_bundle_level_failures_without_class_id() {
        let rows = vec![
            row(
                "",
                r"\\?\C:\Plugins\TAL-NoiseMaker.vst3",
                false,
                Some("createInstance 失败"),
            ),
            row(
                "",
                r"\\?\C:\Plugins\TAL-NoiseMaker.vst3\Contents\x86_64-win\TAL-NoiseMaker.vst3",
                false,
                Some("createInstance 失败"),
            ),
        ];
        let deduped = dedup_rows_by_class_id(rows);
        assert_eq!(deduped.len(), 1, "同一 bundle 的内外层条目必须塌成一行");
        assert!(
            deduped[0]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("同一 bundle 外层条目累计 2 条")),
            "累计条数必须可见，⛔ 不静默: {:?}",
            deduped[0].error
        );
    }

    /// T-FIX-2005546 红对照（T-WIN-VAL-20261204-133）：同一 bundle 里已经有可用
    /// class 时，外层 `Unknown type` 失败行是幽灵行，⛔ 不能留在列表里。
    #[test]
    fn dedup_drops_bundle_level_ghost_failure_when_a_class_is_usable() {
        let rows = vec![
            row(
                "",
                r"C:\Plugins\TAL-NoiseMaker.vst3",
                false,
                Some("createInstance 失败（0x80004002 E_NOINTERFACE）"),
            ),
            row(
                "",
                r"C:\Plugins\TAL-NoiseMaker.vst3\Contents\x86_64-win\TAL-NoiseMaker.vst3",
                false,
                Some("createInstance 失败（0x80004002 E_NOINTERFACE）"),
            ),
            row(
                "ABCD",
                r"C:\Plugins\TAL-NoiseMaker.vst3\Contents\x86_64-win\TAL-NoiseMaker.vst3",
                true,
                None,
            ),
        ];
        let deduped = dedup_rows_by_class_id(rows);
        assert_eq!(deduped.len(), 1, "幽灵失败行必须消失，只剩可用行");
        assert!(deduped[0].usable);
        assert_eq!(deduped[0].class_id, "ABCD");
    }

    /// 不同 bundle 的模块级失败仍然各留一行（别家坏文件不能被吞）。
    #[test]
    fn dedup_keeps_failures_of_distinct_bundles() {
        let rows = vec![
            row("", r"C:\Plugins\A.vst3", false, Some("坏 A")),
            row("", r"C:\Plugins\B.vst3", false, Some("坏 B")),
        ];
        assert_eq!(dedup_rows_by_class_id(rows).len(), 2);
    }

    /// 台账：失败 crash_count+1、成功归零，且能原子落盘再读回。
    #[test]
    fn failure_ledger_persists_last_result_and_crash_count() {
        let dir = temp_dir("ledger");
        let path = dir.join("plugin-failures.json");
        let rows = vec![
            row("ABCD", "/a", false, Some("dlopen 失败")),
            row("EF01", "/b", true, None),
        ];
        let ledger = PluginFailureLedger::load(&path).updated_from(&rows);
        assert_eq!(ledger.records["ABCD"].crash_count, 1);
        assert_eq!(ledger.records["ABCD"].last_result, "dlopen 失败");
        assert_eq!(ledger.records["EF01"].crash_count, 0);
        assert_eq!(ledger.records["EF01"].last_result, "usable");
        ledger.save(&path).expect("台账落盘必须成功");

        // 再失败一次 ⇒ 次数递增；面板关闭重开（重新 load）也不丢。
        let reloaded = PluginFailureLedger::load(&path);
        assert_eq!(
            reloaded.records["ABCD"].crash_count, 1,
            "重开面板不得丢失败记录"
        );
        let twice = reloaded.updated_from(&rows);
        assert_eq!(twice.records["ABCD"].crash_count, 2, "再次失败必须累加");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 损坏的台账文件不崩溃、回空台账（⛔ 不静默丢其它设置）。
    #[test]
    fn corrupted_ledger_falls_back_to_empty() {
        let dir = temp_dir("ledger-bad");
        let path = dir.join("plugin-failures.json");
        std::fs::write(&path, b"not json").expect("写坏文件");
        assert!(PluginFailureLedger::load(&path).records.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2004126：失败行置顶，但保持每组内部原顺序；跳过行不算失败。
    #[test]
    fn failed_rows_are_pinned_to_the_top_stably() {
        let mut rows = vec![
            row("A", "/a/ok.vst3", true, None),
            row("B", "/b/broken1.vst3", false, Some("坏 1")),
            {
                let mut skipped = row("C", "/c/controller.vst3", false, Some("控制器／兼容类"));
                skipped.skipped = true;
                skipped
            },
            row("D", "/d/broken2.vst3", false, Some("坏 2")),
            row("E", "/e/ok2.vst3", true, None),
        ];
        prioritize_failed_rows(&mut rows);
        let ids: Vec<&str> = rows.iter().map(|row| row.class_id.as_str()).collect();
        assert_eq!(
            ids,
            ["B", "D", "A", "C", "E"],
            "失败行先置顶（B/D 原序），其余保持 A/C/E 原序"
        );
        assert_eq!(rows[0].error.as_deref(), Some("坏 1"), "不得改失败原文");
    }

    #[test]
    fn scan_reports_a_broken_candidate_as_a_row_not_an_error() {
        let dir = temp_dir("scan");
        let broken = dir.join("Broken.vst3");
        std::fs::write(&broken, b"not a real vst3").expect("假插件");
        let report = scan_paths(std::slice::from_ref(&dir));
        assert_eq!(report.rows.len(), 1, "一个坏模块必须有一行");
        assert!(!report.rows[0].usable);
        assert_eq!(report.failed, 1);
        assert!(report.rows[0].error.is_some(), "失败原因必须留在行上");
        assert!(report.rows[0].state().starts_with("失败:"));
    }

    #[test]
    fn guard_plugin_path_keeps_the_mcp_error_prefix() {
        let dir = temp_dir("guard");
        let text = dir.join("not-a-plugin.txt");
        std::fs::write(&text, b"x").expect("临时文件");
        let error = guard_plugin_path(text.to_string_lossy().as_ref()).expect_err("扩展名必须拒绝");
        assert!(error.starts_with("插件路径校验失败，拒绝加载:"), "{error}");
    }

    #[test]
    fn registration_note_states_the_execution_policy() {
        assert!(
            PLUGIN_REGISTRATION_NOTE.contains("CLAP 效果器在实时播放中执行"),
            "{PLUGIN_REGISTRATION_NOTE}"
        );
        assert!(
            PLUGIN_REGISTRATION_NOTE.contains("VST3 仅登记"),
            "{PLUGIN_REGISTRATION_NOTE}"
        );
        assert!(
            PLUGIN_REGISTRATION_NOTE.contains("离线导出"),
            "{PLUGIN_REGISTRATION_NOTE}"
        );
        assert!(
            PLUGIN_REGISTRATION_NOTE.contains("插件链"),
            "{PLUGIN_REGISTRATION_NOTE}"
        );
    }

    /// T-FIX-2002209：模块级禁用必须在扫描前跳过坏包，结果只留一条合成
    /// “已禁用”行（红对照：未应用禁用表时同一夹具是失败行）。
    #[test]
    fn module_level_disable_skips_the_broken_bundle_before_probe() {
        let dir = temp_dir("disabled-module");
        let broken = dir.join("Broken.vst3");
        std::fs::write(&broken, b"not a real vst3").expect("假插件");
        let path = broken.display().to_string();
        let entry = PluginStatusEntry {
            path,
            class_id: String::new(),
            class_name: String::new(),
            vendor: String::new(),
            kind: "unknown".to_owned(),
            disabled: true,
        };
        // 红对照：不加禁用表时，同一个包必定是失败行。
        let red = scan_paths(std::slice::from_ref(&dir));
        assert_eq!(red.rows.len(), 1);
        assert_eq!(red.failed, 1, "修复前必须能复现坏包失败");
        let green = scan_paths_with_blacklist(std::slice::from_ref(&dir), &[entry]);
        assert_eq!(green.rows.len(), 1, "禁用后只留合成禁用行");
        assert!(green.rows[0].disabled, "行必须是禁用态");
        assert!(green.rows[0].error.is_none(), "禁用行不再带上次失败原文");
        assert_eq!(green.failed, 0, "禁用不得计成失败");
        assert_eq!(green.disabled, 1);
        assert_eq!(green.rows[0].state(), "已禁用");
        assert!(
            green.status_text().ends_with("1 已禁用"),
            "{}",
            green.status_text()
        );
    }

    /// T-FIX-2002209：类级记录按 `path + class_id`（大小写不敏感）匹配；
    /// 模块级记录不参与类级匹配。
    #[test]
    fn class_level_disable_matches_path_and_class_id() {
        let class = PluginStatusEntry {
            path: "/plugins/Acme.vst3".to_owned(),
            class_id: "ABCD".to_owned(),
            class_name: "Acme".to_owned(),
            vendor: "Acme".to_owned(),
            kind: "effect".to_owned(),
            disabled: true,
        };
        assert!(class_is_disabled(
            std::slice::from_ref(&class),
            "/plugins/Acme.vst3",
            "abcd"
        ));
        assert!(!class_is_disabled(
            std::slice::from_ref(&class),
            "/plugins/Other.vst3",
            "abcd"
        ));
        assert!(!class_is_disabled(
            std::slice::from_ref(&class),
            "/plugins/Acme.vst3",
            "0000"
        ));
        let module = PluginStatusEntry {
            class_id: String::new(),
            ..class
        };
        assert!(
            !class_is_disabled(std::slice::from_ref(&module), "/plugins/Acme.vst3", ""),
            "模块级禁用只走 Host 路径跳过"
        );
        assert!(any_class_disabled_on_path(
            &[PluginStatusEntry {
                path: "/plugins/Acme.vst3".to_owned(),
                class_id: "ABCD".to_owned(),
                ..module
            }],
            "/plugins/Acme.vst3"
        ));
    }

    #[test]
    fn scan_summary_keeps_skipped_non_component_classes_out_of_failures() {
        let mut rows = Vec::new();
        for index in 0..12 {
            rows.push(PluginRow {
                path: format!("/plugins/processor-{index}.vst3"),
                vendor: "Vendor".to_owned(),
                class_name: format!("Processor{index}"),
                class_id: format!("{index:016x}"),
                kind: "unknown".to_owned(),
                usable: false,
                skipped: false,
                error: Some(format!("createInstance failed #{index}")),
                ara: false,
                disabled: false,
            });
        }
        for index in 0..12 {
            rows.push(PluginRow {
                path: format!("/plugins/controller-{index}.vst3"),
                vendor: "Vendor".to_owned(),
                class_name: format!("Controller{index}"),
                class_id: format!("{:016x}", index + 100),
                kind: "unknown".to_owned(),
                usable: false,
                skipped: true,
                error: Some("控制器／兼容类：不作组件实例化（VST3 正常现象）".to_owned()),
                ara: false,
                disabled: false,
            });
        }
        let report = ScanReport::from_rows(rows, ScanScope::default());
        assert_eq!(report.usable, 0);
        assert_eq!(report.failed, 12, "失败只能算 12 个处理器");
        assert_eq!(report.skipped, 12, "另 12 个控制器/兼容类必须单列跳过");
        assert_eq!(
            report.status_text(),
            "扫描 24 个类：0 可用，12 失败，12 跳过（控制器／兼容类）"
        );
        assert!(
            report.rows[12].state().starts_with("跳过:"),
            "控制器行不得再显示失败: {}",
            report.rows[12].state()
        );
        assert!(
            !report.rows[12].state().starts_with("失败:"),
            "控制器行不得计成失败: {}",
            report.rows[12].state()
        );
    }

    #[test]
    fn plugin_texts_have_nine_language_paths_and_rows_localize() {
        use crate::cli::Language::{self, EnUs, ZhCn};
        let row = PluginRow {
            path: "C:/plugins/Acme.vst3".to_owned(),
            vendor: "Acme".to_owned(),
            class_name: "Acme Synth".to_owned(),
            class_id: "0".repeat(32),
            kind: "instrument".to_owned(),
            usable: true,
            skipped: false,
            error: None,
            ara: true,
            disabled: false,
        };
        assert_eq!(row.meta_in(ZhCn), "Acme · 乐器 · ARA");
        assert_eq!(row.meta_in(EnUs), "Acme · Instrument · ARA");
        assert_eq!(row.state_in(ZhCn), "可用");
        assert_eq!(row.state_in(EnUs), "Available");
        let broken = PluginRow {
            usable: false,
            error: Some("probe failed".to_owned()),
            ..row.clone()
        };
        assert_eq!(broken.state_in(EnUs), "Failed: probe failed");
        let disabled = PluginRow {
            disabled: true,
            error: None,
            ..row.clone()
        };
        assert_eq!(disabled.state_in(ZhCn), "已禁用");
        assert_eq!(disabled.state_in(EnUs), "Disabled");
        for lang in Language::ALL {
            assert!(!plugin_registration_note_in(lang).is_empty());
            assert!(!plugin_crash_risk_note_in(lang).is_empty());
            assert!(!row.meta_in(lang).is_empty());
            assert!(!row.state_in(lang).is_empty());
            if lang != ZhCn {
                assert_ne!(
                    plugin_registration_note_in(lang),
                    PLUGIN_REGISTRATION_NOTE,
                    "{lang:?} 的登记说明仍回落到中文"
                );
                assert_ne!(
                    plugin_crash_risk_note_in(lang),
                    PLUGIN_CRASH_RISK_NOTE,
                    "{lang:?} 的崩溃风险说明仍回落到中文"
                );
            }
        }
    }

    #[test]
    fn crash_risk_note_states_scan_isolated_but_render_is_not() {
        // T-FIX-339：不把 phase 2 当已解决 —— 声明必须同时说清"已隔离扫描"与"渲染仍进程内"。
        assert!(
            PLUGIN_CRASH_RISK_NOTE.contains("独立进程"),
            "{PLUGIN_CRASH_RISK_NOTE}"
        );
        assert!(
            PLUGIN_CRASH_RISK_NOTE.contains("渲染期"),
            "{PLUGIN_CRASH_RISK_NOTE}"
        );
        assert!(
            PLUGIN_CRASH_RISK_NOTE.contains("崩溃"),
            "{PLUGIN_CRASH_RISK_NOTE}"
        );
    }

    #[test]
    fn load_device_rejects_an_unknown_kind_without_defaulting() {
        let error = load_device("stub:sine", None, "sampler").expect_err("未知 kind 必须拒绝");
        assert_eq!(error, "`kind` 只能是 instrument 或 effect，实为 `sampler`");
    }

    #[test]
    fn load_device_uses_the_host_validation_and_records_the_binding() {
        let device = load_device("stub:sine", None, "instrument").expect("桩必须能验证加载");
        assert_eq!(device.kind, DeviceKind::ExternalInstrument);
        assert_eq!(
            device.plugin.as_ref().map(|binding| binding.path.as_str()),
            Some("stub:sine")
        );
    }

    #[test]
    fn ara_values_keep_the_mcp_error_text() {
        let mut registry = AraRegistry::default();
        assert_eq!(
            registry
                .bind("stub:sine", None, "does-not-exist.wav", 0.0, 1, false)
                .unwrap_err(),
            "`tempoBpm` 须为有限正数"
        );
        assert_eq!(
            registry
                .bind("stub:sine", None, "does-not-exist.wav", 120.0, 0, false)
                .unwrap_err(),
            "`loopIterations` 须 ≥ 1"
        );
        assert_eq!(parse_tempo("0").unwrap_err(), "`tempoBpm` 须为有限正数");
        // T-FIX-351：GUI 侧超大值与 MCP 同一条上限（超限报错而不是交给宿主 OOM）。
        assert!(
            parse_loop_iterations("4097").is_err(),
            "超过 MAX_LOOP_ITERATIONS 必须被 GUI 拒掉"
        );
        assert_eq!(
            parse_loop_iterations("4096").expect("上限值必须放行"),
            yeban_plugin_host::ara::MAX_LOOP_ITERATIONS
        );
        assert_eq!(
            parse_loop_iterations("0").unwrap_err(),
            "`loopIterations` 须 ≥ 1"
        );
        assert_eq!(
            parse_block_frames("0").unwrap_err(),
            "`blockFrames` 须在 1..=4096 内"
        );
        assert_eq!(parse_block_frames("").unwrap(), 1024);
    }

    #[test]
    fn missing_ara_session_names_the_registry() {
        let registry = AraRegistry::default();
        let error = registry.query("ara-99").expect_err("空 registry 必须拒绝");
        assert!(error.contains("没有 ARA 会话 `ara-99`"), "{error}");
        assert!(error.contains("已登记：无"), "{error}");
    }

    #[test]
    fn ysfx_state_blob_carries_the_jsfx_path_in_value_tree_form() {
        let blob = ysfx_state_blob("/tmp/tone.jsfx");
        assert_eq!(&blob[..5], b"ysfx\0");
        // 根节点：2 个属性（version / path），0 个子节点。
        assert_eq!(blob[5], 1, "压缩整数首字节 = 数据字节数");
        assert_eq!(blob[6], 2, "随后是值 2");
        assert!(blob.windows(8).any(|w| w == b"version\0"));
        assert!(blob.windows(5).any(|w| w == b"path\0"));
        assert!(blob.windows(14).any(|w| w == b"/tmp/tone.jsfx"));
        assert_eq!(*blob.last().unwrap(), 0, "根节点必须写明 0 个子节点");
    }

    #[test]
    fn jsfx_path_gate_is_loud_for_every_failure() {
        let dir = std::env::temp_dir().join(format!("yeban-jsfx-gate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("tone.jsfx");
        std::fs::write(&good, "desc:x\n@sample\nspl0=0;\n").unwrap();
        let not_jsfx = dir.join("tone.txt");
        std::fs::write(&not_jsfx, "x").unwrap();

        let canonical = guard_jsfx_path(good.to_string_lossy().as_ref()).unwrap();
        assert!(canonical.ends_with("tone.jsfx"));
        let missing = guard_jsfx_path(&dir.join("missing.jsfx").to_string_lossy()).unwrap_err();
        assert!(missing.contains("不存在"), "{missing}");
        let wrong = guard_jsfx_path(not_jsfx.to_string_lossy().as_ref()).unwrap_err();
        assert!(wrong.contains("不是 .jsfx"), "{wrong}");
        let empty = guard_jsfx_path("  ").unwrap_err();
        assert!(empty.contains("路径为空"), "{empty}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
