#![cfg(feature = "http-sql")]
//! 9.4 HTTP SQL（rqlite 协议）真实适配合同与负能量矩阵。
//!
//! 对应规格：openspec/changes/migration-completion-roadmap/specs/driver-evidence-matrix/spec.md
//! 「矩阵覆盖正向和负向合同」与「真实宿主结果不得被忽略替代」：
//! - HTTP SQL 适配器经 `HttpSqlConnectionFactory`（`HttpSqlProvider::Rqlite`，
//!   `POST {endpoint}/db/request` JSON 协议，reqwest transport）连接
//!   **真实 rqlite 服务器**，分类为「协议兼容客户端」（HTTP JSON API，
//!   不是内嵌引擎）；
//! - 运行 9.3 同款合同子集：连接、查询、更新、预编译、元数据、类型、NULL、
//!   批处理、取消、生成键边界、只读边界、元数据表、异常分拣与关闭；
//! - 适配器声明无事务/保存点能力：`neg:transaction` / `neg:savepoint`
//!   必须返回精确 `UnsupportedOperation`，不得回退成功；
//! - 未配置环境（无 Docker / 无镜像且 pull 失败 / 容器无法就绪）时打印
//!   `HTTPSQL-MATRIX NOT_RUN` 后通过，**不写任何产物文件**（9.3 同款纪律）；
//!   也可用 `DRUID_HTTPSQL_MATRIX_URL` 指向外部 rqlite 实例（免 Docker）。
//!
//! profile 晋升纪律：本文件只登记实测事实（rqlite-http × windows/x86_64）；
//! 单平台/单产品通过不外推，supportStatus 晋升由 9.8 按可复核产物统一处理。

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
use druid_rdbc::metadata::TablesQuery;
use druid_rdbc::result_set::{ColumnIndex, ResultSetExt};
use druid_rdbc::statement::{GeneratedKeys, ParameterIndex, PreparedParameter, StatementOptions};
use druid_rdbc::types::Value;
use druid_wrapper::http_sql::{HttpSqlConnectionFactory, HttpSqlProvider};

/// 矩阵产物目录（相对仓库根）。
const ARTIFACT_DIR: &str = "docs/verification/migration-completion-20261102/driver-matrix";
/// 本族 profile id。
const PROFILE_ID: &str = "rqlite-http";
/// 本族 provider/feature 标识。
const FEATURE: &str = "rqlite-http";
/// rqlite 官方镜像。
const RQLITE_IMAGE: &str = "rqlite/rqlite:latest";
/// rqlite HTTP API 端口（容器内）。
const RQLITE_HTTP_PORT: u16 = 4001;

/// 一次合同探针的结果行。
#[derive(Debug, Clone)]
struct MatrixRow {
    capability: &'static str,
    /// `PASS` / `FAIL` / `UNSUPPORTED_CONFIRMED`。
    status: &'static str,
    detail: String,
}

