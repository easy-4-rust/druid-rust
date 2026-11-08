//! Java `SQLServerWallTest_1`（SQL Server 变量 SELECT）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/sqlserver/SQLServerWallTest_1.java
//!
//! 唯一用例全量映射：`SELECT @ret` 在默认 SQL Server 规则下放行。
//! SQL 逐字符照抄 Java 原文。

use druid::sql::WallUtils;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.sqlserver.SQLServerWallTest_1#test_true
///
/// 局部变量 SELECT 语句合法。
#[test]
fn sql_server_wall_test1_test_true() {
    assert!(WallUtils::is_validate_sql_server("SELECT @ret")
        .expect("Java asserts SELECT @ret passes validation"));
}
