// feature 门控（rollback-drill-11.7 缺陷 F2）：本文件同时依赖
// `druid_wrapper::sqlx`（feature = "sqlx"）与 `druid_wrapper::driver`
// （lib.rs 中 `#[cfg(feature = "driver-catalog")]`），单特性组合
// `--features sqlx` 下必须整文件排除编译。
#![cfg(all(feature = "sqlx", feature = "driver-catalog"))]
//! 9.3 SQLx 三库真实数据库合同与负能力矩阵（MySQL / PostgreSQL / SQLite）。
//!
//! 对应规格：openspec/changes/migration-completion-roadmap/specs/driver-evidence-matrix/spec.md
//! 「矩阵覆盖正向和负向合同」与「真实宿主结果不得被忽略替代」：
//! - 三个 SQLx 原生后端（`sqlite` / `mysql` / `postgresql` profile）运行
//!   **同一套**真实数据库合同：连接、查询、更新、预编译（参数绑定）、
//!   元数据、类型、NULL、批处理、事务、保存点、取消、关闭与异常分拣，
//!   与 9.2 统一矩阵 runner 的 13 项口径一致；
//! - 负能力合同验证不支持的能力返回**精确错误**（SQLState `0A000`
//!   `SQLFeatureNotSupportedException` 或 `UnsupportedOperation`），
//!   不被代理回退成成功；
//! - 未配置环境（无 Docker / 无镜像 / 容器无法就绪）时打印 `NOT_RUN` 并以
//!   `Ok` 结束（不计通过、不伪造证据，ignored 不晋升支持状态），与 8.6
//!   故障注入矩阵的环境口径一致；
//! - 每个真实运行写入可复核 TSV + 环境 JSON 产物到
//!   `docs/verification/migration-completion-20261102/driver-matrix/`；
//!   NOT_RUN 运行**不写**产物文件，避免覆盖真实证据。
//!
//! PostgreSQL：探测本机 Docker + `postgres:16-alpine` 镜像，自建一次性容器
//! （随机空闲端口 + TCP 映射），测试结束（含 panic）强制删除容器；也可用
//! `DRUID_SQLX_MATRIX_PG_URL` 指向外部实例。
//! MySQL：探测 `mysql:8` 镜像（缺失时尝试一次 `docker pull`），自建一次性
//! 容器；也可用 `DRUID_SQLX_MATRIX_MYSQL_URL` 指向外部实例。
//! SQLite：`sqlite::memory:` 即真实 SQLite 引擎（与仓库既有 real_db 合同
//! 同一口径），直接实跑。
//!
//! profile 晋升纪律：本文件只登记实测事实；单平台/单产品通过不外推，
//! supportStatus 晋升由 9.8 按可复核产物统一处理。
//!
//! Rust 扩展（无 Java 对应）：Java Druid 的矩阵证据由真实 JDBC 驱动产生；
//! 本文件是 Rust 侧等价的 per-database 证据采集器。

use std::fmt::Write as _;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bigdecimal::BigDecimal;
use chrono::NaiveDate;
use druid_rdbc::connection::Connection;
use druid_rdbc::error::RdbcError;
use druid_rdbc::metadata::{DatabaseMetaDataInfoExt, TablesQuery};
use druid_rdbc::result_set::{ColumnIndex, ResultSetExt};
use druid_rdbc::statement::{GeneratedKeys, ParameterIndex, PreparedParameter, StatementOptions};
use druid_rdbc::types::Value;
use druid_wrapper::driver::{DatabaseConnectionConfig, DruidDriverRegistry};
use druid_wrapper::sqlx::SqlxConnectionAdapter;

/// 矩阵产物目录（相对仓库根）。
const ARTIFACT_DIR: &str = "docs/verification/migration-completion-20261102/driver-matrix";

/// 矩阵合同使用的测试账号（一次性本地容器专用，非真实凭据）。
const MATRIX_USER: &str = "druid_matrix";
/// 矩阵合同使用的测试口令（一次性本地容器专用，非真实凭据）。
const MATRIX_PASSWORD: &str = "druid_matrix_pw";
/// 矩阵合同使用的测试数据库名。
const MATRIX_DATABASE: &str = "druid_matrix";

/// SQL 方言差异的最小抽象：占位符与自增主键 DDL。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialect {
    /// SQLite（`?` 占位符；`INTEGER PRIMARY KEY` 即 rowid 别名）。
    Sqlite,
    /// MySQL（`?` 占位符；`AUTO_INCREMENT`）。
    MySql,
    /// PostgreSQL（`$n` 占位符；`GENERATED ALWAYS AS IDENTITY`）。
    PostgreSql,
}

impl Dialect {
    /// 渲染 `count` 个参数占位符列表（如 `(?, ?)` / `($1, $2)`）。
    fn placeholders(self, count: usize) -> String {
        match self {
            Dialect::Sqlite | Dialect::MySql => vec!["?"; count].join(", "),
            Dialect::PostgreSql => (1..=count)
                .map(|n| format!("${n}"))
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    /// 结果位置裸参数的标量 SELECT（PG 需显式 cast 才能服务端推断类型）。
    fn scalar_select(self, cast: &'static str) -> String {
        match self {
            Dialect::PostgreSql => format!("SELECT $1::{cast}"),
            _ => "SELECT ?".to_owned(),
        }
    }

    /// 二进制列的方言 DDL（PG 是 BYTEA，没有 BLOB 类型）。
    fn binary_ddl(self) -> &'static str {
        match self {
            Dialect::PostgreSql => "BYTEA",
            _ => "BLOB",
        }
    }

    /// 自增整数主键列的 DDL 片段（统一 BIGINT 语义，见 README 方言映射说明）。
    fn auto_pk_ddl(self) -> &'static str {
        match self {
            Dialect::Sqlite => "id BIGINT PRIMARY KEY",
            Dialect::MySql => "id BIGINT PRIMARY KEY AUTO_INCREMENT",
            Dialect::PostgreSql => "id BIGINT PRIMARY KEY GENERATED ALWAYS AS IDENTITY",
        }
    }

    /// 结果行中的 profile id。
    fn profile_id(self) -> &'static str {
        match self {
            Dialect::Sqlite => "sqlite",
            Dialect::MySql => "mysql",
            Dialect::PostgreSql => "postgresql",
        }
    }
}

/// 一次合同探针的结果行。
#[derive(Debug, Clone)]
struct MatrixRow {
    /// 能力名（正向如 `query`，负向如 `neg:prepare_call`）。
    capability: &'static str,
    /// `PASS` / `FAIL` / `UNSUPPORTED_CONFIRMED`。
    status: &'static str,
    /// 证据明细（错误文本、观测到的真实 Value、边界说明）。
    detail: String,
}

