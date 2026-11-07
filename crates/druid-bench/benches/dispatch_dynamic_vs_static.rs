//! 动态 vs 静态驱动分发路径的吞吐对比（migration-completion-roadmap 7.5）。
//!
//! 同一工作负载（SQLite 内存库，`SELECT 1`）在三条路径上逐次测量
//! "建连 → 查询 → 关闭"：
//! 1. `dynamic/resolve_fetch_close`：每次迭代完整走产品档案协商
//!    （catalog 查找 + URL 归一化 + provider 查找），协商开销计入测量；
//! 2. `dynamic/cached_factory_fetch_close`：协商一次后缓存工厂，只测
//!    动态工厂的建连开销；
//! 3. `static/dispatch_fetch_close`：静态分发表 + `dispatch!` 直连
//!    `SqlxConnectionFactory`，跳过协商。
//!
//! 百分位（p50/p95/p99）与吞吐的报告产物见
//! `examples/dispatch_latency_percentiles.rs`（criterion 只输出均值/中位数估计）。

use criterion::{criterion_group, criterion_main, Criterion};
use druid_rdbc::dispatch::DriverKind;
use druid_rdbc::driver::ConnectionProperties;
use druid_wrapper::dispatch::builtin_static_dispatch_table;
use druid_wrapper::driver::{DatabaseConnectionConfig, DruidDriverRegistry};
use std::hint::black_box;
use std::sync::Arc;

const URL: &str = "sqlite::memory:";

fn bench_dispatch_paths(c: &mut Criterion) {
    let runtime = Arc::new(tokio::runtime::Runtime::new().expect("tokio runtime"));
    let properties = ConnectionProperties::new();

    let registry = Arc::new(DruidDriverRegistry::builtin().expect("product catalog"));
    let config = Arc::new(DatabaseConnectionConfig::new("sqlite", URL).expect("sqlite config"));
    // 协商一次并缓存工厂（对应"动态路径长期复用"的消费者形态）。
    let cached_factory = {
        let registry = Arc::clone(&registry);
        let config = Arc::clone(&config);
        runtime.block_on(async move {
            let resolved = registry.resolve(&config).expect("resolve cached factory");
            resolved.factory()
        })
    };
    let static_table = Arc::new(builtin_static_dispatch_table());
    assert!(
        static_table.driver(&DriverKind::Sqlx).is_some(),
        "静态表必须包含 sqlx 族"
    );

    c.bench_function("dispatch/dynamic_resolve_fetch_close", |b| {
        b.iter(|| {
            let registry = black_box(&registry);
            let config = black_box(&config);
            runtime.block_on(async {
                let resolved = registry.resolve(config).expect("resolve");
                let mut connection = resolved.factory().create().await.expect("connect");
                let rows = connection
                    .fetch(black_box("SELECT 1"), Vec::new())
                    .await
                    .expect("fetch");
                black_box(&rows);
                connection.close().await.expect("close");
            });
        });
    });

    c.bench_function("dispatch/dynamic_cached_factory_fetch_close", |b| {
        b.iter(|| {
            let factory = black_box(&cached_factory);
            runtime.block_on(async {
                let mut connection = factory.create().await.expect("connect");
                let rows = connection
                    .fetch(black_box("SELECT 1"), Vec::new())
                    .await
                    .expect("fetch");
                black_box(&rows);
                connection.close().await.expect("close");
            });
        });
    });

    c.bench_function("dispatch/static_dispatch_fetch_close", |b| {
        b.iter(|| {
            let table = black_box(&static_table);
            let properties = black_box(&properties);
            runtime.block_on(async {
                // dispatch! 生成静态 match 分支：Sqlx 臂直连族入口，无协商。
                let mut connection =
                    druid_rdbc::dispatch!(connect, table, DriverKind::Sqlx, URL, properties)
                        .expect("static connect");
                let rows = connection
                    .fetch(black_box("SELECT 1"), Vec::new())
                    .await
                    .expect("fetch");
                black_box(&rows);
                connection.close().await.expect("close");
            });
        });
    });
}

criterion_group!(dispatch_paths, bench_dispatch_paths);
criterion_main!(dispatch_paths);
