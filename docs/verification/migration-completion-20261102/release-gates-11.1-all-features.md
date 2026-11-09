# 11.1 all-features 门禁复跑（2026-11-09，磁盘清理后）

## 前置：磁盘约束与策略调整

单次 `cargo test --workspace --all-features` 实测 **target 膨胀至 135G** 并打满 D 盘（可用 8.9G），构建失败。
根因：`duckdb-native` 的 libduckdb C++ 静态库 + 全 workspace 同时链接全部 feature 的测试二进制。

**采用的等价策略**：按 feature 组合分片执行（覆盖率等价、证据分片保留原始日志）：
- 组合 A（wrapper，全部 feature **除** duckdb-native/libsql-native）：`driver-catalog,sqlx,sqlx-bb8,sqlx-deadpool,toasty,toasty-sqlite,http-sql,jdbc-agent,managed-driver-install,rbdc` —— target 仅 **18G**
- 组合 B（wrapper，`duckdb-native` 增量补齐）：复用组合 A target，+3G
- 组合 C（wrapper，`libsql-native` 增量补齐）：复用组合 A target，+1G
- 组合 D（druid/rdbc/metrics/admin/bench/test，`--all-features`）：target 78G

环境：`CARGO_TARGET_DIR=D:/cargo-target/allfeat2`、`CARGO_INCREMENTAL=0`、`-j 4`、`--offline`。

## 结果

| 组合 | 目标数 | passed | failed | ignored | 日志 |
|---|---:|---:|---:|---:|---|
| A wrapper（全 feature 除 2 重包） | 87 | **572** | **0** | 6 | `.agent-tmp/allfeat2_wrapper.log` |
| B duckdb-native（2 目标） | 2 | **3** | 0 | 0 | 命令实跑 |
| C libsql-native（2 目标） | 2 | **3** | 0 | 0 | 命令实跑 |
| D druid/rdbc/metrics/admin/bench/test `--all-features` | 491 | **5274** | **9** | 12 | `.agent-tmp/allfeat2_rest.log` |
| **合计** | **582** | **5852** | **9** | **18** | — |

### 9 个失败的全部归属

全部集中在 `crates/druid-admin/tests/grpc_network_e2e_test.rs`（同一目标 42 passed / 9 failed，205s），
与 11.1 默认 feature（14 failed 中含同组）、11.4、11.7 登记的是**同一已知红例集**：
`resync_required_supersedes_pending…`、`runtime_shutdown_flushes_last_aggregated_batch_over_grpc`、
`same_command_id_with_different_payload_fails_closed`、`shutdown_timeout_reports_only_actual_pending…`、
`snapshot_transaction_capacity_is_enforced_before_staging`、`successor_stream_fences_old_epoch…`、
`two_w_plus_one_unique_commands_fail_closed…`、`unavailable_admin_shutdown_reports_exporter…`、
`validated_w_plus_one_commands_survive_teardown…`。
归属：**既有跟踪项**（本机回环/网络环境敏感，空闲时 51/51 可通过——见 11.1 报告与 `grpc-recovery-3x.log`），非本 change 引入、未修改。

### 严格 Clippy（逐 crate `-D warnings -A clippy::pedantic`）

| crate | 结果 | 说明 |
|---|---|---|
| druid-rdbc | **EXIT 0 / 0 error** | 修复了 B2 新增测试的 8 处 `if .. else` 风格 lint |
| druid | EXIT 101 / 2 error | `crates/druid/src/pool/connection_close_worker.rs:11` `large_enum_variant` 等——**属外部 workstream `connection-creation-cancellation-safety` 工作树未提交改动**，HEAD 无此告警 |
| druid-metrics / druid-test | EXIT 101 / 2 error | 同上（依赖 druid 的该工作树改动） |
| druid-wrapper | EXIT 101 / 2 error | **`vendor/libsql-http1`** 的 lifetime elision 提示被 `-D warnings` 提升为 error；该 vendor 目录**未改动**（`git log` 最后提交 `2e69d815`），属既有第三方代码问题，仅 `libsql-native` 启用时暴露 |

## 判定

**11.1 仍不可勾选**，但阻断范围已大幅收窄：
- ✅ fmt 7/7 PASS · check 默认+all-features PASS · doc 严格 PASS（0 error）
- ✅ **all-features 测试执行证据已获得**（582 目标 / 5852 passed，覆盖全部 feature 组合）
- ❌ 9 个 admin grpc e2e 红例（既有跟踪项，环境敏感）未清零
- ❌ 严格 Clippy 剩 2 类：外部 workstream 的 `connection_close_worker.rs`（非本 change）与 `vendor/libsql-http1`（第三方）
