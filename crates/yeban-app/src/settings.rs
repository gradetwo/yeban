//! 最小设置存储（2026-11-17，i18n 语言持久化，Wang 05:57 令；

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::cli::{Language, Theme};
use crate::help_state::HelpState;

/// 设置文件在配置目录下的相对路径（目录名 + 文件名）。
pub const SETTINGS_DIR_NAME: &str = "yeban";
/// 设置文件名（与目录名拼成 `yeban/settings.json`）。
pub const SETTINGS_FILE_NAME: &str = "settings.json";

/// 测试隔离环境变量（见模块文档）。
pub const SETTINGS_PATH_ENV: &str = "YEBAN_SETTINGS_PATH";

/// ⭐ T-FIX-2005295：手动输入延迟的上限（毫秒）。
pub const MAX_INPUT_LATENCY_MS: f32 = 5_000.0;

/// ⭐ T-FIX-2005100：音频设置面板提供的缓冲档位（帧）。与走带栏循环值
pub const AUDIO_BUFFER_SIZE_OPTIONS: &[u32] = &[64, 128, 256, 512, 1024, 2048];

/// T-FIX-2016697：走带栏「点击热切换」的下一档（六档循环
/// 64→128→256→512→1024→2048→64）。顺序**直接取自** [`AUDIO_BUFFER_SIZE_OPTIONS`]，
/// ⛔ 不在 UI 里另写一张表；非法/意外值落回第一档（64），与旧行为的兜底一致但不再吞掉中间档。
#[must_use]
pub fn next_audio_buffer_size(current: u32) -> u32 {
    let tiers = AUDIO_BUFFER_SIZE_OPTIONS;
    match tiers.iter().position(|&size| size == current) {
        Some(index) => tiers[(index + 1) % tiers.len()],
        None => tiers[0],
    }
}

/// 音频设置面板提供的多核并行工作线程档位（`None` = 自动，`Some(0)` = 单线程串行）。
pub const AUDIO_PARALLEL_WORKER_OPTIONS: &[Option<u32>] =
    &[None, Some(0), Some(1), Some(2), Some(4), Some(8)];

/// 同一进程内的临时文件序号；跨进程的部分由 pid + 毫秒补齐。
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 设置文件的跨进程锁文件：`settings.json.lock`（与目标文件同目录）。
fn settings_lock_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map_or_else(
        || std::ffi::OsString::from(SETTINGS_FILE_NAME),
        |name| name.to_os_string(),
    );
    name.push(".lock");
    path.with_file_name(name)
}

/// 在设置文件的跨进程排他锁内执行一次动作。锁覆盖完整的 load → mutate → save，
fn with_settings_lock<T>(path: &Path, action: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let lock_path = settings_lock_path(path);
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;
    lock_file.lock()?;
    let result = action();
    let unlock = lock_file.unlock();
    match result {
        Ok(value) => unlock.map(|()| value),
        Err(error) => {
            let _ = unlock;
            Err(error)
        }
    }
}

/// 生成唯一临时文件路径：`settings.json.tmp.<pid>.<毫秒>.<进程内序号>`。
fn unique_temp_path(path: &Path) -> PathBuf {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = path.file_name().map_or_else(
        || std::ffi::OsString::from(SETTINGS_FILE_NAME),
        |name| name.to_os_string(),
    );
    name.push(format!(".tmp.{}.{millis}.{seq}", std::process::id()));
    path.with_file_name(name)
}

/// `settings.json` 的顶层键闭集（T-FIX-2018303）：读取时不在表内的键一律视为
/// 未知键并响亮告警。新增键必须同时加进这张表和 `save_to_unlocked`，
/// `saved_keys_are_all_known` 测试会盯着两侧不漂移。
const SETTINGS_KNOWN_KEYS: &[&str] = &[
    "version",
    "language",
    "theme",
    "texture",
    "layout",
    "recent_projects",
    "help",
    "debug_output",
    "audio_output_device",
    "audio_input_device",
    "midi_input_device",
    "midi_output_device",
    "midi_learn_bindings",
    "scroll_in_play",
    "smart_download",
    "github_proxy",
    "ignored_missing_sounds_projects",
    "input_latency_ms",
    "audio_buffer_size",
    "audio_sample_rate",
    "audio_parallel_workers",
    "plugin_status",
    "roll_grid_note",
    "roll_grid_mode",
    "track_height_percent",
    "roll_ticks_per_pixel",
    "control_room_mono",
    "quantize_swing",
    "humanize_strength",
    "last_export_wav_path",
];

/// 一条待展示的设置警告（T-FIX-299；T-FIX-432 改为结构化记账）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsWarning {
    /// 设置文件里有解析器不认识的顶层键（T-FIX-2018303）：这些键已被忽略，
    /// 下一次写回时会随整文件重写被删除。
    UnknownKeys {
        /// 设置文件路径（不译）。
        path: PathBuf,
        /// 未知键名（按字典序，已去重，不译）。
        keys: Vec<String>,
    },
    /// 一次设置写回失败。
    SaveFailure {
        /// 事项（七种闭集之一）。
        what: SaveFailureSubject,
        /// io 错误原文（不译）。
        error: String,
    },
    /// 设置文件在但读不出来（权限等）：原文件未改动。
    UnreadableFile {
        /// 设置文件路径（不译）。
        path: PathBuf,
        /// io 错误原文（不译）。
        error: String,
    },
    /// 设置文件已损坏：`backup` 有值 = 已备份到该路径；`None` = 备份
    CorruptFile {
        /// 设置文件路径（不译）。
        path: PathBuf,
        /// 备份路径（有值 = 已备份到该路径；`None` = 备份失败）。
        backup: Option<PathBuf>,
        /// io 错误原文（仅 JSON 解析失败分支有值；不译）。
        error: Option<String>,
    },
    /// 设置文件加锁失败：本次读取跳过最近清单清理（`load` 的兜底分支，
    LockFailure {
        /// 设置文件路径（不译）。
        path: PathBuf,
        /// io 错误原文（不译）。
        error: String,
    },
    /// 持久化的 `audio_sample_rate` 不是支持的五档之一（T-FIX-2017677）：
    /// 该值被忽略、回落「跟随工程」，但必须响亮告警，不得静默丢弃。
    UnsupportedAudioSampleRate {
        /// 设置文件路径（不译）。
        path: PathBuf,
        /// 原始值渲染（不译）。
        value: String,
    },
    /// 持久化的 `midi_learn_bindings` 有条目无法装载（T-FIX-2017778）：
    /// 无效 target、controller 越界、重复、超上限的条目被丢弃，
    /// 但必须逐条具名响亮告警，不得静默丢弃。
    DroppedMidiLearnBindings {
        /// 设置文件路径（不译）。
        path: PathBuf,
        /// 被丢弃条目的原始描述（已去重，不译）。
        dropped: Vec<String>,
    },
    /// 持久化的 `plugin_status` 超过禁用表上限（T-FIX-2019855）：超出
    /// 部分在装载时被截断丢弃，必须响亮告警并点名条数，不得静默截断。
    TruncatedPluginStatus {
        /// 设置文件路径（不译）。
        path: PathBuf,
        /// 实际装载保留的条数（上限）。
        kept: usize,
        /// 被截断丢弃的条数。
        dropped: usize,
    },
}

/// `record_save_failure` 的事项闭集（语言有显式选择与
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveFailureSubject {
    /// 界面语言（显式选择或首次自动检测）。
    Language,
    /// 主题选择（主菜单「设置 → 主题」显式选择）。
    Theme,
    /// 最近工程清单（`record_recent_project`）。
    RecentProjects,
    /// 调试输出开关（`save_debug_output`）。
    DebugOutput,
    /// 音频设备选择（`save_audio_devices`）。
    AudioDevices,
    /// 跟随模式（`save_scroll_in_play`）。
    FollowMode,
    /// 智能下载缺失音源开关（`save_smart_download`，T-FIX-2005008）。
    SmartDownload,
    /// GitHub 代理加速开关（`save_github_proxy`）。
    GitHubProxy,
    /// 缺音源救援面板的「不再提醒」工程清单（T-FIX-2015929）。
    MissingSoundsDismissal,
    /// 窗口布局（`store_layout`）。
    WindowLayout,
    /// 帮助状态折入（`help_state::load`）。
    HelpStateFold,
    /// 插件扫描禁用表（T-FIX-2002209）。
    PluginStatus,
}

impl SaveFailureSubject {
    /// 事项在 `lang` 下的称呼（九语闭集，与状态栏选区格同款形态）。
    #[must_use]
    pub fn label_in(self, lang: Language) -> &'static str {
        match self {
            Self::Language => {
                crate::l9!(lang => "语言选择"; "Language choice"; "Choix de la langue"; "Selección de idioma"; "Seleção de idioma"; "言語選択"; "언어 선택"; "Выбор языка"; "Sprachauswahl")
            }
            Self::RecentProjects => {
                crate::l9!(lang => "最近工程清单"; "Recent projects"; "Projets récents"; "Proyectos recientes"; "Projetos recentes"; "最近のプロジェクト"; "최근 프로젝트"; "Недавние проекты"; "Letzte Projekte")
            }
            Self::DebugOutput => {
                crate::l9!(lang => "调试输出开关"; "Debug output"; "Sortie de débogage"; "Salida de depuración"; "Saída de depuração"; "デバッグ出力"; "디버그 출력"; "Отладочный вывод"; "Debug-Ausgabe")
            }
            Self::AudioDevices => {
                crate::l9!(lang => "音频设备选择"; "Audio device"; "Périphérique audio"; "Dispositivo de audio"; "Dispositivo de áudio"; "オーディオデバイス"; "오디오 장치"; "Аудиоустройство"; "Audiogerät")
            }
            Self::FollowMode => {
                crate::l9!(lang => "跟随模式"; "Follow mode"; "Mode suivi"; "Modo de seguimiento"; "Modo de acompanhamento"; "フォローモード"; "팔로우 모드"; "Режим следования"; "Folgen-Modus")
            }
            Self::SmartDownload => {
                crate::l9!(lang => "智能下载开关"; "Smart download"; "Téléchargement intelligent"; "Descarga inteligente"; "Download inteligente"; "スマートダウンロード"; "스마트 다운로드"; "Умная загрузка"; "Intelligenter Download")
            }
            Self::GitHubProxy => {
                crate::l9!(lang => "GitHub 代理加速开关"; "GitHub proxy acceleration"; "Accélération proxy GitHub"; "Aceleración de proxy de GitHub"; "Aceleração de proxy do GitHub"; "GitHub プロキシ高速化"; "GitHub 프록시 가속"; "Ускорение через прокси GitHub"; "GitHub-Proxy-Beschleunigung")
            }
            Self::MissingSoundsDismissal => {
                crate::l9!(lang => "缺音源提醒忽略清单"; "Missing-sound prompt ignore list"; "Liste d'ignorance des alertes de sons manquants"; "Lista de omisión de avisos de sonidos faltantes"; "Lista de ignorar avisos de sons ausentes"; "音源欠落通知の無視リスト"; "음원 누락 알림 무시 목록"; "Список игнорирования предупреждений об отсутствующих звуках"; "Ignorierliste für fehlende Sounds")
            }
            Self::Theme => {
                crate::l9!(lang => "主题选择"; "Theme choice"; "Choix du thème"; "Selección de tema"; "Seleção de tema"; "テーマ選択"; "테마 선택"; "Выбор темы"; "Themenauswahl")
            }
            Self::WindowLayout => {
                crate::l9!(lang => "窗口布局"; "Window layout"; "Disposition de la fenêtre"; "Diseño de ventana"; "Layout da janela"; "ウィンドウレイアウト"; "창 레이아웃"; "Раскладка окна"; "Fensterlayout")
            }
            Self::HelpStateFold => {
                crate::l9!(lang => "帮助状态折入"; "Help state"; "État de l'aide"; "Estado de la ayuda"; "Estado da ajuda"; "ヘルプ状態"; "도움말 상태"; "Состояние справки"; "Hilfestatus")
            }
            Self::PluginStatus => {
                crate::l9!(lang => "插件禁用表"; "Plugin disable list"; "Liste des plugins désactivés"; "Lista de plugins desactivados"; "Lista de plugins desativados"; "プラグイン無効化リスト"; "플러그인 비활성화 목록"; "Список отключённых плагинов"; "Plugin-Deaktivierungsliste")
            }
        }
    }
}

