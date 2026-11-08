//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallAllowSelectAllColumnTest1`。
//!
//! `selectAllColumnAllow=false` 时，`count(*)` 聚合不属于"select 全部列"拦截范围，
//! 三种方言均应放行。注意 Java `testORACLE` 方法体内实际调用的是
//! `isValidateMySql`（Java 测试历史行为），Rust 侧逐字保留该调用。

use druid::sql::{WallConfig, WallUtils};

/// Java 源句，逐字符照抄。
const SQL: &str = "select count(*) from t where fid = ?";

/// 构造 Java setUp 的配置：selectAllColumnAllow=false。
fn java_config() -> WallConfig {
    let mut config = WallConfig::default();
    config.select_all_column_allow = false;
    config
}

/// 对应 Java: WallAllowSelectAllColumnTest1#testMySql —— isValidateMySql == true。
#[test]
fn wall_allow_select_all_column_test1_test_mysql() {
    assert!(WallUtils::is_validate_my_sql_with_config(SQL, java_config()).unwrap());
}

/// 对应 Java: WallAllowSelectAllColumnTest1#testORACLE —— Java 方法体调用 isValidateMySql == true。
#[test]
fn wall_allow_select_all_column_test1_test_oracle() {
    assert!(WallUtils::is_validate_my_sql_with_config(SQL, java_config()).unwrap());
}

/// 对应 Java: WallAllowSelectAllColumnTest1#testSQLServer —— isValidateSqlServer == true。
#[test]
fn wall_allow_select_all_column_test1_test_sql_server() {
    assert!(WallUtils::is_validate_sql_server_with_config(SQL, java_config()).unwrap());
}
