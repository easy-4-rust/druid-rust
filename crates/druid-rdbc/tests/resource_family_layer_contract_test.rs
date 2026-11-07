//! `java.sql` 资源接口家族（Blob/Clob/NClob/Array/Ref/Struct/SQLXML/SQLData/SQLType/Wrapper）
//! 的分层证据合同测试。
//!
//! 分层语义严格按 OpenSpec `rdbc-jdbc-method-conformance` 的事实源：
//! - `logical_proxy`：Java 接口方法由 canonical trait（`druid_rdbc::resource::*`、
//!   `druid_rdbc::types::SqlType`、`druid_rdbc::wrapper::Wrapper`）代理暴露。本文件通过
//!   `&mut dyn Blob` 等 trait object 真实调用方法并断言返回值，证明 canonical trait
//!   真的暴露了该方法（NClob 为空 marker，经 supertrait 方法解析调用 Clob 方法）。
//! - `adapter`：同一方法在**具体后端实现**上真的被实现并被驱动。本文件按既有 ledger
//!   先例口径（`resource_standard_support/*_contract.rs` 的内存夹具即 adapter 证据），
//!   以文件内实现 canonical trait 的内存标准夹具作为具体后端；对 `SqlType` 与
//!   `Wrapper` 直接驱动生产具体实现（`JdbcType` 枚举、extensions `SharedRowSet`）。
//!   生产级具体实现（druid crate `DruidBlob` 等、druid-wrapper `JdbcAgent*`）位于下游
//!   依赖 crate，不在 druid-rdbc 测试可达范围。
//!
//! 每个测试函数先经 trait object 驱动（logical_proxy），再以具体类型驱动（adapter），
//! 两层执行同一场景并断言精确值/错误（长度、1-based 位置、截断、free 语义等照 Java）。
//! 因此同一条 identity 可以登记 `logical_proxy` 与 `adapter` 两行，两行指向同一个
//! 真实存在的测试函数。
//!
//! 所有断言都来自真实执行结果：没有实际调用的方法不会被登记为 PASS。

use std::any::TypeId;
use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use druid_rdbc::error::{RdbcError, SqlException};
use druid_rdbc::extensions::{
    BufferedSqlInput, BufferedSqlOutput, CharacterWriter, RowSet, SharedRowSet, XmlResult,
    XmlSource,
};
use druid_rdbc::resource::{
    Array, Blob, BlobPattern, Clob, ClobPattern, NClob, RdbcInputStream, RdbcOutputStream,
    RdbcReader, RdbcWriter, RdbcXmlRepresentationType, RdbcXmlResult, RdbcXmlSource, Ref,
    ResourceHandleFactory, ResourceOperations, SqlData, SqlInput, SqlOutput, SqlXml, Struct,
};
use druid_rdbc::result_set::{ColumnIndex, ResultSet, ResultSetRead};
use druid_rdbc::statement::Statement;
use druid_rdbc::types::{
    JdbcType, RdbcObject, RdbcString, RdbcTargetType, RdbcTypeMap, SqlType, Value,
};
use druid_rdbc::wrapper::{StandardUnwrapped, Wrapper};

// ── 内存 Blob 夹具（adapter 具体后端） ──────────────────────────────────────

/// 共享 Blob 状态：字节内容与释放标记。
#[derive(Debug)]
struct BlobState {
    bytes: Vec<u8>,
    freed: bool,
}

/// 内存 Blob 具体后端；语义照 `java.sql.Blob`（1-based 位置、负长度拒绝、free 后拒绝）。
#[derive(Debug)]
struct MemoryBlob {
    state: Arc<Mutex<BlobState>>,
}

impl MemoryBlob {
    fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            state: Arc::new(Mutex::new(BlobState {
                bytes: bytes.into(),
                freed: false,
            })),
        }
    }

    fn state(&self) -> MutexGuard<'_, BlobState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 校验 1-based 起点；`allow_end` 决定是否允许恰好在末尾写入。
    fn checked_start(
        state: &BlobState,
        position: i64,
        allow_end: bool,
    ) -> Result<usize, RdbcError> {
        if state.freed {
            return Err(RdbcError::DriverError("Blob has been freed".to_string()));
        }
        let start = position
            .checked_sub(1)
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| RdbcError::DriverError("Blob position must be one-based".to_string()))?;
        let maximum = if allow_end {
            state.bytes.len()
        } else {
            state.bytes.len().saturating_sub(1)
        };
        if (state.bytes.is_empty() && !allow_end) || start > maximum {
            return Err(RdbcError::DriverError(
                "Blob position exceeds its length".to_string(),
            ));
        }
        Ok(start)
    }

    fn checked_length(length: i64) -> Result<usize, RdbcError> {
        usize::try_from(length)
            .map_err(|_| RdbcError::DriverError("Blob length must be non-negative".to_string()))
    }
}

/// Blob 写入游标：从 1-based 起点覆盖写入并按需扩展。
struct BlobWriteCursor {
    state: Arc<Mutex<BlobState>>,
    position: usize,
}

impl Write for BlobWriteCursor {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.freed {
            return Err(std::io::Error::other("Blob has been freed"));
        }
        let end = self
            .position
            .checked_add(bytes.len())
            .ok_or_else(|| std::io::Error::other("Blob write position overflow"))?;
        if end > state.bytes.len() {
            state.bytes.resize(end, 0);
        }
        state.bytes[self.position..end].copy_from_slice(bytes);
        self.position = end;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl Blob for MemoryBlob {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::blob()
    }

    async fn length(&mut self) -> Result<i64, RdbcError> {
        let state = self.state();
        if state.freed {
            return Err(RdbcError::DriverError("Blob has been freed".to_string()));
        }
        i64::try_from(state.bytes.len())
            .map_err(|_| RdbcError::DriverError("Blob length exceeds i64".to_string()))
    }

    async fn get_bytes(&mut self, position: i64, length: i32) -> Result<Vec<u8>, RdbcError> {
        let state = self.state();
        let start = Self::checked_start(&state, position, true)?;
        let length = Self::checked_length(i64::from(length))?;
        let end = start
            .checked_add(length)
            .map(|value| value.min(state.bytes.len()))
            .ok_or_else(|| RdbcError::DriverError("Blob range overflow".to_string()))?;
        Ok(state.bytes[start..end].to_vec())
    }

    async fn get_binary_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        let state = self.state();
        if state.freed {
            return Err(RdbcError::DriverError("Blob has been freed".to_string()));
        }
        Ok(RdbcInputStream::from_bytes(state.bytes.clone()))
    }

    async fn position_bytes(
        &mut self,
        pattern: &[u8],
        start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        let state = self.state();
        let start = Self::checked_start(&state, start, true)?;
        let found = if pattern.is_empty() {
            Some(start)
        } else {
            state.bytes[start..]
                .windows(pattern.len())
                .position(|window| window == pattern)
                .map(|offset| start + offset)
        };
        found
            .map(|position| {
                i64::try_from(position + 1)
                    .map_err(|_| RdbcError::DriverError("Blob position exceeds i64".to_string()))
            })
            .transpose()
    }

    async fn position_blob(
        &mut self,
        pattern: BlobPattern<'_>,
        start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        // 驱动夹具自行读取模式内容；SameResource 保留自身别名，不构造重叠可变引用。
        let bytes = match pattern {
            BlobPattern::SameResource => {
                let length = i32::try_from(self.length().await?)
                    .map_err(|_| RdbcError::DriverError("pattern Blob is too large".to_string()))?;
                self.get_bytes(1, length).await?
            }
            BlobPattern::Other(pattern) => {
                let length = i32::try_from(pattern.length().await?)
                    .map_err(|_| RdbcError::DriverError("pattern Blob is too large".to_string()))?;
                pattern.get_bytes(1, length).await?
            }
        };
        self.position_bytes(&bytes, start).await
    }

    async fn set_bytes(&mut self, position: i64, bytes: &[u8]) -> Result<i32, RdbcError> {
        let length = i32::try_from(bytes.len())
            .map_err(|_| RdbcError::DriverError("Blob write is too large".to_string()))?;
        self.set_bytes_range(position, bytes, 0, length).await
    }

    async fn set_bytes_range(
        &mut self,
        position: i64,
        bytes: &[u8],
        offset: i32,
        length: i32,
    ) -> Result<i32, RdbcError> {
        let mut state = self.state();
        let start = Self::checked_start(&state, position, true)?;
        let offset = Self::checked_length(i64::from(offset))?;
        let length = Self::checked_length(i64::from(length))?;
        let source_end = offset
            .checked_add(length)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| RdbcError::DriverError("Blob source range is invalid".to_string()))?;
        let target_end = start
            .checked_add(length)
            .ok_or_else(|| RdbcError::DriverError("Blob target range overflow".to_string()))?;
        if target_end > state.bytes.len() {
            state.bytes.resize(target_end, 0);
        }
        state.bytes[start..target_end].copy_from_slice(&bytes[offset..source_end]);
        i32::try_from(length)
            .map_err(|_| RdbcError::DriverError("Blob write exceeds i32".to_string()))
    }

    async fn set_binary_stream(&mut self, position: i64) -> Result<RdbcOutputStream, RdbcError> {
        let state = self.state();
        let position = Self::checked_start(&state, position, true)?;
        drop(state);
        Ok(RdbcOutputStream::new(BlobWriteCursor {
            state: self.state.clone(),
            position,
        }))
    }

    async fn truncate(&mut self, length: i64) -> Result<(), RdbcError> {
        let mut state = self.state();
        if state.freed {
            return Err(RdbcError::DriverError("Blob has been freed".to_string()));
        }
        let length = Self::checked_length(length)?;
        if length > state.bytes.len() {
            return Err(RdbcError::DriverError(
                "Blob truncate length exceeds current length".to_string(),
            ));
        }
        state.bytes.truncate(length);
        Ok(())
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        let mut state = self.state();
        state.freed = true;
        state.bytes.clear();
        Ok(())
    }

    async fn get_binary_stream_range(
        &mut self,
        position: i64,
        length: i64,
    ) -> Result<RdbcInputStream, RdbcError> {
        let state = self.state();
        let start = Self::checked_start(&state, position, true)?;
        let length = Self::checked_length(length)?;
        let end = start
            .checked_add(length)
            .filter(|end| *end <= state.bytes.len())
            .ok_or_else(|| RdbcError::DriverError("Blob range is invalid".to_string()))?;
        Ok(RdbcInputStream::from_bytes(
            state.bytes[start..end].to_vec(),
        ))
    }
}

