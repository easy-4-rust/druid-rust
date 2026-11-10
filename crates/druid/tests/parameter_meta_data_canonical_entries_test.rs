//! `java.sql.ParameterMetaData#getParameterClassName` / `#getParameterType` 的
//! canonical 入口验收。
//!
//! 对应 openspec change `static-facade-logical-proxy-disposition` 任务 1-2：
//! `druid_rdbc::metadata::ParameterMetaData` 新增两个带默认实现的入口，
//! `ParameterDescriptor` 以 additive 方式携带可选 `class_name` / `type_code`；
//! druid 侧生产实现在 `parameter()` 中填充它们，使 canonical 路径给出真实值
//! 而非派生猜测。描述符缺数据时两个入口返回精确 `UnsupportedOperation`。

use druid::sql::ParameterMetaData as DruidParameterMetaData;
use druid_rdbc::error::RdbcError;
use druid_rdbc::metadata::{ParameterMetaData, ParameterMode, ParameterNullability};
use druid_rdbc::statement::ParameterIndex;
use druid_rdbc::types::RdbcType;
use druid_rdbc::wrapper::Wrapper;

fn index(value: usize) -> ParameterIndex {
    ParameterIndex::new(value).expect("1-based index")
}

#[test]
fn druid_parameter_meta_data_exposes_java_class_name() {
    // 对应 Java: ParameterMetaData#getParameterClassName(int)
    let meta = DruidParameterMetaData::new(vec![
        RdbcType::Integer,
        RdbcType::VarChar,
    ]);
    assert_eq!(
        ParameterMetaData::parameter_class_name(&meta, index(1)).expect("class name at 1"),
        Some("i64".to_owned()),
        "INTEGER 参数的 Java class name 必须经 canonical 入口真实返回"
    );
    assert_eq!(
        ParameterMetaData::parameter_class_name(&meta, index(2)).expect("class name at 2"),
        Some("String".to_owned()),
        "VARCHAR 参数的 Java class name 必须经 canonical 入口真实返回"
    );
}

#[test]
fn druid_parameter_meta_data_exposes_java_types_code() {
    // 对应 Java: ParameterMetaData#getParameterType(int)
    let meta = DruidParameterMetaData::new(vec![
        RdbcType::Integer,
        RdbcType::Null,
    ]);
    assert_eq!(
        ParameterMetaData::parameter_type(&meta, index(1)).expect("type code at 1"),
        4,
        "INTEGER 的 java.sql.Types 码必须是 4"
    );
    assert_eq!(
        ParameterMetaData::parameter_type(&meta, index(2)).expect("type code at 2"),
        0,
        "NULL 的 java.sql.Types 码必须是 0"
    );
}

#[test]
fn descriptor_keeps_existing_fields_and_block_is_additive() {
    // `ParameterDescriptor::new` 签名未变，新字段默认为 None（additive）。
    let descriptor =
        druid_rdbc::metadata::ParameterDescriptor::new("INTEGER", ParameterMode::In, ParameterNullability::Unknown);
    assert_eq!(descriptor.type_name(), "INTEGER");
    assert_eq!(descriptor.mode(), ParameterMode::In);
    assert_eq!(descriptor.nullability(), ParameterNullability::Unknown);
    assert_eq!(descriptor.class_name(), None);
    assert_eq!(descriptor.type_code(), None);

    let enriched = descriptor
        .with_class_name("i64")
        .with_type_code(4);
    assert_eq!(enriched.class_name(), Some("i64"));
    assert_eq!(enriched.type_code(), Some(4));
}

/// 描述符未携带数据时，两个入口必须返回精确 `UnsupportedOperation`
/// （而不是猜测或静默 `None`）。
struct DescriptorOnly;

druid_rdbc::impl_standard_wrapper!(DescriptorOnly => ParameterMetaData);

impl ParameterMetaData for DescriptorOnly {
    fn parameter_count(&self) -> usize {
        1
    }

    fn parameter(&self, _parameter_index: ParameterIndex) -> Result<druid_rdbc::metadata::ParameterDescriptor, RdbcError> {
        Ok(druid_rdbc::metadata::ParameterDescriptor::new(
            "INTEGER",
            ParameterMode::In,
            ParameterNullability::Unknown,
        ))
    }
}

#[test]
fn missing_descriptor_data_yields_precise_unsupported_operation() {
    let meta = DescriptorOnly;
    let class_error = ParameterMetaData::parameter_class_name(&meta, index(1))
        .expect_err("descriptor without class name must not fabricate one");
    match class_error {
        RdbcError::UnsupportedOperation { operation } => {
            assert_eq!(operation, "parameter_meta_data_class_name");
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let type_error = ParameterMetaData::parameter_type(&meta, index(1))
        .expect_err("descriptor without type code must not re-derive from type name");
    match type_error {
        RdbcError::UnsupportedOperation { operation } => {
            assert_eq!(operation, "parameter_meta_data_type");
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn out_of_range_index_surfaces_invalid_argument() {
    let meta = DruidParameterMetaData::new(vec![RdbcType::Integer]);
    let error = ParameterMetaData::parameter_class_name(&meta, index(2))
        .expect_err("out-of-range parameter must fail");
    assert!(
        matches!(error, RdbcError::InvalidArgument(_)),
        "unexpected error: {error:?}"
    );
}

#[test]
fn wrapper_identity_is_preserved_through_canonical_view() {
    let meta = DruidParameterMetaData::new(vec![RdbcType::Integer]);
    let canonical: &dyn ParameterMetaData = &meta;
    assert!(
        Wrapper::is_wrapper_for(canonical, Some(std::any::TypeId::of::<dyn ParameterMetaData>()))
            .expect("wrapper check"),
        "canonical 视图必须保留 wrapper 身份"
    );
}
