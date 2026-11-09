# 11.4 全量覆盖率验证报告（migration-completion-roadmap）

- 日期：2026-11-09（执行窗口 23:28–01:20）
- 任务原文：「在冻结工作区运行全量 `cargo llvm-cov --workspace --all-features`，记录 crate/生产文件/排除项/feature/测试范围；验证报告真实生成，scoped 结果不外推全仓。」
- 结论速览：**部分完成。默认 feature 全量覆盖率 100% 完成（可交付核心证据）；all-features 运行至测试阶段 90% 被磁盘守卫中止，已抢救生成"映射完整、执行计数 90%"的部分报告**。按 11.1 先例（all-features 被环境阻塞则不勾选），建议 11.4 **暂不勾选**，登记为环境阻塞的部分完成，待 ≥200G 独占磁盘窗口补全。

---

## 1. 工具可用性与安装动作

| 项 | 状态 |
|---|---|
| cargo-llvm-cov | **0.9.1 已安装**，无需安装动作 |
| llvm-tools-preview component | `llvm-tools-x86_64-pc-windows-msvc` 已装，无需安装动作 |
| 工具链 | rustc/cargo 1.97.1 (2026-07-14)，MSRV 声明 1.95 |
| 宿主 | Windows 10.0.26200 x64 / Git Bash，`CARGO_TARGET_DIR=D:/cargo-target/cov-114`（全新目录）、`CARGO_INCREMENTAL=0`、`-j 4` |

## 2. 执行管线与 Windows 命令行限制绕过

`cargo llvm-cov report` 原生出报告在 533+ 个测试二进制的 `-object` 参数上超出 Windows 32K CreateProcess 限制（与 11.1 的 os error 206 同族），两轮报告均改用手工管线绕过：

```mermaid
flowchart LR
    A["cargo llvm-cov --workspace --no-report<br/>--no-fail-fast -j 4"] --> B["706+ profraw<br/>(llvm-cov-target)"]
    B --> C["llvm-profdata merge -sparse<br/>-f profraw_list"]
    C --> D["druid-rust.profdata"]
    E["debug/deps/*.exe<br/>(D: 盘硬链接 short-obj/objNNNN.exe 短名)"] --> F["llvm-cov report/export<br/>-object x576 (短路径 <32K argv)"]
    D --> F
    F --> G["summary_table.txt (官方 TOTAL 行)"]
    F --> H["lcov.info 30-32MB<br/>(SF/LF/LH/FNF/FNH 逐文件)"]
```

- 硬链接不占用额外磁盘；profdata 由 cargo-llvm-cov 在中止/收尾前已合并（默认轮）或手工 `-f` 列表合并（all-features 轮）。
- 两轮报告均**真实生成**并交叉验证：自研 lcov 解析的行/函数总数与 llvm-cov 官方 TOTAL 行逐位一致（见 §3/§5）。

## 3. 默认 feature 全量覆盖率（完整执行，核心交付证据）

### 3.1 执行事实

- 命令：`CARGO_TARGET_DIR=D:/cargo-target/cov-114 CARGO_INCREMENTAL=0 cargo llvm-cov --workspace --no-report --no-fail-fast -j 4`
- 测试范围：**11 个 lib unittest 二进制 + 533 个集成测试二进制 = 544 个测试目标全部执行**；doctest 0 个（cargo-llvm-cov 默认不执行 doctest，记录为排除项）。
- 结果：**5550 passed / 11 failed / 14 ignored**，全部测试目标跑完（exit 101 来自失败测试，不影响覆盖采集）。
- 失败归属：11 个失败**全部**位于 `crates/druid-admin` 的 `grpc_network_e2e_test`（40 pass/11 fail），与 11.7 回滚演练证据「workspace 5542 pass/11 failed（全为既有 admin grpc 红例）」为同一既有缺陷集——**非本 change 引入、非环境新故障，未修任何测试**。