impl SettingsWarning {
    /// 在 `lang` 下的完整展示文案。中文态与 299 原文逐字相同（单测钉死）；
    #[must_use]
    pub fn message_in(&self, lang: Language) -> String {
        use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match self {
            Self::SaveFailure { what, error } => {
                let what = what.label_in(lang);
                crate::l9!(lang; format!( "{what}写回设置失败：已在本会话生效，但下次启动会回到旧值（{error}）" ); format!( "{what} failed to save to settings: it applies to this session, but the old value will return on next launch ({error})" ); format!( "Échec de l'enregistrement de {what} dans les réglages : appliqué pour cette session, mais l'ancienne valeur reviendra au prochain démarrage ({error})" ); format!( "{what} no se pudo guardar en los ajustes: se aplica en esta sesión, pero el valor anterior volverá en el próximo inicio ({error})" ); format!( "Falha ao salvar {what} nas configurações: vale para esta sessão, mas o valor antigo voltará na próxima inicialização ({error})" ); format!( "{what}を設定に書き戻せませんでした：このセッションでは有効ですが、次回起動時に旧値に戻ります（{error}）" ); format!( "{what}을(를) 설정에 저장하지 못했습니다: 이번 세션에는 적용되지만, 다음 시작 시 이전 값으로 돌아갑니다({error})" ); format!( "Не удалось сохранить {what} в настройки: действует в этом сеансе, но при следующем запуске вернётся старое значение ({error})" ); format!( "{what} konnte nicht in die Einstellungen geschrieben werden: gilt für diese Sitzung, kehrt beim nächsten Start aber zum alten Wert zurück ({error})" ))
            }
            Self::UnreadableFile { path, error } => {
                let path = path.display();
                match lang {
                    ZhCn => {
                        format!("设置文件无法读取（{path}），已用默认设置，原文件未改动：{error}")
                    }
                    EnUs => format!(
                        "Settings file cannot be read ({path}); defaults are in use, the original file was not changed: {error}"
                    ),
                    FrFr => format!(
                        "Impossible de lire le fichier de réglages ({path}) ; les réglages par défaut sont utilisés, le fichier d'origine n'a pas été modifié : {error}"
                    ),
                    EsEs => format!(
                        "No se puede leer el archivo de ajustes ({path}); se usan los valores predeterminados, el archivo original no se modificó: {error}"
                    ),
                    PtBr => format!(
                        "Não foi possível ler o arquivo de configurações ({path}); os padrões estão em uso, o arquivo original não foi alterado: {error}"
                    ),
                    JaJp => format!(
                        "設定ファイルを読めません（{path}）。デフォルト設定を使用しています。元のファイルは変更していません：{error}"
                    ),
                    KoKr => format!(
                        "설정 파일을 읽을 수 없습니다({path}). 기본 설정을 사용 중이며, 원본 파일은 변경되지 않았습니다: {error}"
                    ),
                    RuRu => format!(
                        "Файл настроек не читается ({path}); используются значения по умолчанию, исходный файл не изменён: {error}"
                    ),
                    DeDe => format!(
                        "Einstellungsdatei kann nicht gelesen werden ({path}); Standardeinstellungen werden verwendet, die Originaldatei wurde nicht geändert: {error}"
                    ),
                }
            }
            Self::CorruptFile {
                path,
                backup,
                error,
            } => {
                let path = path.display();
                match (backup, error) {
                    (Some(backup), _) => {
                        let backup = backup.display();
                        crate::l9!(lang; format!( "设置文件已损坏（{path}），已用默认设置，原文件已备份到 {backup}。" ); format!( "Settings file is corrupt ({path}); defaults are in use, the original file was backed up to {backup}." ); format!( "Le fichier de réglages est corrompu ({path}) ; les réglages par défaut sont utilisés, le fichier d'origine a été sauvegardé sous {backup}." ); format!( "El archivo de ajustes está dañado ({path}); se usan los valores predeterminados, el archivo original se respaldó en {backup}." ); format!( "O arquivo de configurações está corrompido ({path}); os padrões estão em uso, o arquivo original foi copiado para {backup}." ); format!( "設定ファイルが破損しています（{path}）。デフォルト設定を使用しています。元のファイルは {backup} にバックアップしました。" ); format!( "설정 파일이 손상되었습니다({path}). 기본 설정을 사용 중이며, 원본 파일은 {backup}에 백업했습니다." ); format!( "Файл настроек повреждён ({path}); используются значения по умолчанию, исходный файл сохранён в {backup}." ); format!( "Einstellungsdatei ist beschädigt ({path}); Standardeinstellungen werden verwendet, die Originaldatei wurde nach {backup} gesichert." ))
                    }
                    (None, Some(error)) => {
                        crate::l9!(lang; format!( "设置文件已损坏（{path}），已用默认设置，原文件备份失败，原文件未动：{error}" ); format!( "Settings file is corrupt ({path}); defaults are in use, backing up the original file failed, the original file was not touched: {error}" ); format!( "Le fichier de réglages est corrompu ({path}) ; les réglages par défaut sont utilisés, la sauvegarde du fichier d'origine a échoué, le fichier d'origine n'a pas été touché : {error}" ); format!( "El archivo de ajustes está dañado ({path}); se usan los valores predeterminados, no se pudo respaldar el archivo original, el archivo original no se tocó: {error}" ); format!( "O arquivo de configurações está corrompido ({path}); os padrões estão em uso, falhou o backup do arquivo original, o arquivo original não foi tocado: {error}" ); format!( "設定ファイルが破損しています（{path}）。デフォルト設定を使用しています。元のファイルのバックアップに失敗しました。元のファイルは変更していません：{error}" ); format!( "설정 파일이 손상되었습니다({path}). 기본 설정을 사용 중이며, 원본 파일 백업에 실패했습니다. 원본 파일은 건드리지 않았습니다: {error}" ); format!( "Файл настроек повреждён ({path}); используются значения по умолчанию, создать резервную копию исходного файла не удалось, исходный файл не тронут: {error}" ); format!( "Einstellungsdatei ist beschädigt ({path}); Standardeinstellungen werden verwendet, die Sicherung der Originaldatei ist fehlgeschlagen, die Originaldatei wurde nicht verändert: {error}" ))
                    }
                    (None, None) => {
                        crate::l9!(lang; format!( "设置文件已损坏（{path}），已用默认设置，原文件备份失败，原文件未动。" ); format!( "Settings file is corrupt ({path}); defaults are in use, backing up the original file failed, the original file was not touched." ); format!( "Le fichier de réglages est corrompu ({path}) ; les réglages par défaut sont utilisés, la sauvegarde du fichier d'origine a échoué, le fichier d'origine n'a pas été touché." ); format!( "El archivo de ajustes está dañado ({path}); se usan los valores predeterminados, no se pudo respaldar el archivo original, el archivo original no se tocó." ); format!( "O arquivo de configurações está corrompido ({path}); os padrões estão em uso, falhou o backup do arquivo original, o arquivo original não foi tocado." ); format!( "設定ファイルが破損しています（{path}）。デフォルト設定を使用しています。元のファイルのバックアップに失敗しました。元のファイルは変更していません。" ); format!( "설정 파일이 손상되었습니다({path}). 기본 설정을 사용 중이며, 원본 파일 백업에 실패했습니다. 원본 파일은 건드리지 않았습니다." ); format!( "Файл настроек повреждён ({path}); используются значения по умолчанию, создать резервную копию исходного файла не удалось, исходный файл не тронут." ); format!( "Einstellungsdatei ist beschädigt ({path}); Standardeinstellungen werden verwendet, die Sicherung der Originaldatei ist fehlgeschlagen, die Originaldatei wurde nicht verändert." ))
                    }
                }
            }
            Self::UnknownKeys { path, keys } => {
                let path = path.display();
                let n = keys.len();
                let list = keys.join(", ");
                crate::l9!(lang; format!( "设置文件里有 {n} 个未知键（{path}）：{list}。它们已被忽略，下次写回设置时会被删除；若这些键来自更新版本，请先备份该文件。" ); format!( "Settings file has {n} unknown key(s) ({path}): {list}. They were ignored and will be deleted the next time settings are saved; back up the file first if they come from a newer version." ); format!( "Le fichier de réglages contient {n} clé(s) inconnue(s) ({path}) : {list}. Elles ont été ignorées et seront supprimées au prochain enregistrement des réglages ; sauvegardez d'abord le fichier si elles proviennent d'une version plus récente." ); format!( "El archivo de ajustes contiene {n} clave(s) desconocida(s) ({path}): {list}. Se ignoraron y se eliminarán la próxima vez que se guarden los ajustes; haga copia del archivo si provienen de una versión más reciente." ); format!( "O arquivo de configurações tem {n} chave(s) desconhecida(s) ({path}): {list}. Elas foram ignoradas e serão removidas na próxima gravação das configurações; faça backup do arquivo se vierem de uma versão mais nova." ); format!( "設定ファイルに未知のキーが {n} 個あります（{path}）：{list}。これらは無視され、次に設定を書き戻すときに削除されます。新しいバージョン由来の場合は、先にファイルをバックアップしてください。" ); format!( "설정 파일에 알 수 없는 키가 {n}개 있습니다({path}): {list}. 이 키들은 무시되었고 다음 설정 저장 시 삭제됩니다. 더 새로운 버전에서 온 것이라면 먼저 파일을 백업하세요." ); format!( "В файле настроек есть неизвестные ключи ({n}) ({path}): {list}. Они проигнорированы и будут удалены при следующей записи настроек; если они из более новой версии, сначала сделайте резервную копию файла." ); format!( "Die Einstellungsdatei enthält {n} unbekannte Schlüssel ({path}): {list}. Sie wurden ignoriert und werden beim nächsten Schreiben der Einstellungen gelöscht; sichern Sie die Datei vorher, falls sie aus einer neueren Version stammen." ))
            }
            Self::LockFailure { path, error } => {
                let path = path.display();
                match lang {
                    ZhCn => {
                        format!("设置文件加锁失败（{path}），本次读取未执行最近清单清理：{error}")
                    }
                    EnUs => format!(
                        "Failed to lock the settings file ({path}); the recent-projects cleanup was skipped for this read: {error}"
                    ),
                    FrFr => format!(
                        "Impossible de verrouiller le fichier de réglages ({path}) ; le nettoyage de la liste des projets récents n'a pas été effectué pour cette lecture : {error}"
                    ),
                    EsEs => format!(
                        "No se pudo bloquear el archivo de ajustes ({path}); la limpieza de proyectos recientes no se realizó en esta lectura: {error}"
                    ),
                    PtBr => format!(
                        "Falha ao travar o arquivo de configurações ({path}); a limpeza de projetos recentes não foi executada nesta leitura: {error}"
                    ),
                    JaJp => format!(
                        "設定ファイルをロックできませんでした（{path}）。今回の読み取りでは最近のプロジェクトの整理を行いませんでした：{error}"
                    ),
                    KoKr => format!(
                        "설정 파일을 잠그지 못했습니다({path}). 이번 읽기에서는 최근 프로젝트 정리를 수행하지 않았습니다: {error}"
                    ),
                    RuRu => format!(
                        "Не удалось заблокировать файл настроек ({path}); очистка списка недавних проектов для этого чтения не выполнена: {error}"
                    ),
                    DeDe => format!(
                        "Einstellungsdatei konnte nicht gesperrt werden ({path}); die Bereinigung der letzten Projekte wurde bei diesem Lesevorgang übersprungen: {error}"
                    ),
                }
            }
            Self::UnsupportedAudioSampleRate { path, value } => {
                let path = path.display();
                let supported = yeban_model::SampleRate::ALL
                    .iter()
                    .map(|rate| rate.hz().to_string())
                    .collect::<Vec<_>>()
                    .join("/");
                crate::l9!(lang; format!( "设置文件（{path}）里的 audio_sample_rate={value} 不是支持的采样率（仅 {supported} Hz），已忽略该值并回落「跟随工程」；请改成支持档位或删除该项。" ); format!( "audio_sample_rate={value} in the settings file ({path}) is not a supported sample rate (only {supported} Hz); the value was ignored and the rate falls back to following the project --- change it to a supported rate or delete the entry." ); format!( "audio_sample_rate={value} dans le fichier de réglages ({path}) n'est pas une fréquence d'échantillonnage prise en charge (seulement {supported} Hz) ; la valeur a été ignorée et la fréquence suit le projet --- remplacez-la par une fréquence prise en charge ou supprimez l'entrée." ); format!( "audio_sample_rate={value} en el archivo de ajustes ({path}) no es una frecuencia de muestreo compatible (solo {supported} Hz); el valor se ignoró y la frecuencia sigue al proyecto: cámbielo por una frecuencia compatible o elimine la entrada." ); format!( "audio_sample_rate={value} no arquivo de configurações ({path}) não é uma taxa de amostragem suportada (apenas {supported} Hz); o valor foi ignorado e a taxa segue o projeto --- troque por uma taxa suportada ou apague a entrada." ); format!( "設定ファイル（{path}）の audio_sample_rate={value} は対応サンプルレートではありません（{supported} Hz のみ）。この値を無視して「プロジェクトに従う」に戻しました。対応値に直すか項目を削除してください。" ); format!( "설정 파일({path})의 audio_sample_rate={value}은(는) 지원되는 샘플 레이트가 아닙니다({supported} Hz만 가능). 해당 값을 무시하고 「프로젝트 따르기」로 되돌렸습니다. 지원 값으로 바꾸거나 항목을 삭제하세요." ); format!( "audio_sample_rate={value} в файле настроек ({path}) не является поддерживаемой частотой дискретизации (только {supported} Гц); значение проигнорировано, частота следует за проектом --- замените его поддерживаемым или удалите запись." ); format!( "audio_sample_rate={value} in der Einstellungsdatei ({path}) ist keine unterstützte Abtastrate (nur {supported} Hz); der Wert wurde ignoriert und die Rate folgt dem Projekt --- ändern Sie ihn auf eine unterstützte Rate oder löschen Sie den Eintrag." ))
            }
            Self::DroppedMidiLearnBindings { path, dropped } => {
                let path = path.display();
                let dropped = dropped.join(", ");
                crate::l9!(lang; format!( "设置文件（{path}）里的 MIDI 学习绑定有条目无法装载，已丢弃：{dropped}。合法条目照常生效；请修正或删除这些条目。" ); format!( "Some MIDI learn bindings in the settings file ({path}) could not be loaded and were dropped: {dropped}. Valid entries still apply --- fix or delete these entries." ); format!( "Certaines liaisons d'apprentissage MIDI du fichier de réglages ({path}) n'ont pas pu être chargées et ont été abandonnées : {dropped}. Les entrées valides s'appliquent toujours --- corrigez ou supprimez ces entrées." ); format!( "Algunos enlaces de aprendizaje MIDI del archivo de ajustes ({path}) no se pudieron cargar y se descartaron: {dropped}. Las entradas válidas siguen vigentes: corrija o elimine estas entradas." ); format!( "Alguns vínculos de aprendizado MIDI no arquivo de configurações ({path}) não puderam ser carregados e foram descartados: {dropped}. As entradas válidas continuam valendo --- corrija ou apague estas entradas." ); format!( "設定ファイル（{path}）の MIDI ラーン割り当てに読み込めない項目があり、破棄しました：{dropped}。有効な項目はそのまま有効です。これらの項目を直すか削除してください。" ); format!( "설정 파일({path})의 MIDI 학습 바인딩 중 불러올 수 없는 항목이 있어 버렸습니다: {dropped}. 유효한 항목은 그대로 적용됩니다. 해당 항목을 고치거나 삭제하세요." ); format!( "Некоторые привязки MIDI-обучения в файле настроек ({path}) не удалось загрузить, они отброшены: {dropped}. Действительные записи по-прежнему действуют --- исправьте или удалите эти записи." ); format!( "Einige MIDI-Learn-Zuordnungen in der Einstellungsdatei ({path}) konnten nicht geladen werden und wurden verworfen: {dropped}. Gültige Einträge gelten weiterhin --- korrigieren oder löschen Sie diese Einträge." ))
            }
            Self::TruncatedPluginStatus {
                path,
                kept,
                dropped,
            } => {
                let path = path.display();
                crate::l9!(lang; format!( "设置文件（{path}）里的插件禁用表超过上限 {kept} 条，装载时已截断丢弃 {dropped} 条，被丢弃的插件会重新变为可用；请删减禁用条目后重试。" ); format!( "The plug-in disable list in the settings file ({path}) exceeds the cap of {kept} entries; {dropped} entries were truncated away on load and those plug-ins become usable again --- trim the disable list and retry." ); format!( "La liste des plug-ins désactivés du fichier de réglages ({path}) dépasse le plafond de {kept} entrées ; {dropped} entrées ont été tronquées au chargement et ces plug-ins redeviennent utilisables --- réduisez la liste puis réessayez." ); format!( "La lista de plug-ins desactivados del archivo de ajustes ({path}) supera el límite de {kept} entradas; {dropped} entradas se truncaron al cargar y esos plug-ins vuelven a ser utilizables: reduzca la lista y reinténtelo." ); format!( "A lista de plug-ins desativados do arquivo de configurações ({path}) excede o limite de {kept} entradas; {dropped} entradas foram truncadas ao carregar e esses plug-ins voltam a ser utilizáveis --- reduza a lista e tente de novo." ); format!( "設定ファイル（{path}）のプラグイン無効化リストが上限 {kept} 件を超えています。読み込み時に {dropped} 件を切り捨てたため、それらのプラグインは再び使用可能になります。無効化項目を減らして再試行してください。" ); format!( "설정 파일({path})의 플러그인 비활성화 목록이 상한 {kept}개를 넘습니다. 불러올 때 {dropped}개를 잘라 버렸으므로 해당 플러그인은 다시 사용 가능해집니다. 비활성화 항목을 줄인 뒤 다시 시도하세요." ); format!( "Список отключённых плагинов в файле настроек ({path}) превышает предел в {kept} записей; при загрузке отброшено {dropped} записей, и эти плагины снова становятся доступными --- сократите список и повторите." ); format!( "Die Plugin-Deaktivierungsliste in der Einstellungsdatei ({path}) überschreitet die Obergrenze von {kept} Einträgen; {dropped} Einträge wurden beim Laden abgeschnitten und diese Plugins werden wieder nutzbar --- kürzen Sie die Liste und versuchen Sie es erneut." ))
            }
        }
    }
}

/// 待发设置警告台账（进程内；取走即清空，见 [`take_pending_warnings`]）。
static PENDING_WARNINGS: Mutex<Vec<SettingsWarning>> = Mutex::new(Vec::new());

fn record_warning(warning: SettingsWarning) {
    let mut pending = PENDING_WARNINGS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // 同一条警告在取走前只记一次：load/update 会反复读同一文件，
    // 未修复的坏值不该在每次写回时重复刷屏（T-FIX-2017677）。
    if !pending.contains(&warning) {
        pending.push(warning);
    }
}

/// 取走全部待发设置警告（取后台账清空）。UI 侧在每次设置写回动作之后
#[must_use]
pub fn take_pending_warnings() -> Vec<SettingsWarning> {
    let mut pending = PENDING_WARNINGS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::mem::take(&mut *pending)
}

/// 把一次设置写回失败记进待发警告（同时保留 stderr 行：无窗口 / CLI
pub fn record_save_failure(what: SaveFailureSubject, error: &io::Error) {
    let warning = SettingsWarning::SaveFailure {
        what,
        error: error.to_string(),
    };
    eprintln!("[yeban-app] {}", warning.message_in(Language::ZhCn));
    record_warning(warning);
}

/// 把一份已损坏的设置文件备份到同目录（`settings.json.corrupt-<毫秒>`）；
/// 同毫秒重名时依次避让为 `-1`、`-2`…（与草稿隔离/Doctor 同口径，
/// 见 `autosave::first_unused_backup_path`），绝不覆写已有备份；
/// 避让名试满则放弃备份并返回 `None`（调用方告警里 backup 为空，不静默）。
fn backup_corrupt_settings_file(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    backup_corrupt_settings_file_at(path, millis)
}

fn backup_corrupt_settings_file_at(
    path: &std::path::Path,
    millis: u128,
) -> Option<std::path::PathBuf> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let backup = crate::autosave::first_unused_backup_path(|attempt| {
        if attempt == 0 {
            path.with_file_name(format!("{file_name}.corrupt-{millis}"))
        } else {
            path.with_file_name(format!("{file_name}.corrupt-{millis}-{attempt}"))
        }
    })?;
    if std::fs::rename(path, &backup).is_ok() {
        return Some(backup);
    }
    if std::fs::copy(path, &backup).is_ok() {
        let _ = std::fs::remove_file(path);
        return Some(backup);
    }
    None
}

