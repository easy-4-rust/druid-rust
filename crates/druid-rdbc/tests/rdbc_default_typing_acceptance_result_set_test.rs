//! RDBC 默认行为分型验收：ResultSet 与 metadata 家族（DatabaseMetaData /
//! ResultSetMetaData / ParameterMetaData）。
//!
//! 任务来源：migration-completion-roadmap 4.3。本文件覆盖：
//! 1. ResultSet trait 全部默认入口的精确分型：正向 `next` 是唯一数据面默认能力，
//!    可滚动导航、定位、更新与资源状态查询默认全部 `UnsupportedOperation`，
//!    close/is_closed 默认 `0A000`，`release_owned` 默认 Drop 交接。
//! 2. DatabaseMetaData typed request 默认入口按 `request.operation().as_str()`
//!    报精确 operation 名；三个 JDBC 8 规定的能力查询默认 `0A000`。
//! 3. ResultSetMetaData / ParameterMetaData 的 descriptor 默认入口分型。
//! 4. NULL 三态：`was_null` 默认不伪造读取状态；typed custom 目标在读取列之后
//!    才报告不支持（关闭/列/驱动错误优先于自定义目标不支持）。

use druid_rdbc::error::{RdbcError, RdbcErrorKind};
use druid_rdbc::metadata::{
    DatabaseMetaData, DatabaseMetaDataOperation, DatabaseMetaDataRequest, ParameterDescriptor,
    ParameterMetaData, ParameterMode, ParameterNullability, ResultSetMetaData, RowIdLifetime,
};
use druid_rdbc::result_set::{
    ColumnIndex, ResultSet, ResultSetNavigation, ResultSetRead, ResultSetStreamKind,
    ResultSetUpdate,
};
use druid_rdbc::statement::FetchDirection;
use druid_rdbc::types::{RdbcTargetType, Value};
use druid_rdbc::wrapper::Wrapper;
use std::any::TypeId;
use std::sync::Arc;

// ── 共享精确断言 ─────────────────────────────────────────────────────────────

/// 提取错误值；Ok 类型多为 owned 句柄，没有 Debug。
fn err_of<T>(result: Result<T, RdbcError>) -> RdbcError {
    match result {
        Ok(_) => panic!("expected an error, got Ok"),
        Err(error) => error,
    }
}

/// 断言精确的 `UnsupportedOperation`：变体 + operation 名 + 稳定 class/kind。
fn assert_unsupported(error: RdbcError, operation: &str) {
    let RdbcError::UnsupportedOperation { operation: actual } = &error else {
        panic!("expected UnsupportedOperation{{{operation}}}, got {error:?}");
    };
    assert_eq!(*actual, operation, "unexpected operation name");
    assert_eq!(
        error.class_name(),
        "java.lang.UnsupportedOperationException"
    );
    assert_eq!(error.kind(), RdbcErrorKind::UnsupportedOperation);
}

/// 断言精确的 `0A000` feature-not-supported。
fn assert_feature_not_supported(error: RdbcError, operation: &str) {
    let RdbcError::SqlException(ref exception) = error else {
        panic!("expected SQLFeatureNotSupportedException({operation}), got {error:?}");
    };
    assert_eq!(exception.sql_state(), Some("0A000"));
    assert_eq!(
        exception.class_name(),
        "java.sql.SQLFeatureNotSupportedException"
    );
    assert!(exception.is_instance_of("java.sql.SQLNonTransientException"));
    let expected = format!("RDBC operation is not supported: {operation}");
    assert_eq!(exception.message(), Some(expected.as_str()));
    assert_eq!(error.kind(), RdbcErrorKind::SqlFeatureNotSupported);
}

// ── 最小默认实现 ─────────────────────────────────────────────────────────────

/// 唯一覆盖 `next`（forward-only 数据面）的默认结果集；其余入口全部走 trait 默认。
struct DefaultOnlyResultSet;

druid_rdbc::impl_standard_wrapper!(DefaultOnlyResultSet => ResultSet);

#[async_trait::async_trait]
impl ResultSet for DefaultOnlyResultSet {
    async fn next(&mut self) -> Result<bool, RdbcError> {
        Ok(false)
    }
}

/// `value` 固定返回 SQL NULL 的探针结果集；用于验证 typed custom 目标的
/// 「先读取、后拒绝」顺序合同。
struct NullValueResultSet;

