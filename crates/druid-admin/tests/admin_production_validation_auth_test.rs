//! migration-completion-roadmap 10.3 生产验证：鉴权、字段脱敏、部分失败降级与只读面。
//!
//! 覆盖点：
//! - 会话登录（`submitLogin`）成功/失败语义与 cookie 属性；缺失/错误/伪造凭据全部拒绝。
//! - Bearer 令牌缺失/错误/前缀大小写错误拒绝；Basic 与 Bearer 两条 operator 通道。
//! - gRPC ingest 边界：缺失/错误/角色不符凭据全部拒绝，operator 与 ingest 角色隔离。
//! - CORS：预检与实际请求只对配置来源放行，放行 Authorization 头。
//! - 字段脱敏：认证开启时 Java 兼容路由 URL/UserName/SQL 全部 `[REDACTED]`，计数保留；
//!   `/druid/metrics` 不回显敏感值；无认证兼容模式保留原文（脱敏绑定认证边界）。
//! - 部分失败：一个健康 poll 节点 + 一个不可达节点 → 200 partial，可用数据仍可读详情。
//! - 只读面：数据路由 GET-only（405）；命令端点要求显式 Basic 并失败关闭（401/403/503，
//!   且不回显 broker 诊断）。

mod common;

use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use druid_admin::config::{AdminAuthMode, AdminDiscoveryConfig, AdminDiscoveryMode};
use druid_admin::repository::MetricsRepository;
use serde_json::{json, Value};

/// `Authorization: Basic ...` 头的值。
fn basic_header(username: &str, password: &str) -> String {
    format!("Basic {}", BASE64.encode(format!("{username}:{password}")))
}

/// 启动一个 loopback Admin HTTP 服务，返回基址与任务句柄。
async fn start_admin(
    build: impl FnOnce(druid_admin::MonitorViewServlet) -> druid_admin::MonitorViewServlet,
) -> (String, tokio::task::JoinHandle<()>) {
    let servlet = build(druid_admin::MonitorViewServlet::from_repository(
        MetricsRepository::new(),
    ));
    let app = servlet.router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    (format!("http://{addr}"), handle)
}

/// 不跟随重定向的 HTTP 客户端；302 断言需要它。
fn no_redirect_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

/// 构造一个带敏感字段的仓库：URL 含密码、用户名、SQL 原文。
fn sensitive_repository() -> MetricsRepository {
    let repository = MetricsRepository::new();
    let (datasource_id, mut entry) =
        common::make_datasource_entry_with_sql(3, "sqlite", 1, 11, "select secret from orders", 5);
    entry.datasource.url =
        Some("jdbc:postgresql://10.0.0.7:5432/orders?password=top-secret".to_owned());
    entry.datasource.user_name = Some("orders_app".to_owned());
    repository.upsert_datasource(datasource_id, entry);
    repository
}

#[tokio::test]
async fn login_flow_issues_session_cookie_and_rejects_wrong_credentials() {
    let (base, task) =
        start_admin(|s| s.with_auth_mode(AdminAuthMode::basic("admin", "secret"))).await;
    let client = reqwest::Client::new();

    // 错误密码：Java 兼容语义是 200 + "error"，且绝不发 session cookie。
    let wrong = client
        .post(format!("{base}/druid/submitLogin"))
        .form(&[("loginUsername", "admin"), ("loginPassword", "nope")])
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status().as_u16(), 200, "Java parity keeps HTTP 200");
    let leaked_cookie = wrong.headers().get("set-cookie").is_none();
    assert_eq!(wrong.text().await.unwrap(), "error");
    assert!(
        leaked_cookie,
        "a failed login must not issue a session cookie"
    );

    // 正确凭据：返回 "success" 并下发 HttpOnly 会话 cookie；无 TLS 时不得带 Secure。
    let ok = client
        .post(format!("{base}/druid/submitLogin"))
        .form(&[("loginUsername", "admin"), ("loginPassword", "secret")])
        .send()
        .await
        .unwrap();
    let cookie = ok
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("successful login must set druid-session")
        .to_owned();
    assert_eq!(ok.text().await.unwrap(), "success");
    assert!(cookie.starts_with("druid-session="), "got {cookie}");
    assert!(
        cookie.contains("HttpOnly"),
        "session cookie must be HttpOnly"
    );
    assert!(cookie.contains("SameSite=Lax"), "got {cookie}");
    assert!(!cookie.contains("Secure"), "plain HTTP must not set Secure");

    // 该会话 cookie 可访问受保护路由。
    let session = cookie.split(';').next().unwrap().to_owned();
    let authorized = no_redirect_client()
        .get(format!("{base}/druid/datasource.json"))
        .header("Cookie", session)
        .send()
        .await
        .unwrap();
    assert_eq!(authorized.status().as_u16(), 200);
    task.abort();
}