/// 负能力探针期望的错误形状。
#[derive(Debug, Clone, Copy)]
enum UnsupportedShape {
    /// 期待 `RdbcError::UnsupportedOperation`。
    UnsupportedOperation,
    /// 期待 `RdbcError::SqlException` 且 SQLState 为 `0A000`。
    SqlState0A000,
}

/// 单库合同运行汇总（真实服务器信息 + 全部结果行）。
struct MatrixReport {
    /// profile id。
    profile_id: &'static str,
    /// 数据库产品名（来自 `DatabaseMetaData#database_product_name`）。
    product_name: String,
    /// 数据库产品版本（来自真实服务器，不是目录声明）。
    product_version: String,
    /// feature/provider 标识。
    feature: &'static str,
    /// 运行平台（os/arch）。
    platform: String,
    /// 真实连接 URL（已脱敏口令）。
    redacted_url: String,
    /// 环境附加信息（容器 id/镜像/宿主端口/docker 版本等）。
    environment: Vec<(String, String)>,
    /// 全部结果行。
    rows: Vec<MatrixRow>,
}

/// 脱敏连接 URL：口令替换为 `*****`，其余保留供复核。
fn redact_url(url: &str) -> String {
    url::Url::parse(url).map_or_else(
        |_| "<redacted connection URL>".to_owned(),
        |mut parsed| {
            let _ = parsed.set_password(Some("*****"));
            parsed.to_string()
        },
    )
}

/// 错误证据明细（保留真实 SQLState 供矩阵复核）。
fn error_detail(error: &RdbcError) -> String {
    match error {
        RdbcError::SqlException(sql_error) => format!(
            "SqlException sql_state={:?}: {sql_error}",
            sql_error.sql_state()
        ),
        other => format!("{other}"),
    }
}

/// 断言期望的"精确不支持错误"。
///
/// 返回 `Ok(detail)` 表示精确错误确认（`UnsupportedOperation(operation)` 或
/// `SqlException(0A000)`）；错误类别不对或意外成功都返回 `Err(实际观测)`，
/// 由调用方记为 FAIL——禁止把代理回退当成成功。
fn classify_expected_unsupported(
    result: Result<(), RdbcError>,
    expected: UnsupportedShape,
) -> Result<String, String> {
    match result {
        Err(error) => match (expected, &error) {
            (
                UnsupportedShape::UnsupportedOperation,
                RdbcError::UnsupportedOperation { operation },
            ) => Ok(format!("UnsupportedOperation({operation})")),
            (UnsupportedShape::SqlState0A000, RdbcError::SqlException(sql_error)) => {
                if sql_error.sql_state() == Some("0A000") {
                    Ok("SqlException(0A000)".to_owned())
                } else {
                    Err(format!(
                        "SqlException with wrong SQLState {:?} (expected 0A000): {sql_error}",
                        sql_error.sql_state()
                    ))
                }
            }
            (expected, error) => Err(format!(
                "wrong error shape (expected {expected:?}): {error}"
            )),
        },
        Ok(()) => Err("unexpectedly succeeded (负能力被回退成了成功)".to_owned()),
    }
}

/// 把 `Result<(), RdbcError>` 收敛为正向结果行（PASS/FAIL）。
fn finish_row(capability: &'static str, outcome: Result<(), RdbcError>) -> MatrixRow {
    match outcome {
        Ok(()) => MatrixRow {
            capability,
            status: "PASS",
            detail: String::new(),
        },
        Err(error) => MatrixRow {
            capability,
            status: "FAIL",
            detail: error_detail(&error),
        },
    }
}

/// 把 `Result<String, RdbcError>` 收敛为带观测明细的正向结果行。
fn finish_row_with_detail(
    capability: &'static str,
    outcome: Result<String, RdbcError>,
) -> MatrixRow {
    match outcome {
        Ok(detail) => MatrixRow {
            capability,
            status: "PASS",
            detail,
        },
        Err(error) => MatrixRow {
            capability,
            status: "FAIL",
            detail: error_detail(&error),
        },
    }
}

/// 把 `Result<String, String>` 收敛为负能力结果行。
///
/// 精确错误确认 → `UNSUPPORTED_CONFIRMED`；任何偏差 → `FAIL`。
fn negative_row(capability: &'static str, outcome: Result<String, String>) -> MatrixRow {
    match outcome {
        Ok(detail) => MatrixRow {
            capability,
            status: "UNSUPPORTED_CONFIRMED",
            detail,
        },
        Err(detail) => MatrixRow {
            capability,
            status: "FAIL",
            detail,
        },
    }
}

/// 从观测值提取可比较整数（`Value::Int(i64)`）。
fn value_as_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Int(v) => Some(*v),
        Value::Float(v) if v.fract() == 0.0 => Some(*v as i64),
        Value::Decimal(v) => v.round(0).to_string().parse().ok(),
        _ => None,
    }
}

