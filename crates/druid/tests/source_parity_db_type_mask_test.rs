//! Java `DbTypeMaskTest`（DbType 位掩码不变量）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/DbTypeMaskTest.java
//!
//! 仅登记 Java 用例在 Java 侧真实可运行、且 Rust 侧行为已实现语义的用例；
//! `test_all_masks_are_clean_single_bits` 需要遍历 `DbType.values()`，Rust
//! `DbType` 未暴露全量枚举迭代（无 `ALL`/strum），不修改生产代码的前提下
//! 无法映射，manifest 中保持 MISSING。

use druid::sql::DbType;

/// 对应 Java: com.alibaba.druid.bvt.DbTypeMaskTest#test_oceanbase_oracle_mask_no_sign_extension
///
/// Java 断言 `DbType.oceanbase_oracle.mask == 1L << 31`：oceanbase_oracle 的
/// 掩码必须是第 31 位的单个干净位，不允许符号扩展。Rust `mask()` 返回同一位
/// 模式的 `u64`。
#[test]
fn db_type_mask_test_oceanbase_oracle_mask_no_sign_extension() {
    let expected_mask = 1_u64 << 31; // 0x0000000080000000
    assert_eq!(
        expected_mask,
        DbType::OceanBaseOracle.mask(),
        "oceanbase_oracle mask should be a single clean bit at position 31, not sign-extended"
    );
}

/// 对应 Java: com.alibaba.druid.bvt.DbTypeMaskTest#test_of_oceanbase_oracle_plus_polardb_no_corruption
///
/// Java 断言 `DbType.of(DbType.oceanbase_oracle, DbType.polardb)` 等于
/// `(1L << 31) | (1L << 32)`：合并两个类型不得因符号扩展污染高位。Java 的
/// varargs `DbType.of(DbType...)` 对应 Rust `DbType::mask_of(迭代器)`。
#[test]
fn db_type_mask_test_of_oceanbase_oracle_plus_polardb_no_corruption() {
    let combined = DbType::mask_of([DbType::OceanBaseOracle, DbType::PolarDb]);
    let expected = (1_u64 << 31) | (1_u64 << 32);
    assert_eq!(
        expected, combined,
        "Combining oceanbase_oracle + polardb should not corrupt high bits due to sign extension"
    );
}