#[tokio::test]
async fn protected_routes_reject_missing_wrong_and_forged_credentials() {
    let (base, task) =
        start_admin(|s| s.with_auth_mode(AdminAuthMode::basic("admin", "secret"))).await;
    let client = no_redirect_client();

    // 未认证：302 跳登录页（Java MonitorViewServlet 语义）。
    let anonymous = client
        .get(format!("{base}/druid/datasource.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status().as_u16(), 302);
    assert_eq!(
        anonymous
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok()),
        Some("/druid/login.html")
    );

    // 错误用户名 / 错误密码 / 伪造 session cookie：同样 302。
    let wrong_user = client
        .get(format!("{base}/druid/datasource.json"))
        .header("Authorization", basic_header("intruder", "secret"))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_user.status().as_u16(), 302, "unknown user denied");
    let wrong_password = client
        .get(format!("{base}/druid/datasource.json"))
        .header("Authorization", basic_header("admin", "wrong"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        wrong_password.status().as_u16(),
        302,
        "wrong password denied"
    );
    let forged = client
        .get(format!("{base}/druid/datasource.json"))
        .header("Cookie", "druid-session=forged-deadbeef")
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status().as_u16(), 302, "forged session denied");

    // 公共页面无需认证即可达。
    for path in ["/druid/login.html", "/druid/nopermit.html"] {
        let public = client.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(public.status().as_u16(), 200, "{path} stays public");
    }
    task.abort();
}

#[tokio::test]
async fn bearer_and_basic_variants_gate_the_operator_surface() {
    let (base, task) = start_admin(|s| {
        s.with_auth_mode(AdminAuthMode::basic("admin", "secret"))
            .with_bearer_token("console-token")
    })
    .await;
    let client = no_redirect_client();

    // 正确 Bearer 放行；错误令牌、空令牌、小写 scheme、缺失头全部拒绝。
    let ok = client
        .get(format!("{base}/druid/api/v1/basic"))
        .header("Authorization", "Bearer console-token")
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status().as_u16(), 200);
    for (label, value) in [
        ("wrong token", "Bearer wrong-token"),
        ("empty token", "Bearer"),
        ("lowercase scheme", "bearer console-token"),
        ("unrelated scheme", "Token console-token"),
    ] {
        let denied = client
            .get(format!("{base}/druid/api/v1/basic"))
            .header("Authorization", value)
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status().as_u16(), 302, "{label} must be denied");
    }
    let missing = client
        .get(format!("{base}/druid/api/v1/basic"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status().as_u16(), 302, "missing header denied");

    // 配置了 Basic 凭据时，正确的 Basic 头同样是合法 operator 通道。
    let basic_ok = client
        .get(format!("{base}/druid/api/v1/basic"))
        .header("Authorization", basic_header("admin", "secret"))
        .send()
        .await
        .unwrap();
    assert_eq!(basic_ok.status().as_u16(), 200);
    task.abort();
}

