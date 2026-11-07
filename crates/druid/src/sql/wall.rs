//! SQL 防火墙 `Wall`：兼容公共路径。
//!
//! 对应 Java 类：`com.alibaba.druid.wall.WallProvider` + `WallVisitor`。
//!
//! ADR-CRATE-003 P3.3b：检查引擎唯一实现下沉 `druid-rdbc::wall::check`
//! （`check_parsed` 因 `WallProvider` 跨 crate 调用放宽为 `pub`）。
//! 本模块仅保留 re-export 以维持 `druid::sql::wall::Wall` 与
//! `druid::sql::Wall` 公共路径不变；产品错误耦合的 `WallProvider` /
//! `WallFilter` / 方言 visitor 仍留在 druid 侧（依赖方向 druid → druid-rdbc）。

pub use druid_rdbc::wall::check::Wall;
