//! Java `JdbcUtilsTest2`（URL 数据库识别补充批次）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/utils/JdbcUtilsTest2.java
//!
//! 仅登记 `getDbTypeRaw` 纯 URL 语义用例；其余 6 例
//! （test_get_0/test_gbase/test_kingbase/test_xugu_driver/test_kdb/test_tydb）
//! 依赖 JVM 专属 `getDriverClassName`（Rust 迁移不移植 driver class 字符串
//! 解析），manifest 中保持 MISSING。
//!
//! URL 输入遵循移植约定：Java `jdbc:` scheme 在 Rust 侧统一重命名为
//! `rdbc:`（见 `crates/druid/src/sql/rdbc_utils.rs` 的 `RDBC_URL_PREFIXES`
//! 注释）；URL 其余字符与 driver class name 逐字符照抄 Java 原文。

use druid::sql::{DbType, RdbcUtils};

/// 对应 Java: com.alibaba.druid.bvt.utils.JdbcUtilsTest2#test_xugu_dbtype
///
/// Java 断言 `getDbTypeRaw("jdbc:xugu://127.0.0.1:5138/TEST",
/// "com.xugu.cloudjdbc.Driver")` 等于 `JdbcConstants.XUGU`（即
/// `DbType.xugu`，枚举相等）。
#[test]
fn jdbc_utils_test2_test_xugu_dbtype() {
    let db_type = RdbcUtils::get_db_type_raw(
        Some("rdbc:xugu://127.0.0.1:5138/TEST"),
        Some("com.xugu.cloudjdbc.Driver"),
    );
    assert_eq!(Some(DbType::Xugu), db_type);
}
