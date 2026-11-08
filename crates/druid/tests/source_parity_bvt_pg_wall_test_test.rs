//! Java `PGWallTest`（bvt/filter/wall 包，PostgreSQL 窗口函数 SELECT）的
//! 来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/PGWallTest.java
//!
//! 文件名带 `bvt_` 前缀，用于与 `com.alibaba.druid.test.wall.PGWallTest`
//! （已映射为 `source_parity_pg_wall_test_test.rs`）区分。
//!
//! 唯一用例 `test_false` 全量映射（Java 用例名与断言相反，断言实为
//! `assertTrue`，照抄断言原文）：`wm_concat(...) over()` 窗口 SELECT 在
//! 默认 PostgreSQL 规则下放行。SQL 逐字符照抄 Java 原文。

use druid::sql::WallUtils;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.PGWallTest#test_false
///
/// 窗口函数 SELECT 合法（断言原文为 assertTrue）。
#[test]
fn bvt_pg_wall_test_test_false() {
    assert!(WallUtils::is_validate_postgres(
        "select wm_concat(article_id) over() from t_nds_web_article"
    )
    .expect("Java asserts the window-function SELECT passes validation"));
}
