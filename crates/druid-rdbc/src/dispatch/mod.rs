//! 静态驱动分发模型（migration-completion-roadmap 7.1/7.2）。
//!
//! 本模块只定义 [`DriverKind`] 枚举、分发合同与 [`dispatch!`] 宏；宏与表只分派，
//! 不复制执行逻辑。三族（sqlx / toasty / jdbc-agent）的静态路径接线位于
//! `druid-wrapper`（依赖边界：`druid-rdbc` 不依赖任何具体驱动）。
//! 所有驱动实现同一 RDBC standard；外部驱动继续走动态注册与协商路径。

mod dispatch_error;
mod dispatch_macro;
mod dispatch_operation;
mod driver_kind;
mod static_dispatch_driver;
mod static_dispatch_table;

pub use dispatch_error::DispatchError;
#[doc(hidden)]
pub use dispatch_operation::{dispatch_connect, dispatch_exec, dispatch_fetch, dispatch_metadata};
pub use driver_kind::DriverKind;
pub use static_dispatch_driver::StaticDispatchDriver;
pub use static_dispatch_table::StaticDispatchTable;
