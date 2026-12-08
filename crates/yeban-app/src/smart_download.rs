//! 缺音源「智能下载」计划（T-FIX-2005008）。
//!
//! 工程打开发现缺失音源时，先判断这些缺口能不能**按清单条目整包下载**；
//! 能就弹「智能下载缺失音源」对话框（一次列全、一次下完），不能就照旧进
//! 手工救援页。本模块只做**纯决策 + 文案**：不碰网络、不碰 UI、不碰盘，
//! 因此可以在单测里把边界钉死。
//!
//! 口径（与救援页同源，⛔ 不另写一份"缺什么"的判断）：
//! - 缺口来自 [`crate::missing_sounds::collect`] 的逐条结果；
//! - 「能下载」= 该轨的 `pack_id` 在下载目录里，且本地**没有**可用安装
//!   （`pack_id` 由救援页同一条 `match_by_path` 给出，不是这里猜的）；
//! - 同一包被多条轨引用时**只下一次**（去重键是 `pack_id`）。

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
///
/// `is_installed` 必须是**救援页/清单共用的那条判据**（本机已有可用安装），
/// 否则会把用户已经有的包再下一次。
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
        if let Some(pack) = catalog.iter().find(|pack| pack.id == pack_id) {
            packs.push(pack.clone());
        }
    }
    let total_bytes = packs
        .iter()
        .fold(0u64, |sum, pack| sum.saturating_add(pack.size_bytes));
    SmartPlan { packs, total_bytes }
}

/// 对话框第一行的文案（标题 + 全部缺失音源清单）。
///
/// 要求原文：文案为「智能下载缺失音源：」加全部缺失音源清单 —— 所以清单
/// 必须**逐条点名**（包名 + 大小），⛔ 不能只写"共 N 个"。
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
        Language::JaJp => format!(
            "不足している音源をスマートダウンロード：{}",
            items.join(sep)
        ),
        _ => format!("Smart download for missing sounds: {}", items.join(sep)),
    }
}
