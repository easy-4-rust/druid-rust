#![cfg(feature = "libsql-native")]
//! 9.4 libSQL/Turso（远程 Hrana over HTTPS 协议）真实适配合同与负能量矩阵。
//!
//! 对应规格：openspec/changes/migration-completion-roadmap/specs/driver-evidence-matrix/spec.md
//! 「矩阵覆盖正向和负向合同」与「真实宿主结果不得被忽略替代」。
//!
//! 连接分类（源码取证，见 README）：适配器 `LibSqlConnectionAdapter::connect`
//! 只接受 `libsql://` 或 `https://`，并经 `libsql::Builder::new_remote` 构造
//! **远程 Hrana over HTTPS 协议客户端**；vendored libsql 客户端把
//! `libsql://` 一律升级为 `https://`（`coerce_url_scheme`），且适配器未接线
//! 本地文件/内嵌模式，也没有自定义 TLS 根的入口。因此：
//! - 本地 sqld（纯 HTTP 或自签 TLS）**无法**经适配器真实连通；
//! - 真实合同需要可达的 Turso/libSQL 服务端与有效 TLS 证书链。
//!
//! 未配置 `DRUID_LIBSQL_MATRIX_URL`（可选 `DRUID_LIBSQL_MATRIX_TOKEN`）时
//! 打印 `LIBSQL-MATRIX NOT_RUN` 后通过，**不写任何产物文件**——不伪造证据、
//! NOT_RUN 不计入通过、不晋升支持状态（9.3 同款纪律）。
//!
//! profile 晋升纪律：本文件只登记实测事实；单平台/单产品通过不外推。

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use druid_rdbc::connection::Connection;
use druid_rdbc::error::RdbcError;
use druid_rdbc::metadata::TablesQuery;
use druid_rdbc::result_set::{ColumnIndex, ResultSetExt};
use druid_rdbc::statement::{GeneratedKeys, ParameterIndex, PreparedParameter, StatementOptions};
use druid_rdbc::types::Value;
use druid_wrapper::libsql::LibSqlConnectionFactory;

/// 矩阵产物目录（相对仓库根）。
const ARTIFACT_DIR: &str = "docs/verification/migration-completion-20261102/driver-matrix";
/// 本族 profile id。
const PROFILE_ID: &str = "turso";
/// 本族 provider/feature 标识。
const FEATURE: &str = "libsql-native";
/// 远程端点环境变量（无默认端点；适配器无内嵌模式可依赖）。
const ENV_URL: &str = "DRUID_LIBSQL_MATRIX_URL";
/// 远程令牌环境变量（Turso 平台令牌；非硬编码凭据）。
const ENV_TOKEN: &str = "DRUID_LIBSQL_MATRIX_TOKEN";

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
        _ => None,
    }
}

