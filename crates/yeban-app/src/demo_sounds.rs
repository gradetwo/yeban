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

/// 下载进度一句话（九语；中文态与既有回执用词一致）。
#[must_use]
pub fn progress_text(
    lang: Language,
    index: usize,
    count: usize,
    name: &str,
    received: u64,
    total: Option<u64>,
) -> String {
    let done = match total {
        Some(total) if total > 0 => format!(
            "{} / {}",
            crate::sound_library::format_size(received),
            crate::sound_library::format_size(total)
        ),
        _ => format!("已下 {}", crate::sound_library::format_size(received)),
    };
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => format!("正在下载音源 {index}/{count}：{name} · {done}"),
        EnUs => format!("Downloading sound {index}/{count}: {name} · {done}"),
        FrFr => format!("Téléchargement du son {index}/{count} : {name} · {done}"),
        EsEs => format!("Descargando sonido {index}/{count}: {name} · {done}"),
        PtBr => format!("Baixando som {index}/{count}: {name} · {done}"),
        JaJp => format!("音源をダウンロード中 {index}/{count}：{name} · {done}"),
        KoKr => format!("음원 다운로드 중 {index}/{count}: {name} · {done}"),
        RuRu => format!("Загрузка звука {index}/{count}: {name} · {done}"),
        DeDe => format!("Sound wird geladen {index}/{count}: {name} · {done}"),
    }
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
