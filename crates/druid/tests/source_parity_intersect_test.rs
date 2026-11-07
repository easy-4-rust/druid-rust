//! Java `IntersectTest`（Wall Oracle `MINUS` 集合操作允许开关；类名沿用 Java
//! 命名，实际被测操作符是 MINUS）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/IntersectTest.java
//!
//! 仅映射 `test_false`：`minusAllow=false` 时 `MINUS` 集合查询被拒绝。
//! `test_true`（默认配置放行 MINUS）在 Rust Oracle 方言下解析失败被拒，
//! 与 Java 不一致，manifest 保持 MISSING。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.IntersectTest#test_false
///
/// `minusAllow=false` 时 `SELECT * FROM A MINUS SELECT * FROM B` 必须被拒绝。
#[test]
fn intersect_test_false() {
    let sql = "SELECT * FROM A MINUS SELECT * FROM B";
    let mut config = WallConfig::builder().build();
    config.minus_allow = false;
    let valid = WallUtils::is_validate_oracle_with_config(sql, config)
        .expect("Java asserts the flag merely flips the verdict");
    assert!(!valid);
}
