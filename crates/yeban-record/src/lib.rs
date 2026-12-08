//! 录音侧的无锁 PCM 环形缓冲与后台落盘（[`ARCH-REC-001`]）。

use std::io::Write;

/// 录音信道的生产端（**音频线程持有**）。
#[derive(Debug)]
pub struct RecordSender {
    inner: rtrb::Producer<f32>,
    channels: u16,
    /// 因环满而被丢弃的**帧**数（可观测降级，见模块头）。
    dropped_frames: u64,
    /// 已成功推入的**帧**数。
    pushed_frames: u64,
}

/// 录音信道的消费端（**后台 I/O 线程持有**）。
#[derive(Debug)]
pub struct RecordReceiver {
    inner: rtrb::Consumer<f32>,
    channels: u16,
}

/// 建立一条录音信道。`capacity_frames` 是**帧**容量（内部会乘声道数）。
#[must_use]
pub fn record_channel(capacity_frames: usize, channels: u16) -> (RecordSender, RecordReceiver) {
    let samples = capacity_frames.saturating_mul(usize::from(channels.max(1)));
    let (producer, consumer) = rtrb::RingBuffer::new(samples.max(1));
    (
        RecordSender {
            inner: producer,
            channels: channels.max(1),
            dropped_frames: 0,
            pushed_frames: 0,
        },
        RecordReceiver {
            inner: consumer,
            channels: channels.max(1),
        },
    )
}

/// 用**可失败预留**预探 [`record_channel`] 需要的内存，失败时不让调用方进入
pub fn record_channel_preflight(
    capacity_frames: usize,
    channels: u16,
) -> Result<(), std::collections::TryReserveError> {
    let samples = capacity_frames.saturating_mul(usize::from(channels.max(1)));
    let mut probe: Vec<f32> = Vec::new();
    probe.try_reserve_exact(samples.max(1))?;
    Ok(())
}

impl RecordSender {
    /// 声道数。
    #[must_use]
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// 已推入的帧数。
    #[must_use]
    pub fn pushed_frames(&self) -> u64 {
        self.pushed_frames
    }

    /// 因环满而丢弃的帧数。
    #[must_use]
    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }

    /// 推入**一帧**（`frame.len()` 必须等于声道数）。
    pub fn push_frame(&mut self, frame: &[f32]) -> bool {
        let channels = usize::from(self.channels);
        if frame.len() != channels {
            return false;
        }
        if self.inner.slots() < channels {
            self.dropped_frames += 1;
            return false;
        }
        for &sample in frame {
            let pushed = self.inner.push(sample);
            debug_assert!(pushed.is_ok(), "前置检查已保证整帧放得下");
        }
        self.pushed_frames += 1;
        true
    }

    /// 环里还能放下多少**帧**（调用方可在推之前问，从而**整帧原子**地推）。
    #[must_use]
    pub fn spare_frames(&self) -> usize {
        self.inner.slots() / usize::from(self.channels)
    }
}

impl RecordReceiver {
    /// 声道数。
    #[must_use]
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// 取走最多 `max_frames` 帧，交给 `f` 逐帧处理（后台 I/O 线程用）。
    pub fn drain_frames<F>(&mut self, max_frames: usize, f: F) -> usize
    where
        F: FnMut(&[f32]),
    {
        let channels = usize::from(self.channels);
        let available = self.inner.slots();
        let inner = &mut self.inner;
        drain_frames_loop(
            channels,
            max_frames,
            available,
            |frame| {
                let Ok(chunk) = inner.read_chunk(channels) else {
                    return false;
                };
                let (first, second) = chunk.as_slices();
                let first_len = first.len();
                frame[..first_len].copy_from_slice(first);
                frame[first_len..].copy_from_slice(second);
                chunk.commit_all();
                true
            },
            f,
        )
    }
}

fn drain_frames_loop<R, F>(
    channels: usize,
    max_frames: usize,
    available_samples: usize,
    mut read_frame: R,
    mut f: F,
) -> usize
where
    R: FnMut(&mut [f32]) -> bool,
    F: FnMut(&[f32]),
{
    if channels == 0 || max_frames == 0 {
        return 0;
    }
    let whole = (available_samples / channels).min(max_frames);
    if whole == 0 {
        return 0;
    }
    let mut frame = vec![0.0f32; channels];
    let mut drained = 0usize;
    while drained < whole {
        if !read_frame(&mut frame) {
            break;
        }
        f(&frame);
        drained += 1;
    }
    drained
}

/// 把收到的帧**按交错顺序**刷到一个 [`Write`]（后台 I/O 线程用）。
#[derive(Debug)]
pub struct RecordDrain<W: Write> {
    receiver: RecordReceiver,
    sink: W,
    frames_written: u64,
}

impl<W: Write> RecordDrain<W> {
    /// 用一条已建立的接收端与一个写入器构造。
    #[must_use]
    pub fn new(receiver: RecordReceiver, sink: W) -> Self {
        Self {
            receiver,
            sink,
            frames_written: 0,
        }
    }

    /// 已写出的帧数。
    #[must_use]
    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    /// 抽干一轮（最多 `max_frames` 帧），把样本**小端 f32** 写进 sink。
    pub fn pump(&mut self, max_frames: usize) -> std::io::Result<usize> {
        let mut bytes: Vec<u8> = Vec::new();
        let written = self.receiver.drain_frames(max_frames, |frame| {
            for sample in frame {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
        });
        if written > 0 {
            self.sink.write_all(&bytes)?;
            self.sink.flush()?;
            self.frames_written += written as u64;
        }
        Ok(written)
    }

    /// 归还写入器（录音落盘后取回句柄）。
    pub fn into_inner(self) -> W {
        self.sink
    }
}

/// ⭐ **音频输入回调的"回调体"**（cpal 数据回调里**唯一**允许调用的函数）。
#[must_use]
pub fn push_input_block(sender: &mut RecordSender, block: &[f32], channels: u16) -> usize {
    if channels == 0 {
        return 0;
    }
    let width = usize::from(channels);
    let frames = block.len() / width;
    let mut accepted = 0usize;
    for index in 0..frames {
        let start = index * width;
        if sender.push_frame(&block[start..start + width]) {
            accepted += 1;
        }
    }
    accepted
}