### 3.2 总览（llvm-cov 官方 TOTAL 行与 lcov 解析双源一致）

| 维度 | found | hit | 覆盖率 |
|---|---|---|---|
| Regions | 338,861 | 297,417 | **87.77%** |
| Functions | 26,578 | 21,558 | **81.11%** |
| Lines | 225,907 | 196,931 | **87.17%** |
| Branches | — | — | 未采集（lcov export 格式不含分支段，记录为工具限制） |

### 3.3 crate 级表格（生产代码；`coverage/summary.json` 为机器可读版）

| crate | lines hit/found | 行覆盖 | fn hit/found | 函数覆盖 | 有覆盖记录的生产文件 |
|---|---|---|---|---|---|
| druid | 108,097/117,679 | **91.86%** | 11,818/14,113(83.72%) | 83.72% | 329 |
| druid-rdbc | 44,011/47,433 | **92.79%** | 5,401/6,089(88.67%) | 88.67% | 166 |
| druid-wrapper | 27,266/32,972 | **82.69%** | 2,502/3,597(69.54%) | 69.54% | 60 |
| druid-metrics | 6,166/7,428 | **83.01%** | 606/757(80.05%) | 80.05% | 28 |
| druid-admin | 9,151/15,732 | **58.17%** | 967/1,480(65.34%) | 65.34% | 48 |
| druid-test | 598/1,200 | **49.83%** | 49/120(40.83%) | 40.83% | 3 |
| druid-bench | 1,597/3,293 | **48.50%** | 207/390(53.08%) | 53.08% | 1 |
| （OUT_DIR 生成代码 druid_metrics.v1.rs） | 45/170 | 26.47% | 8/26 | 30.77% | — |

### 3.4 生产文件覆盖广度（排除项与缺失原因分类）

仓库生产 `.rs` 共 984 个（`crates/*/src/**`，不含 tests/benches/examples）。默认 feature 下 lcov 有记录 636 个；**无记录 360 个**分类如下（逐文件清单见 `coverage/missing_class_*.txt`）：

| 缺失原因 | 数量 | 说明 |
|---|---|---|
| 纯声明/重导出文件（无函数体 → 无可插桩函数，良性） | **246** | mod.rs `pub use` 门面、类型/常量/错误枚举声明文件、trait 签名文件 |
| **feature 门控未编译**（含 `fn` 但默认 feature 不编译） | **112** | druid-wrapper 70（sqlx/rbdc/duckdb/turso/toasty 各后端适配）、druid-rdbc 23、druid 15、druid-admin 4 |
| build.rs（构建脚本，不属于测试覆盖面） | 2 | druid-admin、druid-metrics |

> **scoped 不外推声明**：上述 87.17% 总览**只代表默认 feature 编译面**；112 个 feature 门控文件不在分子分母内，不得外推为「全仓 87%」。排除项（ignore 正则 `(\.rustup|\.cargo[\\/]+registry|druid-rust[\\/]+vendor)`）：rustup 工具链 std 源、cargo registry 依赖源、vendor/（workspace 已 exclude 的 toasty-driver-sqlite/sqlparser/libsql-http1）。

## 4. 低覆盖生产文件 Top 30（<50%，默认 feature）

完整 75 个见 `coverage/prod_files_below50.tsv`；all-features 版 119 个见 `coverage/all-features/prod_files_below50.tsv`。原因分类：EXT-HOST=需外部宿主（真实数据库/K8s）、TOOL-ENTRY=验收/运维工具入口、GLUE=委托/组合胶水层、ERROR-TYPE=错误类型构造面、FEAT-CONST=特定后端常量/适配、DECRYPT=加解密工具、KNOWN-RED=已知 admin grpc 红例关联面、DEEP-BRANCH=主路径已测深分支未测。

