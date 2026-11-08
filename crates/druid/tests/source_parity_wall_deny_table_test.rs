//! Java `WallDenyTableTest`（Oracle 内置表拒绝）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/WallDenyTableTest.java
//!
//! 唯一用例全量映射：union 访问 `SYS.ABC` 内置表被默认 Oracle provider
//! 拒绝。SQL 逐字符照抄 Java 原文（`*FROM` 之间无空格）。

use druid::sql::OracleWallProvider;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.WallDenyTableTest#testORACLE
///
/// 默认 Oracle provider 拒绝触及 `SYS.ABC` 的 union 查询。
#[test]
fn wall_deny_table_test_test_oracle() {
    let sql = "SELECT *FROM T UNION SELECT F1, F2 FROM SYS.ABC";

    let provider = OracleWallProvider::new();
    assert!(!provider
        .check_valid(sql)
        .expect("Java asserts union touching SYS.ABC is rejected"));
}