/// 设置内容：`language`（i18n 线）＋ `layout`（窗口布局线）＋
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    /// 用户显式选过的语言；`None` = 从未存过（首次启动走自动检测）。
    pub language: Option<Language>,
    /// 用户显式选过的主题；`None` = 从未存过（启动用 `Theme::default()`）。
    pub theme: Option<Theme>,
    /// 用户显式选过的纹理风格；`None` = 从未存过（启动用默认纹理）。
    pub texture: Option<crate::cli::Texture>,
    /// 已存的窗口布局；`None` = 从未存过（启动时不恢复，界面保持
    pub layout: Option<WindowLayout>,
    /// 最近打开过的工程（最近的在最前，上限
    pub recent_projects: Vec<RecentProject>,
    /// 帮助系统状态（新手引导与课程进度，类型与语义见
    pub help: HelpState,
    /// 调试输出开关（主菜单「设置 → 调试输出」的已存值，T-FIX-70）；
    pub debug_output: bool,
    /// 用户在「设置 → 音频」里选定的**输出**设备选择键（T-FIX-71 / T-FIX-2019865）：
    /// 显示名 + 稳定标识复合键（拼法见 `yeban_engine::device::device_selection_key`）；
    /// 旧版纯显示名值是 legacy 键，仍按名解析并在面板枚举时升级。
    pub audio_output_device: Option<String>,
    /// 用户选定的**输入**设备选择键（T-FIX-71 / T-FIX-2019865）：与输出侧同款语义，
    pub audio_input_device: Option<String>,
    /// Selected physical MIDI port on this machine. None disables GUI MIDI input.
    pub midi_input_device: Option<String>,
    /// Selected physical MIDI output port on this machine (T-FIX-2012328).
    pub midi_output_device: Option<String>,
    /// MIDI learn bindings on this machine (T-FIX-2012511, gap MIO-G04):
    pub midi_learn_bindings: Vec<crate::midi_learn::MidiLearnBinding>,
    /// T-FIX-157：编曲视图的跟随模式。`false`（默认）= Logic 经典 Catch
    pub scroll_in_play: bool,
    /// T-FIX-2005008：打开工程发现缺失音源时，是否先弹「智能下载」对话框。
    pub smart_download: Option<bool>,
    /// GitHub 代理加速开关：打开后，下载 GitHub 音源/资源时前置 gh-proxy 加速域名
    /// （解决国内跨境链路超时/龟速）。`None` = 从未设置过（默认关闭）。
    pub github_proxy: Option<bool>,
    /// T-FIX-2015929：用户点过「忽略，不再提醒」的工程（规范化绝对路径）。
    /// 只压掉**打开工程时自动弹出的救援面板**；轨道/检查器里的缺失标记与下载入口保留。
    pub ignored_missing_sounds_projects: Vec<String>,
    /// T-FIX-2002209：插件扫描禁用/忽略表（本机配置，不进工程）。
    pub plugin_status: Vec<PluginStatusEntry>,
    /// ⭐ T-FIX-2005295：输入延迟补偿（毫秒，本机校准值，不进工程）。
    pub input_latency_ms: Option<f32>,
    /// ⭐ T-FIX-2005100：用户在「设置 → 音频」里选定的**缓冲大小**（帧，本机
    pub audio_buffer_size: Option<u32>,
    /// ⭐ T-FIX-2005424：用户在「设置 → 音频」里选定的**设备采样率覆盖**
    pub audio_sample_rate: Option<u32>,
    /// 音频实时引擎多核并行工作线程覆盖（`None` = 自动，`Some(0)` = 单线程串行）。
    pub audio_parallel_workers: Option<u32>,
    /// 钢琴卷帘网格音符值下标（缺省 = `4` = 1/16）。
    pub roll_grid_note: Option<i32>,
    /// 钢琴卷帘网格修饰下标（缺省 = `0` = Straight）。
    pub roll_grid_mode: Option<i32>,
    /// 轨道高度全局缩放百分比（本机视图态；`None` = 未存过）。
    pub track_height_percent: Option<i32>,
    /// 时间轴横向缩放 ticks/pixel（本机视图态；`None` = 未存过）。
    pub roll_ticks_per_pixel: Option<i32>,
    /// 控制室 MONO 监听开关（本机视图态；`None` = 未存过）。
    pub control_room_mono: Option<bool>,
    /// 量化摇摆文本（0..=100，本机对话框记忆；`None` = 未存过）。
    pub quantize_swing: Option<String>,
    /// 量化强度文本（0..=100，本机对话框记忆；`None` = 未存过）。
    pub humanize_strength: Option<String>,
    /// 最近一次启动的 WAV 导出目标路径（本机记忆；下次启动据此清理异常中断残留的
    /// 同目标 `.yeban.tmp-*` 孤儿临时文件，避免 65MB 级残留跨会话滞留）。
    pub last_export_wav_path: Option<String>,
}

/// T-FIX-2005008：智能下载开关的启动判决（纯函数）。从未存过 ⇒ 默认开
#[must_use]
pub fn resolve_smart_download(stored: Option<bool>) -> bool {
    stored.unwrap_or(true)
}

/// GitHub 代理加速开关的启动判决（纯函数）。从未存过 ⇒ **默认关闭**：
/// 代理是可选的网络优化，且第三方代理有隐私/可用性取舍，交由用户显式开启。
#[must_use]
pub fn resolve_github_proxy(stored: Option<bool>) -> bool {
    stored.unwrap_or(false)
}

/// 一条「最近打开工程」记录：路径 + 最近一次打开时刻。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentProject {
    /// 工程文件的**规范化绝对路径**（最近清单的身份键）：显示名由消费方
    pub path: std::path::PathBuf,
    /// 最近一次打开的时刻（Unix 毫秒）。
    pub opened_at_unix_ms: u64,
}

/// 插件扫描禁用表的一条（T-FIX-2002209）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginStatusEntry {
    /// 扫描器给出的模块路径（与 `PluginRow.path` 同源）。
    pub path: String,
    /// 类标识十六进制；空串 = 模块级禁用。
    pub class_id: String,
    /// 类名（仅展示；模块级为空）。
    pub class_name: String,
    /// 厂商名（仅展示）。
    pub vendor: String,
    /// `instrument` / `effect` / `unknown`（仅展示）。
    pub kind: String,
    /// 是否禁用；正常只存 `true`，保留布尔便于未来“忽略一次/软禁用”。
    pub disabled: bool,
}

/// 插件禁用表上限：避免设置文件被异常扫描结果无限撑大。
pub const PLUGIN_STATUS_MAX: usize = 512;

impl PluginStatusEntry {
    /// 两条记录是否指向同一模块路径：按插件路径身份键比较（分隔符与
    /// Windows 大小写多写法同键，T-FIX-2019760），不看类标识。
    /// 空路径是无效条目，永不与任何条目同路径。
    #[must_use]
    pub fn same_path(&self, other: &Self) -> bool {
        !self.path.is_empty()
            && !other.path.is_empty()
            && yeban_plugin_host::plugin_path_key(&self.path, cfg!(windows))
                == yeban_plugin_host::plugin_path_key(&other.path, cfg!(windows))
    }

    /// 两个条目的身份是否相同：同模块路径（[`Self::same_path`]）且
    /// 类标识大小写不敏感。
    #[must_use]
    pub fn same_key(&self, other: &Self) -> bool {
        self.same_path(other) && self.class_id.eq_ignore_ascii_case(&other.class_id)
    }
}

/// 最近清单的上限：超出时从尾部（最旧）丢弃。
pub const RECENT_PROJECTS_MAX: usize = 10;

/// 「缺音源提醒不再弹出」工程清单上限（T-FIX-2015929）：
/// 防止设置文件被大量临时工程无限撑大；超出时丢最旧的一条。
pub const IGNORED_MISSING_SOUNDS_MAX: usize = 32;

/// 缺音源提醒忽略清单的工程身份：复用最近清单的身份键（同一份规范化/大小写口径）。
fn missing_sounds_project_identity(path: &std::path::Path) -> String {
    recent_project_key(path)
}

/// 忽略清单条目里工程身份与缺失集合指纹的分隔符（T-FIX-2019555）。
/// 裸身份条目 = 「忽略，不再提醒」的无条件抑制（旧数据同义）；
/// `身份 + 分隔符 + 指纹` = 「先不管」只对该缺失集合抑制，集合变化再弹。
const MISSING_SOUNDS_FINGERPRINT_SEP: char = '\u{1f}';

fn missing_sounds_entry_identity(entry: &str) -> &str {
    entry
        .split_once(MISSING_SOUNDS_FINGERPRINT_SEP)
        .map_or(entry, |(identity, _)| identity)
}

/// 清单是否抑制这个工程当前缺失集合的自动弹窗（纯函数，T-FIX-2019555）。
fn missing_sounds_suppressed(list: &[String], identity: &str, fingerprint: &str) -> bool {
    list.iter().any(
        |entry| match entry.split_once(MISSING_SOUNDS_FINGERPRINT_SEP) {
            Some((entry_identity, entry_fingerprint)) => {
                entry_identity == identity && entry_fingerprint == fingerprint
            }
            None => entry == identity,
        },
    )
}

/// 这个工程当前缺失集合的救援面板是否已被用户抑制（T-FIX-2015929/2019555）：
/// 「忽略，不再提醒」无条件抑制；「先不管」仅当缺失集合未变时抑制。
#[must_use]
pub fn is_missing_sounds_ignored_for(path: &std::path::Path, fingerprint: &str) -> bool {
    let identity = missing_sounds_project_identity(path);
    missing_sounds_suppressed(
        &load().ignored_missing_sounds_projects,
        &identity,
        fingerprint,
    )
}

/// 写入一条抑制记录（纯函数）。`fingerprint = None` 是无条件忽略，
/// 覆盖同工程的指纹条目；指纹条目不降级已有的无条件忽略。
fn apply_ignore_missing_sounds(list: &mut Vec<String>, identity: &str, fingerprint: Option<&str>) {
    if fingerprint.is_some() && list.iter().any(|entry| entry == identity) {
        return;
    }
    list.retain(|entry| missing_sounds_entry_identity(entry) != identity);
    match fingerprint {
        Some(fingerprint) => {
            list.push(format!(
                "{identity}{MISSING_SOUNDS_FINGERPRINT_SEP}{fingerprint}"
            ));
        }
        None => list.push(identity.to_owned()),
    }
    let excess = list.len().saturating_sub(IGNORED_MISSING_SOUNDS_MAX);
    list.drain(0..excess);
}

/// 记住「这个工程不再自动弹缺音源面板」（T-FIX-2015929）。
/// 返回是否真的落盘成功；失败时走 [`SettingsWarning::SaveFailure`] 同一套可见回执。
#[must_use]
pub fn ignore_missing_sounds_for_project(path: &std::path::Path) -> bool {
    let identity = missing_sounds_project_identity(path);
    match update(|settings| {
        apply_ignore_missing_sounds(
            &mut settings.ignored_missing_sounds_projects,
            &identity,
            None,
        );
    }) {
        Ok(_) => true,
        Err(error) => {
            record_save_failure(SaveFailureSubject::MissingSoundsDismissal, &error);
            false
        }
    }
}

/// 异步记住「这个工程不再自动弹缺音源面板」：立即更新内存缓存并后台串行落盘，不阻塞 UI 线程。
pub fn ignore_missing_sounds_for_project_async(path: &std::path::Path) {
    suppress_missing_sounds_async(path, None);
}

/// 异步记住「先不管」：只抑制当前缺失集合（指纹），集合变化后可再弹
/// （T-FIX-2019555）。同会话与重开工程都不再为同一集合弹窗。
pub fn defer_missing_sounds_for_project_async(path: &std::path::Path, fingerprint: &str) {
    suppress_missing_sounds_async(path, Some(fingerprint.to_owned()));
}

fn suppress_missing_sounds_async(path: &std::path::Path, fingerprint: Option<String>) {
    let raw_path = path.to_path_buf();
    let settings_file = settings_path();
    let quick_identity = recent_project_key(&raw_path);
    if let Ok(mut slot) = SETTINGS_CACHE.lock()
        && let Some(cached) = slot.as_mut()
        && cached.path == settings_file
    {
        apply_ignore_missing_sounds(
            &mut cached.settings.ignored_missing_sounds_projects,
            &quick_identity,
            fingerprint.as_deref(),
        );
    }
    let job: SettingsSaveJob = Box::new(move || {
        let identity = missing_sounds_project_identity(&raw_path);
        if let Err(error) = update_at_inner(&settings_file, false, |settings| {
            apply_ignore_missing_sounds(
                &mut settings.ignored_missing_sounds_projects,
                &identity,
                fingerprint.as_deref(),
            );
        }) {
            record_save_failure(SaveFailureSubject::MissingSoundsDismissal, &error);
        }
    });
    if let Err(std::sync::mpsc::SendError(fallback_job)) = settings_save_tx().send(job) {
        fallback_job();
    }
}

/// `\\?\C:\…` → `C:\…`；`\\?\UNC\srv\share\…` → `\\srv\share\…`；其它原样返回。
///
/// Windows 的 `canonicalize` 返回扩展长度路径，直接显示会给用户看一串 `\\?\`
/// 前缀；UNC 形式还原成普通的 `\\server\share`（T-FIX-2019287 F1）。
fn strip_verbatim_prefix(text: &str) -> String {
    // 旧记录可能叠了两层前缀（canonicalize 结果再被拼一次），剥到没有为止。
    let mut rest = text;
    loop {
        if let Some(unc) = rest.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        match rest.strip_prefix(r"\\?\") {
            Some(stripped) => rest = stripped,
            None => return rest.to_owned(),
        }
    }
}

/// 去重比较键：NTFS 大小写不敏感，Windows 上折小写，其它平台逐字比较。
///
/// `fold_case` 显式传入而不是直接读 `cfg!`，这样非 Windows 的测试主机也能
/// 覆盖 Windows 那一支（T-FIX-2019287 F1）。
fn recent_identity_key(display: &str, fold_case: bool) -> String {
    if fold_case {
        display.to_lowercase()
    } else {
        display.to_owned()
    }
}

/// 最近清单/缺音源忽略清单共用的**显示**路径：规范化绝对路径并剥 `\\?\` 前缀。
fn recent_project_display(path: &std::path::Path) -> String {
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(&resolved.to_string_lossy())
}

/// 身份键（落盘/比较用）：显示路径 + 平台大小写口径。
fn recent_project_key(path: &std::path::Path) -> String {
    recent_identity_key(&recent_project_display(path), cfg!(windows))
}

/// **已存记录**的比较键：旧记录可能还带 `\\?\` 前缀，先剥再按平台折大小写。
fn stored_recent_key(path: &std::path::Path) -> String {
    recent_identity_key(
        &strip_verbatim_prefix(&path.to_string_lossy()),
        cfg!(windows),
    )
}

/// 把一次打开记进最近清单（纯函数）：同身份旧记录先摘掉，新记录插到
#[must_use]
pub fn touch_recent_project(
    list: &[RecentProject],
    path: &std::path::Path,
    opened_at_unix_ms: u64,
) -> Vec<RecentProject> {
    // 存**显示路径**（保留用户原始大小写、不带 `\\?\`），比较用身份键：
    // Windows 上 `C:\Music\Song.yeban` 与 `c:\music\song.yeban` 是同一条。
    let display = recent_project_display(path);
    let key = recent_identity_key(&display, cfg!(windows));
    let mut out: Vec<RecentProject> = Vec::with_capacity(list.len() + 1);
    out.push(RecentProject {
        path: std::path::PathBuf::from(&display),
        opened_at_unix_ms,
    });
    for entry in list {
        if stored_recent_key(&entry.path) != key {
            out.push(entry.clone());
        }
    }
    out.truncate(RECENT_PROJECTS_MAX);
    out
}

/// 窗口几何（**物理像素**，与 `slint::Window::size` / `position` 的口径
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowGeometry {
    /// 窗口左上角 x（物理像素，可为负 —— 多显示器时副屏在主屏左侧）。
    pub x: i32,
    /// 窗口左上角 y（物理像素）。
    pub y: i32,
    /// 窗口宽（物理像素）。最大化时这是最大化后的尺寸（Slint 不暴露
    pub width: u32,
    /// 窗口高（物理像素），口径同 `width`。
    pub height: u32,
    /// 退出时是否最大化。
    pub maximized: bool,
    /// 保存时的窗口缩放比 ×1000（物理 → 逻辑的除数，T-FIX-2019200）。
    ///
    /// 恢复时用**它**把保存的物理尺寸折回逻辑尺寸 ⇒ DPI 变化后窗口的逻辑
    /// 大小不变；缺失（旧设置文件）时回退当前缩放比并响亮度记日志。
    pub scale_milli: Option<u32>,
}

/// 窗口缩放比的合法档（×1000）：0.5 × … × 4 ×（Windows 可到 5 倍）。
pub const WINDOW_SCALE_MILLI_RANGE: std::ops::RangeInclusive<u32> = 500..=5000;

/// 五条面板尺寸的钳位界（逻辑像素）：与 `ui/app.slint` 拖拽处理器里的
pub const LEFT_PANEL_WIDTH_RANGE: (f32, f32) = (200.0, 380.0);
/// 同 [`LEFT_PANEL_WIDTH_RANGE`]。
pub const CLIP_MATRIX_WIDTH_RANGE: (f32, f32) = (180.0, 360.0);
/// 同 [`LEFT_PANEL_WIDTH_RANGE`]。
pub const CONTROL_ROOM_WIDTH_RANGE: (f32, f32) = (160.0, 300.0);
/// 同 [`LEFT_PANEL_WIDTH_RANGE`]。
pub const LOWER_DOCK_HEIGHT_RANGE: (f32, f32) = (180.0, 480.0);
/// 同 [`LEFT_PANEL_WIDTH_RANGE`]。
pub const TRACK_HEADERS_WIDTH_RANGE: (f32, f32) = (180.0, 320.0);

/// 窗口布局快照：字段与 `ui/app.slint` 的 `MainWindow` 属性一一对应
#[derive(Debug, Clone, PartialEq)]
pub struct WindowLayout {
    /// 窗口几何；`None` = 没有可恢复的几何（快照恒为 `Some`，
    pub window: Option<WindowGeometry>,
    /// 左栏（检查器/音色库）宽，逻辑像素。
    pub left_panel_width: f32,
    /// Clip 激发矩阵抽屉宽，逻辑像素。
    pub clip_matrix_width: f32,
    /// 监听控制室栏宽，逻辑像素。
    pub control_room_width: f32,
    /// 底部统一坞高，逻辑像素。
    pub lower_dock_height: f32,
    /// 编曲区轨道头列宽，逻辑像素。
    pub track_headers_width: f32,
    /// 左栏检查器是否显示。
    pub show_left_inspector: bool,
    /// Clip 激发矩阵是否显示。
    pub show_clip_matrix: bool,
    /// 底部统一坞是否显示。
    pub show_lower_dock: bool,
    /// 监听控制室是否显示。
    pub show_control_room: bool,
    /// 左栏标签页，闭集 `"inspector" | "browser"`。
    pub left_panel_tab: String,
    /// 底部控制台标签页（0 卷帘 / 1 混音 / 2 设备 / 3 堆叠，
    pub console_tab: i32,
    /// 底部控制台是否最大化（占满下半区）。
    pub console_maximized: bool,
}

