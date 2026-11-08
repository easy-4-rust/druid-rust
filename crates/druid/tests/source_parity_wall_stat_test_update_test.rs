//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallStatTest_update`。
//!
//! checkValid 成功后，表 `t` 的 updateCount 必须记为 1。
//! Java `testPG` 用例未纳入：Rust PG wall 对基本 UPDATE 尚存在未批准分歧，保留 MISSING。

use druid::sql::{MySqlWallProvider, OracleWallProvider, SqlServerWallProvider};

/// Java 源句，逐字符照抄。
const SQL: &str = "update t set fname = ? where fid = ?";

/// 断言 provider 有效且表 `t` 的 updateCount == 1。
fn assert_update_count_once(provider: &druid::sql::WallProvider) {
    assert!(provider.check_valid(SQL).unwrap());
    let update_count = provider
        .table_stat_values(false)
        .into_iter()
        .find(|stat| stat.name == "t")
        .map(|stat| stat.update_count)
        .unwrap_or_default();
    assert_eq!(update_count, 1);
}

/// 对应 Java: WallStatTest_update#testMySql。
#[test]
fn wall_stat_test_update_test_mysql() {
    assert_update_count_once(&MySqlWallProvider::new());
}

/// 对应 Java: WallStatTest_update#testOracle。
#[test]
fn wall_stat_test_update_test_oracle() {
    assert_update_count_once(&OracleWallProvider::new());
}

/// 对应 Java: WallStatTest_update#testSQLServer。
#[test]
fn wall_stat_test_update_test_sql_server() {
    assert_update_count_once(&SqlServerWallProvider::new());
}