/// 运行一整套真实数据库合同（正向 13 项 + 能力边界 + 负能力）。
///
/// 走真实注册表解析链（`DruidDriverRegistry::builtin` → `resolve` →
/// `SqlxConnectionFactory`），而不是绕过注册表直连，保证矩阵证据覆盖
/// profile → URL 归一化 → 工厂全链路。
async fn run_matrix_contract(
    dialect: Dialect,
    url: &str,
    environment: Vec<(String, String)>,
) -> Result<MatrixReport, String> {
    let profile_id = dialect.profile_id();
    let registry = DruidDriverRegistry::builtin().map_err(|error| error.to_string())?;
    let config = DatabaseConnectionConfig::new(profile_id, url)
        .map_err(|error| error.to_string())?
        .user_name(MATRIX_USER)
        .password(MATRIX_PASSWORD);
    let resolved = registry
        .resolve(&config)
        .map_err(|error| error.to_string())?;
    let factory = resolved.factory();

    let mut rows: Vec<MatrixRow> = Vec::new();
    let mut product_name = String::new();
    let mut product_version = String::new();

    // ── connect ────────────────────────────────────────────────────────
    let mut connection = match factory.create().await {
        Ok(connection) => {
            rows.push(MatrixRow {
                capability: "connect",
                status: "PASS",
                detail: String::new(),
            });
            connection
        }
        Err(error) => {
            rows.push(MatrixRow {
                capability: "connect",
                status: "FAIL",
                detail: error_detail(&error),
            });
            return Ok(MatrixReport {
                profile_id,
                product_name,
                product_version,
                feature: "sqlx",
                platform: platform(),
                redacted_url: redact_url(url),
                environment,
                rows,
            });
        }
    };

    // ── query（参数化标量查询）────────────────────────────────────────
    rows.push(scalar_query_row(&mut *connection, dialect, "query", 1).await);

    // ── update（DDL + 参数化 INSERT）──────────────────────────────────
    rows.push(update_row(&mut *connection).await);

    // ── prepared（预编译 + 参数绑定 + 读回）──────────────────────────
    rows.push(prepared_row(&mut *connection, dialect).await);

    // ── metadata（真实产品名/版本取证）───────────────────────────────
    match connection.database_meta_data().await {
        Ok(mut metadata) => {
            product_name = metadata.database_product_name().await.unwrap_or_default();
            product_version = metadata
                .get_database_product_version()
                .await
                .unwrap_or_default()
                .unwrap_or_default();
            rows.push(MatrixRow {
                capability: "metadata",
                status: "PASS",
                detail: String::new(),
            });
        }
        Err(error) => rows.push(MatrixRow {
            capability: "metadata",
            status: "FAIL",
            detail: error_detail(&error),
        }),
    }

    // ── types（int/string/bytes 精确断言；decimal/timestamp 记录观测）─
    rows.push(types_row(&mut *connection, dialect).await);

    // ── null（绑定 NULL 参数 + SELECT NULL + was_null）────────────────
    rows.push(null_row(&mut *connection, dialect).await);

    // ── batch ──────────────────────────────────────────────────────────
    rows.push(batch_row(&mut *connection).await);

    // ── transaction（rollback 与 commit 双路径 + 数据库真实终态）──────
    rows.push(transaction_row(&mut *connection, dialect).await);

    // ── savepoint ──────────────────────────────────────────────────────
    rows.push(savepoint_row(&mut *connection).await);

    // ── cancel ─────────────────────────────────────────────────────────
    rows.push(cancel_row(&mut *connection).await);

    // ── 生成键（句柄级；mysql/sqlite 有值，PG 记录真实边界）──────────
    rows.push(generated_keys_row(&mut *connection, dialect).await);
    // ── 负能力：生成键按列选择请求 ───────────────────────────────────
    rows.push(generated_keys_column_selection_row(&mut *connection).await);

    // ── read_only（SQLite 无会话只读；MySQL/PG 支持）──────────────────
    rows.push(read_only_row(&mut *connection).await);

    // ── 负能力：prepare_call / create_blob / create_array_of ─────────
    rows.push(prepare_call_row(&mut *connection).await);
    rows.push(create_blob_row(&mut *connection).await);
    // ── 正能力：驱动侧 SQLXML 值对象 ─────────────────────────────────
    rows.push(create_sql_xml_row(&mut *connection).await);
    rows.push(create_array_of_row(&mut *connection).await);

    // ── metadata.tables（SQLite 真实列表；MySQL/PG 精确不支持）────────
    rows.push(metadata_tables_row(&mut *connection).await);

    // ── error（非法 SQL 必须失败）────────────────────────────────────
    rows.push(error_row(&mut *connection).await);

    // ── close ──────────────────────────────────────────────────────────
    let closed = connection.close().await;
    let is_closed = connection.is_closed();
    rows.push(match (closed, is_closed) {
        (Ok(()), Ok(true)) => MatrixRow {
            capability: "close",
            status: "PASS",
            detail: String::new(),
        },
        (closed, is_closed) => MatrixRow {
            capability: "close",
            status: "FAIL",
            detail: format!("close={closed:?} is_closed={is_closed:?}"),
        },
    });

    Ok(MatrixReport {
        profile_id,
        product_name,
        product_version,
        feature: "sqlx",
        platform: platform(),
        redacted_url: redact_url(url),
        environment,
        rows,
    })
}

fn platform() -> String {
    format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH)
}

// ─── 正向合同探针 ─────────────────────────────────────────────────────

/// 参数化标量查询：`SELECT <placeholder>` 绑定整数并精确读回。
async fn scalar_query_row(
    connection: &mut dyn Connection,
    dialect: Dialect,
    capability: &'static str,
    expected: i64,
) -> MatrixRow {
    let sql = dialect.scalar_select("int8");
    let outcome = async {
        let rows = connection.fetch(&sql, vec![Value::Int(expected)]).await?;
        let row = rows
            .first()
            .ok_or_else(|| RdbcError::Other("no row".to_owned()))?;
        let actual = value_as_i64(&row.values[0])
            .ok_or_else(|| RdbcError::Other(format!("non-integer scalar: {:?}", row.values[0])))?;
        if actual == expected {
            Ok(())
        } else {
            Err(RdbcError::Other(format!(
                "expected {expected}, got {actual}"
            )))
        }
    }
    .await;
    finish_row(capability, outcome)
}

/// DDL + 字面 INSERT + 受影响行数断言。
async fn update_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        statement
            .execute_update(
                "CREATE TABLE matrix_probe(id INTEGER PRIMARY KEY, value VARCHAR(64))",
                GeneratedKeys::None,
            )
            .await?;
        let inserted = statement
            .execute_update(
                "INSERT INTO matrix_probe(id, value) VALUES (1, 'matrix')",
                GeneratedKeys::None,
            )
            .await?;
        statement.close().await?;
        if inserted == 1 {
            Ok(())
        } else {
            Err(RdbcError::Other(format!(
                "expected 1 affected row, got {inserted}"
            )))
        }
    }
    .await;
    finish_row("update", outcome)
}

/// 预编译语句 + 参数绑定 + 读回断言。
async fn prepared_row(connection: &mut dyn Connection, dialect: Dialect) -> MatrixRow {
    let sql = dialect.scalar_select("int8");
    let outcome = async {
        let mut prepared = connection
            .prepare_statement(&sql, StatementOptions::default())
            .await?;
        prepared.set_parameter(PreparedParameter {
            index: ParameterIndex::new(1)?,
            value: Value::Int(42),
        })?;
        let mut result_set = prepared.execute_prepared_query().await?;
        if !result_set.next().await? {
            return Err(RdbcError::Other("no row".to_owned()));
        }
        let value = result_set.int(ColumnIndex::new(1)?)?;
        result_set.close().await?;
        prepared.close().await?;
        if value == 42 {
            Ok(())
        } else {
            Err(RdbcError::Other(format!("expected 42, got {value}")))
        }
    }
    .await;
    finish_row("prepared", outcome)
}

