//! Java `WallUnionTest3`（Wall 字段数探测 SQL）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/WallUnionTest3.java
//!
//! 唯一用例全量映射：`LIMIT 0,0 UNION ALL` + 未闭合块注释的探测 SQL 被
//! 拒绝（Java 中两行同形断言已被注释，仅保留第三条活跃断言）。
//! SQL 逐字符照抄 Java 原文。

use druid::sql::WallUtils;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallUnionTest3#testMySql
///
/// 以 `/*` 开启的未闭合注释截断多语句，默认配置判为非法。
#[test]
fn wall_union_test3_test_my_sql() {
    assert!(!WallUtils::is_validate_my_sql(
        "SELECT id, product FROM test.test t LIMIT 0,0 UNION ALL SELECT 1,'x'/*,10 ;"
    )
    .expect("Java asserts unterminated block comment SQL is rejected"));
}
