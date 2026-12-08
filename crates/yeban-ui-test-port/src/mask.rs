//! 动态区域遮罩 —— `[UI-MCP-002]` 的机械实现。
//!
//! 规范原文（UI/UX §12.5）：走带光标位置、VU 电平表跳变、RTA 频谱柱与微秒级时间码在播放时
//! **每帧变化**；直接全屏比对会因时间抖动产生 100% 假阳性。因此比对算法在执行 SSIM 前，
//! 必须根据**元素树元数据**取得这些高频刷新组件的矩形包围盒，并在比对矩阵中把该区域
//! **强制置为纯黑 `#000000`**。
//!
//! ## 为什么置黑而不是"排除"
//!
//! 规范给了两种等价手段（置黑 / 完全排除）。这里选**置黑**，因为它让两张图仍然拥有
//! **逐字节可比较的同一维度**：`masked(a) == masked(b)` 是普通字节相等，
//! 不需要在 SSIM 里维护一份"有效像素掩码"的第二套坐标逻辑（那正是最容易写错的地方）。
//!
//! ## 与 `tree.rs` 的接口
//!
//! 遮罩矩形**只能**来自元素树（[`mask_rects_from_tree`]），不允许调用方手写坐标：
//! `[UI-TEST-001]` §12.2 明文禁止绝对坐标寻址，而"动态区清单写在测试里"正是那种硬编码的变体。

use crate::image::{MASK_COLOR, Rect, Rgb8Image};
use crate::tree::{ControlTree, TreeError};

/// 把若干矩形区域置为纯黑，返回**累计**写黑的像素数。
///
/// 矩形会被夹到图像内（[`Rect::intersect`]），因此来自元素树的"部分在屏幕外"的包围盒
/// 不会越界；完全在图像外的矩形不贡献任何像素。
/// 重叠区域会被重复计入返回值（返回值是"写入次数"，不是"被遮罩的像素集合大小"）——
/// 这一点写在文档里而不是靠调用方猜，避免把返回值当成覆盖率用。
pub fn apply_masks(image: &mut Rgb8Image, rects: &[Rect]) -> usize {
    let mut written = 0usize;
    for rect in rects {
        written = written.saturating_add(image.fill_rect(*rect, MASK_COLOR));
    }
    written
}

/// 返回遮罩后的**副本**（原图不动）。比对路径应当用这个，避免把遮罩写进被断言的黄金内存。
#[must_use]
pub fn masked(image: &Rgb8Image, rects: &[Rect]) -> Rgb8Image {
    let mut copy = image.clone();
    apply_masks(&mut copy, rects);
    copy
}

/// 从控件树取出 `[UI-MCP-002]` 要求的遮罩矩形。
///
/// 直接转发到 [`ControlTree::mask_rects`]，后者的判据拒绝"登记成动态区却没有包围盒"的节点。
pub fn mask_rects_from_tree(tree: &ControlTree) -> Result<Vec<Rect>, TreeError> {
    tree.mask_rects()
}

/// 两张图在遮罩后是否**逐字节相同**。
///
/// 尺寸不同一律返回 `false`（尺寸本身就是 `[UI-MCP-003]` 要抓的视觉回归）。
#[must_use]
pub fn equal_after_masking(a: &Rgb8Image, b: &Rgb8Image, rects: &[Rect]) -> bool {
    if a.size() != b.size() {
        return false;
    }
    masked(a, rects).pixels() == masked(b, rects).pixels()
}

/// 验证"遮罩确实生效"：矩形内每个像素都必须等于 [`MASK_COLOR`]。
///
/// 这是 CI 里防止"遮罩静默失效"的自检 —— 如果 [`apply_masks`] 被改成空实现，
/// 它会在**非空矩形**上立刻返回 `false`。
#[must_use]
pub fn mask_is_effective(image: &Rgb8Image, rects: &[Rect]) -> bool {
    let in_bounds: Vec<Rect> = rects
        .iter()
        .filter_map(|rect| rect.intersect(image.size()))
        .collect();
    if in_bounds.is_empty() {
        // 没有任何矩形落在图像内 ⇒ 这次"遮罩生效"无从证明, 不能返回 true 冒充。
        return false;
    }
    in_bounds.iter().all(|rect| {
        (rect.y..rect.bottom()).all(|y| {
            (rect.x..rect.right()).all(|x| image.pixel(x as u32, y as u32) == Some(MASK_COLOR))
        })
    })
}