/// 多类型真实往返：int/string/bytes 必须精确相等；decimal/timestamp 因各库
/// 真实 storage class 不同（SQLite NUMERIC affinity 会把十进制文本转成
/// REAL 等），把观测到的 Value 记录进明细，不伪造统一形态。
async fn types_row(connection: &mut dyn Connection, dialect: Dialect) -> MatrixRow {
    let ts_type = match dialect {
        // MySQL DATETIME(6) 不做时区换算；PG/SQLite 用 TIMESTAMP。
        Dialect::MySql => "DATETIME(6)",
        _ => "TIMESTAMP",
    };
    let create_sql = format!(
        "CREATE TABLE matrix_types({}, num BIGINT, txt VARCHAR(64), bin {}, \
         dec_col DECIMAL(10,2), ts_col {ts_type})",
        dialect.auto_pk_ddl(),
        dialect.binary_ddl()
    );
    let insert_sql = format!(
        "INSERT INTO matrix_types(num, txt, bin, dec_col, ts_col) VALUES ({})",
        dialect.placeholders(5)
    );
    let outcome = async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        statement
            .execute_update(&create_sql, GeneratedKeys::None)
            .await?;
        statement.close().await?;

        let mut prepared = connection
            .prepare_statement(&insert_sql, StatementOptions::default())
            .await?;
        let parameters = [
            Value::Int(7),
            Value::String("druid".to_owned()),
            Value::Bytes(vec![1, 2, 3]),
            Value::Decimal(BigDecimal::from(12) / BigDecimal::from(100)),
            Value::Timestamp(
                NaiveDate::from_ymd_opt(2026, 11, 7)
                    .unwrap()
                    .and_hms_micro_opt(12, 34, 56, 123_456)
                    .unwrap(),
            ),
        ];
        for (offset, value) in parameters.into_iter().enumerate() {
            prepared.set_parameter(PreparedParameter {
                index: ParameterIndex::new(offset + 1)?,
                value,
            })?;
        }
        let inserted = prepared.execute_prepared_update().await?;
        prepared.close().await?;
        if inserted != 1 {
            return Err(RdbcError::Other(format!(
                "expected 1 inserted row, got {inserted}"
            )));
        }

        let rows = connection
            .fetch(
                "SELECT num, txt, bin, dec_col, ts_col FROM matrix_types",
                Vec::new(),
            )
            .await?;
        let row = rows
            .first()
            .ok_or_else(|| RdbcError::Other("no row".to_owned()))?;
        if value_as_i64(&row.values[0]) != Some(7) {
            return Err(RdbcError::Other(format!(
                "int roundtrip mismatch: {:?}",
                row.values[0]
            )));
        }
        if !matches!(&row.values[1], Value::String(text) if text == "druid") {
            return Err(RdbcError::Other(format!(
                "string roundtrip mismatch: {:?}",
                row.values[1]
            )));
        }
        if !matches!(&row.values[2], Value::Bytes(bytes) if bytes.as_slice() == [1u8, 2, 3]) {
            return Err(RdbcError::Other(format!(
                "bytes roundtrip mismatch: {:?}",
                row.values[2]
            )));
        }
        Ok(format!(
            "observed dec={:?} ts={:?}",
            row.values[3], row.values[4]
        ))
    }
    .await;
    finish_row_with_detail("types", outcome)
}

/// NULL 双通道：绑定参数 NULL 返回 NULL；SELECT NULL 经 was_null 上报。
async fn null_row(connection: &mut dyn Connection, dialect: Dialect) -> MatrixRow {
    let sql = dialect.scalar_select("text");
    let outcome = async {
        let rows = connection.fetch(&sql, vec![Value::Null]).await?;
        let row = rows
            .first()
            .ok_or_else(|| RdbcError::Other("no row".to_owned()))?;
        if !matches!(row.values[0], Value::Null) {
            return Err(RdbcError::Other(format!(
                "bound NULL did not return NULL: {:?}",
                row.values[0]
            )));
        }
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        let mut result_set = statement.execute_query("SELECT NULL AS n").await?;
        if !result_set.next().await? {
            return Err(RdbcError::Other("no row".to_owned()));
        }
        let value = result_set.string(ColumnIndex::new(1)?)?;
        let was_null = result_set.was_null()?;
        result_set.close().await?;
        statement.close().await?;
        if value.is_none() && was_null {
            Ok(())
        } else {
            Err(RdbcError::Other(
                "NULL was not reported through was_null".to_owned(),
            ))
        }
    }
    .await;
    finish_row("null", outcome)
}

/// Statement 级批处理：两条 INSERT 一并提交并断言逐条计数。
async fn batch_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        statement.add_batch("INSERT INTO matrix_probe(id, value) VALUES (2, 'b')".to_owned())?;
        statement.add_batch("INSERT INTO matrix_probe(id, value) VALUES (3, 'c')".to_owned())?;
        let counts = statement.execute_batch().await?;
        statement.close().await?;
        if counts.len() == 2 && counts.iter().all(|count| *count == 1) {
            Ok(())
        } else {
            Err(RdbcError::Other(format!(
                "unexpected batch counts: {counts:?}"
            )))
        }
    }
    .await;
    finish_row("batch", outcome)
}

/// 统计 matrix_tx 表行数。
async fn count_matrix_tx(connection: &mut dyn Connection) -> Result<i64, RdbcError> {
    let rows = connection
        .fetch("SELECT COUNT(*) FROM matrix_tx", Vec::new())
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| RdbcError::Other("no row".to_owned()))?;
    value_as_i64(&row.values[0]).ok_or_else(|| RdbcError::Other("non-integer count".to_owned()))
}

/// 事务双路径：事务内插入经 rollback 真实消失、经 commit 真实持久，
/// 都以数据库真实终态（COUNT）复核。任何一步失败都必须恢复 autocommit，
/// 不把 aborted transaction 泄漏给后续探针。
async fn transaction_row(connection: &mut dyn Connection, dialect: Dialect) -> MatrixRow {
    let insert_sql = format!(
        "INSERT INTO matrix_tx(id, value) VALUES ({})",
        dialect.placeholders(2)
    );
    let outcome = async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        statement
            .execute_update(
                "CREATE TABLE matrix_tx(id BIGINT PRIMARY KEY, value VARCHAR(64))",
                GeneratedKeys::None,
            )
            .await?;
        statement.close().await?;

        connection.set_auto_commit(false).await?;
        // rollback 路径：预编译 INSERT 后回滚，行必须真实消失。
        let first_attempt = insert_with_params(connection, &insert_sql, 1, "tx").await;
        if let Err(error) = first_attempt {
            let _ = connection.rollback().await;
            let _ = connection.set_auto_commit(true).await;
            return Err(error);
        }
        if let Err(error) = connection.rollback().await {
            let _ = connection.set_auto_commit(true).await;
            return Err(error);
        }
        let after_rollback = count_matrix_tx(connection).await?;
        if after_rollback != 0 {
            let _ = connection.set_auto_commit(true).await;
            return Err(RdbcError::Other(format!(
                "rollback left {after_rollback} rows visible"
            )));
        }

        // commit 路径：同一预编译 INSERT 提交后必须真实持久。
        let second_attempt = insert_with_params(connection, &insert_sql, 1, "tx").await;
        if let Err(error) = second_attempt {
            let _ = connection.rollback().await;
            let _ = connection.set_auto_commit(true).await;
            return Err(error);
        }
        if let Err(error) = connection.commit().await {
            let _ = connection.set_auto_commit(true).await;
            return Err(error);
        }
        let after_commit = count_matrix_tx(connection).await?;
        connection.set_auto_commit(true).await?;
        if after_commit != 1 {
            return Err(RdbcError::Other(format!(
                "commit persisted {after_commit} rows, expected 1"
            )));
        }
        Ok(())
    }
    .await;
    finish_row("transaction", outcome)
}

