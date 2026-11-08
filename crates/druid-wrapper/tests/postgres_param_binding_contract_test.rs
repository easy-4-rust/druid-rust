// feature 门控（rollback-drill-11.7 缺陷 F2）：本文件同时依赖
// `druid_wrapper::sqlx`（feature = "sqlx"）与 `druid_wrapper::driver`
// （lib.rs 中 `#[cfg(feature = "driver-catalog")]`），单特性组合
// `--features sqlx` 下必须整文件排除编译。
#![cfg(all(feature = "sqlx", feature = "driver-catalog"))]
//! 9.3 矩阵登记的真实缺陷回归合同：PostgreSQL 适配层参数绑定。
//!
//! 缺陷事实源：`docs/verification/migration-completion-20261102/driver-matrix/README.md`
//! 「本轮实测发现（测试暴露的真实缺陷）」：
//! 1. **裸参数类型推断缺失**：`prepare + describe`（不带参数类型 hint）后，
//!    PG 把结果位裸参数（裸 `SELECT $1`）推断为 TEXT；adapter 把
//!    `Value::Int(i64)` 按 int8 二进制绑定进 TEXT 槽位，服务端按 TEXT 解析
//!    二进制 payload 报 `22021 invalid byte sequence for encoding`。
//! 2. **int8→int4 槽位二进制格式错**：`Value::Int(i64)` 按 int8（8 字节）
//!    二进制绑定进 INTEGER (int4) 列槽位（服务端推断的参数类型），服务端
//!    `int4recv` 期待 4 字节 payload，报 `22P03 incorrect binary data format`。
//!
//! 修复合同（JDBC 语义对照：pgjdbc 对未知类型参数依赖服务端推断并按文本
//! 协议传值，结果位裸参数得 TEXT；整数槽位宽度由槽位目标类型决定，
//! `setInt` 产生 int4）：
//! - 裸 `SELECT $1` + `Value::Int` 必须可执行，结果按服务端推断
//!   （TEXT → `Value::String("42")`，与 JDBC `getObject` 同语义）；
//! - `Value::Int` 绑进 INTEGER (int4) / SMALLINT (int2) 槽位必须按槽位宽度
//!   编码并精确读回；超出槽位宽度必须产生诚实错误而不是数据损坏；
//! - DOUBLE PRECISION / NUMERIC 槽位同理按槽位类型编码（binary 协议无
//!   服务端转换，错误宽度会静默破坏位模式，比报错更危险）；
//! - 显式 cast（`SELECT $1::int8`）与未准备路径（值类型 Parse hint）行为
//!   保持不变；按需游标（serve_cursor）与缓冲路径同受本合同约束。
//!
//! 环境口径（与 9.3 矩阵采集器一致，诚实处理）：
//! 1. 配置 `DRUID_SQLX_MATRIX_PG_URL` 时直连外部实例（免 Docker）；
//! 2. 否则探测 `docker` CLI 与守护进程、`postgres:16-alpine` 镜像（缺失时
//!    尝试一次 pull），自建一次性容器（随机空闲端口 + PID/毫秒命名），
//!    任何退出路径（含 panic）强制删除容器；
//! 3. 任一环境条件缺失时打印 `PG-PARAM-BINDING NOT_RUN` 并直接通过，
//!    不在没有真实 PG 的情况下伪造证据。
//!
//! Rust 扩展（无 Java 对应）：本合同是矩阵登记缺陷的回归守卫，防止
//! 「BIGINT 列 + 显式 cast」方言规避被误当成缺陷已修复。

use std::net::TcpListener;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use druid_rdbc::connection::Connection;
use druid_rdbc::error::RdbcError;
use druid_rdbc::result_set::{ColumnIndex, ResultSetExt};
use druid_rdbc::statement::{GeneratedKeys, ParameterIndex, PreparedParameter, StatementOptions};
use druid_rdbc::types::Value;
use druid_wrapper::driver::{DatabaseConnectionConfig, DruidDriverRegistry};
use druid_wrapper::sqlx::SqlxConnectionAdapter;

/// 外部实例环境变量（复用 9.3 矩阵口径，免 Docker 直连已配置的库）。
const EXTERNAL_PG_URL_ENV: &str = "DRUID_SQLX_MATRIX_PG_URL";
/// 一次性容器专用测试账号（非真实凭据，与矩阵合同语义一致）。
const MATRIX_USER: &str = "druid_matrix";
/// 一次性容器专用测试口令。
const MATRIX_PASSWORD: &str = "druid_matrix_pw";
/// 一次性容器专用测试数据库。
const MATRIX_DATABASE: &str = "postgres";
/// PostgreSQL 官方镜像。
const POSTGRES_IMAGE: &str = "postgres:16-alpine";

