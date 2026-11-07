//! Java `WallUpdateWhereTest1`（Wall `updateWhereAlwayTrueCheck` 开关）的来源
//! 语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/WallUpdateWhereTest1.java
//!
//! 仅映射 `test_check_true`：check 开启时 `OR 69=69` 永真 UPDATE（含 `--` 与
//! `#` 两种尾注释形式）被拒绝。`test_check_false`（check 关闭后放行）在
//! Rust wall 引擎下仍判定为拒绝，与 Java 不一致，manifest 保持 MISSING。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallUpdateWhereTest1#test_check_true
///
/// check 开启时两种尾注释形式的永真 UPDATE WHERE 均被拒绝。
#[test]
fn wall_update_where_test1_test_check_true() {
    let sql = "update wx_shop set shop_view = shop_view + 1 where id = 118 OR 69=69 LIMIT 100 --";
    let sql1 =
        "update wx_shop set shop_view = shop_view + 1 where id = 118 OR 69=69 LIMIT 100 #and c=1";

    let mut config = WallConfig::builder().build();
    config.update_where_alway_true_check = true;
    config.condition_and_alway_true_allow = true;
    config.comment_allow = true;

    assert!(
        !WallUtils::is_validate_my_sql_with_config(sql, config.clone())
            .expect("Java asserts always-true UPDATE WHERE is rejected while check is on")
    );
    assert!(!WallUtils::is_validate_my_sql_with_config(sql1, config)
        .expect("Java asserts the hash-comment variant is rejected while check is on"));
}
