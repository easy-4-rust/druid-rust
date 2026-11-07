//! Filter 泛型上下文合同（ADR-CRATE-003 P3.3b）。
//!
//! 对应 Java：`com.alibaba.druid.filter.Filter` 及其调用链对池化连接的隐式依赖。
//! 按 `docs/migration/trait-exception-review-20261023.md` §4 的裁决，Filter/Wall
//! trait 下沉 `druid-rdbc` 时必须以泛型上下文表达运行时类型；本 trait 即该
//! 关联类型缝：产品侧（`druid`）为池化连接实现它，内核侧的过滤器上下文值
//! （见 [`super::context`]）不再反向引用产品运行时。

/// 过滤器链的运行时上下文。
///
/// 关联类型把"池化连接"与"产品错误"两个运行时类型从 Filter trait 签名中
/// 解耦出来：`druid` 侧提供 `impl FilterContext for DruidPooledConnection`
/// （关联 `Connection = Self`、`Error = DruidError`），未来 Filter trait 家族
/// 下沉本 crate 时以 `C: FilterContext` 泛型参数引用它们，保持
/// `druid → druid-rdbc` 单向依赖。
///
/// 上界只要求 `Send + 'static`：池化连接按值跨越 `.await` 传播需要 `Send`，
/// 但其内部持有非 `Sync` 的 `dyn FnOnce` 归还判定回调，故不要求 `Sync`。
pub trait FilterContext: Send + 'static {
    /// 池化连接运行时类型。
    ///
    /// druid 侧为 `DruidPooledConnection`；内核侧不依赖其任何字段。
    type Connection;

    /// 过滤器链传播的产品错误类型。
    ///
    /// druid 侧为 `DruidError`；按 `druid-rdbc` 错误合同的既有裁决，产品
    /// 错误 taxonomy 不复制进内核，只经此关联类型引用。
    ///
    /// ADR-CRATE-004 方案 B1：泛型化 Filter trait 家族的异步成员经
    /// `async_trait` 装箱为 `Send` future，`&C::Error` 随执行跨越 `.await`，
    /// 故要求 `Send + Sync`（池化连接上下文本体仍不要求 `Sync`，见 trait
    /// 级上界说明）。
    type Error: Send + Sync;
}
