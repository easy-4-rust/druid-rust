//! migration-completion-roadmap 任务 4.2：按方言执行 SQL parse → format →
//! parameterize → wall 四列 Java 差分，复核 Doris BUCKETS 等特殊输入的错误合同，
//! 并验证「sqlparser 解析成功 ≠ Java 保真」不被误报为 MATCH。
//!
//! 语料：55 个代表性输入，覆盖 DB2 / Doris / MySQL / Oracle / PostgreSQL /
//! SQLServer 六组方言（含 wall 负例与 Doris `DISTRIBUTED BY HASH ... BUCKETS`
//! 错误合同探针）。Java oracle 为 druid-1.2.28（Maven Central jar + sources jar
//! 提取源码）live 运行；Rust 侧走公共 API（`SqlUtils` / `WallUtils` / 各方言
//! `WallProvider`）。
//!
//! - 默认测试：Rust 四列采集器，可脱离 Java 环境运行并锁定结构性不变量。
//! - `#[ignore]` 测试：live differential——编译并运行本目录 fixture 中的
//!   `SqlFourColumnOracle`，逐 case 逐列生成 MATCH/JAVA_ONLY_OK/RUST_ONLY_OK/
//!   DIFFERENT/BOTH_ERR 状态，与冻结的期望状态矩阵比对后写全部原始 TSV。
//!
//! 对应 Java 入口：
//! - parse：`com.alibaba.druid.sql.SQLUtils#parseStatements`
//! - format：`com.alibaba.druid.sql.SQLUtils#format`
//! - parameterize：`com.alibaba.druid.sql.visitor.ParameterizedOutputVisitorUtils#parameterize`
//! - wall：`com.alibaba.druid.wall.WallUtils#isValidateXxx`（doris 在 1.2.28 无
//!   专属 WallProvider，双侧均以 MySQL 族 provider 回退并显式标注）

use druid::sql::{DbType, MySqlWallProvider, SqlUtils, WallUtils};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;

const CORPUS: &str = include_str!("fixtures/sql_four_column/cases.tsv");
const CORPUS_SHA: &str = "2d59b91c7bc9c00f31cf06dd4846438d0738ad61c780cda3607ef2d21cdc5385";
const ORACLE_SOURCE: &str = include_str!("fixtures/sql_four_column/SqlFourColumnOracle.java");
const ORACLE_SOURCE_SHA: &str = "3fa5127bbffd5c02e1c89591f961ff305b956a1bad29226118c45f6c546dc183";

/// 冻结的 Druid 1.2.28 源码 SHA-256（从 Maven Central sources jar 解出）。
const JAVA_SOURCE_SHAS: &[(&str, &str)] = &[
    (
        "com/alibaba/druid/DbType.java",
        "5f273ca9caa5e14a20d9dba237b12ebf511abbef0e59e25207285ab7eb48a37d",
    ),
    (
        "com/alibaba/druid/wall/WallUtils.java",
        "190b067c412beb85579865a7e3cd65f1a74d65ac52b51c141a1e59edc6fe6c22",
    ),
    (
        "com/alibaba/druid/sql/SQLUtils.java",
        "445f8eb9d74684422a32af5eaf75b45836b6772f928a6c666e1d53646ccb312c",
    ),
    (
        "com/alibaba/druid/sql/visitor/ParameterizedOutputVisitorUtils.java",
        "01520eb1610ee02267187b0f2f38ce4954b8f7180582ae3b13efb90a365ec280",
    ),
    (
        "com/alibaba/druid/sql/dialect/starrocks/parser/StarRocksCreateTableParser.java",
        "4f6bb30726050dea6379ba7742ab0d9864891d30d689d629cb873436a4abc28f",
    ),
    (
        "com/alibaba/druid/sql/dialect/doris/parser/DorisCreateTableParser.java",
        "22235c291e9a420536733a40ca4332035e3c5e7f70a75e726bbbdf16c84307ee",
    ),
    (
        "com/alibaba/druid/sql/dialect/doris/parser/DorisStatementParser.java",
        "775f5a0d08b4928289bc8297d1ee24e12cf484a82ba272b68af5ae38295d4787",
    ),
];

