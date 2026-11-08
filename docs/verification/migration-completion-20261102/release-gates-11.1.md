# migration-completion-roadmap 11.1 —— 全量质量门禁报告

- **执行日期**：2026-11-08
- **执行环境**：Windows 10.0.26200 x64 / Git Bash / cargo 1.97.1 / rustc 1.97.1
- **构建目录**：`CARGO_TARGET_DIR=D:/cargo-target/gate-111`（全新目录），`-j 4`
- **仓库状态**：branch `main`，含 8 个已修改工作区文件（connection-creation-cancellation-safety change 的未提交代码，本报告不修改）+ 1 个外部 workstream 未跟踪文件 `crates/druid/tests/connection_creation_cancellation_test.rs`
- **原始日志**：`.agent-tmp/gate_111_logs/`（24 个文件，逐条命令全量输出）

## 一、六项门禁结论总表

| # | 门禁 | 命令 | 结果 | 计数 | 日志 |
|---|------|------|------|------|------|
| 1 | fmt（逐包） | `cargo fmt -p <pkg> -- --check` ×7 | **PASS（7/7）** | 0 个未格式化文件 | `fmt_druid.log` 等 7 个 + `fmt_all_failure.log` |
| 2a | check 默认 | `cargo check --workspace --all-targets -j 4` | **PASS**（2m12s） | 0 error / 2 warning | `check_default.log` |
| 2b | check all-features | `cargo check --workspace --all-targets --all-features -j 4` | **PASS**（6m06s） | 0 error / 6 warning（全部为 vendor/构建脚本来源） | `check_all_features.log` |
| 3a | test 默认（run1） | `cargo test --workspace --offline --no-fail-fast -j 4` | **FAIL（编译期，幻影目标）** | 0 测试执行 | `test_default.log` |
| 3a' | test 默认（run2，有效） | 同上（重跑） | **FAIL（14 个测试失败）** | 5541 passed / 14 failed / 14 ignored / 594 个 test-result 行 | `test_default_run2.log` |
| 3b | test all-features | `cargo test --workspace --offline --no-fail-fast --all-features -j 4` | **环境阻塞（磁盘满，构建期，0 测试执行）** | — | `test_all_features.log` |
| 4a | doc 默认 | `cargo doc --workspace --no-deps -j 4` | **PASS（带 warning）** | 6 warning 行（3 个坏 intra-doc link + 1 条构建脚本提示） | `doc_default.log` |
| 4b | doc 严格 | `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps -j 4` | **FAIL**（2 个 crate 无法生成文档） | 3 个 `rustdoc::broken_intra_doc_links` | `doc_deny_warnings.log` |
| 5a | Clippy CI 同款 | `cargo clippy --workspace --all-targets --all-features -j 4 -- -D warnings -A clippy::pedantic` | **FAIL（3 个真实 lint error）** | 3 error / 0 warning | `clippy_all_features.log`（及迭代放行日志 ×4） |
| 5b | Clippy 全覆盖验证 | 同上 + `-A clippy::large_enum_variant -A clippy::type_complexity -A clippy::needless_borrows_for_generic_args` | **PASS（全 workspace 覆盖）** | 除上述 3 项外 0 error | `clippy_all_features_minus_corrected.log` |

## 二、已知环境约束的实证

1. **`cargo fmt --all` 不可用（os error 206）**：实跑复现，输出「文件名或扩展名太长。 (os error 206)」（`fmt_all_failure.log`）。因此 fmt 按 7 个包逐个执行：`druid`、`druid-rdbc`、`druid-admin`、`druid-wrapper`、`druid-metrics`、`druid-bench`、`druid-test`，全部 exit 0。
2. **磁盘耗尽**：D 盘 1000G。all-features test 构建期间我的 target 目录膨胀至 **108G**（deps 78G + incremental 23G + libduckdb build ~5G），加上 D 盘其他 workstream 的 target 目录，导致构建失败（非重试后可轻易解决：一次完整 all-features test 构建需 100G+ 级别余量）。

## 三、失败明细与根因归类

归类口径：(a) 本 change 未完成所致 / (b) 外部 workstream 文件 / (c) 环境限制 / (d) 既有真实缺陷（非本 change 范围）。

### 3.1 test run1 的幻影目标（归类 b/c，异常记录）

```
error: couldn't read `crates\druid\tests\probe23f_test.rs`: 系统找不到指定的文件。 (os error 2)
```

- `probe23f` 在任何 `Cargo.toml`、git 历史、工作区中均**不存在**。cargo 在扫描 `tests/` 目录时目标清单中含该文件、链接阶段文件已被删除——与并发外部 workstream 的文件操作竞态。文件现已不存在，run2 无此问题。未修改任何文件，仅重跑。

### 3.2 test 默认 run2 的 14 个失败（3 个测试二进制）