| # | 文件 | 行覆盖 | 原因分类 |
|---|---|---|---|
| 1 | druid-admin/src/druid_admin_application.rs | 0% (0/40) | KNOWN-RED（admin 应用装配入口） |
| 2 | druid-admin/src/ingest/active_ingest_stream_guard.rs | 0% (0/8) | KNOWN-RED（ingest 流守卫） |
| 3 | druid-admin/src/service/empty_admin_stat_provider.rs | 0% (0/21) | GLUE（空实现 fallback） |
| 4 | druid-admin/src/service/k8s_discovery_client.rs | 0% (0/20) | EXT-HOST（K8s 集群） |
| 5 | druid-admin/src/service/kube_rs_discovery_provider.rs | 0% (0/69) | EXT-HOST（K8s 集群） |
| 6 | druid-bench/src/lib.rs | 0% (0/28) | TOOL-ENTRY（bench harness） |
| 7 | druid-metrics/src/grpc_client_config_builder.rs | 0% (0/41) | FEAT-CONST（client/server 非 default） |
| 8 | druid-rdbc/src/extensions/row_set_row_change.rs | 0% (0/9) | GLUE（扩展接口） |
| 9 | druid-rdbc/src/governance/two_phase/coordinator_error.rs | 0% (0/28) | ERROR-TYPE |
| 10 | druid-rdbc/src/governance/two_phase/fold_error.rs | 0% (0/24) | ERROR-TYPE |
| 11 | druid-rdbc/src/governance/two_phase/log_store_error.rs | 0% (0/23) | ERROR-TYPE |
| 12 | druid-rdbc/src/governance/two_phase/participant_error.rs | 0% (0/7) | ERROR-TYPE |
| 13 | druid-rdbc/src/wrapper/standard_unwrapped_mut.rs | 0% (0/6) | GLUE |
| 14 | druid-test/src/bin/driver_matrix.rs | 0% (0/345) | EXT-HOST（真实驱动验收 runner，设计即写 NOT_RUN） |
| 15 | druid-test/src/bin/driver_profile_baseline.rs | 0% (0/78) | EXT-HOST |
| 16 | druid-test/src/bin/source_parity_acceptance.rs | 0% (0/173) | EXT-HOST |
| 17 | druid-wrapper/src/dbcp/managed_basic_data_source_factory.rs | 0% (0/15) | GLUE |
| 18 | druid-wrapper/src/driver/driver_capabilities.rs | 0% (0/24) | DEEP-BRANCH |
| 19 | druid-wrapper/src/sqlx/sqlx_database_meta_data/sqlite_constants.rs | 0% (0/116) | FEAT-CONST（sqlx 后端常量表） |
| 20 | druid/src/core/clob_proxy_impl.rs | 0% (0/110) | GLUE（FilterChain Clob 委托） |
| 21 | druid/src/core/druid_pooled_callable_statement/identity.rs | 0% (0/8) | GLUE |
| 22 | druid/src/core/druid_pooled_prepared_statement/identity.rs | 0% (0/17) | GLUE |
| 23 | druid/src/core/filter/config/config_tools.rs | 0% (0/217) | DECRYPT（Java ConfigTools 加解密，缺密文测试向量） |
| 24 | druid/src/core/filter/encoding/charset_parameter.rs | 0% (0/12) | DEEP-BRANCH |
| 25 | druid/src/core/ms_sql_valid_connection_checker.rs | 0% (0/3) | FEAT-CONST（MSSQL 校验器） |
| 26 | druid/src/core/mysql_metadata_compatibility.rs | 0% (0/10) | FEAT-CONST |
| 27 | druid/src/core/n_clob_proxy_impl.rs | 0% (0/19) | GLUE |
| 28 | druid/src/core/resource_factory.rs | 0% (0/24) | GLUE |
| 29 | druid/src/core/resource_owner.rs | 0% (0/7) | GLUE |
| 30 | druid/src/core/transaction_info.rs | 0% (0/46) | DEEP-BRANCH |

