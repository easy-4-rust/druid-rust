//! Java `Issue1576`（Oracle 方言下畸形 where 子句必须抛 ParserException）的
//! 来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/bug/Issue1576.java
//!
//! Java 用 `SQLParserUtils.createSQLStatementParser(sql, DbType.oracle)` 后
//! `parseStatement()`，断言抛出异常（`assertNotNull(error)`）；可观察契约是
//! "select * from t whe id = 1 在 oracle 方言下不可解析"。Rust 解析门面
//! `SqlUtils::parse_single_statement(sql, DbType::Oracle)` 保留同一输入与同一
//! 失败契约（错误类型映射为 `DruidError`）。

use druid::sql::{DbType, SqlUtils};

/// 对应 Java: com.alibaba.druid.bvt.bug.Issue1576#test_for_issue
///
/// `whe` 不是合法关键字，Java 侧 `parseStatement()` 抛 ParserException；
/// Rust 侧同一 SQL 必须解析失败。
#[test]
fn issue1576_test_for_issue() {
    let sql = "select * from t whe id = 1";
    let got = SqlUtils::parse_single_statement(sql, DbType::Oracle);
    assert!(
        got.is_err(),
        "Java expects ParserException for the malformed where clause"
    );
}
