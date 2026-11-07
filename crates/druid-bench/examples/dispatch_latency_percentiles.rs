//! 动态 vs 静态分发路径的吞吐与 p50/p95/p99 报告（migration-completion-roadmap 7.5）。
//!
//! 运行（release 以获得代表性数字）：
//! ```text
//! cargo run -p druid-bench --release --features wrapper \
//!   --example dispatch_latency_percentiles
//! ```
//!
//! 环境变量：
//! - `DRUID_DISPATCH_BENCH_SAMPLES`：每路径采样次数（默认 2000，预热 200）；
//! - `DRUID_DISPATCH_BENCH_OUT`：报告 TSV 输出路径（默认写入 `target/` 下）。
//!
//! 输出：stdout 打印环境说明 + 汇总表；TSV 逐样本分位数与吞吐写盘，
//! 作为推广判定的证据产物。规格要求：未达到已记录性能预算时不得推广——
//! 当前仓库尚无已批准的数值预算，结论以观察值呈现（见报告）。

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use druid_rdbc::dispatch::DriverKind;
use druid_rdbc::driver::ConnectionProperties;
use druid_wrapper::dispatch::builtin_static_dispatch_table;
use druid_wrapper::driver::{DatabaseConnectionConfig, DruidDriverRegistry};

const URL: &str = "sqlite::memory:";
const QUERY: &str = "SELECT 1";

/// 采样结果：原始时长（纳秒）。
struct Scenario {
    name: &'static str,
    samples_ns: Vec<u64>,
}

fn percentile(sorted: &[u64], ratio: f64) -> u64 {
    debug_assert!(!sorted.is_empty());
    let index = ((sorted.len() as f64 - 1.0) * ratio).round() as usize;
    sorted[index]
}

fn throughput(samples_ns: &[u64]) -> f64 {
    let total_ns: u128 = samples_ns.iter().map(|&ns| u128::from(ns)).sum();
    if total_ns == 0 {
        return 0.0;
    }
    // ops/s = 样本数 / 总秒数。
    (samples_ns.len() as f64) / ((total_ns as f64) / 1_000_000_000.0)
}

