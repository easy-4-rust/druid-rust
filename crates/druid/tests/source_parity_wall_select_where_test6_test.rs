//! Java `WallSelectWhereTest6`（Wall `selectWhereAlwayTrueCheck` 开关）的来源
//! 语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/WallSelectWhereTest6.java
//!
//! 仅映射 `test_check_false`：check 关闭时 `or 1 = 1` 永真查询（含 `--` 与
//! `#` 两种尾注释形式）放行。`test_check_true`（check 开启时拒绝）在 Rust
//! wall 引擎下仍判定为放行——Rust 把 OR 永真归入 `conditionAndAlwayTrueAllow`
//! 规则而不是 `selectWhereAlwayTrueCheck`，与 Java 的规则路由不一致，
//! manifest 保持 MISSING。

use druid::sql::{WallConfig, WallUtils};

/// 构造 Java `test_check_false` 的配置：`selectWhereAlwayTrueCheck=false`、
/// `conditionAndAlwayTrueAllow=true`、`commentAllow=true`。
fn config() -> WallConfig {
    let mut config = WallConfig::builder().build();
    config.select_where_alway_true_check = false;
    config.condition_and_alway_true_allow = true;
    config.comment_allow = true;
    config
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallSelectWhereTest6#test_check_false
///
/// check 关闭时两种尾注释形式的永真 WHERE 均放行。
#[test]
fn wall_select_where_test6_test_check_false() {
    let sql = "SELECT * FROM T WHERE id = 0 or 1 = 1 --";
    let sql1 = "SELECT * FROM T WHERE id = 0 or 1 = 1 #and c=1";

    assert!(WallUtils::is_validate_my_sql_with_config(sql, config())
        .expect("Java asserts this passes with the check off"));
    assert!(WallUtils::is_validate_my_sql_with_config(sql1, config())
        .expect("Java asserts this passes with the check off"));
}
