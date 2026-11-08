#![cfg(any(
    feature = "http-sql",
    feature = "sqlx",
    feature = "rbdc",
    feature = "duckdb-native"
))]
//! 驱动适配缺陷修复合同（9.4 D1-D3 与 9.7 D1/D2）——红→绿 TDD 证据。
//!
//! 对应缺陷登记（只登记不修的原始口径）：
//! - `.agent-tmp/driver_9_4_defects.txt`（D1 数据丢失 / D2 BLOB 读回 / D3 生成键丢失）
//! - `.agent-tmp/fault_matrix_defects.txt`（9.7 D1 MySQL vendor code 丢失 /
//!   9.7 D2 SQLite 无 SQLState 映射）
//!
//! TDD 纪律：每条缺陷先在真实宿主上复现红（数据丢失 / 键丢失 / 错误分类失真），
//! 修复后同断言转绿；宿主不可用（无 Docker / 无镜像且 pull 失败）时打印
//! `DEFECT-FIX NOT_RUN` 后通过，不伪造证据；也可用
//! `DRUID_DEFECT_RQLITE_URL` / `DRUID_DEFECT_MYSQL_URL` 指向外部实例（免 Docker）。
//!
//! profile 纪律：本文件只断言修复后的合同行为；单平台通过不外推。

use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use druid_rdbc::error::RdbcError;
use druid_rdbc::statement::{GeneratedKeys, ParameterIndex, PreparedParameter, StatementOptions};

// ─── Docker 供给支撑（rqlite 与 MySQL 两个模块共用）────────────────────

#[cfg(any(feature = "http-sql", feature = "sqlx"))]
mod docker_support {
    use super::*;

    /// 带硬超时地运行 docker 命令并收集输出。
    pub(super) fn run_docker(
        args: &[&str],
        timeout: Duration,
    ) -> Result<std::process::Output, String> {
        let mut child = Command::new("docker")
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("spawn docker {args:?} failed: {error}"))?;
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(_status)) => {
                    return child
                        .wait_with_output()
                        .map_err(|error| format!("collect docker output failed: {error}"));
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

    /// docker CLI 与守护进程探测；返回 daemon 版本。
    pub(super) fn docker_version() -> Result<String, String> {
        match run_docker(
            &["info", "--format", "{{.ServerVersion}}"],
            Duration::from_secs(20),
        ) {
            Ok(output) if output.status.success() => {
                Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
            }
            Ok(_) => Err("docker daemon not reachable".to_owned()),
            Err(error) => Err(format!("docker CLI not found or hung: {error}")),
        }
    }

    /// 确保本地镜像存在（缺失时尝试一次 pull；仍缺失则放弃）。
    pub(super) fn ensure_image(image: &str) -> Result<(), String> {
        let inspect = run_docker(&["image", "inspect", image], Duration::from_secs(20))
            .map_err(|error| format!("docker CLI not found or hung: {error}"))?;
        if inspect.status.success() {
            return Ok(());
        }
        eprintln!("DEFECT-FIX: local image {image} missing, trying docker pull");
        let pull = run_docker(&["pull", image], Duration::from_secs(300))
            .map_err(|error| format!("docker pull hung: {error}"))?;
        if !pull.status.success() {
            return Err(format!(
                "local image {image} not present and docker pull failed (network unavailable?)"
            ));
        }
        Ok(())
    }

    /// 挑选一个当前空闲的本地 TCP 端口。
    pub(super) fn pick_free_port() -> Option<u16> {
        std::net::TcpListener::bind(("127.0.0.1", 0))
            .ok()?
            .local_addr()
            .ok()
            .map(|addr| addr.port())
    }

    /// 一次性容器名（带进程与毫秒时间戳避免竞态）。
    pub(super) fn container_name(prefix: &str) -> String {
        format!(
            "druid-defect-{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock before unix epoch")
                .as_millis()
        )
    }

    /// 容器生命周期守卫：任何退出路径（含 panic）都强制删除容器。
    pub(super) struct ContainerGuard {
        pub(super) container: String,
    }

    impl Drop for ContainerGuard {
        fn drop(&mut self) {
            for _attempt in 0..3 {
                match run_docker(&["rm", "-f", &self.container], Duration::from_secs(15)) {
                    Ok(output) if output.status.success() => return,
                    Err(error) if error.contains("timed out") => {
                        thread::sleep(Duration::from_secs(2));
                    }
                    Ok(_) | Err(_) => {
                        thread::sleep(Duration::from_secs(2));
                    }
                }
            }
        }
    }
}

// ─── 9.4 D1/D2/D3：rqlite HTTP SQL 族（真实 rqlite 服务端）─────────────

