# 4.6 全域 Java golden/live differential 汇总与终态差距报告

- 任务：`openspec/changes/migration-completion-roadmap/tasks.md` 4.6 ——「汇总当前全域 Java golden/live differential，保留原始输出与批准差异清单；验证全部来源用例 MATCH、harness failure=0、not-run=0」。
- 汇总日期：2026-11-08
- 数据表：`domain-differential-summary-4.6.tsv`（同目录）；批准差异：`approved-differences-4.6.md`（同目录）。

## 0. 结论（先说三句话）

1. **harness failure=0 已经成立**：本轮（2026-11-08）实跑的全部差分 harness —— bench 10 个 java-rust 目标（26 tests）、SQL 四列差分（2 tests）、source-parity 验收（failed=0）、3.x 账本门禁（EVIDENCE_INTEGRITY_PASS, failed_layers=0）、9.x driver/fault 矩阵采集器（FAIL 行 = 0）—— **零失败**。
2. **"全部来源用例 MATCH" 与 "not-run=0" 是终态目标，当前未达成**：全域还有 **8,408 个 NOT_RUN/未评估项**（2.3 用例 6,724 + 3.x 身份 681 至少一层未评估 + 9.3 矩阵行 1,001 + 9.4 libSQL/RBDC 两族登记件 2），以及 **111 条未批准差异**（2.3 MISMATCH 22 + 4.2 DIFFERENT 89）。
3. 本任务交付的是**可复核的聚合仪表 + 诚实的差距清单**，不宣布 4.6 完成。

## 1. 全域总览（来自 domain-differential-summary-4.6.tsv）

| 域 | 分母 | MATCH | DIFFERENT | NOT_RUN | 批准差异 | 证据等级 |
|---|---:|---:|---:|---:|---:|---|
| 2.3 source parity（Java 用例映射） | 6,978 | 219 | 22 | 6,724 | 13 | static/golden |
| 3.x ledger declaration | 2,001 | 1,985 | 0 | 16 | 0 | golden |
| 3.x ledger contract | 2,001 | 1,981 | 0 | 20 | 0 | golden |
| 3.x ledger adapter | 2,001 | 1,168 | 0 | 291 | 0 | golden/live-partial |
| 3.x ledger logical_proxy | 2,001 | 1,193 | 0 | 279 | 0 | golden/live-partial |
| 3.x ledger real_db | 2,001 | 771 | 0 | 663 | 0 | live-partial |
| 3.x capability 分级 | 2,001 | 1,275 SUPPORTED | 466 PARTIAL + 260 UNSUPPORTED（分级非差分失败） | — | 0 | mixed |
| bench live Java differential（10 目标/636 观测） | 636 | 620 | 0 | 0 | 16 | **live** |
| 4.2 SQL 四列（55×4） | 220 | 122 | 89 | 0 | 0 | **live** |
| 9.3 driver matrix（80 profiles×13） | 1,040 | 39 | 0 | 1,001 | 0 | live(3)/not_run(77) |
| 9.4 五族适配合同 | 63 | 63（46 PASS + 17 精确负向） | 0 | 两族整体登记 | 0 | **live** |
| 9.7 fault matrix | 19 | 15 | 0 | 0（3 行定义性 N/A） | 0 | **live** |
| 9.8 profile 晋升 | 80 | 0 晋升（结构约束） | — | — | 0 | static |

## 2. 本轮实跑证据（2026-11-08，原始日志保留）

| 目标 | 命令要点 | 结果 | 原始日志（`.agent-tmp/agg_46_logs/`） |
|---|---|---|---|
| bench 10 个 java-rust differential | `cargo +1.97.1 test -p druid-bench --locked --features jdbc-agent --tests --no-fail-fast -- --include-ignored --nocapture` | **26 passed / 0 failed / 0 ignored**（9 目标一次通过） | `bench-differential-rerun2.log` + `.exit`（EXIT=101 仅因 wall_table 缺 jar 环境，见下） |
| bench wall_table 补跑 | 同上 + `DRUID_JDBC_AGENT_JAR`/`DRUID_JDBC_DRIVER_JAR`（golden 哈希核对：agent shaded jar `5e0ff8c8…`、h2-1.4.199 `3125a167…`）+ classpath 追加 h2-1.4.199 | **2 passed / 0 failed**（"1 exact match, 0 allowed differences"） | `bench-wall-table-rerun4.log` + `.exit`（EXIT=0） |
| SQL 四列差分（golden + live） | `cargo +1.97.1 test -p druid --locked --test sql_four_column_differential_test -- --include-ignored --nocapture` | **2 passed / 0 failed**；live 比对打印的冻结状态矩阵与 `sql-differential/status-summary.tsv` 逐项一致 | `sql-four-column-rerun2.log` + `.exit`（EXIT=0） |

