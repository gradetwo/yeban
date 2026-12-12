//! 缺音源「智能下载」计划（T-FIX-2005008）。

use crate::cli::Language;
use crate::sound_library::CatalogPack;

/// 一次智能下载的计划：要装的包（去重后按目录顺序）＋ 合计字节数。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmartPlan {
    /// 要下载安装的包。空 = 没有可整包下载的缺口。
    pub packs: Vec<CatalogPack>,
    /// 合计归档字节数（大小未知的包按 0 计）。
    pub total_bytes: u64,
}

impl SmartPlan {
    /// 计划为空 ⇒ 不弹对话框，直接进救援页。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.packs.is_empty()
    }

    /// 要下的包数。
    #[must_use]
    pub fn pack_count(&self) -> usize {
        self.packs.len()
    }

    /// 是否该弹「智能下载」对话框：计划非空 **且** 用户没关掉开关。
    #[must_use]
    pub fn should_prompt(&self, enabled: bool) -> bool {
        enabled && !self.is_empty()
    }
}

/// 从缺口清单与下载目录算出计划（纯函数）。
#[must_use]
pub fn plan(
    missing: &[crate::missing_sounds::MissingSound],
    catalog: &[CatalogPack],
    is_installed: impl Fn(&str) -> bool,
) -> SmartPlan {
    let mut packs: Vec<CatalogPack> = Vec::new();
    for item in missing {
        let pack_id = some_or_continue!(item.pack_id.as_deref());
        if is_installed(pack_id) {
            continue;
        }
        if packs.iter().any(|pack| pack.id == pack_id) {
            continue;
        }
        if let Some(pack) = catalog
            .iter()
            .find(|pack| pack.id == pack_id && !pack.is_manual_download())
        {
            packs.push(pack.clone());
        }
    }
    let total_bytes = packs
        .iter()
        .fold(0u64, |sum, pack| sum.saturating_add(pack.size_bytes));
    SmartPlan { packs, total_bytes }
}

/// 对话框第一行的文案（标题 + 全部缺失音源清单）。
#[must_use]
pub fn prompt_line(plan: &SmartPlan, lang: Language) -> String {
    if plan.is_empty() {
        return String::new();
    }
    let sep = match lang {
        Language::ZhCn | Language::JaJp => "、",
        _ => ", ",
    };
    let items: Vec<String> = plan
        .packs
        .iter()
        .map(|pack| {
            if pack.size_bytes == 0 {
                pack.name.clone()
            } else {
                format!(
                    "{}（{}）",
                    pack.name,
                    crate::sound_library::format_size(pack.size_bytes)
                )
            }
        })
        .collect();
    match lang {
        Language::ZhCn => format!("智能下载缺失音源：{}", items.join(sep)),
        Language::EnUs => format!("Smart download missing sound sources: {}", items.join(sep)),
        Language::FrFr => format!(
            "Téléchargement intelligent des sources sonores manquantes: {}",
            items.join(sep)
        ),
        Language::EsEs => format!(
            "Descarga inteligente de fuentes de sonido faltantes: {}",
            items.join(sep)
        ),
        Language::PtBr => format!(
            "Download inteligente de fontes sonoras ausentes: {}",
            items.join(sep)
        ),
        Language::JaJp => format!(
            "不足している音源をスマートダウンロード：{}",
            items.join(sep)
        ),
        Language::KoKr => format!("누락된 사운드 소스 스마트 다운로드: {}", items.join(sep)),
        Language::RuRu => format!(
            "Умная загрузка отсутствующих источников звука: {}",
            items.join(sep)
        ),
        Language::DeDe => format!(
            "Fehlende Klangquellen intelligent herunterladen: {}",
            items.join(sep)
        ),
    }
}
