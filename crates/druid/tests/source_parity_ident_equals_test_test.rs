//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.IdentEqualsTest`。
//!
//! 默认配置下，`id = id`（标识符等于自身）恒真条件必须被拒绝。

use druid::sql::{WallConfig, WallUtils};

/// Java 源句，逐字符照抄。
const SQL: &str = "select * from t where FID = 1 OR id = id";

/// 对应 Java: IdentEqualsTest#testMySql —— isValidateMySql(sql, config) == false。
#[test]
fn ident_equals_test_test_mysql() {
    let config = WallConfig::default();
    assert!(!WallUtils::is_validate_my_sql_with_config(SQL, config).unwrap());
}

/// 对应 Java: IdentEqualsTest#testORACLE —— isValidateOracle(sql, config) == false。
#[test]
fn ident_equals_test_test_oracle() {
    let config = WallConfig::default();
    assert!(!WallUtils::is_validate_oracle_with_config(SQL, config).unwrap());
}
