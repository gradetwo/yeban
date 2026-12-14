//! ⭐ T-FIX-2005006：demo 工程打开前的**音源自动补齐**（计划层；无 I/O 副作用）。

use std::path::Path;

use crate::cli::Language;

/// 一件需要补装的音源（界面上「下什么 / 多大」的数据源）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeededPack {
    /// 包 id（= 安装后的目录名，也是内置清单的主键）。
    pub id: String,
    /// 显示名。
    pub name: String,
    /// 下载体积（**归档**字节；0 = 清单未登记 ⇒ 界面只报已下字节）。
    pub bytes: u64,
}

/// 从「缺失音源」清单里挑出**可自动下载**的包。
#[must_use]
pub fn plan_from_missing(
    items: &[crate::missing_sounds::MissingSound],
    catalog: &[crate::builtin_sounds::BuiltinSound],
    installed: impl Fn(&str) -> bool,
) -> Vec<NeededPack> {
    let mut plan: Vec<NeededPack> = Vec::new();
    for item in items {
        let id = some_or_continue!(item.pack_id.as_deref());
        if plan.iter().any(|pack| pack.id == id) {
            continue;
        }
        let sound = some_or_continue!(catalog.iter().find(|sound| sound.id == id));
        if !sound.installable() || installed(id) {
            continue;
        }
        plan.push(NeededPack {
            id: sound.id.clone(),
            name: sound.name.clone(),
            bytes: download_bytes(sound),
        });
    }
    plan
}

/// 工程层面的一步到位：收集缺失 ⇒ 对上清单 ⇒ 去掉已装。
#[must_use]
pub fn plan_for_project(
    project: &yeban_model::YebanProjectV1,
    project_dir: Option<&Path>,
    catalog: &[crate::builtin_sounds::BuiltinSound],
    roots: &crate::sound_library::SoundRoots,
) -> Vec<NeededPack> {
    let items = crate::missing_sounds::collect(project, project_dir);
    plan_from_missing(&items, catalog, |id| {
        crate::builtin_sounds::is_installed(roots, id)
    })
}

/// 下载体积口径：**只认归档字节**（`release_bytes`），未登记就是 0（界面写「未知」）。
#[must_use]
fn download_bytes(sound: &crate::builtin_sounds::BuiltinSound) -> u64 {
    sound.release_bytes
}

/// 下载读数（T-FIX-2015989）：把「已下 / 总量 / 速率 / ETA」打包，避免 UI 文案函数
/// 参数膨胀；总量未知时 `total=None`，界面必须如实显示「总量未知」。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DownloadReadout {
    /// 已下字节。
    pub received: u64,
    /// 服务器 / 目录给的总量；`None` ＝ 都不知道。
    pub total: Option<u64>,
    /// 平滑后的速率（字节/秒）。
    pub bytes_per_sec: Option<u64>,
    /// 预计剩余秒数。
    pub eta_secs: Option<u64>,
}

/// 下载进度一句话（九语；统计读数在前，超长包名在后，名称被截断也不丢总量 / ETA）。
#[must_use]
pub fn progress_text(
    lang: Language,
    index: usize,
    count: usize,
    name: &str,
    readout: DownloadReadout,
) -> String {
    let DownloadReadout {
        received,
        total,
        bytes_per_sec,
        eta_secs,
    } = readout;
    let total = total.filter(|total| *total > 0);
    let percent = crate::sound_library::download_percent(received, total);
    let mut readout_text = crate::sound_library::format_download_readout_in(
        percent,
        received,
        total,
        bytes_per_sec,
        lang,
    );
    if total.is_none() {
        readout_text = format!("{} · {readout_text}", unknown_total(lang));
    }
    if let Some(eta) = eta_secs.filter(|eta| *eta > 0) {
        readout_text.push_str(&format!(" · ETA {}", eta_clock(eta)));
    }
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => format!("正在下载音源 {index}/{count} · {readout_text} · {name}"),
        EnUs => format!("Downloading sound {index}/{count} · {readout_text} · {name}"),
        FrFr => format!("Téléchargement du son {index}/{count} · {readout_text} · {name}"),
        EsEs => format!("Descargando sonido {index}/{count} · {readout_text} · {name}"),
        PtBr => format!("Baixando som {index}/{count} · {readout_text} · {name}"),
        JaJp => format!("音源をダウンロード中 {index}/{count} · {readout_text} · {name}"),
        KoKr => format!("음원 다운로드 중 {index}/{count} · {readout_text} · {name}"),
        RuRu => format!("Загрузка звука {index}/{count} · {readout_text} · {name}"),
        DeDe => format!("Sound wird geladen {index}/{count} · {readout_text} · {name}"),
    }
}

