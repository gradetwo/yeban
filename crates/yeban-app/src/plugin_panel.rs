//! 插件与 ARA 面板的**纯 Rust 侧**（GUI 补齐批 2，T-FIX-83）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use yeban_decode::limits::{ara_decode_budget, ara_preflight};
use yeban_decode::{DecodeOptions, decode_path};
use yeban_model::{AssetHash, DeviceDefinition, DeviceKind, EntityId, PluginBinding};
use yeban_plugin_host::ara::{AraClip, AraClipKind, AraPlacement, AraSession};
use yeban_plugin_host::{Host, PluginInstance, PluginKind, PluginState, ScanScope, is_clap_path};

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
        .map_err(|error| crate::trf!("音频文件 `{}` 读不了: {}", error))?
        .len();
    ara_preflight(len, active_bytes).map_err(|error| format!("{error}: {}", path.display()))
}

/// 插件装载的执行口径（T-FIX-338，T-FIX-2005304 / 审计 B7 修订）。
pub const PLUGIN_REGISTRATION_NOTE: &str = "已装载的 VST3 与 CLAP 乐器/效果器均在实时播放中执行（每轨全部已绑定设备）；离线导出与整曲预览按顺序执行已装载的插件链（每轨首台乐器 + 全部非旁通效果器）。";

/// 面板常驻说明（T-FIX-2016612 / 裁决 3697 F-02）：登记说明后附崩溃与
/// 原生代码风险声明。打开「插件与 ARA」面板与语言刷新时，宿主把本函数
/// 结果写入 `plugin_notice` 可见区，故用户在装载第三方插件前即可看到
/// 风险声明（不藏二级菜单、不等崩溃后才出现）；九语随当前语言取译文。
#[must_use]
pub fn plugin_registration_note_in(lang: Language) -> String {
    format!(
        "{} {}",
        plugin_registration_only_note_in(lang),
        plugin_crash_risk_note_in(lang)
    )
}

/// 在 `lang` 下的插件登记说明。中文态直接返回常量；其余八语不得残留中文。
fn plugin_registration_only_note_in(lang: Language) -> &'static str {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => PLUGIN_REGISTRATION_NOTE,
        EnUs => {
            "All loaded VST3 and CLAP instruments/effects execute during live playback (every bound device on each track); offline export and full-song preview run the loaded plugin chain in order (first instrument + all non-bypassed effects per track)."
        }
        FrFr => {
            "Tous les instruments/effets VST3 et CLAP chargés s'exécutent pendant la lecture en direct (chaque appareil lié de chaque piste) ; l'export hors ligne et la prévisualisation complète exécutent la chaîne de plugins chargés dans l'ordre (premier instrument + tous les effets non contournés par piste)."
        }
        EsEs => {
            "Todos los instrumentos/efectos VST3 y CLAP cargados se ejecutan durante la reproducción en directo (cada dispositivo vinculado de cada pista); la exportación sin conexión y la vista previa de toda la canción ejecutan en orden la cadena de plugins cargados (primer instrumento + todos los efectos no puenteados por pista)."
        }
        PtBr => {
            "Todos os instrumentos/efeitos VST3 e CLAP carregados são executados durante a reprodução ao vivo (cada dispositivo vinculado de cada faixa); a exportação offline e a prévia executam a cadeia de plugins carregados em ordem (primeiro instrumento + todos os efeitos não contornados por faixa)."
        }
        JaJp => {
            "読み込まれた VST3 および CLAP の楽器・エフェクトはすべてリアルタイム再生中に実行されます（各トラックのバインド済みデバイスすべて）。オフライン書き出しと曲全体のプレビューでは、読み込まれたプラグインチェーン（各トラック先頭の楽器＋バイパスされていないすべてのエフェクト）を順に実行します。"
        }
        KoKr => {
            "로드된 VST3 및 CLAP 악기/이펙트는 모두 실시간 재생 중에 실행됩니다(트랙마다 바인딩된 모든 디바이스). 오프라인 내보내기와 곡 전체 미리보기에서는 로드된 플러그인 체인(트랙당 첫 번째 악기 + 바이패스되지 않은 모든 이펙트)을 순서대로 실행합니다."
        }
        RuRu => {
            "Все загруженные инструменты/эффекты VST3 и CLAP выполняются при воспроизведении в реальном времени (каждое привязанное устройство на каждой дорожке); при офлайн-экспорте и предпросмотре цепочка загруженных плагинов выполняется по порядку (первый инструмент + все необойдённые эффекты на дорожку)."
        }
        DeDe => {
            "Alle geladenen VST3- und CLAP-Instrumente/-Effekte werden während der Live-Wiedergabe ausgeführt (jedes gebundene Gerät jeder Spur); Offline-Export und Vorschau führen die geladene Plug-in-Kette der Reihe nach aus (erstes Instrument + alle nicht umgangenen Effekte pro Spur)."
        }
    }
}

/// 插件崩溃与原生代码执行风险声明（T-FIX-339 / 审计 E6 修订；T-FIX-2017503 按审计 535 Q-2
/// 改为子进程隔离口径）：用户可见提示的**唯一**文本来源。
pub const PLUGIN_CRASH_RISK_NOTE: &str = "VST3 的扫描与离线渲染在探针可用时隔离子进程里跑：崩溃或超时只终止子进程，渲染响亮失败、不回退进程内；探针缺失（未部署、被隔离或路径失效）时扫描退回应用进程内，面板状态行会明说这一点。实时侧 VST3 效果器走独立子进程（含 Windows Win32 共享内存隔离，崩溃或超时旁通该轨并提示），VST3 乐器与 CLAP 乐器/效果器在进程内或探针可用时隔离子进程执行，CLAP 的扫描在进程内加载模块；面板的装载验证本身在应用进程内加载模块（VST3 装载前只预检探针二进制在场，CLAP 装载走路径门、不做该预检）。加载第三方原生插件等同于以当前用户权限运行任意本地代码，未验证的插件仍有崩溃与安全风险。";