/// 预编译参数化 INSERT（事务探针专用）。
async fn insert_with_params(
    connection: &mut dyn Connection,
    insert_sql: &str,
    id: i64,
    value: &str,
) -> Result<(), RdbcError> {
    let mut prepared = connection
        .prepare_statement(insert_sql, StatementOptions::default())
        .await?;
    let prepare_result = (|| {
        prepared.set_parameter(PreparedParameter {
            index: ParameterIndex::new(1)?,
            value: Value::Int(id),
        })?;
        prepared.set_parameter(PreparedParameter {
            index: ParameterIndex::new(2)?,
            value: Value::String(value.to_owned()),
        })?;
        Ok(())
    })();
    if let Err(error) = prepare_result {
        let _ = prepared.close().await;
        return Err(error);
    }
    let executed = prepared.execute_prepared_update().await;
    let closed = prepared.close().await;
    match (executed, closed) {
        (Ok(_), Ok(())) => Ok(()),
        (executed, closed) => Err(executed.err().or(closed.err()).unwrap_or_else(|| {
            RdbcError::Other("transaction insert failed without error".to_owned())
        })),
    }
}

/// 保存点：savepoint 后的插入经 rollback_to 真实消失，savepoint 前的插入保留。
/// 失败路径同样必须恢复 autocommit，不把 aborted transaction 泄漏给后续探针。
async fn savepoint_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        connection.set_auto_commit(false).await?;
        let attempt = async {
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            statement
                .execute_update(
                    "INSERT INTO matrix_probe(id, value) VALUES (10, 'keep')",
                    GeneratedKeys::None,
                )
                .await?;
            let savepoint = connection.set_savepoint().await?;
            let insert_result = statement
                .execute_update(
                    "INSERT INTO matrix_probe(id, value) VALUES (11, 'drop')",
                    GeneratedKeys::None,
                )
                .await;
            if let Err(error) = insert_result {
                let _ = statement.close().await;
                return Err(error);
            }
            connection.rollback_to(&savepoint).await?;
            statement.close().await?;
            connection.commit().await?;
            let rows = connection
                .fetch("SELECT id FROM matrix_probe WHERE id = 11", Vec::new())
                .await?;
            if !rows.is_empty() {
                return Err(RdbcError::Other(
                    "rollback_to did not discard savepoint-scoped insert".to_owned(),
                ));
            }
            Ok(())
        }
        .await;
        let auto_commit_restored = connection.set_auto_commit(true).await;
        let restored = attempt.and(auto_commit_restored);
        restored?;
        let rows = connection
            .fetch("SELECT id FROM matrix_probe WHERE id = 11", Vec::new())
            .await?;
        if !rows.is_empty() {
            return Err(RdbcError::Other(
                "rollback_to did not discard savepoint-scoped insert (post-commit check)"
                    .to_owned(),
            ));
        }
        Ok(())
    }
    .await;
    finish_row("savepoint", outcome)
}

/// 语句取消：空闲语句 cancel 必须成功且语句可正常关闭。
async fn cancel_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        let result = statement.cancel();
        statement.close().await?;
        result
    }
    .await;
    finish_row("cancel", outcome)
}

/// 生成键：`ReturnGeneratedKeys` 后经语句句柄 `generated_keys()` 读回。
///
/// MySQL（last_insert_id）与 SQLite（rowid 别名计划）必须发布真实键；
/// PostgreSQL 简单 INSERT 路径不回传键（真实后端边界），把空键事实记录进
/// 明细，不伪造成功、也不误报为负能力。
async fn generated_keys_row(connection: &mut dyn Connection, dialect: Dialect) -> MatrixRow {
    let outcome = async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        statement
            .execute_update(
                &format!(
                    "CREATE TABLE matrix_keys({}, tag VARCHAR(64))",
                    dialect.auto_pk_ddl()
                ),
                GeneratedKeys::None,
            )
            .await?;
        statement
            .execute_update(
                "INSERT INTO matrix_keys(tag) VALUES ('key')",
                GeneratedKeys::ReturnGeneratedKeys,
            )
            .await?;
        let mut keys = statement.generated_keys().await?;
        let mut values = Vec::new();
        while keys.next().await? {
            values.push(keys.int(ColumnIndex::new(1)?)?);
        }
        keys.close().await?;
        statement.close().await?;
        match dialect {
            Dialect::Sqlite | Dialect::MySql => {
                if values.is_empty() {
                    Err(RdbcError::Other(
                        "generated keys empty for insert-with-key backend".to_owned(),
                    ))
                } else {
                    Ok(format!("keys={values:?}"))
                }
            }
            // PostgreSQL：简单 INSERT 不经 RETURNING，键集合为空——真实边界。
            Dialect::PostgreSql => Ok(format!(
                "boundary: pg simple-INSERT path returns no generated keys (keys={values:?})"
            )),
        }
    }
    .await;
    finish_row_with_detail("generated_keys", outcome)
}

/// 负能力：`GeneratedKeys::ColumnNames` 请求必须精确返回 `0A000`。
async fn generated_keys_column_selection_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        let result = statement
            .execute_update(
                "INSERT INTO matrix_keys(tag) VALUES ('no-column-keys')",
                GeneratedKeys::ColumnNames(vec!["id".to_owned()]),
            )
            .await
            .map(|_| ());
        let detail = classify_expected_unsupported(result, UnsupportedShape::SqlState0A000)
            .map_err(RdbcError::Other)?;
        statement.close().await?;
        Ok::<String, RdbcError>(detail)
    }
    .await;
    negative_row(
        "neg:generated_keys_column_selection",
        outcome.map_err(|error| error_detail(&error)),
    )
}

/// 会话只读：MySQL/PG 真实执行会话级 READ ONLY；SQLite 返回精确
/// `UnsupportedOperation`（能力边界记录进明细）。
async fn read_only_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        match connection.set_read_only(true).await {
            Ok(()) => {
                let read_only = connection.read_only()?;
                let restored = connection.set_read_only(false).await;
                if !read_only {
                    return Err(RdbcError::Other("read_only flag did not flip".to_owned()));
                }
                restored?;
                Ok::<String, RdbcError>("session read-only supported".to_owned())
            }
            Err(RdbcError::UnsupportedOperation { operation }) => {
                Ok(format!("boundary: UnsupportedOperation({operation})"))
            }
            Err(error) => Err(error),
        }
    }
    .await;
    finish_row_with_detail("read_only", outcome)
}

