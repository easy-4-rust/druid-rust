//! Java `JdbcUtilsTest_for_odps`（ODPS URL 数据库识别）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/utils/JdbcUtilsTest_for_odps.java
//!
//! 仅登记 `getDbTypeRaw` 纯 URL 语义用例；`test_odps` 依赖 JVM 专属
//! `getDriverClassName`（Rust 迁移不移植 driver class 字符串解析），manifest
//! 中保持 MISSING。
//!
//! URL 输入遵循移植约定：Java `jdbc:` scheme 在 Rust 侧统一重命名为
//! `rdbc:`（见 `crates/druid/src/sql/rdbc_utils.rs` 的 `RDBC_URL_PREFIXES`
//! 注释）；URL 其余字符逐字符照抄 Java 原文。

use druid::sql::{DbType, RdbcUtils};

/// 对应 Java: com.alibaba.druid.bvt.utils.JdbcUtilsTest_for_odps#test_odps_dbtype
///
/// Java 断言 `getDbTypeRaw("jdbc:odps:", null)` 等于 `JdbcConstants.ODPS`
/// （即 `DbType.odps`，枚举相等）。
#[test]
fn jdbc_utils_test_for_odps_test_odps_dbtype() {
    let db_type = RdbcUtils::get_db_type_raw(Some("rdbc:odps:"), None);
    assert_eq!(Some(DbType::Odps), db_type);
}
