//! SQLx 连接创建的驱动侧 Struct 值对象。

use druid_rdbc::error::RdbcError;
use druid_rdbc::resource::{ResourceOperations, Struct};
use druid_rdbc::types::{RdbcObject, RdbcTypeMap};

/// SQLx 驱动的 Struct 值对象。
///
/// 对应 Java: `java.sql.Struct`。`Connection#createStruct` 是值对象工厂，
/// 本对象保留调用者给出的 SQL 类型名与有序属性，不虚构服务端 UDT 元数据。
#[derive(Debug)]
pub(crate) struct SqlxStruct {
    type_name: String,
    attributes: Vec<RdbcObject>,
}

impl SqlxStruct {
    /// 创建 Struct；属性顺序与 Java `createStruct` 的 `attributes` 完全一致。
    pub(crate) fn new(type_name: String, attributes: Vec<RdbcObject>) -> Self {
        Self {
            type_name,
            attributes,
        }
    }
}

#[async_trait::async_trait]
impl Struct for SqlxStruct {
    fn capabilities(&self) -> ResourceOperations {
        // 仅声明有序属性读取；没有 Java 类注册表，不宣称支持 TYPE_MAP 转换。
        ResourceOperations::READ
    }

    /// 返回创建时的 SQL 类型名。对应 Java: `Struct#getSQLTypeName`。
    async fn sql_type_name(&mut self) -> Result<String, RdbcError> {
        Ok(self.type_name.clone())
    }

    /// 按声明顺序返回属性的独立快照。对应 Java: `Struct#getAttributes`。
    async fn attributes(&mut self) -> Result<Vec<RdbcObject>, RdbcError> {
        Ok(self.attributes.clone())
    }

    /// 空映射等价于默认映射；非空映射因无 Java 类注册表而明确拒绝。
    /// 对应 Java: `Struct#getAttributes(Map)`。
    async fn attributes_with_type_map(
        &mut self,
        type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        if !type_map.is_empty() {
            return Err(RdbcError::feature_not_supported(
                "SqlxStruct#getAttributes(Map)",
            ));
        }
        self.attributes().await
    }
}