impl Default for WindowLayout {
    /// .slint 初值：`ui/app.slint` 里 `MainWindow` 各属性的默认值
    fn default() -> Self {
        WindowLayout {
            window: None,
            left_panel_width: 256.0,
            clip_matrix_width: 240.0,
            control_room_width: 200.0,
            lower_dock_height: 320.0,
            track_headers_width: 240.0,
            show_left_inspector: true,
            show_clip_matrix: false,
            show_lower_dock: true,
            show_control_room: false,
            left_panel_tab: "browser".to_owned(),
            console_tab: 0,
            console_maximized: false,
        }
    }
}

/// 平台配置目录（`dirs` 风格，不引新依赖：三个平台各三行 env 读法）。
fn config_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg));
        }
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
    }
}

/// 设置文件路径：测试隔离变量优先，否则平台配置目录下
#[must_use]
pub fn settings_path() -> PathBuf {
    if let Some(overridden) = std::env::var_os(SETTINGS_PATH_ENV)
        && !overridden.is_empty()
    {
        return PathBuf::from(overridden);
    }
    config_dir()
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join(SETTINGS_DIR_NAME)
        .join(SETTINGS_FILE_NAME)
}

/// 只剥文件头**一个** U+FEFF（T-FIX-2019269 F1）。
fn strip_leading_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// 从 `path` 读设置：文件不存在 ⇒ 默认设置（全 `None`），调用方按
#[must_use]
pub fn load_from(path: &std::path::Path) -> Settings {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Settings::default();
        }
        Err(error) => {
            record_warning(SettingsWarning::UnreadableFile {
                path: path.to_path_buf(),
                error: error.to_string(),
            });
            return Settings::default();
        }
    };
    // T-FIX-2019269 F1：Windows 记事本/VS Code 的「UTF-8 with BOM」会在文件头留一个
    // U+FEFF，`serde_json` 直接判语法错误 ⇒ 整份设置被当损坏改名并回落默认
    // （语言/主题/设备/MIDI 绑定全丢）。只剥**文件头一个** BOM，正文里的 FEFF 原样保留。
    let text = strip_leading_bom(&text);
    let value = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value) => value,
        Err(error) => {
            let backup = backup_corrupt_settings_file(path);
            record_warning(SettingsWarning::CorruptFile {
                path: path.to_path_buf(),
                backup,
                error: Some(error.to_string()),
            });
            return Settings::default();
        }
    };
    if !value.is_object() {
        let backup = backup_corrupt_settings_file(path);
        record_warning(SettingsWarning::CorruptFile {
            path: path.to_path_buf(),
            backup,
            error: None,
        });
        return Settings::default();
    }
    // T-FIX-2018303：未知顶层键不得静默——点名告警并说明写回时会被删除。
    if let Some(object) = value.as_object() {
        let mut unknown: Vec<String> = object
            .keys()
            .filter(|key| !SETTINGS_KNOWN_KEYS.contains(&key.as_str()))
            .cloned()
            .collect();
        if !unknown.is_empty() {
            unknown.sort();
            let warning = SettingsWarning::UnknownKeys {
                path: path.to_path_buf(),
                keys: unknown,
            };
            eprintln!("[yeban-app] {}", warning.message_in(Language::ZhCn));
            record_warning(warning);
        }
    }
    Settings {
        language: value
            .get("language")
            .and_then(|name| name.as_str())
            .and_then(Language::from_name),
        theme: value
            .get("theme")
            .and_then(|name| name.as_str())
            .and_then(Theme::from_name),
        texture: value
            .get("texture")
            .and_then(|name| name.as_str())
            .and_then(crate::cli::Texture::from_name),
        layout: parse_layout(&value),
        recent_projects: parse_recent_projects(&value),
        help: parse_help_state(&value),
        debug_output: value
            .get("debug_output")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        audio_output_device: parse_audio_device_name(&value, "audio_output_device"),
        audio_input_device: parse_audio_device_name(&value, "audio_input_device"),
        midi_input_device: parse_audio_device_name(&value, "midi_input_device"),
        midi_output_device: parse_audio_device_name(&value, "midi_output_device"),
        midi_learn_bindings: parse_midi_learn_bindings(&value, path),
        scroll_in_play: value
            .get("scroll_in_play")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        smart_download: value
            .get("smart_download")
            .and_then(serde_json::Value::as_bool),
        github_proxy: value
            .get("github_proxy")
            .and_then(serde_json::Value::as_bool),
        ignored_missing_sounds_projects: parse_ignored_missing_sounds_projects(&value),
        plugin_status: parse_plugin_status(&value, path),
        input_latency_ms: parse_input_latency_ms(&value),
        audio_buffer_size: parse_audio_buffer_size(&value),
        audio_sample_rate: parse_audio_sample_rate(&value, path),
        audio_parallel_workers: parse_audio_parallel_workers(&value),
        roll_grid_note: value
            .get("roll_grid_note")
            .and_then(serde_json::Value::as_i64)
            .and_then(|v| i32::try_from(v).ok()),
        roll_grid_mode: value
            .get("roll_grid_mode")
            .and_then(serde_json::Value::as_i64)
            .and_then(|v| i32::try_from(v).ok()),
        track_height_percent: value
            .get("track_height_percent")
            .and_then(serde_json::Value::as_i64)
            .and_then(|v| i32::try_from(v).ok()),
        roll_ticks_per_pixel: value
            .get("roll_ticks_per_pixel")
            .and_then(serde_json::Value::as_i64)
            .and_then(|v| i32::try_from(v).ok()),
        control_room_mono: value
            .get("control_room_mono")
            .and_then(serde_json::Value::as_bool),
        quantize_swing: value
            .get("quantize_swing")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        humanize_strength: value
            .get("humanize_strength")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        last_export_wav_path: value
            .get("last_export_wav_path")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned),
    }
}

/// 解析 MIDI 学习绑定（T-FIX-2017778，审计620 F-07）：合法条目照常
/// 装载；无效 target、controller 越界、重复、超上限的条目逐条具名
/// 响亮告警（stderr + 待发警告台账），不得静默丢弃。
fn parse_midi_learn_bindings(
    root: &serde_json::Value,
    path: &std::path::Path,
) -> Vec<crate::midi_learn::MidiLearnBinding> {
    let parsed = crate::midi_learn::parse_bindings(root);
    if !parsed.dropped.is_empty() {
        let warning = SettingsWarning::DroppedMidiLearnBindings {
            path: path.to_path_buf(),
            dropped: parsed.dropped,
        };
        eprintln!("[yeban-app] {}", warning.message_in(Language::ZhCn));
        record_warning(warning);
    }
    parsed.bindings
}

/// 解析一个音频设备名键（T-FIX-71）：是字符串且非空 ⇒ `Some`；
fn parse_audio_device_name(root: &serde_json::Value, key: &str) -> Option<String> {
    root.get(key)
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// ⭐ T-FIX-2005295：解析输入延迟（毫秒）。只接受 `0..=MAX_INPUT_LATENCY_MS`
fn parse_input_latency_ms(root: &serde_json::Value) -> Option<f32> {
    let value = root.get("input_latency_ms")?.as_f64()?;
    let value = value as f32;
    (value.is_finite() && (0.0..=MAX_INPUT_LATENCY_MS).contains(&value)).then_some(value)
}

/// ⭐ T-FIX-2005100：解析缓冲大小（帧）。只接受 `AUDIO_BUFFER_SIZE_OPTIONS`
fn parse_audio_buffer_size(root: &serde_json::Value) -> Option<u32> {
    let value = root.get("audio_buffer_size")?.as_u64()?;
    let value = u32::try_from(value).ok()?;
    AUDIO_BUFFER_SIZE_OPTIONS.contains(&value).then_some(value)
}

/// ⭐ T-FIX-2005424：解析设备采样率覆盖（Hz）。只接受 `SampleRate::ALL`
/// 五档；键缺失或为 `null` 表示未覆盖（静默 `None`），但只要写了值却
/// 不是五档之一（非五档数值、非数字、越界），就响亮告警并忽略该值
/// 回落「跟随工程」，不得静默丢弃（T-FIX-2017677，审计565）。
fn parse_audio_sample_rate(root: &serde_json::Value, path: &std::path::Path) -> Option<u32> {
    let raw = root.get("audio_sample_rate")?;
    if raw.is_null() {
        return None;
    }
    let supported = raw
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| {
            yeban_model::SampleRate::ALL
                .iter()
                .any(|rate| rate.hz() == *value)
        });
    if supported.is_none() {
        let warning = SettingsWarning::UnsupportedAudioSampleRate {
            path: path.to_path_buf(),
            value: raw.to_string(),
        };
        eprintln!("[yeban-app] {}", warning.message_in(Language::ZhCn));
        record_warning(warning);
    }
    supported
}

/// 解析音频多核并行工作线程覆盖（`0..=64`；`None` = 自动）。
fn parse_audio_parallel_workers(root: &serde_json::Value) -> Option<u32> {
    let value = root.get("audio_parallel_workers")?.as_u64()?;
    let value = u32::try_from(value).ok()?;
    (value <= 64).then_some(value)
}

/// ⭐ T-FIX-2005100：本次开设备腿的生效缓冲帧数（纯函数）。已存档位优先
#[must_use]
pub fn resolve_audio_buffer_frames(stored: Option<u32>, project_frames: u32) -> u32 {
    stored
        .filter(|frames| AUDIO_BUFFER_SIZE_OPTIONS.contains(frames))
        .unwrap_or(project_frames)
}

/// 解析「缺音源提醒不再弹出」的工程路径清单（T-FIX-2015929）。
/// 逐项容错：空串/非字符串丢弃，重复项去重；保留最近写入的顺序（旧→新）。
fn parse_ignored_missing_sounds_projects(root: &serde_json::Value) -> Vec<String> {
    let Some(items) = root
        .get("ignored_missing_sounds_projects")
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let Some(path) = item.as_str().map(str::trim).filter(|path| !path.is_empty()) else {
            continue;
        };
        if !out.iter().any(|existing| existing == path) {
            out.push(path.to_owned());
        }
    }
    let excess = out.len().saturating_sub(IGNORED_MISSING_SOUNDS_MAX);
    out.drain(0..excess);
    out
}

/// 解析插件禁用表（T-FIX-2002209）。逐项容错：路径为空 / 类型不对的条目丢弃；
/// 超过上限的条目在装载时截断，但必须响亮告警并点名截断条数
/// （T-FIX-2019855），不得静默丢弃。
fn parse_plugin_status(root: &serde_json::Value, path: &std::path::Path) -> Vec<PluginStatusEntry> {
    let mut out: Vec<PluginStatusEntry> = Vec::new();
    let items = some_or_return!(
        root.get("plugin_status")
            .and_then(serde_json::Value::as_array),
        out
    );
    for item in items {
        let object = some_or_continue!(item.as_object());
        let path = object
            .get("path")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned);
        let path = some_or_continue!(path);
        let class_id = object
            .get("class_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let class_name = object
            .get("class_name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let vendor = object
            .get("vendor")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let kind = object
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let disabled = object
            .get("disabled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        if !disabled {
            continue;
        }
        let entry = PluginStatusEntry {
            path,
            class_id,
            class_name,
            vendor,
            kind,
            disabled: true,
        };
        if out.iter().any(|existing| existing.same_key(&entry)) {
            continue;
        }
        out.push(entry);
    }
    if out.len() > PLUGIN_STATUS_MAX {
        let dropped = out.len() - PLUGIN_STATUS_MAX;
        out.truncate(PLUGIN_STATUS_MAX);
        let warning = SettingsWarning::TruncatedPluginStatus {
            path: path.to_path_buf(),
            kept: PLUGIN_STATUS_MAX,
            dropped,
        };
        eprintln!("[yeban-app] {}", warning.message_in(Language::ZhCn));
        record_warning(warning);
    }
    out
}

/// 一条禁用记录写成设置 JSON。
fn plugin_status_to_json(entry: &PluginStatusEntry) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    object.insert(
        "path".to_owned(),
        serde_json::Value::String(entry.path.clone()),
    );
    if !entry.class_id.is_empty() {
        object.insert(
            "class_id".to_owned(),
            serde_json::Value::String(entry.class_id.clone()),
        );
    }
    if !entry.class_name.is_empty() {
        object.insert(
            "class_name".to_owned(),
            serde_json::Value::String(entry.class_name.clone()),
        );
    }
    if !entry.vendor.is_empty() {
        object.insert(
            "vendor".to_owned(),
            serde_json::Value::String(entry.vendor.clone()),
        );
    }
    if !entry.kind.is_empty() {
        object.insert(
            "kind".to_owned(),
            serde_json::Value::String(entry.kind.clone()),
        );
    }
    object.insert("disabled".to_owned(), serde_json::json!(true));
    serde_json::Value::Object(object)
}

/// 把一条最近工程记录写成 JSON：UTF-8 路径保留可读的 `path`；
#[cfg(unix)]
fn recent_project_to_json(entry: &RecentProject) -> Option<serde_json::Value> {
    use std::os::unix::ffi::OsStrExt;
    let mut object = serde_json::Map::new();
    if let Some(text) = entry.path.to_str() {
        object.insert(
            "path".to_owned(),
            serde_json::Value::String(text.to_owned()),
        );
    }
    object.insert(
        "path_bytes".to_owned(),
        serde_json::Value::Array(
            entry
                .path
                .as_os_str()
                .as_bytes()
                .iter()
                .map(|byte| serde_json::json!(byte))
                .collect(),
        ),
    );
    object.insert(
        "opened_at_unix_ms".to_owned(),
        serde_json::json!(entry.opened_at_unix_ms),
    );
    Some(serde_json::Value::Object(object))
}

/// 非 Unix 平台没有可移植的 `OsStr` 字节表示 ⇒ 只写 UTF-8 `path`；
#[cfg(not(unix))]
fn recent_project_to_json(entry: &RecentProject) -> Option<serde_json::Value> {
    let text = entry.path.to_str()?;
    Some(serde_json::json!({
        "path": text,
        "opened_at_unix_ms": entry.opened_at_unix_ms,
    }))
}

/// 从一条最近记录里取回路径：优先 `path_bytes`（Unix 逐字节），
fn recent_project_path_from_json(item: &serde_json::Value) -> Option<std::path::PathBuf> {
    #[cfg(unix)]
    if let Some(bytes) = item.get("path_bytes") {
        use std::os::unix::ffi::OsStringExt;
        let array = bytes.as_array()?;
        let mut out = Vec::with_capacity(array.len());
        for value in array {
            out.push(u8::try_from(value.as_u64()?).ok()?);
        }
        if out.is_empty() {
            return None;
        }
        return Some(std::path::PathBuf::from(std::ffi::OsString::from_vec(out)));
    }
    let path = item.get("path").and_then(|value| value.as_str())?;
    if path.is_empty() {
        return None;
    }
    Some(std::path::PathBuf::from(path))
}

/// 解析 `recent_projects` 键：键缺失 / 不是数组 ⇒ 空清单；逐条容错
fn parse_recent_projects(root: &serde_json::Value) -> Vec<RecentProject> {
    let items = some_or_return!(
        root.get("recent_projects").and_then(|v| v.as_array()),
        Vec::new()
    );
    let mut out: Vec<RecentProject> = Vec::new();
    for item in items {
        let path = some_or_continue!(recent_project_path_from_json(item));
        let display = recent_project_display(&path);
        let key = recent_identity_key(&display, cfg!(windows));
        if out
            .iter()
            .any(|entry| stored_recent_key(&entry.path) == key)
        {
            continue;
        }
        let opened_at_unix_ms = item
            .get("opened_at_unix_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        // 落盘/显示都用剥过前缀的路径，旧文件里的 `\\?\` 记录这次就被洗掉。
        out.push(RecentProject {
            path: std::path::PathBuf::from(display),
            opened_at_unix_ms,
        });
        if out.len() >= RECENT_PROJECTS_MAX {
            break;
        }
    }
    out
}

/// 解析 `help` 键：键缺失 / 不是对象 ⇒ 默认状态（从未存过）；
fn parse_help_state(root: &serde_json::Value) -> HelpState {
    let object = some_or_return!(
        root.get("help").and_then(|v| v.as_object()),
        HelpState::default()
    );
    if let Some(version) = object.get("version").and_then(serde_json::Value::as_u64)
        && version > u64::from(crate::help_state::HELP_STATE_VERSION)
    {
        return HelpState::default();
    }
    let mut state = HelpState::default();
    state.onboarding_dismissed =
        json_bool(object, "onboarding_dismissed").unwrap_or(state.onboarding_dismissed);
    state.onboarding_finished =
        json_bool(object, "onboarding_finished").unwrap_or(state.onboarding_finished);
    if let Some(lessons) = object.get("lessons").and_then(|v| v.as_object()) {
        for (id, entry) in lessons {
            let entry = some_or_continue!(entry.as_object());
            state.lessons.insert(
                id.clone(),
                crate::help_state::LessonProgress {
                    steps_done: entry
                        .get("steps_done")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok())
                        .unwrap_or(0),
                    finished: json_bool(entry, "finished").unwrap_or(false),
                },
            );
        }
    }
    state.active_lesson = object.get("active_lesson").and_then(parse_active_lesson);
    state
}