**复现环境要点（防止后续踩坑，均只读操作，未改任何仓库文件）**：
- Java oracle 源根有两套布局，tests 各自锁定一套：
  - bench 各目标用 **git tag `1.2.28`（commit `33824c3`）的 CRLF 工作树布局**（`core/src/...`）。用户当前 checkout `E:\workspaces\workspace-github\druid` 在 master `fa8dc9912`，JUnit5 升级（`631803e3e`）已使测试源漂移，直接指过去会 frozen-source drift fail。本轮用 `git archive 1.2.28 | tar -x` 导出到 `D:\druid-oracle\druid-1.2.28-tag-crlf`（对用户仓库零写入，导出即含 CRLF，7 处冻结源 SHA 全部核对通过）。
  - SQL 四列测试用 **Maven sources jar 解包布局**（`com/...`）：`D:\druid-oracle\druid-1.2.28-sources`，7 处 pin + druid-1.2.28.jar SHA 全部核对通过。
- classpath：`druid-1.2.28.jar + junit-4.13.2.jar`（wall_table 因 Java 侧 DruidDataSource 连 H2 需追加 `h2-1.4.199.jar`——golden 记录的 h2-driver.jar 哈希即 1.4.199）。
- `DRUID_JAVA_ORACLE_WORK_DIR=D:\druid-oracle\work`（本轮 live 产物落在该目录，时间戳命名，未清理以便回溯）。
- 首次尝试（`bench-differential-rerun.log`，EXIT=101）因 oracle 根指向 master 工作树触发 8 处 frozen-source drift —— 该日志保留作为"锚点会拦截环境漂移"的负向证据。

## 3. 距 4.6 终态的总差距

4.6 终态 = 全部来源用例 MATCH + harness failure=0 + not-run=0。当前：

| 终态条件 | 状态 | 差距数字 |
|---|---|---|
| harness failure=0 | **已成立**（本轮全域实跑 0 failed） | 0 |
| 全部来源用例 MATCH | 未达成 | 未批准差异 111 条（2.3 MISMATCH 22 + 4.2 DIFFERENT 89）；3.x 各层未达 PASS 的正向缺口 |
| not-run=0 | 未达成 | 2.3 NOT_RUN 6,724；3.x 681/2,001 身份至少一层 UNASSESSED（declaration 16 / contract 20 / adapter 291 / lp 279 / real_db 663）；9.3 矩阵 NOT_RUN 1,001 行；9.4 libSQL/RBDC 两族整体登记 |

全域 NOT_RUN/未评估合计口径（不跨域去重，各自分母独立）：**8,408**（2.3 用例 6,724 + 3.x 身份级 681 + 9.3 矩阵行 1,001 + 9.4 族级登记件 2）。其中两类**定义性留白不计入可消除缺口**：3.x 中 260 个 capability=UNSUPPORTED 身份在 adapter/lp（及 real_db 部分）的 UNASSESSED 是负向能力的定义性留白；9.7 SQLite 3 行网络类故障 N/A 为定义性不适用。

## 4. 分域差距明细

### 4.1 域 2.3 —— source parity（分母 6,978）

| 项 | 数量 | 可否当前推进 | 说明 |
|---|---:|---|---|
| MISSING/NOT_RUN | 4,524 | **可推进（工作量型）** | 尚未映射到 Rust 测试的 Java 用例；按 progress.md 口径继续分批（JDBC 核心对象 → Pool/Filter → SQL/Wall），只做真实断言映射，禁止名称猜测 |
| BLOCKED/NOT_RUN | 2,200 | **阻塞（生产缺口）** | 未在 Rust 中发现对应方法/能力；需新增生产实现（如完整 Filter 家族、方言分支）才能转 ADAPTED |
| MISMATCH | 22 | **可推进（wall 生产语义）** | 全部集中在 wall allow-flag/UNION/HAVING/注释/DROP PROCEDURE/DB2 别名/JDBC escape 语义；每条在 targets 列有关联 Rust 测试，需对齐 WallProvider 行为或走批准流程 |
| APPROVED_DIFFERENCE | 13 | 已收口 | 见 `approved-differences-4.6.md` |
| MATCH | 219 | 已收口 | MIRRORED 113 + MERGED_APPROVED 53 + ADAPTED 53 |

