//! 纯内存 RGB8 图像、几何基元与"非全黑"断言 —— 本 crate 的**零 Slint 依赖**底座。

/// 图像 / 区域的尺寸（物理像素）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Size {
    /// 宽（物理像素）。
    pub width: u32,
    /// 高（物理像素）。
    pub height: u32,
}

impl Size {
    /// 构造尺寸。
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// 是否至少有一边为 0。`[MUST-GATE-015]` 明文禁止零尺寸 Golden。
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// 像素总数（`u64` 以免 4K 以上溢出 `u32`）。
    #[must_use]
    pub const fn pixel_count(self) -> u64 {
        self.width as u64 * self.height as u64
    }
}

/// 轴对齐整数矩形。坐标系约定：**原点在左上角，y 轴向下**（与 Slint 逻辑坐标一致）。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct Rect {
    /// 左上角 x。
    pub x: i32,
    /// 左上角 y。
    pub y: i32,
    /// 宽。
    pub width: u32,
    /// 高。
    pub height: u32,
}

impl Rect {
    /// 构造矩形。
    #[must_use]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// 是否为空（任一边为 0）。
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// 右边界（不含）。
    #[must_use]
    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    /// 下边界（不含）。
    #[must_use]
    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    /// 与图像求交，并把结果夹到 `size` 之内。完全落在图像外时返回 `None`。
    #[must_use]
    pub fn intersect(self, size: Size) -> Option<Self> {
        if self.is_empty() || size.is_empty() {
            return None;
        }
        let left = self.x.max(0);
        let top = self.y.max(0);
        let right = self.right().min(size.width as i32);
        let bottom = self.bottom().min(size.height as i32);
        if right <= left || bottom <= top {
            return None;
        }
        Some(Self::new(
            left,
            top,
            (right - left) as u32,
            (bottom - top) as u32,
        ))
    }

    /// 面积（像素数）。
    #[must_use]
    pub const fn area(self) -> u64 {
        self.width as u64 * self.height as u64
    }
}

/// 单像素：`[R, G, B]`（不透明，无 alpha 通道）。
pub type Rgb = [u8; 3];

/// 遮罩色。`[UI-MCP-002]` 原文：置为纯黑 `#000000`。
pub const MASK_COLOR: Rgb = [0, 0, 0];

/// 图像读写的错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    /// 尺寸为零。`[MUST-GATE-015]` 要求 Golden 尺寸非零。
    EmptySize {
        /// 出错的尺寸。
        size: Size,
    },
    /// 原始字节数与 `width * height * 3` 不符。
    BufferLengthMismatch {
        /// 期望字节数。
        expected: usize,
        /// 实际字节数。
        actual: usize,
    },
}

impl core::fmt::Display for ImageError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::EmptySize { size } => {
                write!(f, "图像尺寸不得为零: {}x{}", size.width, size.height)
            }
            Self::BufferLengthMismatch { expected, actual } => write!(
                f,
                "像素缓冲区长度不符: 期望 {expected} 字节 (宽*高*3), 实际 {actual} 字节"
            ),
        }
    }
}

impl core::error::Error for ImageError {}

/// 行主序、每像素 3 字节（RGB）的内存图像。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgb8Image {
    size: Size,
    pixels: Vec<u8>,
}

impl Rgb8Image {
    /// 新建全黑（`#000000`）图像。
    #[must_use]
    pub fn new(size: Size) -> Self {
        assert!(
            !size.is_empty(),
            "零尺寸图像: {}x{}",
            size.width,
            size.height
        );
        let bytes = usize::try_from(size.pixel_count() * 3).expect("图像体积超出 usize");
        Self {
            size,
            pixels: vec![0; bytes],
        }
    }

    /// 从原始 RGB 字节构造，校验长度与尺寸自洽。
    pub fn from_raw(size: Size, pixels: Vec<u8>) -> Result<Self, ImageError> {
        if size.is_empty() {
            return Err(ImageError::EmptySize { size });
        }
        let expected =
            usize::try_from(size.pixel_count() * 3).map_err(|_| ImageError::EmptySize { size })?;
        if pixels.len() != expected {
            return Err(ImageError::BufferLengthMismatch {
                expected,
                actual: pixels.len(),
            });
        }
        Ok(Self { size, pixels })
    }

