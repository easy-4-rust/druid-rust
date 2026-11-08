//! Java `SQLServerWallTest`（SQL Server 攻击面负样本）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/sqlserver/SQLServerWallTest.java
//!
//! 唯一用例 `test_stuff` 全量映射：`@@version` 变量、`—` 伪注释、`/*...*/`
//! 块注释、`WAITFOR DELAY` 时间盲注与 `BULK INSERT` 全部被默认 SQL Server
//! 规则拒绝。SQL 逐字符照抄 Java 原文（含全角引号与 em dash）。

use druid::sql::WallUtils;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.sqlserver.SQLServerWallTest#test_stuff
///
/// 五条攻击面 SQL 在 `isValidateSqlServer` 下全部返回 false。
#[test]
fn sql_server_wall_test_test_stuff() {
    assert!(
        !WallUtils::is_validate_sql_server("SELECT * from table where version = @@version")
            .expect("Java asserts @@version probing is rejected")
    );
    assert!(!WallUtils::is_validate_sql_server("SELECT 1 — comment")
        .expect("Java asserts em-dash pseudo comment is rejected"));
    assert!(
        !WallUtils::is_validate_sql_server("SELECT * from t where a=1 /* and b=1*/")
            .expect("Java asserts block comment while comments are disallowed is rejected")
    );
    assert!(!WallUtils::is_validate_sql_server("WAITFOR DELAY ’0:0:5′ ")
        .expect("Java asserts WAITFOR DELAY time-based probing is rejected"));
    assert!(
        !WallUtils::is_validate_sql_server("BULK INSERT mydata FROM ‘c:boot.ini’;")
            .expect("Java asserts BULK INSERT file access is rejected")
    );
}
