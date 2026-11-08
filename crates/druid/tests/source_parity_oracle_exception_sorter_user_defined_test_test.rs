//! Java `OracleExceptionSorter_userDefined` / `_userDefined_1`（Oracle
//! 自定义致命错误码）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/pool/exception/
//!   OracleExceptionSorter_userDefined.java、OracleExceptionSorter_userDefined_1.java
//!
//! Java 断言：属性 `druid.oracle.fatalErrorCodes="1,2,3,a,"` 解析出 3 个
//! 错误码（`a`、空项被忽略，集合去重），且 isExceptionFatal 对 1/2/3/28 为
//! true、4 为 false（28 是内置默认致命码）。userDefined 走 system property
//! 注入；Rust 无 JVM system properties，`OracleExceptionSorter::new()` 以
//! 同名环境变量承载宿主注入边界，测试改为对同一公共 API
//! `config_from_properties` 直接注入同一属性键值（即 new() 内部的同一段
//! 解析路径，userDefined_1 的 connectionProperties 注入也走该路径）。属
//! 性键、值与断言均逐字符照抄 Java 源码；两条 Java 用例共享同一断言体，
//! Rust 对应两个测试函数。

use druid::core::{
    ExceptionSorter, ExceptionSorterProperties, OracleExceptionSorter, SqlException,
};

/// 复刻 Java 两用例共享的断言体。
fn assert_user_defined_error_codes(sorter: &OracleExceptionSorter) {
    assert_eq!(3, sorter.fatal_error_codes().len());
    assert!(sorter.fatal_error_codes().contains(&1));
    assert!(sorter.fatal_error_codes().contains(&2));
    assert!(sorter.fatal_error_codes().contains(&3));

    let fatal = |code: i32| {
        sorter.is_exception_fatal(&SqlException::new(
            code,
            Some("xx".to_owned()),
            Some("xx".to_owned()),
        ))
    };
    assert!(fatal(1));
    assert!(fatal(2));
    assert!(fatal(3));
    assert!(!fatal(4));
    assert!(fatal(28));
}

/// 对应 Java: OracleExceptionSorter_userDefined#test_userDefinedErrorCodes
#[test]
fn oracle_exception_sorter_user_defined_test_test_user_defined_error_codes() {
    // Java: System.setProperty("druid.oracle.fatalErrorCodes", "1,2,3,a,")
    // 后 new OracleExceptionSorter()（构造器 configFromProperties 读入）。
    let mut sorter = OracleExceptionSorter::default();
    sorter.config_from_properties(Some(&ExceptionSorterProperties::from([(
        "druid.oracle.fatalErrorCodes".to_owned(),
        "1,2,3,a,".to_owned(),
    )])));
    assert_user_defined_error_codes(&sorter);
}

/// 对应 Java: OracleExceptionSorter_userDefined_1#test_userDefinedErrorCodes
///
/// Java 经 `dataSource.setConnectionProperties("druid.oracle.fatalErrorCodes=1,2,3,a,")`
/// 注入连接属性；连接属性到 sorter 的解析同样是 configFromProperties。
/// Rust 不经由连接池（连接池执行流不在本批范围），直接注入同一键值。
#[test]
fn oracle_exception_sorter_user_defined_test1_test_user_defined_error_codes() {
    let mut sorter = OracleExceptionSorter::default();
    sorter.config_from_properties(Some(&ExceptionSorterProperties::from([(
        "druid.oracle.fatalErrorCodes".to_owned(),
        "1,2,3,a,".to_owned(),
    )])));
    assert_user_defined_error_codes(&sorter);
}