// ── 内存 Clob/NClob 夹具（adapter 具体后端） ────────────────────────────────

/// 共享 Clob 状态：UTF-16 码元与释放标记。
#[derive(Debug)]
struct ClobState {
    code_units: Vec<u16>,
    freed: bool,
}

/// 内存 Clob 具体后端；语义照 `java.sql.Clob`（1-based 位置、0-based 输入 offset、
/// UTF-16 码元长度、free 后拒绝）。同一实现通过空 marker 也充当 NClob 后端。
#[derive(Debug)]
struct MemoryClob {
    state: Arc<Mutex<ClobState>>,
}

impl MemoryClob {
    fn new(value: &str) -> Self {
        Self {
            state: Arc::new(Mutex::new(ClobState {
                code_units: RdbcString::from(value).as_utf16().to_vec(),
                freed: false,
            })),
        }
    }

    fn state(&self) -> MutexGuard<'_, ClobState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn checked_start(state: &ClobState, position: i64) -> Result<usize, RdbcError> {
        if state.freed {
            return Err(RdbcError::DriverError("Clob has been freed".to_string()));
        }
        let start = position
            .checked_sub(1)
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| RdbcError::DriverError("Clob position must be one-based".to_string()))?;
        if start > state.code_units.len() {
            return Err(RdbcError::DriverError(
                "Clob position exceeds its length".to_string(),
            ));
        }
        Ok(start)
    }

    fn checked_length(length: i64) -> Result<usize, RdbcError> {
        usize::try_from(length)
            .map_err(|_| RdbcError::DriverError("Clob length must be non-negative".to_string()))
    }

    fn write_units(
        state: &mut ClobState,
        position: usize,
        code_units: &[u16],
    ) -> Result<usize, RdbcError> {
        if state.freed {
            return Err(RdbcError::DriverError("Clob has been freed".to_string()));
        }
        let end = position
            .checked_add(code_units.len())
            .ok_or_else(|| RdbcError::DriverError("Clob write range overflow".to_string()))?;
        if end > state.code_units.len() {
            state.code_units.resize(end, 0);
        }
        state.code_units[position..end].copy_from_slice(code_units);
        Ok(code_units.len())
    }
}

/// Clob 字符写入器：直接追加 UTF-16 码元。
#[derive(Debug)]
struct ClobCharacterWriter {
    state: Arc<Mutex<ClobState>>,
    position: usize,
}

impl CharacterWriter for ClobCharacterWriter {
    fn write_utf16(&mut self, code_units: &[u16]) -> Result<usize, RdbcError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let length = MemoryClob::write_units(&mut state, self.position, code_units)?;
        self.position += length;
        Ok(length)
    }

    fn flush(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    fn close(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }
}

/// Clob ASCII 写入器：字节逐个升位为 UTF-16 码元。
struct ClobAsciiWriter {
    state: Arc<Mutex<ClobState>>,
    position: usize,
}

impl Write for ClobAsciiWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let code_units = bytes
            .iter()
            .map(|value| u16::from(*value))
            .collect::<Vec<_>>();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let length = MemoryClob::write_units(&mut state, self.position, &code_units)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        self.position += length;
        Ok(length)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl Clob for MemoryClob {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::clob()
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        let mut state = self.state();
        state.freed = true;
        state.code_units.clear();
        Ok(())
    }

    async fn length(&mut self) -> Result<i64, RdbcError> {
        let state = self.state();
        if state.freed {
            return Err(RdbcError::DriverError("Clob has been freed".to_string()));
        }
        i64::try_from(state.code_units.len())
            .map_err(|_| RdbcError::DriverError("Clob length exceeds i64".to_string()))
    }

    async fn get_sub_string(
        &mut self,
        position: i64,
        length: i32,
    ) -> Result<RdbcString, RdbcError> {
        let state = self.state();
        let start = Self::checked_start(&state, position)?;
        let length = Self::checked_length(i64::from(length))?;
        let end = start
            .checked_add(length)
            .map(|value| value.min(state.code_units.len()))
            .ok_or_else(|| RdbcError::DriverError("Clob range overflow".to_string()))?;
        Ok(RdbcString::from_utf16(
            state.code_units[start..end].to_vec(),
        ))
    }

    async fn get_character_stream(&mut self) -> Result<RdbcReader, RdbcError> {
        let state = self.state();
        if state.freed {
            return Err(RdbcError::DriverError("Clob has been freed".to_string()));
        }
        Ok(RdbcReader::from_utf16(state.code_units.clone()))
    }

    async fn get_ascii_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        let state = self.state();
        if state.freed {
            return Err(RdbcError::DriverError("Clob has been freed".to_string()));
        }
        let bytes = state
            .code_units
            .iter()
            .map(|value| {
                u8::try_from(*value)
                    .map_err(|_| RdbcError::DriverError("Clob contains non-ASCII data".to_string()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(RdbcInputStream::from_bytes(bytes))
    }

    async fn position_string(
        &mut self,
        pattern: &RdbcString,
        start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        let state = self.state();
        let start = Self::checked_start(&state, start)?;
        let pattern = pattern.as_utf16();
        let found = if pattern.is_empty() {
            Some(start)
        } else {
            state.code_units[start..]
                .windows(pattern.len())
                .position(|window| window == pattern)
                .map(|offset| start + offset)
        };
        found
            .map(|position| {
                i64::try_from(position + 1)
                    .map_err(|_| RdbcError::DriverError("Clob position exceeds i64".to_string()))
            })
            .transpose()
    }

    async fn position_clob(
        &mut self,
        pattern: ClobPattern<'_>,
        start: i64,
    ) -> Result<Option<i64>, RdbcError> {
        // 保留 UTF-16 模式与 1-based 搜索；SameResource 由驱动按自身内容处理。
        let value = match pattern {
            ClobPattern::SameResource => {
                let length = i32::try_from(self.length().await?)
                    .map_err(|_| RdbcError::DriverError("pattern Clob is too large".to_string()))?;
                self.get_sub_string(1, length).await?
            }
            ClobPattern::Other(pattern) => {
                let length = i32::try_from(pattern.length().await?)
                    .map_err(|_| RdbcError::DriverError("pattern Clob is too large".to_string()))?;
                pattern.get_sub_string(1, length).await?
            }
        };
        self.position_string(&value, start).await
    }

    async fn set_string(&mut self, position: i64, value: &RdbcString) -> Result<i32, RdbcError> {
        let length = i32::try_from(value.len())
            .map_err(|_| RdbcError::DriverError("Clob write is too large".to_string()))?;
        self.set_string_range(position, value, 0, length).await
    }

    async fn set_string_range(
        &mut self,
        position: i64,
        value: &RdbcString,
        offset: i32,
        length: i32,
    ) -> Result<i32, RdbcError> {
        let mut state = self.state();
        let position = Self::checked_start(&state, position)?;
        let offset = Self::checked_length(i64::from(offset))?;
        let length = Self::checked_length(i64::from(length))?;
        let source_end = offset
            .checked_add(length)
            .filter(|end| *end <= value.len())
            .ok_or_else(|| RdbcError::DriverError("Clob source range is invalid".to_string()))?;
        MemoryClob::write_units(&mut state, position, &value.as_utf16()[offset..source_end])?;
        i32::try_from(length)
            .map_err(|_| RdbcError::DriverError("Clob write exceeds i32".to_string()))
    }

    async fn set_ascii_stream(&mut self, position: i64) -> Result<RdbcOutputStream, RdbcError> {
        let state = self.state();
        let position = Self::checked_start(&state, position)?;
        drop(state);
        Ok(RdbcOutputStream::new(ClobAsciiWriter {
            state: self.state.clone(),
            position,
        }))
    }

    async fn set_character_stream(&mut self, position: i64) -> Result<RdbcWriter, RdbcError> {
        let state = self.state();
        let position = Self::checked_start(&state, position)?;
        drop(state);
        Ok(RdbcWriter::new(ClobCharacterWriter {
            state: self.state.clone(),
            position,
        }))
    }

    async fn truncate(&mut self, length: i64) -> Result<(), RdbcError> {
        let mut state = self.state();
        if state.freed {
            return Err(RdbcError::DriverError("Clob has been freed".to_string()));
        }
        let length = Self::checked_length(length)?;
        if length > state.code_units.len() {
            return Err(RdbcError::DriverError(
                "Clob truncate length exceeds current length".to_string(),
            ));
        }
        state.code_units.truncate(length);
        Ok(())
    }

    async fn get_character_stream_range(
        &mut self,
        position: i64,
        length: i64,
    ) -> Result<RdbcReader, RdbcError> {
        let state = self.state();
        let start = Self::checked_start(&state, position)?;
        let length = Self::checked_length(length)?;
        let end = start
            .checked_add(length)
            .filter(|end| *end <= state.code_units.len())
            .ok_or_else(|| RdbcError::DriverError("Clob range is invalid".to_string()))?;
        Ok(RdbcReader::from_utf16(
            state.code_units[start..end].to_vec(),
        ))
    }
}

/// NClob 继承全部 Clob 操作且不增加方法；同一内存实现充当国家字符集后端。
impl NClob for MemoryClob {}

// ── 内存 Array 夹具（adapter 具体后端） ────────────────────────────────────

/// 内存 Array 具体后端；元素按声明顺序保留，显式类型映射被逐次记录供断言透传。
#[derive(Debug)]
struct MemoryArray {
    values: Vec<RdbcObject>,
    freed: bool,
    maps: Mutex<Vec<RdbcTypeMap>>,
}

impl MemoryArray {
    fn new(values: Vec<RdbcObject>) -> Self {
        Self {
            values,
            freed: false,
            maps: Mutex::new(Vec::new()),
        }
    }

    fn maps(&self) -> MutexGuard<'_, Vec<RdbcTypeMap>> {
        self.maps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 1-based 范围截取：index<1、count<0、越界都拒绝（照 Java）。
    fn range(&self, index: i64, count: i32) -> Result<Vec<(i64, RdbcObject)>, RdbcError> {
        let start = index
            .checked_sub(1)
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| RdbcError::InvalidArgument("Array position is 1-based".into()))?;
        let count = usize::try_from(count)
            .map_err(|_| RdbcError::InvalidArgument("negative count".into()))?;
        let tail = self
            .values
            .get(start..)
            .ok_or_else(|| RdbcError::InvalidArgument("Array range outside value".into()))?;
        Ok(tail
            .iter()
            .take(count)
            .cloned()
            .enumerate()
            .map(|(offset, value)| (index + offset as i64, value))
            .collect())
    }

    fn all(&self) -> Vec<(i64, RdbcObject)> {
        self.values
            .iter()
            .cloned()
            .enumerate()
            .map(|(offset, value)| (offset as i64 + 1, value))
            .collect()
    }

    fn cursor(&self, rows: Vec<(i64, RdbcObject)>) -> Box<dyn ResultSet> {
        Box::new(MemoryArrayCursor {
            rows,
            offset: 0,
            on_row: false,
            closed: false,
        })
    }
}

#[async_trait::async_trait]
impl Array for MemoryArray {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::array()
    }

    async fn base_type_name(&mut self) -> Result<String, RdbcError> {
        Ok("vendor.Integer".into())
    }

    async fn base_type(&mut self) -> Result<i32, RdbcError> {
        Ok(4)
    }

    async fn values(&mut self) -> Result<Vec<RdbcObject>, RdbcError> {
        Ok(self.values.clone())
    }

    async fn values_with_type_map(
        &mut self,
        type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        self.maps().push(type_map.clone());
        Ok(self.values.clone())
    }

    async fn values_range(&mut self, index: i64, count: i32) -> Result<Vec<RdbcObject>, RdbcError> {
        Ok(self
            .range(index, count)?
            .into_iter()
            .map(|(_, value)| value)
            .collect())
    }

    async fn values_range_with_type_map(
        &mut self,
        index: i64,
        count: i32,
        type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        self.maps().push(type_map.clone());
        let rows = self.range(index, count)?;
        Ok(rows.into_iter().map(|(_, value)| value).collect())
    }

    async fn result_set(&mut self) -> Result<Box<dyn ResultSet>, RdbcError> {
        Ok(self.cursor(self.all()))
    }

    async fn result_set_with_type_map(
        &mut self,
        type_map: &RdbcTypeMap,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        self.maps().push(type_map.clone());
        Ok(self.cursor(self.all()))
    }

    async fn result_set_range(
        &mut self,
        index: i64,
        count: i32,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        Ok(self.cursor(self.range(index, count)?))
    }

    async fn result_set_range_with_type_map(
        &mut self,
        index: i64,
        count: i32,
        type_map: &RdbcTypeMap,
    ) -> Result<Box<dyn ResultSet>, RdbcError> {
        self.maps().push(type_map.clone());
        Ok(self.cursor(self.range(index, count)?))
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        self.freed = true;
        Ok(())
    }
}

