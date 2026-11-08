//! 对应 Java 包：`com.mchange.v2.c3p0`（druid-wrapper 内的 c3p0 兼容面）。
//!
//! canonical crate 侧的 c3p0 类型面：`ComboPooledDataSource` 以组合方式承接
//! [`DruidDataSourceC3P0Adapter`](crate::pool::DruidDataSourceC3P0Adapter) 的
//! 完整 c3p0 方法面。`druid-wrapper` crate 中的 `c3p0::ComboPooledDataSource`
//! 别名保持不变（指向 canonical `DruidDataSource`）。

mod combo_pooled_data_source;

pub use combo_pooled_data_source::ComboPooledDataSource;
