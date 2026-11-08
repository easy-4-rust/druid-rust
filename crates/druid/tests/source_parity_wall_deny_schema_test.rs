//! Java `WallDenySchemaTest`（Oracle 内置 schema 拒绝）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/WallDenySchemaTest.java
//!
//! 唯一用例全量映射：union 访问 `ALL_ALL_TABLES`（`SYS` 内置 schema）
//! 被默认 Oracle provider 拒绝。SQL 逐字符照抄 Java 原文。

use druid::sql::OracleWallProvider;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallDenySchemaTest#testORACLE
///
/// 默认 Oracle provider 拒绝触及内置 schema 的 union 查询。
#[test]
fn wall_deny_schema_test_test_oracle() {
    let sql = "SELECT * FROM T UNION SELECT F1, F2 FROM ALL_ALL_TABLES";

    let provider = OracleWallProvider::new();
    assert!(!provider
        .check_valid(sql)
        .expect("Java asserts union touching ALL_ALL_TABLES is rejected"));
}
