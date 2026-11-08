//! Metrics 采集对 SQL p50/p95/p99 影响的基准（migration-completion-roadmap 10.1）。
//!
//! 运行（release 以获得代表性数字）：
//! ```text
//! cargo run -p druid-bench --release --features wrapper \
//!   --example metrics_overhead_percentiles
//! ```
//!
//! 环境变量：
//! - `DRUID_METRICS_BENCH_SAMPLES`：每场景采样次数（默认 6000，预热 500）；
//! - `DRUID_METRICS_BENCH_OUT`：报告 TSV 输出路径（默认写入 cargo target 目录）。
//!
//! 场景设计（同一 SQL 负载：`sqlite::memory:` 上 `SELECT 1`，借出 → 查询 → 归还）：
//! 1. `metrics_off`：池不挂 stat filter，无 metrics runtime——纯 SQL 热路径基线；
//! 2. `runtime_sampling_only`：池不挂 stat filter，但 DruidMetricsRuntime 以 5ms
//!    采样间隔在后台采样并注册本数据源——隔离"后台采集管线"对热路径的影响；
//! 3. `metrics_on_full`：池挂 `stat` filter（SQL 热路径内联采集）+ metrics runtime
//!    后台采样——生产开启采集的完整形态。
//!
//! 判定（对应 tasks.md 10.1）：热路径内联采集只允许原子累加、短临界区内存写与
//! 进程内 tracing；后台采样管线只允许 `try_snapshot` + `try_send`（非阻塞）。
//! 开销占比以 p50/p95/p99 比值呈现，不做未批准预算的判定。

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use druid::pool::{DruidDataSource, DruidPoolBuilder};
use druid_metrics::{DruidMetricsConfig, DruidMetricsRuntime};
use druid_rdbc::connection::Connection;
use druid_wrapper::driver::{DatabaseConnectionConfig, DruidDriverRegistry};

const URL: &str = "sqlite::memory:";
const QUERY: &str = "SELECT 1";
/// 后台采样间隔：远小于默认 15s，用于在基准窗口内制造稳定的后台管线负载。
const SAMPLE_INTERVAL: Duration = Duration::from_millis(5);

/// 单场景采样结果：原始时长（纳秒）。
struct Scenario {
    name: &'static str,
    samples_ns: Vec<u64>,
}

/// 计算有序样本在 `ratio` 分位的插值取值（与 7.5 dispatch 基准同法）。
fn percentile(sorted: &[u64], ratio: f64) -> u64 {
    debug_assert!(!sorted.is_empty());
    let index = ((sorted.len() as f64 - 1.0) * ratio).round() as usize;
    sorted[index]
}

/// 由逐样本时长计算吞吐 ops/s。
fn throughput(samples_ns: &[u64]) -> f64 {
    let total_ns: u128 = samples_ns.iter().map(|&ns| u128::from(ns)).sum();
    if total_ns == 0 {
        return 0.0;
    }
    (samples_ns.len() as f64) / ((total_ns as f64) / 1_000_000_000.0)
}

/// 构建单个 `sqlite::memory:` 数据源；`with_stat_filter` 决定是否挂 `stat` filter。
///
/// `max_open(1)` 保持单连接顺序借还，避免池并发噪声进入分位数。
fn build_data_source(
    runtime: &tokio::runtime::Runtime,
    factory: Arc<dyn druid::core::ConnectionFactory>,
    name: &'static str,
    with_stat_filter: bool,
) -> Arc<DruidDataSource> {
    let mut builder = DruidPoolBuilder::new()
        .name(name)
        .driver_name("sqlx")
        .db_type_name("sqlite")
        .factory(factory)
        .max_open(1)
        .acquire_timeout(Duration::from_secs(10));
    if with_stat_filter {
        builder
            .set_filters(Some("stat"))
            .expect("stat filter must register");
    }
    Arc::new(
        runtime
            .block_on(builder.build_data_source())
            .expect("data source must build"),
    )
}

/// 执行一次负载迭代：借出连接 → `SELECT 1` → 归还连接。
async fn workload(data_source: &DruidDataSource) {
    let mut connection = data_source.get().await.expect("borrow connection");
    let rows = connection.fetch(QUERY, Vec::new()).await.expect("fetch");
    assert_eq!(rows.len(), 1, "SELECT 1 must return exactly one row");
    connection.close().await.expect("recycle connection");
}