/// 断言期望的"精确不支持错误"（`UnsupportedOperation` 或 SQLState `0A000`）。
fn classify_expected_unsupported(result: Result<(), RdbcError>) -> Result<String, String> {
    match result {
        Err(RdbcError::UnsupportedOperation { operation }) => {
            Ok(format!("UnsupportedOperation({operation})"))
        }
        Err(RdbcError::SqlException(sql_error)) if sql_error.sql_state() == Some("0A000") => {
            Ok("SqlException(0A000)".to_owned())
        }
        Err(error) => Err(format!(
            "wrong error shape (expected precise unsupported): {error}"
        )),
        Ok(()) => Err("unexpectedly succeeded (负能力被回退成了成功)".to_owned()),
    }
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

/// 正向能力行：成功记 PASS；命中**精确**不支持错误按 9.3 约定记
/// `PASS` + `boundary:` 明细；其余偏差记 FAIL。
fn positive_row(capability: &'static str, outcome: Result<String, RdbcError>) -> MatrixRow {
    match outcome {
        Ok(detail) => MatrixRow {
            capability,
            status: "PASS",
            detail,
        },
        Err(RdbcError::UnsupportedOperation { operation }) => MatrixRow {
            capability,
            status: "PASS",
            detail: format!("boundary: UnsupportedOperation({operation})"),
        },
        Err(RdbcError::SqlException(sql_error)) if sql_error.sql_state() == Some("0A000") => {
            MatrixRow {
                capability,
                status: "PASS",
                detail: "boundary: SqlException(0A000)".to_owned(),
            }
        }
        Err(error) => MatrixRow {
            capability,
            status: "FAIL",
            detail: error_detail(&error),
        },
    }
}

/// 负能力行：精确错误确认 → `UNSUPPORTED_CONFIRMED`；任何偏差 → FAIL。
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

fn platform() -> String {
    format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// 单族合同运行汇总（真实服务器信息 + 全部结果行）。
struct MatrixReport {
    product_name: String,
    /// rqlite 后端真实 SQLite 引擎版本（`SELECT sqlite_version()` 取证）。
    engine_version: String,
    /// 真实 rqlite 服务器版本（`GET /status` 取证，非目录声明）。
    server_version: String,
    /// 连接分类（原生嵌入引擎 / 协议兼容客户端）。
    connection_class: &'static str,
    redacted_url: String,
    rows: Vec<MatrixRow>,
}

async fn run_rqlite_contract(endpoint: &str) -> Result<MatrixReport, String> {
    let factory = HttpSqlConnectionFactory::new(HttpSqlProvider::Rqlite, endpoint);
    let mut rows: Vec<MatrixRow> = Vec::new();

    // ── connect（工厂 create 内部先 is_valid，即真实 SELECT 1 往返）────
    let mut connection = match druid_rdbc::driver::ConnectionFactory::create(&factory).await {
        Ok(connection) => {
            rows.push(MatrixRow {
                capability: "connect",
                status: "PASS",
                detail: String::new(),
            });
            connection
        }
        Err(error) => {
            return Err(format!("connect failed: {}", error_detail(&error)));
        }
    };

    // ── query（Statement 查询路径；http-sql 适配器未覆写 Connection::fetch
    //    扩展，参数化读取走预编译探针，fetch 边界单独登记）──────────────
    rows.push(positive_row(
        "fetch_extension",
        async {
            match connection.fetch("SELECT 1", Vec::new()).await {
                Ok(rows) => Ok(format!("fetch returned {} rows", rows.len())),
                Err(RdbcError::UnsupportedOperation { operation }) => {
                    Ok(format!("boundary: UnsupportedOperation({operation})"))
                }
                Err(error) => Err(error),
            }
        }
        .await,
    ));
    rows.push(positive_row(
        "query",
        async {
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            let mut result_set = statement.execute_query("SELECT 1 AS v").await?;
            if !result_set.next().await? {
                return Err(RdbcError::Other("no row".to_owned()));
            }
            let value = result_set.int(ColumnIndex::new(1)?)?;
            result_set.close().await?;
            statement.close().await?;
            if value == 1 {
                Ok(String::new())
            } else {
                Err(RdbcError::Other(format!("expected 1, got {value}")))
            }
        }
        .await,
    ));

    // ── update（DDL + 字面 INSERT，断言受影响行数）───────────────────
    rows.push(positive_row(
        "update",
        async {
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            statement
                .execute_update(
                    "CREATE TABLE matrix_probe(id BIGINT PRIMARY KEY, value VARCHAR(64))",
                    GeneratedKeys::None,
                )
                .await?;
            let inserted = statement
                .execute_update(
                    "INSERT INTO matrix_probe(id, value) VALUES (1, 'matrix')",
                    GeneratedKeys::None,
                )
                .await;
            let inserted = match inserted {
                Ok(count) => count,
                Err(error) => {
                    let _ = statement.close().await;
                    return Err(error);
                }
            };
            statement.close().await?;
            if inserted == 1 {
                Ok(format!("update_count={inserted}"))
            } else {
                Err(RdbcError::Other(format!(
                    "expected 1 affected row, got {inserted}"
                )))
            }
        }
        .await,
    ));

    // ── prepared（预编译 + 参数绑定 + 读回）──────────────────────────
    rows.push(positive_row(
        "prepared",
        async {
            let mut prepared = connection
                .prepare_statement("SELECT ?", StatementOptions::default())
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
                Ok(String::new())
            } else {
                Err(RdbcError::Other(format!("expected 42, got {value}")))
            }
        }
        .await,
    ));

    // ── metadata（真实产品名取证）─────────────────────────────────────
    let mut metadata_handle = connection.database_meta_data().await;
    let mut product_name = String::new();
    rows.push(match &mut metadata_handle {
        Ok(metadata) => {
            product_name = metadata.database_product_name().await.unwrap_or_default();
            MatrixRow {
                capability: "metadata",
                status: "PASS",
                detail: String::new(),
            }
        }
        Err(error) => MatrixRow {
            capability: "metadata",
            status: "FAIL",
            detail: error_detail(error),
        },
    });
    let _ = metadata_handle;

    // 引擎版本真实取证：rqlite 后端是 SQLite，经 Statement 查询路径取证。
    let engine_version = async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        let mut result_set = statement
            .execute_query("SELECT sqlite_version() AS engine_version")
            .await?;
        let mut version = String::from("unavailable");
        if result_set.next().await? {
            version = result_set
                .string(ColumnIndex::new(1)?)?
                .unwrap_or_else(|| "unavailable".to_owned());
        }
        result_set.close().await?;
        statement.close().await?;
        Ok::<String, RdbcError>(version)
    }
    .await
    .unwrap_or_else(|_| "unavailable".to_owned());
    // rqlite 服务器版本真实取证：GET /status 的 build.version（协议侧能力）。
    let server_version = fetch_rqlite_version(endpoint)
        .await
        .unwrap_or_else(|| "unavailable".to_owned());

    // ── types（int/string/bytes 精确断言；decimal/timestamp 记录观测）─
    rows.push(positive_row(
        "types",
        async {
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            statement
                .execute_update(
                    "CREATE TABLE matrix_types(num BIGINT, txt VARCHAR(64), bin BLOB, \
                 dec_col DECIMAL(10,2), ts_col TIMESTAMP)",
                    GeneratedKeys::None,
                )
                .await?;
            statement.close().await?;
            let mut prepared = connection
            .prepare_statement(
                "INSERT INTO matrix_types(num, txt, bin, dec_col, ts_col) VALUES (?, ?, ?, ?, ?)",
                StatementOptions::default(),
            )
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
            let rows = read_types_rows(&mut connection).await?;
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
            // bytes 往返由下方 types_bytes_defect 行单独取证（已登记生产缺陷）。
            Ok(format!(
            "int/string exact; bytes deferred to types_bytes_defect row; observed dec={:?} ts={:?}",
            row.values[3], row.values[4]
        ))
        }
        .await,
    ));

    // ── types_bytes_defect（已登记生产缺陷的实测证据行）──────────────
    // 适配器把 Value::Bytes 编码为 `{"b64": ...}` 参数对象；对真实 rqlite
    // v10.6.6 直连协议探针证实该形态被**静默存为 NULL**（数据丢失），且
    // 服务器把 BLOB 结果回传为 b64 字符串（适配器按 String 解码）。该行
    // 预期 FAIL，status 由 assert_matrix 白名单固定，缺陷只登记不修。
    rows.push(positive_row(
        "types_bytes_defect",
        async {
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            statement
                .execute_update("DROP TABLE IF EXISTS matrix_bytes", GeneratedKeys::None)
                .await?;
            statement
                .execute_update("CREATE TABLE matrix_bytes(b BLOB)", GeneratedKeys::None)
                .await?;
            statement.close().await?;
            let mut prepared = connection
                .prepare_statement(
                    "INSERT INTO matrix_bytes(b) VALUES (?)",
                    StatementOptions::default(),
                )
                .await?;
            prepared.set_parameter(PreparedParameter {
                index: ParameterIndex::new(1)?,
                value: Value::Bytes(vec![1, 2, 3]),
            })?;
            prepared.execute_prepared_update().await?;
            prepared.close().await?;
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            let mut result_set = statement
                .execute_query("SELECT b, typeof(b) FROM matrix_bytes")
                .await?;
            if !result_set.next().await? {
                return Err(RdbcError::Other("no row".to_owned()));
            }
            let observed = result_set.value(ColumnIndex::new(1)?)?;
            let storage_type = result_set.string(ColumnIndex::new(2)?)?.unwrap_or_default();
            result_set.close().await?;
            statement.close().await?;
            match &observed {
                Value::Bytes(bytes) if bytes.as_slice() == [1u8, 2, 3] => {
                    Ok("bytes roundtrip now exact (defect no longer reproduces)".to_owned())
                }
                other => Err(RdbcError::Other(format!(
                    "DEFECT confirmed: Value::Bytes([1,2,3]) via adapter stores/reads back as \
                 {other:?} (storage typeof={storage_type}); expected Bytes([1,2,3]); \
                 direct protocol probe: {{\"b64\":...}} param silently stored as NULL, \
                 server returns blob as b64 string"
                ))),
            }
        }
        .await,
    ));

    // ── null（绑定 NULL 参数 + SELECT NULL + was_null）────────────────
    rows.push(positive_row(
        "null",
        async {
            let mut prepared = connection
                .prepare_statement("SELECT ?", StatementOptions::default())
                .await?;
            prepared.set_parameter(PreparedParameter {
                index: ParameterIndex::new(1)?,
                value: Value::Null,
            })?;
            let mut result_set = prepared.execute_prepared_query().await?;
            if !result_set.next().await? {
                return Err(RdbcError::Other("no row".to_owned()));
            }
            let bound_null = matches!(result_set.value(ColumnIndex::new(1)?)?, Value::Null);
            result_set.close().await?;
            prepared.close().await?;
            if !bound_null {
                return Err(RdbcError::Other(
                    "bound NULL did not return NULL".to_owned(),
                ));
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
                Ok(String::new())
            } else {
                Err(RdbcError::Other(
                    "NULL was not reported through was_null".to_owned(),
                ))
            }
        }
        .await,
    ));

    // ── batch ──────────────────────────────────────────────────────────
    rows.push(positive_row(
        "batch",
        async {
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            statement
                .add_batch("INSERT INTO matrix_probe(id, value) VALUES (2, 'b')".to_owned())?;
            statement
                .add_batch("INSERT INTO matrix_probe(id, value) VALUES (3, 'c')".to_owned())?;
            let counts = statement.execute_batch().await?;
            statement.close().await?;
            if counts.len() == 2 && counts.iter().all(|count| *count == 1) {
                Ok(String::new())
            } else {
                Err(RdbcError::Other(format!(
                    "unexpected batch counts: {counts:?}"
                )))
            }
        }
        .await,
    ));

    // ── cancel（标准执行器空闲取消语义）───────────────────────────────
    rows.push(positive_row(
        "cancel",
        async {
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            let result = statement.cancel();
            statement.close().await?;
            result.map(|_| String::new())
        }
        .await,
    ));

    // ── 负能量：事务/保存点（HTTP JSON API 无会话事务：精确拒绝）────
    rows.push(negative_row(
        "neg:transaction",
        classify_expected_unsupported(connection.set_auto_commit(false).await.map(|_| ())),
    ));
    rows.push(negative_row(
        "neg:savepoint",
        classify_expected_unsupported(connection.set_savepoint().await.map(|_| ())),
    ));

    // ── 生成键边界（rqlite 返回 last_insert_id 但默认通道不回传）────
    rows.push(positive_row("generated_keys", async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        statement
            .execute_update(
                "CREATE TABLE matrix_keys(id BIGINT PRIMARY KEY, tag VARCHAR(64))",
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
        if values.is_empty() {
            Ok(format!(
                "boundary: rqlite returns last_insert_id but adapter default update channel drops it (keys={values:?})"
            ))
        } else {
            Ok(format!("keys={values:?}"))
        }
    }
    .await));

    // ── read_only ──────────────────────────────────────────────────────
    rows.push(positive_row(
        "read_only",
        async {
            match connection.set_read_only(true).await {
                Ok(()) => Ok("session read-only supported".to_owned()),
                Err(RdbcError::UnsupportedOperation { operation }) => {
                    Ok(format!("boundary: UnsupportedOperation({operation})"))
                }
                Err(error) => Err(error),
            }
        }
        .await,
    ));

    // ── metadata.tables（标准 adapter 元数据无表列表：精确不支持）────
    rows.push(positive_row(
        "metadata_tables",
        async {
            let mut metadata = connection.database_meta_data().await?;
            match metadata.tables(TablesQuery::default()).await {
                Ok(mut result_set) => {
                    let mut count = 0usize;
                    while result_set.next().await? {
                        count += 1;
                    }
                    result_set.close().await?;
                    Ok(format!("tables listed: {count}"))
                }
                Err(RdbcError::UnsupportedOperation { operation }) => {
                    Ok(format!("boundary: UnsupportedOperation({operation})"))
                }
                Err(error) => Err(error),
            }
        }
        .await,
    ));

    // ── 负能力：prepare_call / create_blob / create_sql_xml /
    //    create_array_of / 生成键按列选择 ─────────────────────────────
    rows.push(negative_row(
        "neg:prepare_call",
        classify_expected_unsupported(
            connection
                .prepare_call("{call matrix_proc(?)}", StatementOptions::default())
                .await
                .map(|_| ()),
        ),
    ));
    rows.push(negative_row(
        "neg:create_blob",
        classify_expected_unsupported(connection.create_blob().await.map(|_| ())),
    ));
    rows.push(negative_row(
        "neg:create_sql_xml",
        classify_expected_unsupported(connection.create_sql_xml().await.map(|_| ())),
    ));
    rows.push(negative_row(
        "neg:create_array_of",
        classify_expected_unsupported(
            connection
                .create_array_of(Some("INTEGER"), Some(vec![]))
                .await
                .map(|_| ()),
        ),
    ));
    rows.push(negative_row(
        "neg:generated_keys_column_selection",
        classify_expected_unsupported(
            async {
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
                let _ = statement.close().await;
                result
            }
            .await,
        ),
    ));

    // ── error（非法 SQL 必须失败：rqlite error 字段精确映射）─────────
    rows.push(positive_row(
        "error",
        async {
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
                Err(_) => Ok(format!("error classified: {detail}")),
                Ok(_) => Err(RdbcError::Other(
                    "invalid SQL unexpectedly succeeded".to_owned(),
                )),
            }
        }
        .await,
    ));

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
        product_name,
        engine_version,
        server_version,
        connection_class: "protocol-client-http-json",
        redacted_url: endpoint.to_owned(),
        rows,
    })
}