/// 下载完成后的本地安装进度（T-FIX-2015989）：阶段 + 计数在前，包名在后。
#[must_use]
pub fn install_text(
    lang: Language,
    index: usize,
    count: usize,
    name: &str,
    progress: crate::sound_library::InstallProgress,
) -> String {
    use crate::sound_library::{InstallProgress, format_size};
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    let detail = match progress {
        InstallProgress::Hashing { done, total } => {
            let percent = crate::sound_library::download_percent(done, Some(total));
            format!(
                "{} {}%（{} / {}）",
                match lang {
                    ZhCn => "校验归档",
                    EnUs => "hashing archive",
                    FrFr => "vérification de l’archive",
                    EsEs => "verificando archivo",
                    PtBr => "verificando arquivo",
                    JaJp => "アーカイブを検証中",
                    KoKr => "아카이브 검증 중",
                    RuRu => "проверка архива",
                    DeDe => "Archiv wird geprüft",
                },
                percent.max(0),
                format_size(done),
                format_size(total)
            )
        }
        InstallProgress::Extracting {
            entries_done,
            entries_total,
        } => format!(
            "{} {entries_done}/{entries_total}",
            match lang {
                ZhCn => "解包",
                EnUs => "extracting",
                FrFr => "extraction",
                EsEs => "extrayendo",
                PtBr => "extraindo",
                JaJp => "展開中",
                KoKr => "압축 해제 중",
                RuRu => "распаковка",
                DeDe => "Entpacken",
            }
        ),
        InstallProgress::Finalizing {
            entries_done,
            entries_total,
        } => format!(
            "{} {entries_done}/{entries_total}",
            match lang {
                ZhCn => "落位",
                EnUs => "installing files",
                FrFr => "installation des fichiers",
                EsEs => "instalando archivos",
                PtBr => "instalando arquivos",
                JaJp => "ファイル配置中",
                KoKr => "파일 배치 중",
                RuRu => "размещение файлов",
                DeDe => "Dateien werden abgelegt",
            }
        ),
        InstallProgress::Verifying {
            files_done,
            files_total,
        } => {
            let count = if files_total > 0 {
                format!("{files_done}/{files_total}")
            } else {
                files_done.to_string()
            };
            format!(
                "{} {count}",
                match lang {
                    ZhCn => "校验安装",
                    EnUs => "verifying install",
                    FrFr => "vérification de l’installation",
                    EsEs => "verificando instalación",
                    PtBr => "verificando instalação",
                    JaJp => "インストールを検証中",
                    KoKr => "설치 검증 중",
                    RuRu => "проверка установки",
                    DeDe => "Installation wird geprüft",
                }
            )
        }
    };
    match lang {
        ZhCn => format!("正在安装音源 {index}/{count} · {detail} · {name}"),
        EnUs => format!("Installing sound {index}/{count} · {detail} · {name}"),
        FrFr => format!("Installation du son {index}/{count} · {detail} · {name}"),
        EsEs => format!("Instalando sonido {index}/{count} · {detail} · {name}"),
        PtBr => format!("Instalando som {index}/{count} · {detail} · {name}"),
        JaJp => format!("音源をインストール中 {index}/{count} · {detail} · {name}"),
        KoKr => format!("음원 설치 중 {index}/{count} · {detail} · {name}"),
        RuRu => format!("Установка звука {index}/{count} · {detail} · {name}"),
        DeDe => format!("Sound wird installiert {index}/{count} · {detail} · {name}"),
    }
}

