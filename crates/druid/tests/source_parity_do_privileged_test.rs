//! Java `DoPrivilegedTest`（Wall privileged 作用域）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/DoPrivilegedTest.java
//!
//! 仅映射 `test_0_0` 与 `test_1`：`@@version_compile_os` 出现在 WHERE
//! 比较中默认拒绝；`doPrivileged` 作用域内 + `doPrivilegedAllow(true)`
//! 时同一探测 SELECT 放行。`test_0`（默认配置放行该探测 SELECT）在 Rust
//! 默认配置下仍拒绝，与 Java 不一致，manifest 保持 MISSING。

use druid::sql::{WallConfig, WallProvider, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.DoPrivilegedTest#test_0_0
///
/// 变量出现在 WHERE 比较右侧时默认拒绝。
#[test]
fn do_privileged_test_test_0_0() {
    assert!(
        !WallUtils::is_validate_my_sql("select * FROM X where version=@@version_compile_os")
            .expect("Java asserts @@version_compile_os in WHERE comparison is rejected")
    );
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.DoPrivilegedTest#test_1
///
/// `WallProvider.doPrivileged` 作用域内，`doPrivilegedAllow(true)` 配置
/// 放行同一探测 SELECT。
#[test]
fn do_privileged_test_test_1() {
    let config = WallConfig::builder().do_privileged_allow(true).build();
    WallProvider::do_privileged(|| {
        assert!(WallUtils::is_validate_my_sql_with_config(
            "select @@version_compile_os FROM X",
            config
        )
        .expect("Java asserts the probing SELECT passes inside doPrivileged"));
    });
}
