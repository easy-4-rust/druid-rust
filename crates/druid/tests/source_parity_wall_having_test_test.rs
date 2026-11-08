//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallHavingTest`。
//!
//! Java 用例断言 HAVING 子句中 `OR 1 = 1` 恒真条件默认被 MySQL/Oracle 拒绝。

use druid::sql::WallUtils;

/// Java 源句：`WallHavingTest#sql`，逐字符照抄。
const SQL: &str = "SELECT F1, COUNT(*) FROM T GROUP BY F1 HAVING COUNT(*) OR 1 = 1";

/// 对应 Java: WallHavingTest#testMySql —— isValidateMySql(sql) == false。
#[test]
fn wall_having_test_mysql() {
    assert!(!WallUtils::is_validate_my_sql(SQL).unwrap());
}

/// 对应 Java: WallHavingTest#testORACLE —— isValidateOracle(sql) == false。
#[test]
fn wall_having_test_oracle() {
    assert!(!WallUtils::is_validate_oracle(SQL).unwrap());
}
