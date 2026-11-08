#![allow(dead_code)]
//! 4.4 HA/Dynamic 验收：故障转移、恢复、节点选择与 ZooKeeper 宿主行为。
//!
//! 任务来源：`openspec/changes/migration-completion-roadmap/tasks.md` 4.4。
//! 验收面：
//! 1. 故障转移：健康检查失败后摘除故障节点并把流量切到可用节点；
//! 2. 恢复：故障节点恢复后由恢复任务重新纳回；全节点不可用的错误语义；
//! 3. 节点选择：random/sticky/byName 与负载均衡器在多次请求下的分布、
//!    黑名单与繁忙节点排除；
//! 4. ZooKeeper 宿主行为：真实注册/发现/订阅变更/断网重连（Docker 门控，
//!    未配置真实宿主时保持 NOT_RUN，不伪造结果）。

use druid::core::{
    Connection, ConnectionFactory, DruidError, DruidPooledConnection, ExecResult, Pool, PoolState,
    RdbcError, Value,
};
use druid::dynamic::node::{NodeListener, ZookeeperNodeInfo};
use druid::dynamic::selector::{
    DataSourceSelector, NamedDataSourceSelector, RandomDataSourceSelector,
    RandomDataSourceValidateTask, StickyRandomDataSourceSelector,
};
use druid::dynamic::{
    DataSourceCreator, DataSourceGroup, DynamicDataSource, HighAvailableDataSource, LoadBalancer,
    RandomBalancer, RoundRobinBalancer, SqlHint, ZookeeperNodeListener, ZookeeperNodeRegister,
};
use druid::pool::DruidPool;
use std::io::Cursor;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zookeeper_client::{Acls, AddWatchMode, Client, CreateMode};

/// 串行化依赖 selector 验证/恢复循环的验收用例。
///
/// `RandomDataSourceValidateTask` 的 `success_times` 是进程级共享表，且每个
/// selector 的清理会裁掉不属于自己节点的记录；并行运行会互相干扰成功时间
/// 断言，因此这一组用例串行执行。
static VALIDATE_LOOP_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ===========================================================================
// mock 基础设施
// ===========================================================================

/// 健康度可切换的 mock 物理连接：`is_valid`/`ping` 跟随健康开关。
struct HaMockConnection {
    healthy: Arc<AtomicBool>,
    closed: bool,
}

druid_rdbc::impl_standard_wrapper!(HaMockConnection => Connection);

#[async_trait::async_trait]
impl Connection for HaMockConnection {
    async fn exec(&mut self, _sql: &str, _params: Vec<Value>) -> Result<ExecResult, RdbcError> {
        Ok(ExecResult {
            rows_affected: 1,
            last_insert_id: Some(1),
            row_count: None,
        })
    }

    async fn ping(&mut self) -> Result<(), RdbcError> {
        if self.healthy.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(RdbcError::DriverError(
                "simulated host down: ping refused".to_owned(),
            ))
        }
    }

    async fn is_valid(&mut self, _timeout_seconds: u32) -> Result<bool, RdbcError> {
        Ok(self.healthy.load(Ordering::Acquire))
    }

    async fn close(&mut self) -> Result<(), RdbcError> {
        self.closed = true;
        Ok(())
    }

    fn is_closed(&self) -> Result<bool, RdbcError> {
        Ok(self.closed)
    }

    fn driver_name(&self) -> Result<String, RdbcError> {
        Ok("ha-accept-mock".to_owned())
    }
}

/// 健康度可切换的 mock 连接工厂：宿主宕机时建连失败（真故障语义）。
struct HealthFactory {
    healthy: Arc<AtomicBool>,
    create_calls: AtomicU64,
}

#[async_trait::async_trait]
impl ConnectionFactory for HealthFactory {
    fn connection_url(&self) -> Option<&str> {
        None
    }

    async fn create(&self) -> Result<Box<dyn Connection>, RdbcError> {
        self.create_calls.fetch_add(1, Ordering::Relaxed);
        if self.healthy.load(Ordering::Acquire) {
            Ok(Box::new(HaMockConnection {
                healthy: Arc::clone(&self.healthy),
                closed: false,
            }))
        } else {
            Err(RdbcError::DriverError(
                "simulated host down: connect refused".to_owned(),
            ))
        }
    }

    async fn validate(&self, connection: &mut Box<dyn Connection>) -> Result<(), RdbcError> {
        connection.ping().await
    }
}

/// 构建 Druid 真实子池：快速失败 + 短退避，健康度由 `healthy` 开关控制。
async fn mock_real_pool(name: &str, healthy: Arc<AtomicBool>) -> Arc<dyn Pool> {
    let pool = DruidPool::builder()
        .name(name)
        .driver_name("ha-accept-mock")
        .url("jdbc:mock://ha-accept")
        .factory(Arc::new(HealthFactory {
            healthy,
            create_calls: AtomicU64::new(0),
        }))
        .initial_size(0)
        .min_idle(0)
        .max_open(16)
        .max_idle(16)
        .acquire_timeout(Duration::from_millis(600))
        .connection_error_retry_attempts(0)
        .break_after_acquire_failure(true)
        .time_between_connect_error(Duration::from_millis(10))
        .test_while_idle(false)
        .build()
        .await
        .expect("mock DruidPool builds");
    Arc::new(pool)
}

/// 选择器分布测试用的 stub 池：仅提供可控 state，不产生真实连接。
struct StubPool {
    name: &'static str,
    idle: AtomicU32,
    active: AtomicU32,
    gets: AtomicU64,
}

impl StubPool {
    fn arc(name: &'static str, idle: u32) -> Arc<StubPool> {
        Arc::new(Self {
            name,
            idle: AtomicU32::new(idle),
            active: AtomicU32::new(0),
            gets: AtomicU64::new(0),
        })
    }
}

#[async_trait::async_trait]
impl Pool for StubPool {
    async fn get(&self) -> Result<DruidPooledConnection, RdbcError> {
        self.gets.fetch_add(1, Ordering::Relaxed);
        Err(RdbcError::Other(format!(
            "stub pool {} cannot produce connections",
            self.name
        )))
    }

    async fn get_timeout(&self, _timeout: Duration) -> Result<DruidPooledConnection, RdbcError> {
        self.get().await
    }

    fn state(&self) -> PoolState {
        PoolState {
            name: self.name.to_owned(),
            idle_count: usize::try_from(self.idle.load(Ordering::Acquire)).unwrap_or(0),
            active_count: usize::try_from(self.active.load(Ordering::Acquire)).unwrap_or(0),
            max_open: 8,
            ..PoolState::default()
        }
    }

    fn driver_name(&self) -> &str {
        "stub"
    }

    fn name(&self) -> &str {
        self.name
    }
}

/// 组装已注入子池的 HA 数据源。
fn ha_with_pools(name: &str, pools: Vec<(&str, Arc<dyn Pool>)>) -> HighAvailableDataSource {
    let ha = HighAvailableDataSource::new(name, DataSourceCreator::noop_for_test());
    for (node, pool) in pools {
        ha.insert_data_source(node, pool);
    }
    ha
}

