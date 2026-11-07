//! Java `DerbySelectTest`（Derby 方言 OFFSET..FETCH NEXT 占位符 SELECT 可解析）
//! 的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/sql/derby/DerbySelectTest.java
//!
//! Java 只调用 `SQLUtils.parseSingleStatement(sql, DbType.derby)`，无显式
//! 断言；可观察契约是"该 SELECT 在 derby 方言下解析成功不抛异常"。Rust
//! `DbType::Derby` 映射到通用方言，保留同一输入与同一成功契约。SQL 逐字符
//! 照抄 Java 原文。

use druid::sql::{DbType, SqlUtils};

/// 对应 Java: com.alibaba.druid.bvt.sql.derby.DerbySelectTest#test_for_derby
#[test]
fn derby_select_test_test_for_derby() {
    let sql = "select * from sys_user offset ? rows fetch next ? rows only";
    let got = SqlUtils::parse_single_statement(sql, DbType::Derby);
    assert!(
        got.is_ok(),
        "Java parses this derby OFFSET..FETCH NEXT SELECT without throwing"
    );
}