/// 在 `lang` 下的插件崩溃与代码执行风险说明。中文态直接返回常量；其余八语不得残留中文。
#[must_use]
pub fn plugin_crash_risk_note_in(lang: Language) -> &'static str {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => PLUGIN_CRASH_RISK_NOTE,
        EnUs => {
            "When the probe is available, VST3 scanning and offline rendering run in an isolated subprocess: a crash or timeout only terminates the subprocess, the render fails loudly and never falls back in-process; when the probe is missing (not deployed, quarantined, or its path no longer valid) scanning falls back to the app process and the panel status line says so. On the live side VST3 effects run in a dedicated subprocess (including Windows Win32 shared-memory isolation; a crash or timeout bypasses that track with a notice); VST3 instruments and CLAP instruments/effects run in-process or isolated when supported, and CLAP scanning loads the module in-process; the panel's own load verification still loads the module in the app process (VST3 only preflights that the probe binary exists first, CLAP loads go through the path gate with no such preflight). Loading a third-party native plugin is equivalent to running arbitrary native code with your user privileges, and an unverified plugin still carries crash and security risks."
        }
        FrFr => {
            "Lorsque la sonde est disponible, l'analyse et le rendu hors ligne des VST3 s'exécutent dans un sous-processus isolé : un plantage ou un dépassement ne termine que ce sous-processus, le rendu échoue bruyamment et ne retombe jamais dans le processus principal ; lorsque la sonde manque (non déployée, mise en quarantaine ou chemin invalide), l'analyse retombe dans le processus de l'application et la ligne d'état du panneau le dit. Côté direct, les effets VST3 tournent dans un sous-processus dédié (y compris l'isolation par mémoire partagée Win32 sous Windows ; un plantage ou un dépassement contourne cette piste avec un avertissement) ; les instruments VST3 et les instruments/effets CLAP tournent dans le processus principal ou isolés selon le support, et l'analyse CLAP charge le module dans le processus principal ; la vérification de chargement du panneau charge elle-même le module dans le processus de l'application (pour un VST3, seul le précontrôle de présence du binaire sonde a lieu avant, un chargement CLAP passe par la porte de chemin sans ce précontrôle). Charger un plugin natif tiers revient à exécuter du code natif arbitraire avec vos privilèges utilisateur, et un plugin non vérifié présente toujours des risques de plantage et de sécurité."
        }
        EsEs => {
            "Con la sonda disponible, el escaneo y el render sin conexión de VST3 corren en un subproceso aislado: un fallo o un tiempo de espera agotado solo termina ese subproceso, el render falla de forma ruidosa y nunca vuelve al proceso principal; si la sonda falta (no desplegada, en cuarentena o con ruta inválida), el escaneo vuelve al proceso de la aplicación y la línea de estado del panel lo indica. En directo los efectos VST3 corren en un subproceso propio (incluido el aislamiento por memoria compartida Win32 en Windows; un fallo o un tiempo agotado puentea esa pista con aviso); los instrumentos VST3 y los instrumentos/efectos CLAP se ejecutan en el proceso principal o aislados cuando está soportado, y el escaneo de CLAP carga el módulo en el proceso principal; la verificación de carga del panel carga el módulo en el proceso de la aplicación (en VST3 solo se comprueba antes que exista el binario sonda, y una carga CLAP pasa por la puerta de ruta sin esa comprobación). Cargar un plugin nativo de terceros equivale a ejecutar código nativo arbitrario con tus privilegios de usuario, y un plugin no verificado sigue implicando riesgos de bloqueo y de seguridad."
        }
        PtBr => {
            "Com a sonda disponível, a verificação e o render offline de VST3 rodam num subprocesso isolado: uma queda ou estouro de tempo só encerra esse subprocesso, o render falha de forma ruidosa e nunca volta ao processo principal; se a sonda faltar (não implantada, em quarentena ou com caminho inválido), a varredura volta ao processo do aplicativo e a linha de estado do painel diz isso. No lado ao vivo, os efeitos VST3 têm subprocesso próprio (incluindo isolamento por memória compartilhada Win32 no Windows; queda ou estouro contorna essa faixa com aviso); instrumentos VST3 e instrumentos/efeitos CLAP rodam no processo principal ou isolados quando suportado, e a varredura de CLAP carrega o módulo no processo principal; a verificação de carregamento do painel carrega o módulo no processo do aplicativo (no VST3 só se pré-verifica que o binário sonda existe, e um carregamento CLAP passa pelo portão de caminho sem essa pré-verificação). Carregar um plugin nativo de terceiros equivale a executar código nativo arbitrário com seus privilégios de usuário, e um plugin não verificado ainda traz riscos de travamento e de segurança."
        }
        JaJp => {
            "VST3 のスキャンとオフライン書き出しは、プローブが使えるときは隔離サブプロセスで動きます。クラッシュやタイムアウトで終わるのはそのサブプロセスだけで、書き出しは明確に失敗し、プロセス内へは戻りません。プローブが見つからない場合（未配置・隔離・パス無効）はスキャンがアプリ本体のプロセス内に戻り、パネルの状態行がその旨を示します。リアルタイム側では VST3 エフェクトが専用サブプロセスで動きます（Windows の Win32 共有メモリ隔離を含み、クラッシュやタイムアウトはそのトラックをバイパスして通知）。VST3 楽器と CLAP 楽器・エフェクトは対応時に隔離、またはプロセス内で実行され、CLAP のスキャンはプロセス内でモジュールを読み込みます。パネルの読み込み検証自体もアプリのプロセス内でモジュールを読み込みます（VST3 は読み込み前にプローブ実行ファイルの存在を確認し、CLAP の読み込みはパス門を通ります）。サードパーティ製ネイティブプラグインの読み込みは、現在のユーザー権限で任意のネイティブコードを実行することと同等であり、未検証のプラグインには依然としてクラッシュとセキュリティのリスクがあります。"
        }
        KoKr => {
            "VST3의 스캔과 오프라인 렌더는 프로브를 쓸 수 있을 때 격리된 서브프로세스에서 돌아갑니다. 크래시나 시간 초과는 그 서브프로세스만 종료하고, 렌더는 분명하게 실패하며 프로세스 안으로 되돌아가지 않습니다. 프로브가 없으면(미배포·격리·경로 무효) 스캔이 앱 프로세스 안으로 돌아가고 패널 상태 줄이 그 사실을 알립니다. 실시간 쪽에서는 VST3 이펙트가 전용 서브프로세스로 동작하며(Windows Win32 공유 메모리 격리 포함, 크래시나 시간 초과는 그 트랙을 바이패스하고 알림), VST3 악기와 CLAP 악기/이펙트는 지원 시 격리 또는 프로세스 안에서 실행되고 CLAP 스캔은 프로세스 안에서 모듈을 읽어 들입니다. 패널의 로드 검증 자체도 앱 프로세스 안에서 모듈을 읽어 들입니다(VST3는 로드 전에 프로브 실행 파일 존재를 먼저 확인하고, CLAP 로드는 경로 게이트를 거칩니다). 타사 네이티브 플러그인을 로드하는 것은 현재 사용자 권한으로 임의의 네이티브 코드를 실행하는 것과 같으며, 검증되지 않은 플러그인은 여전히 충돌과 보안 위험을 안고 있습니다."
        }
        RuRu => {
            "Когда зонд доступен, сканирование и офлайн-рендер VST3 идут в изолированном подпроцессе: сбой или таймаут завершает только этот подпроцесс, рендер громко падает и никогда не возвращается в основной процесс; если зонд отсутствует (не развёрнут, изолирован антивирусом или путь недействителен), сканирование возвращается в процесс приложения, и строка состояния панели об этом сообщает. В реальном времени эффекты VST3 работают в отдельном подпроцессе (включая изоляцию через разделяемую память Win32 в Windows; сбой или таймаут обходит эту дорожку с уведомлением); инструменты VST3 и инструменты/эффекты CLAP исполняются в изоляции при поддержке или в основном процессе, а сканирование CLAP загружает модуль в основном процессе; сама проверочная загрузка панели тоже грузит модуль в процессе приложения (для VST3 заранее проверяется наличие бинарника-зонда, а загрузка CLAP идёт через путевой шлюз). Загрузка стороннего нативного плагина равносильна выполнению произвольного нативного кода с правами текущего пользователя, и непроверенный плагин по-прежнему несёт риск сбоя и угрозу безопасности."
        }
        DeDe => {
            "Wenn die Probe verfügbar ist, laufen Scannen und Offline-Rendern von VST3 in einem isolierten Unterprozess: Ein Absturz oder Timeout beendet nur diesen Unterprozess, das Rendern schlägt deutlich fehl und fällt nie in den Hauptprozess zurück; fehlt die Probe (nicht ausgeliefert, in Quarantäne oder Pfad ungültig), fällt das Scannen in den Prozess der Anwendung zurück, und die Statuszeile des Panels sagt das. Live laufen VST3-Effekte in einem eigenen Unterprozess (einschließlich Win32-Shared-Memory-Isolation unter Windows; Absturz oder Timeout umgeht diese Spur mit Hinweis); VST3-Instrumente und CLAP-Instrumente/-Effekte laufen bei Unterstützung isoliert oder im Hauptprozess, und das CLAP-Scannen lädt das Modul im Hauptprozess; die Ladeverifikation des Panels lädt das Modul ebenfalls im Prozess der Anwendung (bei VST3 wird vorher geprüft, ob die Probe-Binärdatei vorhanden ist; ein CLAP-Laden geht durch das Pfad-Gate). Das Laden eines nativen Drittanbieter-Plug-ins ist gleichbedeutend mit dem Ausführen beliebigen nativen Codes mit Ihren Benutzerrechten; ein ungeprüftes Plug-in birgt weiterhin Absturz- und Sicherheitsrisiken."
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
    /// T-FIX-2020116：刚点「启用」、重扫结果还没回来。此时 usable/error
    /// 尚无新结论，状态只能显中性「扫描中…」，不得落入失败分支伪造
    /// 「没有失败原因」。扫描结果整体替换行后本标志随新行消失。
    pub pending_rescan: bool,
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

    /// 启用/禁用切换后的即时行状态（重扫完成前先行投影，T-FIX-2020116）。
    /// 禁用即时显已禁用；启用进入待重扫中性态，等扫描结果整体替换本行，
    /// 不得在窗口内伪造失败。真失败由扫描结果行带 error 原文呈现。
    pub fn apply_toggle(&mut self, want_disabled: bool) {
        self.disabled = want_disabled;
        self.usable = false;
        self.error = None;
        self.pending_rescan = !want_disabled;
        if want_disabled && self.class_id.is_empty() {
            self.class_name.clear();
            self.vendor.clear();
            self.kind = "unknown".to_owned();
        }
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
        if self.disabled {
            return crate::l9!(lang => "已禁用"; "Disabled"; "Désactivé"; "Desactivado"; "Desativado"; "無効"; "비활성화됨"; "Отключено"; "Deaktiviert")
            .to_owned();
        }
        if self.pending_rescan {
            return crate::l9!(lang => "扫描中…"; "Scanning…"; "Analyse…"; "Escaneando…"; "Escaneando…"; "スキャン中…"; "스캔 중…"; "Сканирование…"; "Scannen…")
            .to_owned();
        }
        if self.usable {
            return crate::l9!(lang => "可用"; "Available"; "Disponible"; "Disponible"; "Disponível"; "利用可能"; "사용 가능"; "Доступно"; "Verfügbar")
            .to_owned();
        }
        if self.skipped {
            // T-FIX-2021451：宿主给的跳过原因是中文源串，非中文界面以它为
            // msgid 查词表，不得原样残留；其它错误原文照旧保留。
            let reason = match self.error.as_deref() {
                Some(yeban_plugin_host::NON_COMPONENT_SKIP_REASON) => {
                    crate::i18n::tr_in(lang, yeban_plugin_host::NON_COMPONENT_SKIP_REASON)
                }
                Some(other) => other.to_owned(),
                None => crate::l9!(lang => "控制器／兼容类（VST3 正常现象）"; "Controller/compat class (normal for VST3)"; "Classe contrôleur/compatibilité (cas normal pour VST3)"; "Clase controlador/compatibilidad (normal en VST3)"; "Classe controlador/compatibilidade (normal no VST3)"; "コントローラー／互換クラス（VST3 では正常）"; "컨트롤러／호환 클래스(VST3에서는 정상)"; "Класс контроллера/совместимости (норма для VST3)"; "Controller-/Kompatibilitätsklasse (bei VST3 normal)").to_owned(),
            };
            let prefix = crate::l9!(lang => "跳过"; "Skipped"; "Ignoré"; "Omitido"; "Ignorado"; "スキップ"; "건너뜀"; "Пропущено"; "Übersprungen");
            return format!("{prefix}: {reason}");
        }
        let reason = self.error.as_deref().unwrap_or(crate::l9!(lang => "没有失败原因（探针未给出）"; "No failure reason (probe did not provide one)"; "Aucune raison d'échec (le sondeur n'en a pas fourni)"; "Sin motivo de fallo (la sonda no lo proporcionó)"; "Sem motivo de falha (a sonda não forneceu)"; "失敗理由なし（プローブが提供しませんでした）"; "실패 이유 없음(프로브가 제공하지 않음)"; "Причина сбоя не указана (зонд не предоставил)"; "Kein Fehlergrund (Probe hat keinen geliefert)"));
        let prefix = crate::l9!(lang => "失败"; "Failed"; "Échec"; "Error"; "Falha"; "失敗"; "실패"; "Ошибка"; "Fehler");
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
    /// GUI 额外目录里**存在但读不进去**（无权限等）的路径（T-FIX-2019356 / 审计 098 F1）：
    /// 以前 `!is_dir()` 把这类目录也标成「不存在」，误导用户去删一个其实在的目录。
    pub unreadable_roots: Vec<std::path::PathBuf>,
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
        let pending = rows.iter().filter(|row| row.pending_rescan).count();
        let failed = rows
            .len()
            .saturating_sub(usable + skipped + disabled + pending);
        Self {
            rows,
            usable,
            failed,
            skipped,
            disabled,
            scope,
            missing_roots: Vec::new(),
            unreadable_roots: Vec::new(),
        }
    }

    /// 面板扫描状态行：总数、可用、失败与跳过口径一句话说清；
    #[must_use]
    pub fn status_text(&self) -> String {
        self.status_text_in(crate::host::current_language())
    }

    /// 在 `lang` 下的面板扫描状态行（T-FIX-2016392：裁决 3424 G1 本地化）。
    /// 九语译文以手册 ch07:55 括号内译文为准；ja/ko 缺失目录后缀为本单新写译文。
    #[must_use]
    pub fn status_text_in(&self, lang: Language) -> String {
        let total = self.rows.len();
        let base = if self.disabled > 0 {
            crate::l9!(lang;
                format!("扫描 {total} 个类：{usable} 可用，{failed} 失败，{skipped} 跳过（控制器／兼容类），{disabled} 已禁用", usable = self.usable, failed = self.failed, skipped = self.skipped, disabled = self.disabled);
                format!("Scanned {total} classes: {usable} usable, {failed} failed, {skipped} skipped (controller/compat classes), {disabled} disabled", usable = self.usable, failed = self.failed, skipped = self.skipped, disabled = self.disabled);
                format!("{total} classes scannées : {usable} utilisables, {failed} en échec, {skipped} ignorées, {disabled} désactivées", usable = self.usable, failed = self.failed, skipped = self.skipped, disabled = self.disabled);
                format!("{total} clases escaneadas: {usable} utilizables, {failed} fallidas, {skipped} omitidas, {disabled} desactivadas", usable = self.usable, failed = self.failed, skipped = self.skipped, disabled = self.disabled);
                format!("{total} classes escaneadas: {usable} utilizáveis, {failed} com falha, {skipped} ignoradas, {disabled} desativadas", usable = self.usable, failed = self.failed, skipped = self.skipped, disabled = self.disabled);
                format!("{total} クラスをスキャン：{usable} 使用可能、{failed} 失敗、{skipped} スキップ、{disabled} 無効化", usable = self.usable, failed = self.failed, skipped = self.skipped, disabled = self.disabled);
                format!("{total}개 클래스 스캔: {usable}개 사용 가능, {failed}개 실패, {skipped}개 건너뜀, {disabled}개 비활성화", usable = self.usable, failed = self.failed, skipped = self.skipped, disabled = self.disabled);
                format!("Отсканировано классов: {total}, доступно: {usable}, сбой: {failed}, пропущено: {skipped}, отключено: {disabled}", usable = self.usable, failed = self.failed, skipped = self.skipped, disabled = self.disabled);
                format!("{total} Klassen gescannt: {usable} nutzbar, {failed} fehlgeschlagen, {skipped} übersprungen, {disabled} deaktiviert", usable = self.usable, failed = self.failed, skipped = self.skipped, disabled = self.disabled))
        } else if self.skipped == 0 {
            crate::l9!(lang;
                format!("扫描 {total} 个类：{usable} 可用，{failed} 失败", usable = self.usable, failed = self.failed);
                format!("Scanned {total} classes: {usable} usable, {failed} failed", usable = self.usable, failed = self.failed);
                format!("{total} classes scannées : {usable} utilisables, {failed} en échec", usable = self.usable, failed = self.failed);
                format!("{total} clases escaneadas: {usable} utilizables, {failed} fallidas", usable = self.usable, failed = self.failed);
                format!("{total} classes escaneadas: {usable} utilizáveis, {failed} com falha", usable = self.usable, failed = self.failed);
                format!("{total} クラスをスキャン：{usable} 使用可能、{failed} 失敗", usable = self.usable, failed = self.failed);
                format!("{total}개 클래스 스캔: {usable}개 사용 가능, {failed}개 실패", usable = self.usable, failed = self.failed);
                format!("Отсканировано классов: {total}, доступно: {usable}, сбой: {failed}", usable = self.usable, failed = self.failed);
                format!("{total} Klassen gescannt: {usable} nutzbar, {failed} fehlgeschlagen", usable = self.usable, failed = self.failed))
        } else {
            crate::l9!(lang;
                format!("扫描 {total} 个类：{usable} 可用，{failed} 失败，{skipped} 跳过（控制器／兼容类）", usable = self.usable, failed = self.failed, skipped = self.skipped);
                format!("Scanned {total} classes: {usable} usable, {failed} failed, {skipped} skipped (controller/compat classes)", usable = self.usable, failed = self.failed, skipped = self.skipped);
                format!("{total} classes scannées : {usable} utilisables, {failed} en échec, {skipped} ignorées", usable = self.usable, failed = self.failed, skipped = self.skipped);
                format!("{total} clases escaneadas: {usable} utilizables, {failed} fallidas, {skipped} omitidas", usable = self.usable, failed = self.failed, skipped = self.skipped);
                format!("{total} classes escaneadas: {usable} utilizáveis, {failed} com falha, {skipped} ignoradas", usable = self.usable, failed = self.failed, skipped = self.skipped);
                format!("{total} クラスをスキャン：{usable} 使用可能、{failed} 失敗、{skipped} スキップ", usable = self.usable, failed = self.failed, skipped = self.skipped);
                format!("{total}개 클래스 스캔: {usable}개 사용 가능, {failed}개 실패, {skipped}개 건너뜀", usable = self.usable, failed = self.failed, skipped = self.skipped);
                format!("Отсканировано классов: {total}, доступно: {usable}, сбой: {failed}, пропущено: {skipped}", usable = self.usable, failed = self.failed, skipped = self.skipped);
                format!("{total} Klassen gescannt: {usable} nutzbar, {failed} fehlgeschlagen, {skipped} übersprungen", usable = self.usable, failed = self.failed, skipped = self.skipped))
        };
        let mut text = if self.missing_roots.is_empty() {
            base
        } else {
            let paths = self
                .missing_roots
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join("、");
            let missing = self.missing_roots.len();
            crate::l9!(lang;
                format!("{base}。{missing} 个额外扫描目录不存在，已跳过：{paths}");
                format!("{base}. {missing} extra scan directories do not exist, skipped: {paths}");
                format!("{base}. {missing} répertoires de scan supplémentaires n'existent pas, ignorés : {paths}");
                format!("{base}. {missing} directorios extra de escaneo no existen, omitidos: {paths}");
                format!("{base}. {missing} diretórios extras de escaneamento não existem, ignorados: {paths}");
                format!("{base}。追加スキャンディレクトリ{missing}件が存在しないためスキップしました：{paths}");
                format!("{base}. 추가 스캔 디렉터리 {missing}개가 존재하지 않아 건너뛰었습니다: {paths}");
                format!("{base}. {missing} дополнительных каталогов сканирования не существует, пропущено: {paths}");
                format!("{base}. {missing} zusätzliche Scan-Verzeichnisse existieren nicht, übersprungen: {paths}"))
        };
        if !self.unreadable_roots.is_empty() {
            let paths = self
                .unreadable_roots
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let count = self.unreadable_roots.len();
            text = crate::l9!(lang;
                format!("{text}。{count} 个额外扫描目录无权限读取，已跳过：{paths}");
                format!("{text}. {count} extra scan directories are not readable (permission denied), skipped: {paths}");
                format!("{text}. {count} répertoires de scan supplémentaires sont illisibles (permission refusée), ignorés : {paths}");
                format!("{text}. {count} directorios extra de escaneo no son legibles (permiso denegado), omitidos: {paths}");
                format!("{text}. {count} diretórios extras de escaneamento não são legíveis (permissão negada), ignorados: {paths}");
                format!("{text}。追加スキャンディレクトリ{count}件は読み取り権限がなくスキップしました：{paths}");
                format!("{text}. 추가 스캔 디렉터리 {count}개는 읽기 권한이 없어 건너뛰었습니다: {paths}");
                format!("{text}. {count} дополнительных каталогов сканирования недоступны для чтения (нет прав), пропущено: {paths}");
                format!("{text}. {count} zusätzliche Scan-Verzeichnisse sind nicht lesbar (Zugriff verweigert), übersprungen: {paths}"));
        }
        if let Some(gap) = &self.scope.probe_gap {
            let detail = gap.detail();
            text = crate::l9!(lang;
                format!("{text}。插件探测子进程不可用（{detail}），本次扫描退回应用进程内执行，插件崩溃会带崩应用。");
                format!("{text}. The plugin probe subprocess is unavailable ({detail}); this scan ran inside the app process, so a plugin crash takes the app down.");
                format!("{text}. Le sous-processus sonde de plugins est indisponible ({detail}) ; cette analyse s'est exécutée dans le processus de l'application, un plantage de plugin emporte l'application.");
                format!("{text}. El subproceso sonda de plugins no está disponible ({detail}); este escaneo se ejecutó en el proceso de la aplicación, así que un fallo de plugin tumba la aplicación.");
                format!("{text}. O subprocesso sonda de plugins não está disponível ({detail}); esta varredura rodou no processo do aplicativo, então uma queda de plugin derruba o aplicativo.");
                format!("{text}。プラグイン探査サブプロセスが使えないため（{detail}）、今回のスキャンはアプリ本体のプロセス内で実行されました。プラグインが落ちるとアプリも落ちます。");
                format!("{text}. 플러그인 프로브 서브프로세스를 쓸 수 없어({detail}) 이번 스캔은 앱 프로세스 안에서 실행되었고, 플러그인이 죽으면 앱도 함께 죽습니다.");
                format!("{text}. Подпроцесс-зонд плагинов недоступен ({detail}); это сканирование шло в процессе приложения, поэтому падение плагина уронит приложение.");
                format!("{text}. Der Plugin-Probe-Unterprozess ist nicht verfügbar ({detail}); dieser Scan lief im Prozess der Anwendung, ein Plugin-Absturz reißt die Anwendung mit."));
        }
        text
    }
}

