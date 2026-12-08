//! `[BASELINE-003]` 的**判决读数派遣器**：把 `examples/fps_gpu.rs` 跑起来，

#![allow(unused)]
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `[BASELINE-003]` GPU 档的读数行前缀（与 `examples/fps_gpu.rs` 同款）。
const LINE_PREFIX: &str = "BASELINE-003";
/// 派遣器的硬上限：超时**杀掉子进程**并判失败（不留窗口、不留进程）。
const CHILD_TIMEOUT: Duration = Duration::from_secs(600);

/// 报告一行到**进程级 stderr**（与 `yeban-ui-test-port::report_line` 同款理由：
fn shout(line: &str) {
    eprintln!("{line}");
    if let Ok(mut fd) = std::fs::OpenOptions::new().write(true).open("/dev/stderr") {
        use std::io::Write as _;
        let _ = fd.write_all(line.as_bytes());
        let _ = fd.write_all(b"\n");
    }
}

/// 子进程输出（stdout/stderr 分开留，失败时两段都打出来）。
struct ChildRun {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
    elapsed: Duration,
}

impl ChildRun {
    fn combined(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

/// 拉起 `cargo run --release -p yeban-app --locked --example fps_gpu` 并等它自己结束。
fn run_gpu_example() -> Result<ChildRun, String> {
    let started = Instant::now();
    let mut child = Command::new(env!("CARGO"))
        .args([
            "run",
            "--release",
            "-p",
            "yeban-app",
            "--locked",
            "--example",
            "fps_gpu",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("无法拉起 GPU 档 (`cargo run --example fps_gpu`): {err}"))?;

    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(err) => return Err(format!("等待 GPU 档子进程失败: {err}")),
        }
        if started.elapsed() > CHILD_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "GPU 档子进程超过 {:?} 未结束 —— 已杀掉（不留窗口/不留进程）",
                CHILD_TIMEOUT
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    let output = child
        .wait_with_output()
        .map_err(|err| format!("收集 GPU 档子进程输出失败: {err}"))?;
    Ok(ChildRun {
        status: output.status,
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        elapsed: started.elapsed(),
    })
}

/// `[BASELINE-003]`：**判决读数必须来自 GPU 路径**（`winit` + `FemtoVG`/OpenGL）。
const INSTRUMENT_PINS: &[(&str, &str)] = &[
    (
        "闸 ①（显式选择）的后端名",
        "let requested_backend = \"winit\";",
    ),
    (
        "闸 ①（显式选择）的渲染器名",
        "let requested_renderer = \"femtovg\";",
    ),
    (
        "闸 ① 把**请求值**绑进调用点（否则打印的\"声明\"不是请求值的反射）",
        ".backend_name(requested_backend.to_string())",
    ),
    (
        "闸 ① 把**请求值**绑进调用点（同上）",
        ".renderer_name(requested_renderer.to_string())",
    ),
    (
        "闸 ① `require_opengl`（选不到 GL 路径只会失败, 不回退）",
        ".require_opengl()",
    ),
    (
        "闸 ② 不订阅全局 `SLINT_BACKEND`",
        "remove_var(\"SLINT_BACKEND\")",
    ),
    ("入口仍在**真主线程**上（example 的 `main()`）", "fn main()"),
    (
        "正式门限**逐字**是规格自己的 2 ms（不是别的、更松的数）",
        "const DRAW_BUDGET_MS: f64 = 2.0;",
    ),
    (
        "正式读数来自**绘制回调**（而不是墙钟帧周期）",
        "set_rendering_notifier",
    ),
    (
        "绘制回调区间的起点",
        "slint::RenderingState::BeforeRendering",
    ),
    (
        "绘制回调区间的终点（上游语义 = 后备缓冲尚未送显 ⇒ 不含呈现）",
        "slint::RenderingState::AfterRendering",
    ),
    (
        "墙钟帧周期必须被**明确标注为环境**（非门限）",
        "环境(非门限)",
    ),
];

/// 断言仪器 PIN 全部成立（纯文字契约，不开窗口）。
fn assert_instrument_pins(example: &str) {
    for (why, needle) in INSTRUMENT_PINS {
        assert!(
            example.contains(*needle),
            "GPU 档的{why}被改掉了: `examples/fps_gpu.rs` 里找不到 `{needle}` —— \
             静默回退到软件光栅化、或把正式口径改回墙钟帧周期, 都会变成静默的; 本判据拒绝"
        );
    }
    assert!(
        !example.contains("SLINT_BACKEND\").is_err()"),
        "`examples/fps_gpu.rs` 不许把 SLINT_BACKEND 当事实源（它必须是全局的、被摘掉的那个）"
    );
}

/// `[BASELINE-003]` 的**文字契约**：仪器必须仍是"GPU 路径 + 绘制回调 ≤2ms + 墙钟标注为环境"。
#[test]
fn baseline_003_instrument_pins_hold_without_a_window() {
    assert_instrument_pins(include_str!("../examples/fps_gpu.rs"));
}

#[test]
#[ignore = "会真的开一个 winit 窗口并在事件循环里跑 600 帧; 由手动档 fps 用 --ignored 拉起"]
fn baseline_003_reading_comes_from_the_gpu_path() {
    let example = include_str!("../examples/fps_gpu.rs");
    assert_instrument_pins(example);

    let run = match run_gpu_example() {
        Ok(run) => run,
        Err(reason) => panic!("{reason}"),
    };
    for line in run.combined().lines().filter(|l| l.contains(LINE_PREFIX)) {
        shout(line);
    }

    let combined = run.combined();
    let expect_path = "路径=GPU(winit+FemtoVG/OpenGL)";
    let missing: Vec<&str> = [
        "请求 backend_name=winit renderer_name=femtovg require_opengl=true 已接受=true",
        "require_opengl=true",
        expect_path,
        "结果=已测",
        "见证窗口已映射=true",
        "见证字符数下限=100000",
        "绘制回调(正式门限 p99<=2ms, 不含呈现)",
        "见证绘制API=NativeOpenGL",
        "见证配对失衡=0",
        "环境(非门限): 墙钟帧间隔",
    ]
    .into_iter()
    .filter(|needle| !combined.contains(needle))
    .collect();
    assert!(
        missing.is_empty(),
        "GPU 档没有给出「读数来自 GPU 路径」的证据 (缺 {missing:?}) —— 退出码 {:?}, 耗时 {:?}\n\
         ==== 子进程 stdout ====\n{}\n==== 子进程 stderr ====\n{}",
        run.status.code(),
        run.elapsed,
        run.stdout,
        run.stderr
    );
    assert!(
        run.status.success(),
        "GPU 档子进程非零退出 ({:?}) —— 本判据记失败, **绝不**回退到软件读数\n\
         ==== 子进程 stdout ====\n{}\n==== 子进程 stderr ====\n{}",
        run.status.code(),
        run.stdout,
        run.stderr
    );
    assert!(
        !combined.contains("路径=软件光栅化"),
        "这一次读数里同时出现了软件路径 —— 门禁的行读数必须是唯一的 GPU 档\n{}",
        run.combined()
    );

    shout(&format!(
        "{LINE_PREFIX}(GPU档) 派遣器结论: 读数**已测**(入口=examples/fps_gpu.rs, 退出码=0, 耗时={:?}); \
         正式门限 = 绘制回调 p99 ≤ 2ms(`[UI-NOTE-001]` 步骤 ④)是否达标由人读上面那行判定, \
         墙钟帧间隔只是环境读数 —— 本条判据**不**宣布门禁通过",
        run.elapsed
    ));
}
