//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallSelectWhereTest1`。
//!
//! 本文件只覆盖 Java 中的两个 false 用例（`OR 1 = 1` 恒真分支必须被拒绝）；
//! 两个 true 用例已由 `wall_allow_flags_test.rs` 覆盖并登记为 MERGED_APPROVED。

use druid::sql::WallUtils;

/// Java 源句，逐字符照抄。
const SQL: &str = "SELECT F1, F2 from t WHERE 1 = 1 AND FID = ? OR 1 = 1";

/// 对应 Java: WallSelectWhereTest1#testMySql_false —— isValidateMySql(sql) == false。
#[test]
fn wall_select_where_test1_test_mysql_false() {
    assert!(!WallUtils::is_validate_my_sql(SQL).unwrap());
}

/// 对应 Java: WallSelectWhereTest1#testORACLE_false —— isValidateOracle(sql) == false。
#[test]
fn wall_select_where_test1_test_oracle_false() {
    assert!(!WallUtils::is_validate_oracle(SQL).unwrap());
}
