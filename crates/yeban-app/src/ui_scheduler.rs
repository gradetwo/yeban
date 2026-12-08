//! L-08：以 `main.rs` 的 16 ms 主心跳为唯一基准时钟的 UI 帧分频调度器。

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// 主心跳周期（与 `main.rs::HEARTBEAT_PERIOD_MS` 保持一致）。
pub const HEARTBEAT_PERIOD_MS: u64 = 16;

type TimerCallback = Rc<RefCell<Box<dyn FnMut()>>>;

struct Job {
    active: bool,
    mode: slint::TimerMode,
    period_frames: u64,
    next_frame: u64,
    callback: Option<TimerCallback>,
}

impl Job {
    fn inactive() -> Self {
        Self {
            active: false,
            mode: slint::TimerMode::Repeated,
            period_frames: 1,
            next_frame: 0,
            callback: None,
        }
    }
}

thread_local! {
    static SCHEDULER: RefCell<Scheduler> = RefCell::new(Scheduler::default());
}

#[derive(Default)]
struct Scheduler {
    frame: u64,
    jobs: Vec<Weak<RefCell<Job>>>,
}

/// 把一次 `Duration` 折算成不少于 1 的帧数（四舍五入到最近帧）。
#[must_use]
pub fn frames_for(duration: Duration) -> u64 {
    let millis = duration.as_millis();
    let half = u128::from(HEARTBEAT_PERIOD_MS / 2);
    let frames = millis.saturating_add(half) / u128::from(HEARTBEAT_PERIOD_MS);
    u64::try_from(frames).unwrap_or(u64::MAX).max(1)
}

/// 推进一帧并执行所有到期任务。
pub fn pump() {
    let (frame, jobs) = SCHEDULER.with(|scheduler| {
        let mut scheduler = scheduler.borrow_mut();
        scheduler.frame = scheduler.frame.saturating_add(1);
        (scheduler.frame, scheduler.jobs.clone())
    });

    for weak in jobs {
        let job = some_or_continue!(weak.upgrade());

        let callback = {
            let mut job = job.borrow_mut();
            if !job.active || frame < job.next_frame {
                continue;
            }
            match job.mode {
                slint::TimerMode::Repeated => {
                    job.next_frame = frame.saturating_add(job.period_frames.max(1));
                }
                slint::TimerMode::SingleShot => {
                    job.active = false;
                }
                _ => {
                    job.active = false;
                }
            }
            job.callback.clone()
        };

        if let Some(callback) = callback {
            let mut callback = callback.borrow_mut();
            callback();
        }
    }

    SCHEDULER.with(|scheduler| {
        scheduler
            .borrow_mut()
            .jobs
            .retain(|job| job.strong_count() > 0);
    });
}

/// 当前帧号（测试/诊断用）。
#[must_use]
pub fn current_frame() -> u64 {
    SCHEDULER.with(|scheduler| scheduler.borrow().frame)
}

/// `slint::Timer` 的帧分频替身：API 形状保持一致，内部不建系统定时器。
pub struct UiTimer {
    job: Rc<RefCell<Job>>,
    registered: Cell<bool>,
}

impl Default for UiTimer {
    fn default() -> Self {
        Self {
            job: Rc::new(RefCell::new(Job::inactive())),
            registered: Cell::new(false),
        }
    }
}

impl UiTimer {
    /// 启动（或重启动）计时器。语义与 `slint::Timer::start` 对齐：
    pub fn start(
        &self,
        mode: slint::TimerMode,
        interval: Duration,
        callback: impl FnMut() + 'static,
    ) {
        let period_frames = frames_for(interval);
        let callback: TimerCallback = Rc::new(RefCell::new(Box::new(callback)));

        let (frame, phase) = SCHEDULER.with(|scheduler| {
            let scheduler = scheduler.borrow();
            (scheduler.frame, scheduler.jobs.len() as u64)
        });
        let phase = phase % period_frames;
        let delay = period_frames.saturating_sub(phase).max(1);

        {
            let mut job = self.job.borrow_mut();
            job.active = true;
            job.mode = mode;
            job.period_frames = period_frames;
            job.next_frame = frame.saturating_add(delay);
            job.callback = Some(callback);
        }

        if !self.registered.replace(true) {
            SCHEDULER.with(|scheduler| {
                scheduler.borrow_mut().jobs.push(Rc::downgrade(&self.job));
            });
        }
    }

    /// 停止计时器；已在队列里的槽会在下一次 `pump` 跳过。
    pub fn stop(&self) {
        self.job.borrow_mut().active = false;
    }
}

impl Drop for UiTimer {
    fn drop(&mut self) {
        self.job.borrow_mut().active = false;
    }
}