其余 45 个（2.5%–48.2%）头部代表：`core/filter/config/config_filter.rs` 2.5%（282 行，ConfigFilter 解析深分支）、`stats/data_source_monitorable.rs` 4.5%、`druid-admin/src/ingest/ingest_service.rs` 5.7%（KNOWN-RED 关联）、`core/filter_chain_impl.rs` 35%、`core/result_set_filter.rs` 37.5%、`core/druid_pooled_connection_owner.rs` 44.6%（主路径已测、取消/超时深分支未测）。

## 5. all-features：已运行 90%，磁盘守卫中止（部分报告已抢救生成）

### 5.1 执行事实

- 命令：`CARGO_TARGET_DIR=D:/cargo-target/cov-114 CARGO_INCREMENTAL=0 cargo llvm-cov --workspace --all-features --no-report --no-fail-fast -j 4`
- 全新 target 目录；all-features 编译（含 libduckdb C++ 全量编译、sqlx/postgres/mysql/turso/rbdc/toasty 适配层）**全部成功**，测试目标约 560 个。
- 测试执行至 **502/约560（90%）** 时，共享 D 盘余量触发预设守卫（free<15G 强杀 cargo，保护同盘其他 workstream），**58 个测试目标未执行**（druid-test bins、druid-bench 等队尾目标）。
- 已执行部分：**5369 passed / 9 failed / 14 ignored**；失败仍全部在既有 admin grpc 红例集内（`grpc_network_e2e_test` 42 pass/9 fail，其中 2 例在 all-features 下通过），**无新增失败面**。
- 抢救动作：手工 `llvm-profdata merge -f`（706 个 profraw）→ 对 576 个已编译二进制硬链接短名 → `llvm-cov report/export` 成功出报告。**代码映射范围完整**（所有 all-features 编译代码都有插桩映射），**执行计数缺失约 10%**（被杀进程与未跑目标的 profraw 不存在）。

### 5.2 部分报告数据（必须按「90% 执行的部分结果」解读，不得外推为完整 all-features 覆盖率）

| 维度 | found | hit | 覆盖率 |
|---|---|---|---|
| Regions | 373,459 | 280,880 | 75.21% |
| Functions | 29,070 | 21,131 | **72.69%** |
| Lines | 249,075 | 186,063 | **74.70%** |

| crate（变化显著者） | 行覆盖 | 说明 |
|---|---|---|
| druid-wrapper | **25.75%**（默认 82.69%） | 新映射 137 个生产文件：sqlx/rbdc/duckdb/turso 真实数据库适配层大量无自动化覆盖（需真库/宿主，rbdc 按登记本就不可编译对齐） |
| druid | 92.14%（+0.28pp） | feature 代码薄 |
| druid-rdbc | 92.84%（+0.05pp） | 同上 |
| druid-admin | 58.17%（不变） | 无 feature 门控；其测试全部先于中止点执行 |
| 全局 | 74.70%（默认 87.17%） | 分母扩大（+23,168 行 feature 代码）且队尾测试未跑 |

- 默认轮缺失的 **112 个 feature 门控文件中 73 个**在 all-features 获得覆盖记录；其余 39 个为纯声明/内部门控差异（见 `missing_class_feature_gated.txt` 对照）。
- 低覆盖清单扩大至 119 个文件（`coverage/all-features/prod_files_below50.tsv`），增量集中在 druid-wrapper 各后端适配。

### 5.3 资源核算（补全 all-features 所需）

- 本轮实测：中止时 target 目录 **163G**（编译完成 + 90% 测试执行），加上报告生成后残余，**完整跑完估算 180–200G**（最后 58 个目标的链接与执行未发生，留 20% 余量）。
- 11.1 历史实测（plain test、含 incremental）：108G。本轮为 instrumented + all-features，显著更高。
- **补全条件**：≥200G 独占余量的磁盘窗口（建议非共享盘/外置盘），一条命令即可复现：`CARGO_INCREMENTAL=0 cargo llvm-cov --workspace --all-features --no-report --no-fail-fast -j 4`，再套用本报告 §2 管线出报告。

