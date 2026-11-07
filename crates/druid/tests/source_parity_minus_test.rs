//! Java `MinusTest`（Wall Oracle `INTERSECT` 集合操作允许开关；类名沿用 Java
//! 命名，实际被测操作符是 Intersect）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/MinusTest.java
//!
//! Java 断言：默认配置放行 `Intersect` 集合查询；`intersectAllow=false`
//! 时拒绝同一 SQL。SQL 大小写按 Java 原文照抄（`Intersect` 首字母大写）。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.MinusTest#test_false
///
/// `intersectAllow=false` 时 `SELECT * FROM A Intersect SELECT * FROM B`
/// 必须被拒绝。
#[test]
fn minus_test_false() {
    let sql = "SELECT * FROM A Intersect SELECT * FROM B";
    let mut config = WallConfig::builder().build();
    config.intersect_allow = false;
    let valid = WallUtils::is_validate_oracle_with_config(sql, config)
        .expect("Java asserts the flag merely flips the verdict");
    assert!(!valid);
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.MinusTest#test_true
///
/// 默认配置下同一 SQL 合法。
#[test]
fn minus_test_true() {
    let sql = "SELECT * FROM A Intersect SELECT * FROM B";
    let valid = WallUtils::is_validate_oracle(sql).expect("Java asserts this passes validation");
    assert!(valid);
}