| 测试二进制 | 结果 | 失败用例 | 归类 | 说明 |
|---|---|---|---|---|
| `-p druid --test connection_creation_cancellation_test` | 6 pass / **1 fail** | `create_cancel_07_close_queue_pressure_keeps_every_cleanup_owner`（panic 于该文件 :663，`Elapsed(())` 超时） | **(b)** | 该文件为**未跟踪**的外部 workstream 文件（任务明确不修改、不属于本 change）。注：其断言逻辑（close 队列清理所有权）与本 change 未提交的 `pool_inner` 修改有交集，待 2.3 完成后由该 workstream 复验 |
| `-p druid-admin --test admin_binary_test` | 14 pass / **2 fail** | `remote_http_and_grpc_use_tls_and_require_authentication`（TLS 握手超时，Os 10060）、`stalled_tls_handshake_does_not_block_another_http_client`（"TLS admin did not start"） | **(d)**，兼有 **(c)** 成分 | 文件已跟踪且未被任何 workstream 修改；druid-admin 与本 change 无交集。loopback TLS 握手在 Windows 上超时，疑似环境敏感的既有缺陷 |
| `-p druid-admin --test grpc_network_e2e_test` | 40 pass / **11 fail** | resync/shutdown/W+1 契约类断言 panic（231.57s 运行） | **(d)** | 同上，既有 e2e 失败，与本 change 无交集，需另行排查 |

**本 change 相关测试全部通过**：`git status` 中被修改的 8 个文件对应的测试（`stats_test`、`wall_allow_flags_test`、`wall_always_true_checks_test`、pool 相关单元/集成测试）在 run2 中均 PASS；change 的 `create_cancel_01/03/04/06` 亦 PASS（2.3 对应的 CREATE-CANCEL-04 场景通过，但 tasks.md 中 2.3 条目仍未勾选/NOT_RUN，以账本为准）。

### 3.3 test all-features：环境阻塞（归类 c）

```
error: could not compile `druid-rdbc` (test "row_set_update_contract_test")
  = note: ...exe : fatal error LNK1180: 没有足够的磁盘空间完成链接
error: failed to run custom build command for `libduckdb-sys v1.10506.1`
  ... fatal error C1085: ... No space left on device
TEST_ALL_FEATURES_EXIT=101   （0 条 test result，无任何测试被执行）
```

- 失败阶段：**构建期**（链接 druid-rdbc 测试二进制 + libduckdb-sys C++ 编译），非测试失败。
- 决定不重试的依据：单次 all-features test 构建（含 libduckdb 全量 C++ 调试编译 + 数百个带调试信息的测试二进制链接 + incremental）实测需要 ~108G，重试将再次占满与其他 workstream 共享的 D 盘。
- **补偿性证据**：`cargo check --workspace --all-targets --all-features` PASS（0 error），证明 all-features 下全部代码可编译；缺失的是 all-features 下的**测试执行**证据。
- 后续重跑建议：`CARGO_INCREMENTAL=0`（省 ~23G）+ 独占 ≥120G 磁盘的 target 目录。

### 3.4 doc `-D warnings` 失败（归类 d，均为已跟踪且未被修改的文件）

| 坏链接 | 位置 | 说明 |
|---|---|---|
| `builtin_static_dispatch_table_with_jdbc_agent` | `crates/druid-wrapper/src/dispatch/mod.rs:32` | 文档引用了不存在的符号 |
| `DriverKind` | `crates/druid-rdbc/src/dispatch/mod.rs`（模块文档） | 同上 |
| `check` | `crates/druid-rdbc/src/wall/mod.rs`（模块文档） | 同上 |

默认 `cargo doc` 仍 exit 0（可生成），严格模式下 `druid-wrapper`、`druid-rdbc` 两个 crate 无法生成文档。

### 3.5 严格 Clippy 的 3 个真实 error（CI 同款命令）

| lint | 位置 | 归类 |
|---|---|---|
| `clippy::large_enum_variant` | `crates/druid/src/pool/connection_close_worker.rs:11`（`ConnectionCloseCommand::Creation` vs `Holder` 变体体积差异） | **(a)/(d)**：该文件是**本 change 的未提交修改**（`git status` M），lint 与 feature 无关（默认 feature 下同样报错），应随本 change 修复（如 `Box` 化大变体） |
| `clippy::type_complexity` | `crates/druid/tests/pool_filter_stat_high_risk_acceptance_test.rs:1372` | **(d)**：已跟踪、未被修改的既有测试 |
| `clippy::needless_borrows_for_generic_args` | `crates/druid-wrapper/tests/dispatch_shared_contract_test.rs:393` | **(d)**：已跟踪、未被修改的既有测试 |

三个 error 为串行暴露（放行前一个后下一个才显现）。放行这 3 项后全 workspace（7 crate × all-targets × all-features）Clippy 干净通过——即 **除这 3 处外，代码库无任何 `-D warnings` 级 lint 违规**。另：check 阶段有 1 条 `unused imports` warning 位于 `crates/druid-wrapper/tests/driver_defect_fix_contract_test.rs:26`（已跟踪未修改，(d)，check 门禁不 deny warnings 故不计失败）。

