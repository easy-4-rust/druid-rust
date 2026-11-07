//! Java `MySqlWallTest25`（Wall `updateWhereNoneCheck` 开关）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/mysql/MySqlWallTest25.java
//!
//! 映射 `test_true_1`（默认配置无 WHERE 的 UPDATE 放行）与 `test_false`
//! （`updateWhereNoneCheck=true` 时拒绝）。`test_true`/`test_true_2`
//! （UPDATE 带 LIMIT 子句）在 Rust wall 引擎下判定为拒绝，与 Java 不一致，
//! manifest 保持 MISSING。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.mysql.MySqlWallTest25#test_true_1
///
/// 默认配置下无 WHERE 的 UPDATE 合法。
#[test]
fn mysql_wall_test25_test_true_1() {
    let sql = "update test.dml_health_check set id=?";
    let valid = WallUtils::is_validate_my_sql(sql).expect("Java asserts this passes validation");
    assert!(valid);
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.mysql.MySqlWallTest25#test_false
///
/// `updateWhereNoneCheck=true` 时同一无 WHERE 的 UPDATE 必须被拒绝。
#[test]
fn mysql_wall_test25_test_false() {
    let sql = "update test.dml_health_check set id=?";
    let mut config = WallConfig::builder().build();
    config.update_must_have_where = true;
    let valid = WallUtils::is_validate_my_sql_with_config(sql, config)
        .expect("Java asserts the check flag flips the verdict");
    assert!(!valid);
}
