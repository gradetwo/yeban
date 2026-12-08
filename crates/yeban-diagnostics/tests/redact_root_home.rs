//! 回归：`HOME=/`（容器里以 root 跑、未设家目录的常见形态）不得把诊断包里

#[test]
fn root_home_is_not_used_as_a_redaction_needle() {
    // 本测试二进制只有一个测试；改自己的环境变量不会影响其它测试进程。
    // SAFETY: `set_var`/`remove_var` 在 Rust 2024 是 unsafe；此测试文件只有本测试，
    // 进程内没有并发读取环境的线程。
    unsafe {
        std::env::set_var("HOME", "/");
        std::env::remove_var("USERPROFILE");
    }
    let sample = br#"{"path":"/tmp/yeban/project.yeban","line":"a/b"}"#;
    assert_eq!(
        yeban_diagnostics::redact(sample),
        sample,
        "HOME=/ 时不得把每个路径分隔符都替换成 $HOME"
    );
}