    /// 尺寸。
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// 宽。
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.size.width
    }

    /// 高。
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.size.height
    }

    /// 每行字节数（`宽 * 3`）。
    #[must_use]
    pub fn stride(&self) -> usize {
        self.size.width as usize * 3
    }

    /// 只读像素字节（行主序）。
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// 可变像素字节（行主序）。长度恒为 `宽 * 高 * 3`。
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// 取单像素；越界返回 `None`。
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<Rgb> {
        if x >= self.size.width || y >= self.size.height {
            return None;
        }
        let offset = y as usize * self.stride() + x as usize * 3;
        Some([
            self.pixels[offset],
            self.pixels[offset + 1],
            self.pixels[offset + 2],
        ])
    }

    /// 写单像素；越界静默忽略（写遮罩时越界是正常情况，见 [`Rect::intersect`]）。
    pub fn set_pixel(&mut self, x: u32, y: u32, rgb: Rgb) {
        if x >= self.size.width || y >= self.size.height {
            return;
        }
        let offset = y as usize * self.stride() + x as usize * 3;
        self.pixels[offset..offset + 3].copy_from_slice(&rgb);
    }

    /// 把整幅图填成一种颜色。
    pub fn fill(&mut self, rgb: Rgb) {
        for chunk in self.pixels.as_chunks_mut::<3>().0 {
            *chunk = rgb;
        }
    }

    /// 把某个矩形填成一种颜色；矩形会被夹到图像边界内，越界部分忽略。
    pub fn fill_rect(&mut self, rect: Rect, rgb: Rgb) -> usize {
        let Some(rect) = rect.intersect(self.size) else {
            return 0;
        };
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                let offset = y as usize * self.stride() + x as usize * 3;
                self.pixels[offset..offset + 3].copy_from_slice(&rgb);
            }
        }
        usize::try_from(rect.area()).unwrap_or(usize::MAX)
    }

    /// 非黑像素数（任一通道非 0）。`[MUST-GATE-015]` 的"非全黑"判据。
    #[must_use]
    pub fn non_black_pixels(&self) -> u64 {
        self.pixels
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0)
            .count() as u64
    }

    /// 是否全黑。`[MUST-GATE-015]` 明文要求 Golden **不得**全黑。
    #[must_use]
    pub fn is_all_black(&self) -> bool {
        self.pixels.iter().all(|byte| *byte == 0)
    }

    /// 不同颜色（RGB 三元组）的数量 —— 用来把"非全黑"从"只有一个像素亮着"里区分出来。
    #[must_use]
    pub fn distinct_color_count(&self) -> usize {
        self.pixels
            .as_chunks::<3>()
            .0
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    }

    /// 非黑像素占比（`0.0..=1.0`）。
    #[must_use]
    pub fn non_black_ratio(&self) -> f64 {
        if self.pixels.is_empty() {
            return 0.0;
        }
        self.non_black_pixels() as f64 / self.size.pixel_count() as f64
    }

    /// 转为灰度（ITU-R BT.601-7 亮度系数 `Y = 0.299R + 0.587G + 0.114B`），供 SSIM 消费。
    #[must_use]
    pub fn to_luma(&self) -> LumaImage {
        let data = self
            .pixels
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]))
            .collect();
        LumaImage {
            size: self.size,
            data,
        }
    }
}

/// 单通道亮度图（`f64`，范围 `0.0..=255.0`），SSIM 的输入。
#[derive(Debug, Clone, PartialEq)]
pub struct LumaImage {
    size: Size,
    data: Vec<f64>,
}

impl LumaImage {
    /// 尺寸。
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// 取某点亮度；越界返回 `None`。
    #[must_use]
    pub fn at(&self, x: u32, y: u32) -> Option<f64> {
        if x >= self.size.width || y >= self.size.height {
            return None;
        }
        Some(self.data[y as usize * self.size.width as usize + x as usize])
    }

    /// 全部亮度值（行主序）。
    #[must_use]
    pub fn data(&self) -> &[f64] {
        &self.data
    }

    /// 从原始亮度值构造（测试与手工构造用）。
    pub fn from_raw(size: Size, data: Vec<f64>) -> Option<Self> {
        if size.is_empty() || data.len() != usize::try_from(size.pixel_count()).ok()? {
            return None;
        }
        Some(Self { size, data })
    }
}