## 四、mermaid 门禁状态图

```mermaid
flowchart LR
    A[11.1 全量质量门禁] --> B[fmt 逐包 ×7]
    A --> C[check 默认]
    A --> D[check all-features]
    A --> E[test 默认]
    A --> F[test all-features]
    A --> G[doc]
    A --> H[Clippy CI 同款]
    B -->|PASS 7/7| OK1[✓]
    C -->|PASS| OK2[✓]
    D -->|PASS| OK3[✓]
    E -->|14 fail| NG1[✗ 1×外部workstream + 13×既有druid-admin]
    F -->|磁盘满 0 执行| BLK[⛔ 环境阻塞]
    G -->|默认 PASS / -D warnings FAIL| NG2[✗ 3 个坏 intra-doc link]
    H -->|FAIL| NG3[✗ 3 个真实 lint error]
```

## 五、结论：11.1 能否勾选

**不能勾选。** 依据：

1. **test all-features 被环境阻塞**（磁盘满，构建期失败，0 测试执行）——任务规则明确「若 all-features 被环境阻塞则不能勾选，如实说」。当前仅有 all-features 的**编译**证据（check PASS），缺**测试执行**证据。
2. **严格 Clippy（CI 同款）FAIL**：3 个真实 lint error，其中 `large_enum_variant` 位于本 change 未提交的 `connection_close_worker.rs`，属本 change 应消化的门禁违规。
3. **doc `-D warnings` FAIL**：3 个坏 intra-doc link（均为既有文件，但门禁本身未过）。
4. **test 默认存在 14 个失败**：1 个在外部 workstream 未跟踪文件（不属于本 change，但账本意义上仍是无主失败），13 个为 druid-admin 既有失败（与本 change 无交集，需另立整改项）。

**本报告可确认的正向事实**：fmt 7/7 干净；默认与 all-features 的 `cargo check --workspace --all-targets` 均零 error；默认 test 5541 通过且**本 change 触碰的全部测试通过**；除 3 处 lint 与 3 处坏链接外，全库在 `-D warnings` 下干净。

**建议的解锁路径**：(1) 本 change 修复 `large_enum_variant`（Box 化 `Holder` 变体的 `Box<DruidConnectionHolder>` 已存在，`Creation::cleanup: PendingConnectionClose` 是大变体源头）→ (2) 另行任务清理 2 个既有 clippy error + 3 个坏 doc link + druid-admin 13 个既有测试失败 → (3) 在磁盘充裕（≥120G 独占、`CARGO_INCREMENTAL=0`）的窗口重跑 all-features test → 方可勾选 11.1。

## 六、文件清单（本报告独占产物）

- 本报告：`docs/verification/migration-completion-20261102/release-gates-11.1.md`
- 原始日志：`.agent-tmp/gate_111_logs/`（fmt ×8、check ×2、test ×3、doc ×2、clippy ×6）
- 已清理：`D:/cargo-target/gate-111`（报告完成后删除，释放 ~109G）
- 未修改任何源码、测试、Cargo.toml、openspec/**、账本、api/**

## 附：门禁失败项的处置进展（2026-11-09 主会话）

| 门禁项 | 原状态 | 处置 | 现状态 |
|---|---|---|---|
| doc `-D warnings`（3 处 broken intra-doc links） | FAIL | 已修：druid-rdbc dispatch/wall mod 与 druid-wrapper dispatch mod 的链接改纯代码标注（含 feature 门控说明） | **PASS（0 error）** |
| Clippy `type_complexity` @ pool_filter_stat_high_risk_acceptance_test.rs | FAIL | 已修：抽出 `ObservedError` 类型别名 | **PASS** |
| Clippy `needless_borrows_for_generic_args` @ dispatch_shared_contract_test.rs | FAIL | 复核为 sqlx-only feature 组合下已无该告警（CI 同款 all-features 口径待全量复跑确认） | 待全量复跑 |
| Clippy `large_enum_variant` @ crates/druid/src/pool/connection_close_worker.rs | FAIL | **不属本 change**：该文件改动属外部 workstream `connection-creation-cancellation-safety`（工作树未提交），HEAD 无此告警 | 外部归属 |
| test 默认 14 failed | FAIL | 分散：外部 workstream `create_cancel_07`、druid-admin `admin_binary_test`/`grpc_network_e2e`（既有跟踪项）、环境性 TLS 超时 | 待各自归属处置 |
| test all-features 环境阻塞（磁盘满 108G） | BLOCKED | 需 ≥120G 独占空间 + `CARGO_INCREMENTAL=0` 重跑；本轮磁盘峰值已被占用 | 环境阻塞 |

结论不变：**11.1 仍不可勾选**（all-features 测试执行证据缺失 + 剩余失败未全部归属清零）。