#[tokio::test]
async fn grpc_ingest_boundary_rejects_missing_wrong_and_operator_role() {
    use druid_admin::config::AdminRole;

    let auth = AdminAuthMode::basic_with_ingest("admin", "secret", "metrics", "metrics-secret");

    // 缺失 authorization metadata：unauthenticated。
    let missing = auth.authorize_grpc_request(tonic::Request::new(()));
    assert_eq!(
        missing.err().map(|status| status.code()),
        Some(tonic::Code::Unauthenticated),
        "gRPC ingest without credentials must be unauthenticated"
    );

    // operator 凭据不能当 ingest 用：角色隔离。
    let mut operator = tonic::Request::new(());
    operator.metadata_mut().insert(
        "authorization",
        basic_header("admin", "secret").parse().unwrap(),
    );
    let operator = auth.authorize_grpc_request(operator);
    assert_eq!(
        operator.err().map(|status| status.code()),
        Some(tonic::Code::Unauthenticated),
        "operator credentials must not authorize the ingest role"
    );

    // ingest 密码错误：拒绝。
    let mut wrong = tonic::Request::new(());
    wrong.metadata_mut().insert(
        "authorization",
        basic_header("metrics", "wrong").parse().unwrap(),
    );
    let wrong = auth.authorize_grpc_request(wrong);
    assert_eq!(
        wrong.err().map(|status| status.code()),
        Some(tonic::Code::Unauthenticated),
    );

    // 正确 ingest 凭据：放行并标记 Ingest 角色。
    let mut ingest = tonic::Request::new(());
    ingest.metadata_mut().insert(
        "authorization",
        basic_header("metrics", "metrics-secret").parse().unwrap(),
    );
    let authorized = auth.authorize_grpc_request(ingest).unwrap();
    let role = authorized
        .extensions()
        .get::<AdminRole>()
        .copied()
        .expect("authorized ingest request carries its role");
    assert!(matches!(role, AdminRole::Ingest));

    // HTTP operator 头也不能授权 ingest 角色（authorizes_role_header 侧）。
    assert!(!auth.authorizes_role_header(
        AdminRole::Ingest,
        Some(basic_header("admin", "secret").as_str()),
    ));
    assert!(auth.authorizes_role_header(
        AdminRole::Ingest,
        Some(basic_header("metrics", "metrics-secret").as_str()),
    ));
}

#[tokio::test]
async fn cors_only_configured_origins_get_preflight_and_actual_headers() {
    let (base, task) =
        start_admin(|s| s.with_cors_origins(vec!["https://console.example.com".to_owned()])).await;
    let client = reqwest::Client::new();

    // 预检：放行来源得到 allow-origin/allow-methods/allow-headers，Authorization 允许携带。
    let allowed = client
        .request(
            reqwest::Method::OPTIONS,
            format!("{base}/druid/api/v1/basic"),
        )
        .header("Origin", "https://console.example.com")
        .header("Access-Control-Request-Method", "POST")
        .header(
            "Access-Control-Request-Headers",
            "authorization,content-type",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status().as_u16(), 200);
    let headers = allowed.headers();
    assert_eq!(
        headers
            .get("access-control-allow-origin")
            .and_then(|value| value.to_str().ok()),
        Some("https://console.example.com"),
    );
    let methods = headers
        .get("access-control-allow-methods")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(
        methods.contains("GET") && methods.contains("POST"),
        "got {methods}"
    );
    let allow_headers = headers
        .get("access-control-allow-headers")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert!(
        allow_headers.contains("authorization"),
        "the console must be allowed to send Authorization cross-origin, got {allow_headers}"
    );

    // 实际跨源 GET：放行来源带 allow-origin，未配置来源无任何 CORS 头。
    let actual = client
        .get(format!("{base}/druid/api/v1/basic"))
        .header("Origin", "https://console.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(
        actual
            .headers()
            .get("access-control-allow-origin")
            .and_then(|value| value.to_str().ok()),
        Some("https://console.example.com"),
    );
    let refused = client
        .get(format!("{base}/druid/api/v1/basic"))
        .header("Origin", "https://evil.example.com")
        .send()
        .await
        .unwrap();
    assert!(
        refused
            .headers()
            .get("access-control-allow-origin")
            .is_none(),
        "unconfigured origin must not receive CORS headers"
    );
    task.abort();
}

