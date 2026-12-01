//! 守卫：**控制驱动的走带命令必须在落地点重建墙钟基准**（`ISS-MX3GKUZ7-72E1F2`）。
//!
//! ## 为什么这条判据必须存在
//!
//! 控制驱动（无声卡 / `open_device` 失败）下，播放头只有一个时钟：16 ms 心跳里的
//! `EngineHost::pump_wall_clock`。`send_transport` 为了"命令返回前就生效"会
//! `pump(1)`（文档登记的已知代价 = 128 帧），但**它不重置**
//! `wall_clock_pump_last` / `wall_clock_pump_debt_frames` ⇒ 下一跳仍按
//! "旧锚点 → 现在"的完整 elapsed 泵送，把命令之前那段墙钟**二次计入**：
//!
//! * 播放中在锚点后 8 ms 定位到 0（16 ms 心跳）：应得 384 帧、实得 896 帧 ⇒ 超 512 帧；
//! * 定位紧贴下一跳：超出约 891 帧；
//! * 4 ms 快速暂停再恢复：暂停区间被补进恢复后的第一次泵送 ⇒ 多 192 帧。
//!
//! 这三条都不是"128 帧代价"本身，而是**额外的墙钟时段**：用户看到的是"定位过头"
//! 和"暂停后位置跳一下"，而 UI 上没有任何读数会说明它。
//!
//! ## 为什么是文本级判据
//!
//! 缺陷的形状是**顺序**（门装在立锚之后、重建装在命令落地之前），而两种错误顺序都
//! 能被 `cargo test` 通过：它们只在"真实 16 ms 心跳 + 用户手速"下显形。本判据把顺序
//! 钉在源码上，并由 `cargo test` 保证它不会随重构静默失效。
//!
//! ⛔ 不提供白名单：合法的形状只有本文钉的这几种。

use std::fs;
use std::path::PathBuf;

fn engine_host_src() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/engine_host.rs");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("读 {} 失败: {error}", path.display()))
}

/// 从 `needle` 起截一段（到下一个 `\n    }` 为止，即"一个方法体"的粗略边界）。
fn body_after<'a>(src: &'a str, needle: &str) -> &'a str {
    let start = src
        .find(needle)
        .unwrap_or_else(|| panic!("源码里找不到 `{needle}`"));
    let rest = &src[start..];
    let end = rest.find("\n    fn ").unwrap_or(rest.len());
    &rest[..end]
}

/// 判据一：`dispatch_transport` 的控制腿在**推完量子之后**重建墙钟基准。
///
/// 顺序是判据的全部内容：
/// * 重建在 `pump(1)` **之前** ⇒ 锚点早于本量子，128 帧被算两次（同一个缺陷换了个位置）；
/// * 没有重建 ⇒ issue 原文的 512–891 帧超出。
#[test]
fn transport_commands_reanchor_wall_clock_after_pumping() {
    let src = engine_host_src();
    let dispatch = body_after(&src, "fn dispatch_transport(");

    let pump = dispatch
        .find("self.pump(1);")
        .expect("控制腿必须仍用 pump(1) 让命令在返回前生效");
    let reanchor = dispatch
        .find("self.reanchor_wall_clock_after_transport();")
        .expect("控制腿必须调用 reanchor_wall_clock_after_transport()");
    assert!(
        pump < reanchor,
        "reanchor 必须在 pump(1) 之后：锚点要落在本量子推完之后，否则这一段墙钟被算两次"
    );

    // 控制腿的门还在（`let control = self.runtime.is_some();`），否则整段死代码。
    assert!(
        dispatch.contains("let control = self.runtime.is_some();"),
        "dispatch_transport 必须仍以 runtime 是否存在区分控制腿/设备腿"
    );
}

/// 判据二：重建函数只做两件事 —— 余帧清零、按"能不能泵"决定锚点。
#[test]
fn reanchor_zeroes_debt_and_rebuilds_anchor() {
    let src = engine_host_src();
    let body = body_after(&src, "fn reanchor_wall_clock_after_transport(&mut self)");
    assert!(
        body.contains("self.wall_clock_pump_debt_frames = 0.0;"),
        "重建必须清掉余帧：命令之前的零头在定位之后没有意义"
    );
    assert!(
        body.contains("self.wall_clock_is_pumpable()"),
        "重建必须走同一个前提判定（播放中才立锚）"
    );
    assert!(
        body.contains("self.wall_clock_pump_last = Some(std::time::Instant::now());"),
        "播放中必须把锚点搬到**现在**"
    );
    assert!(
        body.contains("self.reset_wall_clock_anchor();"),
        "停住 / 设备腿必须清空锚点（暂停期间不欠量）"
    );
}

/// 判据三：`pump_wall_clock` 的门装在**立锚之前**。
///
/// 旧形状 `let last = self.wall_clock_pump_last.replace(now);` 会把锚点立在
/// "还没判停"的那一刻：启动后第一个停止心跳留下锚点、第二次才清；Play 落在两跳之间
/// 就把停止的时间算进播放。
#[test]
fn pump_wall_clock_gates_before_anchoring() {
    let src = engine_host_src();
    let body = body_after(&src, "pub fn pump_wall_clock(&mut self) -> u64 {");
    let gate = body
        .find("if !self.wall_clock_is_pumpable()")
        .expect("pump_wall_clock 必须先判前提");
    let anchor = body
        .find("self.wall_clock_pump_last.replace(now)")
        .expect("pump_wall_clock 仍要推进锚点");
    assert!(gate < anchor, "门必须在立锚之前，否则停止态的锚点会漏下来");
    assert!(
        body.contains("self.reset_wall_clock_anchor();"),
        "前提不成立时必须在同一跳里清掉锚点，⛔ 不许留给下一跳"
    );
}

/// 判据四：三处判定共用**一个**谓词，⛔ 不许各写一套。
#[test]
fn single_gate_predicate_is_shared() {
    let src = engine_host_src();
    // 旧形状（三处各写一遍的反向判断）必须**彻底消失**，只剩正向谓词一处。
    let legacy = "self.runtime.is_none() || !self.transport().state.is_running()";
    assert_eq!(
        src.matches(legacy).count(),
        0,
        "旧的反向判断必须全部收口到 wall_clock_is_pumpable（仍有残留）"
    );
    assert_eq!(
        src.matches("fn wall_clock_is_pumpable(&self) -> bool {")
            .count(),
        1,
        "墙钟前提只允许有一个定义"
    );
    assert!(
        src.contains("fn wall_clock_is_pumpable(&self) -> bool {"),
        "必须有唯一的 wall_clock_is_pumpable 谓词"
    );
    let pump_for = body_after(&src, "fn pump_wall_clock_for(&mut self");
    assert!(
        pump_for.contains("self.wall_clock_is_pumpable()"),
        "可注入核的门也必须走同一个谓词（两处口径不许分叉）"
    );
}