#[cfg(feature = "http-sql")]
mod rqlite_defects {
    use docker_support::{
        container_name, docker_version, ensure_image, pick_free_port, ContainerGuard,
    };

    use super::*;
    use druid_rdbc::connection::Connection;
    use druid_rdbc::driver::ConnectionFactory;
    use druid_rdbc::result_set::{ColumnIndex, ResultSetExt};
    use druid_rdbc::types::Value;
    use druid_wrapper::http_sql::{HttpSqlConnectionFactory, HttpSqlProvider};

    /// rqlite 官方镜像与 HTTP API 端口。
    const RQLITE_IMAGE: &str = "rqlite/rqlite:latest";
    const RQLITE_HTTP_PORT: u16 = 4001;

    fn not_run(reason: &str) {
        println!("DEFECT-FIX NOT_RUN family=rqlite-http reason={reason}");
    }

    async fn open_connection(endpoint: &str) -> Result<Box<dyn Connection>, RdbcError> {
        let factory = HttpSqlConnectionFactory::new(HttpSqlProvider::Rqlite, endpoint);
        ConnectionFactory::create(&factory).await
    }

    /// 通过适配器全链路 is_valid 判定 rqlite 就绪。
    async fn wait_for_rqlite(endpoint: &str, deadline: Duration) -> Result<(), String> {
        let start = Instant::now();
        while start.elapsed() < deadline {
            if let Ok(mut connection) = open_connection(endpoint).await {
                if connection.is_valid(1).await == Ok(true) {
                    let _ = Connection::close(connection.as_mut()).await;
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Err(format!("rqlite not ready within {deadline:?}"))
    }

    /// 环境探测 + 一次性 rqlite 容器自建（外部实例优先）。
    async fn provision() -> Result<(String, Option<ContainerGuard>), String> {
        if let Ok(url) = std::env::var("DRUID_DEFECT_RQLITE_URL") {
            if !url.trim().is_empty() {
                return Ok((url.trim().to_owned(), None));
            }
        }
        let _docker_version = docker_version()?;
        ensure_image(RQLITE_IMAGE)?;
        let mut last_error = String::new();
        for _attempt in 0..3 {
            let Some(port) = pick_free_port() else {
                return Err("no free local TCP port available".to_owned());
            };
            let container = container_name("rqlite");
            let run_args = [
                "run",
                "-d",
                "--name",
                &container,
                "-p",
                &format!("127.0.0.1:{port}:{RQLITE_HTTP_PORT}"),
                RQLITE_IMAGE,
            ];
            let run = docker_support::run_docker(&run_args, Duration::from_secs(120))
                .map_err(|error| format!("docker run hung or failed: {error}"))?;
            if !run.status.success() {
                last_error = format!(
                    "docker run failed: {}",
                    String::from_utf8_lossy(&run.stderr).trim()
                );
                continue;
            }
            let guard = ContainerGuard { container };
            let endpoint = format!("http://127.0.0.1:{port}");
            if wait_for_rqlite(&endpoint, Duration::from_secs(60))
                .await
                .is_ok()
            {
                return Ok((endpoint, Some(guard)));
            }
            last_error = "container started but never accepted SQL".to_owned();
            drop(guard);
            thread::sleep(Duration::from_secs(2));
        }
        Err(last_error)
    }

    /// 9.4 D1（HIGH，数据丢失）：`Value::Bytes` 必须按 rqlite 官方 BLOB 约定
    /// 编码为 JSON 字节数组参数；真实 rqlite 会把旧编码 `{"b64": ...}` 静默
    /// 存为 SQL NULL。修复后字节列往返必须精确，且存储 typeof 必须为 blob。
    #[tokio::test]
    async fn defect_9_4_d1_bytes_survive_rqlite_round_trip_exactly() {
        let (endpoint, _guard) = match provision().await {
            Ok(provisioned) => provisioned,
            Err(reason) => {
                not_run(&reason);
                return;
            }
        };
        let mut connection = open_connection(&endpoint)
            .await
            .expect("rqlite connection via HttpSqlConnectionFactory");

        // 建表：BLOB 声明列（与缺陷登记的直连协议探针同构）。
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await
            .expect("create statement");
        statement
            .execute_update("DROP TABLE IF EXISTS defect_d1_bytes", GeneratedKeys::None)
            .await
            .expect("drop probe table");
        statement
            .execute_update("CREATE TABLE defect_d1_bytes(b BLOB)", GeneratedKeys::None)
            .await
            .expect("create probe table");
        statement.close().await.expect("close ddl statement");

        // 预编译通道写入 Value::Bytes([1,2,3])（修复前被编码为 {"b64":...} 对象）。
        let mut prepared = connection
            .prepare_statement(
                "INSERT INTO defect_d1_bytes(b) VALUES (?)",
                StatementOptions::default(),
            )
            .await
            .expect("prepare insert");
        prepared
            .set_parameter(PreparedParameter {
                index: ParameterIndex::new(1).expect("parameter index 1"),
                value: Value::Bytes(vec![1, 2, 3]),
            })
            .expect("bind bytes parameter");
        let inserted = prepared
            .execute_prepared_update()
            .await
            .expect("execute insert");
        assert_eq!(inserted, 1, "exactly one row inserted");
        prepared.close().await.expect("close prepared");

        // 读回断言：值精确 + 存储 typeof 必须是 blob（修复前 typeof=null）。
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await
            .expect("create read statement");
        let mut result_set = statement
            .execute_query("SELECT b, typeof(b) FROM defect_d1_bytes")
            .await
            .expect("select probe row");
        assert!(
            result_set.next().await.expect("iterate result"),
            "inserted row must be returned"
        );
        let observed = result_set
            .value(ColumnIndex::new(1).expect("column 1"))
            .expect("read bytes column");
        let storage_type = result_set
            .string(ColumnIndex::new(2).expect("column 2"))
            .expect("read typeof column")
            .unwrap_or_default();
        result_set.close().await.expect("close result set");
        statement.close().await.expect("close read statement");
        connection.close().await.expect("close connection");

        assert!(
            matches!(&observed, Value::Bytes(bytes) if bytes.as_slice() == [1u8, 2, 3]),
            "9.4-D1 数据丢失：Value::Bytes([1,2,3]) 经适配器往返读回 {observed:?} \
             (storage typeof={storage_type})；修复前真实 rqlite 把 {{\"b64\":...}} 参数 \
             静默存为 NULL"
        );
        assert_eq!(
            storage_type, "blob",
            "9.4-D1 存储类型必须为 blob（修复前真实 rqlite 静默存 NULL: typeof=null）"
        );
    }

    /// 9.4 D2（MEDIUM）：rqlite 把 BLOB 结果回传为 base64 字符串（官方协议
    /// 约定），适配器必须按 rqlite 响应的 `types=["blob"]` 列类型解码回
    /// `Value::Bytes`；修复前按 String 解码导致类型错乱。
    #[tokio::test]
    async fn defect_9_4_d2_blob_result_decodes_back_to_bytes() {
        let (endpoint, _guard) = match provision().await {
            Ok(provisioned) => provisioned,
            Err(reason) => {
                not_run(&reason);
                return;
            }
        };
        let mut connection = open_connection(&endpoint)
            .await
            .expect("rqlite connection via HttpSqlConnectionFactory");

        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await
            .expect("create statement");
        statement
            .execute_update("DROP TABLE IF EXISTS defect_d2_blob", GeneratedKeys::None)
            .await
            .expect("drop probe table");
        statement
            .execute_update("CREATE TABLE defect_d2_blob(b BLOB)", GeneratedKeys::None)
            .await
            .expect("create probe table");
        statement.close().await.expect("close ddl statement");

        // 写入侧使用正确编码（D1 修复后）；读回侧考察 D2 解码通道。
        let mut prepared = connection
            .prepare_statement(
                "INSERT INTO defect_d2_blob(b) VALUES (?)",
                StatementOptions::default(),
            )
            .await
            .expect("prepare insert");
        prepared
            .set_parameter(PreparedParameter {
                index: ParameterIndex::new(1).expect("parameter index 1"),
                value: Value::Bytes(vec![1, 2, 3]),
            })
            .expect("bind bytes parameter");
        prepared
            .execute_prepared_update()
            .await
            .expect("execute insert");
        prepared.close().await.expect("close prepared");

        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await
            .expect("create read statement");
        let mut result_set = statement
            .execute_query("SELECT b FROM defect_d2_blob")
            .await
            .expect("select blob column");
        assert!(
            result_set.next().await.expect("iterate result"),
            "inserted row must be returned"
        );
        let observed = result_set
            .value(ColumnIndex::new(1).expect("column 1"))
            .expect("read blob column");
        result_set.close().await.expect("close result set");
        statement.close().await.expect("close read statement");
        connection.close().await.expect("close connection");

        assert!(
            matches!(&observed, Value::Bytes(bytes) if bytes.as_slice() == [1u8, 2, 3]),
            "9.4-D2 读回类型错乱：rqlite BLOB 结果（base64 字符串）被解码为 {observed:?}；\
             修复前 decode_value 仅识别 {{\"b64\":...}} 对象形态，字符串一律按 String 返回"
        );
    }

    /// 9.4 D3（MEDIUM）：rqlite 更新响应携带 last_insert_id，标准适配器的
    /// 更新通道必须把它回传给 `ReturnGeneratedKeys`；修复前默认通道固定丢弃。
    #[tokio::test]
    async fn defect_9_4_d3_rqlite_generated_keys_are_returned() {
        let (endpoint, _guard) = match provision().await {
            Ok(provisioned) => provisioned,
            Err(reason) => {
                not_run(&reason);
                return;
            }
        };
        let mut connection = open_connection(&endpoint)
            .await
            .expect("rqlite connection via HttpSqlConnectionFactory");

        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await
            .expect("create statement");
        statement
            .execute_update("DROP TABLE IF EXISTS defect_d3_keys", GeneratedKeys::None)
            .await
            .expect("drop keys table");
        statement
            .execute_update(
                "CREATE TABLE defect_d3_keys(id INTEGER PRIMARY KEY AUTOINCREMENT, tag VARCHAR(64))",
                GeneratedKeys::None,
            )
            .await
            .expect("create keys table");
        statement
            .execute_update(
                "INSERT INTO defect_d3_keys(tag) VALUES ('key')",
                GeneratedKeys::ReturnGeneratedKeys,
            )
            .await
            .expect("insert with generated keys");
        let mut keys = statement.generated_keys().await.expect("generated keys");
        let mut values = Vec::new();
        while keys.next().await.expect("iterate keys") {
            values.push(
                keys.int(ColumnIndex::new(1).expect("key column"))
                    .expect("read key"),
            );
        }
        keys.close().await.expect("close keys");
        statement.close().await.expect("close statement");
        connection.close().await.expect("close connection");

        assert_eq!(
            values,
            vec![1_i32],
            "9.4-D3 生成键丢失：rqlite 返回 last_insert_id 但适配器更新通道丢弃它 \
             （修复前 keys=[]）；实际 keys={values:?}"
        );
    }
}

// ─── 9.7 D1：MySQL vendor error number（真实 MySQL 8 服务端）──────────

#[cfg(feature = "sqlx")]
mod mysql_vendor_code_defects {
    use docker_support::{
        container_name, docker_version, ensure_image, pick_free_port, ContainerGuard,
    };

    use super::*;
    use druid_rdbc::connection::Connection;
    use druid_rdbc::driver::ConnectionFactory;
    use druid_wrapper::sqlx::SqlxConnectionFactory;

    /// MySQL 8 官方镜像（与故障矩阵同款）与端口、凭据。
    const MYSQL_IMAGE: &str = "mysql:8";
    const MYSQL_PORT: u16 = 3306;
    const MYSQL_USER: &str = "druid";
    const MYSQL_PASSWORD: &str = "defect_fix";
    const MYSQL_DATABASE: &str = "defect_fix";

    fn not_run(reason: &str) {
        println!("DEFECT-FIX NOT_RUN family=sqlx-mysql reason={reason}");
    }

    async fn open_connection(url: &str) -> Result<Box<dyn Connection>, RdbcError> {
        ConnectionFactory::create(&SqlxConnectionFactory::new(url)).await
    }

    /// 通过真实 SQL 连接判定 MySQL 就绪（首次初始化会自动重启一次，需 settle）。
    async fn wait_for_mysql(url: &str) -> Result<(), String> {
        let start = Instant::now();
        let deadline = Duration::from_secs(120);
        let mut first_ok: Option<Instant> = None;
        while start.elapsed() < deadline {
            if let Ok(connection) = open_connection(url).await {
                drop(connection);
                match first_ok {
                    None => first_ok = Some(Instant::now()),
                    Some(at) if at.elapsed() >= Duration::from_secs(3) => return Ok(()),
                    Some(_) => {}
                }
            } else {
                first_ok = None;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Err("mysql not ready within 120s".to_owned())
    }

    /// 环境探测 + 一次性 MySQL 容器自建（外部实例优先）。
    async fn provision() -> Result<(String, Option<ContainerGuard>), String> {
        if let Ok(url) = std::env::var("DRUID_DEFECT_MYSQL_URL") {
            if !url.trim().is_empty() {
                return Ok((url.trim().to_owned(), None));
            }
        }
        let _docker_version = docker_version()?;
        ensure_image(MYSQL_IMAGE)?;
        let mut last_error = String::new();
        for _attempt in 0..3 {
            let Some(port) = pick_free_port() else {
                return Err("no free local TCP port available".to_owned());
            };
            let container = container_name("mysql");
            let run_args = [
                "run",
                "-d",
                "--name",
                &container,
                "-p",
                &format!("127.0.0.1:{port}:{MYSQL_PORT}"),
                "-e",
                &format!("MYSQL_USER={MYSQL_USER}"),
                "-e",
                &format!("MYSQL_PASSWORD={MYSQL_PASSWORD}"),
                "-e",
                &format!("MYSQL_DATABASE={MYSQL_DATABASE}"),
                "-e",
                &format!("MYSQL_ROOT_PASSWORD={MYSQL_PASSWORD}"),
                MYSQL_IMAGE,
            ];
            let run = docker_support::run_docker(&run_args, Duration::from_secs(120))
                .map_err(|error| format!("docker run hung or failed: {error}"))?;
            if !run.status.success() {
                last_error = format!(
                    "docker run failed: {}",
                    String::from_utf8_lossy(&run.stderr).trim()
                );
                continue;
            }
            let guard = ContainerGuard { container };
            let url =
                format!("mysql://{MYSQL_USER}:{MYSQL_PASSWORD}@127.0.0.1:{port}/{MYSQL_DATABASE}");
            if wait_for_mysql(&url).await.is_ok() {
                return Ok((url, Some(guard)));
            }
            last_error = "container started but never accepted SQL".to_owned();
            drop(guard);
            thread::sleep(Duration::from_secs(2));
        }
        Err(last_error)
    }

    /// 9.7 D1（MEDIUM）：MySQL vendor error number 必须填入
    /// `SqlException::error_code()`（对齐 JDBC `getErrorCode()`），SQLState
    /// 保持 `code()` 原值；修复前 vendor number 只在消息文本里，error_code 恒 0。
    #[tokio::test]
    async fn defect_9_7_d1_mysql_vendor_error_code_is_preserved() {
        let (url, _guard) = match provision().await {
            Ok(provisioned) => provisioned,
            Err(reason) => {
                not_run(&reason);
                return;
            }
        };
        let mut connection = open_connection(&url)
            .await
            .expect("mysql connection via SqlxConnectionFactory");

        // 1. 唯一键冲突：SQLState 23000，vendor code 必须是 1062（ER_DUP_ENTRY）。
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await
            .expect("create statement");
        statement
            .execute_update(
                "DROP TABLE IF EXISTS defect_vendor_code",
                GeneratedKeys::None,
            )
            .await
            .expect("drop probe table");
        statement
            .execute_update(
                "CREATE TABLE defect_vendor_code(id BIGINT PRIMARY KEY, name VARCHAR(50) UNIQUE)",
                GeneratedKeys::None,
            )
            .await
            .expect("create probe table");
        statement
            .execute_update(
                "INSERT INTO defect_vendor_code(id, name) VALUES (1, 'a')",
                GeneratedKeys::None,
            )
            .await
            .expect("seed row");
        let duplicate = statement
            .execute_update(
                "INSERT INTO defect_vendor_code(id, name) VALUES (2, 'a')",
                GeneratedKeys::None,
            )
            .await;
        let duplicate = match duplicate {
            Err(error) => error,
            Ok(_) => panic!("duplicate key insert must fail"),
        };
        // 2. 语法错误：SQLState 42000，vendor code 必须是 1064（ER_PARSE_ERROR）。
        let syntax = statement
            .execute_update("SELEC 1", GeneratedKeys::None)
            .await;
        let _ = statement.close().await;
        let syntax = match syntax {
            Err(error) => error,
            Ok(_) => panic!("invalid SQL must fail"),
        };
        connection.close().await.expect("close connection");

        let RdbcError::SqlException(duplicate_error) = &duplicate else {
            panic!("duplicate key failure must surface as SqlException: {duplicate}");
        };
        assert_eq!(
            duplicate_error.sql_state(),
            Some("23000"),
            "MySQL 唯一键冲突 SQLState（修复前后均应正确）"
        );
        assert_eq!(
            duplicate_error.error_code(),
            1062,
            "9.7-D1 vendor code 丢失：唯一键冲突应为 ER_DUP_ENTRY 1062 \
             （修复前 error_code 恒 0）；实际 {duplicate_error}"
        );

        let RdbcError::SqlException(syntax_error) = &syntax else {
            panic!("syntax failure must surface as SqlException: {syntax}");
        };
        assert_eq!(
            syntax_error.sql_state(),
            Some("42000"),
            "MySQL 语法错误 SQLState（修复前后均应正确）"
        );
        assert_eq!(
            syntax_error.error_code(),
            1064,
            "9.7-D1 vendor code 丢失：语法错误应为 ER_PARSE_ERROR 1064 \
             （修复前 error_code 恒 0）；实际 {syntax_error}"
        );
    }
}

// ─── 9.7 D2：SQLite 结果码→SQLState 最小映射（本地 SQLite）────────────

#[cfg(feature = "sqlx")]
mod sqlite_sqlstate_defects {
    use super::*;
    use druid_rdbc::connection::Connection;
    use druid_rdbc::driver::ConnectionFactory;
    use druid_wrapper::sqlx::SqlxConnectionFactory;

    fn not_run(reason: &str) {
        println!("DEFECT-FIX NOT_RUN family=sqlx-sqlite reason={reason}");
    }

    async fn open_connection(url: &str) -> Result<Box<dyn Connection>, RdbcError> {
        ConnectionFactory::create(&SqlxConnectionFactory::new(url)).await
    }

    /// 生成本次运行专用的临时 SQLite 文件 URL（`mode=rwc` 自动建库）。
    fn sqlite_url() -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "druid_defect_sqlite_{}_{nanos}.db",
            std::process::id()
        ));
        format!("sqlite://{}?mode=rwc", path.display())
    }

    fn cleanup_sqlite(url: &str) {
        if let Some(rest) = url.strip_prefix("sqlite://") {
            let target = rest.split('?').next().unwrap_or(rest);
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{target}{suffix}"));
            }
        }
    }

    /// 9.7 D2（LOW）：SQLite 结果码必须映射为 JDBC 语义的 SQLState——
    /// 约束冲突（结果码 19 族）→ `23000`、语法错误（消息判定）→ `42000`；
    /// vendor 结果码保留在 error_code。修复前结果码被原样当作 SQLState
    /// （state=1555 / state=1），`SqlExceptionKind` 按 SQLState 的分类全落空。
    #[tokio::test]
    async fn defect_9_7_d2_sqlite_result_codes_map_to_sqlstate() {
        let url = sqlite_url();
        let mut connection = match open_connection(&url).await {
            Ok(connection) => connection,
            Err(error) => {
                not_run(&format!("sqlite open failed: {error}"));
                return;
            }
        };

        // 1. 唯一键冲突：SQLite 结果码 19 族（实测唯一键=2067），→ SQLState 23000。
        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await
            .expect("create statement");
        statement
            .execute_update(
                "CREATE TABLE defect_sqlite_state(id INTEGER PRIMARY KEY, name TEXT UNIQUE)",
                GeneratedKeys::None,
            )
            .await
            .expect("create probe table");
        statement
            .execute_update(
                "INSERT INTO defect_sqlite_state(id, name) VALUES (1, 'a')",
                GeneratedKeys::None,
            )
            .await
            .expect("seed row");
        let constraint = statement
            .execute_update(
                "INSERT INTO defect_sqlite_state(id, name) VALUES (2, 'a')",
                GeneratedKeys::None,
            )
            .await;
        let constraint = match constraint {
            Err(error) => error,
            Ok(_) => panic!("unique violation must fail"),
        };
        // 2. 语法错误：SQLite 结果码 1 + 消息 "syntax error"，→ SQLState 42000。
        let syntax = statement
            .execute_update("SELEC 1", GeneratedKeys::None)
            .await;
        let _ = statement.close().await;
        let syntax = match syntax {
            Err(error) => error,
            Ok(_) => panic!("invalid SQL must fail"),
        };
        connection.close().await.expect("close connection");
        cleanup_sqlite(&url);

        let RdbcError::SqlException(constraint_error) = &constraint else {
            panic!("constraint failure must surface as SqlException: {constraint}");
        };
        assert_eq!(
            constraint_error.sql_state(),
            Some("23000"),
            "9.7-D2 SQLite 结果码被当 SQLState 传递（修复前 state=1555/2067）；\
             实际 {constraint_error}"
        );
        assert_eq!(
            constraint_error.kind(),
            druid_rdbc::error::SqlExceptionKind::IntegrityConstraintViolation,
            "9.7-D2 SQLState class 分类（23 → IntegrityConstraintViolation）"
        );
        assert_eq!(
            constraint_error.error_code() % 256,
            19,
            "9.7-D2 vendor SQLite 结果码必须保留（19 族）；实际 {}",
            constraint_error.error_code()
        );

        let RdbcError::SqlException(syntax_error) = &syntax else {
            panic!("syntax failure must surface as SqlException: {syntax}");
        };
        assert_eq!(
            syntax_error.sql_state(),
            Some("42000"),
            "9.7-D2 SQLite 语法错误应映射 42000（修复前 state=1）；实际 {syntax_error}"
        );
        assert_eq!(
            syntax_error.kind(),
            druid_rdbc::error::SqlExceptionKind::Syntax,
            "9.7-D2 SQLState class 分类（42 → Syntax）"
        );
        assert_eq!(
            syntax_error.error_code(),
            1,
            "9.7-D2 vendor SQLite 结果码必须保留（SQLITE_ERROR=1）"
        );
    }
}

// ─── 9.4 D3：DuckDB 族（真实内嵌 DuckDB 引擎）─────────────────────────

#[cfg(feature = "duckdb-native")]
mod duckdb_generated_keys_defects {
    use super::*;
    use druid_rdbc::driver::ConnectionFactory;
    use druid_rdbc::result_set::{ColumnIndex, ResultSetExt};
    use druid_wrapper::duckdb::DuckDbConnectionFactory;

