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
        let Ok(mut chunk) = self.inner.write_chunk(channels) else {
            self.dropped_frames += 1;
            return false;
        };
        let (first, second) = chunk.as_mut_slices();
        let first_len = first.len();
        first.copy_from_slice(&frame[..first_len]);
        second.copy_from_slice(&frame[first_len..]);
        chunk.commit_all();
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
    pub fn drain_frames<F>(&mut self, max_frames: usize, mut f: F) -> usize
    where
        F: FnMut(&[f32]),
    {
        let channels = usize::from(self.channels);
        if channels == 0 || max_frames == 0 {
            return 0;
        }
        let whole = (self.inner.slots() / channels).min(max_frames);
        if whole == 0 {
            return 0;
        }
        let Ok(chunk) = self.inner.read_chunk(whole * channels) else {
            return 0;
        };
        let (first, second) = chunk.as_slices();
        let first_full = first.chunks_exact(channels);
        let rem1 = first_full.remainder();
        for frame in first_full {
            f(frame);
        }
        let second_rest = if rem1.is_empty() {
            second
        } else {
            let need = channels - rem1.len();
            let mut stack_buf = [0.0f32; 8];
            let mut heap_buf = Vec::new();
            let split_frame: &mut [f32] = if channels <= stack_buf.len() {
                &mut stack_buf[..channels]
            } else {
                heap_buf.resize(channels, 0.0);
                &mut heap_buf
            };
            split_frame[..rem1.len()].copy_from_slice(rem1);
            split_frame[rem1.len()..].copy_from_slice(&second[..need]);
            f(split_frame);
            &second[need..]
        };
        for frame in second_rest.chunks_exact(channels) {
            f(frame);
        }
        chunk.commit_all();
        whole
    }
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
        let channels = usize::from(self.receiver.channels);
        let est_frames = self
            .receiver
            .inner
            .slots()
            .checked_div(channels)
            .unwrap_or(0)
            .min(max_frames);
        let mut bytes: Vec<u8> = Vec::with_capacity(est_frames * channels * 4);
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
    if channels == 0 || sender.channels != channels {
        return 0;
    }
    let width = usize::from(channels);
    let frames = block.len() / width;
    if frames == 0 {
        return 0;
    }
    let avail_frames = (sender.inner.slots() / width).min(frames);
    if avail_frames > 0
        && let Ok(mut chunk) = sender.inner.write_chunk(avail_frames * width)
    {
        let src = &block[..avail_frames * width];
        let (first, second) = chunk.as_mut_slices();
        let first_len = first.len();
        first.copy_from_slice(&src[..first_len]);
        second.copy_from_slice(&src[first_len..]);
        chunk.commit_all();
        sender.pushed_frames += avail_frames as u64;
        sender.dropped_frames += (frames - avail_frames) as u64;
        return avail_frames;
    }
    sender.dropped_frames += frames as u64;
    0
}
