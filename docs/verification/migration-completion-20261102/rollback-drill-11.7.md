# Release Gate 11.7 —— 灰度与回滚演练

对应任务：`openspec/changes/migration-completion-roadmap/tasks.md` 11.7
「执行灰度与回滚演练，记录恢复时间、状态兼容和旧版本可用性；验证回滚不会留下双实现或丢失事务日志」。

执行日期：2026-11-08（演练窗口 20:50–21:27，墙钟 ≈37 分钟）

- **演练环境**：Windows 11 (10.0.26200 x64) + Git Bash；cargo/rustc 1.97.1；`-j 4`，`CARGO_INCREMENTAL=0`
- **演练对象**（本仓库未发布、7 crate 全 publish=false，无部署产物，故回滚的正确演练对象是代码级回退 + 特性级灰度）：
  - **新版本** = 主工作区 HEAD `d12c2ff1`（+ 另一 workstream 的未提交 pool 修改，与 two_phase/admin/metrics 无交集）
  - **旧版本** = 上一 commit `80fd53cf`，经 `git worktree add --detach` 检出到 `D:/cargo-target/rollback-drill-117-wt`（演练后已删除；未 stash 主工作区、未建分支）
- **构建目录**：`CARGO_TARGET_DIR=D:/cargo-target/gate-117`（演练后已删除，磁盘恢复 105G 可用）
- **原始日志**：`.agent-tmp/rollback_117/`（timings.tsv 逐条耗时、各步完整输出、交接 DB、回滚增量证据）

---

## 1. 演练步骤与真实耗时

| # | 步骤 | 命令/动作 | exit | 耗时 | 判定 |
|---|---|---|---|---|---|
| S1 | 旧版本检出 | `git worktree add --detach …/rollback-drill-117-wt 80fd53cf` | 0 | **1s** | OK |
| S2 | 当前版本写状态+兼容基线（见 §2） | `cargo test -p druid-rdbc --locked --test rollback_state_compat_test`（写侧 env 开启） | 0 | **2s**（另 26s 首次编译 + 2 次测试代码 API 修正，见附注） | 5/5 PASS |
| S3 | 旧版本全量编译 | worktree 内 `cargo check --workspace --all-targets --locked` | 0 | **210s** | OK（1 条已知 warning：`driver_defect_fix_contract_test` unused imports，与 11.1 (d) 类一致） |
| S4 | 旧版本状态 crate 测试 + **跨版本读取**（见 §2） | worktree 内 `cargo test -p druid-rdbc --locked --no-fail-fast`（读侧 env 指向 S2 交接 DB） | 0 | **248s** | 1313 passed / 0 failed |
| S5 | 旧版本全 workspace 测试 | worktree 内 `cargo test --workspace --locked --no-fail-fast` | 101 | **1305s** | 5542 passed / 11 failed（失败全部为既有 druid-admin `grpc_network_e2e_test`，见 §3） |
| S6 | 灰度 G1：仅 catalog | `cargo test -p druid-wrapper --no-default-features --features driver-catalog --test driver_catalog_feature_isolation_test` | 0 | **96s** | PASS（精确不支持断言过，§4） |
| S7 | 灰度 G2：零特性 | `cargo check/test -p druid-wrapper --no-default-features --tests` | 101 | 56s + 8s | **发现缺陷 F1**（§4.2） |
| S8 | 灰度 G3：仅 sqlx（无 toasty） | `cargo check … --features sqlx --tests`；`cargo test … --features driver-catalog,sqlx` ×3 目标 | 101 / 0 | 55s + 1s + **115s** | **发现缺陷 F2** + required-features 精确拒绝；适配组合 4 测试全绿 |
| S9 | 灰度 G4：仅 toasty-sqlite | `cargo test … --no-default-features --features toasty-sqlite --test toasty_connection_adapter_test` | 0 | **54s** | PASS |
| S10 | 灰度 G5：druid 单驱动特性 | `cargo check -p druid --no-default-features` 与 `--features sqlite --all-targets` | 0 / 0 | **143s** | PASS |
| S11 | 现场清理 | `git worktree remove --force` + `prune` + 删 target | 0 | 2s + 8s | OK（D 盘 41G→105G） |

**恢复时间结论**（warm deps 缓存口径，如实记录——冷缓存全量重建未演练，见 §6 风险）：

- **快速恢复判定**（旧版本可编译 + 状态 crate 测试绿 + 跨版本读取绿）= S1+S3+S4 ≈ **1s + 210s + 248s ≈ 7.7 分钟**；
- **全量确认**再加 S5 ≈ **+21.8 分钟，合计 ≈ 29.5 分钟**；
- 检出本身瞬时（1s，无分支、无 stash，主工作区零触碰）。

