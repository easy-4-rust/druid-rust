//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallUpdateTest3`。
//!
//! `updateWhereAlwayTrueCheck=true` 且 `conditionAndAlwayTrueAllow=false` 时，
//! UPDATE WHERE 中的恒真条件必须拒绝；两个开关回退后必须放行。

use druid::sql::{WallConfig, WallUtils};

/// Java 源句 `sql`，逐字符照抄。
const SQL: &str = "UPDATE T_USER SET FNAME = ? WHERE 1 = 1";

/// Java 源句 `sql2`，逐字符照抄。
const SQL2: &str = "UPDATE T_USER SET FNAME = ? WHERE id = 1 or 1 = 1";

/// 对应 Java: WallUpdateTest3#testMySql —— 严格配置拒绝两条 SQL，宽松配置放行。
#[test]
fn wall_update_test3_test_mysql() {
    let mut config = WallConfig::default();
    config.update_allow = true;
    config.update_where_alway_true_check = true;
    config.condition_and_alway_true_allow = false;

    assert!(!WallUtils::is_validate_my_sql_with_config(SQL, config.clone()).unwrap());
    assert!(!WallUtils::is_validate_my_sql_with_config(SQL2, config.clone()).unwrap());

    config.update_where_alway_true_check = false;
    config.condition_and_alway_true_allow = true;
    assert!(WallUtils::is_validate_my_sql_with_config(SQL2, config.clone()).unwrap());
    assert!(WallUtils::is_validate_my_sql_with_config(SQL, config).unwrap());
}

/// 对应 Java: WallUpdateTest3#testORACLE —— 严格配置拒绝两条 SQL，宽松配置放行。
#[test]
fn wall_update_test3_test_oracle() {
    let mut config = WallConfig::default();
    config.update_allow = true;
    config.update_where_alway_true_check = true;
    config.condition_and_alway_true_allow = false;

    assert!(!WallUtils::is_validate_oracle_with_config(SQL, config.clone()).unwrap());
    assert!(!WallUtils::is_validate_oracle_with_config(SQL2, config.clone()).unwrap());

    config.update_where_alway_true_check = false;
    config.condition_and_alway_true_allow = true;
    assert!(WallUtils::is_validate_oracle_with_config(SQL2, config.clone()).unwrap());
    assert!(WallUtils::is_validate_oracle_with_config(SQL, config).unwrap());
}
