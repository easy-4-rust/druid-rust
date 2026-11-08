//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallStatTest_select_1`。
//!
//! LEFT JOIN 语句中两张表各记一次 selectCount == 1。
//! Java `testPG` 用例未纳入：Rust PG wall 对该 SELECT 尚存在未批准分歧，保留 MISSING。

use druid::sql::{MySqlWallProvider, OracleWallProvider, SqlServerWallProvider};

/// Java 源句，逐字符照抄。
const SQL: &str = "SELECT b.* FROM lhwbbs_posts_reply a LEFT JOIN lhwbbs_posts b ON a.pid=b.pid WHERE a.rpid=? AND b.disabled=? ORDER BY a.pid DESC";

/// 断言 provider 有效且两张表 selectCount 均为 1。
fn assert_join_select_counts(provider: &druid::sql::WallProvider) {
    assert!(provider.check_valid(SQL).unwrap());
    let stats = provider.table_stat_values(false);
    for table in ["lhwbbs_posts", "lhwbbs_posts_reply"] {
        let select_count = stats
            .iter()
            .find(|stat| stat.name == table)
            .map(|stat| stat.select_count)
            .unwrap_or_default();
        assert_eq!(select_count, 1, "table {table} selectCount");
    }
}

/// 对应 Java: WallStatTest_select_1#testMySql。
#[test]
fn wall_stat_test_select_1_test_mysql() {
    assert_join_select_counts(&MySqlWallProvider::new());
}

/// 对应 Java: WallStatTest_select_1#testOracle。
#[test]
fn wall_stat_test_select_1_test_oracle() {
    assert_join_select_counts(&OracleWallProvider::new());
}

/// 对应 Java: WallStatTest_select_1#testSQLServer。
#[test]
fn wall_stat_test_select_1_test_sql_server() {
    assert_join_select_counts(&SqlServerWallProvider::new());
}
