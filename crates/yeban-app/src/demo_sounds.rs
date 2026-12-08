//! ⭐ T-FIX-2005006：demo 工程打开前的**音源自动补齐**（计划层；无 I/O 副作用）。
//!
//! ## 为什么要有这一层
//!
//! demo 工程带着自己的采样器绑定。对**下载型 demo**，工程文件在本地、音源包却
//! 不一定在：打开展示的是「缺失音源救援页」，让用户逐条挑同类音源 —— 这与
//! 「点开一首 demo 就该能听」的预期相反（Wang 2026-12-02 实机反馈）。
//!
//! 本模块只做**判断**：哪些缺失能对上可下载的内置音源、应该按什么顺序装、
//! 进度文案怎么写。⛔ 不下载、不写盘、不碰界面 —— 下载仍走
//! [`crate::builtin_sounds::download_builtin_controlled`] 那条既有腿
//!（zip 炸弹护栏、路径逃逸检查、逐文件指纹对账都继续生效）。
//!
//! ## 边界（如实登记）
//!
//! - 只补齐**能对上内置清单 `pack_id`** 的音源。对不上（用户自己的 SFZ、
//!   清单外的第三方采样）没有可下载的地址 ⇒ 不在这里猜，仍由救援页处理。
//! - 已安装的包不重复下载（`is_installed` 为准，与音源管理同一判据）。
//! - 同一包被多条轨引用只下一次（按 `pack_id` 去重，保留首次出现的名字）。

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
///
/// - 只认 `pack_id` 命中内置清单的条目；
/// - 只认 `installable()` 的条目（没有可用归档地址的不算「可下载」）；
/// - `installed` 为真的条目跳过（已装不重下）；
/// - 按 `id` 去重，顺序 = 首次出现顺序（与轨道顺序一致，用户看到的下载顺序
///   就是工程里从上到下的轨道顺序）。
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
///
/// `catalog` 与 `roots` 由调用方注入（生产用 [`crate::builtin_sounds::load_builtin_sounds`]
/// 与 [`crate::sound_library::SoundRoots::production`]；判据可显式给根，
/// ⛔ 不读用户真实目录）。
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
///
/// ⛔ 不退回 `total_bytes`：那是**解包后**的素材总量（实测有一件 706 MB 的包，
/// 归档只有几十 MB）。把解包总量当下载大小，进度条会一上来就显示离谱的百分比，
/// 而且与下载腿的字节对账口径不是同一件事 —— 宁可写「大小未知，已下 X」。
#[must_use]
fn download_bytes(sound: &crate::builtin_sounds::BuiltinSound) -> u64 {
    sound.release_bytes
}

/// 下载进度一句话（九语；中文态与既有回执用词一致）。
///
/// `index` / `count` 是**包**的序号（从 1 起），不是字节进度百分比；字节进度
/// 由 `received` / `total` 给出（`total` 未知时只报已下字节，⛔ 不编百分比）。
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