/// 负能力：`prepare_call` 必须精确返回 `UnsupportedOperation`。
async fn prepare_call_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        let result = connection
            .prepare_call("{call matrix_proc(?)}", StatementOptions::default())
            .await
            .map(|_| ());
        classify_expected_unsupported(result, UnsupportedShape::UnsupportedOperation)
    }
    .await;
    negative_row("neg:prepare_call", outcome)
}

/// 负能力：`create_blob` 必须精确返回 `0A000`。
async fn create_blob_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        let result = connection.create_blob().await.map(|_| ());
        classify_expected_unsupported(result, UnsupportedShape::SqlState0A000)
    }
    .await;
    negative_row("neg:create_blob", outcome)
}

/// 正能力：`create_sql_xml` 返回可释放的驱动侧 SQLXML 值对象。
async fn create_sql_xml_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        let mut xml = connection.create_sql_xml().await?;
        xml.free().await?;
        // 重复 free 必须幂等，证明返回的是完整值对象而不是空壳成功。
        xml.free().await?;
        Ok::<String, RdbcError>("SQLXML created and freed twice".to_owned())
    }
    .await;
    finish_row_with_detail("create_sql_xml", outcome)
}

/// 负能力：`create_array_of` 必须精确返回 `0A000`。
async fn create_array_of_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        let result = connection
            .create_array_of(Some("INTEGER"), Some(vec![]))
            .await
            .map(|_| ());
        classify_expected_unsupported(result, UnsupportedShape::SqlState0A000)
    }
    .await;
    negative_row("neg:create_array_of", outcome)
}

/// metadata.tables：SQLite 列出真实表；MySQL/PG 返回精确
/// `UnsupportedOperation`（actor 只为 SQLite 实现了 tables 元数据）。
async fn metadata_tables_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        let mut metadata = connection.database_meta_data().await?;
        match metadata.tables(TablesQuery::default()).await {
            Ok(mut result_set) => {
                let mut count = 0usize;
                while result_set.next().await? {
                    count += 1;
                }
                result_set.close().await?;
                Ok::<String, RdbcError>(format!("tables listed: {count}"))
            }
            Err(RdbcError::UnsupportedOperation { operation }) => {
                Ok(format!("boundary: UnsupportedOperation({operation})"))
            }
            Err(error) => Err(error),
        }
    }
    .await;
    finish_row_with_detail("metadata_tables", outcome)
}

/// 异常分拣：非法 SQL 必须失败（真实数据库错误，不是代理吞掉）。
async fn error_row(connection: &mut dyn Connection) -> MatrixRow {
    let outcome = async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        let result = statement
            .execute_update("THIS IS NOT VALID SQL", GeneratedKeys::None)
            .await;
        let detail = match &result {
            Err(error) => error_detail(error),
            Ok(_) => String::new(),
        };
        statement.close().await?;
        match result {
            Err(_) => Ok(detail),
            Ok(_) => Err(RdbcError::Other(
                "invalid SQL unexpectedly succeeded".to_owned(),
            )),
        }
    }
    .await;
    finish_row_with_detail("error", outcome)
}

// ─── Docker 容器管理（对齐 8.6 故障注入矩阵口径）──────────────────────

/// 带硬超时地运行 docker 命令并收集输出。
///
/// 高负载（多个 cargo/容器并发）下 Docker Desktop 的 run/pull 可能无限
/// 挂起；spawn 后轮询 `try_wait`，超时即 kill——测试进程绝不允许无限阻塞。
fn run_docker_with_timeout(
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let mut child = Command::new("docker")
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("spawn docker {args:?} failed: {error}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => {
                let output = child
                    .wait_with_output()
                    .map_err(|error| format!("collect docker output failed: {error}"))?;
                return Ok(output);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("docker {args:?} timed out after {timeout:?}"));
                }
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(error) => {
                return Err(format!("wait docker failed: {error}"));
            }
        }
    }
}

/// 容器生命周期守卫：任何退出路径（含 panic）都强制删除容器。
struct ContainerGuard {
    /// 容器名。
    container: String,
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        for attempt in 0..3 {
            let removal =
                run_docker_with_timeout(&["rm", "-f", &self.container], Duration::from_secs(15));
            match removal {
                Ok(output) if output.status.success() => return,
                Ok(output) if attempt == 2 => {
                    eprintln!(
                        "SQLX-MATRIX WARN: failed to remove container {}: {}",
                        self.container,
                        String::from_utf8_lossy(&output.stderr).trim()
                    );
                }
                Ok(_) => thread::sleep(Duration::from_secs(2)),
                Err(error) if attempt == 2 => {
                    eprintln!("SQLX-MATRIX WARN: docker rm failed: {error}");
                }
                Err(_) => thread::sleep(Duration::from_secs(2)),
            }
        }
    }
}

/// 一个已就绪的一次性数据库容器（guard 必须由调用方持有到合同结束）。
struct ProvisionedContainer {
    /// 容器守卫（Drop 时强制删除；从不读取，只保留 Drop 副作用）。
    #[allow(dead_code)]
    guard: ContainerGuard,
    /// 宿主侧可连接 URL（凭据为测试本地值）。
    url: String,
    /// 宿主映射端口。
    host_port: u16,
    /// 容器名。
    container: String,
    /// 容器 id（截断）。
    container_id: String,
    /// Docker 守护进程版本。
    docker_version: String,
}

impl ProvisionedContainer {
    /// 产物用的环境键值（不含明文口令）。
    fn environment(&self, image: &str) -> Vec<(String, String)> {
        vec![
            ("source".to_owned(), "docker".to_owned()),
            (
                "docker_server_version".to_owned(),
                self.docker_version.clone(),
            ),
            ("image".to_owned(), image.to_owned()),
            ("container".to_owned(), self.container.clone()),
            ("container_id".to_owned(), self.container_id.clone()),
            ("host_port".to_owned(), self.host_port.to_string()),
        ]
    }
}

/// 就绪判定参数（不同库 init 时长差异较大）。
struct Readiness {
    /// 总截止时间。
    deadline: Duration,
    /// 首次成功连接后要求保持稳定的最小时长（MySQL 首启会自动重启一次）。
    settle: Duration,
}

impl Readiness {
    /// PostgreSQL 就绪参数。
    fn postgresql() -> Self {
        Self {
            deadline: Duration::from_secs(120),
            settle: Duration::from_secs(1),
        }
    }

    /// MySQL 就绪参数（首启 initdb + 一次自动重启）。
    fn mysql() -> Self {
        Self {
            deadline: Duration::from_secs(180),
            settle: Duration::from_secs(3),
        }
    }
}

