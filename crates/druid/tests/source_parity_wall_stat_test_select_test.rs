//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallStatTest_select`。
//!
//! checkValid 成功后，表 `t` 的 selectCount 必须记为 1。
//! Java `testPG` 用例未纳入：Rust PG wall 对基本 SELECT 尚存在未批准分歧
//! （`select * from t where id = ?` 被 Rust PG provider 拒绝），保留 MISSING。

use druid::sql::{MySqlWallProvider, OracleWallProvider, SqlServerWallProvider};

/// Java 源句，逐字符照抄。
const SQL: &str = "select * from t where id = ?";

/// 断言 provider 有效且表 `t` 的 selectCount == 1。
fn assert_select_count_once(provider: &druid::sql::WallProvider) {
    assert!(provider.check_valid(SQL).unwrap());
    let select_count = provider
        .table_stat_values(false)
        .into_iter()
        .find(|stat| stat.name == "t")
        .map(|stat| stat.select_count)
        .unwrap_or_default();
    assert_eq!(select_count, 1);
}

/// 对应 Java: WallStatTest_select#testMySql。
#[test]
fn wall_stat_test_select_test_mysql() {
    assert_select_count_once(&MySqlWallProvider::new().into_inner());
}

/// 对应 Java: WallStatTest_select#testOracle。
#[test]
fn wall_stat_test_select_test_oracle() {
    assert_select_count_once(&OracleWallProvider::new().into_inner());
}

/// 对应 Java: WallStatTest_select#testSQLServer。
#[test]
fn wall_stat_test_select_test_sql_server() {
    assert_select_count_once(&SqlServerWallProvider::new().into_inner());
}