fn main() {
    let samples: usize = std::env::var("DRUID_METRICS_BENCH_SAMPLES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(6000);
    let warmup = samples.min(500);
    let runtime = Arc::new(tokio::runtime::Runtime::new().expect("tokio runtime"));

    // ---- 环境说明 ----
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!("METRICS-BENCH environment:");
    println!(
        "  os/arch = {}/{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!("  cargo profile = {profile}");
    println!(
        "  logical cores = {}",
        std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get)
    );
    println!("  samples = {samples} (warmup {warmup}) per scenario");
    println!("  workload = pool get -> {QUERY} -> close on sqlite::memory:");
    println!("  backend = sqlx SQLite (real driver), max_open=1, sequential borrow/return");
    println!(
        "  metrics runtime = sampler+aggregator+drain exporter, sample interval {:?}",
        SAMPLE_INTERVAL
    );

    // ---- 工厂解析与三场景数据源装配 ----
    let registry = Arc::new(DruidDriverRegistry::builtin().expect("product catalog"));
    let config = Arc::new(DatabaseConnectionConfig::new("sqlite", URL).expect("config"));
    let factory = {
        let registry = Arc::clone(&registry);
        let config = Arc::clone(&config);
        runtime.block_on(async move { registry.resolve(&config).expect("resolve").factory() })
    };

    let ds_off = build_data_source(&runtime, Arc::clone(&factory), "metrics-off", false);
    let ds_sampling = build_data_source(&runtime, Arc::clone(&factory), "runtime-sampling", false);
    let ds_full = build_data_source(&runtime, Arc::clone(&factory), "metrics-on-full", true);

    // 场景 1：采集全关。先测，保证基线不受后续 runtime 启动影响。
    let scenario_off = {
        let data_source = Arc::clone(&ds_off);
        let runtime = Arc::clone(&runtime);
        let mut sink = Vec::with_capacity(samples);
        for _ in 0..warmup {
            let data_source = &data_source;
            runtime.block_on(workload(data_source));
        }
        for _ in 0..samples {
            let data_source = &data_source;
            let started = Instant::now();
            runtime.block_on(workload(data_source));
            sink.push(u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX));
        }
        Scenario {
            name: "metrics_off",
            samples_ns: sink,
        }
    };

    // ---- 启动 metrics runtime 并注册两个数据源（场景 2/3 共享）----
    let metrics_config = DruidMetricsConfig::builder()
        .sample_interval(SAMPLE_INTERVAL)
        .queue_capacity(1024)
        .build()
        .expect("metrics config");
    let metrics_runtime = runtime
        .block_on(DruidMetricsRuntime::start(metrics_config))
        .expect("metrics runtime must start");
    // guard 必须活到测量结束；drop 即注销。
    let guard_sampling = metrics_runtime.register(ds_sampling.monitorable());
    let guard_full = metrics_runtime.register(ds_full.monitorable());

    // 预热采样管线：让 sampler 至少跑数轮、aggregator/exporter 进入稳态。
    runtime.block_on(async {
        tokio::time::sleep(SAMPLE_INTERVAL * 10).await;
    });

    // 场景 2：后台采集管线开启，热路径无内联采集（无 stat filter）。
    let scenario_sampling = {
        let data_source = Arc::clone(&ds_sampling);
        let runtime = Arc::clone(&runtime);
        let mut sink = Vec::with_capacity(samples);
        for _ in 0..warmup {
            let data_source = &data_source;
            runtime.block_on(workload(data_source));
        }
        for _ in 0..samples {
            let data_source = &data_source;
            let started = Instant::now();
            runtime.block_on(workload(data_source));
            sink.push(u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX));
        }
        Scenario {
            name: "runtime_sampling_only",
            samples_ns: sink,
        }
    };

    // 场景 3：采集完整开启——stat filter 内联采集 + 后台采样管线。
    let scenario_full = {
        let data_source = Arc::clone(&ds_full);
        let runtime = Arc::clone(&runtime);
        let mut sink = Vec::with_capacity(samples);
        for _ in 0..warmup {
            let data_source = &data_source;
            runtime.block_on(workload(data_source));
        }
        for _ in 0..samples {
            let data_source = &data_source;
            let started = Instant::now();
            runtime.block_on(workload(data_source));
            sink.push(u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX));
        }
        Scenario {
            name: "metrics_on_full",
            samples_ns: sink,
        }
    };

    // ---- 汇总表 ----
    let scenarios = [scenario_off, scenario_sampling, scenario_full];
    println!();
    println!("METRICS-BENCH results (latency ns, throughput ops/s):");
    println!("scenario                          p50        p95        p99        mean       ops/s");
    let mut summary_rows = Vec::new();
    for scenario in &scenarios {
        let mut sorted = scenario.samples_ns.clone();
        sorted.sort_unstable();
        let p50 = percentile(&sorted, 0.50);
        let p95 = percentile(&sorted, 0.95);
        let p99 = percentile(&sorted, 0.99);
        let mean = sorted.iter().sum::<u64>() / sorted.len().max(1) as u64;
        let ops = throughput(&sorted);
        println!(
            "{:<32} {:>10} {:>10} {:>10} {:>10} {:>10.0}",
            scenario.name, p50, p95, p99, mean, ops
        );
        summary_rows.push((scenario.name, p50, p95, p99, mean, ops));
    }

    // 采集开启 vs 关闭的 p50/p95/p99 开销比值。
    let ratio = |a: u64, b: u64| -> f64 {
        if b == 0 {
            f64::INFINITY
        } else {
            a as f64 / b as f64
        }
    };
    let (off_row, sampling_row, full_row) = (&summary_rows[0], &summary_rows[1], &summary_rows[2]);
    println!();
    println!(
        "METRICS-BENCH overhead vs metrics_off (ratio): \
         runtime_sampling_only p50={:.3} p95={:.3} p99={:.3} | \
         metrics_on_full p50={:.3} p95={:.3} p99={:.3}",
        ratio(sampling_row.1, off_row.1),
        ratio(sampling_row.2, off_row.2),
        ratio(sampling_row.3, off_row.3),
        ratio(full_row.1, off_row.1),
        ratio(full_row.2, off_row.2),
        ratio(full_row.3, off_row.3),
    );

    // ---- 采集生效性验证 ----
    // ON 场景的 stat filter 必须真实记录了全部迭代（warmup + samples）；
    // OFF 场景必须为 0，否则说明对照组不干净。
    let collected = |data_source: &DruidDataSource| -> u64 {
        data_source
            .native_pool()
            .stats_collector()
            .sql_merger
            .all_stats()
            .iter()
            .map(|stat| stat.execute_count())
            .sum()
    };
    let off_collected = collected(&ds_off);
    let full_collected = collected(&ds_full);
    println!();
    println!(
        "METRICS-BENCH collection proof: metrics_on_full recorded {full_collected} executions (expect {}), \
         metrics_off recorded {off_collected} executions (expect 0)",
        warmup + samples
    );
    assert_eq!(
        full_collected,
        u64::try_from(warmup + samples).unwrap_or(u64::MAX),
        "stat filter must record every iteration in the metrics_on_full scenario"
    );
    assert_eq!(
        off_collected, 0,
        "metrics_off scenario must not record any execution"
    );

    // ---- 优雅关停 metrics runtime（排空管线，验证无未刷出快照）----
    drop(guard_sampling);
    drop(guard_full);
    let shutdown = runtime.block_on(metrics_runtime.shutdown(Duration::from_secs(2)));
    match shutdown {
        Ok(()) => println!("METRICS-BENCH metrics runtime shutdown clean (unflushed=0)"),
        Err(error) => println!("METRICS-BENCH metrics runtime shutdown: {error}"),
    }

    // ---- TSV 证据产物 ----
    let output = std::env::var("DRUID_METRICS_BENCH_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let base = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "target".to_owned());
            let mut path = PathBuf::from(base);
            path.push("metrics-overhead-percentiles.tsv");
            path
        });
    let interval_ms = SAMPLE_INTERVAL.as_millis();
    let mut tsv = String::new();
    let _ = writeln!(
        tsv,
        "scenario\tsamples\twarmup\tos\tarch\tprofile\tcores\tsample_interval_ms\tp50_ns\tp95_ns\tp99_ns\tmean_ns\tthroughput_ops_per_s"
    );
    for (name, p50, p95, p99, mean, ops) in &summary_rows {
        let _ = writeln!(
            tsv,
            "{name}\t{samples}\t{warmup}\t{}\t{}\t{profile}\t{}\t{interval_ms}\t{p50}\t{p95}\t{p99}\t{mean}\t{ops:.1}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get),
        );
    }
    if std::fs::write(&output, &tsv).is_ok() {
        println!("METRICS-BENCH output written to {}", output.display());
    } else {
        eprintln!("METRICS-BENCH output write failed for {}", output.display());
    }
}
