use super::*;
use druid_rdbc::connection::Connection;
use sqlx::error::DatabaseError;

impl SqlxConnectionAdapter {
    /// 直接连接数据库并创建 Adapter。
    ///
    /// 参数 `url` 为 `SQLx` 数据库 URL；返回未池化的物理连接 Adapter。
    pub async fn connect(url: &str) -> Result<Self, RdbcError> {
        let connection = if url.starts_with("sqlite:") {
            SqlxConnectionBackend::Sqlite(
                SqliteConnection::connect(url)
                    .await
                    .map_err(Self::driver_error)?,
            )
        } else if url.starts_with("mysql:") {
            SqlxConnectionBackend::MySql(
                MySqlConnection::connect(url)
                    .await
                    .map_err(Self::driver_error)?,
            )
        } else if url.starts_with("postgres:") || url.starts_with("postgresql:") {
            SqlxConnectionBackend::PostgreSql(
                PgConnection::connect(url)
                    .await
                    .map_err(Self::driver_error)?,
            )
        } else {
            sqlx::any::install_default_drivers();
            SqlxConnectionBackend::Any(
                AnyConnection::connect(url)
                    .await
                    .map_err(Self::driver_error)?,
            )
        };
        Ok(Self {
            connection: Some(connection),
            url: url.to_owned(),
            savepoint_sequence: 0,
            auto_commit: true,
            read_only: false,
            discarded: false,
            actor_discarded: None,
            standard_actor: None,
            runtime_trace: None,
            client_info: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// 校验会话仍可用于驱动侧状态与值对象；关闭后统一返回连接已丢弃。
    pub(crate) fn ensure_session_open(&self) -> Result<(), RdbcError> {
        if self.is_closed()? {
            Err(RdbcError::ConnectionDiscarded)
        } else {
            Ok(())
        }
    }

    pub(crate) fn install_runtime_trace(&mut self, runtime_trace: RuntimeTraceEmitter) {
        self.runtime_trace = Some(runtime_trace);
    }

    pub(crate) fn attach_actor_discard_flag(&mut self, flag: Arc<AtomicBool>) {
        self.actor_discarded = Some(flag);
    }

    pub(crate) fn take_runtime_trace(&mut self) -> Option<RuntimeTraceEmitter> {
        self.runtime_trace.take()
    }

    pub(crate) fn validate_savepoint_name(name: &str) -> Result<(), RdbcError> {
        let valid = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        if valid {
            Ok(())
        } else {
            Err(RdbcError::InvalidArgument(
                "savepoint name must contain only ASCII letters, digits, or '_'".to_owned(),
            ))
        }
    }

    /// 把当前 raw adapter 转成 canonical owned actor，并在 connection handle 中保留 clone。
    pub(crate) fn standard_actor_core(&mut self) -> Result<Arc<SqlxConnectionActor>, RdbcError> {
        if let Some(actor) = &self.standard_actor {
            return Ok(Arc::clone(actor));
        }
        if self.connection.is_none() || self.discarded {
            return Err(RdbcError::ConnectionDiscarded);
        }
        let detached = Self {
            connection: None,
            url: self.url.clone(),
            savepoint_sequence: self.savepoint_sequence,
            auto_commit: self.auto_commit,
            read_only: self.read_only,
            discarded: self.discarded,
            actor_discarded: None,
            standard_actor: None,
            runtime_trace: None,
            client_info: Arc::clone(&self.client_info),
        };
        let owned = std::mem::replace(self, detached);
        let actor = SqlxConnectionActor::new(owned);
        self.standard_actor = Some(Arc::clone(&actor));
        Ok(actor)
    }

    pub(crate) fn standard_auto_commit_core(&self) -> bool {
        self.auto_commit
    }

    pub(crate) fn standard_read_only_core(&self) -> bool {
        self.read_only
    }

    pub(crate) const fn standard_savepoint_sequence_core(&self) -> u64 {
        self.savepoint_sequence
    }

    pub(crate) fn standard_url_core(&self) -> &str {
        &self.url
    }

    pub(crate) fn standard_product_name_core(&self) -> Result<String, RdbcError> {
        match self.backend_key() {
            "sqlite" => Ok("SQLite".to_owned()),
            "mysql" => Ok("MySQL".to_owned()),
            "postgresql" => Ok("PostgreSQL".to_owned()),
            _ => Err(RdbcError::UnsupportedOperation {
                operation: "sqlx_database_metadata_product_name",
            }),
        }
    }

    pub(crate) async fn standard_product_version_core(&mut self) -> Result<String, RdbcError> {
        match self.connection_mut()? {
            SqlxConnectionBackend::Sqlite(connection) => {
                sqlx::query_scalar::<Sqlite, String>("select sqlite_version()")
                    .fetch_one(connection)
                    .await
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::MySql(connection) => {
                sqlx::query_scalar::<MySql, String>("select version()")
                    .fetch_one(connection)
                    .await
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::PostgreSql(connection) => {
                sqlx::query_scalar::<Postgres, String>("show server_version")
                    .fetch_one(connection)
                    .await
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::Any(connection) => {
                sqlx::query_scalar::<Any, String>("select version()")
                    .fetch_one(connection)
                    .await
                    .map_err(Self::driver_error)
            }
        }
    }

    pub(crate) async fn standard_user_name_core(&mut self) -> Result<Option<String>, RdbcError> {
        match self.connection_mut()? {
            SqlxConnectionBackend::Sqlite(_) => Ok(None),
            SqlxConnectionBackend::MySql(connection) => {
                sqlx::query_scalar::<MySql, String>("select current_user()")
                    .fetch_one(connection)
                    .await
                    .map(Some)
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::PostgreSql(connection) => {
                sqlx::query_scalar::<Postgres, String>("select current_user")
                    .fetch_one(connection)
                    .await
                    .map(Some)
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::Any(_) => Err(RdbcError::UnsupportedOperation {
                operation: "sqlx_database_metadata_user_name",
            }),
        }
    }

    pub(crate) async fn standard_read_only_metadata_core(&mut self) -> Result<bool, RdbcError> {
        if self.backend_key() == "sqlite" {
            if let SqlxConnectionBackend::Sqlite(connection) = self.connection_mut()? {
                return sqlx::query_scalar::<Sqlite, i64>("PRAGMA query_only")
                    .fetch_one(connection)
                    .await
                    .map(|value| value != 0)
                    .map_err(Self::driver_error);
            }
        }
        Ok(self.read_only)
    }

    pub(crate) async fn close_connection_core(&mut self) -> Result<(), RdbcError> {
        match self.connection.take() {
            Some(SqlxConnectionBackend::Any(connection)) => {
                SqlxConnection::close(connection)
                    .await
                    .map_err(Self::driver_error)?;
            }
            Some(SqlxConnectionBackend::MySql(connection)) => {
                SqlxConnection::close(connection)
                    .await
                    .map_err(Self::driver_error)?;
            }
            Some(SqlxConnectionBackend::PostgreSql(connection)) => {
                SqlxConnection::close(connection)
                    .await
                    .map_err(Self::driver_error)?;
            }
            Some(SqlxConnectionBackend::Sqlite(connection)) => {
                SqlxConnection::close(connection)
                    .await
                    .map_err(Self::driver_error)?;
            }
            None => {}
        }
        Ok(())
    }

    pub(crate) async fn ping_connection_core(&mut self) -> Result<(), RdbcError> {
        if let Some(actor) = &self.standard_actor {
            return actor.ping().await;
        }
        self.ping_raw_core().await
    }

    pub(crate) async fn ping_raw_core(&mut self) -> Result<(), RdbcError> {
        match self.connection_mut()? {
            SqlxConnectionBackend::Any(connection) => SqlxConnection::ping(connection)
                .await
                .map_err(Self::driver_error),
            SqlxConnectionBackend::MySql(connection) => SqlxConnection::ping(connection)
                .await
                .map_err(Self::driver_error),
            SqlxConnectionBackend::PostgreSql(connection) => SqlxConnection::ping(connection)
                .await
                .map_err(Self::driver_error),
            SqlxConnectionBackend::Sqlite(connection) => SqlxConnection::ping(connection)
                .await
                .map_err(Self::driver_error),
        }
    }

    pub(crate) async fn begin_raw_core(&mut self) -> Result<(), RdbcError> {
        if !self.auto_commit {
            return Err(RdbcError::DriverError(
                "SQLx transaction is already active".to_owned(),
            ));
        }
        match self.connection_mut()? {
            SqlxConnectionBackend::Any(connection) => {
                AnyTransactionManager::begin(connection, None)
                    .await
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::MySql(connection) => {
                MySqlTransactionManager::begin(connection, None)
                    .await
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::PostgreSql(connection) => {
                PgTransactionManager::begin(connection, None)
                    .await
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::Sqlite(connection) => {
                SqliteTransactionManager::begin(connection, None)
                    .await
                    .map_err(Self::driver_error)
            }
        }?;
        self.auto_commit = false;
        Ok(())
    }

    pub(crate) async fn commit_raw_core(&mut self) -> Result<(), RdbcError> {
        match self.connection_mut()? {
            SqlxConnectionBackend::Any(connection) => AnyTransactionManager::commit(connection)
                .await
                .map_err(Self::driver_error),
            SqlxConnectionBackend::MySql(connection) => MySqlTransactionManager::commit(connection)
                .await
                .map_err(Self::driver_error),
            SqlxConnectionBackend::PostgreSql(connection) => {
                PgTransactionManager::commit(connection)
                    .await
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::Sqlite(connection) => {
                SqliteTransactionManager::commit(connection)
                    .await
                    .map_err(Self::driver_error)
            }
        }?;
        self.auto_commit = true;
        Ok(())
    }

    pub(crate) async fn rollback_raw_core(&mut self) -> Result<(), RdbcError> {
        match self.connection_mut()? {
            SqlxConnectionBackend::Any(connection) => AnyTransactionManager::rollback(connection)
                .await
                .map_err(Self::driver_error),
            SqlxConnectionBackend::MySql(connection) => {
                MySqlTransactionManager::rollback(connection)
                    .await
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::PostgreSql(connection) => {
                PgTransactionManager::rollback(connection)
                    .await
                    .map_err(Self::driver_error)
            }
            SqlxConnectionBackend::Sqlite(connection) => {
                SqliteTransactionManager::rollback(connection)
                    .await
                    .map_err(Self::driver_error)
            }
        }?;
        self.auto_commit = true;
        Ok(())
    }

    pub(crate) async fn set_auto_commit_core(&mut self, enabled: bool) -> Result<(), RdbcError> {
        if let Some(actor) = &self.standard_actor {
            return actor.set_auto_commit(enabled).await;
        }
        match (self.auto_commit, enabled) {
            (true, false) => self.begin_raw_core().await,
            (false, true) => self.commit_raw_core().await,
            _ => Ok(()),
        }
    }

    pub(crate) async fn commit_core(&mut self) -> Result<(), RdbcError> {
        if let Some(actor) = &self.standard_actor {
            actor.commit().await
        } else {
            self.commit_raw_core().await
        }
    }

    pub(crate) async fn rollback_core(&mut self) -> Result<(), RdbcError> {
        if let Some(actor) = &self.standard_actor {
            actor.rollback().await
        } else {
            self.rollback_raw_core().await
        }
    }

    pub(crate) async fn execute_control_statement(&mut self, sql: &str) -> Result<(), RdbcError> {
        match self.connection_mut()? {
            SqlxConnectionBackend::Any(connection) => {
                sqlx::query(sql)
                    .execute(connection)
                    .await
                    .map_err(Self::driver_error)?;
            }
            SqlxConnectionBackend::MySql(connection) => {
                // MySQL 的 SAVEPOINT 等控制命令不支持 prepared protocol。
                // 此入口只接收已校验的无绑定控制 SQL，使用原连接的 text protocol。
                connection.execute(sql).await.map_err(Self::driver_error)?;
            }
            SqlxConnectionBackend::PostgreSql(connection) => {
                sqlx::query(sql)
                    .execute(connection)
                    .await
                    .map_err(Self::driver_error)?;
            }
            SqlxConnectionBackend::Sqlite(connection) => {
                sqlx::query(sql)
                    .execute(connection)
                    .await
                    .map_err(Self::driver_error)?;
            }
        }
        Ok(())
    }

    pub(crate) async fn set_read_only_raw_core(
        &mut self,
        read_only: bool,
    ) -> Result<(), RdbcError> {
        if !self.auto_commit {
            return Err(RdbcError::InvalidArgument(
                "read_only cannot change while a transaction is active".to_owned(),
            ));
        }
        self.connection_mut()?;
        let backend = self.backend_key();
        let Some(sql) = read_only_session_sql(backend, read_only) else {
            if read_only {
                return Err(RdbcError::UnsupportedOperation {
                    operation: if backend == "sqlite" {
                        "sqlx_sqlite_read_only_transaction"
                    } else {
                        "sqlx_driver_read_only_transaction"
                    },
                });
            }
            self.read_only = false;
            return Ok(());
        };
        self.execute_control_statement(sql).await?;
        self.read_only = read_only;
        Ok(())
    }

    pub(crate) async fn standard_control_core(&mut self, sql: &str) -> Result<(), RdbcError> {
        if let Some(actor) = &self.standard_actor {
            actor.execute_control_statement(sql).await
        } else {
            self.execute_control_statement(sql).await
        }
    }

    pub(crate) fn next_savepoint_id_core(&mut self) -> u64 {
        if let Some(actor) = &self.standard_actor {
            actor.next_savepoint_id()
        } else {
            self.savepoint_sequence = self.savepoint_sequence.saturating_add(1);
            self.savepoint_sequence
        }
    }

    pub(crate) fn standard_backend_key_core(&self) -> &'static str {
        self.standard_actor
            .as_ref()
            .map_or_else(|| self.backend_key(), |actor| actor.backend_key())
    }

    pub(crate) fn connection_mut(&mut self) -> Result<&mut SqlxConnectionBackend, RdbcError> {
        if self.discarded {
            return Err(RdbcError::ConnectionDiscarded);
        }
        self.connection
            .as_mut()
            .ok_or(RdbcError::ConnectionDiscarded)
    }

    /// 让 SQLite worker 在执行被取消或截止时间到达时自行中断当前 VM。
    /// Tokio future 被取消时，底层 SQLite worker 仍可能继续运行；因此必须把截止时间
    /// 安装到物理连接，而不能只在调用方等待 future 的地方计时。
    pub(crate) async fn install_sqlite_progress_control(
        &mut self,
        deadline: Option<Instant>,
        interrupted: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<(), RdbcError> {
        if let SqlxConnectionBackend::Sqlite(connection) = self.connection_mut()? {
            let mut handle = connection.lock_handle().await.map_err(Self::driver_error)?;
            handle.set_progress_handler(1_000, move || {
                !interrupted.load(std::sync::atomic::Ordering::Acquire)
                    && deadline.is_none_or(|deadline| Instant::now() < deadline)
            });
        }
        Ok(())
    }

    /// 等待 SQLite worker 释放物理句柄，并清除本次执行的中断回调。
    pub(crate) async fn clear_sqlite_progress_deadline(&mut self) -> Result<(), RdbcError> {
        if let SqlxConnectionBackend::Sqlite(connection) = self.connection_mut()? {
            connection
                .lock_handle()
                .await
                .map_err(Self::driver_error)?
                .remove_progress_handler();
        }
        Ok(())
    }

    /// 无法确认 worker 已释放时，禁止将物理连接重新借给池。
    pub(crate) fn discard_after_unconfirmed_interrupt(&mut self) {
        self.discarded = true;
        if let Some(flag) = &self.actor_discarded {
            flag.store(true, Ordering::Release);
        }
    }

    pub(crate) fn backend_key(&self) -> &'static str {
        match self.connection {
            Some(SqlxConnectionBackend::Any(_)) => "any",
            Some(SqlxConnectionBackend::MySql(_)) => "mysql",
            Some(SqlxConnectionBackend::PostgreSql(_)) => "postgresql",
            Some(SqlxConnectionBackend::Sqlite(_)) => "sqlite",
            None => "closed",
        }
    }

    /// SQLite 结果码 → JDBC SQLState 最小映射。
    ///
    /// sqlx-sqlite 的 `code()` 是 SQLite 结果码（扩展码低字节即基础码），
    /// 不是 SQLState；修复前结果码被原样填进 sql_state（state=1555/state=1），
    /// `SqlExceptionKind` 按 SQLState class 的分类对 SQLite 全部落空（9.7-D2）。
    /// - 结果码 19 族（约束冲突）→ `23000`（SQLIntegrityConstraintViolation）；
    /// - 结果码 1 族且消息为语法错误 → `42000`（SQLSyntaxErrorException）；
    /// - 其余结果码保持原值并显式声明：SQLite 通道无 SQLState 语义的部分
    ///   交由上层按消息分类（与缺陷登记建议的最小映射一致）。
    fn sqlite_result_code_to_sql_state(code: i32, message: &str) -> Option<String> {
        let base_code = code & 0xFF;
        if base_code == 19 {
            return Some("23000".to_owned());
        }
        if base_code == 1 && message.to_ascii_lowercase().contains("syntax error") {
            return Some("42000".to_owned());
        }
        None
    }

    pub(crate) fn driver_error(error: sqlx::Error) -> RdbcError {
        match error {
            sqlx::Error::Database(database_error) => {
                let sql_state = database_error.code().map(std::borrow::Cow::into_owned);
                let message = database_error.message().to_string();
                let driver_error = database_error.as_error();
                // 9.7-D1：MySQL vendor error number 只存在于
                // MySqlDatabaseError::number()（code() 是 SQLState）；
                // 修复前 error_code 由 SQLState 数字解析得出（HY000→0、
                // 23000→23000），1062/1064/1205 等 vendor code 恒丢失。
                let vendor_error_code = driver_error
                    .downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
                    .map(|mysql_error| i32::from(mysql_error.number()));
                let (error_code, sql_state) = if let Some(vendor_error_code) = vendor_error_code {
                    (vendor_error_code, sql_state)
                } else if let Some(sqlite_error) =
                    driver_error.downcast_ref::<sqlx::sqlite::SqliteError>()
                {
                    // 9.7-D2：SQLite 结果码保留为 vendor error_code；
                    // sql_state 仅在命中最小映射时替换为标准 SQLState，
                    // 未命中时维持旧行为（结果码原样透传）。
                    let sqlite_code = sqlite_error
                        .code()
                        .and_then(|code| code.parse::<i32>().ok())
                        .unwrap_or_default();
                    let mapped_state = Self::sqlite_result_code_to_sql_state(sqlite_code, &message);
                    (
                        sqlite_code,
                        match mapped_state {
                            Some(state) => Some(state),
                            None => sql_state,
                        },
                    )
                } else {
                    (
                        sql_state
                            .as_deref()
                            .and_then(|code| code.parse::<i32>().ok())
                            .unwrap_or_default(),
                        sql_state,
                    )
                };
                RdbcError::SqlException(Box::new(
                    druid_rdbc::error::SqlException::new(error_code, sql_state, Some(message))
                        .with_class_name("sqlx::error::DatabaseError"),
                ))
            }
            sqlx::Error::Io(error) => RdbcError::SqlException(Box::new(
                druid_rdbc::error::SqlException::new(
                    0,
                    Some("08006".to_owned()),
                    Some(error.to_string()),
                )
                .with_class_name("std::io::Error")
                .recoverable(),
            )),
            sqlx::Error::Tls(error) => RdbcError::SqlException(Box::new(
                druid_rdbc::error::SqlException::new(
                    0,
                    Some("08006".to_owned()),
                    Some(error.to_string()),
                )
                .with_class_name("sqlx::error::TlsError")
                .recoverable(),
            )),
            sqlx::Error::Protocol(message) => RdbcError::SqlException(Box::new(
                druid_rdbc::error::SqlException::new(0, Some("08006".to_owned()), Some(message))
                    .with_class_name("sqlx::error::ProtocolError")
                    .recoverable(),
            )),
            error @ (sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed
            | sqlx::Error::WorkerCrashed) => RdbcError::SqlException(Box::new(
                druid_rdbc::error::SqlException::new(
                    0,
                    Some("08006".to_owned()),
                    Some(error.to_string()),
                )
                .with_class_name("sqlx::Error")
                .recoverable(),
            )),
            error => RdbcError::DriverError(error.to_string()),
        }
    }

    pub(crate) fn bind_any_values(
        sql: &str,
        params: Vec<Value>,
    ) -> Result<sqlx::query::Query<'_, Any, sqlx::any::AnyArguments<'_>>, RdbcError> {
        let mut query = sqlx::query(sql);
        for value in params {
            query = match value {
                Value::Null => query.bind(Option::<String>::None),
                Value::Bool(value) => query.bind(value),
                Value::Int(value) => query.bind(value),
                Value::Float(value) => query.bind(value),
                Value::String(value) => query.bind(value),
                Value::Bytes(value) => query.bind(value),
                Value::Decimal(_) => return Err(any_bind_unsupported("decimal")),
                Value::Date(_) => return Err(any_bind_unsupported("date")),
                Value::Time(_) => return Err(any_bind_unsupported("time")),
                Value::Timestamp(_) => return Err(any_bind_unsupported("timestamp")),
            };
        }
        Ok(query)
    }

    pub(crate) fn bind_sqlite_values(
        sql: &str,
        params: Vec<Value>,
    ) -> sqlx::query::Query<'_, Sqlite, SqliteArguments<'_>> {
        let mut query = sqlx::query(sql);
        for value in params {
            query = match value {
                Value::Null => query.bind(Option::<String>::None),
                Value::Bool(value) => query.bind(value),
                Value::Int(value) => query.bind(value),
                Value::Float(value) => query.bind(value),
                // SQLite 没有 DECIMAL storage class。绑定阶段使用十进制文本，
                // 但 NUMERIC affinity 仍可能在存储时转为 INTEGER/REAL；读取端
                // 必须按真实 runtime storage class 上报，不能伪造 Decimal。
                Value::Decimal(value) => query.bind(value.to_string()),
                Value::Date(value) => query.bind(value),
                Value::Time(value) => query.bind(value),
                Value::Timestamp(value) => query.bind(value),
                Value::String(value) => query.bind(value),
                Value::Bytes(value) => query.bind(value),
            };
        }
        query
    }

    pub(crate) fn bind_mysql_values(
        sql: &str,
        params: Vec<Value>,
    ) -> sqlx::query::Query<'_, MySql, MySqlArguments> {
        let mut query = sqlx::query(sql);
        for value in params {
            query = match value {
                Value::Null => query.bind(Option::<String>::None),
                Value::Bool(value) => query.bind(value),
                Value::Int(value) => query.bind(value),
                Value::Float(value) => query.bind(value),
                Value::Decimal(value) => query.bind(value),
                Value::Date(value) => query.bind(value),
                Value::Time(value) => query.bind(value),
                Value::Timestamp(value) => query.bind(value),
                Value::String(value) => query.bind(value),
                Value::Bytes(value) => query.bind(value),
            };
        }
        query
    }

    pub(crate) fn bind_postgresql_values(
        sql: &str,
        params: Vec<Value>,
    ) -> sqlx::query::Query<'_, Postgres, PgArguments> {
        let mut query = sqlx::query(sql);
        for value in params {
            query = match value {
                Value::Null => query.bind(Option::<String>::None),
                Value::Bool(value) => query.bind(value),
                Value::Int(value) => query.bind(value),
                Value::Float(value) => query.bind(value),
                Value::Decimal(value) => query.bind(value),
                Value::Date(value) => query.bind(value),
                Value::Time(value) => query.bind(value),
                Value::Timestamp(value) => query.bind(value),
                Value::String(value) => query.bind(value),
                Value::Bytes(value) => query.bind(value),
            };
        }
        query
    }

    pub(crate) fn bind_any_prepared_values<'query>(
        statement: &'query sqlx::any::AnyStatement<'query>,
        params: Vec<Value>,
    ) -> Result<sqlx::query::Query<'query, Any, sqlx::any::AnyArguments<'query>>, RdbcError> {
        let mut query = statement.query();
        for value in params {
            query = match value {
                Value::Null => query.bind(Option::<String>::None),
                Value::Bool(value) => query.bind(value),
                Value::Int(value) => query.bind(value),
                Value::Float(value) => query.bind(value),
                Value::String(value) => query.bind(value),
                Value::Bytes(value) => query.bind(value),
                Value::Decimal(_) => return Err(any_bind_unsupported("decimal")),
                Value::Date(_) => return Err(any_bind_unsupported("date")),
                Value::Time(_) => return Err(any_bind_unsupported("time")),
                Value::Timestamp(_) => return Err(any_bind_unsupported("timestamp")),
            };
        }
        Ok(query)
    }

    pub(crate) fn bind_sqlite_prepared_values<'query>(
        statement: &'query sqlx::sqlite::SqliteStatement<'query>,
        params: Vec<Value>,
    ) -> sqlx::query::Query<'query, Sqlite, SqliteArguments<'query>> {
        let mut query = statement.query();
        for value in params {
            query = match value {
                Value::Null => query.bind(Option::<String>::None),
                Value::Bool(value) => query.bind(value),
                Value::Int(value) => query.bind(value),
                Value::Float(value) => query.bind(value),
                Value::Decimal(value) => query.bind(value.to_string()),
                Value::Date(value) => query.bind(value),
                Value::Time(value) => query.bind(value),
                Value::Timestamp(value) => query.bind(value),
                Value::String(value) => query.bind(value),
                Value::Bytes(value) => query.bind(value),
            };
        }
        query
    }

    pub(crate) fn bind_mysql_prepared_values<'query>(
        statement: &'query sqlx::mysql::MySqlStatement<'query>,
        params: Vec<Value>,
    ) -> sqlx::query::Query<'query, MySql, MySqlArguments> {
        let mut query = statement.query();
        for value in params {
            query = match value {
                Value::Null => query.bind(Option::<String>::None),
                Value::Bool(value) => query.bind(value),
                Value::Int(value) => query.bind(value),
                Value::Float(value) => query.bind(value),
                Value::Decimal(value) => query.bind(value),
                Value::Date(value) => query.bind(value),
                Value::Time(value) => query.bind(value),
                Value::Timestamp(value) => query.bind(value),
                Value::String(value) => query.bind(value),
                Value::Bytes(value) => query.bind(value),
            };
        }
        query
    }

    /// 绑定 PostgreSQL 预编译参数：按 **槽位目标类型**（prepare/describe 阶段
    /// 服务端上报的参数类型）选择二进制编码，而不是按参数值自身的 Rust 类型。
    ///
    /// 修复 9.3 矩阵登记的两个生产缺陷（详见 driver-matrix README「真实缺陷」）：
    /// 1. 裸 `SELECT $1`（服务端推断 TEXT 槽位）收到 `Value::Int` 的 int8
    ///    二进制 payload，服务端按 TEXT 解析报 `22021` → TEXT 族槽位改按
    ///    文本编码（与 pgjdbc「未知类型参数走文本协议」同语义）；
    /// 2. `Value::Int(i64)` 按 int8 二进制进入 INTEGER (int4) 槽位报
    ///    `22P03 incorrect binary data format` → 整数槽位按槽位宽度收窄编码。
    ///
    /// 对应 Java 语义：pgjdbc 的 `setInt` 产生 int4、整数槽位宽度由槽位目标
    /// 类型决定；超出槽位宽度的值经服务端 assignment cast 报 22003，这里在
    /// 客户端等价报错（同样不产生数据损坏）。
    ///
    /// 返回绑定完成的 Query；槽位宽度收窄失败（如 5e9 → int4）返回诚实错误。
    pub(crate) fn bind_postgresql_prepared_values<'query>(
        statement: &'query sqlx::postgres::PgStatement<'query>,
        params: Vec<Value>,
    ) -> Result<sqlx::query::Query<'query, Postgres, PgArguments>, RdbcError> {
        // 服务端在 prepare/describe 阶段上报的参数槽位类型列表；binary 绑定
        // 协议不做服务端转换，payload 必须与槽位声明的类型逐位匹配。
        let slot_types = match statement.parameters() {
            Some(sqlx::Either::Left(types)) => Some(types),
            // 只有参数个数、没有类型明细（理论上的服务端退化情况）时退回
            // 值自身编码，行为与修复前的既有回归基线一致。
            _ => None,
        };
        let mut query = statement.query();
        for (index, value) in params.into_iter().enumerate() {
            let slot = slot_types.and_then(|types| types.get(index));
            query = Self::bind_postgresql_slot_value(query, pg_slot_class(slot), value, index + 1)?;
        }
        Ok(query)
    }

    /// 按 PostgreSQL 槽位目标类型编码单个参数。
    ///
    /// - 整数槽位：按槽位宽度收窄并做范围检查（超宽报错，等价 pgjdbc 经
    ///   服务端 assignment cast 报 22003 的诚实语义，绝不静默截断）；
    /// - 浮点/NUMERIC 槽位：按槽位类型转换（binary 协议无服务端转换，错误
    ///   宽度会静默破坏位模式，比报错更危险）；
    /// - TEXT 族槽位：文本编码（binary 格式下 TEXT payload 即 UTF-8 字节，
    ///   服务端输入函数完成完整解析与范围检查，覆盖裸参数推断出的 TEXT）；
    /// - 其余槽位（DATE/TIME/TIMESTAMP/BYTEA 等）：保持值自身编码，值类型
    ///   与槽位一一对应，是既有回归基线。
    fn bind_postgresql_slot_value(
        query: sqlx::query::Query<'_, Postgres, PgArguments>,
        slot: PgSlotClass,
        value: Value,
        index: usize,
    ) -> Result<sqlx::query::Query<'_, Postgres, PgArguments>, RdbcError> {
        Ok(match (slot, value) {
            // NULL 与槽位无关（binary 格式零长度 payload，任何槽位通用）。
            (_, Value::Null) => query.bind(Option::<String>::None),
            (PgSlotClass::Int2, ref value) => {
                let wide = postgresql_int_slot_value(value, index, "SMALLINT (int2)")?;
                let narrow = i16::try_from(wide).map_err(|_| {
                    Self::postgresql_slot_range_error(index, wide, "SMALLINT (int2)")
                })?;
                query.bind(narrow)
            }
            (PgSlotClass::Int4, ref value) => {
                let wide = postgresql_int_slot_value(value, index, "INTEGER (int4)")?;
                let narrow = i32::try_from(wide).map_err(|_| {
                    Self::postgresql_slot_range_error(index, wide, "INTEGER (int4)")
                })?;
                query.bind(narrow)
            }
            (PgSlotClass::Int8, ref value) => {
                query.bind(postgresql_int_slot_value(value, index, "BIGINT (int8)")?)
            }
            (PgSlotClass::Float4, ref value) => {
                query.bind(postgresql_float_slot_value(value, index, "REAL (float4)")? as f32)
            }
            (PgSlotClass::Float8, ref value) => query.bind(postgresql_float_slot_value(
                value,
                index,
                "DOUBLE PRECISION (float8)",
            )?),
            (PgSlotClass::Numeric, ref value) => {
                query.bind(postgresql_numeric_slot_value(value, index)?)
            }
            (PgSlotClass::Bool, ref value) => query.bind(postgresql_bool_slot_value(value, index)?),
            (PgSlotClass::Text, ref value) => query.bind(pg_text_payload(value)),
            // 其余槽位保持值自身编码（既有行为；值类型与槽位天然匹配）。
            (_, Value::Bool(v)) => query.bind(v),
            (_, Value::Int(v)) => query.bind(v),
            (_, Value::Float(v)) => query.bind(v),
            (_, Value::Decimal(v)) => query.bind(v),
            (_, Value::Date(v)) => query.bind(v),
            (_, Value::Time(v)) => query.bind(v),
            (_, Value::Timestamp(v)) => query.bind(v),
            (_, Value::String(v)) => query.bind(v),
            (_, Value::Bytes(v)) => query.bind(v),
        })
    }

    /// 整数槽位超宽的诚实错误（等价 pgjdbc 经服务端 assignment cast 的
    /// 22003 out of range；禁止静默截断或位模式损坏）。
    fn postgresql_slot_range_error(index: usize, value: i64, slot: &'static str) -> RdbcError {
        RdbcError::DriverError(format!(
            "parameter {index} value {value} out of range for PostgreSQL {slot} slot"
        ))
    }

    pub(crate) fn decode_any_row(row: AnyRow) -> Result<Row, RdbcError> {
        let mut values = Vec::with_capacity(row.columns().len());
        for (index, column) in row.columns().iter().enumerate() {
            let raw = row.try_get_raw(index).map_err(Self::driver_error)?;
            if raw.is_null() {
                values.push(Value::Null);
                continue;
            }

            let value = match column.type_info().kind() {
                AnyTypeInfoKind::Null => Value::Null,
                AnyTypeInfoKind::Bool => {
                    Value::Bool(row.try_get(index).map_err(Self::driver_error)?)
                }
                AnyTypeInfoKind::SmallInt => {
                    let value: i16 = row.try_get(index).map_err(Self::driver_error)?;
                    Value::Int(i64::from(value))
                }
                AnyTypeInfoKind::Integer => {
                    let value: i32 = row.try_get(index).map_err(Self::driver_error)?;
                    Value::Int(i64::from(value))
                }
                AnyTypeInfoKind::BigInt => {
                    Value::Int(row.try_get(index).map_err(Self::driver_error)?)
                }
                AnyTypeInfoKind::Real => {
                    let value: f32 = row.try_get(index).map_err(Self::driver_error)?;
                    Value::Float(f64::from(value))
                }
                AnyTypeInfoKind::Double => {
                    Value::Float(row.try_get(index).map_err(Self::driver_error)?)
                }
                AnyTypeInfoKind::Text => {
                    Value::String(row.try_get(index).map_err(Self::driver_error)?)
                }
                AnyTypeInfoKind::Blob => {
                    Value::Bytes(row.try_get(index).map_err(Self::driver_error)?)
                }
            };
            values.push(value);
        }
        Ok(Row::new(values))
    }
}

/// PostgreSQL 参数槽位（服务端推断/声明的目标类型）的绑定类别。
///
/// 修复 9.3 矩阵登记缺陷的配套分类：binary 绑定协议不做服务端转换，
/// payload 必须按槽位声明的类型编码（int4 槽位编 int4），不能按参数值
/// 自身的 Rust 类型宽度（i64 → int8）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PgSlotClass {
    /// int2 (SMALLINT/SMALLSERIAL)。
    Int2,
    /// int4 (INTEGER/SERIAL)。
    Int4,
    /// int8 (BIGINT/BIGSERIAL)。
    Int8,
    /// float4 (REAL)。
    Float4,
    /// float8 (DOUBLE PRECISION)。
    Float8,
    /// numeric (NUMERIC/DECIMAL)。
    Numeric,
    /// bool。
    Bool,
    /// 文本族（TEXT/VARCHAR/CHAR/BPCHAR/NAME/UNKNOWN）：binary 格式下
    /// TEXT payload 即 UTF-8 字节，服务端输入函数完成完整解析；裸参数
    /// （如 `SELECT $1`）会被服务端推断为该类别。
    Text,
    /// 其他槽位（DATE/TIME/TIMESTAMP/BYTEA/自定义等）：保持值自身编码。
    Other,
}

/// 把服务端上报的槽位类型名映射为绑定类别（大小写不敏感，含 SQL 别名）。
///
/// 类型名来自 `PgStatement::parameters()`（prepare/describe 的
/// ParameterDescription 经 sqlx 解析后的 `PgTypeInfo` 名）。
fn pg_slot_class(slot_type: Option<&sqlx::postgres::PgTypeInfo>) -> PgSlotClass {
    let Some(type_info) = slot_type else {
        return PgSlotClass::Other;
    };
    let name = type_info.name().to_ascii_uppercase();
    match name.as_str() {
        "INT2" | "SMALLINT" | "SMALLSERIAL" => PgSlotClass::Int2,
        "INT4" | "INTEGER" | "INT" | "SERIAL" => PgSlotClass::Int4,
        "INT8" | "BIGINT" | "BIGSERIAL" => PgSlotClass::Int8,
        "FLOAT4" | "REAL" => PgSlotClass::Float4,
        "FLOAT8" | "DOUBLE PRECISION" | "DOUBLE" => PgSlotClass::Float8,
        "NUMERIC" | "DECIMAL" => PgSlotClass::Numeric,
        "BOOL" | "BOOLEAN" => PgSlotClass::Bool,
        "TEXT" | "VARCHAR" | "CHARACTER VARYING" | "CHAR" | "BPCHAR" | "NAME" | "UNKNOWN" => {
            PgSlotClass::Text
        }
        _ => PgSlotClass::Other,
    }
}

/// 把标量值渲染为 PostgreSQL 文本输入（TEXT 族槽位用）。
///
/// 修复缺陷 1：裸 `SELECT $1` 被 PG 推断为 TEXT 槽位，`Value::Int` 的
/// int8 二进制 payload 曾被按 TEXT 解析报 22021；文本编码与 pgjdbc 的
/// 「未知类型参数走文本协议」语义一致（`getObject` 读回 String）。
/// 各类型的 Display 形态均为 PG 输入函数接受的标准文本（时间戳空格分隔、
/// 布尔 true/false、NaN/inf 均被 float8in 接受）。
fn pg_text_payload(value: &Value) -> String {
    match value {
        Value::Int(v) => v.to_string(),
        Value::Float(v) => v.to_string(),
        Value::Bool(v) => v.to_string(),
        Value::Decimal(v) => v.to_string(),
        Value::Date(v) => v.to_string(),
        Value::Time(v) => v.to_string(),
        Value::Timestamp(v) => v.to_string(),
        Value::String(v) => v.clone(),
        // 二进制值进 TEXT 槽位是病态用法（pgjdbc 的 setObject(byte[]) 同样
        // 只能按文本尽力而为）；非法 UTF-8 按替换字符处理并如实进入服务端。
        Value::Bytes(v) => String::from_utf8_lossy(v).into_owned(),
        // Null 在槽位编码分支已前置处理，不会到达这里。
        Value::Null => String::new(),
    }
}

/// 槽位内值不可编码的诚实错误（对应 text 协议下服务端输入函数会拒绝的
/// 22P02/22P07 类语义，这里在客户端如实报错而不是损坏位模式）。
fn postgresql_slot_encode_error(index: usize, value: &Value, slot: &str) -> RdbcError {
    RdbcError::DriverError(format!(
        "parameter {index} value {value:?} is not encodable for PostgreSQL {slot} slot"
    ))
}

/// 把参数值规约为整数槽位（int2/int4/int8）可编码的 i64。
///
/// JDBC 对照：数值/字符串/布尔参数进整数列时由服务端输入函数或 assignment
/// cast 完成转换与范围检查；binary 协议无服务端转换，客户端等价转换并
/// 在不可转换时诚实报错。`Value::Float` 的 `as` 转换饱和截断，对应服务端
/// 截断语义；Null 已在槽位编码前置分支处理。
fn postgresql_int_slot_value(value: &Value, index: usize, slot: &str) -> Result<i64, RdbcError> {
    match value {
        Value::Int(v) => Ok(*v),
        Value::Float(v) => Ok(*v as i64),
        Value::Bool(v) => Ok(i64::from(*v)),
        Value::Decimal(v) => v
            .to_string()
            .parse::<i64>()
            .map_err(|_| postgresql_slot_encode_error(index, value, slot)),
        Value::String(v) => v
            .trim()
            .parse::<i64>()
            .map_err(|_| postgresql_slot_encode_error(index, value, slot)),
        _ => Err(postgresql_slot_encode_error(index, value, slot)),
    }
}

/// 把参数值规约为浮点槽位（float4/float8）可编码的 f64。
///
/// NaN/无穷大的文本形态（"NaN"/"inf"）与 PG float8in 接受的输入一致；
/// `Value::Float` 直接透传不损失精度。
fn postgresql_float_slot_value(value: &Value, index: usize, slot: &str) -> Result<f64, RdbcError> {
    match value {
        Value::Float(v) => Ok(*v),
        Value::Int(v) => Ok(*v as f64),
        Value::Bool(v) => Ok(f64::from(u8::from(*v))),
        Value::Decimal(v) => v
            .to_string()
            .parse::<f64>()
            .map_err(|_| postgresql_slot_encode_error(index, value, slot)),
        Value::String(v) => v
            .trim()
            .parse::<f64>()
            .map_err(|_| postgresql_slot_encode_error(index, value, slot)),
        _ => Err(postgresql_slot_encode_error(index, value, slot)),
    }
}

/// 把参数值规约为 NUMERIC 槽位可编码的 BigDecimal。
///
/// NaN/无穷大没有有限十进制表示，NUMERIC 槽位诚实报错而不是静默丢弃精度。
fn postgresql_numeric_slot_value(value: &Value, index: usize) -> Result<BigDecimal, RdbcError> {
    let slot = "NUMERIC";
    match value {
        Value::Decimal(v) => Ok(v.clone()),
        Value::Int(v) => Ok(BigDecimal::from(*v)),
        Value::Float(v) => {
            BigDecimal::from_f64(*v).ok_or_else(|| postgresql_slot_encode_error(index, value, slot))
        }
        Value::Bool(v) => Ok(BigDecimal::from(i64::from(*v))),
        Value::String(v) => v
            .trim()
            .parse::<BigDecimal>()
            .map_err(|_| postgresql_slot_encode_error(index, value, slot)),
        _ => Err(postgresql_slot_encode_error(index, value, slot)),
    }
}

/// 把参数值规约为 BOOL 槽位可编码的布尔。
///
/// 文本接受集与 PG boolin 一致（true/false/t/f/yes/no/on/off/1/0，
/// 大小写不敏感）；JDBC 对照：setObject 进布尔列由服务端类型转换完成，
/// binary 协议下客户端等价转换。
fn postgresql_bool_slot_value(value: &Value, index: usize) -> Result<bool, RdbcError> {
    let slot = "BOOL";
    match value {
        Value::Bool(v) => Ok(*v),
        Value::Int(v) => Ok(*v != 0),
        Value::Float(v) => Ok(*v != 0.0),
        Value::Decimal(v) => Ok(!v.is_zero()),
        Value::String(v) => match v.trim().to_ascii_lowercase().as_str() {
            "true" | "t" | "yes" | "on" | "1" => Ok(true),
            "false" | "f" | "no" | "off" | "0" => Ok(false),
            _ => Err(postgresql_slot_encode_error(index, value, slot)),
        },
        _ => Err(postgresql_slot_encode_error(index, value, slot)),
    }
}
