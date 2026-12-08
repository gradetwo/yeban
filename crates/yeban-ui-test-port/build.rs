//! 构建脚本：编译 Tier-1 夹具 `ui/fixture.slint`。

fn main() {
    let config = slint_build::CompilerConfiguration::new().with_debug_info(true);
    slint_build::compile_with_config("ui/fixture.slint", config)
        .expect("编译 ui/fixture.slint 失败 (Tier-1 测试夹具)");
}
