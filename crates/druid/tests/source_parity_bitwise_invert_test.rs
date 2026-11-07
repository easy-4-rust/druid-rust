//! Java `BitwiseInvertTest`（Wall 位取反操作符允许开关）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/BitwiseInvertTest.java
//!
//! 仅映射 `test_false`：`conditionOpBitwiseAllow=false` 时 `~2` 被拒绝。
//! `test_true`（默认配置放行 `~2`）在 Rust wall 引擎下当前判定为拒绝，
//! 与 Java 不一致，manifest 保持 MISSING，不凑 MATCH。

use druid::sql::{WallConfig, WallUtils};

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.BitwiseInvertTest#test_false
///
/// `conditionOpBitwiseAllow=false` 时 `~` 位取反条件必须被拒绝。
#[test]
fn bitwise_invert_test_false() {
    let sql = "SELECT * from t where ~2";
    let mut config = WallConfig::builder().build();
    config.condition_op_bitwise_allow = false;
    let valid = WallUtils::is_validate_my_sql_with_config(sql, config)
        .expect("Java asserts the flag merely flips the verdict");
    assert!(!valid);
}