附注（S2 的 3 次重跑，如实记录）：兼容测试本身经历 2 处作者侧 API 误用（`GlobalDecision::Abort` 应为 `Rollback`；`SqliteTwoPhaseLogStore` 未实现 Debug 不能 `{:?}` 打印）与 1 次协议形状修正（abort 历史用 No 票会在决策时直接收敛终态，`Outcome` 被折叠校验器以 `FoldError::AfterTerminal` 拒绝——该拒绝行为本身是协议守卫生效的正向证据，改为 yes 票 + Rollback 决策 + Aborted 结果的合法形状）。重跑耗时 26s/1s/1s，之后 2s 全绿。

## 2. 状态兼容结论（关键项）

持久化状态盘点：全仓唯一磁盘持久化状态是 2PC 协调日志（`SqliteTwoPhaseLogStore`，SQLite+WAL）；`druid-admin` 与 `druid-metrics` 源码中无任何文件写/OpenOptions/嵌入库（grep 证据：`.agent-tmp/rollback_117/` 无命中），均为内存态，重启即失、无回滚状态兼容问题。

测试载体：`crates/druid-rdbc/tests/rollback_state_compat_test.rs`（新建，11.7 独占），5 用例在新旧两版代码下均实跑。

**schema version 门禁的实际行为（如实回答：拒绝型，无迁移、无静默兼容）**：

| 场景 | 行为 | 证据 |
|---|---|---|
| 当前写入 → 当前读取（roundtrip） | 完整可读，逐字段一致 | `current_version_roundtrip_is_readable` ok（新旧两版均跑） |
| **同 schema_version 跨二进制读取**（当前写 → 上一 commit 读） | **静默兼容，完整可读**：旧代码打开交接 DB 成功，两个事务（Commit/Rollback）逐字段断言通过 | `handoff_read_previous_version_reads_current_state` ok（S4 日志 `old_test_rdbc.log`）；schema_version 自 ad5e4529 引入以来冻结为 1（`git diff ad5e4529..HEAD -- two_phase/` 为空） |
| **更高 schema_version**（模拟未来版本写入） | **fail-loud 拒绝打开**：`LogStoreError::SchemaVersionMismatch { found: 2, expected: 1 }`；拒绝后 raw 只读核对 **6 行事件原样保留**，读取方未改写/删除任何日志行 | `future_schema_version_is_rejected_and_log_rows_stay_intact` ok（新旧两版均跑） |
| 非法 schema_version（`not-a-number`） | 同样 fail-loud（found=0 上报不可识别） | `garbage_schema_version_is_rejected_fail_loud` ok |

```mermaid
flowchart LR
    A[当前版本写入 2PC 日志] --> B{旧版本打开}
    B -->|schema_version 相同=1| C[静默兼容·完整可读]
    B -->|schema_version 更高或非法| D[SchemaVersionMismatch 拒绝打开]
    D --> E[事件行原样保留<br/>不读·不改·不删<br/>事务日志零丢失]
```

**结论**：回滚对事务日志是安全的——同版本双向可读；版本不一致时拒绝打开而不是静默读改，日志行完整性有断言保护。这意味着"从未来 schema 回滚"需要显式的日志归档/迁移动作，当前不存在自动迁移路径（这也是拒绝型门禁的正确代价：宁可拒开，不可丢日志）。

## 3. 旧版本可用性结论

| 检查 | 结果 |
|---|---|
| 全 workspace 全 target 编译（`cargo check --workspace --all-targets --locked`） | **PASS**（210s，0 error；1 条已知 (d) 类 warning 与 11.1 记录一致） |
| druid-rdbc 全量测试（状态所属 crate） | **PASS**：1313 passed / 0 failed（248s，含跨版本读取用例） |
| 全 workspace 测试（`cargo test --workspace --locked --no-fail-fast`） | **5542 passed / 11 failed**（1305s）；11 个失败全部集中在既有 `druid-admin grpc_network_e2e_test`（40 pass / 11 fail，231.58s）——与 11.1 记录的同一批既有失败（W+1 契约类断言），**属上一 commit 本身的问题，不算回滚演练失败**，与 design.md「回滚优先于带缺陷前进」的如实登记口径一致 |
| 11.1 中 Windows 负载敏感的 `admin_binary_test` TLS 2 例 | 本轮 **16/16 全过**——进一步佐证 11.1 对其"环境敏感 flake"的归类 |

