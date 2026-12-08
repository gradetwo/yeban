//! ⭐ T-FIX-1545（phase 2）：渲染期进程外隔离判据（真子进程，非 mock）。
//!
//! 1. 隔离实例能真的渲染（stub 正弦经 shm 回传非静音）；
//! 2. 状态往返（直接实例的 PluginState → 隔离实例恢复 → 回读一致）；
//! 3. 子进程崩溃 ⇒ 响亮 `IsolationChildFailed`，测试进程存活；
//! 4. 看门狗对挂死的 PROC 超时 kill ⇒ 响亮错误，⛔ 不回退进程内。
//!
//! 语言 / 平台前提：本机 Linux aarch64；`#[cfg(unix)]`（shm 走 /dev/shm + mmap）。
//! env 在同一测试进程内顺序设置，故只用一个 `#[test]` 做行为场景；
//! 另有一个纯源码守卫钉"看门狗有 try_wait/kill、无静默回退"。

#![cfg(unix)]

use yeban_plugin_host::isolated::{load_effect_isolated, load_isolated};
use yeban_plugin_host::probe::PROBE_BIN_ENV;
use yeban_plugin_host::{HostError, PluginInstance, StubEffect};

const ISOLATED_SRC: &str = include_str!("../src/isolated.rs");

fn probe_bin() -> String {
    env!("CARGO_BIN_EXE_yeban-plugin-probe").to_string()
}

