//! 插件与 ARA 面板的**纯 Rust 侧**（GUI 补齐批 2，T-FIX-83）。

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
pub const ARA_ASYNC_MIN_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// UI 线程侧的预算先行检查（与工作线程内 `decode_wav_to_pcm` 同一函数）。
pub fn ara_bind_preflight(path: &Path, active_bytes: u64) -> Result<u64, String> {
    let len = std::fs::metadata(path)
        .map_err(|error| format!("音频文件 `{}` 读不了: {error}", path.display()))?
        .len();
    ara_preflight(len, active_bytes).map_err(|error| format!("{error}: {}", path.display()))
}

/// 插件装载的执行口径（T-FIX-338，T-FIX-2005304 修订）。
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
    pub missing_roots: Vec<std::path::PathBuf>,
}

impl ScanReport {
    /// 从逐类行生成汇总；`failed` 只算真正不能实例化的处理器，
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

/// T-FIX-2004126：把失败行稳定置顶，保证损坏插件的失败行在扫描结束后第一屏可见。
pub fn prioritize_failed_rows(rows: &mut [PluginRow]) {
    rows.sort_by_key(|row| row.usable || row.skipped || row.disabled);
}

/// 同一 `class_id` 的多行按此规则塌成一行（纯函数，红对照可先红）。
#[must_use]
pub fn dedup_rows_by_class_id(rows: Vec<PluginRow>) -> Vec<PluginRow> {
    use std::collections::{HashMap, HashSet};
    let mut out: Vec<PluginRow> = Vec::new();
    let mut seen: HashMap<String, (usize, usize)> = HashMap::new();
    let mut bundle_failures: HashMap<String, (usize, usize)> = HashMap::new();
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
            let Some(key) = vst3_bundle_key(&row.path) else {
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
            out.push(row);
            continue;
        }
        if let Some(&(index, failures)) = seen.get(&row.class_id) {
            if row.usable && !out[index].usable {
                let id = row.class_id.clone();
                out[index] = row;
                seen.insert(id, (index, failures));
            } else if !row.usable {
                let next = failures.saturating_add(1);
                seen.insert(row.class_id.clone(), (index, next));
                let base = out[index]
                    .error
                    .clone()
                    .unwrap_or_else(|| "未知失败".to_owned());
                out[index].error = Some(format!("{base}（同类失败累计 {next} 次）"));
            }
            continue;
        }
        let failures = usize::from(!row.usable);
        seen.insert(row.class_id.clone(), (out.len(), failures));
        out.push(row);
    }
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
        let text = ok_or_return!(std::fs::read_to_string(path), Self::default());
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// 把台账原子写回 JSON 文件（复用唯一落盘实现）。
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
#[must_use]
pub fn failure_ledger_path() -> PathBuf {
    crate::settings::settings_path().with_file_name("plugin-failures.json")
}

/// 扫描本机插件；`extra_paths` 是 GUI 的“额外目录”文本，多个用 `;` 分隔。
#[must_use]
pub fn scan(extra_paths: &str) -> ScanReport {
    let mut paths = Host::default_search_paths();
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
    let missing_roots: Vec<PathBuf> = extra_roots
        .into_iter()
        .filter(|root| !root.is_dir())
        .collect();
    let deduped_rows = dedup_rows_by_class_id(report.rows.clone());
    let ledger_path = failure_ledger_path();
    let updated = PluginFailureLedger::load(&ledger_path).updated_from(&deduped_rows);
    if let Err(error) = updated.save(&ledger_path) {
        eprintln!("PLUGIN-FAILURE-LEDGER state=save-failed error={error}");
    }
    let mut result = ScanReport::from_rows(deduped_rows, report.scope);
    result.missing_roots = missing_roots;
    result
}

/// 扫描**给定路径集合**，不叠加 [`Host::default_search_paths`]。
#[cfg(test)]
fn scan_paths(paths: &[PathBuf]) -> ScanReport {
    scan_paths_with_blacklist(paths, &[])
}

/// 某条类级记录是否命中一个具体类（T-FIX-2002209；纯函数）。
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
fn scan_paths_with_blacklist(paths: &[PathBuf], blacklist: &[PluginStatusEntry]) -> ScanReport {
    let skip_paths: Vec<String> = blacklist
        .iter()
        .filter(|entry| entry.disabled && entry.class_id.is_empty())
        .map(|entry| entry.path.clone())
        .collect();
    let (mut descriptors, scope) = Host::scan_with_scope_skipping(paths, &skip_paths);
    descriptors.extend(Host::scan_clap_skipping(paths, &skip_paths));
    let mut rows = Vec::new();
    for descriptor in descriptors {
        if descriptor.classes.is_empty() {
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
pub fn guard_plugin_path(path: &str) -> Result<(), String> {
    Host::validate_plugin_path(path)
        .map(|_| ())
        .map_err(|error| format!("插件路径校验失败，拒绝加载: {error}"))
}

/// CLAP 选择入口的路径门：保留扩展名、存在性、文件类型与规范化检查，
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
fn vt_write_var_string(out: &mut Vec<u8>, text: &str) {
    let len = text.len() + 1;
    vt_write_compressed_int(out, i32::try_from(len + 1).unwrap_or(i32::MAX));
    out.push(5); // varMarker_String
    vt_write_string(out, text);
}

/// 构造 ysfx 的最小 VST3 状态：`ValueTree("ysfx")` 只带 `version=1` 与 `path`。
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
pub fn load_device_with_jsfx(
    path: &str,
    class: Option<&str>,
    kind: &str,
    jsfx_path: &str,
) -> Result<DeviceDefinition, String> {
    let is_clap = std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("clap"));
    if is_clap {
        guard_clap_path(path)?;
    } else {
        guard_plugin_path(path)?;
    }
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
pub fn load_device(
    path: &str,
    class: Option<&str>,
    kind: &str,
) -> Result<DeviceDefinition, String> {
    let is_clap = std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("clap"));
    if is_clap {
        guard_clap_path(path)?;
    } else {
        guard_plugin_path(path)?;
    }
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
    if value > yeban_plugin_host::ara::MAX_LOOP_ITERATIONS {
        return Err(format!(
            "`loopIterations` 须 ≤ {}（收到 {value}）",
            yeban_plugin_host::ara::MAX_LOOP_ITERATIONS
        ));
    }
    Ok(value)
}

/// 渲染一个已绑定会话到 f32 立体声 WAV（原子落盘），返回摘要。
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
    id.iter().map(|byte| format!("{byte:02x}")).collect()
}
