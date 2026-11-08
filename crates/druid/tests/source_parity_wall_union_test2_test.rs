//! Java `WallUnionTest2`（Wall `selectUnionCheck` + `selectWhereAlwayTrueCheck`
//! 组合开关）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/WallUnionTest2.java
//!
//! 两个用例全量映射：union 检查开启时 `union select 1, 2 where 1 = 1`
//! （含 `--` 尾注释形式）被拒绝；三类检查全部关闭后无注释 SQL 放行、
//! 尾注释 SQL 仍拒绝。SQL 逐字符照抄 Java 原文。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallUnionTest2#testMySql
///
/// MySQL 入口的 union + 永真 WHERE 双检查开关序列（4 条断言）。
#[test]
fn wall_union_test2_test_my_sql() {
    let union_sql1 = "select f1, f2 from t where f1 = 1 union select 1, 2 where 1 = 1";
    let union_sql2 = "select f1, f2 from t where f1 = 1 union select 1, 2 where 1 = 1 --";

    let mut config = WallConfig::builder().build();
    config.select_union_check = true;
    config.select_where_alway_true_check = true;
    config.comment_allow = true;
    assert!(
        !WallUtils::is_validate_my_sql_with_config(union_sql1, config.clone())
            .expect("Java asserts probing UNION with always-true WHERE is rejected")
    );
    assert!(
        !WallUtils::is_validate_my_sql_with_config(union_sql2, config.clone())
            .expect("Java asserts the line-comment probing variant is rejected")
    );

    config.select_union_check = false;
    config.select_where_alway_true_check = false;
    config.comment_allow = false;
    assert!(
        WallUtils::is_validate_my_sql_with_config(union_sql1, config.clone())
            .expect("Java asserts plain UNION passes while all checks are off")
    );
    assert!(
        !WallUtils::is_validate_my_sql_with_config(union_sql2, config)
            .expect("Java asserts trailing comment is rejected while comments are disallowed")
    );
}

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallUnionTest2#testOracle
///
/// Oracle 入口的同一开关序列。
#[test]
fn wall_union_test2_test_oracle() {
    let union_sql1 = "select f1, f2 from t where f1 = 1 union select 1, 2 where 1 = 1";
    let union_sql2 = "select f1, f2 from t where f1 = 1 union select 1, 2 where 1 = 1 --";

    let mut config = WallConfig::builder().build();
    config.select_union_check = true;
    config.select_where_alway_true_check = true;
    config.comment_allow = true;
    assert!(
        !WallUtils::is_validate_oracle_with_config(union_sql1, config.clone())
            .expect("Java asserts probing UNION with always-true WHERE is rejected")
    );
    assert!(
        !WallUtils::is_validate_oracle_with_config(union_sql2, config.clone())
            .expect("Java asserts the line-comment probing variant is rejected")
    );

    config.select_union_check = false;
    config.select_where_alway_true_check = false;
    config.comment_allow = false;
    assert!(
        WallUtils::is_validate_oracle_with_config(union_sql1, config.clone())
            .expect("Java asserts plain UNION passes while all checks are off")
    );
    assert!(
        !WallUtils::is_validate_oracle_with_config(union_sql2, config)
            .expect("Java asserts trailing comment is rejected while comments are disallowed")
    );
}