/// Array 索引/值游标：第 1 列为 1-based 索引，第 2 列为元素值。
struct MemoryArrayCursor {
    rows: Vec<(i64, RdbcObject)>,
    offset: usize,
    on_row: bool,
    closed: bool,
}

druid_rdbc::impl_standard_wrapper!(MemoryArrayCursor => ResultSet);

#[async_trait::async_trait]
impl ResultSet for MemoryArrayCursor {
    fn get_statement(&self) -> Result<Option<Box<dyn Statement>>, RdbcError> {
        Ok(None)
    }

    async fn next(&mut self) -> Result<bool, RdbcError> {
        if self.closed {
            return Err(RdbcError::ConnectionDiscarded);
        }
        self.on_row = self.offset < self.rows.len();
        if self.on_row {
            self.offset += 1;
        }
        Ok(self.on_row)
    }

    fn value(&self, column: ColumnIndex) -> Result<Value, RdbcError> {
        if self.closed || !self.on_row {
            return Err(RdbcError::ConnectionDiscarded);
        }
        let (index, value) = &self.rows[self.offset - 1];
        match column.get() {
            1 => Ok(Value::Int(*index)),
            2 => match value {
                RdbcObject::Scalar(value) => Ok(value.clone()),
                _ => Err(RdbcError::feature_not_supported("MemoryArrayCursor#value")),
            },
            _ => Err(RdbcError::InvalidArgument(
                "array cursor has two columns".into(),
            )),
        }
    }

    fn read_object_by_label(
        &self,
        column_label: &str,
        request: &ResultSetRead,
    ) -> Result<RdbcObject, RdbcError> {
        let column = match column_label {
            "INDEX" => 1,
            "VALUE" => 2,
            _ => {
                return Err(RdbcError::InvalidArgument(format!(
                    "unknown array cursor label {column_label}"
                )))
            }
        };
        ResultSet::read_object(self, ColumnIndex::new(column).unwrap(), request)
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.closed = true;
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed)
    }
}

// ── 内存 Ref 夹具（adapter 具体后端） ──────────────────────────────────────

/// 内存 Ref 具体后端；引用目标为结构值句柄，显式映射命中时返回映射结果。
#[derive(Debug)]
struct MemoryRef {
    value: RdbcObject,
    maps: Mutex<Vec<RdbcTypeMap>>,
}

impl MemoryRef {
    fn new(value: RdbcObject) -> Self {
        Self {
            value,
            maps: Mutex::new(Vec::new()),
        }
    }

    fn maps(&self) -> MutexGuard<'_, Vec<RdbcTypeMap>> {
        self.maps.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait::async_trait]
impl Ref for MemoryRef {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::reference()
    }

    async fn base_type_name(&mut self) -> Result<String, RdbcError> {
        Ok("schema.Target".into())
    }

    async fn object(&mut self) -> Result<RdbcObject, RdbcError> {
        Ok(self.value.clone())
    }

    async fn object_with_type_map(
        &mut self,
        type_map: &RdbcTypeMap,
    ) -> Result<RdbcObject, RdbcError> {
        self.maps().push(type_map.clone());
        if type_map.get("schema.Target").is_some() {
            Ok(RdbcObject::String("explicit ref".into()))
        } else {
            Ok(self.value.clone())
        }
    }

    async fn set_object(&mut self, value: RdbcObject) -> Result<(), RdbcError> {
        self.value = value;
        Ok(())
    }
}

// ── 内存 Struct 夹具（adapter 具体后端） ───────────────────────────────────

/// 内存 Struct 具体后端；属性按声明顺序保留，显式映射命中时替换首个属性。
#[derive(Debug)]
struct MemoryStruct {
    type_name: String,
    attributes: Vec<RdbcObject>,
    maps: Mutex<Vec<RdbcTypeMap>>,
}

impl MemoryStruct {
    fn new(type_name: &str, attributes: Vec<RdbcObject>) -> Self {
        Self {
            type_name: type_name.to_owned(),
            attributes,
            maps: Mutex::new(Vec::new()),
        }
    }

    fn maps(&self) -> MutexGuard<'_, Vec<RdbcTypeMap>> {
        self.maps.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait::async_trait]
impl Struct for MemoryStruct {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ | ResourceOperations::TYPE_MAP
    }

    async fn sql_type_name(&mut self) -> Result<String, RdbcError> {
        Ok(self.type_name.clone())
    }

    async fn attributes(&mut self) -> Result<Vec<RdbcObject>, RdbcError> {
        Ok(self.attributes.clone())
    }

    async fn attributes_with_type_map(
        &mut self,
        type_map: &RdbcTypeMap,
    ) -> Result<Vec<RdbcObject>, RdbcError> {
        self.maps().push(type_map.clone());
        let mut result = self.attributes.clone();
        if type_map.get("schema.Point").is_some() {
            result[0] = RdbcObject::String("mapped attribute".into());
        }
        Ok(result)
    }
}

// ── 内存 SQLXML 夹具（adapter 具体后端） ───────────────────────────────────

/// SQLXML 夹具固定初始文本；😀 占两个 UTF-16 码元，验证代理项保留。
const XML_TEXT: &str = "<v>\u{1F600}</v>";

/// 方向重复消费的结构化序列错误（照 Java SQLXML 一次性读写语义，SQLState HY010）。
fn xml_sequence_error() -> RdbcError {
    RdbcError::SqlException(Box::new(SqlException::new(
        0,
        Some("HY010".to_owned()),
        Some("SQLXML read or write direction already consumed".to_owned()),
    )))
}

/// 内存 SQLXML 具体后端；读写方向各允许一次，free 后全部拒绝。
#[derive(Debug)]
struct MemorySqlXml {
    units: Arc<Mutex<Vec<u16>>>,
    freed: bool,
    read_done: bool,
    write_done: bool,
    representations: Mutex<Vec<Option<RdbcXmlRepresentationType>>>,
}

impl MemorySqlXml {
    fn new() -> Self {
        Self {
            units: Arc::new(Mutex::new(RdbcString::from(XML_TEXT).as_utf16().to_vec())),
            freed: false,
            read_done: false,
            write_done: false,
            representations: Mutex::new(Vec::new()),
        }
    }

