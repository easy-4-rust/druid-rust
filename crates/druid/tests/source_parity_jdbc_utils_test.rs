//! Java `JdbcUtils` 家族（URL/driver 数据库识别）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/util/JdbcUtilsTest.java
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/utils/JdbcUtils_driver.java
//!
//! 仅登记 Java 用例在 Java 侧真实可运行、且 Rust 侧行为已实现语义的用例；
//! Java 侧断言自相矛盾的用例（如 `assertEquals(DbType.mysql, <String>)`，
//! `DbType` 未重写 `Object.equals`，恒失败）与依赖 JVM 专属
//! `getDriverClassName` 的用例不在本文件内映射，manifest 中保持 MISSING。
//!
//! URL 输入遵循移植约定：Java `jdbc:` scheme 在 Rust 侧统一重命名为
//! `rdbc:`、`log4jdbc:` 重命名为 `log4rdbc:`（见
//! `crates/druid/src/sql/rdbc_utils.rs` 的 `RDBC_URL_PREFIXES` 注释）；
//! URL 其余字符（host、端口、路径、query）逐字符照抄 Java 原文。

use druid::sql::{DbType, RdbcUtils};

/// 对应 Java: com.alibaba.druid.util.JdbcUtilsTest#testGetDbTypePolarDBX
///
/// Java 断言 `JdbcUtils.getDbType("jdbc:polardbx://localhost:3306/test", null)`
/// 等于 `DbType.polardbx.name()`（即字符串 "polardbx"）；Rust
/// `get_db_type` 返回 `DbType::as_str()`，同为精确枚举名。
#[test]
fn jdbc_utils_test_get_db_type_polar_db_x() {
    let db_type = RdbcUtils::get_db_type(Some("rdbc:polardbx://localhost:3306/test"), None);
    assert_eq!(
        Some("polardbx"),
        db_type,
        "Does not support PolarDB-X, for url like jdbc:polardbx:..."
    );
}

/// 对应 Java: com.alibaba.druid.util.JdbcUtilsTest#testPolarDBXIsMySQLDBType
///
/// Java 断言 `isMysqlDbType(DbType.polardbx)` 与字符串重载
/// `isMysqlDbType("polardbx")` 均为 true：PolarDB-X 属于 MySQL 兼容协议族。
#[test]
fn jdbc_utils_test_polar_db_x_is_mysql_db_type() {
    assert!(
        RdbcUtils::is_mysql_db_type(DbType::PolarDbX),
        "PolarDB-X suppose to be a MySQL compatible DB"
    );
    assert!(
        RdbcUtils::is_mysql_db_type_name("polardbx"),
        "PolarDB-X suppose to be a MySQL compatible DB"
    );
}

/// 对应 Java: com.alibaba.druid.bvt.utils.JdbcUtils_driver#test_oceanbase
///
/// Java 断言 `DbType.of(getDbType(...))` 往返后等于
/// `JdbcConstants.OCEANBASE` / `JdbcConstants.OCEANBASE_ORACLE`（枚举引用
/// 相等）；Rust 同样断言枚举名与 `DbType::of` 往返双重一致。
#[test]
fn jdbc_utils_driver_test_oceanbase() {
    let oceanbase = DbType::of(
        RdbcUtils::get_db_type(Some("rdbc:oceanbase://127.1:3306/test?a=b"), None)
            .expect("oceanbase url must map to a db type"),
    );
    assert_eq!(Some(DbType::OceanBase), oceanbase);

    let oceanbase_oracle = DbType::of(
        RdbcUtils::get_db_type(Some("rdbc:oceanbase:oracle://127.1:3306/test?a=b"), None)
            .expect("oceanbase oracle url must map to a db type"),
    );
    assert_eq!(Some(DbType::OceanBaseOracle), oceanbase_oracle);
}

/// 对应 Java: com.alibaba.druid.bvt.utils.JdbcUtils_driver#test_log4jdbc_mysql
///
/// Java 断言 `getDbTypeRaw("jdbc:log4jdbc:mysql://localhost:8066/test", null)`
/// 等于 `DbType.mysql`（枚举相等）；Rust `get_db_type_raw` 保留精确枚举。
#[test]
fn jdbc_utils_driver_test_log4jdbc_mysql() {
    let db_type =
        RdbcUtils::get_db_type_raw(Some("rdbc:log4rdbc:mysql://localhost:8066/test"), None);
    assert_eq!(
        Some(DbType::MySql),
        db_type,
        "not support log4jdbc mysql, url like jdbc:log4jdbc:mysql:..."
    );
}

/// 对应 Java: com.alibaba.druid.bvt.utils.JdbcUtils_driver#test_log4jdbc_mysql2
///
/// Java 断言传入 driver class name `net.sf.log4jdbc.DriverSpy` 后
/// `getDbTypeRaw` 仍返回 `DbType.mysql`；Java 实现并不读取该参数，Rust
/// 保留参数并同样忽略。
#[test]
fn jdbc_utils_driver_test_log4jdbc_mysql2() {
    let db_type = RdbcUtils::get_db_type_raw(
        Some("rdbc:log4rdbc:mysql://localhost:8066/test"),
        Some("net.sf.log4jdbc.DriverSpy"),
    );
    assert_eq!(
        Some(DbType::MySql),
        db_type,
        "not support log4jdbc mysql, url like jdbc:log4jdbc:mysql:..."
    );
}

/// 对应 Java: com.alibaba.druid.bvt.utils.JdbcUtils_driver#test_log4jdbc_derby
///
/// Java 断言 log4jdbc 包装的 Derby URL 识别为 `DbType.derby`；URL host/
/// 端口/路径逐字符照抄 Java 原文。
#[test]
fn jdbc_utils_driver_test_log4jdbc_derby() {
    let db_type = RdbcUtils::get_db_type_raw(
        Some("rdbc:log4rdbc:derby://localhost:1527//db-derby-10.2.2.0-bin/databases/MyDatabase"),
        Some("net.sf.log4jdbc.sql.jdbcapi.DriverSpy"),
    );
    assert_eq!(
        Some(DbType::Derby),
        db_type,
        "not support log4jdbc mysql, url like jdbc:log4jdbc:derby:..."
    );
}

/// 对应 Java: com.alibaba.druid.bvt.utils.JdbcUtils_driver#test_log4jdbc_es
///
/// Java 断言 `getDbType("jdbc:elastic://...")` 等于
/// `JdbcConstants.ELASTIC_SEARCH`（字符串 "elastic_search"）。
#[test]
fn jdbc_utils_driver_test_log4jdbc_es() {
    let db_type = RdbcUtils::get_db_type(
        Some("rdbc:elastic://100.69.202.4:9300/tcbuyer?cluster.name=refund_cluster"),
        None,
    );
    assert_eq!(Some("elastic_search"), db_type);
}

/// 对应 Java: com.alibaba.druid.bvt.utils.JdbcUtils_driver#test_log4jdbc_es_1
///
/// Java 断言 elastic URL 带 driver class name
/// `com.alibaba.xdriver.elastic.jdbc.ElasticDriver` 时仍返回
/// `JdbcConstants.ELASTIC_SEARCH`；两侧实现都不读取 driver 参数。
#[test]
fn jdbc_utils_driver_test_log4jdbc_es_1() {
    let db_type = RdbcUtils::get_db_type(
        Some("rdbc:elastic://100.69.202.4:9300/tcbuyer?cluster.name=refund_cluster"),
        Some("com.alibaba.xdriver.elastic.jdbc.ElasticDriver"),
    );
    assert_eq!(Some("elastic_search"), db_type);
}