/// 合同探针表：覆盖 int4 / int2 / float8 / numeric 槽位与裸参数场景。
const SLOTS_TABLE_DDL: &str = "CREATE TABLE param_binding_slots(id INTEGER PRIMARY KEY, small SMALLINT, dbl DOUBLE PRECISION, dec_col NUMERIC(10,2), note VARCHAR(64))";

/// 单条合同探针的执行结论。
struct ContractCheck {
    /// 探针名（输出与断言用）。
    name: &'static str,
    /// `Ok(证据)` 通过；`Err(观测)` 失败（保留真实 SQLState 供缺陷比对）。
    outcome: Result<String, String>,
}

/// 带硬超时地运行 docker 命令并收集输出。
///
/// 高负载下 Docker Desktop 的 run/pull 可能无限挂起；spawn 后轮询
/// `try_wait`，超时即 kill——测试进程绝不允许无限阻塞（对齐 9.3 矩阵）。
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
            Err(error) => return Err(format!("wait docker failed: {error}")),
        }
    }
}

/// 容器生命周期守卫：任何退出路径（含 panic）都强制删除容器（重试 3 次）。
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
                        "PG-PARAM-BINDING WARN: failed to remove container {}: {}",
                        self.container,
                        String::from_utf8_lossy(&output.stderr).trim()
                    );
                }
                Err(error) if attempt == 2 => {
                    eprintln!("PG-PARAM-BINDING WARN: docker rm failed: {error}");
                }
                Ok(_) | Err(_) => thread::sleep(Duration::from_secs(2)),
            }
        }
    }
}

/// 一个已就绪的一次性 PostgreSQL 容器（guard 必须持有到合同结束）。
struct ProvisionedContainer {
    /// 容器守卫（Drop 时强制删除；从不读取，只保留 Drop 副作用）。
    #[allow(dead_code)]
    guard: ContainerGuard,
    /// 宿主侧可连接 URL。
    url: String,
}

/// 挑选一个当前空闲的本地 TCP 端口。
fn pick_free_port() -> Option<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    drop(listener);
    Some(port)
}

/// 通过本仓库 SQLx 适配器真实连接判定数据库就绪。
async fn wait_for_database(url: &str) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut first_ok: Option<Instant> = None;
    while Instant::now() < deadline {
        match SqlxConnectionAdapter::connect(url).await {
            Ok(mut connection) => match connection.ping().await {
                Ok(()) => {
                    let _ = connection.close().await;
                    match first_ok {
                        None => first_ok = Some(Instant::now()),
                        Some(at) if at.elapsed() >= Duration::from_secs(1) => return Ok(()),
                        Some(_) => {}
                    }
                }
                Err(_) => first_ok = None,
            },
            Err(_) => first_ok = None,
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err("database not ready within 120s".to_owned())
}

/// 环境探测 + 一次性容器自建。
///
/// NOT_RUN 判定顺序：docker CLI/守护进程 → 本地镜像（缺失时尝试一次
/// `docker pull`，网络不可达则放弃）→ 容器启动与就绪。
/// 返回 `Err(reason)` 时调用方必须打印 NOT_RUN 并直接通过，不得伪造。
async fn provision_container() -> Result<ProvisionedContainer, String> {
    // 1. docker CLI 与守护进程。
    let docker = run_docker_with_timeout(
        &["info", "--format", "{{.ServerVersion}}"],
        Duration::from_secs(20),
    );
    if !matches!(&docker, Ok(output) if output.status.success()) {
        return Err("docker daemon not reachable".to_owned());
    }

    // 2. 本地镜像（缺失时尝试一次 pull；仍缺失则 NOT_RUN）。
    let inspect = run_docker_with_timeout(
        &["image", "inspect", POSTGRES_IMAGE],
        Duration::from_secs(20),
    )?;
    if !inspect.status.success() {
        eprintln!("PG-PARAM-BINDING: local image {POSTGRES_IMAGE} missing, trying docker pull");
        let pull = run_docker_with_timeout(&["pull", POSTGRES_IMAGE], Duration::from_secs(300))
            .map_err(|error| format!("docker pull hung: {error}"))?;
        if !pull.status.success() {
            return Err(format!(
                "local image {POSTGRES_IMAGE} not present and docker pull failed (network unavailable?)"
            ));
        }
    }

    // 3. 启动一次性容器（随机空闲端口 + PID/毫秒命名）。
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|at| at.as_millis())
        .unwrap_or_default();
    let container = format!("pg_param_binding_{}_{millis}", std::process::id());
    let host_port = pick_free_port().ok_or("no free local port available")?;
    let run_args = [
        "run".to_owned(),
        "-d".to_owned(),
        "--name".to_owned(),
        container.clone(),
        "-e".to_owned(),
        format!("POSTGRES_USER={MATRIX_USER}"),
        "-e".to_owned(),
        format!("POSTGRES_PASSWORD={MATRIX_PASSWORD}"),
        "-e".to_owned(),
        format!("POSTGRES_DB={MATRIX_DATABASE}"),
        "-p".to_owned(),
        format!("127.0.0.1:{host_port}:5432"),
        POSTGRES_IMAGE.to_owned(),
    ];
    let arg_refs: Vec<&str> = run_args.iter().map(String::as_str).collect();
    let run = run_docker_with_timeout(&arg_refs, Duration::from_secs(120))?;
    if !run.status.success() {
        return Err(format!(
            "docker run failed: {}",
            String::from_utf8_lossy(&run.stderr).trim()
        ));
    }
    let guard = ContainerGuard {
        container: container.clone(),
    };

    let url = format!(
        "postgres://{MATRIX_USER}:{MATRIX_PASSWORD}@127.0.0.1:{host_port}/{MATRIX_DATABASE}"
    );
    wait_for_database(&url).await?;
    Ok(ProvisionedContainer { guard, url })
}