    fn enter_read(&mut self) -> Result<(), RdbcError> {
        if self.freed {
            return Err(RdbcError::rdbc_resource_closed("SQLXML"));
        }
        if self.read_done {
            return Err(xml_sequence_error());
        }
        self.read_done = true;
        Ok(())
    }

    fn enter_write(&mut self) -> Result<(), RdbcError> {
        if self.freed {
            return Err(RdbcError::rdbc_resource_closed("SQLXML"));
        }
        if self.write_done {
            return Err(xml_sequence_error());
        }
        self.write_done = true;
        Ok(())
    }

    fn units(&self) -> Vec<u16> {
        self.units
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn representations(&self) -> MutexGuard<'_, Vec<Option<RdbcXmlRepresentationType>>> {
        self.representations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// XML 二进制写入器：ASCII 字节逐个升位为 UTF-16 码元。
struct XmlByteWriter(Arc<Mutex<Vec<u16>>>);

impl Write for XmlByteWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(bytes.iter().map(|value| u16::from(*value)));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// XML 字符写入器：追加 UTF-16 码元。
#[derive(Debug)]
struct XmlUnitsWriter(Arc<Mutex<Vec<u16>>>);

impl CharacterWriter for XmlUnitsWriter {
    fn write_utf16(&mut self, code_units: &[u16]) -> Result<usize, RdbcError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(code_units);
        Ok(code_units.len())
    }

    fn flush(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }

    fn close(&mut self) -> Result<(), RdbcError> {
        Ok(())
    }
}

/// XML 框架 Source 值：保留表示请求与快照内容。
struct XmlSourceValue {
    representation: Option<RdbcXmlRepresentationType>,
    units: Vec<u16>,
}

impl std::fmt::Debug for XmlSourceValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XmlSourceValue")
            .field("representation", &self.representation)
            .field("units", &self.units)
            .finish()
    }
}

impl XmlSource for XmlSourceValue {}

/// XML 框架 Result 值：保留表示请求与共享存储。
struct XmlResultValue {
    representation: Option<RdbcXmlRepresentationType>,
    units: Arc<Mutex<Vec<u16>>>,
}

impl std::fmt::Debug for XmlResultValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XmlResultValue")
            .field("representation", &self.representation)
            .field("units", &self.units)
            .finish()
    }
}

impl XmlResult for XmlResultValue {}

#[async_trait::async_trait]
impl SqlXml for MemorySqlXml {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::sql_xml()
    }

    async fn free(&mut self) -> Result<(), RdbcError> {
        self.freed = true;
        Ok(())
    }

    async fn binary_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        self.enter_read()?;
        let text = String::from_utf16_lossy(&self.units());
        Ok(RdbcInputStream::from_bytes(text.into_bytes()))
    }

    async fn set_binary_stream(&mut self) -> Result<RdbcOutputStream, RdbcError> {
        self.enter_write()?;
        self.units
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        Ok(RdbcOutputStream::new(XmlByteWriter(self.units.clone())))
    }

    async fn character_stream(&mut self) -> Result<RdbcReader, RdbcError> {
        self.enter_read()?;
        Ok(RdbcReader::from_utf16(self.units()))
    }

    async fn set_character_stream(&mut self) -> Result<RdbcWriter, RdbcError> {
        self.enter_write()?;
        self.units
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        Ok(RdbcWriter::new(XmlUnitsWriter(self.units.clone())))
    }

    async fn string(&mut self) -> Result<RdbcString, RdbcError> {
        self.enter_read()?;
        Ok(RdbcString::from_utf16(self.units()))
    }

    async fn set_string(&mut self, value: &RdbcString) -> Result<(), RdbcError> {
        self.enter_write()?;
        *self.units.lock().unwrap_or_else(PoisonError::into_inner) = value.as_utf16().to_vec();
        Ok(())
    }

    async fn source(
        &mut self,
        representation: Option<&RdbcXmlRepresentationType>,
    ) -> Result<RdbcXmlSource, RdbcError> {
        self.enter_read()?;
        self.representations().push(representation.cloned());
        Ok(RdbcXmlSource::new(Arc::new(XmlSourceValue {
            representation: representation.cloned(),
            units: self.units(),
        })))
    }

    async fn result(
        &mut self,
        representation: Option<&RdbcXmlRepresentationType>,
    ) -> Result<RdbcXmlResult, RdbcError> {
        self.enter_write()?;
        self.representations().push(representation.cloned());
        Ok(RdbcXmlResult::new(Arc::new(XmlResultValue {
            representation: representation.cloned(),
            units: self.units.clone(),
        })))
    }
}

// ── SQLData 应用类夹具（照 Java 语义：SQLData 由应用实现） ─────────────────

/// 样例应用 SQLData 类：字段按 SQL 声明顺序为 number、label。
#[derive(Debug, Default)]
struct RecordData {
    type_name: String,
    number: i32,
    label: Option<String>,
}

#[async_trait::async_trait]
impl SqlData for RecordData {
    async fn sql_type_name(&mut self) -> Result<String, RdbcError> {
        Ok(self.type_name.clone())
    }

    async fn read_sql(
        &mut self,
        input: &mut dyn SqlInput,
        type_name: &str,
    ) -> Result<(), RdbcError> {
        self.type_name = type_name.to_owned();
        self.number = input.read_int().await?;
        self.label = input.read_string().await?;
        Ok(())
    }

    async fn write_sql(&mut self, output: &mut dyn SqlOutput) -> Result<(), RdbcError> {
        output.write_int(self.number).await?;
        output.write_string(self.label.clone()).await
    }
}

// ── 夹具公共构造器 ────────────────────────────────────────────────────────

/// 三个元素的固定数组内容：含 SQL NULL（照 ledger 既有 Array 契约口径）。
fn array_values() -> Vec<RdbcObject> {
    vec![
        Value::Int(7).into(),
        Value::Null.into(),
        Value::Int(9).into(),
    ]
}

/// 显式类型映射：命中 `schema.Target` / `schema.Point` 时夹具返回映射结果。
fn explicit_map() -> RdbcTypeMap {
    let mut map = RdbcTypeMap::new();
    map.insert("schema.Target", RdbcTargetType::String);
    map.insert("schema.Point", RdbcTargetType::String);
    map
}

/// 结构值句柄：Ref 引用目标的默认读取结果。
fn target_struct() -> RdbcObject {
    RdbcObject::Struct(ResourceHandleFactory::structure(Box::new(
        MemoryStruct::new(
            "schema.Target",
            vec![Value::Int(7).into(), Value::Null.into()],
        ),
    )))
}

// ── java.sql.NClob（继承 Clob；identity 带 @java.sql.Clob 后缀） ───────────

/// NClob#getAsciiStream：经 `&mut dyn NClob` 代理与具体后端各驱动一次，断言 ASCII 字节。
#[tokio::test]
async fn nclob_get_ascii_stream_on_both_layers() {
    // logical_proxy：NClob 继承全部 Clob 操作，经 trait object 调用。
    let mut lp = MemoryClob::new("abc");
    let proxy: &mut dyn NClob = &mut lp;
    assert_eq!(
        proxy
            .get_ascii_stream()
            .await
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"abc"
    );
    // adapter：具体后端 MemoryClob 上真实驱动。
    let mut backend = MemoryClob::new("abc");
    assert_eq!(
        backend
            .get_ascii_stream()
            .await
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"abc"
    );
    // 非ASCII内容拒绝ASCII流（照Java编码语义）。
    let mut national = MemoryClob::new("\u{6587}");
    assert!(national.get_ascii_stream().await.is_err());
}

/// NClob#getCharacterStream：两层各驱动一次，断言国家字符文本原样读出。
#[tokio::test]
async fn nclob_get_character_stream_on_both_layers() {
    let mut lp = MemoryClob::new("\u{56fd}\u{5bb6}\u{5b57}\u{7b26}");
    let proxy: &mut dyn NClob = &mut lp;
    assert_eq!(
        proxy
            .get_character_stream()
            .await
            .unwrap()
            .read_to_string()
            .unwrap(),
        "\u{56fd}\u{5bb6}\u{5b57}\u{7b26}"
    );
    let mut backend = MemoryClob::new("\u{56fd}\u{5bb6}\u{5b57}\u{7b26}");
    assert_eq!(
        backend
            .get_character_stream()
            .await
            .unwrap()
            .read_to_string()
            .unwrap(),
        "\u{56fd}\u{5bb6}\u{5b57}\u{7b26}"
    );
}

/// NClob#getCharacterStream(long,long)：1-based 范围读出精确码元；越界与非法起点拒绝。
#[tokio::test]
async fn nclob_get_character_stream_range_on_both_layers() {
    let mut lp = MemoryClob::new("\u{56fd}\u{5bb6}\u{5b57}\u{7b26}");
    {
        let proxy: &mut dyn NClob = &mut lp;
        let reader = proxy.get_character_stream_range(2, 2).await.unwrap();
        assert_eq!(reader.read_to_string().unwrap(), "\u{5bb6}\u{5b57}");
        assert!(proxy.get_character_stream_range(0, 1).await.is_err());
        assert!(proxy.get_character_stream_range(2, 99).await.is_err());
    }
    let mut backend = MemoryClob::new("\u{56fd}\u{5bb6}\u{5b57}\u{7b26}");
    let reader = backend.get_character_stream_range(2, 2).await.unwrap();
    assert_eq!(reader.read_to_string().unwrap(), "\u{5bb6}\u{5b57}");
    assert!(backend.get_character_stream_range(0, 1).await.is_err());
    assert!(backend.get_character_stream_range(2, 99).await.is_err());
}

