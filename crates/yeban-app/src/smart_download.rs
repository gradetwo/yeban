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
        let Some(pack_id) = item.pack_id.as_deref() else {
            continue;
        };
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

#[cfg(test)]
mod tests {
    use super::{SmartPlan, plan, prompt_line};
    use crate::cli::Language;
    use crate::missing_sounds::{Kind, MissingSound};
    use crate::sound_library::CatalogPack;

    fn pack(id: &str, name: &str, size: u64) -> CatalogPack {
        CatalogPack {
            id: id.to_owned(),
            name: name.to_owned(),
            description: String::new(),
            version: "1".to_owned(),
            size_bytes: size,
            sha256: String::new(),
            url: format!("https://example.invalid/{id}.zip"),
        }
    }

    fn gap(pack_id: Option<&str>) -> MissingSound {
        MissingSound {
            track_index: 0,
            track_name: "Piano".to_owned(),
            path: "Piano.sfz".to_owned(),
            missing_samples: Vec::new(),
            pack_id: pack_id.map(str::to_owned),
            pack_name: pack_id.map(|id| format!("{id} pack")),
            kind: Kind::Keys,
            suggestions: Vec::new(),
        }
    }

    #[test]
    fn plan_dedupes_by_pack_id_and_skips_installed() {
        let catalog = vec![
            pack("piano-a", "Piano A", 1_000),
            pack("drums-b", "Drums B", 2_000),
        ];
        // 三条轨引用同一个包 ⇒ 只下一次；已装的跳过。
        let missing = vec![
            gap(Some("piano-a")),
            gap(Some("piano-a")),
            gap(Some("drums-b")),
            gap(None),
        ];
        let planned = plan(&missing, &catalog, |id| id == "drums-b");
        assert_eq!(planned.pack_count(), 1);
        assert_eq!(planned.packs[0].id, "piano-a");
        assert_eq!(planned.total_bytes, 1_000);

        let installed_all = plan(&missing, &catalog, |_| true);
        assert!(installed_all.is_empty(), "全都装好了就不该弹");
    }

    #[test]
    fn unknown_pack_id_is_not_a_download_candidate() {
        // 清单里没有的包即使有 pack_id 也不能编一个下载地址出来。
        let planned = plan(&[gap(Some("not-in-catalog"))], &[], |_| false);
        assert!(planned.is_empty());
    }

    #[test]
    fn prompt_line_names_every_pack_not_just_a_count() {
        let planned = SmartPlan {
            packs: vec![
                pack("piano-a", "Piano A", 1_000),
                pack("drums-b", "Drums B", 0),
            ],
            total_bytes: 1_000,
        };
        let zh = prompt_line(&planned, Language::ZhCn);
        assert!(zh.starts_with("智能下载缺失音源："), "{zh}");
        assert!(zh.contains("Piano A"), "{zh}");
        assert!(zh.contains("Drums B"), "{zh}");
        // 大小的具体单位由 `format_size` 决定（B / KB / MB），这里只钉"有大小"。
        assert!(zh.contains("Piano A（"), "大小要跟在包名后: {zh}");
        // 默认英文（其余语言的兜底）同样逐条点名。
        let en = prompt_line(&planned, Language::EnUs);
        assert!(en.contains("Piano A") && en.contains("Drums B"), "{en}");
    }

    #[test]
    fn prompt_is_gated_by_plan_and_switch() {
        let planned = SmartPlan {
            packs: vec![pack("piano-a", "Piano A", 1_000)],
            total_bytes: 1_000,
        };
        assert!(planned.should_prompt(true));
        assert!(!planned.should_prompt(false), "取消勾选后直接进救援页");
        assert!(
            !SmartPlan::default().should_prompt(true),
            "没有可下载缺口就不弹"
        );
    }
}