druid_rdbc::impl_standard_wrapper!(NullValueResultSet => ResultSet);

#[async_trait::async_trait]
impl ResultSet for NullValueResultSet {
    async fn next(&mut self) -> Result<bool, RdbcError> {
        Ok(false)
    }

    fn value(&self, _column: ColumnIndex) -> Result<Value, RdbcError> {
        Ok(Value::Null)
    }
}

// ── ResultSet：导航与定位默认分型 ───────────────────────────────────────────

#[tokio::test]
async fn result_set_scroll_navigation_defaults_report_exact_unsupported_operations() {
    let mut result_set = DefaultOnlyResultSet;
    // typed navigate 入口按导航种类保留精确操作名。
    for (navigation, operation) in [
        (ResultSetNavigation::Previous, "result_set_previous"),
        (ResultSetNavigation::First, "result_set_first"),
        (ResultSetNavigation::Last, "result_set_last"),
        (ResultSetNavigation::BeforeFirst, "result_set_before_first"),
        (ResultSetNavigation::AfterLast, "result_set_after_last"),
        (ResultSetNavigation::Absolute(1), "result_set_absolute"),
        (ResultSetNavigation::Relative(1), "result_set_relative"),
    ] {
        assert_unsupported(err_of(result_set.navigate(navigation).await), operation);
    }
    // 便捷入口委托同一 navigate 分派，operation 名不变。
    assert_unsupported(err_of(result_set.previous().await), "result_set_previous");
    assert_unsupported(err_of(result_set.first().await), "result_set_first");
    assert_unsupported(err_of(result_set.last().await), "result_set_last");
    assert_unsupported(
        err_of(result_set.before_first().await),
        "result_set_before_first",
    );
    assert_unsupported(
        err_of(result_set.after_last().await),
        "result_set_after_last",
    );
    assert_unsupported(err_of(result_set.absolute(1).await), "result_set_absolute");
    assert_unsupported(err_of(result_set.relative(1).await), "result_set_relative");
    // forward-only 唯一数据面默认：next 保持可用。
    assert!(!result_set
        .next()
        .await
        .expect("forward-only next is the data-plane default"));
    assert_unsupported(err_of(result_set.row()), "result_set_row");
}

#[test]
fn result_set_reader_defaults_report_exact_unsupported_operations() {
    let result_set = DefaultOnlyResultSet;
    let column = ColumnIndex::new(1).expect("valid column index");
    assert_unsupported(
        err_of(result_set.get_statement()),
        "result_set_get_statement",
    );
    assert_unsupported(err_of(result_set.value(column)), "result_set_value");
    assert_unsupported(
        err_of(result_set.find_column("col")),
        "result_set_find_column",
    );
    // label 便捷入口委托 find_column，保留其入口身份。
    assert_unsupported(
        err_of(result_set.value_by_label("col")),
        "result_set_find_column",
    );
    assert_unsupported(
        err_of(result_set.object_by_label("col")),
        "result_set_find_column",
    );
    assert_unsupported(
        err_of(result_set.object_with_type_map(column, None)),
        "result_set_get_object_with_type_map",
    );
    assert_unsupported(
        err_of(result_set.object_with_type_map_by_label("col", None)),
        "result_set_get_object_by_label_with_type_map",
    );
    // typed-by-label 先解析列名再分派；默认 find_column 不可用时保留其错误。
    assert_unsupported(
        err_of(result_set.object_as_by_label("col", &RdbcTargetType::String)),
        "result_set_find_column",
    );
    // was_null 默认不伪造 NULL 读取状态（三态语义必须由驱动显式提供）。
    assert_unsupported(err_of(result_set.was_null()), "result_set_was_null");
    // string_value 委托 value；默认保留 value 入口错误而非空字符串成功。
    assert_unsupported(err_of(result_set.string_value(column)), "result_set_value");
}