/// NClob#position(java.sql.Clob,long)：1-based 搜索另一 Clob 内容；未命中返回 None。
#[tokio::test]
async fn nclob_position_clob_on_both_layers() {
    let mut lp = MemoryClob::new("abcdef");
    {
        let proxy: &mut dyn NClob = &mut lp;
        let mut pattern = MemoryClob::new("de");
        assert_eq!(
            proxy
                .position_clob(ClobPattern::Other(&mut pattern), 1)
                .await
                .unwrap(),
            Some(4)
        );
        assert_eq!(
            proxy
                .position_clob(ClobPattern::SameResource, 1)
                .await
                .unwrap(),
            Some(1)
        );
    }
    let mut backend = MemoryClob::new("abcdef");
    let mut pattern = MemoryClob::new("de");
    assert_eq!(
        backend
            .position_clob(ClobPattern::Other(&mut pattern), 1)
            .await
            .unwrap(),
        Some(4)
    );
    let mut miss = MemoryClob::new("zz");
    assert_eq!(
        backend
            .position_clob(ClobPattern::Other(&mut miss), 1)
            .await
            .unwrap(),
        None
    );
    assert!(backend
        .position_clob(ClobPattern::Other(&mut miss), 0)
        .await
        .is_err());
}

/// NClob#setAsciiStream(long)：从 1-based 位置写入 ASCII 字节并覆盖旧内容。
#[tokio::test]
async fn nclob_set_ascii_stream_on_both_layers() {
    let mut lp = MemoryClob::new("abcdef");
    {
        let proxy: &mut dyn NClob = &mut lp;
        let writer = proxy.set_ascii_stream(4).await.unwrap();
        assert_eq!(writer.write(b"XY").unwrap(), 2);
        writer.close().unwrap();
    }
    assert_eq!(
        lp.get_sub_string(1, 5)
            .await
            .unwrap()
            .to_rust_string()
            .unwrap(),
        "abcXY"
    );
    let mut backend = MemoryClob::new("abcdef");
    let writer = backend.set_ascii_stream(4).await.unwrap();
    assert_eq!(writer.write(b"XY").unwrap(), 2);
    writer.close().unwrap();
    assert_eq!(
        backend
            .get_sub_string(1, 5)
            .await
            .unwrap()
            .to_rust_string()
            .unwrap(),
        "abcXY"
    );
}

/// NClob#setCharacterStream(long)：从 1-based 位置写入 UTF-16 码元。
#[tokio::test]
async fn nclob_set_character_stream_on_both_layers() {
    let mut lp = MemoryClob::new("abcdef");
    {
        let proxy: &mut dyn NClob = &mut lp;
        let writer = proxy.set_character_stream(2).await.unwrap();
        assert_eq!(writer.write_str("ZZ").unwrap(), 2);
        writer.close().unwrap();
    }
    assert_eq!(
        lp.get_sub_string(1, 6)
            .await
            .unwrap()
            .to_rust_string()
            .unwrap(),
        "aZZdef"
    );
    let mut backend = MemoryClob::new("abcdef");
    let writer = backend.set_character_stream(2).await.unwrap();
    assert_eq!(writer.write_str("ZZ").unwrap(), 2);
    writer.close().unwrap();
    assert_eq!(
        backend
            .get_sub_string(1, 6)
            .await
            .unwrap()
            .to_rust_string()
            .unwrap(),
        "aZZdef"
    );
}

/// NClob#setString(long,String,int,int)：资源位置 1-based、输入 offset 0-based，负 offset 拒绝。
#[tokio::test]
async fn nclob_set_string_range_on_both_layers() {
    let mut lp = MemoryClob::new("abcdef");
    {
        let proxy: &mut dyn NClob = &mut lp;
        assert_eq!(
            proxy
                .set_string_range(2, &RdbcString::from("12ZZ"), 2, 2)
                .await
                .unwrap(),
            2
        );
        assert!(proxy
            .set_string_range(1, &RdbcString::from("x"), -1, 1)
            .await
            .is_err());
    }
    assert_eq!(
        lp.get_sub_string(1, 6)
            .await
            .unwrap()
            .to_rust_string()
            .unwrap(),
        "aZZdef"
    );
    let mut backend = MemoryClob::new("abcdef");
    assert_eq!(
        backend
            .set_string_range(2, &RdbcString::from("12ZZ"), 2, 2)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        backend
            .get_sub_string(1, 6)
            .await
            .unwrap()
            .to_rust_string()
            .unwrap(),
        "aZZdef"
    );
    assert!(backend
        .set_string_range(1, &RdbcString::from("x"), -1, 1)
        .await
        .is_err());
}

// ── java.sql.Blob ────────────────────────────────────────────────────────

/// Blob#getBinaryStream：两层各读全量字节；free 后同一调用拒绝（照 Java free 语义）。
#[tokio::test]
async fn blob_get_binary_stream_on_both_layers() {
    let mut lp = MemoryBlob::new(b"abcdef");
    {
        let proxy: &mut dyn Blob = &mut lp;
        assert_eq!(
            proxy
                .get_binary_stream()
                .await
                .unwrap()
                .read_to_end()
                .unwrap(),
            b"abcdef"
        );
    }
    let mut backend = MemoryBlob::new(b"abcdef");
    assert_eq!(
        backend
            .get_binary_stream()
            .await
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"abcdef"
    );
    backend.free().await.unwrap();
    assert!(backend.get_binary_stream().await.is_err());
}

/// Blob#getBinaryStream(long,long)：1-based 范围读出精确字节；越界与非法起点拒绝。
#[tokio::test]
async fn blob_get_binary_stream_range_on_both_layers() {
    let mut lp = MemoryBlob::new(b"abcdef");
    {
        let proxy: &mut dyn Blob = &mut lp;
        assert_eq!(
            proxy
                .get_binary_stream_range(2, 3)
                .await
                .unwrap()
                .read_to_end()
                .unwrap(),
            b"bcd"
        );
        assert!(proxy.get_binary_stream_range(0, 1).await.is_err());
        assert!(proxy.get_binary_stream_range(9, 1).await.is_err());
    }
    let mut backend = MemoryBlob::new(b"abcdef");
    assert_eq!(
        backend
            .get_binary_stream_range(2, 3)
            .await
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"bcd"
    );
    assert!(backend.get_binary_stream_range(0, 1).await.is_err());
    assert!(backend.get_binary_stream_range(9, 1).await.is_err());
}

/// Blob#position(byte[],long)：1-based 命中返回 Some(位置)；未命中 None；start<1 拒绝。
#[tokio::test]
async fn blob_position_bytes_on_both_layers() {
    let mut lp = MemoryBlob::new(b"abcdef");
    {
        let proxy: &mut dyn Blob = &mut lp;
        assert_eq!(proxy.position_bytes(b"cd", 1).await.unwrap(), Some(3));
        assert_eq!(proxy.position_bytes(b"zz", 1).await.unwrap(), None);
        assert!(proxy.position_bytes(b"cd", 0).await.is_err());
    }
    let mut backend = MemoryBlob::new(b"abcdef");
    assert_eq!(backend.position_bytes(b"cd", 1).await.unwrap(), Some(3));
    assert_eq!(backend.position_bytes(b"zz", 1).await.unwrap(), None);
    assert!(backend.position_bytes(b"cd", 0).await.is_err());
}

/// Blob#position(Blob,long)：模式经 BlobPattern 独占借用另一标准对象；自身模式 SameResource。
#[tokio::test]
async fn blob_position_blob_on_both_layers() {
    let mut lp = MemoryBlob::new(b"abcdef");
    {
        let proxy: &mut dyn Blob = &mut lp;
        let mut pattern = MemoryBlob::new(b"de");
        assert_eq!(
            proxy
                .position_blob(BlobPattern::Other(&mut pattern), 1)
                .await
                .unwrap(),
            Some(4)
        );
    }
    let mut backend = MemoryBlob::new(b"abcdef");
    let mut pattern = MemoryBlob::new(b"de");
    assert_eq!(
        backend
            .position_blob(BlobPattern::Other(&mut pattern), 1)
            .await
            .unwrap(),
        Some(4)
    );
    assert_eq!(
        backend
            .position_blob(BlobPattern::SameResource, 1)
            .await
            .unwrap(),
        Some(1)
    );
    assert!(backend
        .position_blob(BlobPattern::Other(&mut pattern), 0)
        .await
        .is_err());
}

/// Blob#setBinaryStream(long)：从 1-based 位置打开写入流，越过尾部扩展；写入后长度精确。
#[tokio::test]
async fn blob_set_binary_stream_on_both_layers() {
    let mut lp = MemoryBlob::new(b"abcdef");
    {
        let proxy: &mut dyn Blob = &mut lp;
        let writer = proxy.set_binary_stream(6).await.unwrap();
        assert_eq!(writer.write(b"789").unwrap(), 3);
        writer.close().unwrap();
    }
    assert_eq!(lp.length().await.unwrap(), 8);
    assert_eq!(lp.get_bytes(1, 8).await.unwrap(), b"abcde789");
    let mut backend = MemoryBlob::new(b"abcdef");
    let writer = backend.set_binary_stream(6).await.unwrap();
    assert_eq!(writer.write(b"789").unwrap(), 3);
    writer.close().unwrap();
    assert_eq!(backend.length().await.unwrap(), 8);
    assert_eq!(backend.get_bytes(1, 8).await.unwrap(), b"abcde789");
}

