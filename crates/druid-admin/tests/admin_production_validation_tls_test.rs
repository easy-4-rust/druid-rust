//! migration-completion-roadmap 10.3 生产验证：TLS 握手与部署安全配置门禁。
//!
//! 覆盖点：
//! - 部署安全门禁：非环回监听必须同时具备 TLS 与认证，且 operator/ingest 角色分离。
//! - TLS 材料：成对 PEM 加载；无效材料在监听启动前被拒绝。
//! - 真实握手：用仓库自带的自签 fixture 证书以 rustls 起 HTTPS 服务（与 standalone
//!   binary 相同的 `AdminTlsMaterial::http_server_config` 路径），信任该证书的客户端
//!   完成 TLS+Bearer 请求；默认客户端拒绝自签证书；明文 HTTP 打 TLS 端口失败。
//! - TLS 下的会话 cookie 必须携带 `Secure`。
//! - 同一 TLS 材料可装配到 Tonic gRPC server/client 两侧。

use std::net::SocketAddr;
use std::time::Duration;

use axum::serve::Listener;
use druid_admin::config::{AdminAuthMode, AdminConfigError, AdminServerConfig, AdminTlsFiles};
use druid_admin::repository::MetricsRepository;

/// 仓库自带的自签测试证书（CN=localhost，SAN 含 DNS:localhost 与 IP:127.0.0.1）。
fn fixture_files() -> AdminTlsFiles {
    let dir = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
    AdminTlsFiles::new(
        format!("{dir}/admin-test-cert.pem"),
        format!("{dir}/admin-test-key.pem"),
    )
}

/// 与 standalone binary 相同形状的测试 TLS 监听器（握手串行化即可满足测试流量）。
struct TlsListener {
    listener: tokio::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
}