fn main() {
    let samples: usize = std::env::var("DRUID_DISPATCH_BENCH_SAMPLES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(2000);
    let warmup = samples.min(200);
    let runtime = Arc::new(tokio::runtime::Runtime::new().expect("tokio runtime"));
    let properties = Arc::new(ConnectionProperties::new());

    // ---- 环境说明 ----
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!("DISPATCH-BENCH environment:");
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
    println!("  workload = connect -> {QUERY} -> close on sqlite::memory:");
    println!("  backend = sqlx SQLite (real driver), single-threaded runtime");

    // ---- 场景装配 ----
    let registry = Arc::new(DruidDriverRegistry::builtin().expect("product catalog"));
    let config = Arc::new(DatabaseConnectionConfig::new("sqlite", URL).expect("config"));
    let cached_factory = {
        let registry = Arc::clone(&registry);
        let config = Arc::clone(&config);
        runtime.block_on(async move { registry.resolve(&config).expect("resolve").factory() })
    };
    let static_table = Arc::new(builtin_static_dispatch_table());

    macro_rules! measure {
        ($scenario_name:literal, $operation:expr) => {{
            for _ in 0..warmup {
                $operation;
            }
            let mut samples_ns = Vec::with_capacity(samples);
            for _ in 0..samples {
                let started = Instant::now();
                $operation;
                samples_ns.push(u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX));
            }
            Scenario {
                name: $scenario_name,
                samples_ns,
            }
        }};
    }

    // 场景 1：动态路径，协商计入每次迭代。
    let dynamic_resolve = {
        let registry = Arc::clone(&registry);
        let config = Arc::clone(&config);
        let runtime = Arc::clone(&runtime);
        measure!("dynamic_resolve_fetch_close", {
            let registry = &registry;
            let config = &config;
            runtime.block_on(async {
                let resolved = registry.resolve(config).expect("resolve");
                let mut connection = resolved.factory().create().await.expect("connect");
                let rows = connection.fetch(QUERY, Vec::new()).await.expect("fetch");
                assert_eq!(rows.len(), 1);
                connection.close().await.expect("close");
            });
        })
    };

    // 场景 2：动态路径，工厂缓存（协商一次）。
    let dynamic_cached = {
        let factory = Arc::clone(&cached_factory);
        let runtime = Arc::clone(&runtime);
        measure!("dynamic_cached_factory_fetch_close", {
            let factory = &factory;
            runtime.block_on(async {
                let mut connection = factory.create().await.expect("connect");
                let rows = connection.fetch(QUERY, Vec::new()).await.expect("fetch");
                assert_eq!(rows.len(), 1);
                connection.close().await.expect("close");
            });
        })
    };

    // 场景 2b：纯协商开销对照——动态 resolve（catalog 查找 + URL 归一化 + provider 查找），
    // 不建连。与场景 3b 的静态查找直接对比"静态分发节省的开销"本身。
    let dynamic_resolve_only = {
        let registry = Arc::clone(&registry);
        let config = Arc::clone(&config);
        let runtime = Arc::clone(&runtime);
        measure!("dynamic_resolve_only", {
            let registry = &registry;
            let config = &config;
            runtime.block_on(async {
                let resolved = registry.resolve(config).expect("resolve");
                std::hint::black_box(&resolved);
            });
        })
    };

    // 场景 3b：静态查找开销对照——分发表内 DriverKind 直查族入口，不建连。
    let static_lookup_only = {
        let table = Arc::clone(&static_table);
        measure!("static_lookup_only", {
            let table = &table;
            let driver = table.driver(&DriverKind::Sqlx).expect("static lookup");
            std::hint::black_box(&driver);
        })
    };

    // 场景 3：静态分发路径（dispatch! match 直连族入口）。
    let static_dispatch = {
        let table = Arc::clone(&static_table);
        let properties = Arc::clone(&properties);
        let runtime = Arc::clone(&runtime);
        measure!("static_dispatch_fetch_close", {
            let table = &table;
            let properties = &properties;
            runtime.block_on(async {
                let mut connection =
                    druid_rdbc::dispatch!(connect, table, DriverKind::Sqlx, URL, properties)
                        .expect("static connect");
                let rows = connection.fetch(QUERY, Vec::new()).await.expect("fetch");
                assert_eq!(rows.len(), 1);
                connection.close().await.expect("close");
            });
        })
    };

    // ---- 汇总表 ----
    let scenarios = [
        dynamic_resolve,
        dynamic_cached,
        static_dispatch,
        dynamic_resolve_only,
        static_lookup_only,
    ];
    println!();
    println!("DISPATCH-BENCH results (latency ns, throughput ops/s):");
    println!("scenario                                   p50        p95        p99        mean       ops/s");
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
            "{:<42} {:>10} {:>10} {:>10} {:>10} {:>10.0}",
            scenario.name, p50, p95, p99, mean, ops
        );
        summary_rows.push((scenario.name, p50, p95, p99, mean, ops));
    }

    // 静态 vs 动态（全协商）与静态 vs 动态（缓存工厂）的 p99 比值。
    let ratio = |a: u64, b: u64| -> f64 {
        if b == 0 {
            f64::INFINITY
        } else {
            a as f64 / b as f64
        }
    };
    let static_p99 = summary_rows[2].3;
    let resolve_p99 = summary_rows[0].3;
    let cached_p99 = summary_rows[1].3;
    println!();
    println!(
        "DISPATCH-BENCH p99 ratios: static/dynamic-resolve = {:.3}, static/dynamic-cached = {:.3}",
        ratio(static_p99, resolve_p99),
        ratio(static_p99, cached_p99)
    );

    // ---- TSV 证据产物 ----
    let output = std::env::var("DRUID_DISPATCH_BENCH_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            // 示例没有 CARGO_TARGET_TMPDIR；默认落在 cargo target 目录（或 target/）。
            let base = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "target".to_owned());
            let mut path = PathBuf::from(base);
            path.push("dispatch-dynamic-vs-static-percentiles.tsv");
            path
        });
    let mut tsv = String::new();
    let _ = writeln!(
        tsv,
        "scenario\tsamples\twarmup\tos\tarch\tprofile\tcores\tp50_ns\tp95_ns\tp99_ns\tmean_ns\tthroughput_ops_per_s"
    );
    for (name, p50, p95, p99, mean, ops) in &summary_rows {
        let _ = writeln!(
            tsv,
            "{name}\t{samples}\t{warmup}\t{}\t{}\t{profile}\t{}\t{p50}\t{p95}\t{p99}\t{mean}\t{ops:.1}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get),
        );
    }
    if std::fs::write(&output, &tsv).is_ok() {
        println!("DISPATCH-BENCH output written to {}", output.display());
    } else {
        eprintln!(
            "DISPATCH-BENCH output write failed for {}",
            output.display()
        );
    }
}
