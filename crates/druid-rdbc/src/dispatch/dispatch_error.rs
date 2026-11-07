//! 静态分发边界错误：保留 `DriverKind` 与原始 RDBC 错误上下文。

use crate::error::RdbcError;
use std::fmt;

/// 静态分发统一入口的错误类型。
///
/// 分发失败永不吞掉原始错误：`ConnectFailed` / `OperationFailed` 均保留原
/// `RdbcError` 作为 typed source（含 feature-not-supported 与驱动错误的完整上下文），
/// `KindNotRegistered` 表示请求族不在静态表内，调用方应回退动态协商路径。
/// 对应 Java: 无（Rust 静态分发原型新增对象）。
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DispatchError {
    /// 请求的驱动族未注册到静态分发表；外部/未来驱动族应继续走动态协商路径。
    KindNotRegistered {
        /// 未注册的驱动族标识。
        kind: crate::dispatch::DriverKind,
    },
    /// 静态分支建立连接失败；保留原始驱动错误。
    ConnectFailed {
        /// 驱动族标识。
        kind: crate::dispatch::DriverKind,
        /// 原始 RDBC 连接错误。
        source: Box<RdbcError>,
    },
    /// 分发后的操作失败；`operation` 为统一入口操作名（`exec` / `fetch` /
    /// `metadata`），`source` 保留原始 feature-not-supported 或驱动错误及上下文。
    OperationFailed {
        /// 驱动族标识。
        kind: crate::dispatch::DriverKind,
        /// 统一入口操作名。
        operation: &'static str,
        /// 原始 RDBC 操作错误。
        source: Box<RdbcError>,
    },
}

impl DispatchError {
    /// 返回涉及的驱动族标识。
    #[must_use]
    pub const fn kind(&self) -> crate::dispatch::DriverKind {
        match self {
            Self::KindNotRegistered { kind }
            | Self::ConnectFailed { kind, .. }
            | Self::OperationFailed { kind, .. } => *kind,
        }
    }

    /// 返回被保留的原始 RDBC 错误；`KindNotRegistered` 返回 `None`。
    #[must_use]
    pub const fn source_error(&self) -> Option<&RdbcError> {
        match self {
            Self::KindNotRegistered { .. } => None,
            Self::ConnectFailed { source, .. } | Self::OperationFailed { source, .. } => {
                Some(source)
            }
        }
    }
}

impl fmt::Display for DispatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KindNotRegistered { kind } => write!(
                formatter,
                "driver kind {kind} is not registered for static dispatch; \
                 use the dynamic DriverRegistry negotiation path instead"
            ),
            Self::ConnectFailed { kind, .. } => {
                write!(
                    formatter,
                    "static dispatch connect failed for driver kind {kind}"
                )
            }
            Self::OperationFailed {
                kind, operation, ..
            } => write!(
                formatter,
                "static dispatch operation {operation} failed for driver kind {kind}"
            ),
        }
    }
}

impl std::error::Error for DispatchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source_error().map(|error| error as _)
    }
}

#[cfg(test)]
mod tests {
    use super::DispatchError;
    use crate::dispatch::DriverKind;
    use crate::error::RdbcError;
    use std::error::Error;

    /// `KindNotRegistered` 不携带 source，且 kind 上下文可读回。
    #[test]
    fn kind_not_registered_has_no_source() {
        let error = DispatchError::KindNotRegistered {
            kind: DriverKind::Toasty,
        };
        assert_eq!(error.kind(), DriverKind::Toasty);
        assert!(error.source_error().is_none());
        assert!(error.source().is_none());
        assert!(error.to_string().contains("not registered"));
    }

    /// `OperationFailed` 保留原始错误与操作上下文。
    #[test]
    fn operation_failed_preserves_source_and_context() {
        let error = DispatchError::OperationFailed {
            kind: DriverKind::Sqlx,
            operation: "fetch",
            source: Box::new(RdbcError::feature_not_supported("connection_fetch")),
        };
        assert_eq!(error.kind(), DriverKind::Sqlx);
        assert_eq!(
            error.source_error(),
            Some(&RdbcError::feature_not_supported("connection_fetch"))
        );
        assert!(error.to_string().contains("fetch"));
        assert!(error.source().is_some());
    }
}
