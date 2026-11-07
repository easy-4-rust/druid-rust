//! Java `TAEWallTest`（Wall 永真条件基础语义）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/TAEWallTest.java
//!
//! 仅映射 `test_true`：默认配置下 `1=1 AND status = 1`（AND 永真放行）合法。
//! `test_false`（`status = 1 OR 1=1` 默认拒绝）在 Rust 默认配置下判定为
//! 放行，与 Java 不一致，manifest 保持 MISSING。

use druid::sql::WallUtils;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.TAEWallTest#test_true
///
/// 默认配置下 `where 1=1 AND status = 1` 合法；SQL 逐字符照抄 Java 原文。
#[test]
fn tae_wall_test_true() {
    let sql = "select * from t where 1=1 AND status = 1";
    let valid = WallUtils::is_validate_my_sql(sql).expect("Java asserts this passes validation");
    assert!(valid);
}
