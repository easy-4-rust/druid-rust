//! Java `WallReadOnlyTest2`（Wall 只读表检查，provider 直连形态）的来源
//! 语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/WallReadOnlyTest2.java
//!
//! 两个用例全量映射：Java 直接构造 `MySqlWallProvider` /
//! `OracleWallProvider` 并 `checkValid`；Rust 走同名 provider +
//! `check_valid`。SQL 逐字符照抄 Java 原文。

use druid::sql::{MySqlWallProvider, OracleWallProvider, WallConfig};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallReadOnlyTest2#testMySql
///
/// MySQL provider 下只读表 SELECT 合法，INSERT/UPDATE/DELETE 均被拒绝。
#[test]
fn wall_read_only_test2_test_my_sql() {
    let sql = "SELECT F1, F2 members";
    let insert_sql = "INSERT INTO members (FID, FNAME) VALUES (?, ?)";
    let update_sql = "UPDATE members SET FNAME = ? WHERe FID = ?";
    let delete_sql = "DELETE members WHERE FID = ?";

    let mut config = WallConfig::builder().build();
    config.read_only_tables = vec!["members".to_string()];
    let provider = MySqlWallProvider::with_config(config);

    assert!(provider
        .check_valid(sql)
        .expect("Java asserts SELECT against a read-only table passes"));
    assert!(!provider
        .check_valid(insert_sql)
        .expect("Java asserts INSERT into a read-only table is rejected"));
    assert!(!provider
        .check_valid(update_sql)
        .expect("Java asserts UPDATE on a read-only table is rejected"));
    assert!(!provider
        .check_valid(delete_sql)
        .expect("Java asserts DELETE on a read-only table is rejected"));
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallReadOnlyTest2#testORACLE
///
/// Oracle provider 下的同一只读表契约。
#[test]
fn wall_read_only_test2_test_oracle() {
    let sql = "SELECT F1, F2 members";
    let insert_sql = "INSERT INTO members (FID, FNAME) VALUES (?, ?)";
    let update_sql = "UPDATE members SET FNAME = ? WHERe FID = ?";
    let delete_sql = "DELETE members WHERE FID = ?";

    let mut config = WallConfig::builder().build();
    config.read_only_tables = vec!["members".to_string()];
    let provider = OracleWallProvider::with_config(config);

    assert!(provider
        .check_valid(sql)
        .expect("Java asserts SELECT against a read-only table passes"));
    assert!(!provider
        .check_valid(insert_sql)
        .expect("Java asserts INSERT into a read-only table is rejected"));
    assert!(!provider
        .check_valid(update_sql)
        .expect("Java asserts UPDATE on a read-only table is rejected"));
    assert!(!provider
        .check_valid(delete_sql)
        .expect("Java asserts DELETE on a read-only table is rejected"));
}
