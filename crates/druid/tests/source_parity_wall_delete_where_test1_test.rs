//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallDeleteWhereTest1` 的 false 用例。
//!
//! Java: `config.setDeleteWhereNoneCheck(true)`（Rust 对应字段 `delete_must_have_where`）
//! 后，无 WHERE 的 DELETE 必须被拒绝。true 用例已由 `wall_allow_flags_test.rs` 覆盖。

use druid::sql::{WallConfig, WallUtils};

/// Java 源句：`DELETE FROM T`，逐字符照抄。
const SQL: &str = "DELETE FROM T";

/// 对应 Java: WallDeleteWhereTest1#testMySql_false —— deleteWhereNoneCheck=true 时拒绝。
#[test]
fn wall_delete_where_test1_test_mysql_false() {
    let mut config = WallConfig::default();
    config.delete_must_have_where = true;
    assert!(!WallUtils::is_validate_my_sql_with_config(SQL, config).unwrap());
}

/// 对应 Java: WallDeleteWhereTest1#testORACLE_false —— deleteWhereNoneCheck=true 时拒绝。
#[test]
fn wall_delete_where_test1_test_oracle_false() {
    let mut config = WallConfig::default();
    config.delete_must_have_where = true;
    assert!(!WallUtils::is_validate_oracle_with_config(SQL, config).unwrap());
}
