//! Java `ConstantArithmeticCheckTest`（Wall 常量算术允许开关）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/ConstantArithmeticCheckTest.java
//!
//! Java 断言：默认配置放行纯常量算术条件 `3 - 1`；`constArithmeticAllow=false`
//! 时拒绝同一 SQL（注意 Java 原 SQL 在 false 分支多一个空格，按原文照抄）。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.ConstantArithmeticCheckTest#test_true
///
/// 默认配置下 `where 3 - 1` 合法；SQL 逐字符照抄 Java 原文。
#[test]
fn constant_arithmetic_check_test_true() {
    let sql = "SELECT * from t where 3 - 1";
    let valid = WallUtils::is_validate_my_sql(sql).expect("Java asserts this passes validation");
    assert!(valid);
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.ConstantArithmeticCheckTest#test_false
///
/// `constArithmeticAllow=false` 时同一 SQL（Java 原文含双空格）必须被拒绝。
#[test]
fn constant_arithmetic_check_test_false() {
    let sql = "SELECT * from t where  3 - 1";
    let mut config = WallConfig::builder().build();
    config.const_arithmetic_allow = false;
    let valid = WallUtils::is_validate_my_sql_with_config(sql, config)
        .expect("Java asserts the flag merely flips the verdict");
    assert!(!valid);
}