## 6. 11.4 能否勾选——明确回答

**暂不勾选，登记「部分完成：默认 feature 证据完整 + all-features 环境阻塞于 90%」。**

依据：

1. **符合勾选语义的部分**：工具就绪、workspace 级 llvm-cov 真实运行（两轮）、报告真实生成并双源交叉验证、crate/生产文件/排除项/feature/测试范围五维全部落档、scoped 结果明确标注不外推——任务的可交付方法论全部执行。
2. **不满足原文的部分**：任务字面要求 `--workspace --all-features`；本轮 all-features 测试执行到 90% 被共享磁盘耗尽中止（58 个目标未跑），部分报告虽已生成且映射完整，但执行计数非 100%。按本 change 既有先例（11.1 因 all-features 磁盘阻塞而如实不勾选），同一标准适用。
3. **路径明确**：默认 feature 全量覆盖率（87.17% 行 / 81.11% 函数 / 87.77% 区域，544 测试目标全跑）已是**当前可交付的核心覆盖率证据**；all-features 补全仅需 ≥200G 独占磁盘窗口，无需任何代码/测试改动。

## 7. 产物索引

| 文件 | 内容 |
|---|---|
| `docs/verification/migration-completion-20261102/coverage/summary.json` | 默认 feature 总览+crate 级（机器可读） |
| `docs/verification/migration-completion-20261102/coverage/all-features/summary.json` | all-features（部分，90% 执行）同上 |
| `docs/verification/migration-completion-20261102/coverage/prod_files.tsv` / `prod_files_below50.tsv` | 默认轮生产文件全表（636）/ 低覆盖清单（75） |
| `docs/verification/migration-completion-20261102/coverage/all-features/prod_files*.tsv` | all-features 轮同上（716/119） |
| `docs/verification/migration-completion-20261102/coverage/missing_class_*.txt` | 360 缺失文件三分类清单 |
| `.agent-tmp/cov_114/` | 原始数据：两轮 lcov.info（30/32MB）、官方 summary_table、run 日志、profdata 备份、分析脚本 |

- D 盘 `cargo-target/cov-114` 已清理完毕，D 盘恢复至 **174G 可用**；同盘其他 workstream 目录（fix-gate2、parity-23g）未触碰。
- 本任务未修改任何源码/测试/Cargo.toml/openspec/账本/api 文件。

---

## 附：all-features 覆盖率复跑尝试（2026-11-09，磁盘清理后）

主会话清出 E 70G / D 148G 后按 `CARGO_INCREMENTAL=0` 重试：

1. **单次 `--workspace --all-features` 仍不可行**：实测 target 膨胀至 **135G** 打满 D 盘（可用 8.9G），构建失败。根因是 `duckdb-native` 的 libduckdb C++ 静态库 + 全 workspace 同时链接全部 feature 的测试二进制。
2. **分片策略的测试证据已取得**（见 `release-gates-11.1-all-features.md`）：组合 A（wrapper 全 feature 除 duckdb/libsql）87 目标 572 passed / 0 failed；duckdb-native 3 passed；libsql-native 3 passed；其余 6 crate `--all-features` 491 目标 5274 passed / 9 failed（全部既有 admin grpc e2e 红例）。合计 **5852 passed / 9 failed**。
3. **分片覆盖率未执行**：`RUSTFLAGS="-C instrument-coverage"` 的 all-features 构建同样受磁盘限制（instrumented target 与常规 target 不可共享，需再占 ~90G+）；实测在 37G 余量时无法完成。**结论：all-features 覆盖率在本机不可获得，需 ≥180–200G 独占磁盘**（与 §4 原判断一致，本次为二次确认）。

**11.4 状态不变**：默认 feature 全量覆盖率证据完整（行 87.17%），all-features 覆盖率环境阻塞 → **不勾选**。
