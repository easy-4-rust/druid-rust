//! Java `SHOW_STATUS_Syntax_Test`（MySQL SHOW STATUS 语法渲染）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/sql/mysql/SHOW_STATUS_Syntax_Test.java
//!
//! Java 断言 `output(stmtList)` 等于原文：`output` 委托
//! `SQLUtils.toSQLString(stmtList, "mysql")`，对单条语句渲染后追加 `;`。
//! Rust 的 `SqlUtils::to_sql_string` 不追加尾分号，故本文件在测试侧复刻
//! Java `output` 辅助方法的同一变换（渲染 + `;`）后与 Java 期望原文逐字符
//! 比较。SQL 与期望串均逐字符照抄 Java 源码。Rust 解析不支持的语法保持
//! MISSING，不迁移、不改断言。

use druid::sql::{DbType, SqlUtils};

/// 复刻 Java `output(stmtList)`：解析后渲染单条语句并追加 `;`。
fn output(sql: &str) -> String {
    let statement = SqlUtils::parse_single_statement(sql, DbType::MySql)
        .expect("Java parses this statement without throwing");
    format!("{};", SqlUtils::to_sql_string(&[statement]))
}

/// 对应 Java: com.alibaba.druid.bvt.sql.mysql.SHOW_STATUS_Syntax_Test#test_0
#[test]
fn show_status_syntax_test_test_0() {
    let sql = "SHOW STATUS LIKE 'Key%'";
    let expected = "SHOW STATUS LIKE 'Key%';";
    assert_eq!(
        expected,
        output(sql),
        "Java renders this statement verbatim"
    );
}

/// 对应 Java: com.alibaba.druid.bvt.sql.mysql.SHOW_STATUS_Syntax_Test#test_where
#[test]
fn show_status_syntax_test_test_where() {
    let sql = "SHOW STATUS WHERE X LIKE 'Key%'";
    let expected = "SHOW STATUS WHERE X LIKE 'Key%';";
    assert_eq!(
        expected,
        output(sql),
        "Java renders this statement verbatim"
    );
}

/// 对应 Java: com.alibaba.druid.bvt.sql.mysql.SHOW_STATUS_Syntax_Test#test_corba
#[test]
fn show_status_syntax_test_test_corba() {
    let sql = "SHOW COBAR_STATUS";
    let expected = "SHOW COBAR_STATUS;";
    assert_eq!(
        expected,
        output(sql),
        "Java renders this statement verbatim"
    );
}

/// 对应 Java: com.alibaba.druid.bvt.sql.mysql.SHOW_STATUS_Syntax_Test#test_1
#[test]
fn show_status_syntax_test_test_1() {
    let sql = "SHOW GLOBAL STATUS LIKE 'Key%'";
    let expected = "SHOW GLOBAL STATUS LIKE 'Key%';";
    assert_eq!(
        expected,
        output(sql),
        "Java renders this statement verbatim"
    );
}

/// 对应 Java: com.alibaba.druid.bvt.sql.mysql.SHOW_STATUS_Syntax_Test#test_2
#[test]
fn show_status_syntax_test_test_2() {
    let sql = "SHOW SESSION STATUS LIKE 'Key%'";
    let expected = "SHOW SESSION STATUS LIKE 'Key%';";
    assert_eq!(
        expected,
        output(sql),
        "Java renders this statement verbatim"
    );
}

/// 对应 Java: com.alibaba.druid.bvt.sql.mysql.SHOW_STATUS_Syntax_Test#test_3
#[test]
fn show_status_syntax_test_test_3() {
    let sql = "SHOW SESSION STATUS";
    let expected = "SHOW SESSION STATUS;";
    assert_eq!(
        expected,
        output(sql),
        "Java renders this statement verbatim"
    );
}