/// oracle jar：Maven Central `com.alibaba.druid:druid:1.2.28`。
const JAVA_JAR_SHA: &str = "c4cec3792390a2bbe6020d59be52160fd38d15de0f00dc52702eb91128c695a5";

// ---------------------------------------------------------------------------
// 语料
// ---------------------------------------------------------------------------

struct Case {
    id: &'static str,
    db_type: DbType,
    db_type_name: &'static str,
    sql: &'static str,
}

fn corpus() -> Vec<Case> {
    assert_eq!(
        format!("{:x}", Sha256::digest(CORPUS.as_bytes())),
        CORPUS_SHA,
        "corpus fixture drifted; update CORPUS_SHA together with the report"
    );
    let mut cases = Vec::new();
    for line in CORPUS.lines().skip(1) {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 3, "corpus row must be id\\tdb_type\\tsql");
        let db_type =
            DbType::of(fields[1]).unwrap_or_else(|| panic!("unknown db_type {}", fields[1]));
        cases.push(Case {
            id: fields[0],
            db_type,
            db_type_name: fields[1],
            sql: fields[2],
        });
    }
    assert_eq!(
        cases.len(),
        55,
        "corpus must keep the full 55-case denominator"
    );
    cases
}

/// TSV 单元格转义，与 Java oracle `escape` 逐字符一致。
fn escape_cell(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

// ---------------------------------------------------------------------------
// Rust 四列采集器
// ---------------------------------------------------------------------------

struct RustRow {
    case_id: &'static str,
    db_type_name: &'static str,
    parse_ok: bool,
    parse_count: usize,
    parse_error: String,
    format_ok: bool,
    format_out: String,
    param_out: String,
    wall_valid: Result<bool, String>,
    wall_provider: &'static str,
}

fn rust_wall(db_type: DbType, sql: &str) -> (Result<bool, String>, &'static str) {
    let decision = match db_type {
        DbType::Db2 => WallUtils::is_validate_db2(sql),
        DbType::PostgreSql => WallUtils::is_validate_postgres(sql),
        DbType::MySql => WallUtils::is_validate_my_sql(sql),
        DbType::Oracle => WallUtils::is_validate_oracle(sql),
        DbType::SqlServer => WallUtils::is_validate_sql_server(sql),
        // Java 1.2.28 无 Doris WallProvider；Doris 方言族为 MySQL
        // （DorisStatementParser extends StarRocksStatementParser），双侧同以
        // MySQL provider 回退，结果标注 mysql_fallback，不计入原生 wall 合同。
        DbType::Doris => MySqlWallProvider::new().check_valid(sql),
        _ => return (Err("no wall provider for this db_type".to_owned()), "none"),
    };
    let provider = match db_type {
        DbType::Doris => "mysql_fallback",
        DbType::Db2 => "db2",
        DbType::PostgreSql => "postgresql",
        DbType::MySql => "mysql",
        DbType::Oracle => "oracle",
        DbType::SqlServer => "sqlserver",
        _ => "none",
    };
    (decision.map_err(|error| error.to_string()), provider)
}

fn rust_rows() -> Vec<RustRow> {
    corpus()
        .into_iter()
        .map(|case| {
            let (wall_valid, wall_provider) = rust_wall(case.db_type, case.sql);
            let (parse_ok, parse_count, parse_error, format_ok, format_out, param_out) =
                match SqlUtils::parse_statements(case.sql, case.db_type) {
                    Ok(statements) => {
                        let format = SqlUtils::format(case.sql, case.db_type);
                        (
                            true,
                            statements.len(),
                            String::new(),
                            format.is_ok(),
                            format.unwrap_or_default(),
                            SqlUtils::parameterize(case.sql),
                        )
                    }
                    Err(error) => (
                        false,
                        0,
                        error.to_string(),
                        false,
                        String::new(),
                        SqlUtils::parameterize(case.sql),
                    ),
                };
            RustRow {
                case_id: case.id,
                db_type_name: case.db_type_name,
                parse_ok,
                parse_count,
                parse_error,
                format_ok,
                format_out,
                param_out,
                wall_valid,
                wall_provider,
            }
        })
        .collect()
}

fn rust_results_tsv(rows: &[RustRow]) -> String {
    let mut out = String::from(
        "case_id\tdb_type\tparse_ok\tparse_count\tparse_error\tformat_ok\tformat_out\tparam_out\twall_valid\twall_provider\n",
    );
    for row in rows {
        let wall = match &row.wall_valid {
            Ok(valid) => valid.to_string(),
            Err(error) => format!("ERR: {error}"),
        };
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            row.case_id,
            row.db_type_name,
            row.parse_ok,
            row.parse_count,
            escape_cell(&row.parse_error),
            row.format_ok,
            escape_cell(&row.format_out),
            escape_cell(&row.param_out),
            wall,
            row.wall_provider,
        );
    }
    out
}

