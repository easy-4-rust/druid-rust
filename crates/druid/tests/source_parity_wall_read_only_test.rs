//! Java `WallReadOnlyTest`（Wall 只读表检查）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/WallReadOnlyTest.java
//!
//! 两个用例全量映射：`config.addReadOnlyTable("members")` 在 Rust 对应
//! `WallConfig.read_only_tables` 注入同名表；SELECT 放行，INSERT/UPDATE/
//! DELETE 全部拒绝。SQL 逐字符照抄 Java 原文。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallReadOnlyTest#testMySql
///
/// 只读表 `members` 的 SELECT 合法，INSERT/UPDATE/DELETE 均被拒绝。
#[test]
fn wall_read_only_test_test_my_sql() {
    let sql = "SELECT F1, F2 members";
    let insert_sql = "INSERT INTO members (FID, FNAME) VALUES (?, ?)";
    let update_sql = "UPDATE members SET FNAME = ? WHERe FID = ?";
    let delete_sql = "DELETE members WHERE FID = ?";

    let mut config = WallConfig::builder().build();
    config.read_only_tables = vec!["members".to_string()];

    assert!(
        WallUtils::is_validate_my_sql_with_config(sql, config.clone())
            .expect("Java asserts SELECT against a read-only table passes")
    );
    assert!(
        !WallUtils::is_validate_my_sql_with_config(insert_sql, config.clone())
            .expect("Java asserts INSERT into a read-only table is rejected")
    );
    assert!(
        !WallUtils::is_validate_my_sql_with_config(update_sql, config.clone())
            .expect("Java asserts UPDATE on a read-only table is rejected")
    );
    assert!(
        !WallUtils::is_validate_my_sql_with_config(delete_sql, config)
            .expect("Java asserts DELETE on a read-only table is rejected")
    );
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallReadOnlyTest#testORACLE
///
/// 同一只读表契约走 Oracle 校验入口。
#[test]
fn wall_read_only_test_test_oracle() {
    let sql = "SELECT F1, F2 members";
    let insert_sql = "INSERT INTO members (FID, FNAME) VALUES (?, ?)";
    let update_sql = "UPDATE members SET FNAME = ? WHERe FID = ?";
    let delete_sql = "DELETE members WHERE FID = ?";

    let mut config = WallConfig::builder().build();
    config.read_only_tables = vec!["members".to_string()];

    assert!(
        WallUtils::is_validate_oracle_with_config(sql, config.clone())
            .expect("Java asserts SELECT against a read-only table passes")
    );
    assert!(
        !WallUtils::is_validate_oracle_with_config(insert_sql, config.clone())
            .expect("Java asserts INSERT into a read-only table is rejected")
    );
    assert!(
        !WallUtils::is_validate_oracle_with_config(update_sql, config.clone())
            .expect("Java asserts UPDATE on a read-only table is rejected")
    );
    assert!(
        !WallUtils::is_validate_oracle_with_config(delete_sql, config)
            .expect("Java asserts DELETE on a read-only table is rejected")
    );
}
