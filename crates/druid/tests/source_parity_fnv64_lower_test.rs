//! Java `Fnv64_lower_test`（FNV-64 小写哈希大小写不敏感）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/utils/Fnv64_lower_test.java
//!
//! Java `Utils.fnv_64_lower(key)` 直接委托 `FnvHash.fnv1a_64_lower(key)`；
//! Rust 对应实现为 `Keywords::fnv1a_64_lower`（与
//! `com.alibaba.druid.sql.parser.FnvHash` 相同的 FNV-1a 64 位常数与
//! ASCII 大写转小写规则）。Java 末尾的 `System.out.println(hex)` 只是打印，
//! 无断言；Rust 侧不映射该打印。

use druid::sql::Keywords;

/// 对应 Java: com.alibaba.druid.bvt.utils.Fnv64_lower_test#test_fnv_lower
///
/// Java 断言 `Utils.fnv_64_lower("Id") == Utils.fnv_64_lower("ID")` 与
/// `Utils.fnv_64_lower("id") == Utils.fnv_64_lower("ID")`：FNV-64 lower 在
/// 哈希前把 ASCII 大写字母折叠为小写，因此大小写变体哈希相同。
#[test]
fn fnv64_lower_test_test_fnv_lower() {
    assert_eq!(
        Keywords::fnv1a_64_lower("Id"),
        Keywords::fnv1a_64_lower("ID"),
        "FNV-64 lower must be case-insensitive for ASCII letters"
    );
    assert_eq!(
        Keywords::fnv1a_64_lower("id"),
        Keywords::fnv1a_64_lower("ID"),
        "FNV-64 lower must be case-insensitive for ASCII letters"
    );
}