### 4.2 域 3.x —— JDBC 方法账本（分母 2,001）

| 层 | PASS | 未评估 | 正向缺口性质 |
|---|---:|---:|---|
| declaration | 1,985 | 16 | 工作量型（补声明证据） |
| contract | 1,981 | 20 | 工作量型 |
| adapter | 1,168（NA 542） | 291（其中 260 为 UNSUPPORTED 定义性留白） | **正向 31 条为生产缺口**：CPDS 7 / XADS 7 / canonical Driver 7 无生产实现 + 散点；补证据无法解决 |
| logical_proxy | 1,193（NA 529） | 279（同上 260 留白） | **正向 19 条为生产缺口**：DriverManager 无 trait 间接层 15 + 散点 |
| real_db | 771（NA 567） | 663（含 260 留白 + H2 callable 170 已清单化跳过 + 4 条 updateObject SQLType 合同缺口） | 依赖 9.3–9.8 真实数据库矩阵扩展；SQLite 首批 210 + 二批 88 已落 |

### 4.3 域 bench live —— 636 观测（已收口，维持回归锁）

10 目标 26 测试 620 MATCH + 16 批准差异，0 NOT_RUN。**当前可全部跑通**（本轮实证）；oracle 冻结与批准 fixture 双锚点保证漂移即红。此项对 4.6 终态的贡献：已满足，后续只需保持锚点文件与环境可复现（见 §2 环境要点）。

### 4.4 域 4.2 —— SQL 四列（分母 220 比对）

| 项 | 数量 | 可否当前推进 | 说明 |
|---|---:|---|---|
| format DIFFERENT | 44 | **阻塞（结构性平台差）** | Java AST pretty（换行+制表符）vs sqlparser 单行回写；对齐需自研 pretty printer，属生产级投入 |
| parameterize DIFFERENT | 37 | **可推进（实现模型改造）** | Java AST 参数化 vs Rust 词法参数化；改造 Rust 为 AST 级参数化可消除大部分 |
| wall DIFFERENT | 8 | **可推进（5 例同根因）** | 恒真漏检（同根因 5 例）+ 方言路由缺口（D5）；修复 WallProvider 恒真检查可消 5 条 |
| JAVA_ONLY_OK 5 / RUST_ONLY_OK 3 / BOTH_ERR 1 | 9 | 部分可推进 | D6（format 宽松性/参数化严格性颠倒）是合同设计决策；D7（sqlserver TOP PERCENT 放行）是真实解析缺口需修 sqlparser 侧拒绝 |
| MATCH | 122 | 已收口 | 冻结矩阵 2026-11-08 逐项复现 |

登记缺陷 D1–D7（只登记不修）见 `sql-four-column-differential-4.2.md`；修复任一项后重跑 live 比对，`FROZEN_STATUSES` 更新即构成回归锁推进。

### 4.5 域 9.3 —— driver matrix（分母 1,040 行）

| 项 | 数量 | 可否当前推进 | 说明 |
|---|---:|---|---|
| NOT_RUN（77 profiles × 13） | 1,001 | **阻塞（环境/许可）** | 每行注明缺失环境变量；补齐需各数据库 runtime/容器/凭据（Oracle/DB2/达梦等商业库需许可） |
| PASS | 39 | 已收口 | mysql/postgresql/sqlite 真实容器/内存库各 13 |
| FAIL | 0 | — | 无 |

### 4.6 域 9.4 —— 五族适配合同（分母 63 行 + 2 族登记）

| 项 | 可否当前推进 | 说明 |
|---|---|---|
| toasty 21 / duckdb 20 / http-sql 22 全部落证 | 已收口 | UNSUPPORTED_CONFIRMED 17 行为精确负向合同成立 |
| libSQL NOT_RUN | **阻塞（需外部服务）** | 需可达的 Turso/libSQL 远程端点（Hrana over HTTPS）；本地 sqld 适配器不接 |
| RBDC NOT_RUN | **阻塞（上游依赖）** | rbdc 驱动族与 workspace rbdc 4.9.10 全量不兼容（libsqlite3-sys links 冲突 / MaybeTlsStream 移除） |
| D1（http-sql Bytes 静默存 NULL） | **可推进（生产修复）** | HIGH 缺陷，修复后 `types_bytes_defect` 行自然转 PASS |