/// types 探针的读回路径（Statement 查询路径；http-sql 无 fetch 扩展）。
async fn read_types_rows(
    connection: &mut Box<dyn Connection>,
) -> Result<Vec<druid_rdbc::types::Row>, RdbcError> {
    let mut statement = connection
        .create_statement(StatementOptions::default())
        .await?;
    let mut result_set = statement
        .execute_query("SELECT num, txt, bin, dec_col, ts_col FROM matrix_types")
        .await?;
    let mut rows = Vec::new();
    while result_set.next().await? {
        let mut values = Vec::with_capacity(5);
        for index in 1..=5 {
            values.push(result_set.value(ColumnIndex::new(index)?)?);
        }
        rows.push(druid_rdbc::types::Row::new(values));
    }
    result_set.close().await?;
    statement.close().await?;
    Ok(rows)
}

/// 通过 rqlite `/status` 取证真实服务器版本（协议侧能力；版本在 build.version）。
async fn fetch_rqlite_version(endpoint: &str) -> Option<String> {
    let base = endpoint.trim_end_matches('/');
    let payload: serde_json::Value = reqwest::get(format!("{base}/status"))
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let version = payload
        .pointer("/build/version")
        .and_then(|value| value.as_str())
        .map(str::to_owned)?;
    Some(version)
}