旧版本可用性判定：**可用**（编译干净、状态 crate 全绿、workspace 通过率 5542/5553，失败为已登记既有项且与本演练验证的状态/回滚面无交集）。

## 4. 灰度演练（特性组合 = "部分启用"模拟）

灰度机制盘点：驱动族启用由 cargo features 承载（wrapper：`driver-catalog`/`sqlx`/`toasty`/`toasty-sqlite`/`rbdc`…；druid：`sqlite`/`postgresql`/`mysql`/`turso`/`config-http`），与 CI `driver-matrix.yml` feature-matrix 步骤同款组合。所有组合下 **lib 代码零编译失败**；不 panic，缺失能力一律返回精确错误（下表）。

### 4.1 组合结果

| 组合 | 行为证据 | 判定 |
|---|---|---|
| G1 仅 `driver-catalog`（无 sqlx/toasty） | `catalog_without_sqlx_reports_uninstalled_runtime` PASS：解析 sqlite 配置返回 `DriverRegistryError::UnsupportedRuntime`，消息含 **"SQLx feature disabled"**——精确不支持，非 panic、非静默 | PASS |
| G3 `driver-catalog,sqlx`（**只开 sqlx 不开 toasty**，任务指定场景） | sqlx 真库合同 3 例 + catalog 隔离 1 例全绿（115s）；请求 toasty 目标时 cargo 以 `target … requires the features: sqlx, toasty-sqlite` **精确拒绝**（required-features 门禁生效） | PASS |
| G4 仅 `toasty-sqlite` | `toasty_connection_adapter_test` 1/1 PASS（54s） | PASS |
| G2 零特性 / G5 druid 单驱动特性 | G5 全 PASS；G2 发现测试目标缺陷 F1（仅 test target，lib 干净） | F1 登记 |
| 运行时不支持语义 | `result_set_get_statement_entry_reports_the_precise_unsupported_operation` 等精确 `RdbcError::UnsupportedOperation` 用例在 S4 全绿 | PASS |

### 4.2 灰度发现的真实缺陷（只登记，按任务边界不修改）

- **F1**：`crates/druid-wrapper/tests/sqlite_real_db_layer_contract_test.rs` 无 `#![cfg(feature = "sqlx")]` 门控，零特性组合下 `cargo test -p druid-wrapper --no-default-features --tests` 编译失败（unresolved `druid_wrapper::sqlx`）。
- **F2**：`postgres_param_binding_contract_test.rs` 与 `sqlx_real_db_matrix_contract_test.rs` 仅门控 `sqlx`，却 import `druid_wrapper::driver`（需 `driver-catalog`）——CI 单特性循环 `--features sqlx --tests` 将编译失败。
- **共同归属**：三个文件均为 origin/main 之后本地新增（`git cat-file -e origin/main:<file>` 不存在；新增 commit 138aaef0/bb1cb609/3300080d），且**新旧版本皆有**（`git merge-base --is-ancestor` 确认在 80fd53cf 已存在）——既有缺陷，非回滚退化。CI 从未带它们跑过对应步骤（本地领先 origin/main 32 commit），推送后 CI 的 feature-matrix 两个步骤将转红，与 11.6 §4.3 已登记的 origin/main CI 红同类。修复方向：补 `#![cfg(all(feature = "…", feature = "driver-catalog"))]` 门控（一处一行级改动，留给归属 workstream/11.8）。

## 5. "回滚不留下双实现 / 不丢失事务日志"验证

1. **双实现**：回滚增量（HEAD~1..HEAD）对 `crates/`、`Cargo.toml`、`Cargo.lock`、`api/`、`scripts/`、`.github/` 的 diff 为 **0 字节**（纯 docs 提交）——结构上不可能留下双实现。durable 2PC 的持久化实现全仓**唯一**（`impl TwoPhaseLogStore for` 仅 `sqlite_log_store.rs` 一处），schema 处理是单一常量 `TWO_PHASE_LOG_SCHEMA_VERSION = 1` 的等值门禁（拒绝而非分支），不存在按版本分叉的第二套读取路径。
2. **事务日志不丢失**：§2 的三条证据链——(a) 拒绝打开时事件行数 raw 只读核对不变；(b) WAL + `synchronous=FULL` 落盘语义（既有 8.2 测试 `wal_and_full_synchronous_are_enabled_on_open` 在旧版 S4 中继续通过）；(c) 折叠校验器保证追加幂等与决策顺序（乱序/重复决策/终态后追加均被 `FoldError` 拒绝，S4 全绿）。

## 6. 风险清单