#[test]
fn result_set_stream_and_reader_defaults_reject_by_exact_kind() {
    let result_set = DefaultOnlyResultSet;
    let column = ColumnIndex::new(1).expect("valid column index");
    assert_unsupported(
        err_of(result_set.input_stream(column, ResultSetStreamKind::Ascii)),
        "result_set_ascii_stream",
    );
    assert_unsupported(
        err_of(result_set.input_stream(column, ResultSetStreamKind::Unicode)),
        "result_set_unicode_stream",
    );
    assert_unsupported(
        err_of(result_set.input_stream(column, ResultSetStreamKind::Binary)),
        "result_set_binary_stream",
    );
    assert_unsupported(
        err_of(result_set.reader(column, false)),
        "result_set_character_stream",
    );
    assert_unsupported(
        err_of(result_set.reader(column, true)),
        "result_set_n_character_stream",
    );
    // label 重载委托同一 typed 入口：先 find_column 定位（默认不支持）。
    assert_unsupported(
        err_of(result_set.input_stream_by_label("col", ResultSetStreamKind::Ascii)),
        "result_set_find_column",
    );
    assert_unsupported(
        err_of(result_set.reader_by_label("col", false)),
        "result_set_find_column",
    );
}

#[test]
fn result_set_update_defaults_report_exact_unsupported_operations() {
    let mut result_set = DefaultOnlyResultSet;
    let column = ColumnIndex::new(1).expect("valid column index");
    assert_unsupported(
        result_set
            .update_value(column, ResultSetUpdate::Int(1))
            .unwrap_err(),
        "result_set_update_value",
    );
    assert_unsupported(
        result_set
            .update_value_by_label("col", ResultSetUpdate::Int(1))
            .unwrap_err(),
        "result_set_update_value_by_label",
    );
    // LOB/流更新保留精确的重载身份，而不是折叠成统一 update_value。
    assert_unsupported(
        result_set
            .update_value(
                column,
                ResultSetUpdate::BlobStream {
                    stream: None,
                    length: druid_rdbc::resource::RdbcStreamLength::Unspecified,
                },
            )
            .unwrap_err(),
        "result_set_update_blob_stream",
    );
    assert_unsupported(
        result_set
            .update_value_by_label(
                "col",
                ResultSetUpdate::BlobStream {
                    stream: None,
                    length: druid_rdbc::resource::RdbcStreamLength::Unspecified,
                },
            )
            .unwrap_err(),
        "result_set_update_blob_stream_by_label",
    );
    assert_unsupported(
        result_set
            .update_value(
                column,
                ResultSetUpdate::ClobReader {
                    reader: None,
                    length: druid_rdbc::resource::RdbcCharacterLength::Unspecified,
                },
            )
            .unwrap_err(),
        "result_set_update_clob_reader",
    );
    assert_unsupported(
        result_set
            .update_value(
                column,
                ResultSetUpdate::NClobReader {
                    reader: None,
                    length: druid_rdbc::resource::RdbcCharacterLength::Unspecified,
                },
            )
            .unwrap_err(),
        "result_set_update_n_clob_reader",
    );
    // label 重载的 LOB 流名同样保留精确后缀身份。
    assert_unsupported(
        result_set
            .update_value_by_label(
                "col",
                ResultSetUpdate::ClobReader {
                    reader: None,
                    length: druid_rdbc::resource::RdbcCharacterLength::Unspecified,
                },
            )
            .unwrap_err(),
        "result_set_update_clob_reader_by_label",
    );
    assert_unsupported(
        result_set
            .update_value_by_label(
                "col",
                ResultSetUpdate::NClobReader {
                    reader: None,
                    length: druid_rdbc::resource::RdbcCharacterLength::Unspecified,
                },
            )
            .unwrap_err(),
        "result_set_update_n_clob_reader_by_label",
    );
}