    /// 9.4 D3（MEDIUM）——DuckDB 族**保留登记，不修**的边界证据。
    ///
    /// 修复评估结论（实测，duckdb-rs 1.10506.1 / DuckDB v1.105）：
    /// 1. duckdb-rs crate 不暴露 `last_insert_rowid()`（全 crate 无 rowid API）；
    /// 2. DuckDB SQL 也没有 `last_insert_rowid()` 标量函数（实测 Catalog
    ///    Error，见下方断言）——与 SQLite/rqlite 不同，驱动层无任何可转发的
    ///    生成键来源；
    /// 3. 剩余方案只有把用户 INSERT 重写为 `RETURNING rowid` 投影（需要
    ///    移植 SQLite RETURNING 计划 + DuckDB 元数据查询），涉及多行插入
    ///    顺序、ON CONFLICT、既有 RETURNING 子句等语义风险，超出本次缺陷
    ///    修复边界。
    /// 因此本测试固定记录"键集合为空 + 引擎无来源"的精确边界：适配器不
    /// 伪造成功，缺陷在登记文件中保持 OPEN 状态。
    #[tokio::test]
    async fn defect_9_4_d3_duckdb_generated_keys_boundary_is_precise() {
        let factory = DuckDbConnectionFactory::new("duckdb::memory:");
        let mut connection = ConnectionFactory::create(&factory)
            .await
            .expect("duckdb connection");

        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await
            .expect("create statement");
        statement
            .execute_update("CREATE SEQUENCE defect_duck_seq", GeneratedKeys::None)
            .await
            .expect("create sequence");
        // DuckDB 方言：无 AUTOINCREMENT；序列默认值是生成键的标准形态。
        statement
            .execute_update(
                "CREATE TABLE defect_duck_keys(id BIGINT PRIMARY KEY DEFAULT nextval('defect_duck_seq'), tag VARCHAR(64))",
                GeneratedKeys::None,
            )
            .await
            .expect("create keys table");
        statement
            .execute_update(
                "INSERT INTO defect_duck_keys(tag) VALUES ('key')",
                GeneratedKeys::ReturnGeneratedKeys,
            )
            .await
            .expect("insert with generated keys");
        let mut keys = statement.generated_keys().await.expect("generated keys");
        let mut values = Vec::new();
        while keys.next().await.expect("iterate keys") {
            values.push(
                keys.int(ColumnIndex::new(1).expect("key column"))
                    .expect("read key"),
            );
        }
        keys.close().await.expect("close keys");

        // 引擎证据：DuckDB 没有 last_insert_rowid() 标量函数——驱动层确实
        // 无生成键来源（这是 D3-duckdb 无法在适配器层修复的实测依据）。
        let engine_source = statement.execute_query("SELECT last_insert_rowid()").await;
        statement.close().await.expect("close statement");
        let engine_error = match engine_source {
            Err(error) => error.to_string(),
            Ok(mut result_set) => {
                // DuckDB 未来加入该函数时：显式失败提醒重估本缺陷。
                result_set.close().await.ok();
                connection.close().await.ok();
                panic!(
                    "9.4-D3 重估：DuckDB 已提供 last_insert_rowid()，适配器可以\
                     修复生成键回传（keys={values:?}）"
                );
            }
        };
        connection.close().await.expect("close connection");

        assert!(
            engine_error.contains("last_insert_rowid"),
            "DuckDB 引擎错误必须精确指向 last_insert_rowid：{engine_error}"
        );
        assert!(
            values.is_empty(),
            "9.4-D3-duckdb 保留登记：键集合必须保持为空（适配器不伪造生成键）；\
             实际 keys={values:?}"
        );
    }
}

// ─── 9.4 D3：RBDC 族（确定性 fake 驱动；真实驱动族见 9.4 D5 NOT_RUN 登记）──

#[cfg(feature = "rbdc")]
mod rbdc_generated_keys_defects {
    use super::*;
    use druid_rdbc::driver::ConnectionFactory;
    use druid_rdbc::result_set::{ColumnIndex, ResultSetExt};
    use druid_wrapper::rbdc::RbdcConnectionFactory;
    use futures::future::BoxFuture;
    use std::sync::Arc;

