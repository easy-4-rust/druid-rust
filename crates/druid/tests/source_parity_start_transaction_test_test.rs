//! Java `START_TRANSACTION_Test`（MySQL 事务启动/提交/回滚渲染归一化）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/sql/mysql/START_TRANSACTION_Test.java
//!
//! Java 断言 `output(stmtList)` 等于原文：`output` 委托
//! `SQLUtils.toSQLString(stmtList, "mysql")`，对单条语句渲染后追加 `;`。
//! Rust 的 `SqlUtils::to_sql_string` 不追加尾分号，故本文件在测试侧复刻
//! Java `output` 辅助方法的同一变换（渲染 + `;`）后与 Java 期望原文逐字符
//! 比较。SQL 与期望串均逐字符照抄 Java 源码。Rust 解析不支持的语法保持
//! MISSING，不迁移、不改断言。
//!
//! Java 的 test_1（WITH CONSISTENT SNAPSHOT）、test_2（BEGIN）、test_3（BEGIN WORK）在 Rust sqlparser 方言下不可解析，test_5（COMMIT WORK）被归一化为 COMMIT，均为 Rust 能力缺口，保持 MISSING 不迁移。

use druid::sql::{DbType, SqlUtils};

/// 复刻 Java `output(stmtList)`：解析后渲染单条语句并追加 `;`。
fn output(sql: &str) -> String {
    let statement = SqlUtils::parse_single_statement(sql, DbType::MySql)
        .expect("Java parses this statement without throwing");
    format!("{};", SqlUtils::to_sql_string(&[statement]))
}

/// 对应 Java: com.alibaba.druid.bvt.sql.mysql.START_TRANSACTION_Test#test_0
#[test]
fn start_transaction_test_test_0() {
    let sql = "START TRANSACTION;";
    let expected = "START TRANSACTION;";
    assert_eq!(
        expected,
        output(sql),
        "Java renders this statement verbatim"
    );
}

/// 对应 Java: com.alibaba.druid.bvt.sql.mysql.START_TRANSACTION_Test#test_4
#[test]
fn start_transaction_test_test_4() {
    let sql = "COMMIT;";
    let expected = "COMMIT;";
    assert_eq!(
        expected,
        output(sql),
        "Java renders this statement verbatim"
    );
}

/// 对应 Java: com.alibaba.druid.bvt.sql.mysql.START_TRANSACTION_Test#test_6
#[test]
fn start_transaction_test_test_6() {
    let sql = "ROLLBACK;";
    let expected = "ROLLBACK;";
    assert_eq!(
        expected,
        output(sql),
        "Java renders this statement verbatim"
    );
}

/// 对应 Java: com.alibaba.druid.bvt.sql.mysql.START_TRANSACTION_Test#test_7
#[test]
fn start_transaction_test_test_7() {
    let sql = "SET autocommit=0;";
    let expected = "SET autocommit = 0;";
    assert_eq!(
        expected,
        output(sql),
        "Java renders this statement verbatim"
    );
}