/// 解析 `help.active_lesson`：`lesson_id` 缺失 / 为空 ⇒ `None`
fn parse_active_lesson(value: &serde_json::Value) -> Option<crate::help_state::ActiveLesson> {
    let object = value.as_object()?;
    let lesson_id = object.get("lesson_id").and_then(|v| v.as_str())?;
    if lesson_id.is_empty() {
        return None;
    }
    let baseline_track_ids = object
        .get("baseline_track_ids")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let current_step = object
        .get("current_step")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    Some(crate::help_state::ActiveLesson {
        lesson_id: lesson_id.to_owned(),
        baseline_track_ids,
        current_step,
    })
}

/// 取一个有限 f32 字段（JSON 数字）；缺失 / 类型错 / 非有限 ⇒ `None`。
fn json_f32(object: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<f32> {
    object
        .get(key)
        .and_then(serde_json::Value::as_f64)
        .map(|value| value as f32)
        .filter(|value| value.is_finite())
}

/// 取一个 bool 字段；缺失 / 类型错 ⇒ `None`。
fn json_bool(object: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<bool> {
    object.get(key).and_then(serde_json::Value::as_bool)
}

/// 尺寸字段的读法：有合法数字就钳回拖拽界内，没有就落回默认值。
fn clamped_size(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    range: (f32, f32),
    default: f32,
) -> f32 {
    json_f32(object, key).map_or(default, |value| value.clamp(range.0, range.1))
}

/// 读保存的窗口缩放比（×1000）；缺失或越界 ⇒ `None`（恢复时回退当前缩放比）。
fn parse_window_scale_milli(object: &serde_json::Map<String, serde_json::Value>) -> Option<u32> {
    let value = object.get("scale_milli")?.as_u64()?;
    let value = u32::try_from(value).ok()?;
    WINDOW_SCALE_MILLI_RANGE.contains(&value).then_some(value)
}

/// 解析窗口几何：四个数（x / y / width / height）任一缺失、类型错或
fn parse_window_geometry(value: &serde_json::Value) -> Option<WindowGeometry> {
    let object = value.as_object()?;
    let width = object.get("width").and_then(serde_json::Value::as_u64)?;
    let height = object.get("height").and_then(serde_json::Value::as_u64)?;
    if !(320..=16384).contains(&width) || !(240..=16384).contains(&height) {
        return None;
    }
    let x = object.get("x").and_then(serde_json::Value::as_i64)?;
    let y = object.get("y").and_then(serde_json::Value::as_i64)?;
    if !(-10000..=10000).contains(&x) || !(-10000..=10000).contains(&y) {
        return None;
    }
    Some(WindowGeometry {
        x: i32::try_from(x).ok()?,
        y: i32::try_from(y).ok()?,
        width: u32::try_from(width).ok()?,
        height: u32::try_from(height).ok()?,
        maximized: json_bool(object, "maximized").unwrap_or(false),
        scale_milli: parse_window_scale_milli(object),
    })
}

/// 解析 `layout` 键：键缺失 / 不是对象 ⇒ `None`（没有已存布局）；
fn parse_layout(root: &serde_json::Value) -> Option<WindowLayout> {
    let object = root.get("layout")?.as_object()?;
    let defaults = WindowLayout::default();
    let mut layout = WindowLayout {
        window: object.get("window").and_then(parse_window_geometry),
        ..defaults.clone()
    };
    layout.left_panel_width = clamped_size(
        object,
        "left_panel_width",
        LEFT_PANEL_WIDTH_RANGE,
        defaults.left_panel_width,
    );
    layout.clip_matrix_width = clamped_size(
        object,
        "clip_matrix_width",
        CLIP_MATRIX_WIDTH_RANGE,
        defaults.clip_matrix_width,
    );
    layout.control_room_width = clamped_size(
        object,
        "control_room_width",
        CONTROL_ROOM_WIDTH_RANGE,
        defaults.control_room_width,
    );
    layout.lower_dock_height = clamped_size(
        object,
        "lower_dock_height",
        LOWER_DOCK_HEIGHT_RANGE,
        defaults.lower_dock_height,
    );
    layout.track_headers_width = clamped_size(
        object,
        "track_headers_width",
        TRACK_HEADERS_WIDTH_RANGE,
        defaults.track_headers_width,
    );
    layout.show_left_inspector =
        json_bool(object, "show_left_inspector").unwrap_or(defaults.show_left_inspector);
    layout.show_clip_matrix =
        json_bool(object, "show_clip_matrix").unwrap_or(defaults.show_clip_matrix);
    layout.show_lower_dock =
        json_bool(object, "show_lower_dock").unwrap_or(defaults.show_lower_dock);
    layout.show_control_room =
        json_bool(object, "show_control_room").unwrap_or(defaults.show_control_room);
    if let Some(tab) = object
        .get("left_panel_tab")
        .and_then(serde_json::Value::as_str)
        && (tab == "inspector" || tab == "browser")
    {
        layout.left_panel_tab = tab.to_owned();
    }
    if let Some(tab) = object
        .get("console_tab")
        .and_then(serde_json::Value::as_i64)
        && (0..=3).contains(&tab)
    {
        layout.console_tab = i32::try_from(tab).unwrap_or(defaults.console_tab);
    }
    layout.console_maximized =
        json_bool(object, "console_maximized").unwrap_or(defaults.console_maximized);
    Some(layout)
}

/// 把布局序列化成 JSON 值（字段名与 [`parse_layout`] 的读法一一对应）。
fn layout_to_json(layout: &WindowLayout) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    if let Some(window) = layout.window {
        object.insert(
            "window".to_owned(),
            serde_json::json!({
                "x": window.x,
                "y": window.y,
                "width": window.width,
                "height": window.height,
                "maximized": window.maximized,
                "scale_milli": window.scale_milli,
            }),
        );
    }
    object.insert(
        "left_panel_width".to_owned(),
        serde_json::json!(layout.left_panel_width),
    );
    object.insert(
        "clip_matrix_width".to_owned(),
        serde_json::json!(layout.clip_matrix_width),
    );
    object.insert(
        "control_room_width".to_owned(),
        serde_json::json!(layout.control_room_width),
    );
    object.insert(
        "lower_dock_height".to_owned(),
        serde_json::json!(layout.lower_dock_height),
    );
    object.insert(
        "track_headers_width".to_owned(),
        serde_json::json!(layout.track_headers_width),
    );
    object.insert(
        "show_left_inspector".to_owned(),
        serde_json::json!(layout.show_left_inspector),
    );
    object.insert(
        "show_clip_matrix".to_owned(),
        serde_json::json!(layout.show_clip_matrix),
    );
    object.insert(
        "show_lower_dock".to_owned(),
        serde_json::json!(layout.show_lower_dock),
    );
    object.insert(
        "show_control_room".to_owned(),
        serde_json::json!(layout.show_control_room),
    );
    object.insert(
        "left_panel_tab".to_owned(),
        serde_json::Value::String(layout.left_panel_tab.clone()),
    );
    object.insert(
        "console_tab".to_owned(),
        serde_json::json!(layout.console_tab),
    );
    object.insert(
        "console_maximized".to_owned(),
        serde_json::json!(layout.console_maximized),
    );
    serde_json::Value::Object(object)
}

/// 把帮助状态序列化成 JSON 值（字段名与 [`parse_help_state`] 的读法
fn help_to_json(state: &HelpState) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    object.insert("version".to_owned(), serde_json::json!(state.version));
    object.insert(
        "onboarding_dismissed".to_owned(),
        serde_json::json!(state.onboarding_dismissed),
    );
    object.insert(
        "onboarding_finished".to_owned(),
        serde_json::json!(state.onboarding_finished),
    );
    let lessons: serde_json::Map<String, serde_json::Value> = state
        .lessons
        .iter()
        .map(|(id, progress)| {
            (
                id.clone(),
                serde_json::json!({
                    "steps_done": progress.steps_done,
                    "finished": progress.finished,
                }),
            )
        })
        .collect();
    object.insert("lessons".to_owned(), serde_json::Value::Object(lessons));
    if let Some(active) = &state.active_lesson {
        object.insert(
            "active_lesson".to_owned(),
            serde_json::json!({
                "lesson_id": active.lesson_id,
                "baseline_track_ids": active.baseline_track_ids,
                "current_step": active.current_step,
            }),
        );
    }
    serde_json::Value::Object(object)
}

type SettingsFileStamp = Option<(std::time::SystemTime, u64)>;

struct CachedSettings {
    path: PathBuf,
    stamp: SettingsFileStamp,
    settings: Settings,
}

static SETTINGS_CACHE: Mutex<Option<CachedSettings>> = Mutex::new(None);

fn settings_file_stamp(path: &Path) -> SettingsFileStamp {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some((modified, meta.len()))
}

fn cache_settings(path: &Path, stamp: SettingsFileStamp, settings: &Settings) {
    if let Ok(mut slot) = SETTINGS_CACHE.lock() {
        *slot = Some(CachedSettings {
            path: path.to_path_buf(),
            stamp,
            settings: settings.clone(),
        });
    }
}

/// 从默认路径读设置（见 [`load_from`] 的容错口径）。
///
/// 写盘走原子 `rename`，因此只读路径无需先抢跨进程排他写锁；仅当 `recent_projects`
/// 确实有失效路径需要落盘裁剪时才加锁写回。文件元数据未变且在缓存有效期内时直接命中内存缓存。
#[must_use]
pub fn load() -> Settings {
    let path = settings_path();
    let stamp = settings_file_stamp(&path);
    if let Ok(slot) = SETTINGS_CACHE.lock()
        && let Some(cached) = slot.as_ref()
        && cached.path == path
        && cached.stamp == stamp
    {
        return cached.settings.clone();
    }
    let settings = load_from(&path);
    cache_settings(&path, stamp, &settings);
    settings
}

fn update_at_inner(
    path: &Path,
    prune_recents: bool,
    mutate: impl FnOnce(&mut Settings),
) -> io::Result<Settings> {
    let updated = with_settings_lock(path, || {
        let mut settings = load_from(path);
        if prune_recents {
            let pruned = prune_recent_projects(&settings.recent_projects);
            if pruned != settings.recent_projects {
                settings.recent_projects = pruned;
            }
        }
        mutate(&mut settings);
        save_to_unlocked(path, &settings)?;
        Ok(settings)
    })?;
    cache_settings(path, settings_file_stamp(path), &updated);
    Ok(updated)
}

/// 在锁内做一次读-改-写：所有字段变更都基于锁内刚读到的完整设置。
/// 非最近工程相关写入不再无条件 `stat()` 全部最近工程路径，避免断连外置盘/NAS 拖慢偏好保存。
pub(crate) fn update_at(path: &Path, mutate: impl FnOnce(&mut Settings)) -> io::Result<Settings> {
    update_at_inner(path, false, mutate)
}

/// 在默认设置文件上做一次读-改-写（供 `help_state` 等同 crate 调用）。
pub(crate) fn update(mutate: impl FnOnce(&mut Settings)) -> io::Result<Settings> {
    update_at(&settings_path(), mutate)
}

fn update_with_recent_prune(mutate: impl FnOnce(&mut Settings)) -> io::Result<Settings> {
    update_at_inner(&settings_path(), true, mutate)
}

type SettingsSaveJob = Box<dyn FnOnce() + Send + 'static>;

fn settings_save_tx() -> &'static std::sync::mpsc::Sender<SettingsSaveJob> {
    static TX: std::sync::OnceLock<std::sync::mpsc::Sender<SettingsSaveJob>> =
        std::sync::OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<SettingsSaveJob>();
        let _ = std::thread::Builder::new()
            .name("yeban-settings-save".to_owned())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            });
        tx
    })
}

fn enqueue_settings_save_inner(
    subject: SaveFailureSubject,
    prune_recents: bool,
    mutate: impl Fn(&mut Settings) + Send + Sync + 'static,
) {
    let path = settings_path();
    if let Ok(mut slot) = SETTINGS_CACHE.lock()
        && let Some(cached) = slot.as_mut()
        && cached.path == path
    {
        mutate(&mut cached.settings);
    }
    let job: SettingsSaveJob = Box::new(move || {
        if let Err(error) = update_at_inner(&path, prune_recents, |settings| mutate(settings)) {
            record_save_failure(subject, &error);
        }
    });
    if let Err(std::sync::mpsc::SendError(fallback_job)) = settings_save_tx().send(job) {
        fallback_job();
    }
}

fn enqueue_settings_save(
    subject: SaveFailureSubject,
    mutate: impl Fn(&mut Settings) + Send + Sync + 'static,
) {
    enqueue_settings_save_inner(subject, false, mutate);
}

/// 读当前插件禁用表（T-FIX-2002209）。路径与锁口径和 `load()` 相同；
#[must_use]
pub fn plugin_status() -> Vec<PluginStatusEntry> {
    load().plugin_status
}

/// 把一次禁用/启用写进内存表（纯函数，供 `set_plugin_disabled` 与单测共用）。
pub(crate) fn apply_plugin_status(
    list: &mut Vec<PluginStatusEntry>,
    entry: &PluginStatusEntry,
    disabled: bool,
) {
    if !disabled {
        list.retain(|existing| !existing.same_key(entry));
        return;
    }
    if entry.class_id.is_empty() {
        // 模块级禁用清同路径全部类级条目：路径按身份键比较（分隔符与
        // Windows 大小写多写法同键），不得逐字比较漏清（T-FIX-2019855）。
        list.retain(|existing| !existing.same_path(entry));
    } else {
        list.retain(|existing| !existing.same_key(entry));
    }
    list.push(entry.clone());
    if list.len() > PLUGIN_STATUS_MAX {
        let excess = list.len() - PLUGIN_STATUS_MAX;
        list.drain(0..excess);
    }
}

/// 禁用或重新启用一条插件记录（T-FIX-2002209）。
#[must_use]
pub fn set_plugin_disabled(entry: &PluginStatusEntry, disabled: bool) -> bool {
    let mut entry = entry.clone();
    entry.path = entry.path.trim().to_owned();
    if entry.path.is_empty() {
        return false;
    }
    entry.disabled = disabled;
    match update(|settings| {
        apply_plugin_status(&mut settings.plugin_status, &entry, disabled);
    }) {
        Ok(_) => true,
        Err(error) => {
            record_save_failure(SaveFailureSubject::PluginStatus, &error);
            false
        }
    }
}

/// 异步更新插件禁用表：同步校验路径并立即更新内存缓存，落盘交由后台串行线程执行。
#[must_use]
pub fn set_plugin_disabled_async(entry: &PluginStatusEntry, disabled: bool) -> bool {
    let mut entry = entry.clone();
    entry.path = entry.path.trim().to_owned();
    if entry.path.is_empty() {
        return false;
    }
    entry.disabled = disabled;
    enqueue_settings_save(SaveFailureSubject::PluginStatus, move |settings| {
        apply_plugin_status(&mut settings.plugin_status, &entry, disabled);
    });
    true
}

/// ⭐ **剔除失效的最近条目**（T-FIX-312；纯函数）。
#[must_use]
pub fn prune_recent_projects(list: &[RecentProject]) -> Vec<RecentProject> {
    list.iter()
        .filter(|entry| entry.path.is_file())
        .cloned()
        .collect()
}

/// ⭐ 从最近清单**移除一条**（T-FIX-312）：读-改-写同一条默认路径，
pub fn forget_recent_project(path: &std::path::Path) -> Result<(), String> {
    let key = recent_project_key(path);
    update(|settings| {
        settings
            .recent_projects
            .retain(|entry| stored_recent_key(&entry.path) != key);
    })
    .map(|_| ())
    .map_err(|error| format!("从最近清单移除写回失败（清单未变）: {error}"))
}

/// ⭐ **清空最近清单**（T-FIX-312）：写回空数组，⛔ 不再写回死路径。
pub fn clear_recent_projects() -> Result<(), String> {
    update(|settings| settings.recent_projects.clear())
        .map(|_| ())
        .map_err(|error| format!("清空最近清单写回失败（清单未变）: {error}"))
}

/// 异步清空最近工程清单：立即清空内存缓存并后台串行落盘，不阻塞 UI 线程。
pub fn clear_recent_projects_async() {
    enqueue_settings_save(SaveFailureSubject::RecentProjects, |settings| {
        settings.recent_projects.clear();
    });
}