#[test]
fn result_set_cursor_state_defaults_report_exact_unsupported_operations() {
    let mut result_set = DefaultOnlyResultSet;
    assert_unsupported(err_of(result_set.meta_data()), "result_set_meta_data");
    assert_unsupported(
        err_of(result_set.is_before_first()),
        "result_set_is_before_first",
    );
    assert_unsupported(
        err_of(result_set.is_after_last()),
        "result_set_is_after_last",
    );
    assert_unsupported(err_of(result_set.is_first()), "result_set_is_first");
    assert_unsupported(err_of(result_set.is_last()), "result_set_is_last");
    assert_unsupported(
        result_set
            .set_fetch_direction(FetchDirection::Forward)
            .unwrap_err(),
        "result_set_set_fetch_direction",
    );
    assert_unsupported(
        err_of(result_set.fetch_direction()),
        "result_set_fetch_direction",
    );
    assert_unsupported(
        result_set.set_fetch_size(1).unwrap_err(),
        "result_set_set_fetch_size",
    );
    assert_unsupported(err_of(result_set.fetch_size()), "result_set_fetch_size");
    assert_unsupported(err_of(result_set.result_set_type()), "result_set_type");
    assert_unsupported(err_of(result_set.concurrency()), "result_set_concurrency");
    assert_unsupported(err_of(result_set.holdability()), "result_set_holdability");
    assert_unsupported(err_of(result_set.warnings()), "result_set_warnings");
    assert_unsupported(
        result_set.clear_warnings().unwrap_err(),
        "result_set_clear_warnings",
    );
    assert_unsupported(err_of(result_set.cursor_name()), "result_set_cursor_name");
    assert_unsupported(err_of(result_set.row_updated()), "result_set_row_updated");
    assert_unsupported(err_of(result_set.row_inserted()), "result_set_row_inserted");
    assert_unsupported(err_of(result_set.row_deleted()), "result_set_row_deleted");
    assert_unsupported(
        result_set.insert_row().unwrap_err(),
        "result_set_insert_row",
    );
    assert_unsupported(
        result_set.update_row().unwrap_err(),
        "result_set_update_row",
    );
    assert_unsupported(
        result_set.delete_row().unwrap_err(),
        "result_set_delete_row",
    );
    assert_unsupported(
        result_set.refresh_row().unwrap_err(),
        "result_set_refresh_row",
    );
    assert_unsupported(
        result_set.cancel_row_updates().unwrap_err(),
        "result_set_cancel_row_updates",
    );
    assert_unsupported(
        result_set.move_to_insert_row().unwrap_err(),
        "result_set_move_to_insert_row",
    );
    assert_unsupported(
        result_set.move_to_current_row().unwrap_err(),
        "result_set_move_to_current_row",
    );
}

#[tokio::test]
async fn result_set_close_lifecycle_defaults_are_fail_closed_0a000() {
    let mut result_set = DefaultOnlyResultSet;
    // close/is_closed 默认 fail-closed：默认实现无法安全关闭驱动句柄时，
    // 必须以 0A000 拒绝而不是谎报已关闭。
    assert_feature_not_supported(err_of(result_set.close().await), "result_set_close");
    assert_feature_not_supported(err_of(result_set.is_closed()), "result_set_is_closed");
}

#[test]
fn result_set_release_owned_default_consumes_without_side_effects() {
    // release_owned 默认直接 Drop：拥有型交接是无副作用成功，不报错也不阻塞。
    let result_set: Box<dyn ResultSet> = Box::new(DefaultOnlyResultSet);
    result_set.release_owned();
}

#[test]
fn result_set_typed_custom_target_rejects_after_reading_the_column() {
    let result_set = NullValueResultSet;
    let column = ColumnIndex::new(1).expect("valid column index");
    // 自定义目标：先读取列一次（此处成功），随后明确拒绝自定义目标。
    assert_unsupported(
        err_of(result_set.object_as(column, &custom_target("com.example.Udt"))),
        "result_set_get_object_typed_custom",
    );
}

fn custom_target(class_name: &str) -> RdbcTargetType {
    RdbcTargetType::Custom(class_name.to_owned())
}

#[test]
fn result_set_scalar_read_request_delegates_to_value_default() {
    let result_set = DefaultOnlyResultSet;
    let column = ColumnIndex::new(1).expect("valid column index");
    // typed read 描述符走 value 默认：默认不支持错误保留 value 入口身份。
    assert_unsupported(
        err_of(result_set.read_object(column, &ResultSetRead::Int)),
        "result_set_value",
    );
    assert_unsupported(
        err_of(result_set.read_object_by_label("col", &ResultSetRead::Int)),
        "result_set_find_column",
    );
}