#[test]
fn phase2_isolated_rendering_smoke_and_watchdog() {
    // SAFETY: 单线程入口设置本测试专用 env；本文件只有一个行为 #[test]。
    // SAFETY: 单线程测试入口顺序设置本文件专用 env，无并发读者。
    unsafe {
        std::env::set_var(PROBE_BIN_ENV, probe_bin());
    }

    // ① 隔离实例真的渲染：stub:gain 效果器经 shm 回传非静音（输入 0.5）。
    let mut inst = load_effect_isolated("stub:gain", None).expect("隔离实例加载");
    inst.activate(48_000.0, 128).expect("激活");
    assert!(inst.is_active());
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let in_l = vec![0.5f32; 128];
    let in_r = vec![0.5f32; 128];
    inst.process_audio(&[], &in_l, &in_r, &mut l, &mut r)
        .expect("隔离渲染");
    assert!(l.iter().any(|v| *v != 0.0), "隔离实例应输出非静音样本");
    inst.deactivate();

    // ② 状态往返：直接 StubEffect 抓状态 → 隔离效果器恢复 → 回读一致。
    let mut direct = StubEffect::new();
    direct.set_parameter(0, 0.5).expect("直接效果器设增益");
    let saved = direct.save_state().expect("直接存状态");
    let mut isolated = load_effect_isolated("stub:gain", None).expect("隔离效果器");
    assert_eq!(
        isolated.latency_samples(),
        0,
        "未激活的隔离实例延迟必须为 0"
    );
    isolated.activate(48_000.0, 128).expect("隔离效果器激活");
    isolated.restore_state(&saved).expect("隔离恢复状态");
    let back = isolated.save_state().expect("隔离回读状态");
    assert_eq!(saved.encode(), back.encode(), "状态必须逐字节往返");
    let mut direct_params = StubEffect::new();
    let expected_params = direct_params.parameters().expect("直接效果器参数表");
    assert_eq!(
        isolated.parameters().expect("隔离参数表"),
        expected_params,
        "隔离参数枚举必须与进程内同源一致"
    );
    drop(isolated);

    // ②b 真实延迟读数：stub:latency 自报 64 样本，隔离实例必须在激活后读回，
    // 而不是恒 0；停用后回到 0，与 trait 契约一致。
    let mut delayed = load_effect_isolated("stub:latency", None).expect("隔离延迟效果器");
    assert_eq!(delayed.latency_samples(), 0, "未激活时延迟必须为 0");
    delayed.activate(48_000.0, 128).expect("延迟效果器激活");
    assert_eq!(
        delayed.latency_samples(),
        64,
        "隔离实例必须代理子进程 LAT 的真实读数（恒 0 会让 PDC 按 0 补偿、伤相位）"
    );
    delayed.deactivate();
    assert_eq!(delayed.latency_samples(), 0, "停用后延迟必须归零");
    drop(delayed);

    // ③ 子进程崩溃：探针指向 /bin/false ⇒ 立即退出 ⇒ 响亮错误，本进程存活。
    // SAFETY: 同上，顺序设置测试用 env。
    unsafe {
        std::env::set_var(PROBE_BIN_ENV, "/bin/false");
    }
    match load_isolated("stub:sine", None) {
        Err(HostError::IsolationChildFailed(_)) | Err(HostError::IsolationUnavailable(_)) => {}
        Err(other) => panic!("子进程立即退出必须报隔离错误，实得 {other}"),
        Ok(_) => panic!("子进程立即退出却返回了实例（静默回退？）"),
    }
    let _survived = 1 + 1; // 能走到这里即"宿主进程存活"

    // ④ 看门狗：挂死 PROC 在 250ms 内被 kill，报超时且不回退进程内。
    //
    // 时序（T-FIX-2006003）：250ms 只能约束**要验的那一条** PROC，⛔ 不能连
    // load/activate 的握手一起压到 250ms —— 慢机上子进程启动加握手本来就可能
    // 超过 250ms，先设 env 会让 `load_isolated` 报「隔离子进程超时」，用例死在
    // `expect("隔离实例")`，根本走不到要验的看门狗。所以：先在**默认 5s** 下完成
    // load + activate（挂死钩子 `YEBAN_PLUGIN_TEST_HANG_PROC` 只作用于 PROC，
    // 握手不受它影响），再把单条命令超时收紧到 250ms，最后发 PROC。
    // SAFETY: 同上，顺序设置看门狗测试用 env。
    unsafe {
        std::env::set_var(PROBE_BIN_ENV, probe_bin());
        std::env::set_var("YEBAN_PLUGIN_TEST_HANG_PROC", "1");
        std::env::remove_var("YEBAN_PLUGIN_ISOLATION_TIMEOUT_MS");
    }
    let mut hung = load_isolated("stub:sine", None).expect("隔离实例");
    hung.activate(48_000.0, 128).expect("激活");
    // 握手已完成；现在才把「单条命令」超时收紧到 250ms，让挂死的 PROC 撞看门狗。
    // SAFETY: 同上，顺序设置看门狗测试用 env。
    unsafe {
        std::env::set_var("YEBAN_PLUGIN_ISOLATION_TIMEOUT_MS", "250");
    }
    match hung.process(&[], 128, &mut l, &mut r) {
        Err(HostError::IsolationChildFailed(msg)) => {
            assert!(msg.contains("超时"), "看门狗必须报超时: {msg}");
        }
        Err(other) => panic!("挂死必须报看门狗超时，实得 {other}"),
        Ok(()) => panic!("挂死却静默成功（回退进程内？）"),
    }
    // 清理测试钩，避免影响本进程后续（本文件只此一个行为测试）。
    // SAFETY: 同上，清理本测试专用 env。
    unsafe {
        std::env::remove_var("YEBAN_PLUGIN_TEST_HANG_PROC");
        std::env::remove_var("YEBAN_PLUGIN_ISOLATION_TIMEOUT_MS");
    }
}

#[test]
fn watchdog_has_try_wait_kill_and_no_inprocess_fallback() {
    assert!(
        ISOLATED_SRC.contains("try_wait()"),
        "看门狗必须检测子进程退出"
    );
    assert!(
        ISOLATED_SRC.contains("child.kill()"),
        "超时必须 kill 子进程"
    );
    assert!(
        ISOLATED_SRC.contains("看门狗已 kill"),
        "request() 的超时分支必须真的走 kill（不在 Drop 里兜底）"
    );
    assert!(
        ISOLATED_SRC.contains("未回退进程内") && ISOLATED_SRC.contains("不回退进程内"),
        "崩溃 / 超时路径必须显式声明不回退进程内"
    );
    // 隔离加载器不得调用进程内 Host::load 作为兜底。
    assert!(
        !ISOLATED_SRC.contains("Host::load("),
        "隔离模块不得静默回退 Host::load"
    );
}