/// 把设置写到 `path`（调用方必须已经持有跨进程锁）。
fn save_to_unlocked(path: &Path, settings: &Settings) -> io::Result<()> {
    let mut object = serde_json::Map::new();
    object.insert("version".to_owned(), serde_json::json!(1));
    if let Some(lang) = settings.language {
        object.insert(
            "language".to_owned(),
            serde_json::Value::String(lang.name().to_owned()),
        );
    }
    if let Some(theme) = settings.theme {
        object.insert(
            "theme".to_owned(),
            serde_json::Value::String(theme.name().to_owned()),
        );
    }
    if let Some(texture) = settings.texture {
        object.insert(
            "texture".to_owned(),
            serde_json::Value::String(texture.name().to_owned()),
        );
    }
    if let Some(layout) = &settings.layout {
        object.insert("layout".to_owned(), layout_to_json(layout));
    }
    if !settings.recent_projects.is_empty() {
        let items: Vec<serde_json::Value> = settings
            .recent_projects
            .iter()
            .filter_map(recent_project_to_json)
            .collect();
        object.insert(
            "recent_projects".to_owned(),
            serde_json::Value::Array(items),
        );
    }
    if settings.help != HelpState::default() {
        object.insert("help".to_owned(), help_to_json(&settings.help));
    }
    if settings.debug_output {
        object.insert("debug_output".to_owned(), serde_json::json!(true));
    }
    if let Some(name) = &settings.audio_output_device {
        object.insert(
            "audio_output_device".to_owned(),
            serde_json::Value::String(name.clone()),
        );
    }
    if let Some(name) = &settings.audio_input_device {
        object.insert(
            "audio_input_device".to_owned(),
            serde_json::Value::String(name.clone()),
        );
    }
    if let Some(name) = &settings.midi_input_device {
        object.insert(
            "midi_input_device".to_owned(),
            serde_json::Value::String(name.clone()),
        );
    }
    if let Some(name) = &settings.midi_output_device {
        object.insert(
            "midi_output_device".to_owned(),
            serde_json::Value::String(name.clone()),
        );
    }
    if !settings.midi_learn_bindings.is_empty() {
        object.insert(
            "midi_learn_bindings".to_owned(),
            crate::midi_learn::bindings_to_json(&settings.midi_learn_bindings),
        );
    }
    if settings.scroll_in_play {
        object.insert("scroll_in_play".to_owned(), serde_json::json!(true));
    }
    if settings.smart_download == Some(false) {
        object.insert("smart_download".to_owned(), serde_json::json!(false));
    }
    // 代理加速默认关闭：只在显式开启时落键，缺省即关闭。
    if settings.github_proxy == Some(true) {
        object.insert("github_proxy".to_owned(), serde_json::json!(true));
    }
    if !settings.ignored_missing_sounds_projects.is_empty() {
        object.insert(
            "ignored_missing_sounds_projects".to_owned(),
            serde_json::json!(settings.ignored_missing_sounds_projects),
        );
    }
    if let Some(ms) = settings.input_latency_ms {
        object.insert("input_latency_ms".to_owned(), serde_json::json!(ms));
    }
    if let Some(frames) = settings.audio_buffer_size {
        object.insert("audio_buffer_size".to_owned(), serde_json::json!(frames));
    }
    if let Some(rate) = settings.audio_sample_rate {
        object.insert("audio_sample_rate".to_owned(), serde_json::json!(rate));
    }
    if let Some(workers) = settings.audio_parallel_workers {
        object.insert(
            "audio_parallel_workers".to_owned(),
            serde_json::json!(workers),
        );
    }
    if let Some(note) = settings.roll_grid_note {
        object.insert("roll_grid_note".to_owned(), serde_json::json!(note));
    }
    if let Some(mode) = settings.roll_grid_mode {
        object.insert("roll_grid_mode".to_owned(), serde_json::json!(mode));
    }
    if let Some(percent) = settings.track_height_percent {
        object.insert(
            "track_height_percent".to_owned(),
            serde_json::json!(percent),
        );
    }
    if let Some(ticks_per_pixel) = settings.roll_ticks_per_pixel {
        object.insert(
            "roll_ticks_per_pixel".to_owned(),
            serde_json::json!(ticks_per_pixel),
        );
    }
    if let Some(mono) = settings.control_room_mono {
        object.insert("control_room_mono".to_owned(), serde_json::json!(mono));
    }
    if let Some(swing) = &settings.quantize_swing {
        object.insert("quantize_swing".to_owned(), serde_json::json!(swing));
    }
    if let Some(strength) = &settings.humanize_strength {
        object.insert("humanize_strength".to_owned(), serde_json::json!(strength));
    }
    if let Some(path) = &settings.last_export_wav_path {
        object.insert("last_export_wav_path".to_owned(), serde_json::json!(path));
    }
    if !settings.plugin_status.is_empty() {
        let items: Vec<serde_json::Value> = settings
            .plugin_status
            .iter()
            .map(plugin_status_to_json)
            .collect();
        object.insert("plugin_status".to_owned(), serde_json::Value::Array(items));
    }
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(object))
        .expect("内存里的设置对象一定能序列化成 JSON");
    let tmp = unique_temp_path(path);
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)?;
        file.write_all(format!("{text}\n").as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_ok() {
        cache_settings(path, settings_file_stamp(path), settings);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// 把设置写到 `path`（先建父目录，锁内写唯一临时文件再 rename，不留半截文件）。
pub(crate) fn save_to(path: &Path, settings: &Settings) -> io::Result<()> {
    with_settings_lock(path, || save_to_unlocked(path, settings))
}

/// 把设置写到默认路径。
pub fn save(settings: &Settings) -> io::Result<()> {
    save_to(&settings_path(), settings)
}

/// 存下一次显式语言选择：先读出现有设置（保住后续线加的字段），再改
pub fn save_language(lang: Language) {
    if let Err(error) = update(|settings| settings.language = Some(lang)) {
        record_save_failure(SaveFailureSubject::Language, &error);
    }
}

/// 把一次「打开了这个工程文件」记进最近清单：先读出现有设置
pub fn record_recent_project(path: &std::path::Path, opened_at_unix_ms: u64) {
    if let Err(error) = update_with_recent_prune(|settings| {
        settings.recent_projects =
            touch_recent_project(&settings.recent_projects, path, opened_at_unix_ms);
    }) {
        record_save_failure(SaveFailureSubject::RecentProjects, &error);
    }
}

/// 异步记录最近打开工程：避免 UI 线程执行 `canonicalize` + 全量最近工程 `stat` 清理 + 写盘。
///
/// T-FIX-2019600：入队时同步更新内存缓存（与 `enqueue_settings_save_inner` 同口径），
/// 本会话 `load()` 立即可见；落盘仍走后台串行队列，退出前由
/// [`flush_settings_saves`] 保证排空，关闭不再丢弃已排队的记录。
pub fn record_recent_project_async(path: &std::path::Path, opened_at_unix_ms: u64) {
    record_recent_project_async_at(&settings_path(), path, opened_at_unix_ms);
}

fn record_recent_project_async_at(
    settings_file: &Path,
    path: &std::path::Path,
    opened_at_unix_ms: u64,
) {
    if let Ok(mut slot) = SETTINGS_CACHE.lock()
        && let Some(cached) = slot.as_mut()
        && cached.path == settings_file
    {
        cached.settings.recent_projects =
            touch_recent_project(&cached.settings.recent_projects, path, opened_at_unix_ms);
    }
    let owned_path = path.to_path_buf();
    let settings_file = settings_file.to_path_buf();
    let job: SettingsSaveJob = Box::new(move || {
        if let Err(error) = update_at_inner(&settings_file, true, |settings| {
            settings.recent_projects =
                touch_recent_project(&settings.recent_projects, &owned_path, opened_at_unix_ms);
        }) {
            record_save_failure(SaveFailureSubject::RecentProjects, &error);
        }
    });
    if let Err(std::sync::mpsc::SendError(fallback_job)) = settings_save_tx().send(job) {
        fallback_job();
    }
}

/// 退出前排空后台设置落盘队列（T-FIX-2019600）：屏障任务排在所有已入队任务之后，
/// 收到回执即证明此前任务全部落盘。等待有界；超时/队列已死响亮报错，绝不静默。
/// ⛔ 不得在设置落盘线程自身调用（会等自己）。
pub fn flush_settings_saves() {
    let (ack_tx, ack_rx) = std::sync::mpsc::channel::<()>();
    let job: SettingsSaveJob = Box::new(move || {
        let _ = ack_tx.send(());
    });
    if settings_save_tx().send(job).is_err() {
        eprintln!("[yeban-app] 设置落盘队列已停止，退出前无法确认异步设置已落盘");
        return;
    }
    if ack_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .is_err()
    {
        eprintln!("[yeban-app] 等待异步设置落盘超时（5 秒），部分设置可能未落盘");
    }
}

/// 异步写入帮助/引导状态（供 `help_state::save_async` 调用，UI 线程零阻塞）。
pub fn save_help_async(help: HelpState) {
    enqueue_settings_save(SaveFailureSubject::HelpStateFold, move |settings| {
        settings.help = help.clone();
    });
}

/// 存下调试输出开关（主菜单「设置 → 调试输出」触发）：先读出现有设置
pub fn save_debug_output(enabled: bool) {
    if let Err(error) = update(|settings| settings.debug_output = enabled) {
        record_save_failure(SaveFailureSubject::DebugOutput, &error);
    }
}

/// 存下音频设备选择（「设置 → 音频」面板触发，T-FIX-71）：先读出现有
pub fn save_audio_devices(output: Option<&str>, input: Option<&str>) {
    if let Err(error) = update(|settings| {
        settings.audio_output_device = output.map(str::to_owned);
        settings.audio_input_device = input.map(str::to_owned);
    }) {
        record_save_failure(SaveFailureSubject::AudioDevices, &error);
    }
}

/// ⭐ T-FIX-2005295：保存输入延迟校准值；`None` = 清回"未测量"。
pub fn save_input_latency_ms(ms: Option<f32>) {
    if let Err(error) = update(|settings| settings.input_latency_ms = ms) {
        record_save_failure(SaveFailureSubject::AudioDevices, &error);
    }
}

/// ⭐ T-FIX-2005100：保存缓冲大小档位；`None` = 清回"从未选过"
pub fn save_audio_buffer_size(frames: Option<u32>) {
    if let Err(error) = update(|settings| settings.audio_buffer_size = frames) {
        record_save_failure(SaveFailureSubject::AudioDevices, &error);
    }
}

/// ⭐ T-FIX-2005424：保存设备采样率覆盖；`None` = 清回"从未选过"
pub fn save_audio_sample_rate(rate: Option<u32>) {
    if let Err(error) = update(|settings| settings.audio_sample_rate = rate) {
        record_save_failure(SaveFailureSubject::AudioDevices, &error);
    }
}

/// 保存音频多核并行工作线程档位；`None` = 自动。
pub fn save_audio_parallel_workers(workers: Option<u32>) {
    if let Err(error) = update(|settings| settings.audio_parallel_workers = workers) {
        record_save_failure(SaveFailureSubject::AudioDevices, &error);
    }
}

/// 存下编曲视图跟随模式（T-FIX-157）：`true` = Scroll in Play（播放头钉中央），
pub fn save_scroll_in_play(enabled: bool) {
    if let Err(error) = update(|settings| settings.scroll_in_play = enabled) {
        record_save_failure(SaveFailureSubject::FollowMode, &error);
    }
}

/// 存下「启用智能下载」勾选状态（T-FIX-2005008）：`false` 落盘后，之后
pub fn save_smart_download(enabled: bool) {
    let stored = (!enabled).then_some(false);
    if let Err(error) = update(|settings| settings.smart_download = stored) {
        record_save_failure(SaveFailureSubject::SmartDownload, &error);
    }
}

/// 存下「GitHub 代理加速」勾选状态：默认关闭，只有显式开启才落 `Some(true)`。
pub fn save_github_proxy(enabled: bool) {
    let stored = enabled.then_some(true);
    if let Err(error) = update(|settings| settings.github_proxy = stored) {
        record_save_failure(SaveFailureSubject::GitHubProxy, &error);
    }
}

/// 启动调试输出决策（纯函数，单测钉死）：`--debug`、`--log-file`、
#[must_use]
pub fn resolve_debug_output(cli_debug: bool, log_file_given: bool, stored: bool) -> bool {
    cli_debug || log_file_given || stored
}

/// 存下（`Some`）或清掉（`None`，恢复默认布局用）窗口布局：先读出
pub fn store_layout(layout: Option<WindowLayout>) {
    if let Err(error) = update(|settings| settings.layout = layout) {
        record_save_failure(SaveFailureSubject::WindowLayout, &error);
    }
}

/// 启动语言决策（纯函数，优先级定案，单测钉死）：
#[must_use]
pub fn resolve_startup_language(
    cli: Option<Language>,
    stored: Option<Language>,
    detected: Language,
) -> Language {
    if let Some(lang) = cli {
        return lang;
    }
    if let Some(lang) = stored {
        return lang;
    }
    detected
}

/// 启动主题决策（纯函数，单测钉死）：
#[must_use]
pub fn resolve_startup_theme(cli: Option<Theme>, stored: Option<Theme>) -> Theme {
    cli.or(stored).unwrap_or_default()
}

/// 存下主题选择：读出现有设置（保住其余键），再改 `theme` 写回。
pub fn save_theme(theme: Theme) {
    if let Err(error) = update(|settings| settings.theme = Some(theme)) {
        record_save_failure(SaveFailureSubject::Theme, &error);
    }
}

/// 异步后台串行落盘主题选择（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_theme_async(theme: Theme) {
    enqueue_settings_save(SaveFailureSubject::Theme, move |settings| {
        settings.theme = Some(theme);
    });
}

/// 异步后台串行落盘横向缩放档位（立即更新内存缓存，不阻塞 UI 线程）。
/// T-FIX-2020394：缩放步进/滑块每击都改档位，同步读-改-写设置文件
/// （锁 + 读 + 写）压在输入帧上，是连击低帧的固定成本之一。
pub fn save_roll_ticks_per_pixel_async(value: i32) {
    enqueue_settings_save(SaveFailureSubject::WindowLayout, move |settings| {
        settings.roll_ticks_per_pixel = Some(value);
    });
}

/// 异步后台串行落盘纹理风格选择（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_texture_async(texture: crate::cli::Texture) {
    enqueue_settings_save(SaveFailureSubject::Theme, move |settings| {
        settings.texture = Some(texture);
    });
}

/// 异步后台串行落盘语言选择（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_language_async(lang: Language) {
    enqueue_settings_save(SaveFailureSubject::Language, move |settings| {
        settings.language = Some(lang);
    });
}

/// 异步后台串行落盘调试输出开关（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_debug_output_async(enabled: bool) {
    enqueue_settings_save(SaveFailureSubject::DebugOutput, move |settings| {
        settings.debug_output = enabled;
    });
}

/// 异步后台串行落盘音频设备选择（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_audio_devices_async(output: Option<&str>, input: Option<&str>) {
    let output = output.map(str::to_owned);
    let input = input.map(str::to_owned);
    enqueue_settings_save(SaveFailureSubject::AudioDevices, move |settings| {
        settings.audio_output_device.clone_from(&output);
        settings.audio_input_device.clone_from(&input);
    });
}

/// 异步后台串行落盘输入延迟校准值（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_input_latency_ms_async(ms: Option<f32>) {
    enqueue_settings_save(SaveFailureSubject::AudioDevices, move |settings| {
        settings.input_latency_ms = ms;
    });
}

/// 异步后台串行落盘缓冲大小档位（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_audio_buffer_size_async(frames: Option<u32>) {
    enqueue_settings_save(SaveFailureSubject::AudioDevices, move |settings| {
        settings.audio_buffer_size = frames;
    });
}

/// 异步后台串行落盘设备采样率覆盖（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_audio_sample_rate_async(rate: Option<u32>) {
    enqueue_settings_save(SaveFailureSubject::AudioDevices, move |settings| {
        settings.audio_sample_rate = rate;
    });
}

/// 异步后台串行落盘音频多核并行工作线程档位（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_audio_parallel_workers_async(workers: Option<u32>) {
    enqueue_settings_save(SaveFailureSubject::AudioDevices, move |settings| {
        settings.audio_parallel_workers = workers;
    });
}

/// 异步后台串行落盘编曲视图跟随模式（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_scroll_in_play_async(enabled: bool) {
    enqueue_settings_save(SaveFailureSubject::FollowMode, move |settings| {
        settings.scroll_in_play = enabled;
    });
}

/// 异步后台串行落盘智能下载勾选状态（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_smart_download_async(enabled: bool) {
    let stored = (!enabled).then_some(false);
    enqueue_settings_save(SaveFailureSubject::SmartDownload, move |settings| {
        settings.smart_download = stored;
    });
}

/// 异步后台串行落盘「GitHub 代理加速」开关（立即更新内存缓存，不阻塞 UI 线程）。
pub fn save_github_proxy_async(enabled: bool) {
    let stored = enabled.then_some(true);
    enqueue_settings_save(SaveFailureSubject::GitHubProxy, move |settings| {
        settings.github_proxy = stored;
    });
}

/// 从一条 locale 字面值（如 `fr_FR.UTF-8`、`pt-BR`、`C`）映射到九语：
#[must_use]
pub fn detect_from_locale_string(raw: &str) -> Language {
    let base = raw.split(['.', '@']).next().unwrap_or("").trim();
    let mut parts = base.split(['_', '-']);
    let lang = parts.next().unwrap_or("").to_ascii_lowercase();
    match lang.as_str() {
        "zh" => Language::ZhCn,
        "en" => Language::EnUs,
        "fr" => Language::FrFr,
        "es" => Language::EsEs,
        "pt" => Language::PtBr,
        "ja" => Language::JaJp,
        "ko" => Language::KoKr,
        "ru" => Language::RuRu,
        "de" => Language::DeDe,
        _ => Language::ZhCn,
    }
}

/// 操作系统当前用户的界面语言本地名（如 `en-US` / `zh-CN`）。
#[cfg(windows)]
fn windows_locale_name() -> Option<String> {
    windows_preferred_ui_language().or_else(windows_default_locale_name)
}