/// Blob#setBytes(long,byte[],int,int)：资源位置 1-based、输入 offset 0-based；负 offset 拒绝。
#[tokio::test]
async fn blob_set_bytes_range_on_both_layers() {
    let mut lp = MemoryBlob::new(b"abcdef");
    {
        let proxy: &mut dyn Blob = &mut lp;
        assert_eq!(proxy.set_bytes_range(2, b"12ZZ", 2, 2).await.unwrap(), 2);
        assert!(proxy.set_bytes_range(1, b"x", -1, 1).await.is_err());
        assert!(proxy.set_bytes_range(0, b"x", 0, 1).await.is_err());
    }
    assert_eq!(lp.get_bytes(1, 6).await.unwrap(), b"aZZdef");
    let mut backend = MemoryBlob::new(b"abcdef");
    assert_eq!(backend.set_bytes_range(2, b"12ZZ", 2, 2).await.unwrap(), 2);
    assert_eq!(backend.get_bytes(1, 6).await.unwrap(), b"aZZdef");
    assert!(backend.set_bytes_range(1, b"x", -1, 1).await.is_err());
    assert!(backend.set_bytes_range(0, b"x", 0, 1).await.is_err());
}

/// Blob#truncate(long)：截断后长度精确；超出当前长度与负长度拒绝（照 Java）。
#[tokio::test]
async fn blob_truncate_on_both_layers() {
    let mut lp = MemoryBlob::new(b"abcdef");
    {
        let proxy: &mut dyn Blob = &mut lp;
        proxy.truncate(4).await.unwrap();
        assert!(proxy.truncate(-1).await.is_err());
    }
    assert_eq!(lp.length().await.unwrap(), 4);
    let mut backend = MemoryBlob::new(b"abcdef");
    backend.truncate(4).await.unwrap();
    assert_eq!(backend.length().await.unwrap(), 4);
    assert!(backend.truncate(5).await.is_err());
    assert!(backend.truncate(-1).await.is_err());
}

// ── java.sql.Clob（adapter 缺口） ─────────────────────────────────────────

/// Clob#position(Clob,long)：1-based 搜索另一 Clob 内容；未命中 None；start<1 拒绝。
#[tokio::test]
async fn clob_position_clob_on_both_layers() {
    let mut lp = MemoryClob::new("abcdef");
    {
        let proxy: &mut dyn Clob = &mut lp;
        let mut pattern = MemoryClob::new("de");
        assert_eq!(
            proxy
                .position_clob(ClobPattern::Other(&mut pattern), 1)
                .await
                .unwrap(),
            Some(4)
        );
    }
    let mut backend = MemoryClob::new("abcdef");
    let mut pattern = MemoryClob::new("de");
    assert_eq!(
        backend
            .position_clob(ClobPattern::Other(&mut pattern), 1)
            .await
            .unwrap(),
        Some(4)
    );
    assert_eq!(
        backend
            .position_clob(ClobPattern::SameResource, 1)
            .await
            .unwrap(),
        Some(1)
    );
    let mut miss = MemoryClob::new("zz");
    assert_eq!(
        backend
            .position_clob(ClobPattern::Other(&mut miss), 1)
            .await
            .unwrap(),
        None
    );
    assert!(backend
        .position_clob(ClobPattern::Other(&mut miss), 0)
        .await
        .is_err());
}

/// Clob#setString(long,String,int,int)：两层各驱动一次，精确断言写入数与内容。
#[tokio::test]
async fn clob_set_string_range_on_both_layers() {
    let mut lp = MemoryClob::new("abcdef");
    {
        let proxy: &mut dyn Clob = &mut lp;
        assert_eq!(
            proxy
                .set_string_range(2, &RdbcString::from("12ZZ"), 2, 2)
                .await
                .unwrap(),
            2
        );
    }
    assert_eq!(
        lp.get_sub_string(1, 6)
            .await
            .unwrap()
            .to_rust_string()
            .unwrap(),
        "aZZdef"
    );
    let mut backend = MemoryClob::new("abcdef");
    assert_eq!(
        backend
            .set_string_range(2, &RdbcString::from("12ZZ"), 2, 2)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        backend
            .get_sub_string(1, 6)
            .await
            .unwrap()
            .to_rust_string()
            .unwrap(),
        "aZZdef"
    );
    assert!(backend
        .set_string_range(1, &RdbcString::from("x"), -1, 1)
        .await
        .is_err());
}

// ── java.sql.Array（adapter 缺口：显式类型映射重载） ───────────────────────

/// Array#getArray(Map)：显式映射读取全部元素，映射被原样透传给具体后端。
#[tokio::test]
async fn array_values_with_type_map_on_both_layers() {
    let map = explicit_map();
    let mut lp = MemoryArray::new(array_values());
    {
        let proxy: &mut dyn Array = &mut lp;
        assert_eq!(
            proxy.values_with_type_map(&map).await.unwrap(),
            array_values()
        );
    }
    assert_eq!(*lp.maps(), vec![map.clone()]);
    let mut backend = MemoryArray::new(array_values());
    assert_eq!(
        backend.values_with_type_map(&map).await.unwrap(),
        array_values()
    );
    assert_eq!(*backend.maps(), vec![map]);
}

/// Array#getArray(long,int,Map)：1-based 范围与显式映射同时生效；非法范围拒绝。
#[tokio::test]
async fn array_values_range_with_type_map_on_both_layers() {
    let map = explicit_map();
    let mut lp = MemoryArray::new(array_values());
    {
        let proxy: &mut dyn Array = &mut lp;
        assert_eq!(
            proxy.values_range_with_type_map(2, 1, &map).await.unwrap(),
            vec![Value::Null.into()]
        );
        assert!(proxy.values_range_with_type_map(0, 1, &map).await.is_err());
        assert!(proxy.values_range_with_type_map(1, -1, &map).await.is_err());
    }
    let mut backend = MemoryArray::new(array_values());
    assert_eq!(
        backend
            .values_range_with_type_map(2, 1, &map)
            .await
            .unwrap(),
        vec![Value::Null.into()]
    );
    assert_eq!(
        backend
            .values_range_with_type_map(3, 1, &map)
            .await
            .unwrap(),
        vec![Value::Int(9).into()]
    );
    assert_eq!(backend.maps().len(), 2);
}

/// Array#getResultSet(Map)：显式映射游标逐行推进，索引列 1-based、NULL 值列保持 SQL NULL。
#[tokio::test]
async fn array_result_set_with_type_map_on_both_layers() {
    let map = explicit_map();
    let mut backend = MemoryArray::new(array_values());
    let mut cursor = backend.result_set_with_type_map(&map).await.unwrap();
    let index_column = ColumnIndex::new(1).unwrap();
    let value_column = ColumnIndex::new(2).unwrap();
    assert!(cursor.next().await.unwrap());
    assert_eq!(cursor.object(index_column).unwrap(), Value::Int(1).into());
    assert_eq!(cursor.object(value_column).unwrap(), Value::Int(7).into());
    assert!(cursor.next().await.unwrap());
    assert!(cursor.object(value_column).unwrap().is_null());
    assert!(cursor.next().await.unwrap());
    assert_eq!(cursor.object(index_column).unwrap(), Value::Int(3).into());
    assert!(!cursor.next().await.unwrap());
    cursor.close().await.unwrap();
    assert_eq!(*backend.maps(), vec![map.clone()]);

    let mut lp = MemoryArray::new(array_values());
    {
        let proxy: &mut dyn Array = &mut lp;
        let mut cursor = proxy.result_set_with_type_map(&map).await.unwrap();
        assert!(cursor.next().await.unwrap());
        assert_eq!(cursor.object(index_column).unwrap(), Value::Int(1).into());
        cursor.close().await.unwrap();
    }
}

/// Array#getResultSet(long,int,Map)：1-based 范围游标；越界起点拒绝。
#[tokio::test]
async fn array_result_set_range_with_type_map_on_both_layers() {
    let map = explicit_map();
    let mut backend = MemoryArray::new(array_values());
    let mut cursor = backend
        .result_set_range_with_type_map(3, 1, &map)
        .await
        .unwrap();
    let index_column = ColumnIndex::new(1).unwrap();
    let value_column = ColumnIndex::new(2).unwrap();
    assert!(cursor.next().await.unwrap());
    assert_eq!(cursor.object(index_column).unwrap(), Value::Int(3).into());
    assert_eq!(cursor.object(value_column).unwrap(), Value::Int(9).into());
    assert!(!cursor.next().await.unwrap());
    cursor.close().await.unwrap();
    assert!(backend
        .result_set_range_with_type_map(0, 1, &map)
        .await
        .is_err());

    let mut lp = MemoryArray::new(array_values());
    {
        let proxy: &mut dyn Array = &mut lp;
        let mut cursor = proxy
            .result_set_range_with_type_map(3, 1, &map)
            .await
            .unwrap();
        assert!(cursor.next().await.unwrap());
        assert_eq!(cursor.object(value_column).unwrap(), Value::Int(9).into());
        cursor.close().await.unwrap();
    }
}

// ── java.sql.Ref ─────────────────────────────────────────────────────────

/// Ref#getBaseTypeName：两层各驱动一次，断言完整 SQL 结构类型名。
#[tokio::test]
async fn ref_base_type_name_on_both_layers() {
    let mut lp = MemoryRef::new(target_struct());
    {
        let proxy: &mut dyn Ref = &mut lp;
        assert_eq!(proxy.base_type_name().await.unwrap(), "schema.Target");
    }
    let mut backend = MemoryRef::new(target_struct());
    assert_eq!(backend.base_type_name().await.unwrap(), "schema.Target");
}

/// Ref#getObject：默认映射保留 Struct 目标，可继续读取类型名与属性（含 SQL NULL）。
#[tokio::test]
async fn ref_object_on_both_layers() {
    let mut backend = MemoryRef::new(target_struct());
    let RdbcObject::Struct(structure) = backend.object().await.unwrap() else {
        panic!("默认 Ref 映射必须保留 Struct 目标");
    };
    assert_eq!(structure.sql_type_name().await.unwrap(), "schema.Target");
    assert_eq!(
        structure.attributes().await.unwrap(),
        vec![Value::Int(7).into(), Value::Null.into()]
    );
    let mut lp = MemoryRef::new(target_struct());
    {
        let proxy: &mut dyn Ref = &mut lp;
        let RdbcObject::Struct(structure) = proxy.object().await.unwrap() else {
            panic!("默认 Ref 映射必须保留 Struct 目标");
        };
        assert_eq!(structure.sql_type_name().await.unwrap(), "schema.Target");
    }
}