/// 总量未知时界面必须直说（⛔ 不拿解包总量冒充归档大小）。
fn unknown_total(lang: Language) -> &'static str {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "总量未知",
        EnUs => "total unknown",
        FrFr => "taille totale inconnue",
        EsEs => "tamaño total desconocido",
        PtBr => "tamanho total desconhecido",
        JaJp => "総サイズ不明",
        KoKr => "전체 크기 알 수 없음",
        RuRu => "общий размер неизвестен",
        DeDe => "Gesamtgröße unbekannt",
    }
}

/// 秒数 → `m:ss` / `h:mm:ss`（ETA 只做粗读数，不引入日期库）。
#[must_use]
pub fn eta_clock(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

/// 工程打开后缺音源提示的编排判决（T-FIX-2019563，2019541 P5）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MissingModalPlan {
    /// 是否自动弹「智能下载缺失音源」对话框。
    pub smart_download: bool,
    /// 智能下载没弹时，是否自动弹缺音源救援（换音色）对话框。
    pub rescue_dialog: bool,
    /// 不弹模态时是否只留横幅 + 音源管理入口（缺失不静默吞掉）。
    pub banner_only: bool,
}

/// 缺音源提示编排的唯一判决：demo 已经走过音源补装面板引导
/// （自动下载 / 失败重试 / 手动打开三条腿都算，`demo_guided`）时，
/// 打开后**不再**连弹智能下载与救援两层模态——缺失只留横幅与
/// 音源管理入口，下载完成到可播放不再叠加额外点击。非 demo 打开
/// 维持原编排：允许自动弹时先智能下载、否则救援对话框。
#[must_use]
pub fn missing_modal_plan(
    has_gaps: bool,
    auto_open_allowed: bool,
    demo_guided: bool,
) -> MissingModalPlan {
    if !has_gaps {
        return MissingModalPlan {
            smart_download: false,
            rescue_dialog: false,
            banner_only: false,
        };
    }
    if demo_guided || !auto_open_allowed {
        return MissingModalPlan {
            smart_download: false,
            rescue_dialog: false,
            banner_only: true,
        };
    }
    MissingModalPlan {
        smart_download: true,
        rescue_dialog: true,
        banner_only: false,
    }
}

/// demo 打开后启动选择器是否应自动关闭（T-FIX-2019563）：打开成功
/// 固然关；打开报错但画面已换成新工程（`ui_swapped`，引擎换代失败）
/// 时也必须关——否则选择器盖在已打开的工程上，用户还得再点取消。
/// 画面没换（工程确实没打开）才留选择器让用户重试。
#[must_use]
pub fn chooser_closes_after_demo_open(open_ok: bool, ui_swapped: bool) -> bool {
    open_ok || ui_swapped
}