/// Windows 当前用户的首选 UI 语言（列表第一项），与 Slint 的自动选择同源。
#[cfg(windows)]
fn windows_preferred_ui_language() -> Option<String> {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};

    let mut language_count = 0u32;
    let mut buffer_len = 0u32;
    // SAFETY: 空缓冲只查询长度，API 只写两个 out 参数；不读取未初始化内存。
    let ok = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut language_count,
            std::ptr::null_mut(),
            &mut buffer_len,
        )
    };
    if ok == 0 || buffer_len == 0 {
        return None;
    }

    let mut buffer = vec![0u16; buffer_len as usize];
    let mut language_count = 0u32;
    // SAFETY: buffer 按上一次查询的长度分配；API 最多写入 buffer_len 个 u16，
    // 返回 FALSE 时不读取缓冲。
    let ok = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut language_count,
            buffer.as_mut_ptr(),
            &mut buffer_len,
        )
    };
    if ok == 0 {
        return None;
    }
    let used = (buffer_len as usize).min(buffer.len());
    let first = buffer[..used]
        .split(|unit| *unit == 0)
        .find(|part| !part.is_empty())?;
    let name = String::from_utf16(first).ok()?;
    if name.trim().is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Windows 当前用户的默认 locale（`GetUserDefaultLocaleName`），仅在首选
#[cfg(windows)]
fn windows_default_locale_name() -> Option<String> {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;

    const BUFFER_LEN: usize = 128;
    let mut buffer = [0u16; BUFFER_LEN];
    // SAFETY: buffer 是长度 BUFFER_LEN 的可写 UTF-16 缓冲；API 只写入该缓冲，
    // 返回值 n <= BUFFER_LEN 才是有效字符串；越界返回值不读取。
    let n = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), BUFFER_LEN as i32) };
    if n <= 1 || n as usize > BUFFER_LEN {
        return None;
    }
    let used = n as usize - 1;
    let name = String::from_utf16_lossy(&buffer[..used]);
    if name.trim().is_empty() {
        None
    } else {
        Some(name)
    }
}

/// 非 Windows 平台没有用户语言 API；统一由 POSIX 环境变量兜底。
#[cfg(not(windows))]
fn windows_locale_name() -> Option<String> {
    None
}

/// macOS 用户首选 UI 语言（与 Slint 首帧 sys-locale 同源）：`defaults read -g
#[cfg(target_os = "macos")]
fn macos_locale_name() -> Option<String> {
    static CACHED: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            let out = std::process::Command::new("defaults")
                .args(["read", "-g", "AppleLanguages"])
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let first = text
                .split([',', '\n', '"'])
                .map(str::trim)
                .find(|s| !s.is_empty())?;
            Some(first.to_string())
        })
        .clone()
}

#[cfg(not(target_os = "macos"))]
fn macos_locale_name() -> Option<String> {
    None
}

/// 系统语言检测：Windows 先读当前用户的首选 UI 语言
#[must_use]
pub fn detect_system_language() -> Language {
    detect_system_language_from_all(
        macos_locale_name().as_deref(),
        windows_locale_name().as_deref(),
        std::env::var("LC_ALL").ok(),
        std::env::var("LC_MESSAGES").ok(),
        std::env::var("LANG").ok(),
    )
}

/// [`detect_system_language`] 的纯函数核（Windows locale 与三个 POSIX 变量
#[must_use]
pub fn detect_system_language_from(
    windows_locale: Option<&str>,
    lc_all: Option<String>,
    lc_messages: Option<String>,
    lang: Option<String>,
) -> Language {
    detect_system_language_from_all(None, windows_locale, lc_all, lc_messages, lang)
}

/// 含 macOS AppleLanguages 的完整检测核：macOS 首选 UI 语言 ＞ Windows 用户 locale
fn detect_system_language_from_all(
    macos_locale: Option<&str>,
    windows_locale: Option<&str>,
    lc_all: Option<String>,
    lc_messages: Option<String>,
    lang: Option<String>,
) -> Language {
    for raw in [macos_locale, windows_locale].into_iter().flatten() {
        if !raw.trim().is_empty() {
            return detect_from_locale_string(raw);
        }
    }
    detect_from_env(lc_all, lc_messages, lang)
}

/// [`detect_system_language`] 的纯函数核（环境变量以参数传入，单测直接喂值）。
#[must_use]
pub fn detect_from_env(
    lc_all: Option<String>,
    lc_messages: Option<String>,
    lang: Option<String>,
) -> Language {
    for raw in [lc_all, lc_messages, lang].into_iter().flatten() {
        if !raw.trim().is_empty() {
            return detect_from_locale_string(&raw);
        }
    }
    Language::ZhCn
}

/// 自动检测结果是否该落盘：只有“既没给 `--lang`，也没有已存选择”时才写。
#[must_use]
pub fn should_persist_detected_language(cli: Option<Language>, stored: Option<Language>) -> bool {
    cli.is_none() && stored.is_none()
}

/// 把自动检测结果写到指定设置文件（测试用路径注入；生产入口见
pub(crate) fn persist_autodetected_language_at(
    path: &Path,
    cli: Option<Language>,
    stored: Option<Language>,
    detected: Language,
) -> io::Result<bool> {
    if !should_persist_detected_language(cli, stored) {
        return Ok(false);
    }
    let mut wrote = false;
    update_at(path, |settings| {
        if settings.language.is_none() {
            settings.language = Some(detected);
            wrote = true;
        }
    })?;
    Ok(wrote)
}

