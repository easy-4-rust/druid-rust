//! Java `StrictSyntaxCheckTest`（Wall 严格语法检查开关）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/StrictSyntaxCheckTest.java
//!
//! 仅映射 `test_syntax_1`：`strictSyntaxCheck=false` 时残缺 SQL
//! `SELECT SELECT` 放行。`test_syntax`（默认配置拒绝该 SQL）在 Rust wall
//! 引擎下当前判定为放行，与 Java 不一致，manifest 保持 MISSING。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.StrictSyntaxCheckTest#test_syntax_1
///
/// 关闭严格语法检查后，Java 注释标注的"部分永真"残缺 SQL 放行。
#[test]
fn strict_syntax_check_test_syntax_1() {
    let sql = "SELECT SELECT"; // 部分永真（Java 原注释）
    let mut config = WallConfig::builder().build();
    config.strict_syntax_check = false;
    let valid = WallUtils::is_validate_my_sql_with_config(sql, config)
        .expect("Java asserts relaxed strict-syntax mode passes");
    assert!(valid);
}