#[test]
fn prepared_object_resource_defaults_require_native_adapter() {
    use druid_rdbc::statement::{PreparedInputParameter, PreparedStatement};

    struct DefaultOnlyPreparedStatement;
    druid_rdbc::impl_standard_wrapper!(DefaultOnlyPreparedStatement => PreparedStatement);
    impl druid_rdbc::statement::Statement for DefaultOnlyPreparedStatement {}
    impl PreparedStatement for DefaultOnlyPreparedStatement {}

    let mut prepared = DefaultOnlyPreparedStatement;
    let index = druid_rdbc::statement::ParameterIndex::new(1).expect("valid 1-based index");
    // setObject 携带 RdbcObject 自定义值时，默认 scalar 投影明确拒绝，
    // 不静默降级为 NULL 或字符串。
    #[derive(Debug)]
    struct ProbeOpaqueValue;
    impl druid_rdbc::types::OpaqueObjectValue for ProbeOpaqueValue {
        fn class_name(&self) -> &str {
            "com.example.ProbeUdt"
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }
    let error = prepared
        .set_input_parameter(
            index,
            PreparedInputParameter::object(Some(druid_rdbc::types::RdbcObject::Custom(
                druid_rdbc::types::RdbcOpaqueObject::new(std::sync::Arc::new(ProbeOpaqueValue)),
            ))),
        )
        .unwrap_err();
    assert_unsupported(error, "prepared_object_requires_native_adapter");
}

// ── DatabaseMetaData：typed request 默认分型 ────────────────────────────────

struct DefaultOnlyDatabaseMetaData;

druid_rdbc::impl_standard_wrapper!(DefaultOnlyDatabaseMetaData => DatabaseMetaData);

#[async_trait::async_trait]
impl DatabaseMetaData for DefaultOnlyDatabaseMetaData {}

#[tokio::test]
async fn database_meta_data_typed_request_defaults_keep_the_operation_name() {
    let mut metadata = DefaultOnlyDatabaseMetaData;
    let boolean_request = DatabaseMetaDataRequest::new(
        DatabaseMetaDataOperation::AllProceduresAreCallable,
        Vec::new(),
    );
    assert_unsupported(
        err_of(metadata.metadata_boolean(boolean_request).await),
        "all_procedures_are_callable",
    );
    let string_request =
        DatabaseMetaDataRequest::new(DatabaseMetaDataOperation::GetUrl, Vec::new());
    assert_unsupported(
        err_of(metadata.metadata_string(string_request).await),
        "get_url",
    );
    let integer_request =
        DatabaseMetaDataRequest::new(DatabaseMetaDataOperation::GetMaxConnections, Vec::new());
    assert_unsupported(
        err_of(metadata.metadata_integer(integer_request).await),
        "get_max_connections",
    );
    let row_id_request =
        DatabaseMetaDataRequest::new(DatabaseMetaDataOperation::GetRowIdLifetime, Vec::new());
    assert_unsupported(
        err_of(metadata.metadata_row_id_lifetime(row_id_request).await),
        "get_row_id_lifetime",
    );
    let result_set_request =
        DatabaseMetaDataRequest::new(DatabaseMetaDataOperation::GetTables, Vec::new());
    assert_unsupported(
        err_of(metadata.metadata_result_set(result_set_request).await),
        "get_tables",
    );
}

#[tokio::test]
async fn database_meta_data_derived_entries_propagate_the_request_operation() {
    let mut metadata = DefaultOnlyDatabaseMetaData;
    // tables() 委托 metadata_result_set(GetTables)：保留 get_tables 分型。
    assert_unsupported(
        err_of(
            metadata
                .tables(druid_rdbc::metadata::TablesQuery::default())
                .await,
        ),
        "get_tables",
    );
    // database_product_name 委托 metadata_string：保留 get_database_product_name 分型。
    assert_unsupported(
        err_of(metadata.database_product_name().await),
        "get_database_product_name",
    );
}

#[tokio::test]
async fn database_meta_data_jdbc8_capability_defaults_report_exact_0a000() {
    let mut metadata = DefaultOnlyDatabaseMetaData;
    assert_feature_not_supported(
        err_of(metadata.get_connection().await),
        "metadata_get_connection",
    );
    assert_feature_not_supported(
        err_of(metadata.get_max_logical_lob_size().await),
        "metadata_get_max_logical_lob_size",
    );
    assert_feature_not_supported(
        err_of(metadata.supports_ref_cursors().await),
        "metadata_supports_ref_cursors",
    );
}

// ── ResultSetMetaData / ParameterMetaData：descriptor 默认分型 ──────────────

#[derive(Debug)]
struct DescriptorOnlyResultSetMetaData {
    columns: usize,
}

druid_rdbc::impl_standard_wrapper!(DescriptorOnlyResultSetMetaData => ResultSetMetaData);

impl ResultSetMetaData for DescriptorOnlyResultSetMetaData {
    fn column_count(&self) -> usize {
        self.columns
    }
}

struct DescriptorOnlyParameterMetaData;

druid_rdbc::impl_standard_wrapper!(DescriptorOnlyParameterMetaData => ParameterMetaData);

impl ParameterMetaData for DescriptorOnlyParameterMetaData {
    fn parameter_count(&self) -> usize {
        1
    }

    fn parameter(
        &self,
        _parameter_index: druid_rdbc::statement::ParameterIndex,
    ) -> Result<ParameterDescriptor, RdbcError> {
        Ok(ParameterDescriptor::new(
            "INTEGER",
            ParameterMode::In,
            ParameterNullability::Unknown,
        ))
    }
}

/// 零覆盖的 ParameterMetaData：验证 trait 默认 descriptor 入口的精确分型。
struct DefaultOnlyParameterMetaData;

druid_rdbc::impl_standard_wrapper!(DefaultOnlyParameterMetaData => ParameterMetaData);

impl ParameterMetaData for DefaultOnlyParameterMetaData {
    fn parameter_count(&self) -> usize {
        1
    }
}

#[test]
fn result_set_meta_data_column_default_reports_exact_unsupported_operation() {
    let metadata = DescriptorOnlyResultSetMetaData { columns: 1 };
    let column = ColumnIndex::new(1).expect("valid column index");
    assert_unsupported(
        metadata.column(column).unwrap_err(),
        "result_set_meta_data_column",
    );
    // 派生 getter 委托同一 descriptor 入口，保留其错误身份。
    assert_unsupported(
        metadata.is_auto_increment(column).unwrap_err(),
        "result_set_meta_data_column",
    );
    assert_unsupported(
        metadata.is_case_sensitive(column).unwrap_err(),
        "result_set_meta_data_column",
    );
}

#[test]
fn parameter_meta_data_descriptor_defaults_are_explicit_not_silent() {
    let metadata = DescriptorOnlyParameterMetaData;
    let index = druid_rdbc::statement::ParameterIndex::new(1).expect("valid 1-based index");
    // 本实现显式提供了 descriptor；断言 descriptor 数据面真实可达。
    let descriptor = metadata.parameter(index).expect("explicit descriptor");
    assert_eq!(descriptor.mode(), ParameterMode::In);
    // RowIdLifetime 枚举的 UNSUPPORTED 常量与取值变体并存，验证分型枚举完整。
    assert_ne!(RowIdLifetime::Unsupported, RowIdLifetime::ValidOther);

    // 零覆盖实现走 trait 默认：descriptor 入口明确拒绝且保留入口名。
    let default_metadata = DefaultOnlyParameterMetaData;
    assert_unsupported(
        default_metadata.parameter(index).unwrap_err(),
        "parameter_meta_data_parameter",
    );
}

#[test]
fn wrapper_target_identity_default_for_result_set_objects() {
    // ResultSet 对象的 canonical Wrapper 只认 ResultSet 目标；其他目标默认 0A000。
    let result_set = DefaultOnlyResultSet;
    let statement_target = Some(TypeId::of::<dyn druid_rdbc::statement::Statement>());
    assert!(!result_set
        .is_wrapper_for(statement_target)
        .expect("is_wrapper_for default answers false"));
    let error = err_of(result_set.unwrap(statement_target));
    assert_feature_not_supported(error, "wrapper_unwrap_target");
}

#[test]
fn buffered_row_set_capability_marker_defaults_stay_explicit() {
    // BufferedRowSet 是 extensions 层的缓冲实现；此处只验证 StreamKind 枚举
    // 与 typed read 描述符的默认身份保留（不支持流读取的默认证据在
    // result_set_stream_update_contract_test / druid 负例测试中登记）。
    let _kinds = [
        ResultSetStreamKind::Ascii,
        ResultSetStreamKind::Unicode,
        ResultSetStreamKind::Binary,
    ];
    let column = ColumnIndex::new(1).expect("valid column index");
    let result_set = DefaultOnlyResultSet;
    assert_unsupported(
        err_of(result_set.input_stream(column, ResultSetStreamKind::Binary)),
        "result_set_binary_stream",
    );
    // Arc<dyn ResultSetMetaData> 快照入口默认同样精确拒绝。
    let snapshot: Result<Arc<dyn ResultSetMetaData>, RdbcError> = result_set.meta_data();
    assert_unsupported(err_of(snapshot), "result_set_meta_data");
}
