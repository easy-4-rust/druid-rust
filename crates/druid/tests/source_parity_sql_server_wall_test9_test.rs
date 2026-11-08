//! Java `SQLServerWallTest_9`（NOT EXISTS 子查询 SELECT）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/sqlserver/SQLServerWallTest_9.java
//!
//! 唯一用例全量映射：多行 `+` 拼接的 `NOT EXISTS` 业务 SELECT 在默认
//! SQL Server 规则下放行。SQL 逐字符照抄 Java 原文拼接结果。

use druid::sql::SqlServerWallProvider;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.sqlserver.SQLServerWallTest_9#test_true
///
/// `NOT EXISTS` 关联子查询 SELECT 合法。
#[test]
fn sql_server_wall_test9_test_true() {
    let provider = SqlServerWallProvider::new();

    let sql = "SELECT s.id FROM snapshots s WHERE s.scope='PRJ' and s.qualifier IN ('TRK', 'BRC') AND status='P' AND islast=0 AND NOT EXISTS (select m.id from project_measures m WHERE m.snapshot_id=s.id)";

    assert!(provider
        .check_valid(sql)
        .expect("Java asserts the NOT EXISTS business SELECT passes validation"));
}