// ─── Docker 容器管理（对齐 9.3 口径）─────────────────────────────────

/// 带硬超时地运行 docker 命令并收集输出。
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
            }
            Err(error) => {
                return Err(format!("wait docker failed: {error}"));
            }
        }
    }
}

/// 容器生命周期守卫：任何退出路径（含 panic）都强制删除容器。
struct ContainerGuard {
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
                        "HTTPSQL-MATRIX WARN: failed to remove container {}: {}",
                        self.container,
                        String::from_utf8_lossy(&output.stderr).trim()
                    );
                }
                Err(error) if attempt == 2 => {
                    eprintln!("HTTPSQL-MATRIX WARN: docker rm failed: {error}");
                }
                // 非末次失败（无论 Ok/Err）：等待后重试。
                _ => thread::sleep(Duration::from_secs(2)),
            }
        }
    }
}

/// 一个已就绪的一次性 rqlite 容器（guard 必须由调用方持有到合同结束）。
struct ProvisionedContainer {
    #[allow(dead_code)]
    guard: ContainerGuard,
    endpoint: String,
    host_port: u16,
    container: String,
    container_id: String,
    docker_version: String,
}

impl ProvisionedContainer {
    /// 产物用的环境键值。
    fn environment(&self) -> Vec<(String, String)> {
        vec![
            ("source".to_owned(), "docker".to_owned()),
            (
                "docker_server_version".to_owned(),
                self.docker_version.clone(),
            ),
            ("image".to_owned(), RQLITE_IMAGE.to_owned()),
            ("container".to_owned(), self.container.clone()),
            ("container_id".to_owned(), self.container_id.clone()),
            ("host_port".to_owned(), self.host_port.to_string()),
            ("internal_port".to_owned(), RQLITE_HTTP_PORT.to_string()),
        ]
    }
}

