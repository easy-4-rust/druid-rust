//! 完整对象读取参数，保留 getObject 重载的真实身份。
//!
//! ADR-CRATE-004 方案 B1：由 `druid` 侧 `core/result_set_object_read.rs`
//! 下沉为本内核值对象；`druid` 侧保留同名模块 re-export，公共路径不变。
use crate::types::{RdbcTargetType, RdbcTypeMap};

/// 保留普通、可空映射和指定目标类型的重载身份。
/// 对应 Java: java.sql.ResultSet#getObject 的普通、Map 和 Class 重载。
#[non_exhaustive]
pub enum ResultSetObjectRead<'a> {
    /// 普通对象读取，无类型映射参数。
    Ordinary,
    /// 带可空类型映射，None 与普通重载及空映射分别保留。
    TypeMap(Option<&'a RdbcTypeMap>),
    /// 带原目标类型引用，不复制或提前转化调用者对象。
    Typed(&'a RdbcTargetType),
}
