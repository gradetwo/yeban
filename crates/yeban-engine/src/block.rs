//! 定长音频块与**栈上** `[f32; N]` 缓冲约定。[ARCH-RT-001, ARCH-DET-001, ROAD-M2-007]

/// 规范默认块长 (frames)：L1 确定性契约要求固定 128 采样点
pub const DEFAULT_BLOCK_FRAMES: usize = 128;

/// 本 crate 允许的最大块长（frames）。
pub const MAX_BLOCK_FRAMES: usize = 1024;

/// 立体声通道数（本 crate 的渲染量子固定为立体声）。
pub const STEREO_CHANNELS: usize = 2;

/// 批量 SPSC 交换用的栈上临时缓冲类型（[ROAD-M2-007] 的 `[f32; 128]`）。
pub type ScratchBuffer<const N: usize> = [f32; N];

/// 规范块长的 `AudioBlock` 别名（`[f32; 128]` × 2 通道）。
pub type StereoBlock = AudioBlock<DEFAULT_BLOCK_FRAMES>;

/// 立体声定长音频块，全部存储在**栈上**（`[f32; FRAMES]` × 2）。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioBlock<const FRAMES: usize> {
    left: [f32; FRAMES],
    right: [f32; FRAMES],
    frames: usize,
}

impl<const FRAMES: usize> AudioBlock<FRAMES> {
    /// 新建一个静音块，`frames = FRAMES`。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            left: [0.0; FRAMES],
            right: [0.0; FRAMES],
            frames: FRAMES,
        }
    }

    /// 容量（编译期常量）。
    #[must_use]
    pub const fn capacity(&self) -> usize {
        FRAMES
    }

    /// 本块有效帧数（`<= capacity()`）。
    #[must_use]
    pub const fn frames(&self) -> usize {
        self.frames
    }

    /// 把有效帧数收窄到 `frames`（超过容量则钳到容量）。
    pub fn set_frames(&mut self, frames: usize) -> usize {
        self.frames = frames.min(FRAMES);
        self.frames
    }

    /// 恢复为"整块有效"。
    pub const fn set_full(&mut self) {
        self.frames = FRAMES;
    }

    /// 把有效帧数清零（`frames = 0`，内容保留）。
    pub const fn clear_frames(&mut self) {
        self.frames = 0;
    }

    /// 把整块缓冲写 0，**不改变**有效帧数（实时路径用这个，随后再 `set_frames`）。
    pub fn silence(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
    }

    /// 全部有效帧写 0 并恢复整块有效。
    pub fn reset_silence(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.frames = FRAMES;
    }

    /// 左声道只读视图（长度为 [`frames`](Self::frames)）。
    #[must_use]
    pub fn left(&self) -> &[f32] {
        &self.left[..self.frames]
    }

    /// 右声道只读视图（长度为 [`frames`](Self::frames)）。
    #[must_use]
    pub fn right(&self) -> &[f32] {
        &self.right[..self.frames]
    }

    /// 左声道可变视图（长度为 [`frames`](Self::frames)）。
    pub fn left_mut(&mut self) -> &mut [f32] {
        let frames = self.frames;
        &mut self.left[..frames]
    }

    /// 右声道可变视图（长度为 [`frames`](Self::frames)）。
    pub fn right_mut(&mut self) -> &mut [f32] {
        let frames = self.frames;
        &mut self.right[..frames]
    }

    /// 左右声道可变视图，一次借用两者。
    pub fn stereo_mut(&mut self) -> (&mut [f32], &mut [f32]) {
        let frames = self.frames;
        (&mut self.left[..frames], &mut self.right[..frames])
    }

    /// 按通道索引取块内某帧（`channel` 0 为左，非 0 为右）。
    #[must_use]
    pub fn get(&self, channel: usize, frame: usize) -> Option<f32> {
        if frame >= self.frames {
            return None;
        }
        Some(if channel == 0 {
            self.left[frame]
        } else {
            self.right[frame]
        })
    }
}

impl<const FRAMES: usize> Default for AudioBlock<FRAMES> {
    fn default() -> Self {
        Self::new()
    }
}

/// 编译期断言 `FRAMES` 是规范允许的块长。
pub const fn assert_supported_frames<const FRAMES: usize>() {
    const SUPPORTED: [usize; 5] = [64, 128, 256, 512, MAX_BLOCK_FRAMES];
    let mut i = 0;
    let mut found = false;
    while i < SUPPORTED.len() {
        if SUPPORTED[i] == FRAMES {
            found = true;
        }
        i += 1;
    }
    assert!(
        found,
        "AudioBlock<FRAMES>: FRAMES must be one of 64/128/256/512/1024 [MODEL-AST-002]"
    );
}

const _: () = assert_supported_frames::<DEFAULT_BLOCK_FRAMES>();
const _: () = assert_supported_frames::<MAX_BLOCK_FRAMES>();