/// 首次启动自动检测赢下时，把检测结果写进默认设置文件，便于下一次
pub fn persist_autodetected_language(
    cli: Option<Language>,
    stored: Option<Language>,
    detected: Language,
) {
    if !should_persist_detected_language(cli, stored) {
        return;
    }
    if let Err(error) = persist_autodetected_language_at(&settings_path(), cli, stored, detected) {
        record_save_failure(SaveFailureSubject::Language, &error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T-FIX-2019760：禁用表身份按路径身份键——分隔符多写法同键，
    /// 不同路径不误命中，空路径永不同键。
    #[test]
    fn plugin_status_same_key_unifies_path_spellings() {
        let entry = PluginStatusEntry {
            path: r"C:\VST3\Synth.vst3".to_owned(),
            class_id: "ABCD".to_owned(),
            disabled: true,
            ..PluginStatusEntry::default()
        };
        let respelled = PluginStatusEntry {
            path: "C:/VST3//Synth.vst3/".to_owned(),
            class_id: "abcd".to_owned(),
            ..entry.clone()
        };
        assert!(entry.same_key(&respelled));
        let other = PluginStatusEntry {
            path: "C:/VST3/Other.vst3".to_owned(),
            ..respelled.clone()
        };
        assert!(!entry.same_key(&other));
        let empty = PluginStatusEntry::default();
        assert!(!empty.same_key(&PluginStatusEntry::default()));
    }

    /// T-FIX-2019855 判据：模块级禁用写入清同路径全部类级条目时按路径
    /// 身份键比较——分隔符多写法（及 Windows 大小写多写法）的旧类级
    /// 条目必须被清掉，不得逐字比较漏清；异路径条目不受影响。
    #[test]
    fn module_level_disable_clears_class_entries_across_path_spellings() {
        let class_entry = |path: &str, class_id: &str| PluginStatusEntry {
            path: path.to_owned(),
            class_id: class_id.to_owned(),
            disabled: true,
            ..PluginStatusEntry::default()
        };
        let mut list = vec![
            class_entry(r"C:\VST3\Synth.vst3", "AAAA"),
            class_entry("C:/VST3//Synth.vst3/", "BBBB"),
            class_entry(r"C:\VST3\Other.vst3", "CCCC"),
        ];
        #[cfg(windows)]
        list.push(class_entry(r"c:\vst3\synth.vst3", "DDDD"));
        let module_entry = PluginStatusEntry {
            path: "C:/VST3/Synth.vst3".to_owned(),
            class_id: String::new(),
            disabled: true,
            ..PluginStatusEntry::default()
        };
        apply_plugin_status(&mut list, &module_entry, true);
        assert_eq!(
            list.len(),
            2,
            "同路径类级条目全清，只剩异路径条目与模块级条目：{list:?}"
        );
        assert!(
            list.iter().any(|entry| entry.class_id == "CCCC"),
            "异路径类级条目不得被清：{list:?}"
        );
        assert!(
            list.iter()
                .any(|entry| entry.class_id.is_empty() && entry.same_path(&module_entry)),
            "模块级条目本身须在表内：{list:?}"
        );
    }

    /// T-FIX-2019855 判据：手改 settings 使禁用表超上限时，装载截断
    /// 必须响亮告警并点名截断条数（进待发警告台账）；恰好上限不告警。
    #[test]
    fn plugin_status_load_truncation_is_loud() {
        let write_status = |tag: &str, count: usize| {
            let path = temp_settings_path(tag);
            let entries: Vec<serde_json::Value> = (0..count)
                .map(|index| {
                    serde_json::json!({
                        "path": format!(r"C:\VST3\P{index}.vst3"),
                        "class_id": "",
                        "disabled": true,
                    })
                })
                .collect();
            let root = serde_json::json!({ "plugin_status": entries });
            std::fs::write(&path, root.to_string()).expect("写设置");
            path
        };
        let over = write_status("plugin-status-truncated", PLUGIN_STATUS_MAX + 3);
        let loaded = load_from(&over);
        assert_eq!(loaded.plugin_status.len(), PLUGIN_STATUS_MAX);
        let warnings = take_pending_warnings_for(&over);
        assert_eq!(warnings.len(), 1, "截断只记一条警告：{warnings:?}");
        assert_eq!(
            warnings[0],
            SettingsWarning::TruncatedPluginStatus {
                path: over.clone(),
                kept: PLUGIN_STATUS_MAX,
                dropped: 3,
            }
        );
        let message = warnings[0].message_in(Language::ZhCn);
        assert!(
            message.contains("截断丢弃 3 条"),
            "警告须点名截断条数：{message}"
        );
        let _ = std::fs::remove_file(&over);

        let exact = write_status("plugin-status-exact", PLUGIN_STATUS_MAX);
        let loaded = load_from(&exact);
        assert_eq!(loaded.plugin_status.len(), PLUGIN_STATUS_MAX);
        assert!(
            take_pending_warnings_for(&exact).is_empty(),
            "恰好上限不得告警"
        );
        let _ = std::fs::remove_file(&exact);
    }

    fn temp_settings_path(tag: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        std::env::temp_dir().join(format!(
            "yeban-settings-{tag}-{}-{stamp}.json",
            std::process::id()
        ))
    }

    #[test]
    fn window_geometry_roundtrips_scale_milli_and_tolerates_legacy_files() {
        // T-FIX-2019200：新写回带 scale_milli，旧文件缺该字段照样能读（回退当前）。
        let path = temp_settings_path("scale-milli");
        let settings = Settings {
            layout: Some(WindowLayout {
                window: Some(WindowGeometry {
                    x: -1900,
                    y: 40,
                    width: 1600,
                    height: 900,
                    maximized: false,
                    scale_milli: Some(1500),
                }),
                ..WindowLayout::default()
            }),
            ..Settings::default()
        };
        save_to(&path, &settings).expect("写设置");
        let loaded = load_from(&path);
        let window = loaded
            .layout
            .and_then(|layout| layout.window)
            .expect("窗口几何应能读回");
        assert_eq!(window.x, -1900);
        assert_eq!(window.width, 1600);
        assert_eq!(window.scale_milli, Some(1500));

        let legacy = serde_json::json!({
            "layout": { "window": { "x": -1920, "y": 0, "width": 1600, "height": 900 } }
        });
        let parsed = parse_window_geometry(&legacy["layout"]["window"]).expect("旧文件几何仍可读");
        assert_eq!(
            parsed.scale_milli, None,
            "缺 scale_milli ⇒ None（恢复时回退当前缩放比）"
        );
        let out_of_range = serde_json::json!({
            "x": 0, "y": 0, "width": 1600, "height": 900, "scale_milli": 50
        });
        assert_eq!(
            parse_window_geometry(&out_of_range).and_then(|geometry| geometry.scale_milli),
            None,
            "越界缩放比按缺失处理"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn startup_language_cli_stored_detected_precedence() {
        // T-FIX-2016014 验收：--lang / 已存选择 / 自动检测三路各测。
        assert_eq!(
            resolve_startup_language(Some(Language::FrFr), Some(Language::EnUs), Language::DeDe),
            Language::FrFr
        );
        assert_eq!(
            resolve_startup_language(None, Some(Language::EnUs), Language::DeDe),
            Language::EnUs
        );
        assert_eq!(
            resolve_startup_language(None, None, Language::DeDe),
            Language::DeDe
        );
    }

    #[test]
    fn last_export_wav_path_round_trips_and_blank_is_dropped() {
        let path = temp_settings_path("last-export-wav-path");
        let settings = Settings {
            last_export_wav_path: Some(r"D:\out\export.wav".to_owned()),
            ..Settings::default()
        };
        save_to(&path, &settings).expect("write settings");
        let loaded = load_from(&path);
        assert_eq!(loaded.last_export_wav_path, settings.last_export_wav_path);
        let _ = std::fs::remove_file(&path);

        let path = temp_settings_path("last-export-wav-path-blank");
        std::fs::write(&path, r#"{"last_export_wav_path":"   "}"#).expect("write json");
        assert_eq!(load_from(&path).last_export_wav_path, None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn ignored_missing_sounds_projects_round_trip_and_dedupe() {
        let path = temp_settings_path("ignored-missing-sounds");
        let settings = Settings {
            ignored_missing_sounds_projects: vec![
                r"C:\projects\one.yeban".to_owned(),
                r"C:\projects\two.yeban".to_owned(),
            ],
            ..Settings::default()
        };
        save_to(&path, &settings).expect("write settings");
        let loaded = load_from(&path);
        assert_eq!(
            loaded.ignored_missing_sounds_projects,
            settings.ignored_missing_sounds_projects
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn parse_ignored_missing_sounds_projects_drops_empty_and_duplicate_entries() {
        let root = serde_json::json!({
            "ignored_missing_sounds_projects": [
                r"C:\a.yeban",
                "",
                "   ",
                r"C:\a.yeban",
                7,
                r"C:\b.yeban"
            ]
        });
        assert_eq!(
            parse_ignored_missing_sounds_projects(&root),
            vec![r"C:\a.yeban".to_owned(), r"C:\b.yeban".to_owned()]
        );
    }

    /// T-FIX-2016697 判据①：走带栏热切换必须走满六档，256/1024 可达，且不再从 256/1024 落回 64。
    #[test]
    fn next_audio_buffer_size_cycles_every_tier() {
        let tiers = AUDIO_BUFFER_SIZE_OPTIONS;
        assert_eq!(
            tiers,
            &[64, 128, 256, 512, 1024, 2048],
            "六档顺序即走带栏循环顺序"
        );
        for window in tiers.windows(2) {
            assert_eq!(
                next_audio_buffer_size(window[0]),
                window[1],
                "{} 的下一档必须是 {}",
                window[0],
                window[1]
            );
        }
        assert_eq!(
            next_audio_buffer_size(*tiers.last().expect("六档非空")),
            tiers[0],
            "2048 之后回到 64"
        );
        // 旧实现的两处缺陷：256/1024 不在链上，从它们出发会直接落回 64。
        assert_eq!(
            next_audio_buffer_size(256),
            512,
            "256 必须继续前进，不许落回 64"
        );
        assert_eq!(
            next_audio_buffer_size(1024),
            2048,
            "1024 必须继续前进，不许落回 64"
        );
        assert_ne!(next_audio_buffer_size(256), 64);
        assert_ne!(next_audio_buffer_size(1024), 64);
    }

    /// T-FIX-2016697 判据②：非法/意外档位落回第一档，不越界、不 panic。
    #[test]
    fn next_audio_buffer_size_falls_back_to_the_first_tier() {
        for unexpected in [0, 1, 63, 96, 255, 4096, u32::MAX] {
            assert_eq!(
                next_audio_buffer_size(unexpected),
                AUDIO_BUFFER_SIZE_OPTIONS[0],
                "{unexpected} 不是合法档位，必须落回 64"
            );
        }
    }

    #[test]
    fn ignored_missing_sounds_projects_are_capped_at_the_oldest_end() {
        let items: Vec<String> = (0..(IGNORED_MISSING_SOUNDS_MAX + 3))
            .map(|index| format!(r"C:\p{index}.yeban"))
            .collect();
        let root = serde_json::json!({ "ignored_missing_sounds_projects": items });
        let parsed = parse_ignored_missing_sounds_projects(&root);
        assert_eq!(parsed.len(), IGNORED_MISSING_SOUNDS_MAX);
        assert_eq!(parsed.first().map(String::as_str), Some(r"C:\p3.yeban"));
    }

    /// T-FIX-2019555：「先不管」只抑制同一缺失集合，集合变化必须再弹；
    /// 「忽略，不再提醒」无条件抑制且不被「先不管」降级。
    #[test]
    fn deferred_missing_sounds_suppress_only_the_same_set() {
        let mut list: Vec<String> = Vec::new();
        apply_ignore_missing_sounds(&mut list, r"C:\a.yeban", Some("fp1"));
        assert!(
            missing_sounds_suppressed(&list, r"C:\a.yeban", "fp1"),
            "同会话/重开工程同一缺失集合不得再弹"
        );
        assert!(
            !missing_sounds_suppressed(&list, r"C:\a.yeban", "fp2"),
            "缺失集合变化后必须再弹，真缺失不静默吞"
        );
        assert!(
            !missing_sounds_suppressed(&list, r"C:\b.yeban", "fp1"),
            "别的工程不受影响"
        );

        // 新集合再点「先不管」更新指纹，旧指纹不再抑制。
        apply_ignore_missing_sounds(&mut list, r"C:\a.yeban", Some("fp2"));
        assert!(missing_sounds_suppressed(&list, r"C:\a.yeban", "fp2"));
        assert!(!missing_sounds_suppressed(&list, r"C:\a.yeban", "fp1"));
        assert_eq!(list.len(), 1, "同工程只留一条记录");

        // 「忽略，不再提醒」升级为无条件；之后「先不管」不降级。
        apply_ignore_missing_sounds(&mut list, r"C:\a.yeban", None);
        assert!(missing_sounds_suppressed(&list, r"C:\a.yeban", "anything"));
        apply_ignore_missing_sounds(&mut list, r"C:\a.yeban", Some("fp3"));
        assert!(
            missing_sounds_suppressed(&list, r"C:\a.yeban", "anything"),
            "无条件忽略不得被指纹条目降级"
        );
        assert_eq!(list, vec![r"C:\a.yeban".to_owned()]);
    }

    /// 仅取走属于指定 `target` 路径的待发警告，避免并行单元测试共用进程全局
    /// `PENDING_WARNINGS` 时互相清空或混入其他测试的告警。
    fn take_pending_warnings_for(target: &std::path::Path) -> Vec<SettingsWarning> {
        let mut pending = PENDING_WARNINGS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut matched = Vec::new();
        pending.retain(|warning| {
            let belongs = match warning {
                SettingsWarning::UnreadableFile { path, .. }
                | SettingsWarning::CorruptFile { path, .. }
                | SettingsWarning::LockFailure { path, .. }
                | SettingsWarning::UnsupportedAudioSampleRate { path, .. }
                | SettingsWarning::UnknownKeys { path, .. }
                | SettingsWarning::DroppedMidiLearnBindings { path, .. }
                | SettingsWarning::TruncatedPluginStatus { path, .. } => path.as_path() == target,
                SettingsWarning::SaveFailure { .. } => false,
            };
            if belongs {
                matched.push(warning.clone());
                false
            } else {
                true
            }
        });
        matched
    }

    /// T-FIX-2017677 判据：持久化的非五档 `audio_sample_rate` 必须响亮
    /// 告警（进待发警告台账）且回落 `None`；五档值、缺失、`null` 不告警。
    /// 同一坏值重复解析只记一条，不刷屏。
    #[test]
    fn unsupported_persisted_audio_sample_rate_warns_loudly() {
        let path = temp_settings_path("unsupported-sample-rate");
        let _ = take_pending_warnings_for(&path);

        for tier in yeban_model::SampleRate::ALL {
            let root = serde_json::json!({ "audio_sample_rate": tier.hz() });
            assert_eq!(parse_audio_sample_rate(&root, &path), Some(tier.hz()));
        }
        assert_eq!(parse_audio_sample_rate(&serde_json::json!({}), &path), None);
        assert_eq!(
            parse_audio_sample_rate(&serde_json::json!({ "audio_sample_rate": null }), &path),
            None
        );
        assert!(
            take_pending_warnings_for(&path).is_empty(),
            "五档值/缺失/null 不得告警"
        );

        for bad in [
            serde_json::json!({ "audio_sample_rate": 22050 }),
            serde_json::json!({ "audio_sample_rate": 176400 }),
            serde_json::json!({ "audio_sample_rate": "48000" }),
            serde_json::json!({ "audio_sample_rate": -48000 }),
            serde_json::json!({ "audio_sample_rate": 48000.5 }),
        ] {
            assert_eq!(
                parse_audio_sample_rate(&bad, &path),
                None,
                "非五档值必须回落跟随工程：{bad}"
            );
        }
        // 同一坏值再解析一次：去重，不新增。
        assert_eq!(
            parse_audio_sample_rate(&serde_json::json!({ "audio_sample_rate": 22050 }), &path),
            None
        );

        let warnings = take_pending_warnings_for(&path);
        assert_eq!(warnings.len(), 5, "五种坏值各一条且不重复：{warnings:?}");
        assert!(
            warnings.iter().all(|warning| matches!(
                warning,
                SettingsWarning::UnsupportedAudioSampleRate { .. }
            ))
        );
        let message = warnings[0].message_in(Language::ZhCn);
        assert!(
            message.contains("22050") && message.contains("44100/48000/88200/96000/192000"),
            "告警须写明坏值与支持档位：{message}"
        );
        assert!(
            warnings[0]
                .message_in(Language::EnUs)
                .contains("not a supported sample rate"),
            "英文告警须同义"
        );
    }

    /// T-FIX-2017778 判据：持久化的无效 MIDI 学习绑定必须响亮告警
    /// （进待发警告台账、逐条具名），合法条目照常装载；全合法、
    /// 缺键、`null` 不告警；同一坏文件重复解析只记一条。
    #[test]
    fn dropped_midi_learn_bindings_warn_loudly() {
        let path = temp_settings_path("dropped-midi-learn-bindings");
        let _ = take_pending_warnings_for(&path);

        let clean = serde_json::json!({
            "midi_learn_bindings": [
                {"controller": 20, "target": "selected-track-volume"}
            ]
        });
        assert_eq!(parse_midi_learn_bindings(&clean, &path).len(), 1);
        assert!(parse_midi_learn_bindings(&serde_json::json!({}), &path).is_empty());
        assert!(
            parse_midi_learn_bindings(&serde_json::json!({"midi_learn_bindings": null}), &path)
                .is_empty()
        );
        assert!(
            take_pending_warnings_for(&path).is_empty(),
            "全合法/缺键/null 不得告警"
        );

        let dirty = serde_json::json!({
            "midi_learn_bindings": [
                {"controller": 20, "target": "selected-track-volume"},
                {"controller": 200, "target": "selected-track-pan"},
                {"controller": 21, "target": "no-such-target"},
                {"controller": 20, "target": "selected-track-pan"}
            ]
        });
        assert_eq!(
            parse_midi_learn_bindings(&dirty, &path).len(),
            1,
            "合法条目照常装载"
        );
        // 同一坏文件再解析一次：去重，不新增。
        assert_eq!(parse_midi_learn_bindings(&dirty, &path).len(), 1);

        let warnings = take_pending_warnings_for(&path);
        assert_eq!(warnings.len(), 1, "同一坏文件只记一条：{warnings:?}");
        assert!(matches!(
            warnings[0],
            SettingsWarning::DroppedMidiLearnBindings { .. }
        ));
        let message = warnings[0].message_in(Language::ZhCn);
        assert!(
            message.contains("controller=200")
                && message.contains("target=\"no-such-target\"")
                && message.contains("controller=20 (duplicate)"),
            "告警须逐条具名丢弃项：{message}"
        );
        assert!(
            warnings[0]
                .message_in(Language::EnUs)
                .contains("could not be loaded and were dropped"),
            "英文告警须同义"
        );
    }
    /// T-FIX-2019269 F1：Windows 编辑器存下的 UTF-8 BOM 不得把整份设置判损坏。
    #[test]
    fn leading_bom_settings_load_cleanly() {
        let path = temp_settings_path("bom-valid");
        std::fs::write(
            &path,
            "\u{feff}{\"language\":\"de\",\"theme\":\"brand\",\"debug_output\":true}",
        )
        .expect("write BOM settings");
        let _ = take_pending_warnings_for(&path);
        let settings = load_from(&path);
        assert_eq!(
            settings.language,
            Some(Language::DeDe),
            "BOM 后的键必须生效"
        );
        assert_eq!(settings.theme, Some(crate::cli::Theme::Brand));
        assert!(settings.debug_output, "布尔键同样要读进来");
        assert!(
            take_pending_warnings_for(&path).is_empty(),
            "带 BOM 的合法设置不得告警"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn without_bom_settings_load_unchanged() {
        let path = temp_settings_path("no-bom");
        std::fs::write(&path, "{\"language\":\"ja\"}").expect("write plain settings");
        let _ = take_pending_warnings_for(&path);
        assert_eq!(load_from(&path).language, Some(Language::JaJp));
        assert!(take_pending_warnings_for(&path).is_empty());
        let _ = std::fs::remove_file(&path);
    }

    /// 只有文件头那**一个** BOM 被剥掉；BOM 之后仍是坏 JSON 时照样走损坏路径。
    #[test]
    fn bom_with_broken_json_still_counts_as_corrupt() {
        let path = temp_settings_path("bom-broken");
        std::fs::write(&path, "\u{feff}{\"language\":").expect("write broken BOM settings");
        let _ = take_pending_warnings_for(&path);
        let settings = load_from(&path);
        assert_eq!(settings.language, None, "坏 JSON 必须回落默认");
        let warnings = take_pending_warnings_for(&path);
        assert!(
            matches!(warnings.as_slice(), [SettingsWarning::CorruptFile { .. }]),
            "BOM+坏 JSON 仍须判损坏：{warnings:?}"
        );
        assert!(
            !path.exists(),
            "判损坏时原文件必须已改名备份（.corrupt-<ms>），不得留在原地"
        );
        for entry in std::fs::read_dir(std::env::temp_dir())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("yeban-settings-bom-broken-") && name.contains(".corrupt-") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// T-FIX-2019922 F2：同毫秒两次损坏备份不得覆写旧备份，第二次避让编号。
    #[test]
    fn corrupt_settings_backup_never_overwrites_same_millisecond_backup() {
        let path = temp_settings_path("corrupt-collision");
        std::fs::write(&path, "first-corrupt").expect("write first corrupt settings");
        let first = backup_corrupt_settings_file_at(&path, 42).expect("first backup");
        std::fs::write(&path, "second-corrupt").expect("write second corrupt settings");
        let second = backup_corrupt_settings_file_at(&path, 42).expect("second backup");
        assert_ne!(first, second, "同毫秒备份必须避让到新名");
        assert_eq!(
            std::fs::read_to_string(&first).expect("read first backup"),
            "first-corrupt",
            "旧备份不得被覆写"
        );
        assert_eq!(
            std::fs::read_to_string(&second).expect("read second backup"),
            "second-corrupt"
        );
        assert!(!path.exists(), "原文件必须已移走");
        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_file(&second);
    }

    /// 只剥文件头一个：正文中间的 FEFF 不参与剥离（否则会改动用户字符串）。
    #[test]
    fn only_the_leading_bom_is_stripped() {
        assert_eq!(strip_leading_bom("\u{feff}{}"), "{}");
        assert_eq!(strip_leading_bom("{}\u{feff}"), "{}\u{feff}");
        assert_eq!(strip_leading_bom("\u{feff}\u{feff}{}"), "\u{feff}{}");
        assert_eq!(strip_leading_bom("{}"), "{}");
    }

    /// T-FIX-2019287 F1：`\\?\` 前缀只剥在显示路径上，UNC 还原成普通形式。
    #[test]
    fn verbatim_prefix_is_stripped_from_display_paths() {
        assert_eq!(
            strip_verbatim_prefix(r"\\?\C:\Music\Song.yeban"),
            r"C:\Music\Song.yeban"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\srv\share\Song.yeban"),
            r"\\srv\share\Song.yeban"
        );
        assert_eq!(
            strip_verbatim_prefix(r"C:\Music\Song.yeban"),
            r"C:\Music\Song.yeban",
            "普通路径不得改动"
        );
        assert_eq!(
            strip_verbatim_prefix(r"C:\Music\?\Song.yeban"),
            r"C:\Music\?\Song.yeban",
            "只有文件头的前缀被剥，正文里的同样字符要保留"
        );
    }

    /// T-FIX-2019287 F1：NTFS 大小写不敏感 ⇒ Windows 口径下两条记录同一身份。
    #[test]
    fn windows_identity_folds_case() {
        let upper = r"C:\Music\Song.yeban";
        let lower = r"c:\music\song.yeban";
        assert_eq!(
            recent_identity_key(upper, true),
            recent_identity_key(lower, true),
            "Windows 上大小写不同仍是同一工程"
        );
        assert_ne!(
            recent_identity_key(upper, false),
            recent_identity_key(lower, false),
            "非 Windows 平台保持逐字比较"
        );
    }

    /// T-FIX-2019287 F1：旧记录带 `\\?\` 前缀时，新打开不得写成第二条。
    #[test]
    fn recent_list_dedupes_verbatim_prefix_entries() {
        let path = temp_settings_path("recent-verbatim");
        std::fs::write(&path, b"x").expect("write temp project");
        let canonical = std::fs::canonicalize(&path).expect("canonicalize temp project");
        let verbatim = std::path::PathBuf::from(format!(r"\\?\{}", canonical.display()));
        let list = vec![RecentProject {
            path: verbatim,
            opened_at_unix_ms: 1,
        }];
        let out = touch_recent_project(&list, &path, 2);
        assert_eq!(out.len(), 1, "前缀差异不得留下两条记录：{out:?}");
        assert_eq!(out[0].opened_at_unix_ms, 2, "保留最新一次打开时间");
        assert!(
            !out[0].path.to_string_lossy().starts_with(r"\\?\"),
            "显示路径不得带扩展前缀：{:?}",
            out[0].path
        );
        let _ = std::fs::remove_file(&path);
    }

    /// T-FIX-2018303 验收：手加未知键启动必须点名告警，已知键照常生效。
    #[test]
    fn unknown_settings_keys_warn_loudly_and_are_named() {
        let path = temp_settings_path("unknown-keys");
        std::fs::write(
            &path,
            "{\"language\":\"en\",\"future_key_a\":1,\"future_key_b\":{\"x\":2}}",
        )
        .expect("write dirty settings");
        let _ = take_pending_warnings_for(&path);
        let settings = load_from(&path);
        assert_eq!(settings.language, Some(Language::EnUs), "已知键照常生效");
        let warnings = take_pending_warnings_for(&path);
        assert_eq!(warnings.len(), 1, "未知键只记一条：{warnings:?}");
        let SettingsWarning::UnknownKeys { keys, .. } = &warnings[0] else {
            panic!("须记未知键告警：{warnings:?}");
        };
        assert_eq!(
            keys,
            &vec!["future_key_a".to_owned(), "future_key_b".to_owned()],
            "按键名字典序点名"
        );
        let zh = warnings[0].message_in(Language::ZhCn);
        assert!(
            zh.contains("future_key_a") && zh.contains("future_key_b"),
            "中文告警须点名每个未知键：{zh}"
        );
        assert!(
            warnings[0]
                .message_in(Language::EnUs)
                .contains("unknown key"),
            "英文告警须同义"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// T-FIX-2019600：异步记录最近工程（中文+空格路径）后退出前 flush，
    /// `recent_projects` 必须已落盘且重启读回列出该工程；无 flush 时排队任务
    /// 会随进程退出被丢弃（真机 F5：settings.json 无 recent_projects 字段）。
    #[test]
    fn async_recent_record_flushes_to_disk() {
        let settings_file = temp_settings_path("recent-flush");
        let dir = std::env::temp_dir().join(format!("yeban-recent-flush-{}", std::process::id()));
        let project_dir = dir.join("测试 目录");
        std::fs::create_dir_all(&project_dir).expect("建中文目录");
        let project = project_dir.join("夜半 工程.yeban");
        std::fs::write(&project, b"{}").expect("写工程文件");
        record_recent_project_async_at(&settings_file, &project, 1_700_000_000_000);
        flush_settings_saves();
        let text = std::fs::read_to_string(&settings_file).expect("设置文件应已落盘");
        assert!(
            text.contains("\"recent_projects\""),
            "flush 后 settings.json 须含 recent_projects：{text}"
        );
        let loaded = load_from(&settings_file);
        assert_eq!(loaded.recent_projects.len(), 1, "重启读回须列出该工程");
        assert_eq!(
            loaded.recent_projects[0]
                .path
                .file_name()
                .and_then(|n| n.to_str()),
            Some("夜半 工程.yeban")
        );
        let _ = std::fs::remove_file(&settings_file);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2018303 漂移守卫：写盘侧新增的顶层键必须同步进 `SETTINGS_KNOWN_KEYS`，
    /// 否则自家写出的文件会在下次启动被当成未知键告警。
    #[test]
    fn saved_keys_are_all_known() {
        let path = temp_settings_path("known-keys");
        let settings = Settings {
            debug_output: true,
            scroll_in_play: true,
            smart_download: Some(false),
            github_proxy: Some(true),
            audio_output_device: Some("dev-out".to_owned()),
            audio_input_device: Some("dev-in".to_owned()),
            midi_input_device: Some("midi-in".to_owned()),
            midi_output_device: Some("midi-out".to_owned()),
            input_latency_ms: Some(12.5),
            audio_buffer_size: Some(256),
            audio_sample_rate: Some(48_000),
            audio_parallel_workers: Some(2),
            ..Settings::default()
        };
        save_to(&path, &settings).expect("wrote settings");
        let text = std::fs::read_to_string(&path).expect("read settings");
        let value: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        let unknown: Vec<&String> = value
            .as_object()
            .expect("settings object")
            .keys()
            .filter(|key| !SETTINGS_KNOWN_KEYS.contains(&key.as_str()))
            .collect();
        assert!(unknown.is_empty(), "写盘键不在闭集内：{unknown:?}");
        let _ = take_pending_warnings_for(&path);
        let _ = load_from(&path);
        let warnings = take_pending_warnings_for(&path);
        assert!(
            warnings.is_empty(),
            "自家写出的文件不得报未知键：{warnings:?}"
        );
        let _ = std::fs::remove_file(&path);
    }
}
