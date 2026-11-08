//! 来源对齐测试：Java `com.alibaba.druid.bvt.filter.wall.WallDeleteWhereTest2#test_check_true`。
//!
//! 开启 `deleteWhereAlwayTrueCheck` 后，DELETE WHERE 中 `or 1 = 1` 恒真条件必须拒绝；
//! 关闭后必须放行（同一用例内的开关往返断言）。

use druid::sql::{WallConfig, WallUtils};

/// Java 源句 `sql`：行注释形式，逐字符照抄。
const SQL: &str = "DELETE FROM T WHERE id = 0 or 1 = 1 --";

/// Java 源句 `sql1`：MySQL `#` 注释形式，逐字符照抄。
const SQL1: &str = "DELETE FROM T WHERE id = 0 or 1 = 1 #and c=1";

/// 对应 Java: WallDeleteWhereTest2#test_check_true —— 严格配置下两条 SQL 均被拒绝，
/// 关闭 deleteWhereAlwayTrueCheck 后两条 SQL 均被放行。
#[test]
fn wall_delete_where_test2_test_check_true() {
    let mut config = WallConfig::default();
    config.delete_where_alway_true_check = true;
    config.comment_allow = true;

    assert!(!WallUtils::is_validate_my_sql_with_config(SQL, config.clone()).unwrap());
    assert!(!WallUtils::is_validate_my_sql_with_config(SQL1, config.clone()).unwrap());

    config.delete_where_alway_true_check = false;
    assert!(WallUtils::is_validate_my_sql_with_config(SQL, config.clone()).unwrap());
    assert!(WallUtils::is_validate_my_sql_with_config(SQL1, config).unwrap());
}
