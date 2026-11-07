//! Java `BooleanXorTest`（Wall 逻辑异或操作符允许开关）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/BooleanXorTest.java
//!
//! Java 断言：默认配置拒绝 `XOR` 逻辑异或条件；`conditionOpXorAllow=true`
//! 时放行同一 SQL。Rust 的 `WallConfig.condition_op_xor_allow` 默认值与
//! Java `conditionOpXorAllow`（false）一致。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.BooleanXorTest#test_false
///
/// 默认配置下 `id = 1 XOR id = 2` 必须被拒绝。
#[test]
fn boolean_xor_test_false() {
    let sql = "SELECT * from t where id = 1 XOR id = 2";
    let valid = WallUtils::is_validate_my_sql(sql).expect("Java asserts the default verdict");
    assert!(!valid);
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.BooleanXorTest#test_true
///
/// `conditionOpXorAllow=true` 时同一 SQL 必须放行。
#[test]
fn boolean_xor_test_true() {
    let sql = "SELECT * from t where id = 1 XOR id = 2";
    let mut config = WallConfig::builder().build();
    config.condition_op_xor_allow = true;
    let valid = WallUtils::is_validate_my_sql_with_config(sql, config)
        .expect("Java asserts the allow flag flips the verdict");
    assert!(valid);
}