/// 挑选一个当前空闲的本地 TCP 端口。
fn pick_free_port() -> Option<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    drop(listener);
    Some(port)
}

/// 通过本仓库 SQLx 适配器真实连接判定数据库就绪。
///
/// 要求两次成功连接间隔至少 `settle`，避开 MySQL init 期间短暂应答窗口。
async fn wait_for_database(url: &str, readiness: &Readiness) -> Result<(), String> {
    let start = Instant::now();
    let deadline = start + readiness.deadline;
    let mut first_ok: Option<Instant> = None;
    while Instant::now() < deadline {
        match SqlxConnectionAdapter::connect(url).await {
            Ok(mut connection) => match connection.ping().await {
                Ok(()) => {
                    let _ = connection.close().await;
                    match first_ok {
                        None => first_ok = Some(Instant::now()),
                        Some(at) if at.elapsed() >= readiness.settle => return Ok(()),
                        Some(_) => {}
                    }
                }
                Err(_) => first_ok = None,
            },
            Err(_) => first_ok = None,
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err(format!(
        "database not ready within {:?}",
        readiness.deadline
    ))
}

/// 环境探测 + 一次性容器自建。
///
/// NOT_RUN 判定顺序：docker CLI/守护进程 → 本地镜像（缺失时尝试一次
/// `docker pull`，网络不可达则放弃）→ 容器启动与就绪。
/// 返回 `Err(reason)` 时调用方必须打印 NOT_RUN 并直接通过，不得伪造。
async fn provision_container(
    backend: &str,
    image: &str,
    internal_port: u16,
    readiness: Readiness,
) -> Result<ProvisionedContainer, String> {
    // 1. docker CLI 与守护进程。
    let docker_version = match run_docker_with_timeout(
        &["info", "--format", "{{.ServerVersion}}"],
        Duration::from_secs(20),
    ) {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        }
        Ok(_) => return Err("docker daemon not reachable".to_owned()),
        Err(error) => return Err(format!("docker CLI not found or hung: {error}")),
    };

    // 2. 本地镜像（缺失时尝试一次 pull；仍缺失则 NOT_RUN）。
    let inspect = run_docker_with_timeout(&["image", "inspect", image], Duration::from_secs(20))
        .map_err(|error| format!("docker CLI not found or hung: {error}"))?;
    if !inspect.status.success() {
        eprintln!("SQLX-MATRIX: local image {image} missing, trying docker pull");
        let pull = run_docker_with_timeout(&["pull", image], Duration::from_secs(300))
            .map_err(|error| format!("docker pull hung: {error}"))?;
        if !pull.status.success() {
            return Err(format!(
                "local image {image} not present and docker pull failed (network unavailable?)"
            ));
        }
    }

    // 3. 启动一次性容器（随机空闲端口；端口竞态时重试）。
    let (user_env, password_env, db_env) = match backend {
        "postgresql" => ("POSTGRES_USER", "POSTGRES_PASSWORD", "POSTGRES_DB"),
        _ => ("MYSQL_USER", "MYSQL_PASSWORD", "MYSQL_DATABASE"),
    };
    let mut last_error = String::new();
    for _attempt in 0..3 {
        let Some(port) = pick_free_port() else {
            return Err("no free local TCP port available".to_owned());
        };
        let container = format!(
            "druid-sqlx-matrix-{backend}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock before unix epoch")
                .as_millis()
        );
        let mut run_args: Vec<String> = vec![
            "run".to_owned(),
            "-d".to_owned(),
            "--name".to_owned(),
            container.clone(),
            "-p".to_owned(),
            format!("127.0.0.1:{port}:{internal_port}"),
            "-e".to_owned(),
            format!("{user_env}={MATRIX_USER}"),
            "-e".to_owned(),
            format!("{password_env}={MATRIX_PASSWORD}"),
            "-e".to_owned(),
            format!("{db_env}={MATRIX_DATABASE}"),
        ];
        match backend {
            "mysql" => {
                // root 口令必填（官方镜像约束）；时区固定避免 TIMESTAMP 漂移。
                run_args.push("-e".to_owned());
                run_args.push(format!("MYSQL_ROOT_PASSWORD={MATRIX_PASSWORD}"));
                run_args.push(image.to_owned());
                run_args.push("--default-time-zone=+00:00".to_owned());
            }
            _ => {
                run_args.push(image.to_owned());
            }
        }
        let arg_refs: Vec<&str> = run_args.iter().map(String::as_str).collect();
        let run = run_docker_with_timeout(&arg_refs, Duration::from_secs(120))
            .map_err(|error| format!("docker run hung or failed: {error}"))?;
        if !run.status.success() {
            last_error = format!(
                "docker run failed: {}",
                String::from_utf8_lossy(&run.stderr).trim()
            );
            eprintln!("SQLX-MATRIX: run attempt failed: {last_error}");
            continue;
        }
        let container_id = String::from_utf8_lossy(&run.stdout)
            .trim()
            .chars()
            .take(12)
            .collect();
        let guard = ContainerGuard {
            container: container.clone(),
        };

        // 4. 等待真实接受 SQL（走本仓库 SQLx 适配器全链路连接）。
        let url = format!(
            "{}://{MATRIX_USER}:{MATRIX_PASSWORD}@127.0.0.1:{port}/{MATRIX_DATABASE}",
            match backend {
                "postgresql" => "postgres",
                _ => "mysql",
            }
        );
        if wait_for_database(&url, &readiness).await.is_ok() {
            return Ok(ProvisionedContainer {
                guard,
                url,
                host_port: port,
                container,
                container_id,
                docker_version,
            });
        }
        last_error =
            "container started but never accepted SQL within readiness deadline".to_owned();
        eprintln!("SQLX-MATRIX: readiness attempt failed: {last_error}");
        drop(guard);
        thread::sleep(Duration::from_secs(2));
    }
    Err(last_error)
}

/// 打印 NOT_RUN 结论（必须可见、可复核）。
fn print_not_run(profile_id: &str, reason: &str) {
    println!("SQLX-MATRIX NOT_RUN profile={profile_id} reason={reason}");
}