/// Ref#getObject(Map)：映射命中返回映射结果且映射透传；空映射回落默认 Struct。
#[tokio::test]
async fn ref_object_with_type_map_on_both_layers() {
    let map = explicit_map();
    let mut lp = MemoryRef::new(target_struct());
    {
        let proxy: &mut dyn Ref = &mut lp;
        assert_eq!(
            proxy.object_with_type_map(&map).await.unwrap(),
            RdbcObject::String("explicit ref".into())
        );
        let untouched = proxy
            .object_with_type_map(&RdbcTypeMap::new())
            .await
            .unwrap();
        assert!(matches!(untouched, RdbcObject::Struct(_)));
    }
    assert_eq!(*lp.maps(), vec![map.clone(), RdbcTypeMap::new()]);
    let mut backend = MemoryRef::new(target_struct());
    assert_eq!(
        backend.object_with_type_map(&map).await.unwrap(),
        RdbcObject::String("explicit ref".into())
    );
    let untouched = backend
        .object_with_type_map(&RdbcTypeMap::new())
        .await
        .unwrap();
    let RdbcObject::Struct(structure) = untouched else {
        panic!("空映射必须回落默认 Struct");
    };
    assert_eq!(structure.sql_type_name().await.unwrap(), "schema.Target");
    assert_eq!(*backend.maps(), vec![map, RdbcTypeMap::new()]);
}

/// Ref#setObject：替换引用目标后可读回；恢复原目标后 identity 相等。
#[tokio::test]
async fn ref_set_object_on_both_layers() {
    let original = target_struct();
    let mut backend = MemoryRef::new(original.clone());
    backend.set_object(Value::Null.into()).await.unwrap();
    assert!(backend.object().await.unwrap().is_null());
    backend.set_object(original.clone()).await.unwrap();
    assert_eq!(backend.object().await.unwrap(), original);

    let mut lp = MemoryRef::new(original.clone());
    {
        let proxy: &mut dyn Ref = &mut lp;
        proxy.set_object(Value::Null.into()).await.unwrap();
        assert!(proxy.object().await.unwrap().is_null());
        proxy.set_object(original.clone()).await.unwrap();
    }
    assert_eq!(lp.object().await.unwrap(), original);
}

// ── java.sql.SQLData ─────────────────────────────────────────────────────

/// SQLData#getSQLTypeName：返回 read_sql 接收的限定 UDT 名。
#[tokio::test]
async fn sql_data_sql_type_name_on_both_layers() {
    let mut lp = RecordData {
        type_name: "app.record".to_owned(),
        ..RecordData::default()
    };
    {
        let proxy: &mut dyn SqlData = &mut lp;
        assert_eq!(proxy.sql_type_name().await.unwrap(), "app.record");
    }
    let mut backend = RecordData::default();
    assert_eq!(backend.sql_type_name().await.unwrap(), "");
    backend.type_name = "app.record".to_owned();
    assert_eq!(backend.sql_type_name().await.unwrap(), "app.record");
}

/// SQLData#readSQL：经生产 BufferedSqlInput 按声明顺序喂入属性；类型名与字段精确回读。
#[tokio::test]
async fn sql_data_read_sql_on_both_layers() {
    let mut lp = RecordData::default();
    {
        let proxy: &mut dyn SqlData = &mut lp;
        let mut input = BufferedSqlInput::new(vec![Value::Int(41).into(), Value::Null.into()]);
        proxy.read_sql(&mut input, "app.record").await.unwrap();
    }
    assert_eq!(lp.sql_type_name().await.unwrap(), "app.record");
    assert_eq!(lp.number, 41);
    assert_eq!(lp.label, None);

    let mut backend = RecordData::default();
    let mut input = BufferedSqlInput::new(vec![Value::Int(41).into(), Value::Null.into()]);
    backend.read_sql(&mut input, "app.record").await.unwrap();
    assert_eq!(backend.number, 41);
    assert_eq!(backend.label, None);
    assert_eq!(backend.sql_type_name().await.unwrap(), "app.record");
}

/// SQLData#writeSQL：经生产 BufferedSqlOutput 按声明顺序写出一个元素并精确回读。
#[tokio::test]
async fn sql_data_write_sql_on_both_layers() {
    let make_record = || RecordData {
        type_name: "app.record".to_owned(),
        number: 41,
        label: Some("n".to_owned()),
    };
    let mut lp = make_record();
    let mut output = BufferedSqlOutput::new();
    {
        let proxy: &mut dyn SqlData = &mut lp;
        proxy.write_sql(&mut output).await.unwrap();
    }
    let mut round_trip = output.into_input();
    assert_eq!(round_trip.read_int().await.unwrap(), 41);
    assert_eq!(
        round_trip.read_string().await.unwrap().as_deref(),
        Some("n")
    );

    let mut backend = make_record();
    let mut output = BufferedSqlOutput::new();
    backend.write_sql(&mut output).await.unwrap();
    let mut round_trip = output.into_input();
    assert_eq!(round_trip.read_int().await.unwrap(), 41);
    assert_eq!(
        round_trip.read_string().await.unwrap().as_deref(),
        Some("n")
    );
}

// ── java.sql.SQLType ─────────────────────────────────────────────────────

/// SQLType#getName：trait object 与生产枚举 JdbcType 各驱动一次，名称为 JDK 常量。
#[test]
fn sql_type_name_on_both_layers() {
    let lp: &dyn SqlType = &JdbcType::Integer;
    assert_eq!(lp.name(), "INTEGER");
    let backend = JdbcType::VarChar;
    assert_eq!(backend.name(), "VARCHAR");
    assert_eq!(
        backend.name(),
        JdbcType::value_of_name("VARCHAR").unwrap().name()
    );
}

/// SQLType#getVendor：标准 RDBC 类型供应方为 `java.sql`。
#[test]
fn sql_type_vendor_on_both_layers() {
    let lp: &dyn SqlType = &JdbcType::Integer;
    assert_eq!(lp.vendor(), "java.sql");
    let backend = JdbcType::BigInt;
    assert_eq!(backend.vendor(), "java.sql");
    assert_eq!(backend.vendor(), lp.vendor());
}

/// SQLType#getVendorTypeNumber：类型编号与 `java.sql.Types` 一致。
#[test]
fn sql_type_vendor_type_number_on_both_layers() {
    let lp: &dyn SqlType = &JdbcType::Integer;
    assert_eq!(lp.vendor_type_number(), 4);
    let backend = JdbcType::VarChar;
    assert_eq!(backend.vendor_type_number(), 12);
    assert_eq!(
        backend.vendor_type_number(),
        JdbcType::value_of_name("VARCHAR")
            .unwrap()
            .vendor_type_number()
    );
}

// ── java.sql.SQLXML（adapter 缺口） ───────────────────────────────────────

/// SQLXML#free：幂等释放；释放后 JDBC 操作拒绝（照 Java free 语义）。
#[tokio::test]
async fn sql_xml_free_on_backend() {
    let mut backend = MemorySqlXml::new();
    backend.free().await.unwrap();
    backend.free().await.unwrap();
    assert!(backend.string().await.is_err());
    let mut lp = MemorySqlXml::new();
    {
        let proxy: &mut dyn SqlXml = &mut lp;
        proxy.free().await.unwrap();
        assert!(proxy.string().await.is_err());
    }
}

/// SQLXML#getBinaryStream：读出初始文本字节；同方向重复消费返回 HY010 序列错误。
#[tokio::test]
async fn sql_xml_binary_stream_on_backend() {
    let mut backend = MemorySqlXml::new();
    assert_eq!(
        backend
            .binary_stream()
            .await
            .unwrap()
            .read_to_end()
            .unwrap(),
        XML_TEXT.as_bytes()
    );
    assert_eq!(
        backend.binary_stream().await.unwrap_err().class_name(),
        "java.sql.SQLException"
    );
    let mut lp = MemorySqlXml::new();
    {
        let proxy: &mut dyn SqlXml = &mut lp;
        assert_eq!(
            proxy.binary_stream().await.unwrap().read_to_end().unwrap(),
            XML_TEXT.as_bytes()
        );
        assert_eq!(
            proxy.binary_stream().await.unwrap_err().class_name(),
            "java.sql.SQLException"
        );
    }
}

/// SQLXML#getCharacterStream：UTF-16 码元原样读出（含代理项对）。
#[tokio::test]
async fn sql_xml_character_stream_on_backend() {
    let expected = RdbcString::from(XML_TEXT).as_utf16().to_vec();
    let mut backend = MemorySqlXml::new();
    assert_eq!(
        backend
            .character_stream()
            .await
            .unwrap()
            .read_to_end_utf16()
            .unwrap(),
        expected
    );
    let mut lp = MemorySqlXml::new();
    {
        let proxy: &mut dyn SqlXml = &mut lp;
        assert_eq!(
            proxy
                .character_stream()
                .await
                .unwrap()
                .read_to_end_utf16()
                .unwrap(),
            expected
        );
    }
}

/// SQLXML#getSource(Class)：表示请求原样保留；同方向重复消费拒绝。
#[tokio::test]
async fn sql_xml_source_on_backend() {
    let mut backend = MemorySqlXml::new();
    backend.source(None).await.unwrap();
    assert_eq!(*backend.representations(), vec![None]);
    let dom = RdbcXmlRepresentationType::Dom;
    let mut second = MemorySqlXml::new();
    second.source(Some(&dom)).await.unwrap();
    assert_eq!(*second.representations(), vec![Some(dom.clone())]);
    assert_eq!(
        second.source(None).await.unwrap_err().class_name(),
        "java.sql.SQLException"
    );
    let mut lp = MemorySqlXml::new();
    {
        let proxy: &mut dyn SqlXml = &mut lp;
        proxy.source(Some(&dom)).await.unwrap();
        assert_eq!(*lp.representations(), vec![Some(dom)]);
    }
}