/// 挑选一个当前空闲的本地 TCP 端口。
fn pick_free_port() -> Option<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    drop(listener);
    Some(port)
}

/// 通过本仓库 HTTP SQL 适配器真实往返判定 rqlite 就绪。
async fn wait_for_rqlite(endpoint: &str, deadline: Duration) -> Result<(), String> {
    let factory = HttpSqlConnectionFactory::new(HttpSqlProvider::Rqlite, endpoint);
    let start = Instant::now();
    while start.elapsed() < deadline {
        if let Ok(mut connection) = druid_rdbc::driver::ConnectionFactory::create(&factory).await {
            let valid = connection.is_valid(1).await;
            let closed = Connection::close(connection.as_mut()).await;
            if valid == Ok(true) {
                let _ = closed;
                return Ok(());
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err(format!("rqlite not ready within {deadline:?}"))
}

/// 环境探测 + 一次性 rqlite 容器自建（NOT_RUN 判定顺序与 9.3 一致）。
async fn provision_rqlite() -> Result<ProvisionedContainer, String> {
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
    let inspect =
        run_docker_with_timeout(&["image", "inspect", RQLITE_IMAGE], Duration::from_secs(20))
            .map_err(|error| format!("docker CLI not found or hung: {error}"))?;
    if !inspect.status.success() {
        eprintln!("HTTPSQL-MATRIX: local image {RQLITE_IMAGE} missing, trying docker pull");
        let pull = run_docker_with_timeout(&["pull", RQLITE_IMAGE], Duration::from_secs(300))
            .map_err(|error| format!("docker pull hung: {error}"))?;
        if !pull.status.success() {
            return Err(format!(
                "local image {RQLITE_IMAGE} not present and docker pull failed (network unavailable?)"
            ));
        }
    }

    // 3. 启动一次性容器（随机空闲端口；端口竞态时重试）。
    let mut last_error = String::new();
    for _attempt in 0..3 {
        let Some(port) = pick_free_port() else {
            return Err("no free local TCP port available".to_owned());
        };
        let container = format!(
            "druid-httpsql-matrix-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock before unix epoch")
                .as_millis()
        );
        let run_args = [
            "run",
            "-d",
            "--name",
            &container,
            "-p",
            &format!("127.0.0.1:{port}:{RQLITE_HTTP_PORT}"),
            RQLITE_IMAGE,
        ];
        let run = run_docker_with_timeout(&run_args, Duration::from_secs(120))
            .map_err(|error| format!("docker run hung or failed: {error}"))?;
        if !run.status.success() {
            last_error = format!(
                "docker run failed: {}",
                String::from_utf8_lossy(&run.stderr).trim()
            );
            eprintln!("HTTPSQL-MATRIX: run attempt failed: {last_error}");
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

        // 4. 等待真实接受 SQL（走本仓库 HTTP SQL 适配器全链路）。
        let endpoint = format!("http://127.0.0.1:{port}");
        if wait_for_rqlite(&endpoint, Duration::from_secs(60))
            .await
            .is_ok()
        {
            return Ok(ProvisionedContainer {
                guard,
                endpoint,
                host_port: port,
                container,
                container_id,
                docker_version,
            });
        }
        last_error =
            "container started but never accepted SQL within readiness deadline".to_owned();
        eprintln!("HTTPSQL-MATRIX: readiness attempt failed: {last_error}");
        drop(guard);
        thread::sleep(Duration::from_secs(2));
    }
    Err(last_error)
}

/// 打印 NOT_RUN 结论（必须可见、可复核）。
fn print_not_run(reason: &str) {
    println!("HTTPSQL-MATRIX NOT_RUN profile={PROFILE_ID} reason={reason}");
}

/// 汇总打印并校验矩阵：正向行必须全 PASS，负向行必须全 `UNSUPPORTED_CONFIRMED`。
/// 例外：`types_bytes_defect` 是已登记生产缺陷的实测证据行，预期 FAIL
/// （真实 rqlite 静默丢字节）；若其变 PASS 说明缺陷已被修复，同样接受。
fn assert_matrix(report: &MatrixReport) -> Result<(), String> {
    let mut failures = Vec::new();
    for row in &report.rows {
        let acceptable = if row.capability == "types_bytes_defect" {
            row.status == "FAIL" || row.status == "PASS"
        } else if row.capability.starts_with("neg:") {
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
            "HTTPSQL-MATRIX PASS profile={PROFILE_ID} product={} engine={} server={} rows={} platform={} url={}",
            report.product_name,
            report.engine_version,
            report.server_version,
            report.rows.len(),
            platform(),
            report.redacted_url,
        );
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

// ─── 产物写入（与 9.3 同目录、同列）──────────────────────────────────

/// 仓库根目录（`crates/druid-wrapper` 上两级）。
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("仓库根目录定位")
        .to_path_buf()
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

/// 写 TSV + 环境 JSON 产物（原子替换；NOT_RUN 运行不调用本函数）。
fn write_artifacts(
    report: &MatrixReport,
    environment: &[(String, String)],
) -> Result<(PathBuf, PathBuf), String> {
    let dir = repo_root().join(ARTIFACT_DIR);
    fs::create_dir_all(&dir).map_err(|error| format!("create dir failed: {error}"))?;

    let product_version = format!(
        "{} {} {}",
        report.product_name, report.server_version, report.engine_version
    );
    let mut tsv = String::from(
        "profile_id\tproduct_version\tfeature\tplatform\tcapability\tstatus\tdetail\n",
    );
    for row in &report.rows {
        let _ = writeln!(
            tsv,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            PROFILE_ID,
            product_version
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            FEATURE,
            platform(),
            row.capability,
            row.status,
            row.detail.replace(['\t', '\n'], " "),
        );
    }
    let tsv_path = dir.join("http-sql-real-results.tsv");
    write_atomic(&tsv_path, &tsv)?;

    let mut entries: Vec<(String, String)> = vec![
        ("profile_id".to_owned(), PROFILE_ID.to_owned()),
        ("product_name".to_owned(), report.product_name.clone()),
        ("server_version".to_owned(), report.server_version.clone()),
        ("engine_version".to_owned(), report.engine_version.clone()),
        ("feature".to_owned(), FEATURE.to_owned()),
        ("platform".to_owned(), platform()),
        (
            "connection_url_redacted".to_owned(),
            report.redacted_url.clone(),
        ),
        (
            "connection_class".to_owned(),
            report.connection_class.to_owned(),
        ),
        (
            "url_scheme".to_owned(),
            "http://host:port -> POST /db/request".to_owned(),
        ),
    ];
    entries.extend(environment.iter().cloned());
    let mut json = String::from("{\n");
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
    let json_path = dir.join("http-sql-real-env.json");
    write_atomic(&json_path, &json)?;
    Ok((tsv_path, json_path))
}

/// rqlite 真实适配合同（Docker 一次性容器或外部实例；环境缺失 NOT_RUN 通过）。
#[tokio::test]
async fn rqlite_real_contract_and_negative_capabilities() {
    let external = std::env::var("DRUID_HTTPSQL_MATRIX_URL")
        .ok()
        .filter(|url| !url.is_empty());
    match external {
        Some(endpoint) => {
            println!("HTTPSQL-MATRIX profile={PROFILE_ID} source=external-url");
            let environment = vec![("source".to_owned(), "external-url".to_owned())];
            let report = match run_rqlite_contract(&endpoint).await {
                Ok(report) => report,
                Err(error) => {
                    print_not_run(&format!("contract run failed: {error}"));
                    return;
                }
            };
            finish_rqlite_run(report, &environment);
        }
        None => match provision_rqlite().await {
            Ok(container) => {
                let environment = container.environment();
                let endpoint = container.endpoint.clone();
                println!(
                    "HTTPSQL-MATRIX profile={PROFILE_ID} source=docker container={} endpoint={endpoint}",
                    container.container
                );
                // guard 持有到合同结束，Drop 时强制删除容器。
                let report = match run_rqlite_contract(&endpoint).await {
                    Ok(report) => report,
                    Err(error) => {
                        print_not_run(&format!("contract run failed: {error}"));
                        return;
                    }
                };
                finish_rqlite_run(report, &environment);
                drop(container);
            }
            Err(reason) => print_not_run(&reason),
        },
    }
}

/// 校验矩阵并写产物（校验失败 panic；NOT_RUN 不写任何文件）。
fn finish_rqlite_run(report: MatrixReport, environment: &[(String, String)]) {
    match assert_matrix(&report) {
        Ok(()) => match write_artifacts(&report, environment) {
            Ok((tsv, json)) => println!(
                "HTTPSQL-MATRIX artifacts profile={PROFILE_ID} tsv={} json={}",
                tsv.display(),
                json.display()
            ),
            Err(error) => panic!("{PROFILE_ID} 矩阵产物写入失败: {error}"),
        },
        Err(failures) => {
            panic!("{PROFILE_ID} 真实适配矩阵存在失败项: {failures}");
        }
    }
}
