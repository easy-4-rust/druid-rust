//! migration-completion-roadmap 4.2：Rust 四列采集器 dump。
//!
//! 逐 case 打印 parse → format → parameterize → wall 四列的 Rust 公共 API
//! 输出与 wall 违规明细，供 `docs/verification/migration-completion-20261102/
//! sql-four-column-differential-4.2.md` 差异清单取证。
//!
//! 运行：
//! ```text
//! cargo run -p druid-bench --example sql_four_column_dump
//! ```
//!
//! 语料与 live Java 差分见 `crates/druid/tests/sql_four_column_differential_test.rs`。

use druid::sql::{
    Db2WallProvider, DbType, MySqlWallProvider, OracleWallProvider, PgWallProvider,
    SqlServerWallProvider, SqlUtils, WallCheckResult, WallProvider, WallUtils,
};
use std::fs;

const CORPUS_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../druid/tests/fixtures/sql_four_column/cases.tsv"
);

fn main() {
    let corpus = fs::read_to_string(CORPUS_PATH).expect("read corpus");
    let mut first = true;
    for line in corpus.lines() {
        if first {
            first = false;
            continue;
        }
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 3, "corpus row must be id\\tdb_type\\tsql");
        let (id, name, sql) = (fields[0], fields[1], fields[2]);
        let db_type = DbType::of(name).unwrap_or_else(|| panic!("unknown db_type {name}"));

        // ---- parse ----
        let parse = SqlUtils::parse_statements(sql, db_type);
        match &parse {
            Ok(statements) => println!("case={id} parse=OK count={}", statements.len()),
            Err(error) => println!("case={id} parse=ERR err={error}"),
        }

        // ---- format ----
        match SqlUtils::format(sql, db_type) {
            Ok(text) => println!("case={id} format={}", escape(&text)),
            Err(error) => println!("case={id} format=ERR err={error}"),
        }

        // ---- parameterize ----
        println!(
            "case={id} parameterize={}",
            escape(&SqlUtils::parameterize(sql))
        );

        // ---- wall ----
        let wall = match db_type {
            DbType::Db2 => WallUtils::is_validate_db2(sql),
            DbType::PostgreSql => WallUtils::is_validate_postgres(sql),
            DbType::MySql => WallUtils::is_validate_my_sql(sql),
            DbType::Oracle => WallUtils::is_validate_oracle(sql),
            DbType::SqlServer => WallUtils::is_validate_sql_server(sql),
            // Java 1.2.28 无 Doris WallProvider，按 MySQL 族回退并标注。
            DbType::Doris => MySqlWallProvider::new().check_valid(sql),
            _ => continue,
        };
        match wall {
            Ok(valid) => {
                println!("case={id} wall={valid}");
                if !valid {
                    print_violations(db_type, sql);
                }
            }
            Err(error) => println!("case={id} wall=ERR err={error}"),
        }
        println!("---");
    }
}

fn print_violations(db_type: DbType, sql: &str) {
    let provider: WallProvider = match db_type {
        DbType::Db2 => Db2WallProvider::new().into_inner(),
        DbType::PostgreSql => PgWallProvider::new().into_inner(),
        DbType::MySql | DbType::Doris => MySqlWallProvider::new().into_inner(),
        DbType::Oracle => OracleWallProvider::new().into_inner(),
        DbType::SqlServer => SqlServerWallProvider::new().into_inner(),
        _ => return,
    };
    let result: WallCheckResult = provider.check(sql);
    for violation in result.violations() {
        println!("case wall violation: {violation:?}");
    }
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}
