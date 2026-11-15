//! Druid 异步连接池实现。

mod active_connection_lease;
pub mod c3p0;
pub mod config;
mod connection_close_worker;
pub(crate) use connection_close_worker::PendingHolderClose;
mod connection_create_worker;
pub mod data_source_proxy;
pub mod data_source_stat_sink;
pub mod druid_data_source;
pub mod druid_data_source_c3p0_adapter;
pub mod druid_data_source_factory;
pub mod pool_close_report;
// 标准 JDBC SPI adapter（ConnectionPoolDataSource/XaDataSource）实现；
// trait impl 无需公开符号，mod 保持私有。
mod druid_data_source_spi;
pub mod druid_pool;
pub mod managed_data_source;
pub mod pool_inner;
pub mod tracing_data_source_stat_sink;

pub use crate::core::DruidPooledConnection;
pub use crate::core::DruidPooledConnectionOwner;
pub use config::{DruidPoolBuilder, PoolInnerConfig};
pub use data_source_proxy::DataSourceProxy;
pub use data_source_stat_sink::DataSourceStatSink;
pub use druid_data_source::DruidDataSource;
pub use druid_data_source_c3p0_adapter::DruidDataSourceC3P0Adapter;
pub use druid_data_source_factory::DruidDataSourceFactory;
pub use druid_pool::DruidPool;
pub use managed_data_source::ManagedDataSource;
pub use pool_close_report::PoolCloseReport;
pub use pool_inner::PoolInner;
pub use tracing_data_source_stat_sink::TracingDataSourceStatSink;