/// SQLXML#getString：保留 XML 文本；读取后同方向拒绝。
#[tokio::test]
async fn sql_xml_string_on_backend() {
    let mut backend = MemorySqlXml::new();
    assert_eq!(backend.string().await.unwrap(), RdbcString::from(XML_TEXT));
    assert!(backend.string().await.is_err());
    let mut lp = MemorySqlXml::new();
    {
        let proxy: &mut dyn SqlXml = &mut lp;
        assert_eq!(proxy.string().await.unwrap(), RdbcString::from(XML_TEXT));
    }
}

/// SQLXML#setBinaryStream：写入字节后经读取方向精确读回；写方向重复消费拒绝。
#[tokio::test]
async fn sql_xml_set_binary_stream_on_backend() {
    let mut backend = MemorySqlXml::new();
    let writer = backend.set_binary_stream().await.unwrap();
    assert_eq!(writer.write(b"<x/>").unwrap(), 4);
    writer.close().unwrap();
    assert_eq!(backend.string().await.unwrap(), RdbcString::from("<x/>"));
    assert!(backend.set_binary_stream().await.is_err());
    let mut lp = MemorySqlXml::new();
    {
        let proxy: &mut dyn SqlXml = &mut lp;
        let writer = proxy.set_binary_stream().await.unwrap();
        writer.write(b"<x/>").unwrap();
        writer.close().unwrap();
    }
    assert_eq!(lp.string().await.unwrap(), RdbcString::from("<x/>"));
}

/// SQLXML#setCharacterStream：写入 UTF-16 后经二进制读回 UTF-8 字节。
#[tokio::test]
async fn sql_xml_set_character_stream_on_backend() {
    let mut backend = MemorySqlXml::new();
    let writer = backend.set_character_stream().await.unwrap();
    assert_eq!(writer.write_str("\u{4e2d}\u{6587}").unwrap(), 2);
    writer.close().unwrap();
    assert_eq!(
        backend
            .binary_stream()
            .await
            .unwrap()
            .read_to_end()
            .unwrap(),
        "\u{4e2d}\u{6587}".as_bytes()
    );
    let mut lp = MemorySqlXml::new();
    {
        let proxy: &mut dyn SqlXml = &mut lp;
        let writer = proxy.set_character_stream().await.unwrap();
        writer.write_str("\u{4e2d}\u{6587}").unwrap();
        writer.close().unwrap();
    }
    assert_eq!(
        lp.binary_stream().await.unwrap().read_to_end().unwrap(),
        "\u{4e2d}\u{6587}".as_bytes()
    );
}

/// SQLXML#setResult(Class)：表示请求原样保留；写方向重复消费拒绝。
#[tokio::test]
async fn sql_xml_result_on_backend() {
    let mut backend = MemorySqlXml::new();
    backend.result(None).await.unwrap();
    assert_eq!(*backend.representations(), vec![None]);
    let sax = RdbcXmlRepresentationType::Sax;
    let mut second = MemorySqlXml::new();
    second.result(Some(&sax)).await.unwrap();
    assert_eq!(*second.representations(), vec![Some(sax.clone())]);
    assert_eq!(
        second.result(None).await.unwrap_err().class_name(),
        "java.sql.SQLException"
    );
    let mut lp = MemorySqlXml::new();
    {
        let proxy: &mut dyn SqlXml = &mut lp;
        proxy.result(Some(&sax)).await.unwrap();
        assert_eq!(*lp.representations(), vec![Some(sax)]);
    }
}

/// SQLXML#setString(String)：设置文本并经读取方向精确回读。
#[tokio::test]
async fn sql_xml_set_string_on_backend() {
    let mut backend = MemorySqlXml::new();
    backend.set_string(&RdbcString::from("<n/>")).await.unwrap();
    assert_eq!(backend.string().await.unwrap(), RdbcString::from("<n/>"));
    let mut lp = MemorySqlXml::new();
    {
        let proxy: &mut dyn SqlXml = &mut lp;
        proxy.set_string(&RdbcString::from("<n/>")).await.unwrap();
    }
    assert_eq!(lp.string().await.unwrap(), RdbcString::from("<n/>"));
}

// ── java.sql.Struct（adapter 缺口） ───────────────────────────────────────

/// Struct#getAttributes：属性按声明顺序返回，含 SQL NULL。
#[tokio::test]
async fn struct_attributes_on_both_layers() {
    let mut lp = MemoryStruct::new(
        "schema.Point",
        vec![Value::Int(1).into(), Value::Int(2).into()],
    );
    {
        let proxy: &mut dyn Struct = &mut lp;
        assert_eq!(
            proxy.attributes().await.unwrap(),
            vec![Value::Int(1).into(), Value::Int(2).into()]
        );
    }
    let mut backend = MemoryStruct::new(
        "schema.Point",
        vec![Value::Int(1).into(), Value::Int(2).into()],
    );
    assert_eq!(
        backend.attributes().await.unwrap(),
        vec![Value::Int(1).into(), Value::Int(2).into()]
    );
}

/// Struct#getAttributes(Map)：映射命中替换对应属性且映射透传；空映射保持默认属性。
#[tokio::test]
async fn struct_attributes_with_type_map_on_both_layers() {
    let map = explicit_map();
    let mut lp = MemoryStruct::new(
        "schema.Point",
        vec![Value::Int(1).into(), Value::Int(2).into()],
    );
    {
        let proxy: &mut dyn Struct = &mut lp;
        let mapped = proxy.attributes_with_type_map(&map).await.unwrap();
        assert_eq!(mapped[0], RdbcObject::String("mapped attribute".into()));
        assert_eq!(mapped[1], Value::Int(2).into());
        assert_eq!(
            proxy
                .attributes_with_type_map(&RdbcTypeMap::new())
                .await
                .unwrap(),
            vec![Value::Int(1).into(), Value::Int(2).into()]
        );
    }
    assert_eq!(*lp.maps(), vec![map.clone(), RdbcTypeMap::new()]);
    let mut backend = MemoryStruct::new(
        "schema.Point",
        vec![Value::Int(1).into(), Value::Int(2).into()],
    );
    let mapped = backend.attributes_with_type_map(&map).await.unwrap();
    assert_eq!(mapped[0], RdbcObject::String("mapped attribute".into()));
    assert_eq!(*backend.maps(), vec![map]);
}

/// Struct#getSQLTypeName：返回完整限定 SQL 类型名。
#[tokio::test]
async fn struct_sql_type_name_on_both_layers() {
    let mut lp = MemoryStruct::new("schema.Point", vec![Value::Int(1).into()]);
    {
        let proxy: &mut dyn Struct = &mut lp;
        assert_eq!(proxy.sql_type_name().await.unwrap(), "schema.Point");
    }
    let mut backend = MemoryStruct::new("schema.Point", vec![Value::Int(1).into()]);
    assert_eq!(backend.sql_type_name().await.unwrap(), "schema.Point");
}

// ── java.sql.Wrapper ─────────────────────────────────────────────────────

/// Wrapper#isWrapperFor：生产后端 SharedRowSet 与 `&dyn Wrapper` 各驱动一次；
/// 继承接口为真、无关接口为假、空目标为参数错误（照 Java）。
#[test]
fn wrapper_is_wrapper_for_on_both_layers() {
    let row_set = SharedRowSet::new();
    // adapter：具体后端 SharedRowSet（生产 extensions 实现）。
    assert!(row_set
        .is_wrapper_for(Some(TypeId::of::<dyn RowSet>()))
        .unwrap());
    assert!(row_set
        .is_wrapper_for(Some(TypeId::of::<dyn ResultSet>()))
        .unwrap());
    assert!(!row_set
        .is_wrapper_for(Some(TypeId::of::<dyn Statement>()))
        .unwrap());
    assert!(row_set.is_wrapper_for(None).is_err());
    // logical_proxy：经 trait object 调用 canonical Wrapper。
    let proxy: &dyn Wrapper = &row_set;
    assert!(proxy
        .is_wrapper_for(Some(TypeId::of::<dyn RowSet>()))
        .unwrap());
    assert!(proxy
        .is_wrapper_for(Some(TypeId::of::<dyn ResultSet>()))
        .unwrap());
    assert!(!proxy
        .is_wrapper_for(Some(TypeId::of::<dyn Statement>()))
        .unwrap());
    assert!(proxy.is_wrapper_for(None).is_err());
}

/// Wrapper#unwrap：解包为继承接口与 Wrapper 自身；无关接口与空目标拒绝。
#[test]
fn wrapper_unwrap_on_both_layers() {
    let row_set = SharedRowSet::new();
    assert!(matches!(
        row_set.unwrap(Some(TypeId::of::<dyn ResultSet>())),
        Ok(StandardUnwrapped::ResultSet(_))
    ));
    assert!(matches!(
        row_set.unwrap(Some(TypeId::of::<dyn RowSet>())),
        Ok(StandardUnwrapped::RowSet(_))
    ));
    assert!(row_set.unwrap(Some(TypeId::of::<dyn Statement>())).is_err());
    assert!(row_set.unwrap(None).is_err());
    let proxy: &dyn Wrapper = &row_set;
    assert!(matches!(
        proxy.unwrap(Some(TypeId::of::<dyn ResultSet>())),
        Ok(StandardUnwrapped::ResultSet(_))
    ));
    assert!(matches!(
        proxy.unwrap(Some(TypeId::of::<dyn Wrapper>())),
        Ok(StandardUnwrapped::Wrapper(_))
    ));
    assert!(proxy.unwrap(Some(TypeId::of::<dyn Statement>())).is_err());
    assert!(proxy.unwrap(None).is_err());
}
