//! Java `Issue_4190`（sqlserver 方言解析土耳其语方括号标识符）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/bug/Issue_4190.java
//!
//! Java `SQLUtils.parseSingleStatement(sql, DbType.sqlserver)` 后
//! `assertNotNull(actual)`；可观察契约是含非 ASCII（土耳其语）标识符与
//! `[...]` 方括号引用的 SELECT 在 sqlserver 方言下可解析。SQL 逐字符照抄
//! Java 原文。

use druid::sql::{DbType, SqlUtils};

/// 对应 Java: com.alibaba.druid.bvt.bug.Issue_4190#test_1
///
/// `Ülke` / `İsim` / `[Örnek VeriTabanı]` / `[MÜŞteri Bilgisi]` 均为非 ASCII
/// 标识符；Java 断言解析结果非空，Rust 断言同一 SQL 解析成功。
#[test]
fn issue_4190_test_1() {
    let sql = "select Ülke, İsim\n from [Örnek VeriTabanı].dbo.[MÜŞteri Bilgisi]";
    let got = SqlUtils::parse_single_statement(sql, DbType::SqlServer);
    assert!(
        got.is_ok(),
        "Java parses sqlserver bracket identifiers with Turkish characters"
    );
}
