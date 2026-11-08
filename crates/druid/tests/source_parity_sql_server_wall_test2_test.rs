//! Java `SQLServerWallTest_2`（SQL Server 事务语句）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/sqlserver/SQLServerWallTest_2.java
//!
//! 唯一用例全量映射：`rollback` 在默认 SQL Server 规则下放行。
//! SQL 逐字符照抄 Java 原文。

use druid::sql::WallUtils;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.sqlserver.SQLServerWallTest_2#test_true
///
/// `rollback` 语句合法。
#[test]
fn sql_server_wall_test2_test_true() {
    assert!(WallUtils::is_validate_sql_server("rollback")
        .expect("Java asserts rollback passes validation"));
}