fn output_dir(label: &str) -> PathBuf {
    match std::env::var_os("DRUID_JAVA_ORACLE_WORK_DIR") {
        Some(dir) => {
            let path = PathBuf::from(dir).join(format!(
                "sql-four-column-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("system clock before UNIX_EPOCH")
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).expect("create output dir");
            path
        }
        None => std::env::temp_dir(),
    }
}

// ---------------------------------------------------------------------------
// 默认测试：Rust 采集器不变量（不依赖 Java 环境）
// ---------------------------------------------------------------------------

#[test]
fn rust_four_column_matrix_is_reproducible() {
    let first = rust_rows();
    let second = rust_rows();
    assert_eq!(first.len(), 55, "full denominator must be collected");

    // 采集器必须确定性：同一语料两次采集结果逐字节一致。
    assert_eq!(rust_results_tsv(&first), rust_results_tsv(&second));

    let mut by_dialect: BTreeMap<&str, usize> = BTreeMap::new();
    for row in &first {
        *by_dialect.entry(row.db_type_name).or_insert(0) += 1;
        // parse 与 wall 是错误合同列：每行必须产生明确判定，不允许悬空。
        if row.db_type_name == "doris" {
            assert!(
                row.wall_provider == "mysql_fallback",
                "doris wall must be the labeled mysql-family fallback"
            );
        } else {
            assert!(
                row.wall_valid.is_ok(),
                "wall column must produce a decision for {}",
                row.case_id
            );
        }
    }
    assert_eq!(
        by_dialect,
        BTreeMap::from([
            ("db2", 7),
            ("doris", 7),
            // 15 个 MySQL 原生用例 + doris_buckets_via_mysql_type 方言路由探针。
            ("mysql", 16),
            ("oracle", 8),
            ("postgresql", 9),
            ("sqlserver", 8),
        ]),
        "dialect coverage contract"
    );

    // wall 列的行为差分（如 always-true 拦截）由 live differential 冻结；
    // 采集器只锁定「每个 wall 行都有判定」这一结构性合同。

    let dir = output_dir("collector");
    let path = dir.join("rust-results.tsv");
    std::fs::write(&path, rust_results_tsv(&first)).expect("write rust-results.tsv");
    println!("rust four-column matrix written to {}", path.display());
}

// ---------------------------------------------------------------------------
// live differential（需要冻结 Druid 1.2.28 环境）
// ---------------------------------------------------------------------------

fn required(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("{name} is required")))
}

fn tool(home: &std::path::Path, name: &str) -> PathBuf {
    home.join("bin").join(if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    })
}

fn run(output: &std::path::Path, label: &str, command: &mut Command) {
    let result = command.output().expect("start oracle tool");
    std::fs::write(output.join(format!("{label}.stdout")), &result.stdout).unwrap();
    std::fs::write(output.join(format!("{label}.stderr")), &result.stderr).unwrap();
    std::fs::write(
        output.join(format!("{label}.exit")),
        result.status.to_string(),
    )
    .unwrap();
    assert!(
        result.status.success(),
        "{label} failed: {}",
        output.display()
    );
}

struct JavaRow {
    parse_ok: bool,
    parse_count: usize,
    format_ok: bool,
    format_out: String,
    param_out: String,
    wall_valid: String,
    wall_provider: String,
}