/// 0 个候选时的**响亮提示**（T-FIX-2019264 / 裁决 4779 F2）：面板扫描只读平台
/// 标准根与「额外扫描目录」，既不读 `YEBAN_VST3_PATHS`，也不接受 MCP 的 `paths`
/// 实参（`yeban_scan_plugins` 按 `vst3GuiOnly` 硬禁用），所以扫描指引必须落在
/// 「额外扫描目录」上；装载门槛另说一步（审计 098 F3 / T-FIX-2019356）：扫到但
/// 装载被拒的插件，其目录仍要进 `YEBAN_VST3_PATHS` 才能装载。整串按 `lang`
/// 本地化，不再硬拼中文。
#[must_use]
pub fn zero_result_hint_in(scope: &ScanScope, lang: Language) -> Option<String> {
    if scope.candidates != 0 {
        return None;
    }
    let roots = if scope.roots.is_empty() {
        crate::i18n::tr_in(lang, "（调用方未给出扫描根）")
    } else {
        scope
            .roots
            .iter()
            .map(|root| root.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut hint = crate::i18n::trf_in(
        lang,
        "VST3 扫描 0 个候选：扫描根 {} 个，存在 {} 个，实际遍历 {} 个目录，解析出 {} 个候选。扫描范围: {}。已递归标准根下的厂商子目录（不进入 .vst3 包内部）；若插件不在上述目录，请在「插件与 ARA」面板的「额外扫描目录」里填上其所在目录后重新扫描（扫描只读标准根与「额外扫描目录」）。",
        &[
            scope.roots.len().to_string(),
            scope.existing_roots.len().to_string(),
            scope.visited_dirs.to_string(),
            scope.candidates.to_string(),
            roots,
        ],
    );
    hint.push(' ');
    hint.push_str(&crate::i18n::tr_in(
        lang,
        "若插件已被扫到、但装载时被拒（不在允许根内），再把其目录加入环境变量 YEBAN_VST3_PATHS 后重启应用。",
    ));
    if scope.unresolved_bundles != 0 {
        hint.push(' ');
        hint.push_str(&crate::i18n::trf_in(
            lang,
            "另有 {} 个 .vst3 包无当前平台/架构库。",
            &[scope.unresolved_bundles.to_string()],
        ));
    }
    if scope.depth_limited {
        hint.push(' ');
        hint.push_str(&crate::i18n::trf_in(
            lang,
            "递归已到深度上限 {}，更深目录未扫描。",
            &[scope.depth_limit.to_string()],
        ));
    }
    Some(hint)
}

/// T-FIX-2004126：把失败行稳定置顶，保证损坏插件的失败行在扫描结束后第一屏可见。
pub fn prioritize_failed_rows(rows: &mut [PluginRow]) {
    rows.sort_by_key(|row| row.usable || row.skipped || row.disabled || row.pending_rescan);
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
                out[index].error = Some(crate::trf!(
                    "{}（同一 bundle 外层条目累计 {} 条）",
                    base,
                    next
                ));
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
                out[index].error = Some(crate::trf!("{}（同类失败累计 {} 次）", base, next));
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
                action: "序列化插件失败台账".into(),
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

/// GUI 额外扫描目录的三种状态（T-FIX-2019356 / 审计 098 F1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraRootState {
    /// 存在且是目录。
    Usable,
    /// 不存在（或存在但不是目录）。
    Missing,
    /// 存在但读不进去（无权限等）。
    Unreadable,
}

/// 判定一个额外扫描目录：`!is_dir()` 会把「无权限」误报成「不存在」。
///
/// `metadata` 只证明它是目录（读权限不足也能 stat 成功），所以真判可用性要试读一次目录：
/// `read_dir` 成功＝可用，`NotFound`＝不存在（或竞态删除），其余（含 `PermissionDenied`）＝读不了。
#[must_use]
pub fn classify_extra_root(root: &Path) -> ExtraRootState {
    match std::fs::metadata(root) {
        Ok(meta) if meta.is_dir() => match std::fs::read_dir(root) {
            Ok(_) => ExtraRootState::Usable,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => ExtraRootState::Missing,
            Err(_) => ExtraRootState::Unreadable,
        },
        Ok(_) => ExtraRootState::Missing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ExtraRootState::Missing,
        Err(_) => ExtraRootState::Unreadable,
    }
}

/// 扫描本机插件；`extra_paths` 是 GUI 的“额外目录”文本，多个用 `;` 分隔。
#[must_use]
pub fn scan(extra_paths: &str) -> ScanReport {
    let mut extra_roots: Vec<PathBuf> = Vec::new();
    for piece in extra_paths.split(';') {
        let trimmed = piece.trim();
        if !trimmed.is_empty() {
            extra_roots.push(PathBuf::from(trimmed));
        }
    }
    // VST3 与 CLAP 各扫各的根（裁决4786）：额外目录两边都算，
    // 但 CLAP 默认根不再喂 VST3 扫描器、VST3 默认根不再喂 CLAP 扫描器。
    let mut vst3_paths = Host::default_search_paths();
    vst3_paths.extend(extra_roots.iter().cloned());
    let mut clap_paths = Host::default_clap_search_paths();
    clap_paths.extend(extra_roots.iter().cloned());
    let blacklist = settings::plugin_status();
    let report = scan_paths_with_blacklist(&vst3_paths, &clap_paths, &blacklist);
    let mut missing_roots: Vec<PathBuf> = Vec::new();
    let mut unreadable_roots: Vec<PathBuf> = Vec::new();
    for root in &extra_roots {
        match classify_extra_root(root) {
            ExtraRootState::Usable => {}
            ExtraRootState::Missing => missing_roots.push(root.clone()),
            ExtraRootState::Unreadable => {
                eprintln!(
                    "PLUGIN-SCAN state=extra-root-unreadable path={}",
                    root.display()
                );
                unreadable_roots.push(root.clone());
            }
        }
    }
    let deduped_rows = dedup_rows_by_class_id(report.rows.clone());
    let ledger_path = failure_ledger_path();
    let updated = PluginFailureLedger::load(&ledger_path).updated_from(&deduped_rows);
    if let Err(error) = updated.save(&ledger_path) {
        eprintln!("PLUGIN-FAILURE-LEDGER state=save-failed error={error}");
    }
    let mut result = ScanReport::from_rows(deduped_rows, report.scope);
    result.missing_roots = missing_roots;
    result.unreadable_roots = unreadable_roots;
    result
}

/// 某条类级记录是否命中一个具体类（T-FIX-2002209；纯函数）。
/// 路径按插件路径身份键比较（T-FIX-2019760）：Windows 多写法同键，
/// 类标识大小写不敏感口径不变；空路径永不命中。
fn class_is_disabled(blacklist: &[PluginStatusEntry], path: &str, class_id: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let key = yeban_plugin_host::plugin_path_key(path, cfg!(windows));
    blacklist.iter().any(|entry| {
        entry.disabled
            && !entry.path.is_empty()
            && yeban_plugin_host::plugin_path_key(&entry.path, cfg!(windows)) == key
            && !entry.class_id.is_empty()
            && entry.class_id.eq_ignore_ascii_case(class_id)
    })
}

/// 同路径是否有类级禁用（模块级失败行要让位给合成禁用行）。
fn any_class_disabled_on_path(blacklist: &[PluginStatusEntry], path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let key = yeban_plugin_host::plugin_path_key(path, cfg!(windows));
    blacklist.iter().any(|entry| {
        entry.disabled
            && !entry.class_id.is_empty()
            && !entry.path.is_empty()
            && yeban_plugin_host::plugin_path_key(&entry.path, cfg!(windows)) == key
    })
}

/// 禁用登记路径是否落在本次扫描根内（T-FIX-2021388）。
///
/// 禁用登记本身长期保留（根恢复时仍生效），但合成的 Disabled 行是
/// 「本次扫描结果」，只能在登记路径属于当前扫描根时出现：用户清空
/// Extra scan directories 后重扫，根外登记不得再冒充扫描结果残留
/// 行与计数。先按路径身份键做字面包含（登记路径本就由扫描按根
/// 字面拼出，分隔符多写法同键）；字面不命中时再试规范化包含，
/// 覆盖根以符号链接或 `..` 等异写形式给出、而登记路径为实路径
/// 的情形。空路径永不命中。
fn path_under_scan_roots(path: &str, roots: &[PathBuf]) -> bool {
    if path.is_empty() {
        return false;
    }
    let key = yeban_plugin_host::plugin_path_key(path, cfg!(windows));
    let lexical = roots.iter().any(|root| {
        let root_key = yeban_plugin_host::plugin_path_key(&root.to_string_lossy(), cfg!(windows));
        !root_key.is_empty()
            && (key == root_key
                || key
                    .strip_prefix(&root_key)
                    .is_some_and(|rest| rest.starts_with('/'))
                || (root_key.ends_with('/') && key.starts_with(&root_key)))
    });
    if lexical {
        return true;
    }
    let Ok(canonical) = Path::new(path).canonicalize() else {
        return false;
    };
    roots.iter().any(|root| {
        root.canonicalize()
            .is_ok_and(|canonical_root| canonical.starts_with(&canonical_root))
    })
}

/// 扫描给定路径并应用插件禁用表（T-FIX-2002209）。
fn scan_paths_with_blacklist(
    vst3_paths: &[PathBuf],
    clap_paths: &[PathBuf],
    blacklist: &[PluginStatusEntry],
) -> ScanReport {
    let skip_paths: Vec<String> = blacklist
        .iter()
        .filter(|entry| entry.disabled && entry.class_id.is_empty())
        .map(|entry| entry.path.clone())
        .collect();
    let (mut descriptors, scope) = Host::scan_with_scope_skipping(vst3_paths, &skip_paths);
    descriptors.extend(Host::scan_clap_skipping(clap_paths, &skip_paths));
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
                pending_rescan: false,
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
                pending_rescan: false,
            });
        }
    }
    let mut disabled_outside_roots = 0_usize;
    for entry in blacklist.iter().filter(|entry| entry.disabled) {
        // T-FIX-2021388：根已移除的禁用登记只保留在设置里，不进本次
        // 扫描结果；否则清空额外目录重扫仍残留 Disabled 行与计数，
        // 选中项也继续指着已删除的扫描根。根恢复后本行自动回来，
        // 重新启用仍从该行切换，不受影响。
        if !path_under_scan_roots(&entry.path, vst3_paths)
            && !path_under_scan_roots(&entry.path, clap_paths)
        {
            disabled_outside_roots += 1;
            continue;
        }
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
            pending_rescan: false,
        });
    }
    if disabled_outside_roots > 0 {
        eprintln!(
            "PLUGIN-SCAN state=disabled-outside-scan-roots count={disabled_outside_roots} \
             note=registry retained, rows omitted until a scan root covers them again"
        );
    }
    ScanReport::from_rows(rows, scope)
}