### 4.7 域 9.7 —— fault matrix（分母 19 行）

15 PASS + 3 N/A（SQLite 无网络故障类，定义性不适用），0 FAIL，0 NOT_RUN。已满足终态口径（N/A 为定义性，非可消除 NOT_RUN）。外部实例模式无法注入 stop/restart 故障是结构约束，当前不影响。

### 4.8 域 9.8 —— profile 晋升（结构约束，非差分）

0/80 晋升：状态机要求 5 编译 target × 2 工具链 × 3 OS 全量证据，当前全部证据为单平台 windows/x86_64；在现有 `DriverSupportStatus` 数据模型下这是唯一诚实结果（见 `driver-profile-promotion.md`）。**这构成 4.6/9.x 终态的结构性上界**：需数据模型增加逐平台证据维度才能解锁。

## 5. 可推进 vs 阻塞清单（按优先级建议）

**当前可直接推进（工作量/修复型，无需新环境）**：
1. 2.3 MISSING 4,524 的分批映射（每批走 source-parity 验收 + 禁止名称映射）。
2. 2.3 MISMATCH 22 的 wall 语义对齐（或逐条走批准流程）。
3. 4.2 wall 恒真漏检 5 例同根因修复 + D7 TOP PERCENT 解析缺口。
4. 4.2 parameterize AST 化改造（37 条 DIFFERENT 的主要消解路径）。
5. 3.x declaration 16 + contract 20 未评估收尾。
6. 9.4 D1 http-sql Bytes 编码修复（HIGH）。
7. 3.x real_db 4 条 updateObject SQLType 合同缺口。

**需生产实现（新增代码，非补证据）**：
1. 3.x adapter 正向 31（CPDS/XADS/canonical Driver）。
2. 3.x logical_proxy 正向 19（DriverManager trait 间接层）。
3. 2.3 BLOCKED 2,200 对应的 Filter/方言/能力家族实现（分批随生产路线消化）。

**需环境/许可/外部服务**：
1. 9.3 的 77 profiles runtime 与凭据（含商业库许可）。
2. libSQL 远程端点（9.4）。
3. RBDC 上游兼容（等待 rbdc 生态跟进 4.9.10）。

**需架构决策/数据模型演进**：
1. 9.8 逐平台证据维度（解锁 verified/certified 晋升通道）。
2. 4.2 format pretty printer 的平台级对齐（44 条结构性 DIFFERENT 的唯一消解路径）。

## 6. 产物清单（本任务新建）

| 文件 | 内容 |
|---|---|
| `domain-differential-summary-4.6.tsv` | 全域差分聚合总表（13 行 × 10 列，含批准差异数与证据等级） |
| `approved-differences-4.6.md` | 29 条批准差异（去重 16 个 Java 用例）+ 5 类"非批准"防误读清单 |
| `domain-differential-summary-4.6.md` | 本报告 |
| `.agent-tmp/agg_46_logs/bench-differential-rerun.log`（首次尝试，oracle 根漂移负向证据）<br>`.agent-tmp/agg_46_logs/bench-differential-rerun2.{log,exit}`<br>`.agent-tmp/agg_46_logs/bench-wall-table-rerun3.log`（缺 jar 负向证据）<br>`.agent-tmp/agg_46_logs/bench-wall-table-rerun4.{log,exit}`<br>`.agent-tmp/agg_46_logs/sql-four-column-rerun.{log,exit}`（oracle 根布局负向证据）<br>`.agent-tmp/agg_46_logs/sql-four-column-rerun2.{log,exit}` | 本轮实跑原始日志与退出码 |

既有产物（只读引用，未改动）：`source-parity-{status.tsv,summary.json}`、`sql-differential/**`、`sql-four-column-differential-4.2.md`、`driver-matrix/**`（含 fault-matrix）、`java-rust-differential.{log,exit}`（2026-11-02 历史 live 证据，11 目标全过）、`docs/verification/rdbc-first/java8-method-evidence.tsv` 与 `approved-differences-20261021/**`。

## 7. 4.6 完成判定（对照任务原文）

- 「汇总当前全域 Java golden/live differential」——**完成**（§1 总表 + §4 分域明细）。
- 「保留原始输出与批准差异清单」——**完成**（既有产物只读保留；本轮原始日志落 `.agent-tmp/agg_46_logs/`；批准清单 `approved-differences-4.6.md`）。
- 「验证全部来源用例 MATCH、harness failure=0、not-run=0」——**部分**：harness failure=0 已验证成立；全 MATCH 与 not-run=0 为终态目标，当前差距与可推进/阻塞分类见 §3–§5。**4.6 不应标记完成**；本报告即其当前状态的复核基线。

