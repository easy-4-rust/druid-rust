//! `java.sql.DriverManager` 与 `java.sql.DriverAction` 的注册/诊断输出合同。
//!
//! 对应 Java: java.sql.DriverManager#getDrivers / #println(String) / #getLogStream /
//! #setLogStream(PrintStream)，以及 java.sql.DriverAction#deregister()
//!
//! Java 语义要点：`getDrivers()` 返回当前已注册驱动的列表，顺序即注册顺序；
//! `println` 把一行文本写入 `DriverManager` 的诊断输出；`getLogStream`/`setLogStream`
//! 控制同一个诊断出口；`DriverAction#deregister` 在驱动被成功注销后回调一次。
//!
//! Rust 侧折叠说明：Java 的 `getLogStream`/`setLogStream`（`PrintStream`）与
//! `getLogWriter`/`setLogWriter`（`PrintWriter`）是两个出口，Rust 侧统一为同一个
//! [`RdbcLogWriter`] 诊断 sink，本文件只断言这一条统一出口的读写回环。
//!
//! `DriverManager` 的注册表与诊断 sink 都是进程级状态，因此本文件的测试用同一把锁
//! 串行执行，避免并行测试互相覆盖。

use druid_rdbc::connection::Connection;
use druid_rdbc::data_source::RdbcLogWriter;
use druid_rdbc::driver::{ConnectionProperties, Driver, DriverAction, DriverManager};
use druid_rdbc::error::RdbcError;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// 串行化 `DriverManager` 的进程级注册表与诊断 sink 状态。
fn global_state_guard() -> parking_lot::MutexGuard<'static, ()> {
    static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    LOCK.lock()
}

/// 最小驱动桩；只提供名称与 URL 接受能力。
struct StubDriver(&'static str);

#[async_trait::async_trait]
impl Driver for StubDriver {
    fn name(&self) -> &str {
        self.0
    }

    fn accepts_url(&self, _url: &str) -> bool {
        false
    }

    async fn connect(
        &self,
        _url: &str,
        _properties: &ConnectionProperties,
    ) -> Result<Option<Box<dyn Connection>>, RdbcError> {
        Ok(None)
    }
}

/// 记录 `deregister` 回调次数的 `DriverAction` 桩。
struct RecordingAction {
    calls: Arc<AtomicUsize>,
}

impl DriverAction for RecordingAction {
    fn deregister(&self) {
        self.calls.fetch_add(1, Ordering::AcqRel);
    }
}

/// 把诊断输出写入共享缓冲区的 sink。
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("output lock").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 创建诊断 sink 与其共享输出缓冲区。
fn capture_sink() -> (RdbcLogWriter, Arc<Mutex<Vec<u8>>>) {
    let output = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&output);
    let writer: RdbcLogWriter = Arc::new(parking_lot::Mutex::new(Box::new(Capture(shared))));
    (writer, output)
}

#[test]
fn driver_manager_get_drivers_lists_registered_drivers() {
    // 对应 Java: java.sql.DriverManager#getDrivers()
    let _guard = global_state_guard();

    let driver: Arc<dyn Driver> = Arc::new(StubDriver("contract-driver"));

    // 注册前不在列表中。
    assert!(!DriverManager::get_drivers()
        .iter()
        .any(|registered| registered.name() == "contract-driver"));

    DriverManager::register_driver(Arc::clone(&driver));

    // 注册后出现在列表中。
    assert!(DriverManager::get_drivers()
        .iter()
        .any(|registered| registered.name() == "contract-driver"));

    // 快照是独立副本：后续注册不会修改已取得的列表。
    let snapshot = DriverManager::get_drivers();
    DriverManager::register_driver(Arc::new(StubDriver("second-contract-driver")));
    assert!(!snapshot
        .iter()
        .any(|registered| registered.name() == "second-contract-driver"));
    assert!(DriverManager::get_drivers()
        .iter()
        .any(|registered| registered.name() == "second-contract-driver"));

    // 清理：注销测试驱动，恢复注册表初始状态。
    assert!(DriverManager::deregister_driver(&driver));
    assert!(!DriverManager::get_drivers()
        .iter()
        .any(|registered| registered.name() == "contract-driver"));
}

#[test]
fn driver_manager_println_writes_to_log_sink() {
    // 对应 Java: java.sql.DriverManager#println(String)
    let _guard = global_state_guard();

    let previous = DriverManager::get_log_writer();
    let (writer, output) = capture_sink();
    DriverManager::set_log_writer(Some(writer));

    DriverManager::println("driver manager diagnostic").expect("println writes to sink");

    // Java `println` 追加一行，因此输出以换行结尾。
    let written = String::from_utf8(output.lock().expect("output lock").clone()).expect("UTF-8");
    assert_eq!(written, "driver manager diagnostic\n");

    // 未配置诊断输出时必须静默成功，而不是报错。
    let written_len = output.lock().expect("output lock").len();
    DriverManager::set_log_writer(None);
    DriverManager::println("discarded diagnostic").expect("println without sink");
    // 关闭诊断出口后不得再追加任何内容。
    assert_eq!(output.lock().expect("output lock").len(), written_len);

    DriverManager::set_log_writer(previous);
}

#[test]
fn driver_manager_log_stream_maps_to_shared_log_writer() {
    // 对应 Java: java.sql.DriverManager#getLogStream() 与
    // java.sql.DriverManager#setLogStream(java.io.PrintStream)
    //
    // Rust 侧把 Java 的 PrintStream/PrintWriter 两个出口折叠为同一个 RdbcLogWriter。
    let _guard = global_state_guard();

    let previous = DriverManager::get_log_writer();
    let (writer, output) = capture_sink();

    DriverManager::set_log_writer(Some(Arc::clone(&writer)));

    // 读取出口必须返回同一个 sink 实例。
    let observed = DriverManager::get_log_writer().expect("log stream is configured");
    assert!(Arc::ptr_eq(&observed, &writer));

    // 写入与读取指向同一出口。
    DriverManager::println("shared sink diagnostic").expect("println writes to the shared sink");
    let written = String::from_utf8(output.lock().expect("output lock").clone()).expect("UTF-8");
    assert_eq!(written, "shared sink diagnostic\n");

    // 传入 None 关闭诊断出口后读取必须为空。
    DriverManager::set_log_writer(None);
    assert!(DriverManager::get_log_writer().is_none());

    DriverManager::set_log_writer(previous);
}

#[test]
fn driver_action_deregister_removes_driver_from_manager() {
    // 对应 Java: java.sql.DriverAction#deregister()
    let _guard = global_state_guard();

    let driver: Arc<dyn Driver> = Arc::new(StubDriver("deregistered-driver"));
    let calls = Arc::new(AtomicUsize::new(0));
    let erased_action: Arc<dyn DriverAction> = Arc::new(RecordingAction {
        calls: Arc::clone(&calls),
    });

    DriverManager::register_driver_with_action(Arc::clone(&driver), Some(erased_action));
    assert!(DriverManager::get_drivers()
        .iter()
        .any(|registered| registered.name() == "deregistered-driver"));
    assert_eq!(calls.load(Ordering::Acquire), 0);

    // 成功注销驱动后必须回调一次 `deregister`。
    assert!(DriverManager::deregister_driver(&driver));
    assert_eq!(calls.load(Ordering::Acquire), 1);
    assert!(!DriverManager::get_drivers()
        .iter()
        .any(|registered| registered.name() == "deregistered-driver"));

    // 重复注销不再触发回调。
    assert!(!DriverManager::deregister_driver(&driver));
    assert_eq!(calls.load(Ordering::Acquire), 1);
}