/// 解析 GUI「额外扫描目录」文本（多个用 `;` 分隔，忽略空项；与 `scan` 同一口径）。
#[must_use]
pub fn parse_extra_scan_paths(extra_paths: &str) -> Vec<std::path::PathBuf> {
    extra_paths
        .split(';')
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .map(std::path::PathBuf::from)
        .collect()
}

/// 插件路径准入门：与 MCP `guard_plugin_path` 同一条 [`Host::validate_plugin_path`]。
pub fn guard_plugin_path(path: &str) -> Result<(), String> {
    Host::validate_plugin_path(path)
        .map(|_| ())
        .map_err(|error| crate::trf!("插件路径校验失败，拒绝加载: {}", error))
}

/// 带 GUI 额外扫描目录的路径准入门：扫描能见到的额外目录同样可装载。
pub fn guard_plugin_path_with_extra_roots(
    path: &str,
    extra_roots: &[PathBuf],
) -> Result<(), String> {
    Host::validate_plugin_path_with_extra_roots(path, extra_roots)
        .map(|_| ())
        .map_err(|error| crate::trf!("插件路径校验失败，拒绝加载: {}", error))
}

/// CLAP 选择入口的路径门：保留扩展名、存在性、文件类型与规范化检查，
fn guard_clap_path(path: &str) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err(crate::tr!("CLAP 插件路径为空：请选择一个 .clap 文件"));
    }
    let candidate = Path::new(path);
    let is_clap = is_clap_path(candidate);
    if !is_clap {
        return Err(crate::trf!("不是 .clap 文件: {}", path));
    }
    if !candidate.is_file() {
        return Err(crate::trf!("CLAP 插件路径不存在或不是文件: {}", path));
    }
    candidate
        .canonicalize()
        .map(|_| ())
        .map_err(|error| crate::trf!("CLAP 插件路径规范化失败（{}）: {}", path, error))
}

