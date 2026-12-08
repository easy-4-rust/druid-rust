//! SQLx 连接创建的驱动侧 SQLXML 值对象。

use druid_rdbc::error::{RdbcError, SqlException};
use druid_rdbc::extensions::CharacterWriter;
use druid_rdbc::resource::{
    RdbcInputStream, RdbcOutputStream, RdbcReader, RdbcWriter, RdbcXmlRepresentationType,
    RdbcXmlResult, RdbcXmlSource, ResourceOperations, SqlXml,
};
use druid_rdbc::types::RdbcString;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, MutexGuard};

/// SQLXML 的可变状态；UTF-16 文本与 Java `String` 的无损边界一致。
#[derive(Debug)]
struct SqlxSqlXmlState {
    text: RdbcString,
    readable: bool,
    writable: bool,
    freed: bool,
    writer_open: bool,
}

/// SQLx 驱动的 SQLXML 值对象。
///
/// 对应 Java: `java.sql.SQLXML`。对象在驱动侧保存 XML 文本，支持文本、
/// 字符流与 UTF-8 字节流读写；读写机会各一次，`free` 后所有访问失败。
#[derive(Debug)]
pub(crate) struct SqlxSqlXml {
    state: Arc<Mutex<SqlxSqlXmlState>>,
}

impl SqlxSqlXml {
    /// 创建尚未读写的空 SQLXML。
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(SqlxSqlXmlState {
                text: RdbcString::from(""),
                readable: true,
                writable: true,
                freed: false,
                writer_open: false,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, SqlxSqlXmlState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn state_error(message: impl Into<String>) -> RdbcError {
        RdbcError::SqlException(Box::new(SqlException::new(
            0,
            Some("HY010".to_owned()),
            Some(message.into()),
        )))
    }

    fn ensure_open(state: &SqlxSqlXmlState) -> Result<(), RdbcError> {
        if state.freed {
            Err(Self::state_error("SQLXML has been freed"))
        } else {
            Ok(())
        }
    }

    fn consume_read(state: &mut SqlxSqlXmlState) -> Result<(), RdbcError> {
        Self::ensure_open(state)?;
        if !state.readable {
            return Err(Self::state_error("SQLXML is no longer readable"));
        }
        // 在任何流构造或文本转换之前消费读取机会，失败也不能重放。
        state.readable = false;
        Ok(())
    }

    fn consume_write(state: &mut SqlxSqlXmlState) -> Result<(), RdbcError> {
        Self::ensure_open(state)?;
        if !state.writable {
            return Err(Self::state_error("SQLXML is no longer writable"));
        }
        state.writable = false;
        Ok(())
    }

    fn unsupported(operation: &'static str) -> RdbcError {
        RdbcError::feature_not_supported(operation)
    }
}

#[async_trait::async_trait]
impl SqlXml for SqlxSqlXml {
    fn capabilities(&self) -> ResourceOperations {
        ResourceOperations::READ
            | ResourceOperations::WRITE
            | ResourceOperations::STREAM
            | ResourceOperations::FREE
    }

    /// 确认 XML 可绑定；仍有未关闭 writer 时拒绝绑定。
    async fn validate_for_binding(&mut self) -> Result<(), RdbcError> {
        let state = self.lock();
        Self::ensure_open(&state)?;
        if state.writer_open {
            return Err(Self::state_error("SQLXML writer is not closed"));
        }
        Ok(())
    }

    /// 释放文本与状态；重复调用无副作用。对应 Java: `SQLXML#free`。
    async fn free(&mut self) -> Result<(), RdbcError> {
        let mut state = self.lock();
        state.text = RdbcString::from("");
        state.readable = false;
        state.writable = false;
        state.writer_open = false;
        state.freed = true;
        Ok(())
    }

    /// 以 UTF-8 字节流读取 XML。对应 Java: `SQLXML#getBinaryStream`。
    async fn binary_stream(&mut self) -> Result<RdbcInputStream, RdbcError> {
        let text = {
            let mut state = self.lock();
            Self::consume_read(&mut state)?;
            state.text.clone()
        };
        // 未配对 surrogate 不能合法编码 UTF-8，必须报错而不是替换字符。
        let text = text.to_rust_string()?;
        Ok(RdbcInputStream::from_bytes(text.into_bytes()))
    }

    /// 创建 UTF-8 字节 writer；close 时提交文本。对应 Java: `SQLXML#setBinaryStream`。
    async fn set_binary_stream(&mut self) -> Result<RdbcOutputStream, RdbcError> {
        let bytes = Arc::new(Mutex::new(Vec::<u8>::new()));
        {
            let mut state = self.lock();
            Self::consume_write(&mut state)?;
            state.writer_open = true;
        }
        let state = Arc::clone(&self.state);
        let close_state = Arc::clone(&state);
        let close_bytes = Arc::clone(&bytes);
        Ok(RdbcOutputStream::with_close(
            SqlxSqlXmlBinaryWriter {
                bytes: Arc::clone(&bytes),
            },
            move || {
                let bytes = close_bytes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let text = String::from_utf8(bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                let mut state = close_state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.text = RdbcString::from(text);
                state.writer_open = false;
                Ok(())
            },
        ))
    }

    /// 以 UTF-16 字符流读取 XML。对应 Java: `SQLXML#getCharacterStream`。
    async fn character_stream(&mut self) -> Result<RdbcReader, RdbcError> {
        let mut state = self.lock();
        Self::consume_read(&mut state)?;
        Ok(RdbcReader::from_utf16(state.text.as_utf16().to_vec()))
    }

    /// 创建 UTF-16 字符 writer；close 时提交文本。对应 Java: `SQLXML#setCharacterStream`。
    async fn set_character_stream(&mut self) -> Result<RdbcWriter, RdbcError> {
        {
            let mut state = self.lock();
            Self::consume_write(&mut state)?;
            state.writer_open = true;
        }
        Ok(RdbcWriter::new(SqlxSqlXmlCharacterWriter {
            state: Arc::clone(&self.state),
            code_units: Vec::new(),
            closed: false,
        }))
    }

    /// 读取完整 XML 文本。对应 Java: `SQLXML#getString`。
    async fn string(&mut self) -> Result<RdbcString, RdbcError> {
        let mut state = self.lock();
        Self::consume_read(&mut state)?;
        Ok(state.text.clone())
    }

    /// 设置完整 XML 文本。对应 Java: `SQLXML#setString`。
    async fn set_string(&mut self, value: &RdbcString) -> Result<(), RdbcError> {
        let mut state = self.lock();
        Self::consume_write(&mut state)?;
        state.text = value.clone();
        Ok(())
    }

    /// 当前适配器没有 JAXP Source 实现，精确拒绝而不伪造 DOM/SAX 对象。
    async fn source(
        &mut self,
        _representation: Option<&RdbcXmlRepresentationType>,
    ) -> Result<RdbcXmlSource, RdbcError> {
        Self::ensure_open(&self.lock())?;
        Err(Self::unsupported("SqlxSqlXml#getSource"))
    }

    /// 当前适配器没有 JAXP Result 实现，精确拒绝而不伪造 DOM/SAX 对象。
    async fn result(
        &mut self,
        _representation: Option<&RdbcXmlRepresentationType>,
    ) -> Result<RdbcXmlResult, RdbcError> {
        Self::ensure_open(&self.lock())?;
        Err(Self::unsupported("SqlxSqlXml#setResult"))
    }
}

/// SQLXML 字节 writer；`RdbcOutputStream` 负责在 close 时提交缓冲区。
#[derive(Debug)]
struct SqlxSqlXmlBinaryWriter {
    bytes: Arc<Mutex<Vec<u8>>>,
}

impl Write for SqlxSqlXmlBinaryWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.bytes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// SQLXML UTF-16 字符 writer；close 时一次性提交全部 code units。
#[derive(Debug)]
struct SqlxSqlXmlCharacterWriter {
    state: Arc<Mutex<SqlxSqlXmlState>>,
    code_units: Vec<u16>,
    closed: bool,
}

impl CharacterWriter for SqlxSqlXmlCharacterWriter {
    fn write_utf16(&mut self, code_units: &[u16]) -> Result<usize, RdbcError> {
        if self.closed {
            return Err(RdbcError::DriverError("SQLXML writer is closed".to_owned()));
        }
        self.code_units.extend_from_slice(code_units);
        Ok(code_units.len())
    }

    fn flush(&mut self) -> Result<(), RdbcError> {
        if self.closed {
            Err(RdbcError::DriverError("SQLXML writer is closed".to_owned()))
        } else {
            Ok(())
        }
    }

    fn close(&mut self) -> Result<(), RdbcError> {
        if self.closed {
            return Ok(());
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.text = RdbcString::from_utf16(self.code_units.clone());
        state.writer_open = false;
        self.closed = true;
        Ok(())
    }
}
