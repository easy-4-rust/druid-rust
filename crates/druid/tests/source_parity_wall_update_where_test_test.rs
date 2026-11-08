//! Java `WallUpdateWhereTest`（Wall `updateWhereAlwayTrueCheck` 开关）的来源
//! 语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/WallUpdateWhereTest.java
//!
//! 两个用例全量映射：默认配置下 `WHERE 1 = 1` 拒绝、`id=0 and 1 = 1` 放行；
//! 开启 `updateWhereAlwayTrueCheck` 并放行 AND 永真后同样放行 `1 = 1` 的
//! 反向组合；两类开关关闭后语义反转。SQL 逐字符照抄 Java 原文。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallUpdateWhereTest#testMySql
///
/// MySQL 入口下的三段开关序列断言（共 6 条，与 Java 一一对应）。
#[test]
fn wall_update_where_test_test_my_sql() {
    let sql = "UPDATE T SET F1 = 0 WHERE 1 = 1";
    let sql2 = "UPDATE T SET F1 = 0 WHERE id=0 and 1 = 1";

    assert!(!WallUtils::is_validate_my_sql(sql)
        .expect("Java asserts plain always-true UPDATE WHERE is rejected"));
    assert!(WallUtils::is_validate_my_sql(sql2)
        .expect("Java asserts id=0 and 1=1 passes with AND always-true allowed by default"));

    let mut config = WallConfig::builder().build();
    config.condition_and_alway_true_allow = true;
    config.update_where_alway_true_check = true;
    assert!(
        !WallUtils::is_validate_my_sql_with_config(sql, config.clone())
            .expect("Java asserts always-true UPDATE WHERE is rejected while check is on")
    );
    assert!(
        WallUtils::is_validate_my_sql_with_config(sql2, config.clone())
            .expect("Java asserts id=0 and 1=1 passes while AND always-true is allowed")
    );

    config.condition_and_alway_true_allow = false;
    config.update_where_alway_true_check = false;
    assert!(
        WallUtils::is_validate_my_sql_with_config(sql, config.clone())
            .expect("Java asserts always-true UPDATE WHERE passes while check is off")
    );
    assert!(!WallUtils::is_validate_my_sql_with_config(sql2, config)
        .expect("Java asserts AND always-true is rejected while not allowed"));
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallUpdateWhereTest#testORACLE
///
/// Oracle 入口下的同一三段开关序列断言。
#[test]
fn wall_update_where_test_test_oracle() {
    let sql = "UPDATE T SET F1 = 0 WHERE 1 = 1";
    let sql2 = "UPDATE T SET F1 = 0 WHERE id=0 and 1 = 1";

    assert!(!WallUtils::is_validate_oracle(sql)
        .expect("Java asserts plain always-true UPDATE WHERE is rejected"));
    assert!(WallUtils::is_validate_oracle(sql2)
        .expect("Java asserts id=0 and 1=1 passes with AND always-true allowed by default"));

    let mut config = WallConfig::builder().build();
    config.condition_and_alway_true_allow = true;
    config.update_where_alway_true_check = true;
    assert!(
        !WallUtils::is_validate_oracle_with_config(sql, config.clone())
            .expect("Java asserts always-true UPDATE WHERE is rejected while check is on")
    );
    assert!(
        WallUtils::is_validate_oracle_with_config(sql2, config.clone())
            .expect("Java asserts id=0 and 1=1 passes while AND always-true is allowed")
    );

    config.condition_and_alway_true_allow = false;
    config.update_where_alway_true_check = false;
    assert!(
        WallUtils::is_validate_oracle_with_config(sql, config.clone())
            .expect("Java asserts always-true UPDATE WHERE passes while check is off")
    );
    assert!(!WallUtils::is_validate_oracle_with_config(sql2, config)
        .expect("Java asserts AND always-true is rejected while not allowed"));
}