fn parse_java_results(content: &str) -> BTreeMap<String, JavaRow> {
    let mut lines = content.lines();
    assert_eq!(
        lines.next(),
        Some(
            "case_id\tparse_ok\tparse_stmt_count\tparse_stmt_types\tparse_error\tformat_ok\tformat_out\tparam_ok\tparam_out\twall_valid\twall_provider"
        ),
        "java results header"
    );
    let mut rows = BTreeMap::new();
    for line in lines {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 11, "java row must have 11 columns");
        rows.insert(
            fields[0].to_owned(),
            JavaRow {
                parse_ok: fields[1] == "true",
                parse_count: fields[2].parse().expect("parse_stmt_count"),
                format_ok: fields[5] == "true",
                format_out: fields[6].to_owned(),
                param_out: fields[8].to_owned(),
                wall_valid: fields[9].to_owned(),
                wall_provider: fields[10].to_owned(),
            },
        );
    }
    rows
}

/// 单列比较状态。MATCH 表示双侧判定一致；JAVA_ONLY_OK / RUST_ONLY_OK 是
/// 「sqlparser 成功 ≠ Java 保真」的直接实例；DIFFERENT 表示双侧都有输出但不同；
/// BOTH_ERR 表示双侧都拒绝（错误合同方向一致，消息不比对）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Match,
    BothErr,
    JavaOnlyOk,
    RustOnlyOk,
    Different,
}

impl Status {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Match => "MATCH",
            Self::BothErr => "BOTH_ERR",
            Self::JavaOnlyOk => "JAVA_ONLY_OK",
            Self::RustOnlyOk => "RUST_ONLY_OK",
            Self::Different => "DIFFERENT",
        }
    }
}

fn compare_column(java_ok: bool, rust_ok: bool, java_value: &str, rust_value: &str) -> Status {
    match (java_ok, rust_ok) {
        (true, true) => {
            if java_value == rust_value {
                Status::Match
            } else {
                Status::Different
            }
        }
        (false, false) => Status::BothErr,
        (true, false) => Status::JavaOnlyOk,
        (false, true) => Status::RustOnlyOk,
    }
}

