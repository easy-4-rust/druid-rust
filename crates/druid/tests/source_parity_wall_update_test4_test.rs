//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallUpdateTest4`。
//!
//! 默认配置（updateWhereAlwayTrueCheck 默认开启）下，UPDATE WHERE 的
//! `OR 1 = 1` 恒真分支必须被拒绝。

use druid::sql::{WallConfig, WallUtils};

/// Java 源句，逐字符照抄。
const SQL: &str = "UPDATE T_USER SET FNAME = ? WHERE FID = ? OR 1 = 1";

/// 对应 Java: WallUpdateTest4#testMySql —— isValidateMySql(sql, config) == false。
#[test]
fn wall_update_test4_test_mysql() {
    let config = WallConfig::default();
    assert!(!WallUtils::is_validate_my_sql_with_config(SQL, config).unwrap());
}

/// 对应 Java: WallUpdateTest4#testORACLE —— isValidateOracle(sql, config) == false。
#[test]
fn wall_update_test4_test_oracle() {
    let config = WallConfig::default();
    assert!(!WallUtils::is_validate_oracle_with_config(SQL, config).unwrap());
}
