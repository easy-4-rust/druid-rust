//! Java `MustParameterizedTest4`（强制参数化：NOT IN 字面量列表）的来源
//! 语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/MustParameterizedTest4.java
//!
//! 两个用例全量映射：`where id not in (3, 5)` 字面量列表被拒绝。
//! SQL 逐字符照抄 Java 原文。

use druid::sql::{WallConfig, WallUtils};

/// 构造与 Java `setUp` 等价的 `mustParameterized=true` 配置。
fn must_parameterized_config() -> WallConfig {
    let mut config = WallConfig::builder().build();
    config.must_parameterized = true;
    config
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.MustParameterizedTest4#testMySql
///
/// NOT IN 字面量列表在强制参数化下被拒绝。
#[test]
fn must_parameterized_test4_test_my_sql() {
    let sql = "select * from t where id not in (3, 5)";

    assert!(
        !WallUtils::is_validate_my_sql_with_config(sql, must_parameterized_config())
            .expect("Java asserts literal NOT IN list is rejected under mustParameterized")
    );
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.MustParameterizedTest4#testORACLE
///
/// Oracle 入口下的同一拒绝语义。
#[test]
fn must_parameterized_test4_test_oracle() {
    let sql = "select * from t where id not in (3, 5)";

    assert!(
        !WallUtils::is_validate_oracle_with_config(sql, must_parameterized_config())
            .expect("Java asserts literal NOT IN list is rejected under mustParameterized")
    );
}
