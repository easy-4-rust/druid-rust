//! Java `BitwiseOrTest`（Wall 位或操作符允许开关）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/BitwiseOrTest.java
//!
//! Java 用 `WallUtils.isValidateMySql(sql[, config])` 断言：默认配置放行
//! `|` 位或条件；`conditionOpBitwiseAllow=false` 时拒绝同一 SQL。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.BitwiseOrTest#test_true
///
/// 默认配置下 `|` 位或条件合法；SQL 逐字符照抄 Java 原文。
#[test]
fn bitwise_or_test_true() {
    let sql = "SELECT * from t where (id = 1) | 2";
    let valid = WallUtils::is_validate_my_sql(sql).expect("Java asserts this passes validation");
    assert!(valid);
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.BitwiseOrTest#test_false
///
/// `conditionOpBitwiseAllow=false` 时同一 SQL 必须被拒绝。
#[test]
fn bitwise_or_test_false() {
    let sql = "SELECT * from t where (id = 1) | 2";
    let mut config = WallConfig::builder().build();
    config.condition_op_bitwise_allow = false;
    let valid = WallUtils::is_validate_my_sql_with_config(sql, config)
        .expect("Java asserts the flag merely flips the verdict");
    assert!(!valid);
}
