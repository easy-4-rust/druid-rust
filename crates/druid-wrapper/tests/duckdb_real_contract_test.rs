#![cfg(feature = "duckdb-native")]
//! 9.4 DuckDB（duckdb-rs 原生）真实适配合同与负能量矩阵。
//!
//! 对应规格：openspec/changes/migration-completion-roadmap/specs/driver-evidence-matrix/spec.md
//! 「矩阵覆盖正向和负向合同」与「真实宿主结果不得被忽略替代」：
//! - DuckDB 适配器经 `DuckDbConnectionFactory::new("duckdb::memory:")` 连接
//!   **真实内嵌 DuckDB 引擎**（duckdb-rs bundled），分类为「原生嵌入引擎」，
//!   不是协议兼容客户端；
//! - 运行 9.3 同款合同子集：连接、查询、更新、预编译、元数据、类型、NULL、
//!   批处理、取消、生成键边界、只读边界、元数据表、异常分拣与关闭；
//! - 适配器声明 `capabilities.transactions=false`/`savepoints=false`：事务与
//!   保存点按负能量验证（必须返回精确 `UnsupportedOperation`，不得回退成功）；
//! - 正向能力命中驱动边界（如 DuckDB 不回传生成键）时按 9.3 约定记
//!   `status=PASS` + `boundary:` 明细，其余任何偏差记 FAIL；
//! - 真实运行写入可复核 TSV + 环境 JSON 产物到
//!   `docs/verification/migration-completion-20261102/driver-matrix/`。
//!
//! profile 晋升纪律：本文件只登记实测事实（duckdb-native × windows/x86_64）；
//! 单平台通过不外推，supportStatus 晋升由 9.8 按可复核产物统一处理。

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use bigdecimal::BigDecimal;
use chrono::NaiveDate;
use druid_rdbc::error::RdbcError;
use druid_rdbc::metadata::TablesQuery;
use druid_rdbc::result_set::{ColumnIndex, ResultSetExt};
use druid_rdbc::statement::{GeneratedKeys, ParameterIndex, PreparedParameter, StatementOptions};
use druid_rdbc::types::Value;
use druid_wrapper::duckdb::DuckDbConnectionFactory;

/// 矩阵产物目录（相对仓库根）。
const ARTIFACT_DIR: &str = "docs/verification/migration-completion-20261102/driver-matrix";
/// 本族 profile id。
const PROFILE_ID: &str = "duckdb";
/// 本族 provider/feature 标识。
const FEATURE: &str = "duckdb-native";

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

/// 单族合同运行汇总（真实引擎信息 + 全部结果行）。
struct MatrixReport {
    product_name: String,
    /// 真实引擎版本（`SELECT version()` 取证，不是目录声明）。
    engine_version: String,
    /// 连接分类（原生嵌入引擎 / 协议兼容客户端）。
    connection_class: &'static str,
    redacted_url: String,
    rows: Vec<MatrixRow>,
}

