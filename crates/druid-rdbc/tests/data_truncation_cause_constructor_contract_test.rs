//! `java.sql.DataTruncation` 带 cause 的构造重载合同。
//!
//! 对应 Java: java.sql.DataTruncation#<init>(int, boolean, boolean, int, int, Throwable)
//!
//! Java 的 6 参数构造与 5 参数构造共享前 5 个参数，第 6 个 `Throwable` 是根因。
//! Rust 侧 [`DataTruncation`] 是无损值对象，只保存前 5 个参数；`Throwable` 由承载该
//! `DataTruncation` 的外层 [`SqlException`] 的 cause 链表达，本值对象不重复保存。
//!
//! Java 语义要点：`DataTruncation` 继承 `SQLWarning`，因此携带 `SQLState` 与 vendor code；
//! 读取截断为 `01004`，写入截断为 `22001`，vendor code 恒为 0，原因文本固定为
//! `Data truncation`。Java 的 `dataSize`/`transferSize` 是 `int`，未知长度为
//! `MEASURE_UNKNOWN`；Rust 侧用 `Option<usize>` 的 `None` 表达未知。

use druid_rdbc::error::{DataTruncation, SqlException, SqlExceptionCause};

#[test]
fn data_truncation_cause_constructor_keeps_fields_and_carries_cause() {
    // 对应 Java: DataTruncation(int index, boolean parameter, boolean read,
    // int dataSize, int transferSize, Throwable cause)
    //
    // 前 5 个参数进入值对象；第 6 个 Throwable 参数由外层 SqlException 的 cause 链承载。
    let truncation = DataTruncation::new(3, true, false, Some(64), Some(32));

    // 前 5 个字段必须逐项无损保留。
    assert_eq!(truncation.index(), 3);
    assert!(truncation.parameter());
    assert!(!truncation.read());
    assert_eq!(truncation.data_size(), Some(64));
    assert_eq!(truncation.transfer_size(), Some(32));

    // Java `DataTruncation` 继承 `SQLWarning` 的 SQLState 与 vendor code 语义。
    assert_eq!(truncation.sql_state(), Some("22001"));
    assert_eq!(truncation.error_code(), 0);
    assert_eq!(truncation.sql_warning().message(), "Data truncation");

    // 第 6 个 Throwable 参数：不写入值对象，而是由外层 SqlException 的 cause 链承载。
    let root_cause = SqlExceptionCause::ClassName("vendor.RootCause".to_owned());
    let outer = SqlException::new(
        truncation.error_code(),
        truncation.sql_state().map(str::to_owned),
        Some(truncation.sql_warning().message().to_owned()),
    )
    .with_cause(root_cause.clone());

    assert_eq!(outer.causes(), &[root_cause]);
    assert_eq!(outer.sql_state(), Some("22001"));
    assert_eq!(outer.message(), Some("Data truncation"));

    // 读取截断使用另一个 SQLState，其余字段语义不变。
    let read_truncation = DataTruncation::new(1, false, true, Some(8), Some(4));
    assert_eq!(read_truncation.sql_state(), Some("01004"));
    assert_eq!(read_truncation.index(), 1);
    assert!(!read_truncation.parameter());
    assert!(read_truncation.read());
    assert_eq!(read_truncation.data_size(), Some(8));
    assert_eq!(read_truncation.transfer_size(), Some(4));

    // 未知的字节长度用 None 表达，对应 Java 的 MEASURE_UNKNOWN。
    let unknown = DataTruncation::new(2, true, false, None, None);
    assert_eq!(unknown.data_size(), None);
    assert_eq!(unknown.transfer_size(), None);
    assert_eq!(unknown.sql_state(), Some("22001"));
}