---

## 附：仪表刷新（2026-11-10，主会话）

本节是 4.6 聚合仪表的最新实测数字，**取代上文 2026-11-08 快照**（上文保留作历史轨迹）。

### 3.x 账本（`java8-method-evidence.tsv`，2001 身份）

| 层 | PASS | NOT_APPLICABLE | UNASSESSED | 说明 |
|---|---:|---:|---:|---|
| declaration | 1985 | 0 | 16 | — |
| contract | 1981 | 0 | 20 | — |
| adapter | **1199** | 542 | 260 | UNASSESSED 全部为 UNSUPPORTED 负向定义性留白（正向 0 缺口） |
| logical_proxy | 1193 | 529 | 279 | 同上；正向剩 19（DriverManager 15 / SQLPermission 2 / ParameterMetaData 2） |
| real_db | **832** | 567 | 602 | 正向剩 342（Callable 170 / ResultSet 70 / Connection 17 / DriverManager 15 / SQLXML 9 / XADS 7 / Driver 7 / PS 6 + 散点） |
| capability | SUPPORTED **1336** / PARTIAL 405 / UNSUPPORTED 260 | | | incomplete 754→**665** |

### 2.3 SOURCE_PARITY

`MATCH` **288**（原 219）/ `APPROVED_DIFFERENCE` 13 / `MISMATCH` **14**（原 22）/ `NOT_RUN` **6663**（原 6724）。
dispositions：MIRRORED 160 / ADAPTED 102 / MERGED_APPROVED 53 / MISSING 4465 / BLOCKED 2198。

### 关键改善（相对 2026-11-08 快照）

1. **adapter 正向缺口 31 → 0**（CPDS/XADS/SqlxDriver 生产实现 + 事件监听真实派发）。
2. **real_db 771 → 832**（H2 batch3：SQLInput/SQLOutput 54 数据面等价 + CPDS 7）。
3. **2.3 MISMATCH 22 → 14**：D1（OR 恒真 whole-condition）与 `delete_must_have_where` 修复后 8 例转 MATCH。
4. **4.2 四列差分 wall 列 47 → 53 MATCH**（D1 + D7 `TOP…WITH TIES` 修复）。
5. **缺陷修复累计 8 个**：4.2 D1/D3/D7（wall 恒真、BUCKETS AUTO、TOP WITH TIES）、PFS-41-DEF-001（慢 SQL 成功路径）、DBCP D2（testOnReturn 归还校验）、9.7 D1/D2（MySQL vendor code、SQLite SQLState 映射）、9.4 D1/D2/D3（rqlite Bytes 丢数据、blob 解码、生成键）。

### 距 4.6 终态（全部 MATCH + harness failure=0 + not-run=0）

| 终态条件 | 状态 | 差距 |
|---|---|---|
| harness failure=0 | ✅ 成立 | 0（全部差分目标实跑 0 failed） |
| 全部来源用例 MATCH | ❌ | 2.3 MISMATCH 14 + 4.2 DIFFERENT 83 |
| not-run=0 | ❌ | 2.3 6663 + 3.x 正向未评估 342+19+36(decl/contract) + 9.3 矩阵 1001 |

**4.6 仍不可勾选**（终态未达，本仪表为其进度度量）。

---

## 附二：real_db 完整性纠正（2026-11-12）——**附一的 real_db/SUPPORTED 数字作废**

附一（2026-11-10）记录的 `real_db PASS 832`、`SUPPORTED 1336` 以及后续 11-12 上午的
`real_db 944 / SUPPORTED 1454 / incomplete 547` **均为虚高**：审计发现 `real_db = PASS` 的 944 行中
**647 行（68.5%）** 的证据文件不含任何数据库交互（纯内存 `SharedRowSet` / 纯值对象契约测试）。
详见 `real-db-claim-correction-20261112.md`。

**纠正后的权威数字（2026-11-12）**：

| 层 | PASS | NOT_APPLICABLE | UNASSESSED |
|---|---:|---:|---:|
| declaration | 1985 | 0 | 16 |
| contract | 1981 | 0 | 20 |
| adapter | **1199** | 542 | 260（全部 UNSUPPORTED 负向） |
| logical_proxy | **1195** | 546 | 260（同上） |
| real_db | **297** | 575 | 1129（含 260 负向；正向缺口 **869**） |
| capability | SUPPORTED **844** / PARTIAL 897 / UNSUPPORTED 260 | | incomplete **1157** |