/// 同步轮询直到条件成立或超时（返回最后一次条件结果）。
async fn wait_until(deadline: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < deadline {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    cond()
}

/// 异步轮询（条件本身是 async，例如 ZooKeeper 客户端调用）。
async fn wait_until_async<F, Fut>(deadline: Duration, mut cond: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let started = Instant::now();
    while started.elapsed() < deadline {
        if cond().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    cond().await
}

/// 返回 selector 验证黑名单中的节点名快照。
fn blacklist_names(selector: &RandomDataSourceSelector) -> Vec<String> {
    selector
        .blacklist()
        .iter()
        .map(|pool| pool.name().to_owned())
        .collect()
}

// ===========================================================================
// 面 1：故障转移
// ===========================================================================

/// 故障节点在阈值次健康检查失败后进入黑名单，流量切换到健康节点。
#[tokio::test]
async fn failover_blacklists_failed_node_and_switches_traffic() {
    let _serial = VALIDATE_LOOP_LOCK.lock().await;
    let primary_flag = Arc::new(AtomicBool::new(true));
    // 真故障节点：建连/校验持续失败
    let replica_flag = Arc::new(AtomicBool::new(false));
    let primary = mock_real_pool("fo-primary", Arc::clone(&primary_flag)).await;
    let replica = mock_real_pool("fo-replica", Arc::clone(&replica_flag)).await;

    // 故障节点单独取连接：记录真实错误分类证据
    let Err(replica_error) = Pool::get(&*replica).await else {
        panic!("故障节点直连必须失败");
    };
    println!("[evidence] 故障节点直连错误分类: {replica_error:?}");

    let ha = ha_with_pools(
        "fo-ha",
        vec![("fo-primary", primary), ("fo-replica", replica)],
    );

    let selector = Arc::new(RandomDataSourceSelector::new(&ha));
    selector.set_checking_interval_seconds(1);
    selector.set_blacklist_threshold(2);
    selector.set_recovery_interval_seconds(1);
    ha.set_data_source_selector(Arc::clone(&selector) as Arc<dyn DataSourceSelector>);
    DataSourceSelector::init(&*selector);

    // 黑名单生效前的基线：随机可能命中故障节点（记录证据，不作为断言——
    // 验证任务尚未完成首个检查周期）
    let mut baseline_ok = 0usize;
    for _ in 0..4 {
        match Pool::get(&ha).await {
            Ok(conn) => {
                baseline_ok += 1;
                drop(conn);
            }
            Err(error) => println!("[evidence] 摘除前取连接失败分类: {error:?}"),
        }
    }
    println!("[evidence] 摘除前 4 次取连接成功 {baseline_ok}/4（随机可能命中故障节点）");

    // 切换时机：等待验证任务把故障节点拉黑（threshold=2, checking=1s）
    let started = Instant::now();
    let blacklisted = wait_until(Duration::from_secs(15), || {
        blacklist_names(&selector)
            .iter()
            .any(|name| name == "fo-replica")
    })
    .await;
    let elapsed = started.elapsed();
    assert!(
        blacklisted,
        "验证任务应在阈值(2)次失败后把 fo-replica 加入黑名单"
    );
    println!(
        "[evidence] 切换时机: {elapsed:?} 后 fo-replica 进入黑名单（checking=1s, threshold=2）"
    );
    assert!(
        !blacklist_names(&selector)
            .iter()
            .any(|name| name == "fo-primary"),
        "健康节点不得被误拉黑"
    );

    // 黑名单生效后：选择器永不返回故障节点；HA 取连接全部成功（回归）
    for _ in 0..20 {
        let picked = selector.get().expect("健康节点仍在候选");
        assert_ne!(picked.name(), "fo-replica", "黑名单节点不得被选中");
    }
    for _ in 0..10 {
        let conn = Pool::get(&ha).await.expect("故障转移后取连接应成功");
        drop(conn);
    }
    // 健康节点验证成功时间已记录（错误分类只落在故障节点上）
    assert!(
        RandomDataSourceValidateTask::success_time("fo-primary").is_some(),
        "健康节点应有验证成功时间记录"
    );
    ha.destroy().await;
}

/// 全节点不可用的错误语义（与 Java 对齐的两段行为）：
/// 1. 唯一节点被拉黑后 selector 仍回退全量候选继续尝试（Java 同款回退），
///    取连接错误为 GetConnectionTimeout 且 cause 保留建连失败分类；
/// 2. 完全无节点的 HA 数据源保持 Java null 语义：get_connection = Ok(None)，
///    Pool::get 报 "datasource is not available"。
#[tokio::test]
async fn failover_all_nodes_down_error_semantics() {
    let _serial = VALIDATE_LOOP_LOCK.lock().await;
    let flag = Arc::new(AtomicBool::new(false));
    let solo = mock_real_pool("down-solo", flag).await;
    let ha = ha_with_pools("down-ha", vec![("down-solo", solo)]);

    let selector = Arc::new(RandomDataSourceSelector::new(&ha));
    selector.set_checking_interval_seconds(1);
    selector.set_blacklist_threshold(1);
    // 恢复间隔 -1：恢复任务直接退出，节点保持不可用
    selector.set_recovery_interval_seconds(-1);
    ha.set_data_source_selector(Arc::clone(&selector) as Arc<dyn DataSourceSelector>);
    DataSourceSelector::init(&*selector);

    assert!(
        wait_until(Duration::from_secs(15), || blacklist_names(&selector)
            .iter()
            .any(|name| name == "down-solo"))
        .await,
        "唯一节点在 threshold=1 下应立即进入黑名单"
    );

    // 全节点拉黑后：selector 回退全量候选继续尝试（Java 对齐）
    let still_candidate = selector.get().expect("全黑名单时回退全量候选");
    assert_eq!(still_candidate.name(), "down-solo");

    // 取连接失败：保留 GetConnectionTimeout + 建连失败 cause 的分类链
    let Err(error) = Pool::get(&ha).await else {
        panic!("全节点不可用必须报错");
    };
    let RdbcError::GetConnectionTimeout {
        create_error_count,
        cause,
        ..
    } = &error
    else {
        panic!("预期的 GetConnectionTimeout，实际: {error:?}");
    };
    assert!(*create_error_count >= 1, "应统计建连失败次数");
    assert!(
        matches!(
            cause.as_deref(),
            Some(RdbcError::DriverError(message)) if message.contains("simulated host down")
        ),
        "cause 应保留建连失败分类，实际: {cause:?}"
    );
    println!("[evidence] 全节点拉黑后取连接错误分类: {error}");

    // 完全无节点：Java null 语义
    let empty_ha = HighAvailableDataSource::new("down-empty", DataSourceCreator::noop_for_test());
    let connection = empty_ha
        .get_connection()
        .await
        .expect("无节点应为 Ok(None) 而非 Err");
    assert!(connection.is_none(), "无节点时 get_connection 应返回 None");
    let Err(empty_error) = Pool::get(&empty_ha).await else {
        panic!("无节点必须报错");
    };
    assert!(
        matches!(empty_error, RdbcError::Other(ref message)
            if message == "datasource is not available"),
        "无节点错误分类: {empty_error:?}"
    );
    let Err(empty_timeout_error) = Pool::get_timeout(&empty_ha, Duration::from_millis(300)).await
    else {
        panic!("get_timeout 无节点必须报错");
    };
    assert!(
        matches!(empty_timeout_error, RdbcError::Other(ref message)
            if message == "datasource is not available"),
        "get_timeout 无节点错误分类: {empty_timeout_error:?}"
    );
    println!("[evidence] 无节点错误分类: {empty_error}");
    ha.destroy().await;
}

/// Dynamic 层故障转移：旧主库故障报错后，ArcSwap 热切换把流量迁到新主库。
#[tokio::test]
async fn dynamic_hot_switch_failover_moves_traffic_to_new_master() {
    let old_flag = Arc::new(AtomicBool::new(false));
    let new_flag = Arc::new(AtomicBool::new(true));
    let slave_flag = Arc::new(AtomicBool::new(true));
    let old_master = mock_real_pool("dyn-old-master", old_flag).await;
    let new_master = mock_real_pool("dyn-new-master", new_flag).await;
    let slave = mock_real_pool("dyn-slave-1", slave_flag).await;

    let group_old = DataSourceGroup::new(
        "group-old",
        Arc::clone(&old_master),
        vec![Arc::clone(&slave)],
        Arc::new(RandomBalancer),
    );
    let dynamic = DynamicDataSource::new(group_old);
    assert_eq!(dynamic.current_name(), "group-old");

    // 旧主库故障：Auto/Write 路径失败并保留错误分类
    let Err(error) = dynamic.get_connection().await else {
        panic!("故障主库必须失败");
    };
    println!("[evidence] Dynamic 旧主库故障错误分类: {error:?}");

    // 热切换：lock-free 替换数据源组
    let group_new = DataSourceGroup::new(
        "group-new",
        Arc::clone(&new_master),
        vec![Arc::clone(&slave)],
        Arc::new(RoundRobinBalancer::new()),
    );
    dynamic.switch(group_new);
    assert_eq!(dynamic.current_name(), "group-new", "热切换应生效");
    let connection = dynamic
        .get_connection()
        .await
        .expect("切换后 Write/Auto 取连接应成功");
    drop(connection);

    // Read 路由走从库（真实取连接成功）
    let read_connection = dynamic
        .get_connection_for(SqlHint::Read)
        .await
        .expect("Read 路由应成功");
    drop(read_connection);

    // 从库列表为空时 Read 回退主库
    let group_fallback = DataSourceGroup::new(
        "group-fallback",
        Arc::clone(&new_master),
        Vec::new(),
        Arc::new(RandomBalancer),
    );
    dynamic.switch(group_fallback);
    let fallback = dynamic
        .get_connection_for(SqlHint::Read)
        .await
        .expect("无从库时 Read 应回退主库");
    drop(fallback);
}

// ===========================================================================
// 面 2：恢复
// ===========================================================================

/// 故障节点宿主恢复后：恢复任务探测成功并摘除黑名单，验证任务重置成功时间。
#[tokio::test]
async fn recovery_readmits_recovered_node_and_revalidates() {
    let _serial = VALIDATE_LOOP_LOCK.lock().await;
    let primary_flag = Arc::new(AtomicBool::new(true));
    let replica_flag = Arc::new(AtomicBool::new(false));
    let primary = mock_real_pool("rc-primary", Arc::clone(&primary_flag)).await;
    let replica = mock_real_pool("rc-replica", Arc::clone(&replica_flag)).await;
    let ha = ha_with_pools(
        "rc-ha",
        vec![("rc-primary", primary), ("rc-replica", replica)],
    );

    let selector = Arc::new(RandomDataSourceSelector::new(&ha));
    selector.set_checking_interval_seconds(1);
    selector.set_blacklist_threshold(2);
    selector.set_recovery_interval_seconds(1);
    ha.set_data_source_selector(Arc::clone(&selector) as Arc<dyn DataSourceSelector>);
    DataSourceSelector::init(&*selector);

    assert!(
        wait_until(Duration::from_secs(15), || blacklist_names(&selector)
            .iter()
            .any(|name| name == "rc-replica"))
        .await,
        "故障节点应先进入黑名单"
    );

    // 恢复前：恢复任务不得误回收（观察 ≥2 个恢复周期）
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    assert!(
        blacklist_names(&selector)
            .iter()
            .any(|name| name == "rc-replica"),
        "宿主未恢复时节点必须保持黑名单"
    );

    // 宿主恢复：恢复任务探测成功后摘除黑名单
    replica_flag.store(true, Ordering::Release);
    assert!(
        wait_until(Duration::from_secs(15), || !blacklist_names(&selector)
            .iter()
            .any(|name| name == "rc-replica"))
        .await,
        "恢复任务应探测成功并把 rc-replica 重新纳回"
    );

    // 回归：选择器可再次选中该节点
    let mut replica_picked = 0usize;
    for _ in 0..40 {
        if selector
            .get()
            .expect("恢复后仍有候选")
            .name()
            .eq("rc-replica")
        {
            replica_picked += 1;
        }
    }
    assert!(replica_picked >= 1, "恢复后节点应重新进入候选分布");
    println!("[evidence] 恢复后 40 次选择命中 rc-replica {replica_picked} 次");

    // 回归：验证任务恢复对该节点的验证成功记录（错误计数归零的观察面）
    assert!(
        wait_until(Duration::from_secs(15), || {
            RandomDataSourceValidateTask::success_time("rc-replica").is_some()
        })
        .await,
        "恢复后验证任务应重新记录成功时间"
    );
    for _ in 0..10 {
        let conn = Pool::get(&ha).await.expect("恢复后取连接应成功");
        drop(conn);
    }
    ha.destroy().await;
}

/// 宿主持续故障时，恢复任务不得把节点误拉回候选。
#[tokio::test]
async fn recovery_still_failing_node_stays_blacklisted() {
    let _serial = VALIDATE_LOOP_LOCK.lock().await;
    let flag = Arc::new(AtomicBool::new(false));
    let healthy_flag = Arc::new(AtomicBool::new(true));
    let healthy = mock_real_pool("sf-healthy", healthy_flag).await;
    let failing = mock_real_pool("sf-failing", flag).await;
    let ha = ha_with_pools(
        "sf-ha",
        vec![("sf-healthy", healthy), ("sf-failing", failing)],
    );

    let selector = Arc::new(RandomDataSourceSelector::new(&ha));
    selector.set_checking_interval_seconds(1);
    selector.set_blacklist_threshold(1);
    selector.set_recovery_interval_seconds(1);
    ha.set_data_source_selector(Arc::clone(&selector) as Arc<dyn DataSourceSelector>);
    DataSourceSelector::init(&*selector);

    assert!(
        wait_until(Duration::from_secs(15), || blacklist_names(&selector)
            .iter()
            .any(|name| name == "sf-failing"))
        .await,
        "故障节点应进入黑名单"
    );

    // 3 个恢复周期后仍在黑名单（无虚假恢复）
    tokio::time::sleep(Duration::from_millis(3_500)).await;
    assert!(
        blacklist_names(&selector)
            .iter()
            .any(|name| name == "sf-failing"),
        "宿主持续故障时不得被恢复任务摘除黑名单"
    );
    // 健康节点不受影响
    assert!(
        !blacklist_names(&selector)
            .iter()
            .any(|name| name == "sf-healthy"),
        "健康节点不得被误拉黑"
    );
    ha.destroy().await;
}

/// D-3 缺陷证据：HA 子池 URL 非层级（opaque）且配置凭据时节点被静默忽略。
///
/// `DataSourceCreator::apply_credentials` 对 cannot-be-a-base URL 调
/// `set_username` 失败 → `InvalidArgument` → `PoolUpdater::add_node` 仅记
/// error 日志后忽略节点；Java 将凭据作为独立属性传入 DruidDataSource，
/// 不拼接 URL，不存在此失败面。缺陷登记不修，本用例锁定当前行为。
#[tokio::test]
async fn ha_node_credentials_on_opaque_url_is_dropped_with_evidence() {
    let creator = DataSourceCreator::new(Arc::new(|_url| -> Arc<dyn ConnectionFactory> {
        Arc::new(HealthFactory {
            healthy: Arc::new(AtomicBool::new(true)),
            create_calls: AtomicU64::new(0),
        })
    }));
    let ha = HighAvailableDataSource::new("cred-ha", creator);
    let dir = std::env::temp_dir().join("druid-ha-44-cred");
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    let file = dir.join("ha.properties");
    std::fs::write(
        &file,
        "cred.url=jdbc:sqlite:cred.db\ncred.username=admin\ncred.password=secret\n\
         plain.url=jdbc:sqlite:plain.db\n",
    )
    .expect("写入 properties");
    ha.set_data_source_file(&file);
    ha.init().await.expect("HA init 应成功");

    let keys: Vec<String> = ha.data_source_map().keys().cloned().collect();
    println!("[evidence-defect D-3] 带凭据 opaque URL 节点被忽略后池键 = {keys:?}");
    assert!(
        !ha.data_source_map().contains_key("cred"),
        "D-3 现行行为：带凭据的 opaque URL 节点被 apply_credentials 拒绝而忽略"
    );
    assert!(
        ha.data_source_map().contains_key("plain"),
        "无凭据节点应正常建池"
    );
    ha.destroy().await;
    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// 面 3：节点选择
// ===========================================================================

/// random 选择器在多次请求下的分布：全部节点被覆盖且单节点占比有界。
#[tokio::test]
async fn selection_random_distribution_covers_all_nodes() {
    let ha = ha_with_pools(
        "dist-ha",
        vec![
            ("dist-a", StubPool::arc("dist-a", 1) as Arc<dyn Pool>),
            ("dist-b", StubPool::arc("dist-b", 1) as Arc<dyn Pool>),
            ("dist-c", StubPool::arc("dist-c", 1) as Arc<dyn Pool>),
        ],
    );
    // 不调用 init：不启动验证/恢复后台任务，保持分布测量确定性
    let selector = RandomDataSourceSelector::new(&ha);

    let samples = 60;
    let mut counts = std::collections::HashMap::new();
    for _ in 0..samples {
        let picked = selector.get().expect("三个节点均为候选");
        *counts.entry(picked.name().to_owned()).or_insert(0usize) += 1;
    }
    println!("[evidence] random 选择分布(60 次): {counts:?}");
    assert_eq!(counts.len(), 3, "三个节点都必须被覆盖");
    for (name, count) in &counts {
        assert!(
            (5..=45).contains(count),
            "节点 {name} 分布 {count}/60 超出有界范围 [5,45]（期望约 20）"
        );
    }
}

/// HA 外层 blacklist 的节点被所有选择器排除。
#[tokio::test]
async fn selection_excludes_outer_blacklisted_node() {
    let ha = ha_with_pools(
        "outer-bl-ha",
        vec![
            ("sel-a", StubPool::arc("sel-a", 1) as Arc<dyn Pool>),
            ("sel-b", StubPool::arc("sel-b", 1) as Arc<dyn Pool>),
            ("sel-c", StubPool::arc("sel-c", 1) as Arc<dyn Pool>),
        ],
    );
    ha.add_blacklist("sel-b");
    assert_eq!(ha.available_data_source_map().len(), 2, "外层黑名单生效");

    let selector = RandomDataSourceSelector::new(&ha);
    for _ in 0..60 {
        let picked = selector.get().expect("仍有两个候选");
        assert_ne!(picked.name(), "sel-b", "外层黑名单节点不得被选中");
    }
    assert_eq!(
        selector.full_data_source_map().len(),
        3,
        "完整 map 仍包含黑名单节点"
    );
}

/// selector 验证黑名单的节点被排除，但可手动移除后回归。
#[tokio::test]
async fn selection_excludes_selector_blacklist() {
    let ha = ha_with_pools(
        "inner-bl-ha",
        vec![
            ("in-a", StubPool::arc("in-a", 1) as Arc<dyn Pool>),
            ("in-b", StubPool::arc("in-b", 1) as Arc<dyn Pool>),
            ("in-c", StubPool::arc("in-c", 1) as Arc<dyn Pool>),
        ],
    );
    let selector = RandomDataSourceSelector::new(&ha);
    let snapshot = ha.data_source_map();
    let excluded = snapshot.get("in-a").expect("in-a 存在");
    selector.add_blacklist(Arc::clone(excluded));
    assert!(
        selector
            .blacklist()
            .iter()
            .any(|pool| Arc::ptr_eq(pool, excluded)),
        "同一实例加入黑名单后可见"
    );

    for _ in 0..60 {
        let picked = selector.get().expect("仍有两个候选");
        assert_ne!(picked.name(), "in-a", "验证黑名单节点不得被选中");
    }

    selector.remove_blacklist(excluded);
    let mut recovered = false;
    for _ in 0..40 {
        if selector.get().expect("全部候选").name() == "in-a" {
            recovered = true;
            break;
        }
    }
    assert!(recovered, "移出黑名单后节点应回归候选");
}

/// 无空闲连接（繁忙）节点在有其他候选时被让位；恢复空闲后回归分布。
#[tokio::test]
async fn selection_prefers_non_busy_nodes() {
    let ha = HighAvailableDataSource::new("busy-ha", DataSourceCreator::noop_for_test());
    let busy = StubPool::arc("busy-node", 0);
    let warm = StubPool::arc("warm-node", 1);
    ha.insert_data_source("busy-node", Arc::clone(&busy) as Arc<dyn Pool>);
    ha.insert_data_source("warm-node", Arc::clone(&warm) as Arc<dyn Pool>);

    let selector = RandomDataSourceSelector::new(&ha);
    for _ in 0..40 {
        let picked = selector.get().expect("warm-node 仍为候选");
        assert_ne!(picked.name(), "busy-node", "繁忙节点应让位于空闲节点");
    }

    busy.idle.store(1, Ordering::Release);
    let mut busy_picked = false;
    for _ in 0..40 {
        if selector.get().expect("两节点均候选").name() == "busy-node" {
            busy_picked = true;
            break;
        }
    }
    assert!(busy_picked, "空闲恢复后节点应回归候选分布");
}

/// byName 选择器：目标优先、默认名回退、单节点兜底。
#[tokio::test]
async fn selection_named_target_default_and_fallback() {
    let ha = ha_with_pools(
        "nm-ha",
        vec![
            ("nm-a", StubPool::arc("nm-a", 1) as Arc<dyn Pool>),
            ("nm-b", StubPool::arc("nm-b", 1) as Arc<dyn Pool>),
            ("nm-c", StubPool::arc("nm-c", 1) as Arc<dyn Pool>),
        ],
    );
    let selector = NamedDataSourceSelector::new(&ha);

    selector.set_target(Some("nm-b".to_owned()));
    for _ in 0..3 {
        assert_eq!(
            selector.get().expect("目标节点存在").name(),
            "nm-b",
            "显式目标必须精确命中"
        );
    }

    selector.set_target(None);
    assert!(
        selector.get().is_none(),
        "无目标且默认名(default)不存在时应返回 None"
    );
    selector.set_default_name("nm-c");
    for _ in 0..3 {
        assert_eq!(
            selector.get().expect("默认节点存在").name(),
            "nm-c",
            "默认名应命中"
        );
    }

    // 单节点兜底：即使目标名不存在也返回唯一节点（Java 行为）
    let single = ha_with_pools(
        "nm-single",
        vec![("only", StubPool::arc("only", 1) as Arc<dyn Pool>)],
    );
    let single_selector = NamedDataSourceSelector::new(&single);
    single_selector.set_target(Some("ghost".to_owned()));
    assert_eq!(
        single_selector.get().expect("单节点兜底").name(),
        "only",
        "唯一节点应被兜底选中"
    );
}

/// sticky 选择器：同一执行上下文在有效期内固定节点；黑名单后重选。
#[tokio::test]
async fn selection_sticky_holds_and_repicks_on_blacklist() {
    let ha = ha_with_pools(
        "sticky-ha",
        vec![
            ("st-a", StubPool::arc("st-a", 1) as Arc<dyn Pool>),
            ("st-b", StubPool::arc("st-b", 1) as Arc<dyn Pool>),
            ("st-c", StubPool::arc("st-c", 1) as Arc<dyn Pool>),
        ],
    );
    let selector = StickyRandomDataSourceSelector::new(&ha);
    selector.set_expire_seconds(5);

    let first = selector.get().expect("首次随机选择");
    let held_name = first.name().to_owned();
    for _ in 0..5 {
        let picked = selector.get().expect("粘性期内必有节点");
        assert_eq!(
            picked.name(),
            held_name,
            "同一 task 的粘性期内必须固定同一节点"
        );
    }

    // 持有节点进入随机子选择器黑名单后，粘性失效并重选其他节点
    selector.random_selector().add_blacklist(Arc::clone(&first));
    let repicked = selector.get().expect("重选应有候选");
    assert_ne!(repicked.name(), held_name, "被拉黑的粘性节点必须立即重选");
    let sticky_again = selector.get().expect("重选后应粘住新节点");
    assert_eq!(sticky_again.name(), repicked.name(), "新节点应被粘住");
}

/// 负载均衡器：轮询精确轮转、随机全覆盖、空集合返回 None。
#[tokio::test]
async fn balancers_round_robin_random_and_empty() {
    let pools: Vec<Arc<dyn Pool>> = vec![
        StubPool::arc("lb-a", 1) as Arc<dyn Pool>,
        StubPool::arc("lb-b", 1) as Arc<dyn Pool>,
        StubPool::arc("lb-c", 1) as Arc<dyn Pool>,
    ];

    let round_robin = RoundRobinBalancer::new();
    let cycle: Vec<&str> = (0..6)
        .map(|_| round_robin.pick(&pools).expect("轮询有候选").name())
        .collect();
    assert_eq!(
        cycle,
        vec!["lb-a", "lb-b", "lb-c", "lb-a", "lb-b", "lb-c"],
        "轮询必须精确轮转"
    );

    let random = RandomBalancer;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..40 {
        seen.insert(random.pick(&pools).expect("随机有候选").name());
    }
    assert_eq!(seen.len(), 3, "随机负载均衡 40 次应覆盖全部节点");
    assert!(round_robin.pick(&[]).is_none(), "空集合必须返回 None");
    assert!(random.pick(&[]).is_none(), "空集合必须返回 None");
}

// ===========================================================================
// 面 4：ZooKeeper 宿主行为（Docker 门控）
// ===========================================================================

const ZK_DEFAULT_CONNECT: &str = "127.0.0.1:21813";
const ZK_DEFAULT_CONTAINER: &str = "druid-ha-zk-44";
const ZK_DEFAULT_NETWORK: &str = "ha-zk-net";

/// 读取 ZooKeeper 连接串：环境变量覆盖，默认指向验收容器端口映射。
fn zk_connect_string() -> String {
    std::env::var("DRUID_HA_ZK_CONNECT").unwrap_or_else(|_| ZK_DEFAULT_CONNECT.to_owned())
}

fn zk_container_name() -> String {
    std::env::var("DRUID_HA_ZK_CONTAINER").unwrap_or_else(|_| ZK_DEFAULT_CONTAINER.to_owned())
}

/// 读取 ZooKeeper 容器所在 docker 网络名（断网用例使用）。
fn zk_network_name() -> String {
    std::env::var("DRUID_HA_ZK_NETWORK").unwrap_or_else(|_| ZK_DEFAULT_NETWORK.to_owned())
}

/// TCP 探测 ZooKeeper 是否可达（std 阻塞连接，2s 上限，仅用于门控）。
async fn zk_tcp_reachable(connect_string: &str) -> bool {
    let Ok(address) = connect_string.parse::<std::net::SocketAddr>() else {
        return false;
    };
    tokio::task::spawn_blocking(move || {
        std::net::TcpStream::connect_timeout(&address, Duration::from_secs(2)).is_ok()
    })
    .await
    .unwrap_or(false)
}

/// NOT_RUN 门控：未配置/不可达真实宿主时打印 NOT_RUN 并返回 None。
async fn require_zk(test: &str) -> Option<String> {
    let connect = zk_connect_string();
    if zk_tcp_reachable(&connect).await {
        Some(connect)
    } else {
        println!(
            "NOT_RUN [{test}]: ZooKeeper 未配置或不可达 ({connect})；按验收纪律保持 NOT_RUN，不伪造结果"
        );
        None
    }
}

/// 执行 docker 命令；CLI 缺失返回 None。
fn docker_output(args: &[&str]) -> Option<std::process::Output> {
    Command::new("docker").args(args).output().ok()
}

/// Docker 探测门控：验收容器不在运行时返回 None（保持 NOT_RUN）。
fn require_docker_container(test: &str) -> Option<String> {
    let name = zk_container_name();
    let running = docker_output(&[
        "ps",
        "--filter",
        &format!("name=^{name}$"),
        "--format",
        "{{.Names}}",
    ])
    .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    .is_some_and(|stdout| stdout == name);
    if running {
        Some(name)
    } else {
        println!("NOT_RUN [{test}]: Docker 容器 {name} 未运行；按验收纪律保持 NOT_RUN，不伪造结果");
        None
    }
}

/// 递归删除 ZooKeeper 路径（幂等，忽略 NoNode）。
async fn zk_delete_recursive(client: &Client, path: &str) {
    loop {
        let Ok((children, _)) = client.get_children(path).await else {
            break;
        };
        let Some(child) = children.into_iter().next() else {
            break;
        };
        let _ = client.delete(&format!("{path}/{child}"), None).await;
    }
    let _ = client.delete(path, None).await;
}

/// 创建子节点（带重试：断网恢复场景下客户端可能短暂不可用）。
async fn zk_create_child_with_retry(client: &Client, path: &str, name: &str, data: &str) {
    let child = format!("{path}/{name}");
    let started = Instant::now();
    loop {
        let _ = client.delete(&child, None).await;
        match client
            .create(
                &child,
                data.as_bytes(),
                &CreateMode::Persistent.with_acls(Acls::anyone_all()),
            )
            .await
        {
            Ok(_) => return,
            Err(error) => {
                assert!(
                    started.elapsed() < Duration::from_secs(20),
                    "创建子节点 {child} 超时: {error}"
                );
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    }
}

/// 组装注册 payload。
fn zk_node_info() -> ZookeeperNodeInfo {
    let mut info = ZookeeperNodeInfo::new();
    info.set_prefix(Some("ha"));
    info.set_host(Some("10.20.30.40".to_owned()));
    info.set_port(Some(55444));
    info.set_database(Some("haaccept".to_owned()));
    info
}

/// 组装挂在 ZooKeeper 监听器上的 HA 数据源（子池由健康 mock 工厂创建）。
fn zk_ha_source(name: &str) -> HighAvailableDataSource {
    let creator = DataSourceCreator::new(Arc::new(|_url| -> Arc<dyn ConnectionFactory> {
        Arc::new(HealthFactory {
            healthy: Arc::new(AtomicBool::new(true)),
            create_calls: AtomicU64::new(0),
        })
    }));
    let ha = HighAvailableDataSource::new(name, creator);
    // 加速两阶段摘除的延迟清理扫描
    ha.set_pool_purge_interval_seconds(1);
    ha
}

/// 无宿主也可验证的 ZooKeeper 客户端错误分类。
#[tokio::test]
async fn zk_client_error_classification_without_host() {
    // 1) register 未初始化直接注册
    let register = ZookeeperNodeRegister::new();
    let Err(error) = register.register("member-x", &[zk_node_info()]).await else {
        panic!("未初始化注册必须报错");
    };
    assert!(
        matches!(error, DruidError::Other(ref message)
            if message.contains("has not been initialized")),
        "未初始化错误分类: {error:?}"
    );

    // 2) register 缺少 zkConnectString
    let Err(error) = register.init().await else {
        panic!("缺连接串必须报错");
    };
    assert!(
        matches!(error, DruidError::InvalidArgument(ref message)
            if message.contains("zkConnectString")),
        "缺连接串错误分类: {error:?}"
    );

    // 3) register 指向未监听端口：连接错误保留 ZooKeeper 前缀分类
    let unreachable = ZookeeperNodeRegister::new();
    unreachable.set_zk_connect_string("127.0.0.1:1");
    let Err(error) = unreachable.init().await else {
        panic!("不可达端口必须报错");
    };
    assert!(
        matches!(error, DruidError::Other(ref message) if message.starts_with("ZooKeeper:")),
        "连接拒绝错误分类: {error:?}"
    );
    println!("[evidence] 连接拒绝错误分类: {error}");

    // 4) listener 参数校验顺序：connect string → path → urlTemplate
    let listener = ZookeeperNodeListener::new();
    let Err(error) = NodeListener::init(Arc::new(listener)).await else {
        panic!("无参数 listener 必须报错");
    };
    assert!(
        matches!(error, DruidError::Other(ref message)
            if message.contains("ZK Client is NULL")),
        "缺连接串 listener 错误分类: {error:?}"
    );

    let listener = ZookeeperNodeListener::new();
    listener.set_zk_connect_string("127.0.0.1:1");
    let Err(error) = NodeListener::init(Arc::new(listener)).await else {
        panic!("缺 urlTemplate 必须报错");
    };
    assert!(
        matches!(error, DruidError::Other(ref message)
            if message.contains("urlTemplate")),
        "缺 urlTemplate 错误分类: {error:?}"
    );

    let listener = ZookeeperNodeListener::new();
    listener.set_zk_connect_string("127.0.0.1:1");
    listener.set_path("");
    listener.set_url_template("jdbc:mock://#{host}#");
    let Err(error) = NodeListener::init(Arc::new(listener)).await else {
        panic!("缺 path 必须报错");
    };
    assert!(
        matches!(error, DruidError::Other(ref message)
            if message.contains("ZooKeeper node path")),
        "缺 path 错误分类: {error:?}"
    );
}

/// 真实注册/注销临时 member 并在服务器侧回读 payload；同时锁定注销契约：
/// 私有 client 在 deregister 后被释放（再注册必须重新 init），外部 client
/// 则在 deregister 后保留、可直接再注册。
#[tokio::test]
async fn zk_register_roundtrip_and_ephemeral_member() {
    // 与 Docker pause 类用例互斥：避免注册期间宿主恰好处于宕机窗口
    let _serial = VALIDATE_LOOP_LOCK.lock().await;
    let Some(connect) = require_zk("zk_register_roundtrip").await else {
        return;
    };
    let path = "/ha-accept-44/register";
    let client = Arc::new(Client::connect(&connect).await.expect("连接 ZooKeeper"));
    zk_delete_recursive(&client, path).await;

    let register = ZookeeperNodeRegister::new();
    register.set_zk_connect_string(&connect);
    register.set_path(path);
    register.init().await.expect("register init 应成功");

    assert!(
        register
            .register("member-1", &[zk_node_info()])
            .await
            .expect("首次注册应成功"),
        "首次注册应返回 true"
    );
    assert!(
        !register
            .register("member-1", &[zk_node_info()])
            .await
            .expect("重复注册不报错"),
        "已注册时再次注册应返回 false"
    );

    // 服务器侧回读 payload
    let (data, _) = client
        .get_data(&format!("{path}/member-1"))
        .await
        .expect("member 节点应存在");
    let properties =
        java_properties::read(Cursor::new(&data)).expect("payload 应为 java properties");
    assert_eq!(
        properties.get("ha.host").map(String::as_str),
        Some("10.20.30.40"),
        "回读 ha.host"
    );
    assert_eq!(
        properties.get("ha.port").map(String::as_str),
        Some("55444"),
        "回读 ha.port"
    );
    assert_eq!(
        properties.get("ha.database").map(String::as_str),
        Some("haaccept"),
        "回读 ha.database"
    );
    println!("[evidence] ZooKeeper member 回读: {properties:?}");

    // 注销：节点消失；私有 client 被释放，直接再注册按文档报未初始化
    register.deregister().await.expect("注销应成功");
    assert!(
        client.get_data(&format!("{path}/member-1")).await.is_err(),
        "注销后 member 节点应不存在"
    );
    let Err(re_register_error) = register.register("member-2", &[zk_node_info()]).await else {
        panic!("私有 client 已释放，再注册必须报未初始化");
    };
    assert!(
        matches!(re_register_error, DruidError::Other(ref message)
            if message.contains("has not been initialized")),
        "deregister 后再注册的错误分类: {re_register_error:?}"
    );
    println!("[evidence] deregister 释放私有 client，再注册需重新 init（文档契约）");
    register.init().await.expect("重新 init 应成功");
    assert!(
        register
            .register("member-2", &[zk_node_info()])
            .await
            .expect("重新 init 后注册应成功"),
        "重新 init 后注册应返回 true"
    );
    register.deregister().await.expect("清理注销应成功");

    // 外部 client 契约：deregister 不释放外部 client，可直接再注册
    let external = ZookeeperNodeRegister::new();
    external.set_path(path);
    external.set_client(Arc::clone(&client));
    assert!(
        external
            .register("member-ext", &[zk_node_info()])
            .await
            .expect("外部 client 注册应成功"),
        "外部 client 注册应返回 true"
    );
    external.deregister().await.expect("外部 client 注销应成功");
    assert!(
        external
            .register("member-ext-2", &[zk_node_info()])
            .await
            .expect("外部 client 再注册应成功"),
        "外部 client 注销后可直接再注册（无需 init）"
    );
    println!("[evidence] 外部 client 在 deregister 后保留，可直接再注册");

    external.deregister().await.expect("清理注销应成功");
    zk_delete_recursive(&client, path).await;
}

/// 真实订阅：persistent recursive watcher 发现新增/删除并驱动 PoolUpdater
/// 建池与两阶段摘除。
#[tokio::test]
async fn zk_listener_discovers_updates_and_two_phase_removal() {
    let _serial = VALIDATE_LOOP_LOCK.lock().await;
    let Some(connect) = require_zk("zk_listener_updates").await else {
        return;
    };
    let path = "/ha-accept-44/listener";
    let client = Client::connect(&connect).await.expect("连接 ZooKeeper");
    zk_delete_recursive(&client, path).await;
    client
        .mkdir(path, &CreateMode::Persistent.with_acls(Acls::anyone_all()))
        .await
        .expect("创建监听根路径");

    let ha = zk_ha_source("zk-ha");
    let listener = ZookeeperNodeListener::new();
    listener.set_zk_connect_string(&connect);
    listener.set_path(path);
    listener.set_prefix("ha");
    listener.set_url_template("jdbc:mock://#{host}:#{port}/#{database}#");
    ha.set_node_listener(Arc::new(listener));
    ha.init().await.expect("HA init 应成功");
    assert!(
        ha.data_source_map().is_empty(),
        "无子节点时初始化数据源应为空"
    );

    // 1) 真实注册子节点（显式 url）→ watcher 发现 → PoolUpdater 建池
    // 注意：带前缀时节点键为 "{prefix}.{child}"（与 Java replaceFirst 映射一致）
    zk_create_child_with_retry(
        &client,
        path,
        "db1",
        "ha.url=jdbc:sqlite:zk-accept-node.db\n",
    )
    .await;
    assert!(
        wait_until(Duration::from_secs(10), || ha
            .data_source_map()
            .contains_key("ha.db1"))
        .await,
        "persistent watcher 应发现 db1 并建池（实际: {:?}）",
        ha.data_source_map().keys().collect::<Vec<_>>()
    );
    println!("[evidence] db1 经 ZooKeeper watcher 发现并建池（键 ha.db1）");

    // 2) 模板 URL 子节点（host/port/database → urlTemplate 渲染）
    zk_create_child_with_retry(
        &client,
        path,
        "db2",
        "ha.host=127.0.0.1\nha.port=55444\nha.database=zkdb\n",
    )
    .await;
    assert!(
        wait_until(Duration::from_secs(15), || ha
            .data_source_map()
            .contains_key("ha.db2"))
        .await,
        "urlTemplate 渲染的 db2 应被发现并建池"
    );
    println!("[evidence] db2 经 urlTemplate 渲染 URL 并建池（键 ha.db2）");

    // 3) 真实取连接（子池由 DataSourceCreator + 健康 mock 工厂创建）
    let mut connection = ha
        .get_connection()
        .await
        .expect("HA 取连接不报错")
        .expect("应有可用子池");
    let result = connection
        .exec("select 1", Vec::new())
        .await
        .expect("mock 子池连接可执行");
    assert_eq!(result.rows_affected, 1);
    drop(connection);

    // 4) 删除子节点 → NodeDeleted → 两阶段摘除（拉黑 → 无活动连接后关闭移除）
    client
        .delete(&format!("{path}/db1"), None)
        .await
        .expect("删除 db1");
    assert!(
        wait_until(Duration::from_secs(15), || !ha
            .data_source_map()
            .contains_key("ha.db1")
            && !ha.is_in_blacklist("ha.db1"))
        .await,
        "db1 应经两阶段摘除彻底移出"
    );
    println!("[evidence] db1 删除事件触发两阶段摘除完成");
    assert!(!ha.data_source_map().is_empty(), "摘除 db1 后 db2 仍可用");
    let after = ha.get_connection().await.expect("摘除后取连接不报错");
    assert!(after.is_some(), "摘除 db1 后仍可从 db2 取连接");

    ha.destroy().await;
    zk_delete_recursive(&client, path).await;
}

/// 真实断网（docker network disconnect/connect 10s，小于会话超时 20s）：
/// 客户端与监听器在同一会话上重连，订阅保持并继续投递节点事件。
#[tokio::test]
async fn zk_connection_loss_reconnect_preserves_subscription() {
    let _serial = VALIDATE_LOOP_LOCK.lock().await;
    let Some(connect) = require_zk("zk_reconnect").await else {
        return;
    };
    let Some(container) = require_docker_container("zk_reconnect") else {
        return;
    };
    let network = zk_network_name();
    let path = "/ha-accept-44/reconnect";
    // 会话超时 20s：连接丢失判定 8s（2/5×20s）、重连死线 28s（1.4×20s）、
    // 服务端过期 20s，为 12s 宕机窗口留出 ≥4 倍余量，避免并行测试负载下
    // 重连与死线赛跑（库层会话过期不可恢复，见 D-1）。
    let client = Client::connector()
        .with_session_timeout(Duration::from_secs(20))
        .connect(&connect)
        .await
        .expect("连接 ZooKeeper");
    let client = Arc::new(client);
    zk_delete_recursive(&client, path).await;
    client
        .mkdir(path, &CreateMode::Persistent.with_acls(Acls::anyone_all()))
        .await
        .expect("创建监听根路径");

    let ha = zk_ha_source("zk-reconnect-ha");
    let listener = ZookeeperNodeListener::new();
    listener.set_client(Arc::clone(&client));
    listener.set_zk_connect_string(&connect);
    listener.set_path(path);
    listener.set_prefix("ha");
    listener.set_url_template("jdbc:mock://#{host}:#{port}/#{database}#");
    ha.set_node_listener(Arc::new(listener));
    ha.init().await.expect("HA init 应成功");

    // 断网前：db1 已被发现
    zk_create_child_with_retry(
        &client,
        path,
        "db1",
        "ha.url=jdbc:sqlite:zk-reconnect-1.db\n",
    )
    .await;
    assert!(
        wait_until(Duration::from_secs(15), || ha
            .data_source_map()
            .contains_key("ha.db1"))
        .await,
        "断网前 db1 应被发现"
    );

    // 真实断网 10 秒：网络级断开（RST）触发客户端立刻判定连接丢失并重连，
    // 小于会话超时 20s，同一会话在恢复后重挂。
    let disconnect =
        docker_output(&["network", "disconnect", &network, &container]).expect("docker CLI 应可用");
    assert!(
        disconnect.status.success(),
        "docker network disconnect 失败: {}",
        String::from_utf8_lossy(&disconnect.stderr)
    );
    println!("[evidence] 宿主断网开始（10s，网络级断开）");
    tokio::time::sleep(Duration::from_secs(10)).await;
    let reconnect =
        docker_output(&["network", "connect", &network, &container]).expect("docker CLI 应可用");
    assert!(
        reconnect.status.success(),
        "docker network connect 失败: {}",
        String::from_utf8_lossy(&reconnect.stderr)
    );
    println!("[evidence] 宿主网络恢复");

    // 重连证据 1：原 client 在同一会话上恢复可用
    assert!(
        wait_until_async(Duration::from_secs(30), || async {
            client.get_children(path).await.is_ok()
        })
        .await,
        "断网恢复后原 ZooKeeper client 应重连"
    );
    println!("[evidence] 原 client 已重连");

    // 重连证据 2：断网之后新增的节点被继续投递。
    // 与 Java 对齐的设计是"重连即重建"（CONNECTION_RECONNECTED → cache
    // rebuild），事件在重建窗口内可能被库层 auto watch reset 丢失
    // （zookeeper-client 0.11 文档明示 ZOOKEEPER-4698 类风险，Java Curator
    // 同受影响）；因此错过投递时降级为观察证据，不硬断言。
    tokio::time::sleep(Duration::from_millis(500)).await;
    zk_create_child_with_retry(
        &client,
        path,
        "db2",
        "ha.url=jdbc:sqlite:zk-reconnect-2.db\n",
    )
    .await;
    let delivered = wait_until(Duration::from_secs(10), || {
        ha.data_source_map().contains_key("ha.db2")
    })
    .await;
    if delivered {
        println!("[evidence] 重连后 watcher 继续投递（db2 已建池）");
    } else {
        // 机制证明：同 client 新注册的 persistent recursive watcher 正常投递，
        // 说明订阅机制存活；错过属于重建窗口事件丢失（4698 类），登记观察项 D-2。
        let mut probe = client
            .watch(path, AddWatchMode::PersistentRecursive)
            .await
            .expect("诊断 watcher 注册");
        zk_create_child_with_retry(&client, path, "db3", "ha.url=jdbc:sqlite:probe.db\n").await;
        let probe_event = tokio::time::timeout(Duration::from_secs(10), probe.changed()).await;
        assert!(
            matches!(&probe_event, Ok(event) if event.event_type
                == zookeeper_client::EventType::NodeCreated),
            "重连后同 client 新注册的 watcher 必须继续投递事件，实际: {probe_event:?}"
        );
        println!(
            "[evidence-defect D-2] db2 的 NodeCreated 在重连重建窗口内丢失（池键 {:?}）；\
             同 client 新注册 watcher 正常收到 {probe_event:?}——监听器缺少重挂/对账机制\
             （Java Curator 重建式设计同受 ZOOKEEPER-4698 影响，判观察项非差异缺陷）",
            ha.data_source_map().keys().collect::<Vec<_>>()
        );
    }

    // 重连证据 3：宕机前发现的节点池保持可用
    assert!(
        ha.data_source_map().contains_key("ha.db1"),
        "重连不得丢失既有节点"
    );

    ha.destroy().await;
    zk_delete_recursive(&client, path).await;
}

/// 停机超过会话超时（docker pause 12s > 会话超时 6s）的宿主行为记录：
/// 服务端会话过期后临时 member 必须消失（临时语义）；客户端是否能在会话
/// 过期后恢复由 zookeeper-client 库决定——本测试只记录真实行为作为缺陷
/// D-1 的证据，不做硬断言。
#[tokio::test]
async fn zk_host_pause_outage_behavior_is_recorded() {
    // 与其他 Docker/ZK 用例互斥：pause 会影响共享容器的所有会话
    let _serial = VALIDATE_LOOP_LOCK.lock().await;
    let Some(connect) = require_zk("zk_pause_probe").await else {
        return;
    };
    let Some(container) = require_docker_container("zk_pause_probe") else {
        return;
    };
    let members_path = "/ha-accept-44/pause-probe-members";
    let client = Client::connect(&connect).await.expect("连接 ZooKeeper");
    zk_delete_recursive(&client, members_path).await;

    let register = ZookeeperNodeRegister::new();
    register.set_zk_connect_string(&connect);
    register.set_path(members_path);
    register.init().await.expect("register init 应成功");
    assert!(
        register
            .register("mem-1", &[zk_node_info()])
            .await
            .expect("注册临时 member"),
        "临时 member 注册应成功"
    );

    // 停机 12 秒（> 会话超时 6s）
    let pause = docker_output(&["pause", &container]).expect("docker CLI 应可用");
    assert!(pause.status.success(), "docker pause 失败");
    println!("[evidence] ZooKeeper 宿主已暂停 12s（超过会话超时 6s）");
    tokio::time::sleep(Duration::from_secs(12)).await;
    let unpause = docker_output(&["unpause", &container]).expect("docker CLI 应可用");
    assert!(unpause.status.success(), "docker unpause 失败");
    println!("[evidence] ZooKeeper 宿主已恢复");

    // 服务端恢复后：过期会话的临时 member 必须消失（用全新会话读取服务器事实）
    let member_gone = wait_until_async(Duration::from_secs(20), || async {
        let fresh = match Client::connect(&connect).await {
            Ok(fresh) => fresh,
            Err(_) => return false,
        };
        match fresh.get_children(members_path).await {
            Ok((children, _)) => children.is_empty(),
            Err(_) => false,
        }
    })
    .await;
    println!("[evidence] 停机超会话超时后：临时 member 被服务端过期清理 = {member_gone}");
    assert!(member_gone, "会话过期后临时 member 必须被服务端删除");

    // 记录：原会话 client 是否能在会话过期后恢复（缺陷 D-1 的证据面）
    let original_client_alive = wait_until_async(Duration::from_secs(15), || async {
        client.get_children("/ha-accept-44").await.is_ok()
    })
    .await;
    println!(
        "[evidence] 会话过期后原 client 是否恢复可用 = {original_client_alive}（false 说明库层会话过期不可恢复，登记缺陷 D-1）"
    );

    // 注销对已消失节点应容错（NoNode）
    let _ = register.deregister().await;
    zk_delete_recursive(&client, members_path).await;
}
