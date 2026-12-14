//! T-FIX-2019609：音源管理面板打开冻结 —— 「可用内置包」冷缓存不得在
//! 调用（UI）线程同步扫描；发布路径走非阻塞读数，后台算完经唤醒钩子
//! 通知面板重播（标记增量填充）。已安装扫描的异步/进度/取消由
//! T-FIX-626 既有判据覆盖，本文件只钉冷缓存这一残余冻结链。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use yeban_app::missing_sounds::{
    invalidate_usable_pack_cache, set_usable_packs_wake_hook, usable_builtin_pack_ids_nonblocking,
    usable_builtin_pack_ids_shared,
};
use yeban_app::sfz_load::SfzRoots;

/// 冷缓存：非阻塞读数立即返回空集（不付逐包 SFZ 完整性扫描），
/// 后台算完唤醒一次，之后读数与同步语义一致。
#[test]
fn cold_usable_packs_read_is_nonblocking_and_wakes_when_ready() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let hook_wakes = Arc::clone(&wakes);
    set_usable_packs_wake_hook(Arc::new(move || {
        hook_wakes.fetch_add(1, Ordering::SeqCst);
    }));
    invalidate_usable_pack_cache();

    let started = Instant::now();
    let cold = usable_builtin_pack_ids_nonblocking();
    let elapsed = started.elapsed();
    assert!(
        cold.is_empty(),
        "冷缓存非阻塞读数应先返回空集，实际 {} 件",
        cold.len()
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "冷缓存读数不得同步扫描，实际耗时 {elapsed:?}"
    );

    // 后台计算完成必须唤醒（面板据此重播标记）；给足慢机时间。
    let deadline = Instant::now() + Duration::from_secs(180);
    while wakes.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "后台可用包计算未在期限内唤醒");
        std::thread::sleep(Duration::from_millis(50));
    }

    let warm = usable_builtin_pack_ids_nonblocking();
    let sync = usable_builtin_pack_ids_shared(SfzRoots::none());
    assert_eq!(*warm, *sync, "后台算完后非阻塞读数应与同步语义一致");

    // 热缓存再次读数直接命中同一集合。
    let again = usable_builtin_pack_ids_nonblocking();
    assert_eq!(*again, *sync);
}