impl Listener for TlsListener {
    type Io = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        // axum 0.8 的 Listener 在 accept 内部处理错误：与生产 binary 一样，
        // 失败的 TCP accept 延迟重试，握手失败的连接直接丢弃。
        loop {
            match self.listener.accept().await {
                Ok((stream, addr)) => {
                    if let Ok(io) = self.acceptor.accept(stream).await {
                        return (io, addr);
                    }
                }
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

#[test]
fn remote_bind_requires_tls_and_separate_roles() {
    let loopback: SocketAddr = "127.0.0.1:8080".parse().unwrap();
    let remote: SocketAddr = "10.0.0.7:8080".parse().unwrap();

    // 环回 + TLS + 无认证：允许（TLS-only 的本机部署）。
    let loopback_tls = AdminServerConfig::try_new(
        loopback,
        loopback,
        Some(fixture_files()),
        AdminAuthMode::Disabled,
    );
    assert!(
        loopback_tls.is_ok(),
        "loopback TLS-only deployment is allowed"
    );

    // 非环回 + 无 TLS + 无认证：拒绝（明文暴露面）。
    let insecure = AdminServerConfig::try_new(remote, loopback, None, AdminAuthMode::Disabled);
    assert!(
        matches!(insecure, Err(AdminConfigError::InsecureRemoteBind)),
        "a remote bind without TLS must be rejected, got {insecure:?}"
    );

    // 非环回 + TLS + 单一 Basic 凭据：拒绝（operator 与 ingest 必须分身份）。
    let single_role = AdminServerConfig::try_new(
        remote,
        loopback,
        Some(fixture_files()),
        AdminAuthMode::basic("admin", "secret"),
    );
    assert!(
        matches!(
            single_role,
            Err(AdminConfigError::RemoteRoleSeparationRequired)
        ),
        "a remote bind without role separation must be rejected, got {single_role:?}"
    );

    // 非环回 + TLS + 两角色同凭据：拒绝（角色隔离是硬约束）。
    let merged_roles = AdminServerConfig::try_new(
        remote,
        loopback,
        Some(fixture_files()),
        AdminAuthMode::basic_with_ingest("same", "same", "same", "same"),
    );
    assert!(
        matches!(merged_roles, Err(AdminConfigError::InvalidBasicCredentials)),
        "identical operator/ingest credentials must be rejected, got {merged_roles:?}"
    );

    // 非环回 + TLS + 分角色认证：通过校验。
    let secure = AdminServerConfig::try_new(
        remote,
        loopback,
        Some(fixture_files()),
        AdminAuthMode::basic_with_ingest("admin", "secret", "metrics", "metrics-secret"),
    );
    assert!(
        secure.is_ok(),
        "a fully secured remote deployment passes, got {secure:?}"
    );
}

#[test]
fn invalid_tls_material_is_rejected_before_listening() {
    let loopback: SocketAddr = "127.0.0.1:8080".parse().unwrap();
    let bogus_path = format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
    let bogus = AdminTlsFiles::new(bogus_path.clone(), bogus_path);
    let config =
        AdminServerConfig::try_new(loopback, loopback, Some(bogus), AdminAuthMode::Disabled)
            .unwrap();

    let error = config.load_tls_material().unwrap_err();
    assert!(
        matches!(
            error,
            AdminConfigError::InvalidTlsMaterial | AdminConfigError::TlsMaterialRead(_)
        ),
        "non-PEM material must fail before any listener starts, got {error:?}"
    );
}

#[tokio::test]
async fn https_serves_the_production_router_and_rejects_untrusted_clients() {
    let config = AdminServerConfig::try_new(
        "127.0.0.1:0".parse().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
        Some(fixture_files()),
        AdminAuthMode::basic("admin", "secret"),
    )
    .unwrap();
    let material = config
        .load_tls_material()
        .unwrap()
        .expect("TLS material present");

    let servlet = druid_admin::MonitorViewServlet::from_repository(MetricsRepository::new())
        .with_auth_mode(AdminAuthMode::basic("admin", "secret"))
        .with_bearer_token("console-token")
        .with_secure_cookies(true);
    let app = servlet.router();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tls_listener = TlsListener {
        listener,
        acceptor: tokio_rustls::TlsAcceptor::from(material.http_server_config()),
    };
    let server = tokio::spawn(async move {
        axum::serve(tls_listener, app).await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let base = format!("https://127.0.0.1:{}", addr.port());

    // 信任自签证书的客户端：真实 TLS 握手 + Bearer → 200。
    let certificate =
        reqwest::Certificate::from_pem(include_bytes!("fixtures/admin-test-cert.pem"))
            .expect("fixture certificate parses");
    let trusted = reqwest::Client::builder()
        .add_root_certificate(certificate)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let ok = trusted
        .get(format!("{base}/druid/api/v1/basic"))
        .header("Authorization", "Bearer console-token")
        .send()
        .await
        .expect("TLS handshake with a trusted self-signed certificate must succeed");
    assert_eq!(
        ok.status().as_u16(),
        200,
        "authenticated HTTPS request succeeds"
    );

    // 默认客户端不信任自签证书：握手被客户端拒绝。
    let untrusted = reqwest::Client::new();
    let rejected = untrusted
        .get(format!("{base}/druid/api/v1/basic"))
        .send()
        .await;
    assert!(
        rejected.is_err(),
        "a client without the root certificate must reject the self-signed server"
    );

    // 明文 HTTP 打 TLS 端口：不产生任何 HTTP 响应。
    let plaintext = untrusted
        .get(format!("http://127.0.0.1:{}", addr.port()))
        .send()
        .await;
    assert!(
        plaintext.is_err(),
        "plaintext HTTP against the TLS listener must fail"
    );

    // TLS + secure cookie：登录下发的会话 cookie 必须带 Secure。
    let login = trusted
        .post(format!("{base}/druid/submitLogin"))
        .form(&[("loginUsername", "admin"), ("loginPassword", "secret")])
        .send()
        .await
        .expect("login over TLS succeeds");
    let cookie = login
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("successful login sets a session cookie")
        .to_owned();
    assert_eq!(login.text().await.unwrap(), "success");
    assert!(
        cookie.contains("Secure"),
        "session cookie issued over TLS must be marked Secure, got {cookie}"
    );

    server.abort();
}

#[test]
fn shared_tls_material_configures_both_grpc_sides() {
    let loopback: SocketAddr = "127.0.0.1:8080".parse().unwrap();
    let config = AdminServerConfig::try_new(
        loopback,
        loopback,
        Some(fixture_files()),
        AdminAuthMode::Disabled,
    )
    .unwrap();
    let material = config
        .load_tls_material()
        .unwrap()
        .expect("TLS material present");

    // 同一证书链+私钥装配 Tonic server 身份；客户端以同一证书为信任根。
    let server_tls = tonic::transport::ServerTlsConfig::new().identity(material.grpc_identity());
    let certificate_pem = std::fs::read(fixture_files().certificate_chain_path()).unwrap();
    let client_tls = tonic::transport::ClientTlsConfig::new()
        .ca_certificate(tonic::transport::Certificate::from_pem(certificate_pem))
        .domain_name("localhost");
    let endpoint = tonic::transport::Endpoint::from_shared("https://127.0.0.1:9090")
        .expect("valid endpoint")
        .tls_config(client_tls)
        .expect("client TLS config accepts the fixture chain");
    let _ = (server_tls, endpoint);
}