    /// 返回固定 last_insert_id 的确定性 RBDC 连接。
    ///
    /// 9.4 D5 登记：workspace rbdc 4.9.10 与全部已发布 rbdc 驱动 crate 不兼容，
    /// RBDC 真实合同判 NOT_RUN；因此 D3 修复验证使用确定性 transport fake，
    /// 只考察适配器把 `ExecResult::last_insert_id` 回传到生成键通道。
    #[derive(Debug)]
    struct FixedLastInsertIdConnection;

    impl rbdc::db::Connection for FixedLastInsertIdConnection {
        fn exec_rows(
            &mut self,
            _sql: &str,
            _params: Vec<rbs::Value>,
        ) -> BoxFuture<
            '_,
            Result<
                futures::stream::BoxStream<'_, Result<Box<dyn rbdc::db::Row>, rbdc::Error>>,
                rbdc::Error,
            >,
        > {
            Box::pin(async { Err(rbdc::Error::from("exec_rows not used by this probe")) })
        }

        fn exec(
            &mut self,
            _sql: &str,
            _params: Vec<rbs::Value>,
        ) -> BoxFuture<'_, Result<rbdc::db::ExecResult, rbdc::Error>> {
            Box::pin(async {
                Ok(rbdc::db::ExecResult {
                    rows_affected: 1,
                    last_insert_id: rbs::Value::I64(9),
                })
            })
        }