/// JSFX 选择入口的路径门（GUI 专用；MCP 不接 VST3，见 T-FIX-362 的关单裁决）。
pub fn guard_jsfx_path(path: &str) -> Result<String, String> {
    if path.trim().is_empty() {
        return Err(crate::tr!("JSFX 路径为空：请选择一个 .jsfx 文件"));
    }
    let candidate = Path::new(path);
    if !candidate.exists() {
        return Err(crate::trf!("JSFX 文件不存在: {}", path));
    }
    if !candidate.is_file() {
        return Err(crate::trf!("JSFX 路径不是文件: {}", path));
    }
    let is_jsfx = candidate
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("jsfx"));
    if !is_jsfx {
        return Err(crate::trf!("不是 .jsfx 文件: {}", path));
    }
    std::fs::canonicalize(candidate)
        .map(|absolute| absolute.to_string_lossy().into_owned())
        .map_err(|error| crate::trf!("JSFX 路径规范化失败: {}", error))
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
    load_device_with_jsfx_and_extra_roots(path, class, kind, jsfx_path, &[])
}

/// 与 [`load_device_with_jsfx`] 相同，但允许 GUI 额外扫描目录中的插件通过路径门。
pub fn load_device_with_jsfx_and_extra_roots(
    path: &str,
    class: Option<&str>,
    kind: &str,
    jsfx_path: &str,
    extra_roots: &[PathBuf],
) -> Result<DeviceDefinition, String> {
    let is_clap = is_clap_path(std::path::Path::new(path));
    if is_clap {
        guard_clap_path(path)?;
    } else {
        guard_plugin_path_with_extra_roots(path, extra_roots)?;
    }
    if !is_clap {
        yeban_plugin_host::isolated::isolation_preflight()
            .map_err(|error| crate::trf!("插件装载失败（进程外隔离，未回退进程内）: {}", error))?;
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
            Host::load(path, class).map_err(|error| crate::trf!("插件验证加载失败: {}", error))?,
            DeviceKind::ExternalInstrument,
        ),
        "effect" => (
            Host::load_effect(path, class)
                .map_err(|error| crate::trf!("插件验证加载失败: {}", error))?,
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
        .map_err(|error| crate::trf!("ysfx 注入 JSFX 失败（{}）: {}", absolute_jsfx, error))?;
    let state = instance
        .save_state()
        .map_err(|error| crate::trf!("ysfx 状态回读失败（注入未落盘）: {}", error))?
        .encode();
    let instance_name = instance.name().to_owned();
    let params = instance
        .parameters()
        .map(|list| {
            list.into_iter()
                .take(64)
                .map(|p| yeban_model::project::ParameterValue {
                    name: p.title,
                    value: (p.default_normalized as f32).clamp(0.0, 1.0),
                    unit: (!p.units.is_empty()).then_some(p.units),
                    param_id: Some(p.id),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(DeviceDefinition {
        id: EntityId::new(),
        name: instance_name.clone(),
        kind: device_kind,
        bypassed: false,
        params,
        latency_samples: instance.latency_samples(),
        plugin: Some(PluginBinding {
            path: path.to_owned(),
            class: Some(class.map_or(instance_name, str::to_owned)),
            state,
        }),
        ir_asset: None,
    })
}

/// 验证加载一个插件并返回将落进工程的设备定义。
pub fn load_device(
    path: &str,
    class: Option<&str>,
    kind: &str,
) -> Result<DeviceDefinition, String> {
    load_device_with_extra_roots(path, class, kind, &[])
}

/// 与 [`load_device`] 相同，但允许 GUI 额外扫描目录中的插件通过路径门。
pub fn load_device_with_extra_roots(
    path: &str,
    class: Option<&str>,
    kind: &str,
    extra_roots: &[PathBuf],
) -> Result<DeviceDefinition, String> {
    let is_clap = is_clap_path(std::path::Path::new(path));
    if is_clap {
        guard_clap_path(path)?;
    } else {
        guard_plugin_path_with_extra_roots(path, extra_roots)?;
    }
    if !is_clap {
        yeban_plugin_host::isolated::isolation_preflight()
            .map_err(|error| crate::trf!("插件装载失败（进程外隔离，未回退进程内）: {}", error))?;
    }
    let (mut instance, device_kind): (Box<dyn PluginInstance>, DeviceKind) = match kind {
        "instrument" => (
            Host::load(path, class).map_err(|error| crate::trf!("插件验证加载失败: {}", error))?,
            DeviceKind::ExternalInstrument,
        ),
        "effect" => (
            Host::load_effect(path, class)
                .map_err(|error| crate::trf!("插件验证加载失败: {}", error))?,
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
            eprintln!("[yeban-app] VST3 load failed saving state for {instance_name} ({path}): {error}");
            format!(
                "插件状态抓取失败（{instance_name}，拒绝装载；否则工程会保存空状态、重开回默认）: {error}"
            )
        })?
        .encode();
    let params = instance
        .parameters()
        .map(|list| {
            list.into_iter()
                .take(64)
                .map(|p| yeban_model::project::ParameterValue {
                    name: p.title,
                    value: (p.default_normalized as f32).clamp(0.0, 1.0),
                    unit: (!p.units.is_empty()).then_some(p.units),
                    param_id: Some(p.id),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(DeviceDefinition {
        id: EntityId::new(),
        name: instance_name.clone(),
        kind: device_kind,
        bypassed: false,
        params,
        latency_samples: instance.latency_samples(),
        plugin: Some(PluginBinding {
            path: path.to_owned(),
            class: Some(class.map_or(instance_name, str::to_owned)),
            state,
        }),
        ir_asset: None,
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
            return Err(crate::tr!("`tempoBpm` 须为有限正数"));
        }
        if loop_iterations == 0 {
            return Err(crate::tr!("`loopIterations` 须 ≥ 1"));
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
        .map_err(|error| crate::trf!("ARA 操作失败: {}", error))?;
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
            .map_err(|error| crate::trf!("ARA 操作失败: {}", error))?;
        let (notes, notes_error) = match session.notes() {
            Ok(notes) => (Some(notes.len()), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let (head_seconds, tail_seconds) = session
            .head_tail()
            .map_err(|error| crate::trf!("ARA 操作失败: {}", error))?;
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
        .map_err(|_| crate::tr!("`blockFrames` 必须是非负整数, 实际收到 {text:?}"))?;
    if !(1..=4096).contains(&value) {
        return Err(crate::tr!("`blockFrames` 须在 1..=4096 内"));
    }
    usize::try_from(value).map_err(|_| crate::tr!("`blockFrames` 超出范围"))
}

/// 解析 ARA 速度文本：缺省 120，须为有限正数；错误原文与 MCP 一致。
pub fn parse_tempo(text: &str) -> Result<f64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(120.0);
    }
    let value: f64 = text
        .parse()
        .map_err(|_| crate::tr!("`tempoBpm` 须为数字"))?;
    if !value.is_finite() || value <= 0.0 {
        return Err(crate::tr!("`tempoBpm` 须为有限正数"));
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
        .map_err(|_| crate::tr!("`loopIterations` 必须是非负整数, 实际收到 {text:?}"))?;
    if value == 0 {
        return Err(crate::tr!("`loopIterations` 须 ≥ 1"));
    }
    let value = usize::try_from(value).map_err(|_| crate::tr!("`loopIterations` 超出范围"))?;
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
        return Err(crate::tr!("`blockFrames` 须在 1..=4096 内"));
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
        .map_err(|error| crate::trf!("ARA 操作失败: {}", error))?;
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
        return Err(crate::trf!("ARA 渲染编码失败: {}", error));
    }
    let bytes = match std::fs::read(&temp) {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            return Err(crate::trf!("ARA 渲染临时文件读取失败: {}", error));
        }
    };
    if let Err(error) = std::fs::remove_file(&temp) {
        eprintln!("[yeban-app] ARA 渲染临时文件清理失败: {error}");
    }
    write_file_atomically(&bytes, &out)
        .map_err(|error| crate::trf!("ARA 渲染结果落盘失败: {}", error))?;
    let blob = session
        .store_blob()
        .map_err(|error| crate::trf!("ARA 操作失败: {}", error))?;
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
        .map_err(|error| crate::trf!("音频文件 `{}` 读不了: {}", error))?
        .len();
    let estimated_bytes = ara_preflight(file_bytes, active_bytes)
        .map_err(|error| format!("{error}: {}", path.display()))?;
    let options = DecodeOptions {
        budget: ara_decode_budget(),
        ..DecodeOptions::default()
    };
    let asset =
        decode_path(path, &options).map_err(|error| crate::trf!("音频解码失败 {}: {}", error))?;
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

#[cfg(test)]
mod scan_status_text_tests {
    use super::*;
    use crate::cli::Language;

    fn row(usable: bool, skipped: bool, disabled: bool) -> PluginRow {
        PluginRow {
            path: String::new(),
            vendor: String::new(),
            class_name: String::new(),
            class_id: String::new(),
            kind: String::new(),
            usable,
            skipped,
            error: None,
            ara: false,
            disabled,
            pending_rescan: false,
        }
    }

    fn report(
        rows: Vec<PluginRow>,
        usable: usize,
        failed: usize,
        skipped: usize,
        disabled: usize,
    ) -> ScanReport {
        ScanReport {
            rows,
            usable,
            failed,
            skipped,
            disabled,
            scope: ScanScope::default(),
            missing_roots: Vec::new(),
            unreadable_roots: Vec::new(),
        }
    }

    fn report_with_missing_roots(mut r: ScanReport, roots: &[&str]) -> ScanReport {
        r.missing_roots = roots.iter().map(std::path::PathBuf::from).collect();
        r
    }

    fn report_with_unreadable_roots(mut r: ScanReport, roots: &[&str]) -> ScanReport {
        r.unreadable_roots = roots.iter().map(std::path::PathBuf::from).collect();
        r
    }

    /// T-FIX-2021451：宿主跳过原因中文源串在非中文界面查词表，
    /// 不得原样残留；中文界面逐字不变；其它错误原文保留。
    #[test]
    fn skipped_reason_from_host_is_localized_in_all_nine_languages() {
        let mut skipped = row(false, true, false);
        skipped.error = Some(yeban_plugin_host::NON_COMPONENT_SKIP_REASON.to_owned());
        assert_eq!(
            skipped.state_in(Language::ZhCn),
            "跳过: 控制器／兼容类：不作组件实例化（VST3 正常现象）"
        );
        for lang in Language::ALL {
            if lang == Language::ZhCn {
                continue;
            }
            let state = skipped.state_in(lang);
            for residue in ["控制器", "不作组件实例化", "正常现象"] {
                assert!(!state.contains(residue), "{lang:?} 残留中文: {state}");
            }
        }
        skipped.error = Some("probe exploded".to_owned());
        assert_eq!(
            skipped.state_in(Language::DeDe),
            "Übersprungen: probe exploded"
        );
    }

    /// T-FIX-2020116：点「启用」后重扫返回前行状态是中性扫描中，
    /// 不是失败，更不带「没有失败原因」伪造文案（九语皆然）。
    #[test]
    fn enable_toggle_pending_rescan_is_neutral_not_failed() {
        let mut r = row(false, false, true);
        r.apply_toggle(false);
        assert!(r.pending_rescan && !r.disabled && !r.usable);
        for lang in [
            Language::ZhCn,
            Language::EnUs,
            Language::FrFr,
            Language::EsEs,
            Language::PtBr,
            Language::JaJp,
            Language::KoKr,
            Language::RuRu,
            Language::DeDe,
        ] {
            let state = r.state_in(lang);
            assert!(
                !state.contains("没有失败原因")
                    && !state.contains("No failure reason")
                    && !state.contains("失败")
                    && !state.contains("Failed"),
                "{lang:?}: {state}"
            );
        }
        assert_eq!(r.state_in(Language::ZhCn), "扫描中…");
        assert_eq!(r.state_in(Language::EnUs), "Scanning…");
        // 待重扫行不计入失败汇总。
        let report = ScanReport::from_rows(vec![r], ScanScope::default());
        assert_eq!(report.failed, 0);
    }

    /// T-FIX-2020116：重扫返回后可用/真失败状态正确；真失败原文不被吞。
    #[test]
    fn rescan_result_rows_show_usable_or_real_failure() {
        let usable = row(true, false, false);
        assert_eq!(usable.state_in(Language::ZhCn), "可用");
        let mut failed = row(false, false, false);
        failed.error = Some("入口点缺失".to_owned());
        assert_eq!(failed.state_in(Language::ZhCn), "失败: 入口点缺失");
        // 无 error 原文的真失败行仍响亮显示探针未给出，不吞成中性态。
        let bare = row(false, false, false);
        assert_eq!(
            bare.state_in(Language::ZhCn),
            "失败: 没有失败原因（探针未给出）"
        );
    }

    /// T-FIX-2020116：禁用切换即时显已禁用，不回退；模块级行清类信息。
    #[test]
    fn disable_toggle_shows_disabled_immediately() {
        let mut r = row(true, false, false);
        r.class_name = "Synth".to_owned();
        r.apply_toggle(true);
        assert!(r.disabled && !r.pending_rescan && !r.usable);
        assert_eq!(r.state_in(Language::ZhCn), "已禁用");
        assert!(r.class_name.is_empty());
        assert_eq!(r.kind, "unknown");
    }

    #[test]
    fn extra_root_state_separates_missing_from_unreadable() {
        let base = std::env::temp_dir().join(format!("yeban-19356-app-{}", std::process::id()));
        let usable = base.join("usable");
        std::fs::create_dir_all(&usable).expect("fixture dir");
        assert_eq!(classify_extra_root(&usable), ExtraRootState::Usable);
        assert_eq!(
            classify_extra_root(&base.join("nope")),
            ExtraRootState::Missing
        );
        assert_eq!(
            classify_extra_root(&usable.join("file-not-dir")),
            ExtraRootState::Missing
        );
        std::fs::write(usable.join("file-not-dir"), b"x").expect("fixture file");
        assert_eq!(
            classify_extra_root(&usable.join("file-not-dir")),
            ExtraRootState::Missing
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let denied = base.join("denied");
            std::fs::create_dir_all(&denied).expect("fixture dir");
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000))
                .expect("chmod 000");
            assert_eq!(classify_extra_root(&denied), ExtraRootState::Unreadable);
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o755))
                .expect("restore mode");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 审计 098 F3：0 结果提示先指向「额外扫描目录」，只在装载被拒这一步才提
    /// `YEBAN_VST3_PATHS`；扫描本身仍不读该变量。
    #[test]
    fn zero_result_hint_points_at_extra_dirs_then_the_load_gate() {
        let scope = ScanScope::default();
        for lang in LANGS {
            let hint = zero_result_hint_in(&scope, lang).expect("0 candidates must produce a hint");
            assert!(
                hint.contains("YEBAN_VST3_PATHS"),
                "{lang:?}: load-gate step missing: {hint}"
            );
        }
        let zh = zero_result_hint_in(&scope, Language::ZhCn).expect("hint");
        assert!(zh.contains("「额外扫描目录」"), "{zh}");
        assert!(zh.contains("装载时被拒"), "{zh}");
        assert!(zh.contains("重启"), "{zh}");
        let scan_step = zh.find("「额外扫描目录」").expect("scan step");
        let load_step = zh.find("装载时被拒").expect("load step");
        assert!(
            scan_step < load_step,
            "the scan step must come before the load gate: {zh}"
        );
    }

    #[test]
    fn status_text_says_unreadable_and_probe_fallback_in_every_language() {
        let mut r = report_with_unreadable_roots(report(vec![], 0, 0, 0, 0), &["/odd/dir"]);
        r.scope.probe_gap = Some(yeban_plugin_host::ProbeGap::EnvNotFile(
            std::path::PathBuf::from("/gone/yeban-plugin-probe"),
        ));
        for lang in LANGS {
            let text = r.status_text_in(lang);
            assert!(text.contains("/odd/dir"), "{lang:?}: {text}");
            assert!(
                text.contains("/gone/yeban-plugin-probe"),
                "{lang:?} must name the probe gap detail: {text}"
            );
            assert!(text.contains("YEBAN_PLUGIN_PROBE_BIN"), "{lang:?}: {text}");
            if lang != Language::ZhCn {
                assert!(
                    !text.contains('无'),
                    "{lang:?} must not leak Chinese: {text}"
                );
            }
        }
        assert!(r.status_text_in(Language::ZhCn).contains("无权限读取"));
        assert!(r.status_text_in(Language::ZhCn).contains("退回应用进程内"));
    }

    #[test]
    fn status_text_stays_quiet_without_gaps() {
        let r = report(vec![], 0, 0, 0, 0);
        for lang in LANGS {
            let text = r.status_text_in(lang);
            assert!(
                !text.contains("无权限读取") && !text.contains("YEBAN_PLUGIN_PROBE_BIN"),
                "{lang:?}: {text}"
            );
        }
    }

    const LANGS: [Language; 9] = [
        Language::ZhCn,
        Language::EnUs,
        Language::FrFr,
        Language::EsEs,
        Language::PtBr,
        Language::JaJp,
        Language::KoKr,
        Language::RuRu,
        Language::DeDe,
    ];

    /// T-FIX-2016392：三分支全量形式（disabled>0），九语与手册 ch07:55 括号内译文一致。
    #[test]
    fn status_text_full_form_nine_languages() {
        let r = report(
            vec![
                row(true, false, false),
                row(true, false, false),
                row(true, false, false),
                row(false, false, false),
                row(false, true, false),
                row(false, false, true),
            ],
            3,
            1,
            1,
            1,
        );
        let expected = [
            "扫描 6 个类：3 可用，1 失败，1 跳过（控制器／兼容类），1 已禁用",
            "Scanned 6 classes: 3 usable, 1 failed, 1 skipped (controller/compat classes), 1 disabled",
            "6 classes scannées : 3 utilisables, 1 en échec, 1 ignorées, 1 désactivées",
            "6 clases escaneadas: 3 utilizables, 1 fallidas, 1 omitidas, 1 desactivadas",
            "6 classes escaneadas: 3 utilizáveis, 1 com falha, 1 ignoradas, 1 desativadas",
            "6 クラスをスキャン：3 使用可能、1 失敗、1 スキップ、1 無効化",
            "6개 클래스 스캔: 3개 사용 가능, 1개 실패, 1개 건너뜀, 1개 비활성화",
            "Отсканировано классов: 6, доступно: 3, сбой: 1, пропущено: 1, отключено: 1",
            "6 Klassen gescannt: 3 nutzbar, 1 fehlgeschlagen, 1 übersprungen, 1 deaktiviert",
        ];
        for (lang, want) in LANGS.iter().zip(expected.iter()) {
            assert_eq!(r.status_text_in(*lang), *want, "lang {lang:?}");
        }
    }

    /// T-FIX-2016392：短形式（skipped==0 且 disabled==0），九语。
    #[test]
    fn status_text_short_form_nine_languages() {
        let r = report(
            vec![
                row(true, false, false),
                row(true, false, false),
                row(true, false, false),
                row(false, false, false),
            ],
            3,
            1,
            0,
            0,
        );
        let expected = [
            "扫描 4 个类：3 可用，1 失败",
            "Scanned 4 classes: 3 usable, 1 failed",
            "4 classes scannées : 3 utilisables, 1 en échec",
            "4 clases escaneadas: 3 utilizables, 1 fallidas",
            "4 classes escaneadas: 3 utilizáveis, 1 com falha",
            "4 クラスをスキャン：3 使用可能、1 失敗",
            "4개 클래스 스캔: 3개 사용 가능, 1개 실패",
            "Отсканировано классов: 4, доступно: 3, сбой: 1",
            "4 Klassen gescannt: 3 nutzbar, 1 fehlgeschlagen",
        ];
        for (lang, want) in LANGS.iter().zip(expected.iter()) {
            assert_eq!(r.status_text_in(*lang), *want, "lang {lang:?}");
        }
    }

    /// T-FIX-2016392：无禁用形式（disabled==0 且 skipped>0），九语。
    #[test]
    fn status_text_no_disabled_form_nine_languages() {
        let r = report(
            vec![
                row(true, false, false),
                row(true, false, false),
                row(true, false, false),
                row(false, false, false),
                row(false, true, false),
            ],
            3,
            1,
            1,
            0,
        );
        let expected = [
            "扫描 5 个类：3 可用，1 失败，1 跳过（控制器／兼容类）",
            "Scanned 5 classes: 3 usable, 1 failed, 1 skipped (controller/compat classes)",
            "5 classes scannées : 3 utilisables, 1 en échec, 1 ignorées",
            "5 clases escaneadas: 3 utilizables, 1 fallidas, 1 omitidas",
            "5 classes escaneadas: 3 utilizáveis, 1 com falha, 1 ignoradas",
            "5 クラスをスキャン：3 使用可能、1 失敗、1 スキップ",
            "5개 클래스 스캔: 3개 사용 가능, 1개 실패, 1개 건너뜀",
            "Отсканировано классов: 5, доступно: 3, сбой: 1, пропущено: 1",
            "5 Klassen gescannt: 3 nutzbar, 1 fehlgeschlagen, 1 übersprungen",
        ];
        for (lang, want) in LANGS.iter().zip(expected.iter()) {
            assert_eq!(r.status_text_in(*lang), *want, "lang {lang:?}");
        }
    }

    /// T-FIX-2016392：缺失目录后缀（短形式 + 2 个缺失根），九语。
    #[test]
    fn status_text_missing_roots_suffix_nine_languages() {
        let base = report(
            vec![
                row(true, false, false),
                row(true, false, false),
                row(true, false, false),
                row(false, false, false),
            ],
            3,
            1,
            0,
            0,
        );
        let r = report_with_missing_roots(base, &["/a", "/b"]);
        let expected = [
            "扫描 4 个类：3 可用，1 失败。2 个额外扫描目录不存在，已跳过：/a、/b",
            "Scanned 4 classes: 3 usable, 1 failed. 2 extra scan directories do not exist, skipped: /a、/b",
            "4 classes scannées : 3 utilisables, 1 en échec. 2 répertoires de scan supplémentaires n'existent pas, ignorés : /a、/b",
            "4 clases escaneadas: 3 utilizables, 1 fallidas. 2 directorios extra de escaneo no existen, omitidos: /a、/b",
            "4 classes escaneadas: 3 utilizáveis, 1 com falha. 2 diretórios extras de escaneamento não existem, ignorados: /a、/b",
            "4 クラスをスキャン：3 使用可能、1 失敗。追加スキャンディレクトリ2件が存在しないためスキップしました：/a、/b",
            "4개 클래스 스캔: 3개 사용 가능, 1개 실패. 추가 스캔 디렉터리 2개가 존재하지 않아 건너뛰었습니다: /a、/b",
            "Отсканировано классов: 4, доступно: 3, сбой: 1. 2 дополнительных каталогов сканирования не существует, пропущено: /a、/b",
            "4 Klassen gescannt: 3 nutzbar, 1 fehlgeschlagen. 2 zusätzliche Scan-Verzeichnisse existieren nicht, übersprungen: /a、/b",
        ];
        for (lang, want) in LANGS.iter().zip(expected.iter()) {
            assert_eq!(r.status_text_in(*lang), *want, "lang {lang:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PLUGIN_CRASH_RISK_NOTE, any_class_disabled_on_path, class_is_disabled,
        path_under_scan_roots, plugin_crash_risk_note_in, plugin_registration_note_in,
        plugin_registration_only_note_in, scan_paths_with_blacklist,
    };
    use crate::cli::Language;
    use crate::settings::PluginStatusEntry;
    use std::path::PathBuf;

    /// T-FIX-2019760：类级禁用按路径身份键命中——分隔符多写法同键，
    /// 不同路径不误命中，空路径永不命中，class_id 大小写不敏感不变。
    #[test]
    fn class_disabled_matches_path_spellings() {
        let blacklist = vec![PluginStatusEntry {
            path: r"C:\VST3\Synth.vst3".to_owned(),
            class_id: "ABCD".to_owned(),
            disabled: true,
            ..PluginStatusEntry::default()
        }];
        assert!(class_is_disabled(&blacklist, "C:/VST3/Synth.vst3", "abcd"));
        assert!(any_class_disabled_on_path(
            &blacklist,
            "C:/VST3//Synth.vst3/"
        ));
        assert!(!class_is_disabled(&blacklist, "C:/VST3/Other.vst3", "abcd"));
        assert!(!class_is_disabled(&blacklist, "", "abcd"));
        assert!(!any_class_disabled_on_path(&blacklist, ""));
    }

    /// T-FIX-2021388：禁用插件后清空 Extra scan directories 再重扫，
    /// 根外禁用登记不得残留 Disabled 行与计数（选中项随行消失而
    /// 清除）；根恢复后登记行回来，可重新启用。登记本身不删除。
    #[test]
    fn disabled_row_clears_when_scan_root_removed_and_returns_with_root() {
        let extra_root = PathBuf::from("/nonexistent-yeban-extra-2021388");
        let entry_path = "/nonexistent-yeban-extra-2021388/Synth.vst3";
        let blacklist = vec![PluginStatusEntry {
            path: entry_path.to_owned(),
            class_id: "ABCD".to_owned(),
            class_name: "Synth".to_owned(),
            disabled: true,
            ..PluginStatusEntry::default()
        }];

        // 根在：合成 Disabled 行在列，计数为 1。
        let with_root = scan_paths_with_blacklist(
            std::slice::from_ref(&extra_root),
            std::slice::from_ref(&extra_root),
            &blacklist,
        );
        assert_eq!(with_root.rows.len(), 1);
        assert!(with_root.rows[0].disabled);
        assert_eq!(with_root.rows[0].path, entry_path);
        assert_eq!(with_root.disabled, 1);

        // 根清空（只剩不相关的默认根）：行与计数一并归零，
        // 与未禁用时清空重扫的归零口径一致。
        let cleared = scan_paths_with_blacklist(
            &[PathBuf::from("/nonexistent-yeban-default-2021388")],
            &[],
            &blacklist,
        );
        assert!(cleared.rows.is_empty(), "rows: {:?}", cleared.rows);
        assert_eq!(cleared.disabled, 0);
        assert_eq!(cleared.usable, 0);
        assert_eq!(cleared.failed, 0);

        // 根恢复：同一登记行回来（登记未被清掉），可再启用。
        let restored =
            scan_paths_with_blacklist(std::slice::from_ref(&extra_root), &[], &blacklist);
        assert_eq!(restored.rows.len(), 1);
        assert!(restored.rows[0].disabled);
        assert_eq!(restored.disabled, 1);
    }

    /// T-FIX-2021388：根包含判定按路径身份键——分隔符多写法与
    /// 尾斜杠同根命中，同前缀兄弟目录不误命中，空路径永不命中。
    #[test]
    fn path_under_scan_roots_matches_spellings_not_siblings() {
        assert!(path_under_scan_roots(
            r"C:\Extra\Synth.vst3",
            &[PathBuf::from("C:/Extra/")]
        ));
        assert!(path_under_scan_roots(
            "/extra/vendor/Synth.vst3",
            &[PathBuf::from("/extra")]
        ));
        assert!(!path_under_scan_roots(
            "/extra-other/Synth.vst3",
            &[PathBuf::from("/extra")]
        ));
        assert!(!path_under_scan_roots("", &[PathBuf::from("/extra")]));
        assert!(!path_under_scan_roots("/extra/Synth.vst3", &[]));
    }

    /// T-FIX-2016612：面板常驻说明路径必须带上崩溃风险声明——九语各取
    /// 对应非空译文、逐字附在登记说明之后，非中文语无中文原文残留。
    #[test]
    fn panel_notice_includes_crash_risk_note_in_all_languages() {
        use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        for lang in [ZhCn, EnUs, FrFr, EsEs, PtBr, JaJp, KoKr, RuRu, DeDe] {
            let crash = plugin_crash_risk_note_in(lang);
            assert!(!crash.is_empty(), "{lang:?} crash note must be non-empty");
            let notice = plugin_registration_note_in(lang);
            assert_eq!(
                notice,
                format!("{} {crash}", plugin_registration_only_note_in(lang)),
                "{lang:?} panel notice must append the crash note verbatim"
            );
            if lang == ZhCn {
                assert_eq!(crash, PLUGIN_CRASH_RISK_NOTE);
            } else {
                assert_ne!(crash, PLUGIN_CRASH_RISK_NOTE, "{lang:?}");
                assert!(
                    !notice.contains("独立工作进程"),
                    "{lang:?} panel notice must not retain the Chinese crash note"
                );
            }
        }
    }
}
