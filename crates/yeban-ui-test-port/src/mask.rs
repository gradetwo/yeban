//! 动态区域遮罩 —— `[UI-MCP-002]` 的机械实现。

use crate::image::{MASK_COLOR, Rect, Rgb8Image};
use crate::tree::{ControlTree, TreeError};

/// 把若干矩形区域置为纯黑，返回**累计**写黑的像素数。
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
pub fn mask_rects_from_tree(tree: &ControlTree) -> Result<Vec<Rect>, TreeError> {
    tree.mask_rects()
}

/// 两张图在遮罩后是否**逐字节相同**。
#[must_use]
pub fn equal_after_masking(a: &Rgb8Image, b: &Rgb8Image, rects: &[Rect]) -> bool {
    if a.size() != b.size() {
        return false;
    }
    masked(a, rects).pixels() == masked(b, rects).pixels()
}

/// 验证"遮罩确实生效"：矩形内每个像素都必须等于 [`MASK_COLOR`]。
#[must_use]
pub fn mask_is_effective(image: &Rgb8Image, rects: &[Rect]) -> bool {
    let in_bounds: Vec<Rect> = rects
        .iter()
        .filter_map(|rect| rect.intersect(image.size()))
        .collect();
    if in_bounds.is_empty() {
        return false;
    }
    in_bounds.iter().all(|rect| {
        (rect.y..rect.bottom()).all(|y| {
            (rect.x..rect.right()).all(|x| image.pixel(x as u32, y as u32) == Some(MASK_COLOR))
        })
    })
}
