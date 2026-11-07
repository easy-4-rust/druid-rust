//! Java `PGDenyFunctionTest`（Wall PostgreSQL 内置拒绝函数）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/PGDenyFunctionTest.java
//!
//! 仅映射 `test_false`：默认配置下 UNION 子查询中的 `current_catalog()`
//! 被拒绝。`test_true`（`functionCheck=false` 放行）在 Rust wall 引擎下
//! 仍判定为拒绝，与 Java 不一致，manifest 保持 MISSING。

use druid::sql::WallUtils;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.PGDenyFunctionTest#test_false
///
/// 默认配置下 UNION 进 `current_catalog()` 的查询必须被拒绝。
#[test]
fn pg_deny_function_test_false() {
    let sql = "select * from t where fid = 1 union SELECT current_catalog() from t where id = ?";
    let valid = WallUtils::is_validate_postgres(sql).expect("Java asserts the default verdict");
    assert!(!valid);
}