/// 通过真实注册表解析链建立合同连接（registry → resolve → factory），
/// 保证证据覆盖 profile → URL 归一化 → 工厂全链路（与矩阵采集器同口径）。
async fn open_connection(url: &str) -> Result<Box<dyn Connection>, String> {
    let registry =
        DruidDriverRegistry::builtin().map_err(|error| format!("builtin registry: {error}"))?;
    let config = DatabaseConnectionConfig::new("postgresql", url)
        .map_err(|error| format!("connection config: {error}"))?
        .user_name(MATRIX_USER)
        .password(MATRIX_PASSWORD);
    let resolved = registry
        .resolve(&config)
        .map_err(|error| format!("resolve profile: {error}"))?;
    let connection = resolved
        .factory()
        .create()
        .await
        .map_err(|error| format!("create connection: {error}"))?;
    Ok(connection)
}

/// 错误证据明细（保留真实 SQLState 供缺陷比对）。
fn error_detail(error: &RdbcError) -> String {
    match error {
        RdbcError::SqlException(sql_error) => format!(
            "SqlException sql_state={:?}: {sql_error}",
            sql_error.sql_state()
        ),
        other => format!("{other}"),
    }
}

/// 把 `Result<T, RdbcError>` 软化为探针内部的 `Result<T, String>`。
fn soft<T>(result: Result<T, RdbcError>) -> Result<T, String> {
    result.map_err(|error| error_detail(&error))
}

/// 构造参数索引（错误软化为探针内部的 String 明细）。
fn param_index(index: usize) -> Result<ParameterIndex, String> {
    ParameterIndex::new(index).map_err(|error| error_detail(&error))
}

/// 构造列索引（错误软化为探针内部的 String 明细）。
fn column_index(index: usize) -> Result<ColumnIndex, String> {
    ColumnIndex::new(index).map_err(|error| error_detail(&error))
}

/// 断言结果行首列值精确相等（`Value` 全量比较，保留类型身份）。
fn assert_scalar(rows: &[druid_rdbc::types::Row], expected: &Value) -> Result<String, String> {
    let row = rows
        .first()
        .ok_or_else(|| "expected one row, got none".to_owned())?;
    let actual = row
        .values
        .first()
        .ok_or_else(|| "expected one column, got none".to_owned())?;
    if actual == expected {
        Ok(format!("observed {actual:?}"))
    } else {
        Err(format!("expected {expected:?}, observed {actual:?}"))
    }
}