| # | 风险 | 等级 | 处置建议 |
|---|---|---|---|
| R1 | 灰度缺陷 F1/F2：推送后 CI feature-matrix 两步骤必红 | 中 | 归属 workstream 补两处 cfg 门控；推送前完成（并入 11.6 已登记的"推送后 CI 复绿"前置项） |
| R2 | 回滚恢复时间的冷缓存口径未演练（本次 210s 编译基于共享 warm 缓存；真实"旧版本冷重建"预计数十分钟量级） | 低 | 如需 RTO 承诺，另立窗口做冷缓存演练（磁盘 ≥60G 独占） |
| R3 | 状态兼容为"拒绝型"：未来 schema 升级后回滚 = 旧版本拒开日志，需人工归档/迁移 | 低（当前 schema 冻结且唯一实现） | 若将来升 schema，必须同步交付回滚迁移指引（版本锁定的只读导出工具） |
| R4 | druid-admin `grpc_network_e2e_test` 11 例在旧版本（及当前版本）持续红 | 中（既有） | 已在 11.1 登记为既有缺陷，需另立整改项；不阻塞回滚能力本身 |
| R5 | 本演练主工作区含另一 workstream 未提交修改（druid/pool）；"新版本"侧的 two_phase/admin/metrics 代码与 HEAD 一致，不受影响，但全量 test 口径以 commit 为界 | 信息 | 各 workstream 完成后按 11.1 口径复跑 |

## 7. 对 11.8 的输入

1. **推送前必办**：R1（F1/F2 cfg 门控）+ 11.6 已登记的 origin/main public-api/clippy 两 job 红——推送后需 CI 全绿方可进入 RELEASE_READY 判定。
2. 回滚能力四要素已验证（恢复时间 / 状态兼容 / 旧版本可用性 / 无双实现无丢日志），11.8 汇总 P5 时可直接引用本报告 §1–§5。
3. R3：RELEASE_READY 前确认"未来 schema 升级的回滚策略"写入发布说明（当前拒绝型门禁是安全默认）。
4. 磁盘：11.1 的 all-features test 重跑仍待 ≥120G 独占窗口（沿用 11.1 建议 `CARGO_INCREMENTAL=0`）。

## 8. 门禁判定

**11.7 可以勾选。** 依据（对照任务原文四要素，全部有真实执行证据）：

1. **灰度演练已执行**：5 个特性组合实跑（S6–S10），"部分启用"行为符合预期——lib 全组合可编译、缺失能力精确报错不 panic；并如实登记了灰度暴露的 2 个既有测试门控缺陷（F1/F2，新旧版本皆有、不影响 lib）。
2. **恢复时间已记录**：检出 1s、旧版本编译 210s、状态面确认 248s（快速判定 ≈7.7 分钟）、全量确认 1305s（≈29.5 分钟），逐条见 timings.tsv。
3. **状态兼容已验证**：同版本跨二进制静默兼容可读；跨版本 fail-loud 拒绝且日志行完整保留（拒绝型，无迁移无静默兼容——如实记录），测试在新旧两版代码下均实跑。
4. **旧版本可用性已验证**：编译 0 error；状态 crate 1313/1313；workspace 5542 pass，11 个失败全部为上一 commit 自身的既有 druid-admin e2e 失败（11.1 已登记），按任务口径不算回滚演练失败。
5. **无双实现、无事务日志丢失**：回滚增量 0 字节、durable 实现唯一、schema 拒绝型门禁 + 行完整性断言 + WAL/fsync/折叠校验三重证据。

遗留告警（不阻塞本门禁，移交 11.8）：R1（F1/F2 推送后 CI 必红，需门控修复）、R2（冷缓存 RTO 未演练）、R4（druid-admin 既有 e2e 红需整改项）。

## 9. 产物清单（本报告独占）

- 本报告：`docs/verification/migration-completion-20261102/rollback-drill-11.7.md`
- 状态兼容测试（新建）：`crates/druid-rdbc/tests/rollback_state_compat_test.rs`
- 原始日志与交接 DB（20KB，含 schema_version=1 与 6+4 事件行，可复检）：`.agent-tmp/rollback_117/`（timings.tsv、commits.txt、disk_before/after.txt、compat_test_main.log、old_check_workspace.log、old_test_rdbc.log、old_test_workspace.log、gray_g1…g5_*.log、worktree_add/remove.log、rollback_delta_code.txt、handoff_current_to_prev.db）
- 已清理：`D:/cargo-target/rollback-drill-117-wt`（worktree）、`D:/cargo-target/gate-117`（target，释放 ~64G）；主工作区源码零修改（`git status` 中既有改动均属其他 workstream，本演练未触碰）