/// 按下取消后的即时状态行（真正的终态由下载腿的 `Cancelled` 事件落定）。
#[must_use]
pub fn cancelling_text(lang: Language) -> &'static str {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "正在取消…",
        EnUs => "Cancelling…",
        FrFr => "Annulation…",
        EsEs => "Cancelando…",
        PtBr => "Cancelando…",
        JaJp => "キャンセル中…",
        KoKr => "취소 중…",
        RuRu => "Отмена…",
        DeDe => "Wird abgebrochen…",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_text_puts_total_percent_rate_and_eta_before_name() {
        let text = progress_text(
            Language::ZhCn,
            2,
            2,
            "VSCO 2 CE — Versilian Studios Chamber Orchestra: Community Edition",
            DownloadReadout {
                received: 2_000_000_000,
                total: Some(2_281_000_000),
                bytes_per_sec: Some(5_000_000),
                eta_secs: Some(56),
            },
        );
        assert!(text.contains("87%"), "总量已知时必须给百分比：{text}");
        assert!(text.contains("ETA 0:56"), "有速率时必须给 ETA：{text}");
        let eta = text.find("ETA").expect("ETA 必须存在");
        let name = text.find("VSCO").expect("包名必须存在");
        assert!(
            eta < name,
            "统计读数必须在包名之前，名称截断不能吃掉 ETA：{text}"
        );
    }

    #[test]
    fn progress_text_reports_unknown_total_loudly() {
        let text = progress_text(
            Language::ZhCn,
            1,
            2,
            "VSCO 2 CE",
            DownloadReadout {
                received: 1_500_000_000,
                total: None,
                bytes_per_sec: Some(4_000_000),
                eta_secs: None,
            },
        );
        assert!(
            text.contains("总量未知"),
            "服务器/清单都没给总量时必须直说：{text}"
        );
        assert!(text.contains("1.4 GiB"), "未知总量时仍要报已下字节：{text}");
        assert!(text.contains("3.8 MiB/s"), "未知总量时仍要报速率：{text}");
        assert!(!text.contains('%'), "未知总量时不许编百分比：{text}");
    }

    #[test]
    fn install_text_reports_each_phase_and_count() {
        let name = "VSCO 2 CE — Versilian Studios Chamber Orchestra: Community Edition";
        let hashing = install_text(
            Language::ZhCn,
            1,
            2,
            name,
            crate::sound_library::InstallProgress::Hashing {
                done: 1_024,
                total: 2_048,
            },
        );
        assert!(hashing.contains("校验归档 50%"), "{hashing}");
        let extracting = install_text(
            Language::ZhCn,
            1,
            2,
            name,
            crate::sound_library::InstallProgress::Extracting {
                entries_done: 5,
                entries_total: 10,
            },
        );
        assert!(extracting.contains("解包 5/10"), "{extracting}");
        let verifying = install_text(
            Language::ZhCn,
            1,
            2,
            name,
            crate::sound_library::InstallProgress::Verifying {
                files_done: 1200,
                files_total: 1897,
            },
        );
        assert!(verifying.contains("校验安装 1200/1897"), "{verifying}");
        for text in [hashing, extracting, verifying] {
            assert!(
                text.find("VSCO").expect("包名必须存在") < text.len(),
                "包名应保留在末尾：{text}"
            );
        }
    }

    #[test]
    fn demo_guided_open_suppresses_missing_modals_but_keeps_banner() {
        // P5：demo 已走过音源补装面板，打开后不得再连弹智能下载+救援。
        let plan = missing_modal_plan(true, true, true);
        assert!(
            !plan.smart_download,
            "demo 引导后不得再弹智能下载：{plan:?}"
        );
        assert!(
            !plan.rescue_dialog,
            "demo 引导后不得再弹救援对话框：{plan:?}"
        );
        assert!(
            plan.banner_only,
            "缺失必须留横幅+音源管理入口，不静默：{plan:?}"
        );
    }

    #[test]
    fn non_demo_open_keeps_smart_then_rescue_chain() {
        let plan = missing_modal_plan(true, true, false);
        assert!(
            plan.smart_download && plan.rescue_dialog && !plan.banner_only,
            "{plan:?}"
        );
        // 用户已忽略/先不管（auto_open_allowed=false）时同样只留横幅。
        let plan = missing_modal_plan(true, false, false);
        assert!(
            !plan.smart_download && !plan.rescue_dialog && plan.banner_only,
            "{plan:?}"
        );
        // 无缺口什么都不弹、也不留横幅。
        let plan = missing_modal_plan(false, true, true);
        assert!(
            !plan.smart_download && !plan.rescue_dialog && !plan.banner_only,
            "{plan:?}"
        );
    }

    #[test]
    fn chooser_closes_when_open_ok_or_ui_swapped() {
        assert!(chooser_closes_after_demo_open(true, false));
        // P5 实测腿：打开报错但画面已换成新工程，选择器不得盖在工程上。
        assert!(chooser_closes_after_demo_open(false, true));
        // 工程确实没打开：留选择器重试。
        assert!(!chooser_closes_after_demo_open(false, false));
    }

    #[test]
    fn eta_clock_is_stable() {
        assert_eq!(eta_clock(0), "0:00");
        assert_eq!(eta_clock(59), "0:59");
        assert_eq!(eta_clock(60), "1:00");
        assert_eq!(eta_clock(3_661), "1:01:01");
    }
}