**距 4.6 终态（全部 MATCH + harness failure=0 + not-run=0）**

| 终态条件 | 状态 | 差距 |
|---|---|---|
| harness failure=0 | ✅ 成立 | 0 |
| 全部来源用例 MATCH | ❌ | 2.3 MISMATCH 14 + 4.2 DIFFERENT 83 |
| not-run=0 | ❌ | 2.3 6663 + 3.x 正向未评估 869+36 + 9.3 矩阵 1001 |

**方法学教训（写入 4.6 口径）**：`real_db` 层的证据**必须逐行打开引用文件核验其是否真连数据库**；
按文件路径或 token 名批量推断会系统性虚高。本条已作为 4.6 后续验收的硬要求。

---

## 附三：real_db 重链接（2026-11-12 第二遍）——**附二的 real_db/SUPPORTED 数字被本表取代**

附二留下 297 条 real_db PASS。本轮逐行做**函数级**复核（被引用函数体或其同文件 helper 闭包必须出现真实后端标记），
发现其中 **6 条仍无数据库交互**（4 条 NClob 引用内存代理、`Connection#close/commit` 引用内存池差分），
已改引真实 H2 / 真实 SQLite 用例；并为 15 条缺失 `real_db covered by` 引用的行补引用。

随后按「先跑再引、只引调用点、不猜测」重链接：RowSet 306 行、ResultSet/Statement/元数据 351 行、H2 真实后端 71 行。
实跑证据：`rowset_family_real_db_contract_test` 24 passed、`sqlite_real_db_layer_contract_test` 16 passed、
`sqlite_real_db_batch2_contract_test` 27 passed、H2 十文件 45 passed、blob 4 passed（合计 116 passed / 0 failed）。

**权威数字（2026-11-12 第二遍重链接后）**：

| 层 | PASS | NOT_APPLICABLE | UNASSESSED |
|---|---:|---:|---:|
| declaration | 1985 | 0 | 16 |
| contract | 1981 | 0 | 20 |
| adapter | 1199 | 542 | 260（全部 UNSUPPORTED 负向） |
| logical_proxy | 1195 | 546 | 260（同上） |
| real_db | **1044** | 575 | 382（含 260 负向；正向缺口 **122**） |
| capability | SUPPORTED **1578** / PARTIAL **163** / UNSUPPORTED 260 | | incomplete **423** |

**剩余 122 行的分类理由**见 `real-db-remaining-disposition-20261112.tsv`：
无真实 UDT 后端 59、canonical 入口 0 调用点 24、后端能力缺口 10、DriverManager 注册 3、Driver 元数据 5、
无数据库语义 2、池事件路径 3、其他无调用点 16。构造器/静态工厂 13 行已重链接到真实 SQLite。
其中 59 条 UDT 行**刻意不登记**：`jdbc_agent_h2_real_db_resources_batch3_test.rs` 自述其 UDT 覆盖为「数据面等价」，
H2 2.1.214 无结构化 UDT（`createStruct`/`CREATE TYPE`/`typeMap` 均 50100），登记它会重犯附二纠正的错误。

**门禁强化（防复发）**：`verify_java8_method_evidence.py` 现对每条 `real_db = PASS` 强制
①引用必须写在 `not_run_reason` 的 `real_db covered by file#symbol`；②引用文件与符号必须存在；
③`real_db_rooted()` 必须成立（函数体直接连库，或经同文件 helper 调用图闭包连库）。
单测 26 → 29，全绿。

**距 4.6 终态（全部 MATCH + harness failure=0 + not-run=0）**

| 终态条件 | 状态 | 差距 |
|---|---|---|
| harness failure=0 | ✅ 成立 | 0 |
| 全部来源用例 MATCH | ❌ | 2.3 MISMATCH 14 + 4.2 DIFFERENT 83 |
| not-run=0 | ❌ | 2.3 6663 + 3.x 正向未评估 122+36 + 9.3 矩阵 1001 |

**4.6 仍不可勾选**；`migration-completion-roadmap` 的 3.x 证据层大幅收口，但 3.7 的「真实数据库证据只来自实际运行」
仍未跨后端成立（本轮只覆盖 SQLite 与 H2，MySQL/PostgreSQL 未复跑）。