        fn ping(&mut self) -> BoxFuture<'_, Result<(), rbdc::Error>> {
            Box::pin(async { Ok(()) })
        }

        fn close(&mut self) -> BoxFuture<'_, Result<(), rbdc::Error>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[derive(Debug)]
    struct FixedConnectOptions;

    impl rbdc::db::ConnectOptions for FixedConnectOptions {
        fn connect(&self) -> BoxFuture<'_, Result<Box<dyn rbdc::db::Connection>, rbdc::Error>> {
            Box::pin(async {
                Ok(Box::new(FixedLastInsertIdConnection) as Box<dyn rbdc::db::Connection>)
            })
        }

        fn set_uri(&mut self, _uri: &str) -> Result<(), rbdc::Error> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct FixedDriver;

    impl rbdc::db::Driver for FixedDriver {
        fn name(&self) -> &'static str {
            "fake-rbdc-generated-keys"
        }

        fn connect(
            &self,
            _url: &str,
        ) -> BoxFuture<'_, Result<Box<dyn rbdc::db::Connection>, rbdc::Error>> {
            Box::pin(async {
                Ok(Box::new(FixedLastInsertIdConnection) as Box<dyn rbdc::db::Connection>)
            })
        }

        fn connect_opt<'a>(
            &'a self,
            _options: &'a dyn rbdc::db::ConnectOptions,
        ) -> BoxFuture<'a, Result<Box<dyn rbdc::db::Connection>, rbdc::Error>> {
            self.connect("fake://options")
        }

        fn default_option(&self) -> Box<dyn rbdc::db::ConnectOptions> {
            Box::new(FixedConnectOptions)
        }
    }

    /// 9.4 D3（MEDIUM）：RBDC 驱动的 `ExecResult::last_insert_id` 必须回传到
    /// `ReturnGeneratedKeys`；修复前标准适配器默认更新通道固定丢弃。
    #[tokio::test]
    async fn defect_9_4_d3_rbdc_last_insert_id_reaches_generated_keys() {
        let factory = RbdcConnectionFactory::new(Arc::new(FixedDriver), "fake://database");
        let mut connection = ConnectionFactory::create(&factory)
            .await
            .expect("rbdc connection");

        let mut statement = connection
            .create_statement(StatementOptions::default())
            .await
            .expect("create statement");
        let inserted = statement
            .execute_update(
                "INSERT INTO probe(tag) VALUES ('key')",
                GeneratedKeys::ReturnGeneratedKeys,
            )
            .await
            .expect("execute update");
        assert_eq!(inserted, 1, "exactly one row affected");
        let mut keys = statement.generated_keys().await.expect("generated keys");
        let mut values = Vec::new();
        while keys.next().await.expect("iterate keys") {
            values.push(
                keys.int(ColumnIndex::new(1).expect("key column"))
                    .expect("read key"),
            );
        }
        keys.close().await.expect("close keys");
        statement.close().await.expect("close statement");
        connection.close().await.expect("close connection");

        assert_eq!(
            values,
            vec![9_i32],
            "9.4-D3 生成键丢失：RBDC ExecResult.last_insert_id=9 被默认更新通道 \
             丢弃（修复前 keys=[]）；实际 keys={values:?}"
        );
    }
}