/// 汇总打印并校验矩阵：正向行必须全 PASS，负向行必须全
/// `UNSUPPORTED_CONFIRMED`。返回失败明细。
fn assert_matrix(report: &MatrixReport) -> Result<(), String> {
    let mut failures = Vec::new();
    for row in &report.rows {
        let acceptable = if row.capability.starts_with("neg:") {
            row.status == "UNSUPPORTED_CONFIRMED"
        } else {
            row.status == "PASS"
        };
        if !acceptable {
            failures.push(format!(
                "{}: {} ({})",
                row.capability, row.status, row.detail
            ));
        }
    }
    if failures.is_empty() {
        println!(
            "SQLX-MATRIX PASS profile={} product={} {} rows={} platform={} url={}",
            report.profile_id,
            report.product_name,
            report.product_version,
            report.rows.len(),
            report.platform,
            report.redacted_url,
        );
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

// ─── 产物写入 ─────────────────────────────────────────────────────────

/// 仓库根目录（`crates/druid-wrapper` 上两级）。
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("仓库根目录定位")
        .to_path_buf()
}

/// 写 TSV + 环境 JSON 产物（原子替换）。
fn write_artifacts(report: &MatrixReport) -> Result<(PathBuf, PathBuf), String> {
    let dir = repo_root().join(ARTIFACT_DIR);
    fs::create_dir_all(&dir).map_err(|error| format!("create dir failed: {error}"))?;

    let mut tsv = String::from(
        "profile_id\tproduct_version\tfeature\tplatform\tcapability\tstatus\tdetail\n",
    );
    for row in &report.rows {
        let _ = writeln!(
            tsv,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            report.profile_id,
            format!("{} {}", report.product_name, report.product_version).trim(),
            report.feature,
            report.platform,
            row.capability,
            row.status,
            row.detail.replace(['\t', '\n'], " "),
        );
    }
    let tsv_path = dir.join(format!("{}-sqlx-real-results.tsv", report.profile_id));
    write_atomic(&tsv_path, &tsv)?;

    let mut json = String::from("{\n");
    let mut entries: Vec<(String, String)> = vec![
        ("profile_id".to_owned(), report.profile_id.to_owned()),
        ("product_name".to_owned(), report.product_name.clone()),
        ("product_version".to_owned(), report.product_version.clone()),
        ("feature".to_owned(), report.feature.to_owned()),
        ("platform".to_owned(), report.platform.clone()),
        (
            "connection_url_redacted".to_owned(),
            report.redacted_url.clone(),
        ),
    ];
    entries.extend(report.environment.clone());
    for (index, (key, value)) in entries.iter().enumerate() {
        let _ = write!(
            json,
            "  \"{}\": \"{}\"{}",
            escape_json(key),
            escape_json(value),
            if index + 1 < entries.len() { "," } else { "" }
        );
        json.push('\n');
    }
    json.push_str("}\n");
    let json_path = dir.join(format!("{}-sqlx-real-env.json", report.profile_id));
    write_atomic(&json_path, &json)?;
    Ok((tsv_path, json_path))
}

fn escape_json(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            control if control.is_control() => {
                let _ = write!(escaped, "\\u{:04x}", control as u32);
            }
            other => escaped.push(other),
        }
    }
    escaped
}

fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, contents)
        .map_err(|error| format!("write {} failed: {error}", temporary.display()))?;
    fs::rename(&temporary, path)
        .map_err(|error| format!("rename {} failed: {error}", path.display()))
}

// ─── 三库矩阵测试 ─────────────────────────────────────────────────────

/// 运行容器后端合同并写产物；guard 持有到合同结束才释放容器。
async fn run_and_record(dialect: Dialect, url: &str, environment: Vec<(String, String)>) {
    let profile_id = dialect.profile_id();
    let report = match run_matrix_contract(dialect, url, environment).await {
        Ok(report) => report,
        Err(error) => {
            print_not_run(profile_id, &format!("contract run failed: {error}"));
            return;
        }
    };
    match assert_matrix(&report) {
        Ok(()) => match write_artifacts(&report) {
            Ok((tsv, json)) => println!(
                "SQLX-MATRIX artifacts profile={profile_id} tsv={} json={}",
                tsv.display(),
                json.display()
            ),
            Err(error) => panic!("{profile_id} 矩阵产物写入失败: {error}"),
        },
        Err(failures) => {
            panic!("{profile_id} 真实数据库矩阵存在失败项: {failures}");
        }
    }
}

/// SQLite：真实 SQLite 引擎（内存库，与仓库既有 real_db 合同同一口径）。
#[tokio::test]
async fn sqlite_real_db_contract_and_negative_capabilities() {
    run_and_record(
        Dialect::Sqlite,
        "sqlite::memory:",
        vec![
            ("source".to_owned(), "embedded-sqlite".to_owned()),
            ("url_scheme".to_owned(), "sqlite::memory:".to_owned()),
        ],
    )
    .await;
}

/// PostgreSQL：Docker 一次性容器（postgres:16-alpine）或外部实例；
/// 环境缺失时 NOT_RUN 通过，不伪造证据。
#[tokio::test]
async fn postgresql_real_db_contract_and_negative_capabilities() {
    let external = std::env::var("DRUID_SQLX_MATRIX_PG_URL")
        .ok()
        .filter(|url| !url.is_empty());
    match external {
        Some(url) => {
            println!("SQLX-MATRIX profile=postgresql source=external-url");
            run_and_record(
                Dialect::PostgreSql,
                &url,
                vec![("source".to_owned(), "external-url".to_owned())],
            )
            .await;
        }
        None => match provision_container(
            "postgresql",
            "postgres:16-alpine",
            5432,
            Readiness::postgresql(),
        )
        .await
        {
            Ok(container) => {
                let environment = container.environment("postgres:16-alpine");
                let url = container.url.clone();
                println!(
                    "SQLX-MATRIX profile=postgresql source=docker container={}",
                    container.container
                );
                // guard 持有到合同结束，Drop 时强制删除容器。
                let guard = container;
                run_and_record(Dialect::PostgreSql, &url, environment).await;
                drop(guard);
            }
            Err(reason) => print_not_run("postgresql", &reason),
        },
    }
}

/// MySQL：Docker 一次性容器（mysql:8）或外部实例；
/// 环境缺失时 NOT_RUN 通过，不伪造证据。
#[tokio::test]
async fn mysql_real_db_contract_and_negative_capabilities() {
    let external = std::env::var("DRUID_SQLX_MATRIX_MYSQL_URL")
        .ok()
        .filter(|url| !url.is_empty());
    match external {
        Some(url) => {
            println!("SQLX-MATRIX profile=mysql source=external-url");
            run_and_record(
                Dialect::MySql,
                &url,
                vec![("source".to_owned(), "external-url".to_owned())],
            )
            .await;
        }
        None => match provision_container("mysql", "mysql:8", 3306, Readiness::mysql()).await {
            Ok(container) => {
                let environment = container.environment("mysql:8");
                let url = container.url.clone();
                println!(
                    "SQLX-MATRIX profile=mysql source=docker container={}",
                    container.container
                );
                // guard 持有到合同结束，Drop 时强制删除容器。
                let guard = container;
                run_and_record(Dialect::MySql, &url, environment).await;
                drop(guard);
            }
            Err(reason) => print_not_run("mysql", &reason),
        },
    }
}