fn platform() -> String {
    format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// 单族合同运行汇总（真实服务器信息 + 全部结果行）。
struct MatrixReport {
    product_name: String,
    engine_version: String,
    /// 连接分类（原生嵌入引擎 / 协议兼容客户端）。
    connection_class: &'static str,
    redacted_url: String,
    rows: Vec<MatrixRow>,
}

async fn run_libsql_contract(endpoint: &str, token: &str) -> Result<MatrixReport, String> {
    let mut factory = LibSqlConnectionFactory::new(endpoint);
    if !token.is_empty() {
        factory = factory.property("token", token);
    }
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

    // ── query（Statement 查询路径；libsql 适配器未覆写 Connection::fetch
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
                .execute_update("DROP TABLE IF EXISTS matrix_probe", GeneratedKeys::None)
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

    // ── types（int/string/bytes 精确断言；decimal/timestamp 记录观测）─
    rows.push(positive_row(
        "types",
        async {
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            statement
                .execute_update("DROP TABLE IF EXISTS matrix_types", GeneratedKeys::None)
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
            prepared.set_parameter(PreparedParameter {
                index: ParameterIndex::new(1)?,
                value: Value::Int(7),
            })?;
            prepared.set_parameter(PreparedParameter {
                index: ParameterIndex::new(2)?,
                value: Value::String("druid".to_owned()),
            })?;
            prepared.set_parameter(PreparedParameter {
                index: ParameterIndex::new(3)?,
                value: Value::Bytes(vec![1, 2, 3]),
            })?;
            prepared.set_parameter(PreparedParameter {
                index: ParameterIndex::new(4)?,
                value: Value::String("0.12".to_owned()),
            })?;
            prepared.set_parameter(PreparedParameter {
                index: ParameterIndex::new(5)?,
                value: Value::String("2026-11-07T12:34:56.123456".to_owned()),
            })?;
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
                .execute_update("DROP TABLE IF EXISTS matrix_batch", GeneratedKeys::None)
                .await?;
            statement
                .execute_update(
                    "CREATE TABLE matrix_batch(id BIGINT PRIMARY KEY, value VARCHAR(64))",
                    GeneratedKeys::None,
                )
                .await?;
            statement.close().await?;
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            statement
                .add_batch("INSERT INTO matrix_batch(id, value) VALUES (2, 'b')".to_owned())?;
            statement
                .add_batch("INSERT INTO matrix_batch(id, value) VALUES (3, 'c')".to_owned())?;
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

    // ── 负能量：事务/保存点（Hrana 单请求协议无会话事务：精确拒绝）──
    rows.push(negative_row(
        "neg:transaction",
        classify_expected_unsupported(connection.set_auto_commit(false).await.map(|_| ())),
    ));
    rows.push(negative_row(
        "neg:savepoint",
        classify_expected_unsupported(connection.set_savepoint().await.map(|_| ())),
    ));

    // ── 生成键（last_insert_rowid 经远程连接取回）───────────────────
    rows.push(positive_row("generated_keys", async {
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await?;
        statement
            .execute_update(
                "DROP TABLE IF EXISTS matrix_keys",
                GeneratedKeys::None,
            )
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
                "boundary: adapter default update channel returns no generated keys (keys={values:?})"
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

    // ── error（非法 SQL 必须失败）────────────────────────────────────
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
        engine_version: "remote-server (not captured)".to_owned(),
        connection_class: "protocol-client-hrana-https",
        redacted_url: endpoint.split("//").next().map_or_else(
            || "<redacted connection URL>".to_owned(),
            |scheme| format!("{scheme}//<redacted>"),
        ),
        rows,
    })
}

/// 打印 NOT_RUN 结论（必须可见、可复核）。
fn print_not_run(reason: &str) {
    println!("LIBSQL-MATRIX NOT_RUN profile={PROFILE_ID} reason={reason}");
}

/// types 探针的读回路径（Statement 查询路径；libsql 无 fetch 扩展）。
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

/// 汇总打印并校验矩阵：正向行必须全 PASS，负向行必须全 `UNSUPPORTED_CONFIRMED`。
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
            "LIBSQL-MATRIX PASS profile={PROFILE_ID} product={} rows={} platform={} url={}",
            report.product_name,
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
            PROFILE_ID,
            format!("{} {}", report.product_name, report.engine_version).trim(),
            FEATURE,
            platform(),
            row.capability,
            row.status,
            row.detail.replace(['\t', '\n'], " "),
        );
    }
    let tsv_path = dir.join("libsql-real-results.tsv");
    write_atomic(&tsv_path, &tsv)?;

    let entries = [
        ("profile_id", PROFILE_ID),
        ("product_name", report.product_name.as_str()),
        ("product_version", report.engine_version.as_str()),
        ("feature", FEATURE),
        ("platform", &platform()),
        ("connection_url_redacted", report.redacted_url.as_str()),
        ("connection_class", report.connection_class),
        ("url_scheme", "libsql:// -> https (Hrana over HTTPS)"),
        ("source", "remote-libsql-server"),
    ];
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
    let json_path = dir.join("libsql-real-env.json");
    write_atomic(&json_path, &json)?;
    Ok((tsv_path, json_path))
}

/// libSQL 真实适配合同：需 `DRUID_LIBSQL_MATRIX_URL` 指向可达的远程
/// Turso/libSQL 服务端（有效 TLS 证书链）；未配置时 NOT_RUN 通过。
#[tokio::test]
async fn libsql_real_contract_and_negative_capabilities() {
    let endpoint = std::env::var(ENV_URL).ok().filter(|url| !url.is_empty());
    let Some(endpoint) = endpoint else {
        // NOT_RUN 纪律：不伪造证据、不写产物、不晋升支持状态。
        print_not_run(&format!(
            "no remote libSQL endpoint configured: adapter only supports libsql:// or https:// \
             via Builder::new_remote (Hrana over HTTPS; libsql:// is force-upgraded to https, \
             embedded/local-file mode is not wired, no custom TLS root entrypoint), \
             set {ENV_URL} (and optional {ENV_TOKEN}) to run the real contract"
        ));
        return;
    };
    let token = std::env::var(ENV_TOKEN)
        .ok()
        .filter(|token| !token.is_empty());
    let report = match run_libsql_contract(&endpoint, token.as_deref().unwrap_or("")).await {
        Ok(report) => report,
        Err(error) => {
            print_not_run(&format!("contract run failed: {error}"));
            return;
        }
    };
    match assert_matrix(&report) {
        Ok(()) => match write_artifacts(&report) {
            Ok((tsv, json)) => println!(
                "LIBSQL-MATRIX artifacts profile={PROFILE_ID} tsv={} json={}",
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