/// 打印并断言全部探针；失败在红色阶段聚合暴露（不提前中断）。
fn report(checks: Vec<ContractCheck>) {
    let mut failures = Vec::new();
    for check in &checks {
        match &check.outcome {
            Ok(detail) => println!(
                "PG-PARAM-BINDING CHECK {}: PASS{}",
                check.name,
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(" ({detail})")
                }
            ),
            Err(detail) => {
                println!("PG-PARAM-BINDING CHECK {}: FAIL ({detail})", check.name);
                failures.push(format!("{}: {detail}", check.name));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "PostgreSQL 参数绑定合同失败（{} 项）:\n  - {}",
        failures.len(),
        failures.join("\n  - ")
    );
}

/// 主合同：缺陷 1（裸参数 22021）与缺陷 2（int4 槽位 22P03）的回归守卫。
#[tokio::test]
async fn postgres_param_binding_contract() {
    // 环境供给：外部实例优先，否则自建一次性容器；缺失即 NOT_RUN 通过。
    // 容器守卫必须持有到合同结束（提前 drop 会删除仍被使用的容器）。
    let mut held_container: Option<ProvisionedContainer> = None;
    let url = match std::env::var(EXTERNAL_PG_URL_ENV) {
        Ok(url) if !url.trim().is_empty() => {
            println!("PG-PARAM-BINDING: using external instance from {EXTERNAL_PG_URL_ENV}");
            url
        }
        _ => match provision_container().await {
            Ok(container) => {
                println!("PG-PARAM-BINDING: provisioned one-shot {POSTGRES_IMAGE} container");
                let url = container.url.clone();
                held_container = Some(container);
                url
            }
            Err(reason) => {
                println!("PG-PARAM-BINDING NOT_RUN profile=postgresql reason={reason}");
                return;
            }
        },
    };
    let mut connection = match open_connection(&url).await {
        Ok(connection) => connection,
        Err(reason) => {
            println!("PG-PARAM-BINDING NOT_RUN profile=postgresql reason={reason}");
            return;
        }
    };

    // 表结构：先清后建，保证合同可对持久库重复运行。
    let mut ddl = soft(
        connection
            .create_statement(StatementOptions::default())
            .await,
    )
    .expect("create DDL statement");
    for ddl_sql in [
        "DROP TABLE IF EXISTS param_binding_slots".to_owned(),
        SLOTS_TABLE_DDL.to_owned(),
    ] {
        soft(ddl.execute_update(&ddl_sql, GeneratedKeys::None).await)
            .unwrap_or_else(|error| panic!("DDL {ddl_sql:?} failed: {error}"));
    }
    soft(ddl.close().await).expect("close DDL statement");

    let mut checks = Vec::new();

    // ── 探针 0（对照组）：TEXT 裸参数在缺陷存在时本来就可用 ──────────
    // String 值按文本编码进入 TEXT 槽位，缺陷 1 只影响二进制数值 payload。
    checks.push(ContractCheck {
        name: "control_text_bare_param",
        outcome: (async {
            let rows = soft(
                connection
                    .fetch("SELECT $1", vec![Value::String("druid".to_owned())])
                    .await,
            )?;
            assert_scalar(&rows, &Value::String("druid".to_owned()))
        })
        .await,
    });

    // ── 探针 1（缺陷 1）：裸 `SELECT $1` + Value::Int 必须可执行 ─────
    // 修复前：22021 invalid byte sequence 0x00（int8 二进制被当 TEXT 解析）。
    // 修复后：服务端推断 TEXT 槽位 → 文本值 "42" → Value::String("42")，
    // 与 pgjdbc（文本协议 + 服务端推断 → getObject 得 String）同语义。
    checks.push(ContractCheck {
        name: "bare_int_result_position_param",
        outcome: (async {
            let rows = soft(connection.fetch("SELECT $1", vec![Value::Int(42)]).await)?;
            assert_scalar(&rows, &Value::String("42".to_owned()))
        })
        .await,
    });

    // ── 探针 2（回归守卫）：显式 cast 路径必须保持不变 ────────────────
    checks.push(ContractCheck {
        name: "explicit_cast_int8_guard",
        outcome: (async {
            let rows = soft(
                connection
                    .fetch("SELECT $1::int8", vec![Value::Int(42)])
                    .await,
            )?;
            assert_scalar(&rows, &Value::Int(42))
        })
        .await,
    });

    // ── 探针 3（缺陷 2 官方复现）：INTEGER (int4) 列槽位 INSERT…RETURNING
    // 修复前：22P03 incorrect binary data format in bind parameter 1
    // （int8 8 字节 payload 进入服务端推断的 int4 槽位）。
    checks.push(ContractCheck {
        name: "int_into_int4_insert_returning",
        outcome: (async {
            let rows = soft(
                connection
                    .fetch(
                        "INSERT INTO param_binding_slots(id, note) VALUES ($1, $2) RETURNING id",
                        vec![Value::Int(42), Value::String("int4".to_owned())],
                    )
                    .await,
            )?;
            assert_scalar(&rows, &Value::Int(42))
        })
        .await,
    });

    // ── 探针 4：WHERE 子句的 int4 槽位（服务端按 INTEGER 列推断参数）──
    checks.push(ContractCheck {
        name: "int_into_int4_where_slot",
        outcome: (async {
            let rows = soft(
                connection
                    .fetch(
                        "SELECT note FROM param_binding_slots WHERE id = $1",
                        vec![Value::Int(42)],
                    )
                    .await,
            )?;
            assert_scalar(&rows, &Value::String("int4".to_owned()))
        })
        .await,
    });

    // ── 探针 5：SMALLINT (int2) 槽位按槽位宽度编码并精确读回 ──────────
    checks.push(ContractCheck {
        name: "int_into_smallint_slot",
        outcome: (async {
            let rows = soft(
                connection
                    .fetch(
                        "UPDATE param_binding_slots SET small = $1 WHERE id = $2 RETURNING small",
                        vec![Value::Int(7), Value::Int(42)],
                    )
                    .await,
            )?;
            assert_scalar(&rows, &Value::Int(7))
        })
        .await,
    });

    // ── 探针 6：DOUBLE PRECISION 槽位按槽位类型编码 ──────────────────
    // 修复前（同缺陷类）：int8 位模式被 float8recv 当浮点位模式，静默损坏。
    checks.push(ContractCheck {
        name: "int_into_double_precision_slot",
        outcome: (async {
            let rows = soft(
                connection
                    .fetch(
                        "UPDATE param_binding_slots SET dbl = $1 WHERE id = $2 RETURNING dbl",
                        vec![Value::Int(7), Value::Int(42)],
                    )
                    .await,
            )?;
            assert_scalar(&rows, &Value::Float(7.0))
        })
        .await,
    });

    // ── 探针 7：NUMERIC 槽位按槽位类型编码（十进制精确读回）───────────
    checks.push(ContractCheck {
        name: "int_into_numeric_slot",
        outcome: (async {
            let rows = soft(
                connection
                    .fetch(
                        "UPDATE param_binding_slots SET dec_col = $1 WHERE id = $2 RETURNING dec_col",
                        vec![Value::Int(7), Value::Int(42)],
                    )
                    .await,
            )?;
            let row = rows
                .first()
                .ok_or_else(|| "expected one row, got none".to_owned())?;
            match row.values.first() {
                Some(Value::Decimal(dec)) => {
                    let observed = dec
                        .to_string()
                        .parse::<f64>()
                        .map_err(|error| format!("decimal parse: {error}"))?;
                    if observed == 7.0 {
                        Ok(format!("observed {:?}", row.values[0]))
                    } else {
                        Err(format!("expected Decimal(7), observed {:?}", row.values[0]))
                    }
                }
                other => Err(format!("expected Decimal(7), observed {other:?}")),
            }
        })
        .await,
    });

    // ── 探针 8：超出 int4 槽位宽度必须诚实报错（禁止静默截断/位损坏）──
    // JDBC 对照：setLong(5e9) 进 int4 列，pgjdbc → 服务端 22003 out of range。
    checks.push(ContractCheck {
        name: "int_out_of_int4_range_is_honest_error",
        outcome: (async {
            match connection
                .fetch(
                    "INSERT INTO param_binding_slots(id, note) VALUES ($1, $2) RETURNING id",
                    vec![
                        Value::Int(5_000_000_000),
                        Value::String("overflow".to_owned()),
                    ],
                )
                .await
            {
                Err(error) => Ok(format!("honestly rejected: {}", error_detail(&error))),
                Ok(rows) => Err(format!(
                    "out-of-range int4 insert unexpectedly succeeded: {:?}",
                    rows.first().map(|row| &row.values)
                )),
            }
        })
        .await,
    });

    // 探针 8 通过（报错）后核对数据库真实终态：仍然只有 id=42 一行。
    checks.push(ContractCheck {
        name: "int_out_of_int4_range_left_no_corrupt_row",
        outcome: (async {
            let rows = soft(
                connection
                    .fetch("SELECT count(*) FROM param_binding_slots", Vec::new())
                    .await,
            )?;
            let row = rows
                .first()
                .ok_or_else(|| "expected count row".to_owned())?;
            match row.values.first() {
                Some(Value::Int(count)) if *count == 1 => Ok("observed count=1".to_owned()),
                other => Err(format!(
                    "expected exactly 1 surviving row, observed {other:?}"
                )),
            }
        })
        .await,
    });

    // ── 探针 9（回归守卫）：未准备更新路径（值类型 Parse hint）不变 ────
    // execute_prepared_update 走 execute_update_core 的 sqlx::query 值类型
    // 编码：Parse 显式声明 INT8，服务端 assignment cast int8→int4。
    checks.push(ContractCheck {
        name: "prepared_update_unprepared_path_guard",
        outcome: (async {
            let mut prepared = soft(
                connection
                    .prepare_statement(
                        "INSERT INTO param_binding_slots(id, note) VALUES ($1, $2)",
                        StatementOptions::default(),
                    )
                    .await,
            )?;
            soft(prepared.set_parameter(PreparedParameter {
                index: param_index(1)?,
                value: Value::Int(43),
            }))?;
            soft(prepared.set_parameter(PreparedParameter {
                index: param_index(2)?,
                value: Value::String("unprepared".to_owned()),
            }))?;
            let inserted = soft(prepared.execute_prepared_update().await)?;
            soft(prepared.close().await)?;
            if inserted == 1 {
                Ok("inserted id=43".to_owned())
            } else {
                Err(format!("expected 1 inserted row, got {inserted}"))
            }
        })
        .await,
    });

    // ── 探针 10（缺陷 1 游标路径）：按需游标下的裸 `SELECT $1` ────────
    // fetch_size > 0 + FORWARD_ONLY 走 serve_cursor_core，与缓冲路径同一
    // 绑定函数；修复必须同时覆盖两条执行通道。
    checks.push(ContractCheck {
        name: "streaming_cursor_bare_int_param",
        outcome: (async {
            let mut prepared = soft(
                connection
                    .prepare_statement("SELECT $1", StatementOptions::default())
                    .await,
            )?;
            soft(prepared.set_fetch_size(1))?;
            soft(prepared.set_parameter(PreparedParameter {
                index: param_index(1)?,
                value: Value::Int(42),
            }))?;
            let mut result_set = soft(prepared.execute_prepared_query().await)?;
            if !soft(result_set.next().await)? {
                return Err("cursor returned no row".to_owned());
            }
            let value = soft(result_set.string(column_index(1)?))?;
            soft(result_set.close().await)?;
            soft(prepared.close().await)?;
            match value {
                Some(text) if text == "42" => Ok("observed cursor row String(\"42\")".to_owned()),
                other => Err(format!("expected String(\"42\"), observed {other:?}")),
            }
        })
        .await,
    });

    // ── 探针 11：按需游标下的 int4 WHERE 槽位 ─────────────────────────
    checks.push(ContractCheck {
        name: "streaming_cursor_int4_where_slot",
        outcome: (async {
            let mut prepared = soft(
                connection
                    .prepare_statement(
                        "SELECT note FROM param_binding_slots WHERE id = $1",
                        StatementOptions::default(),
                    )
                    .await,
            )?;
            soft(prepared.set_fetch_size(1))?;
            soft(prepared.set_parameter(PreparedParameter {
                index: param_index(1)?,
                value: Value::Int(42),
            }))?;
            let mut result_set = soft(prepared.execute_prepared_query().await)?;
            if !soft(result_set.next().await)? {
                return Err("cursor returned no row".to_owned());
            }
            let value = soft(result_set.string(column_index(1)?))?;
            soft(result_set.close().await)?;
            soft(prepared.close().await)?;
            match value {
                Some(text) if text == "int4" => {
                    Ok("observed cursor row String(\"int4\")".to_owned())
                }
                other => Err(format!("expected String(\"int4\"), observed {other:?}")),
            }
        })
        .await,
    });

    // 清理探针表（尽力而为；失败不影响合同结论）。
    let mut cleanup = soft(
        connection
            .create_statement(StatementOptions::default())
            .await,
    )
    .expect("create cleanup statement");
    let _ = soft(
        cleanup
            .execute_update(
                "DROP TABLE IF EXISTS param_binding_slots",
                GeneratedKeys::None,
            )
            .await,
    );
    let _ = soft(cleanup.close().await);
    let _ = soft(connection.close().await);
    drop(held_container);

    report(checks);
}