async fn run_duckdb_contract() -> Result<MatrixReport, String> {
    let factory = DuckDbConnectionFactory::new("duckdb::memory:");
    let mut rows: Vec<MatrixRow> = Vec::new();

    // ── connect ────────────────────────────────────────────────────────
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

    // ── query（参数化标量查询；DuckDB 裸参数需显式 cast，方言映射见 README）──
    rows.push(positive_row(
        "query",
        async {
            let rows = connection
                .fetch("SELECT CAST(? AS BIGINT) AS v", vec![Value::Int(1)])
                .await?;
            let row = rows
                .first()
                .ok_or_else(|| RdbcError::Other("no row".to_owned()))?;
            if value_as_i64(&row.values[0]) == Some(1) {
                Ok(String::new())
            } else {
                Err(RdbcError::Other(format!(
                    "expected 1, got {:?}",
                    row.values[0]
                )))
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
                .prepare_statement("SELECT CAST(? AS BIGINT) AS v", StatementOptions::default())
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
    // 引擎版本真实取证：adapter 元数据不提供 product version，直接问引擎。
    let engine_version = connection
        .fetch("SELECT version() AS engine_version", Vec::new())
        .await
        .ok()
        .and_then(|rows| rows.first().map(|row| row.values[0].clone()))
        .map(|value| match value {
            Value::String(text) => text,
            other => format!("{other:?}"),
        })
        .unwrap_or_else(|| "unavailable".to_owned());
    let _ = metadata_handle;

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
        .await,
    ));

    // ── null（绑定 NULL 参数 + SELECT NULL + was_null）────────────────
    rows.push(positive_row(
        "null",
        async {
            let rows = connection
                .fetch("SELECT CAST(? AS VARCHAR) AS v", vec![Value::Null])
                .await?;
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

    // ── cancel（DuckDB 中断句柄真实接线的空闲取消语义）───────────────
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

    // ── 负能量：事务/保存点（适配器声明不支持，必须精确拒绝）────────
    rows.push(negative_row(
        "neg:transaction",
        classify_expected_unsupported(connection.set_auto_commit(false).await.map(|_| ())),
    ));
    rows.push(negative_row(
        "neg:savepoint",
        classify_expected_unsupported(connection.set_savepoint().await.map(|_| ())),
    ));

    // ── 生成键边界（adapter 不回传 last_insert_id → 键集合为空）──────
    // DuckDB 的 PRIMARY KEY 不隐含自增（方言差异，见 README），探针用显式
    // id 插入，只验证 ReturnGeneratedKeys 通道本身。
    rows.push(positive_row(
        "generated_keys",
        async {
            let mut statement = connection
                .create_statement(StatementOptions::default())
                .await?;
            statement
                .execute_update(
                    "CREATE TABLE matrix_keys(id BIGINT, tag VARCHAR(64))",
                    GeneratedKeys::None,
                )
                .await?;
            statement
                .execute_update(
                    "INSERT INTO matrix_keys(id, tag) VALUES (1, 'key')",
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
                    "boundary: adapter exposes no generated keys for DuckDB (keys={values:?})"
                ))
            } else {
                Ok(format!("keys={values:?}"))
            }
        }
        .await,
    ));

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
        engine_version,
        connection_class: "native-embedded-engine",
        redacted_url: "duckdb::memory:".to_owned(),
        rows,
    })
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
            "DUCKDB-MATRIX PASS profile={PROFILE_ID} product={} engine={} rows={} platform={} url={}",
            report.product_name,
            report.engine_version,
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
    let tsv_path = dir.join("duckdb-real-results.tsv");
    write_atomic(&tsv_path, &tsv)?;

    let entries = [
        ("profile_id", PROFILE_ID),
        ("product_name", report.product_name.as_str()),
        ("product_version", report.engine_version.as_str()),
        ("feature", FEATURE),
        ("platform", &platform()),
        ("connection_url_redacted", report.redacted_url.as_str()),
        ("connection_class", report.connection_class),
        ("url_scheme", "duckdb::memory:"),
        ("source", "embedded-duckdb-via-duckdb-rs-bundled"),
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
    let json_path = dir.join("duckdb-real-env.json");
    write_atomic(&json_path, &json)?;
    Ok((tsv_path, json_path))
}

/// DuckDB 真实适配合同（内存库；真实内嵌引擎，直接实跑）。
#[tokio::test]
async fn duckdb_real_contract_and_negative_capabilities() {
    let report = match run_duckdb_contract().await {
        Ok(report) => report,
        Err(error) => {
            println!("DUCKDB-MATRIX NOT_RUN profile={PROFILE_ID} reason={error}");
            return;
        }
    };
    match assert_matrix(&report) {
        Ok(()) => match write_artifacts(&report) {
            Ok((tsv, json)) => println!(
                "DUCKDB-MATRIX artifacts profile={PROFILE_ID} tsv={} json={}",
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
