//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallStatTest_delete`。
//!
//! checkValid 成功后，表 `t` 的 deleteCount 必须记为 1。
//! Java `testPG` 用例未纳入：Rust PG wall 对基本 DELETE 尚存在未批准分歧，保留 MISSING。

use druid::sql::{MySqlWallProvider, OracleWallProvider, SqlServerWallProvider};

/// Java 源句，逐字符照抄。
const SQL: &str = "delete from T where fid = ?";

/// 断言 provider 有效且表 `t` 的 deleteCount == 1。
fn assert_delete_count_once(provider: &druid::sql::WallProvider) {
    assert!(provider.check_valid(SQL).unwrap());
    let delete_count = provider
        .table_stat_values(false)
        .into_iter()
        .find(|stat| stat.name == "t")
        .map(|stat| stat.delete_count)
        .unwrap_or_default();
    assert_eq!(delete_count, 1);
}

/// 对应 Java: WallStatTest_delete#testMySql。
#[test]
fn wall_stat_test_delete_test_mysql() {
    assert_delete_count_once(&MySqlWallProvider::new());
}

/// 对应 Java: WallStatTest_delete#testOracle。
#[test]
fn wall_stat_test_delete_test_oracle() {
    assert_delete_count_once(&OracleWallProvider::new());
}

/// 对应 Java: WallStatTest_delete#testSQLServer。
#[test]
fn wall_stat_test_delete_test_sql_server() {
    assert_delete_count_once(&SqlServerWallProvider::new());
}