#[tokio::test]
async fn sensitive_fields_are_redacted_on_java_routes_and_absent_from_metrics() {
    let repository = sensitive_repository();
    // 同一份敏感仓库挂两个 servlet：认证版（脱敏）与 loopback 兼容版（保留原文）。
    let authed_servlet = druid_admin::MonitorViewServlet::from_repository(repository.clone())
        .with_auth_mode(AdminAuthMode::basic("admin", "secret"))
        .with_bearer_token("console-token");
    let authed_app = authed_servlet.router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let authed_addr = listener.local_addr().unwrap();
    let authed_task = tokio::spawn(async move { axum::serve(listener, authed_app).await.unwrap() });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let base = format!("http://{authed_addr}");
    let compatible = druid_admin::MonitorViewServlet::from_repository(repository);
    let compatible_app = compatible.router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let compatible_addr = listener.local_addr().unwrap();
    let compatible_task =
        tokio::spawn(async move { axum::serve(listener, compatible_app).await.unwrap() });
    tokio::time::sleep(Duration::from_millis(50)).await;

    let authed = reqwest::Client::new();
    let datasources: Value = authed
        .get(format!("{base}/druid/datasource.json"))
        .header("Authorization", "Bearer console-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let row = &datasources["Content"][0];
    assert_eq!(row["URL"], "[REDACTED]", "datasource URL must be redacted");
    assert_eq!(
        row["UserName"], "[REDACTED]",
        "datasource user must be redacted"
    );
    let body = datasources.to_string();
    assert!(!body.contains("top-secret"), "password leaked via {body}");
    assert!(
        !body.contains("orders_app"),
        "username leaked via datasource list"
    );
    assert!(!body.contains("jdbc:postgresql"), "raw JDBC URL leaked");

    // 计数字段保持真实值，不被脱敏吞掉。
    assert_eq!(row["ActiveCount"], 0);
    assert_eq!(row["Identity"], 3);

    // SQL 原文在 Java 兼容路由同样脱敏，计数保留。
    let sql: Value = authed
        .get(format!("{base}/druid/sql.json"))
        .header("Authorization", "Bearer console-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        sql["Content"][0]["SQL"], "[REDACTED]",
        "SQL text must be redacted"
    );
    assert_eq!(sql["Content"][0]["ExecuteCount"], 5);

    // 版本化 API 在认证开启时报告 SQL 原文受限：UI 隐藏原文、搜索禁用。
    let v1: Value = authed
        .get(format!("{base}/druid/api/v1/basic"))
        .header("Authorization", "Bearer console-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        v1["sqlTextVisible"], false,
        "auth must signal the UI to hide SQL text"
    );

    // secure 模式禁止用 search 推断被隐藏的原文：按原文搜索必须零命中。
    let searched: Value = authed
        .get(format!("{base}/druid/api/v1/sql"))
        .query(&[("search", "secret")])
        .header("Authorization", "Bearer console-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        searched["rows"].as_array().unwrap().len(),
        0,
        "SQL-text search must not leak hidden statements"
    );

    // /metrics 文本：只含身份标签，不回显 URL/用户/密码。
    let metrics = authed
        .get(format!("{base}/metrics"))
        .header("Authorization", "Bearer console-token")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for secret in ["top-secret", "orders_app", "jdbc:postgresql"] {
        assert!(
            !metrics.contains(secret),
            "metrics exposition leaked {secret}"
        );
    }

    // 同仓库无认证（loopback 兼容模式）保留原文：脱敏严格跟随认证边界。
    let compatible_body: Value =
        reqwest::get(format!("http://{compatible_addr}/druid/datasource.json"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(
        compatible_body["Content"][0]["URL"],
        "jdbc:postgresql://10.0.0.7:5432/orders?password=top-secret",
        "compatibility mode on loopback keeps the raw management JSON"
    );
    let compatible_v1: Value = reqwest::get(format!("http://{compatible_addr}/druid/api/v1/basic"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        compatible_v1["sqlTextVisible"], true,
        "the loopback compatibility mode keeps the full operator view"
    );
    assert_eq!(
        compatible_body["Content"][0]["URL"],
        "jdbc:postgresql://10.0.0.7:5432/orders?password=top-secret",
        "compatibility mode on loopback keeps the raw management JSON"
    );
    authed_task.abort();
    compatible_task.abort();
}

#[tokio::test]
async fn partial_failure_keeps_available_data_readable() {
    use axum::{routing::get, Json, Router};

    // 一个健康 poll 节点 + 一个不可达节点：部分失败不得吞掉可用数据。
    let node = Router::new()
        .route(
            "/druid/datasource.json",
            get(|| async {
                Json(json!({"ResultCode":1,"Content":[
                    {"Identity":1,"Name":"real-node","DbType":"sqlite","ActiveCount":4}
                ]}))
            }),
        )
        .route(
            "/druid/sql.json",
            get(|| async {
                Json(json!({"ResultCode":1,"Content":[
                    {"ID":7,"DataSource":1,"SQL":"select * from orders","ExecuteCount":9}
                ]}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let node_addr = listener.local_addr().unwrap();
    let node_task = tokio::spawn(async move { axum::serve(listener, node).await.unwrap() });

    let config = AdminDiscoveryConfig {
        mode: AdminDiscoveryMode::Poll,
        applications: vec!["orders".into()],
        endpoints: vec![format!("http://{node_addr}"), "http://127.0.0.1:1".into()],
    };
    let source = config
        .build_management_source(MetricsRepository::new())
        .unwrap();
    let app = druid_admin::MonitorViewServlet::from_management_source(source).router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let base = format!("http://{address}/druid/api/v1");

    // 列表：200 + partial=true + failures 恰好一条（不可达节点），健康节点数据在列。
    let datasources: Value = reqwest::get(format!("{base}/datasources"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(datasources["partial"], true, "got {datasources}");
    let failures = datasources["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 1, "only the dead endpoint failed");
    assert!(
        failures[0]
            .as_object()
            .expect("failure entries are objects")
            .contains_key("reason"),
        "failures must explain themselves"
    );
    let rows = datasources["datasources"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "real-node");
    assert_eq!(rows[0]["source"], "poll");
    assert_eq!(rows[0]["activeCount"], 4, "healthy node values survive");
    let service_id = rows[0]["serviceId"].as_str().expect("serviceId").to_owned();
    assert!(
        datasources["observedAt"].is_string(),
        "snapshot must carry an observation timestamp"
    );

    // 部分失败不阻塞可用数据的详情读取。
    let detail: Value = reqwest::Client::new()
        .get(format!("{base}/datasources/1"))
        .query(&[("serviceId", service_id.as_str())])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["datasource"]["name"], "real-node", "got {detail}");

    // SQL 列表同样 partial，且健康节点 SQL 可用。
    let sql: Value = reqwest::get(format!("{base}/sql"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sql["partial"], true);
    assert_eq!(sql["rows"][0]["sql"], "select * from orders");

    task.abort();
    node_task.abort();
}

#[tokio::test]
async fn data_routes_are_get_only_and_command_path_fails_closed() {
    // 无认证兼容 servlet：验证路由方法面本身是只读的。
    let (base, task) = start_admin(std::convert::identity).await;
    let client = reqwest::Client::new();
    for (label, method, path) in [
        (
            "POST datasource.json",
            reqwest::Method::POST,
            "/druid/datasource.json",
        ),
        ("PUT sql.json", reqwest::Method::PUT, "/druid/sql.json"),
        (
            "DELETE v1 datasources",
            reqwest::Method::DELETE,
            "/druid/api/v1/datasources",
        ),
        (
            "PATCH v1 health",
            reqwest::Method::PATCH,
            "/druid/api/v1/health",
        ),
    ] {
        let response = client
            .request(method, format!("{base}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status().as_u16(),
            405,
            "{label} must be rejected: the management surface is read-only"
        );
    }

    // 命令端点：无认证配置时直接 403（不能被 Disabled 模式放行）。
    let command_body = json!({
        "serviceName": "orders",
        "instanceId": "i-1",
        "bootId": "boot-1",
        "commandId": "c-1",
        "type": "resetStats",
        "targetDatasourceIds": [1],
    });
    let disabled = client
        .post(format!("{base}/druid/api/commands"))
        .json(&command_body)
        .send()
        .await
        .unwrap();
    assert_eq!(disabled.status().as_u16(), 403);
    assert!(disabled.text().await.unwrap().contains("Basic"));

    // 无 broker：即使凭据正确也失败关闭。
    let (authed_base, authed_task) = start_admin(|s| {
        s.with_auth_mode(AdminAuthMode::basic("admin", "secret"))
            .with_bearer_token("console-token")
    })
    .await;
    let authed = reqwest::Client::new();
    let bearer_only = authed
        .post(format!("{authed_base}/druid/api/commands"))
        .header("Authorization", "Bearer console-token")
        .json(&command_body)
        .send()
        .await
        .unwrap();
    assert_eq!(
        bearer_only.status().as_u16(),
        401,
        "the command channel requires explicit Basic, not a console bearer"
    );
    let wrong_basic = authed
        .post(format!("{authed_base}/druid/api/commands"))
        .header("Authorization", basic_header("admin", "wrong"))
        .json(&command_body)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_basic.status().as_u16(), 401);
    let missing_broker = authed
        .post(format!("{authed_base}/druid/api/commands"))
        .header("Authorization", basic_header("admin", "secret"))
        .json(&command_body)
        .send()
        .await
        .unwrap();
    assert_eq!(missing_broker.status().as_u16(), 503);

    task.abort();
    authed_task.abort();
}

#[tokio::test]
async fn command_and_reset_paths_are_authenticated_and_sanitized() {
    let broker = druid_admin::CommandBroker::new(64, Duration::from_secs(5));
    let (base, task) = start_admin(|s| {
        s.with_auth_mode(AdminAuthMode::basic("admin", "secret"))
            .with_bearer_token("console-token")
            .with_command_broker(broker)
    })
    .await;
    let client = reqwest::Client::new();

    // resetStats 命令在没有 live stream 时失败关闭；响应只保留类别，不回显诊断。
    let command = client
        .post(format!("{base}/druid/api/commands"))
        .header("Authorization", basic_header("admin", "secret"))
        .json(&json!({
            "serviceName": "orders",
            "instanceId": "i-1",
            "bootId": "boot-1",
            "commandId": "c-1",
            "type": "resetStats",
            "targetDatasourceIds": [1],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(command.status().as_u16(), 503);
    let body: Value = command.json().await.unwrap();
    assert_eq!(body["success"], false);
    assert_eq!(
        body["error"], "target service is unavailable",
        "broker diagnostics must not be reflected, got {body}"
    );

    // reset-all.json 在没有任何接入流时是安全空操作（没有可重置目标）。
    let reset: Value = client
        .get(format!("{base}/druid/reset-all.json"))
        .header("Authorization", "Bearer console-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reset["ResultCode"], 1, "got {reset}");
    assert!(
        reset["Content"].is_null(),
        "no attached stream, nothing reset"
    );

    task.abort();
}