/// 冻结的期望状态矩阵（2026-11-08 live run，druid-1.2.28 jar + sources jar）。
///
/// 每行 `case_id → [parse, format, parameterize, wall]`。任何状态漂移（例如
/// 某个 JAVA_ONLY_OK 变成 MATCH，或 always-true 拦截从 DIFFERENT 变 MATCH）
/// 都必须同步更新本表与差分报告，防止「sqlparser 成功」被静默记成 Java 保真。
const FROZEN_STATUSES: &[(&str, [&str; 4])] = &[
    (
        "mysql_select_basic",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "mysql_select_limit",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "mysql_insert_multi",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("mysql_update", ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"]),
    ("mysql_delete", ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"]),
    (
        "mysql_backtick_ident",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "mysql_wall_always_true",
        // D1 修复（2026-11-08）：OR 恒真 whole-condition 求值对齐 Java，
        // wall 从 DIFFERENT 变为 MATCH。
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("mysql_wall_drop", ["MATCH", "MATCH", "MATCH", "MATCH"]),
    ("mysql_wall_truncate", ["MATCH", "MATCH", "MATCH", "MATCH"]),
    (
        "mysql_wall_multi_stmt",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "mysql_wall_union_bypass",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "mysql_wall_exec_comment",
        ["MATCH", "DIFFERENT", "MATCH", "MATCH"],
    ),
    (
        "mysql_multi_stmt_format",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "mysql_group_by_ordinal",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "mysql_geometry_column",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "oracle_rownum",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("oracle_dual", ["MATCH", "DIFFERENT", "MATCH", "MATCH"]),
    ("oracle_merge", ["MATCH", "DIFFERENT", "MATCH", "DIFFERENT"]),
    ("oracle_hint", ["MATCH", "DIFFERENT", "MATCH", "MATCH"]),
    (
        "oracle_connect_by",
        ["JAVA_ONLY_OK", "JAVA_ONLY_OK", "DIFFERENT", "DIFFERENT"],
    ),
    ("oracle_rollup", ["MATCH", "DIFFERENT", "MATCH", "MATCH"]),
    (
        "oracle_wall_always_true",
        // D1 修复（2026-11-08）：wall 从 DIFFERENT 变为 MATCH。
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("oracle_wall_drop", ["MATCH", "MATCH", "MATCH", "MATCH"]),
    (
        "pg_limit_offset",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("pg_returning", ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"]),
    ("pg_cast", ["MATCH", "DIFFERENT", "MATCH", "MATCH"]),
    ("pg_cte", ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"]),
    ("pg_dollar_quote", ["MATCH", "DIFFERENT", "MATCH", "MATCH"]),
    ("pg_array", ["MATCH", "MATCH", "DIFFERENT", "MATCH"]),
    (
        "pg_for_update_skip_locked",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "pg_wall_always_true",
        // D1 修复（2026-11-08）：wall 从 DIFFERENT 变为 MATCH。
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("pg_wall_drop", ["MATCH", "MATCH", "MATCH", "MATCH"]),
    ("mssql_top", ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"]),
    (
        "mssql_top_percent_ties",
        // D7 修复（2026-11-08）：wall 对 `TOP n [PERCENT] WITH TIES` 按 Java
        // sqlserver 解析合同拒绝，wall 列从 DIFFERENT 变为 MATCH；parse/
        // parameterize 列维持 RUST_ONLY_OK（sqlparser 宽于 Java 的解析面，
        // 修复范围限定在 wall 合同）。
        ["RUST_ONLY_OK", "MATCH", "RUST_ONLY_OK", "MATCH"],
    ),
    (
        "mssql_bracket_ident",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("mssql_nolock", ["MATCH", "DIFFERENT", "MATCH", "MATCH"]),
    (
        "mssql_cross_apply",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "mssql_n_string",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "mssql_wall_always_true",
        // D1 修复（2026-11-08）：wall 从 DIFFERENT 变为 MATCH。
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("mssql_wall_drop", ["MATCH", "MATCH", "MATCH", "MATCH"]),
    (
        "db2_fetch_first",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("db2_current_date", ["MATCH", "DIFFERENT", "MATCH", "MATCH"]),
    ("db2_cte", ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"]),
    ("db2_values", ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"]),
    ("db2_for_update", ["MATCH", "DIFFERENT", "MATCH", "MATCH"]),
    (
        "db2_wall_always_true",
        // D1 修复（2026-11-08）：wall 从 DIFFERENT 变为 MATCH。
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("db2_wall_drop", ["MATCH", "MATCH", "MATCH", "MATCH"]),
    (
        "doris_create_buckets",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "doris_create_buckets_auto",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "doris_create_dup_key",
        ["JAVA_ONLY_OK", "JAVA_ONLY_OK", "DIFFERENT", "MATCH"],
    ),
    (
        "doris_create_buckets_zero",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "doris_create_buckets_missing",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    ("doris_insert", ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"]),
    (
        "doris_select_backtick",
        ["MATCH", "DIFFERENT", "DIFFERENT", "MATCH"],
    ),
    (
        "doris_buckets_via_mysql_type",
        ["BOTH_ERR", "JAVA_ONLY_OK", "RUST_ONLY_OK", "MATCH"],
    ),
];

#[test]
#[ignore = "requires frozen Druid 1.2.28 source root, JDK and druid-1.2.28.jar classpath"]
fn pinned_java_and_rust_compare_four_columns() {
    let root = required("DRUID_JAVA_ORACLE_ROOT");
    let home = required("DRUID_JAVA_ORACLE_JAVA_HOME");
    let classpath = std::env::var_os("DRUID_JAVA_ORACLE_CLASSPATH").expect("frozen classpath");
    let output = required("DRUID_JAVA_ORACLE_WORK_DIR").join(format!(
        "sql-four-column-live-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock before UNIX_EPOCH")
            .as_nanos()
    ));
    std::fs::create_dir_all(&output).unwrap();

    // 证据链：冻结源码 SHA、oracle jar SHA、语料 SHA、oracle fixture SHA。
    assert_eq!(
        format!("{:x}", Sha256::digest(CORPUS.as_bytes())),
        CORPUS_SHA
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(ORACLE_SOURCE.as_bytes())),
        ORACLE_SOURCE_SHA,
        "oracle fixture drifted; update ORACLE_SOURCE_SHA"
    );
    let mut pins = String::from("path\tsha256\n");
    for (path, sha) in JAVA_SOURCE_SHAS {
        let file = root.join(path);
        let actual = format!("{:x}", Sha256::digest(std::fs::read(&file).unwrap()));
        assert_eq!(&actual, sha, "frozen source {path} drifted");
        let _ = writeln!(pins, "{path}\t{sha}");
    }
    let _ = writeln!(pins, "druid-1.2.28.jar\t{JAVA_JAR_SHA}");
    std::fs::write(output.join("tested-source-sha256.tsv"), pins).unwrap();
    std::fs::write(output.join("inputs.tsv"), CORPUS).unwrap();

    run(&output, "rust-toolchain", Command::new("rustc").arg("-Vv"));

    // fixture oracle：直接以受 SHA 锁定的 fixture 源编译，避免 env root
    // 与 fixture 双份源码漂移。
    let fixture_source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sql_four_column/SqlFourColumnOracle.java");
    run(
        &output,
        "javac",
        Command::new(tool(&home, "javac"))
            .args(["-encoding", "UTF-8", "-cp"])
            .arg(&classpath)
            .arg("-d")
            .arg(&output)
            .arg(&fixture_source),
    );
    let mut paths = vec![output.clone()];
    paths.extend(std::env::split_paths(&classpath));
    run(
        &output,
        "java",
        Command::new(tool(&home, "java"))
            .arg(format!("-Djava.io.tmpdir={}", output.display()))
            .arg("-cp")
            .arg(std::env::join_paths(paths).unwrap())
            .arg("SqlFourColumnOracle")
            .arg(output.join("inputs.tsv"))
            .arg(output.join("java-results.tsv")),
    );

    let java =
        parse_java_results(&std::fs::read_to_string(output.join("java-results.tsv")).unwrap());
    let rust_rows = rust_rows();
    std::fs::write(
        output.join("rust-results.tsv"),
        rust_results_tsv(&rust_rows),
    )
    .unwrap();

    let mut comparison = String::from("case_id\tcolumn\tstatus\tjava_value\trust_value\n");
    let mut counts: BTreeMap<&'static str, BTreeMap<&'static str, usize>> = BTreeMap::new();
    let mut observed: BTreeMap<String, [&'static str; 4]> = BTreeMap::new();
    for row in &rust_rows {
        let java_row = java
            .get(row.case_id)
            .unwrap_or_else(|| panic!("java results missing case {}", row.case_id));

        // ---- parse 列 ----
        let parse_status = compare_column(
            java_row.parse_ok,
            row.parse_ok,
            &java_row.parse_count.to_string(),
            &row.parse_count.to_string(),
        );
        // Java 与 Rust 的 AST 平台不同（Druid AST vs sqlparser），语句类型名
        // 不做比对；错误合同方向（成功/失败）与语句数量才是差分对象。
        let java_parse_cell = format!(
            "parse_ok={} count={}",
            java_row.parse_ok, java_row.parse_count
        );
        let rust_parse_cell = format!(
            "parse_ok={} count={} err={}",
            row.parse_ok,
            row.parse_count,
            escape_cell(&row.parse_error)
        );
        let _ = writeln!(
            comparison,
            "{}\tparse\t{}\t{}\t{}",
            row.case_id,
            parse_status.as_str(),
            java_parse_cell,
            rust_parse_cell,
        );

        // ---- format 列 ----
        let format_status = compare_column(
            java_row.format_ok,
            row.format_ok,
            &java_row.format_out,
            &row.format_out,
        );
        let _ = writeln!(
            comparison,
            "{}\tformat\t{}\t{}\t{}",
            row.case_id,
            format_status.as_str(),
            if java_row.format_ok {
                java_row.format_out.clone()
            } else {
                String::new()
            },
            escape_cell(&row.format_out),
        );

        // ---- parameterize 列 ----
        // Java 是 AST 参数化（含方言 pretty 布局），Rust 是词法参数化（保留原
        // 空白）；两侧输出仅在「字面量替换位置 + 空白」都一致时才 MATCH。
        let param_status =
            compare_column(java_row.parse_ok, true, &java_row.param_out, &row.param_out);
        let _ = writeln!(
            comparison,
            "{}\tparameterize\t{}\t{}\t{}",
            row.case_id,
            param_status.as_str(),
            java_row.param_out,
            escape_cell(&row.param_out),
        );

        // ---- wall 列 ----
        let java_wall = java_row.wall_valid.parse::<bool>().ok();
        let rust_wall = row.wall_valid.clone().ok();
        let wall_status = match (java_wall, rust_wall) {
            (Some(java_valid), Some(rust_valid)) => {
                if java_valid == rust_valid {
                    Status::Match
                } else {
                    Status::Different
                }
            }
            (None, None) => Status::BothErr,
            (Some(_), None) => Status::JavaOnlyOk,
            (None, Some(_)) => Status::RustOnlyOk,
        };
        let rust_wall_cell = match row.wall_valid {
            Ok(valid) => format!("{}={}", row.wall_provider, valid),
            Err(ref error) => format!("{}=ERR:{}", row.wall_provider, escape_cell(error)),
        };
        let _ = writeln!(
            comparison,
            "{}\twall\t{}\t{}={}\t{}",
            row.case_id,
            wall_status.as_str(),
            java_row.wall_provider,
            java_row.wall_valid,
            rust_wall_cell,
        );

        for (column, status) in [
            ("parse", parse_status),
            ("format", format_status),
            ("parameterize", param_status),
            ("wall", wall_status),
        ] {
            *counts
                .entry(column)
                .or_default()
                .entry(status.as_str())
                .or_insert(0) += 1;
        }
        observed.insert(
            row.case_id.to_owned(),
            [
                parse_status.as_str(),
                format_status.as_str(),
                param_status.as_str(),
                wall_status.as_str(),
            ],
        );
    }
    std::fs::write(output.join("comparison.tsv"), &comparison).unwrap();

    // 与冻结状态矩阵比对：任何漂移都是回归，必须先更新矩阵与报告再合入。
    assert_eq!(
        observed.len(),
        FROZEN_STATUSES.len(),
        "denominator drift: observed {} cases, frozen {}",
        observed.len(),
        FROZEN_STATUSES.len()
    );
    for (case_id, expected) in FROZEN_STATUSES {
        let actual = observed
            .get(*case_id)
            .unwrap_or_else(|| panic!("frozen case {case_id} missing from observed"));
        assert_eq!(
            actual, expected,
            "status drift for {case_id}: observed {actual:?}, frozen {expected:?}"
        );
    }
    // 冻结的聚合计数（四列 × 状态）。
    let frozen_counts: &[(&str, &str, usize)] = &[
        ("parse", "MATCH", 51),
        ("parse", "BOTH_ERR", 1),
        ("parse", "JAVA_ONLY_OK", 2),
        ("parse", "RUST_ONLY_OK", 1),
        ("format", "MATCH", 8),
        ("format", "DIFFERENT", 44),
        ("format", "JAVA_ONLY_OK", 3),
        ("parameterize", "MATCH", 16),
        ("parameterize", "DIFFERENT", 37),
        ("parameterize", "RUST_ONLY_OK", 2),
        // D1/D7 修复（2026-11-08）：5 例 always-true 与 mssql_top_percent_ties
        // 的 wall 列从 DIFFERENT 变为 MATCH（47→53 / 8→2）。剩余 DIFFERENT：
        // oracle_merge（D2，wall 过拦，未修）与 oracle_connect_by（D5，
        // GenericDialect 无 CONNECT BY 解析根因，未修）。
        ("wall", "MATCH", 53),
        ("wall", "DIFFERENT", 2),
    ];
    for (column, status, expected) in frozen_counts {
        let actual = counts
            .get(*column)
            .and_then(|statuses| statuses.get(*status))
            .copied()
            .unwrap_or(0);
        assert_eq!(
            actual, *expected,
            "aggregate drift for {column}/{status}: observed {actual}, frozen {expected}"
        );
    }

    let mut summary = String::from("column\tstatus\tcount\n");
    for (column, statuses) in &counts {
        for (status, count) in statuses {
            let _ = writeln!(summary, "{column}\t{status}\t{count}");
        }
    }
    std::fs::write(output.join("status-summary.tsv"), &summary).unwrap();
    println!("four-column differential artifacts: {}", output.display());
    print!("{summary}");
}
