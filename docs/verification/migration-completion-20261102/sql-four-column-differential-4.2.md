# 4.2 SQL 四列 Java 差分：parse → format → parameterize → wall

- 任务：`openspec/changes/migration-completion-roadmap/tasks.md` 4.2 ——「按方言执行 SQL parse → format → parameterize → wall 四列 Java 差分，复核 Doris BUCKETS 等特殊输入的错误合同；验证 sqlparser 成功不被误当 Java 保真」。
- 日期：2026-11-08
- 结论：**任务完成**。55 例 × 4 列 = 220 个比较全部落表；Java 侧为 druid-1.2.28（Maven Central jar + sources jar 解出源码）**live 运行**，非源码推演。发现并登记 7 项差异/缺陷（D1–D7，只登记不修），其中两处是本任务要求防的假阳性实锤（D3：sqlparser 解析成功但 AST 丢语义；D7：sqlparser 接受 Java 拒绝的语法并放大到 wall 放行）。

## 1. 差分环境与证据链

| 项 | 值 |
|---|---|
| Java oracle | druid-1.2.28.jar（Maven Central），sha256 `c4cec3792390a2bb…c695a5`（完整值见 provenance.tsv） |
| Java 源码根 | `D:/druid-oracle/druid-1.2.28-sources`（druid-1.2.28-sources.jar 解出，7 个关键源文件 SHA-256 已冻结并逐个断言） |
| Java runtime | JDK 17.0.12（`DRUID_JAVA_ORACLE_JAVA_HOME`） |
| Rust | rustc 1.97.1，vendored sqlparser 0.52.0（`vendor/sqlparser`） |
| 语料 | `crates/druid/tests/fixtures/sql_four_column/cases.tsv`，55 例，sha256 `2d59b91c…c5385` |
| live oracle fixture | `crates/druid/tests/fixtures/sql_four_column/SqlFourColumnOracle.java`（UTF-8，逐行读 TSV、逐 case 跑四列） |
| harness | `crates/druid/tests/sql_four_column_differential_test.rs`（默认采集器测试 + `#[ignore]` live 比对测试） |
| 原始产物 | `docs/verification/migration-completion-20261102/sql-differential/`（inputs / java-results / rust-results / comparison / status-summary / tested-source-sha256 / provenance） |

Java 四列入口（与 Rust 公共 API 一一对应）：

| 列 | Java | Rust |
|---|---|---|
| parse | `SQLUtils.parseStatements(sql, DbType)` | `SqlUtils::parse_statements(sql, DbType)` |
| format | `SQLUtils.format(sql, DbType)` | `SqlUtils::format(sql, DbType)` |
| parameterize | `ParameterizedOutputVisitorUtils.parameterize(sql, DbType)` | `SqlUtils::parameterize(sql)`（无 DbType 入参） |
| wall | `WallUtils.isValidateXxx`（五方言） | `WallUtils::is_validate_*`（五方言） |

doris 的 wall 列：Java 1.2.28 **没有** Doris WallProvider（wall 包内无任何 doris 分支），Doris 解析族为 MySQL（`DorisStatementParser extends StarRocksStatementParser`）。因此双侧同以 MySQL provider 回退，结果标注 `mysql_fallback`，不计入原生 wall 合同。

## 2. 语料与方言覆盖（55 例）

| 方言（db_type） | 例数 | 代表输入 |
|---|---|---|
| mysql | 16 | 基础 CRUD、反引号标识符、GROUP BY 序数、GEOMETRY 列、wall 负例（恒真/多语句/`/*!`注释/UNION）、doris 语句按 mysql 类型路由探针 |
| oracle | 8 | ROWNUM、dual、MERGE、hint、`CONNECT BY`、`GROUP BY ROLLUP(a)`、恒真、DROP |
| postgresql | 9 | LIMIT/OFFSET、RETURNING、`::text`、CTE、`$$` dollar quote、ARRAY、`FOR UPDATE SKIP LOCKED`、恒真、DROP |
| sqlserver | 8 | TOP、`TOP 5 PERCENT WITH TIES`、`[bracket]`、NOLOCK、CROSS APPLY、N'' 串、恒真、DROP |
| db2 | 7 | `FETCH FIRST n ROWS ONLY`、`CURRENT DATE`、CTE、VALUES 表、FOR UPDATE、恒真、DROP |
| doris | 7 | `DISTRIBUTED BY HASH(k1) BUCKETS 10 / AUTO / 0 / 缺值`、`DUPLICATE KEY(k1)`、INSERT、反引号 SELECT |

## 3. 四列结果总览（状态定义见 harness `Status`）

| 列 | MATCH | BOTH_ERR | JAVA_ONLY_OK | RUST_ONLY_OK | DIFFERENT |
|---|---|---|---|---|---|
| parse | 51 | 1 | 2 | 1 | — |
| format | 8 | — | 3 | — | 44 |
| parameterize | 16 | — | — | 2 | 37 |
| wall（修复前） | 47 | — | — | — | 8 |
| wall（D1/D7 修复后，见 §10） | **53** | — | — | — | **2** |

- parse MATCH 判据是**错误合同方向**（成功/失败）与语句数量一致；Java Druid AST 与 sqlparser AST 平台不同，语句类型名不参与比对（`StarRocksCreateTableStatement` vs sqlparser `CreateTable` 属预期平台差）。
- format 44 例 DIFFERENT 的主因是 **pretty 布局族差**：Java 换行+制表符缩进（如 `CREATE TABLE t (\n\tk1 INT,\n\tv1 VARCHAR(10)\n)\n…`），Rust sqlparser 单行回写。这是结构性不可比，如实计 DIFFERENT，未硬凑 MATCH。
- parameterize 37 例 DIFFERENT 的主因是**实现模型差**：Java 是 AST 参数化（含方言 pretty 布局），Rust 是词法参数化（保留原空白）。16 例 MATCH 均为单行语句且替换位对齐。
- wall 8 例 DIFFERENT 见 §4/§5，其中 5 例是同一根因（恒真漏检）。

## 4. Doris BUCKETS 错误合同结论

| case | Java parse | Rust parse | Java wall(fallback) | Rust wall(fallback) | 关键语义差 |
|---|---|---|---|---|---|
| `BUCKETS 10` | OK（StarRocks AST 保留桶数） | OK（GenericDialect→Hive 风格 AST） | false | false | **D4**：Java 参数化保留桶数字面量（`INTO 10 BUCKETS`），Rust 把它换成 `BUCKETS ?` |
| `BUCKETS AUTO` | OK（AST setAutoBucket） | OK | false | false | **D3**：Rust format 回写丢失 `BUCKETS AUTO`，parameterize 却保留——两层自相矛盾 |
| `DUPLICATE KEY(k1) … BUCKETS 8` | OK | **ERR**（GenericDialect 不识别） | false | false | **D5**：Rust Doris 走 GenericDialect，Java 是 MySQL/StarRocks 族 |
| `BUCKETS 0` | OK（桶数=0，format/param 中被 Java 归一化掉） | OK（format 保留 `BUCKETS 0`） | false | false | Java 视 buckets=0 为未设；Rust 原样回写（合同分叉，低危） |
| `BUCKETS`（缺值） | OK（静默吞掉悬空 BUCKETS） | OK（sqlparser 同样静默吞掉） | false | false | 双侧都无损报地吞 token——Java 与 sqlparser 在这点上同病，注意别误记为「Rust 更差」 |
| 同语句按 mysql 类型路由 | **ERR**（`token IDENTIFIER BUCKETS`） | **ERR**（`found: DISTRIBUTED`） | false | false | 方言路由错误合同方向一致（BOTH_ERR）；错误文本不同属实现细节 |

结论：**「sqlparser 解析成功 ≠ Java 保真」被验证并显式登记**——`doris_create_buckets_auto`（D3）与 `doris_create_buckets`（D4）parse 列虽为 MATCH，AST 语义/参数化合同已与 Java 分叉；`doris_create_dup_key`（D5）parse 列直接 JAVA_ONLY_OK。全部进入冻结状态矩阵，漂移即回归。

## 5. 「sqlparser 成功 ≠ Java 保真」实例清单

| # | case | 现象 | 影响 | 登记 |
|---|---|---|---|---|
| 1 | `mssql_top_percent_ties` | Rust（MsSqlDialect）接受 `SELECT TOP 5 PERCENT WITH TIES …`；Java 1.2.28 sqlserver 解析器明确拒绝（`not supported … token IDENTIFIER a`） | **wall 漏检方向放大**：Java wall=false，Rust wall=true | D7，parse RUST_ONLY_OK |
| 2 | `doris_create_buckets_auto` | Rust 解析成功但 format 丢 `BUCKETS AUTO` | 语义静默丢失 | D3 |
| 3 | `doris_create_buckets` | Rust 参数化把桶数换成 `?`，Java 保留字面量 | SQL 模板合并基数不可对齐 | D4 |
| 4 | `oracle_connect_by` | Rust GenericDialect 无 CONNECT BY → 解析失败；Java 解析成功 | parse/format JAVA_ONLY_OK、wall DIFFERENT | D5 |
| 5 | `doris_create_dup_key` | 同上（Doris 方言缺口） | parse/format JAVA_ONLY_OK | D5 |
| 6 | format 宽松性 | Java `SQLUtils.format` 解析失败时**返回原 SQL**（`rowFormat error` 回退），Rust 返回 `Err` | format 错误合同 JAVA_ONLY_OK×3 | D6 |
| 7 | parameterize 严格性颠倒 | Java parameterize 解析失败抛错；Rust 词法参数化永不失败 | param RUST_ONLY_OK×2 | D6 |

反向（Java 接受 Rust 拒绝）同样如实登记，未把 Rust 失败当通过。

## 6. wall 列 8 例 DIFFERENT 明细（修复前）

| case | Java | Rust | 根因 | 登记 |
|---|---|---|---|---|
| mysql/oracle/pg/mssql/db2 `_wall_always_true` | false | true | Rust 五方言 wall 均未命中 `x OR 常量恒真`（`AlwaysTrueCondition` 变体存在但未触发） | D1，**已修复（§10）** |
| oracle_merge | true | false | Rust Oracle wall `OperationNotAllowed("MERGE")` 过拦 | D2，未修 |
| oracle_connect_by | true | false | parse 失败→SyntaxError（根因 D5） | D5，未修 |
| mssql_top_percent_ties | false | true | Java parse 失败→SyntaxError；Rust parse 成功放行（D7） | D7，**已修复（§10）** |

47 例 wall MATCH 中 5 例（doris create 系）双侧同为 false，但机制同族（MySQL 族解析失败/违规），方向一致计 MATCH。

## 7. 缺陷登记（不修）

全部见 `.agent-tmp/sql_42_defects.txt`（D1–D7，含严重度、复现 SQL、双侧行为、代码位置）。要点：

- D1（HIGH）：恒真条件在全部 5 个方言 provider 漏检——wall 安全性缺口。
- D7（HIGH）：sqlparser 宽于 Java 解析器导致 wall 放行 Java 拒绝的输入。
- D3（HIGH）：sqlparser 解析成功但 AST 丢 `BUCKETS AUTO`（round-trip 不保真）。
- D2/D4/D5/D6（MEDIUM）：MERGE 过拦、BUCKETS 参数化合同分叉、Doris/Oracle 方言落 GenericDialect、format/parameterize 错误合同颠倒。
- 本任务禁止修改生产代码，上述缺陷只登记；回归锁已由冻结状态矩阵承担。

## 8. 验证证据（实跑）

- live differential：`cargo test -p druid --test sql_four_column_differential_test -- --ignored --nocapture`，`pinned_java_and_rust_compare_four_columns` 通过；聚合计数与冻结状态矩阵双断言（任何漂移 FAIL），clippy 修复后复跑仍通过。输出 `status-summary.tsv` 与上文 §3 完全一致。
- 采集器：`cargo test -p druid --test sql_four_column_differential_test`（默认）通过——55 行分母、方言覆盖合同（db2 7 / doris 7 / mysql 16 / oracle 8 / postgresql 9 / sqlserver 8）、两次采集逐字节一致、wall 列逐行有判定。
- 采集器 dump：`cargo run -p druid-bench --example sql_four_column_dump` 实跑输出全部 55 例四列明细与 wall 违规（D1/D2 的违规枚举即来自此）。
- 回归面：`cargo test -p druid` 全量 3319 passed / 0 failed / 1 ignored；`cargo test -p druid-bench` 15 passed / 0 failed / 9 ignored（本任务新增目标全绿，无既有测试回归）。
- fmt/clippy：`rustfmt --check`（本任务两个 .rs 目标）通过；`cargo clippy -p druid -p druid-bench --all-targets -- -D warnings -A clippy::pedantic`（仓库既定门禁口径）通过。注：`crates/druid-rdbc` 生产代码在裸 `-D warnings`（不带 `-A clippy::pedantic`）下存在既有 wildcard-import/format-in-format-args 告警，属基线问题，不在本任务范围、未修改。
- 原始 TSV：`docs/verification/migration-completion-20261102/sql-differential/`——comparison.tsv 221 行（表头+55×4）、java-results.tsv 56 行（含表头）、rust-results.tsv 56 行、tested-source-sha256.tsv（7 个 Java 源 + jar）、provenance.tsv（环境与指纹）。
- manifest 变更：仅 `crates/druid/Cargo.toml` 新增 dev-dependency `sha2.workspace = true`（语料/源码 SHA-256 证据链用）及对应 Cargo.lock 条目；生产代码零改动。

## 9. 剩余风险与后续动作

1. D1/D7 是 wall 安全性缺口（漏检方向），建议在生产代码修复任务中优先处理；冻结矩阵会把修复后的状态变化显式暴露为测试失败，届时同步更新矩阵与本报告。—— **已完成，见 §10。**
2. format 列 44 例 DIFFERENT 属 pretty 布局族差，如需进一步收敛需单独立规格（Java Druid pretty 布局 vs sqlparser Display 不是同一合同的两侧）。
3. doris 方言（D5）若要达到 parse 列保真，需为 `dialect()` 增加 Doris（MySQL 族）与 Oracle（CONNECT BY 等）专属分支，属生产代码增量。
4. Java 侧 `BUCKETS 0` 归一化与悬空 `BUCKETS` 静默吞除（双侧同病）已如实记录，供后续方言实现参考。

## 10. 缺陷修复追记（2026-11-08，D1 / D3 / D7）

登记缺陷中的 3 个 HIGH 已在生产代码修复，修复原则为「对照 Java 1.2.28 语义 + 最小侵入 + TDD 红绿」，全部证据见 `crates/druid/tests/registered_defect_fix_test.rs`（修复前 10 例 FAILED，修复后 14 例全绿）。D2/D4/D5/D6 保持"已登记，未修"。

### 10.1 D1（HIGH，wall 恒真漏检）— 已修复

- **Java 依据**：`WallVisitorUtils#checkSelect/checkHaving/checkDelete/checkUpdate` 的 whole-condition 路径——`Boolean.TRUE.equals(getConditionValue(...))` 即产生 `ErrorCode.ALWAYS_TRUE` 违规（默认 `selectWhereAlwayTrueCheck=true`）。`getConditionValue` 经 `getValue_or`（OR 任一成员为 TRUE 即整体 TRUE，短路）/`getValue_and`（任一 FALSE 即 FALSE）求值；`getValue(SQLBinaryOpExpr)` 对 **SQLName == SQLName 同名比较**直判（Equality/Like→TRUE，NotEqual/大于/小于系→FALSE）。Java 语证：`WallHavingTest`（`HAVING COUNT(*) OR 1 = 1` 双方言拒绝）、`WallSelectWhereTest1`（`1 = 1 AND FID = ? OR 1 = 1` 拒绝）、`WallDeleteWhereTest2`（`DELETE ... id = 0 or 1 = 1 --` 随 `deleteWhereAlwayTrueCheck` 开关）、`TAEWallTest#test_false`（`status = 1 OR 1=1` 拒绝）与 `#test_true`（`1=1 AND status = 1` 放行，防过拦）。
- **修了什么**：`crates/druid-rdbc/src/wall/check/rules.rs`——`is_always_true` 从"仅直判布尔/相等字面量/AND"改为 whole-condition 常量求值 `const_bool_value(expr) == Some(true)`；`const_bool_value` 补齐 OR/AND 链语义（新增 `split_boolean_or`，对应 Java `SQLBinaryOpExpr#split`）、SQLName 同名比较与同名 LIKE。修复后 Rust 的判定树与 Java `getValue` 族在常量子集上一一对应（含"OR 首位恒真短路但 whole=TRUE 仍拒绝、AND 首位恒真放行"的 Java 原生行为）。
- **红绿证据**：`d1_wall_rejects_or_always_true_across_all_five_dialects` 等 6 例修复前 FAILED（5 方言 wall 均 true），修复后 PASSED；4 个记录旧缺陷的 defect-freezing 测试（`wall_allow_flags_test`×3、`wall_always_true_checks_test`×1，注释自证"Java rejects; Rust accepts"）同步翻转为 Java 结论。
- **矩阵变化**：`mysql/oracle/pg/mssql/db2_wall_always_true` 5 行 wall 列 **DIFFERENT → MATCH**。

### 10.2 D7（HIGH，sqlparser 宽于 Java → wall 放行）— 已修复

- **Java 依据**：`SQLExprParser#parseTop` 只消费 `TOP n [PERCENT]`，SQLServer 方言无 `WITH TIES` 产生式。live 探针（TopTiesProbe，druid-1.2.28.jar）：`TOP 5 PERCENT WITH TIES` / `TOP 5 WITH TIES` / `TOP (5) WITH TIES` 均 `ParserException("not supported … token IDENTIFIER a")` + `wall=false`；`TOP 10` / `TOP 10 PERCENT` 解析成功 + `wall=true`。
- **修了什么**：`crates/druid-rdbc/src/wall/check.rs` `check_select` 增加 wall 预检——`Select.top.with_ties` 为真时按 Java 错误分类产出 `WallViolation::SyntaxError("not supported. TOP ... WITH TIES")`。**未改 sqlparser 上游解析面**（parse/parameterize 列维持 RUST_ONLY_OK，如实保留「sqlparser 宽于 Java」的解析合同差异，仅对齐 wall 判定）。
- **红绿证据**：`d7_wall_rejects_top_percent_with_ties_like_java`（3 个 WITH TIES 变体）修复前 FAILED，修复后 PASSED；`d7_wall_still_allows_top_and_top_percent`（TOP n / TOP n PERCENT 防过拦）保持 PASSED。
- **矩阵变化**：`mssql_top_percent_ties` wall 列 **DIFFERENT → MATCH**（其余三列不变）。

### 10.3 D3（HIGH，Doris BUCKETS AUTO format 丢失）— 已修复

- **Java 依据**：`StarRocksCreateTableParser` 对 `BUCKETS` 后的 `LITERAL_INT` → `setBuckets(n)`、标识符 `AUTO` → `setAutoBucket(true)`；`StarRocksOutputVisitor#printDistributedBy` 对 autoBucket 输出 ` BUCKETS AUTO`（否则 ` BUCKETS n`）。Java AST 保留语义、format 回写 `BUCKETS AUTO`。
- **修了什么**：vendored sqlparser 最小扩展（Doris AST 已有 `DorisDistribution`，仅缺 AUTO 表示）——`DorisDistribution` 增加 `auto_bucket: bool`；parser 在 `BUCKETS` 后识别 `AUTO` 词（token 消费行为与原实现一致，无解析面变化）；`Display` 按 Java 输出次序回写（auto 优先）。修复后 **format 与 parameterize 同保同弃**（均保留 `BUCKETS AUTO`），消除"一个保留一个丢失"的自相矛盾；format 列该行状态维持 DIFFERENT（根因是 §3 所述 pretty 布局族差，非 AUTO 丢失）。
- **红绿证据**：`d3_doris_format_preserves_buckets_auto` / `d3_doris_format_and_parameterize_agree_on_buckets_auto` 修复前 FAILED，修复后 PASSED；`d3_doris_format_still_preserves_numeric_buckets`（BUCKETS 10 防回归）保持 PASSED。
- **矩阵变化**：无（该行状态不变，`BUCKETS AUTO` 语义保留是单元格值级修复）。

### 10.4 冻结矩阵聚合变化与 live 重跑

- **从 DIFFERENT 变为 MATCH 的行（共 6 行，全部在 wall 列）**：
  `mysql_wall_always_true`、`oracle_wall_always_true`、`pg_wall_always_true`、`mssql_wall_always_true`、`db2_wall_always_true`（D1）、`mssql_top_percent_ties`（D7）。
- wall 聚合计数：**47 MATCH / 8 DIFFERENT → 53 MATCH / 2 DIFFERENT**（55 例分母不变）。剩余 2 例 DIFFERENT 为 `oracle_merge`（D2 过拦，未修）与 `oracle_connect_by`（D5 方言缺口 parse 根因，未修）。其余三列（parse/format/parameterize）聚合不变。
- live differential（`pinned_java_and_rust_compare_four_columns`，需冻结环境）已按更新后的 FROZEN_STATUSES 与聚合计数重跑通过；`docs/…/sql-differential/` 下 `comparison.tsv`、`java-results.tsv`、`rust-results.tsv`、`status-summary.tsv` 已替换为修复后批次（`java-results.tsv` 与 Java 值零变化——证明 Java oracle 未动，是 Rust 侧向 Java 结论收敛），原始修复前批次的 wall 关键行快照保留在 §6。
- 回归面（2026-11-08 修复批次，`CARGO_TARGET_DIR=D:/cargo-target/defects-2`）：`cargo test -p druid` 278 个测试目标（排除并行任务占用的 `ha_dynamic_acceptance_test` / `connection_creation_cancellation_test` 两个 WIP 目标，其编译/断言失败与本缺陷修复无关、已用 stash 验证为预存状态）合计 **3200 passed**，仅 `stats_test::test_stats_collector_record_sql` 因编码了 PFS-41-DEF-001 的旧缺陷行为（失败执行计慢）而失败，已按 Java 语义同步修正为绿；`cargo test -p druid-rdbc` 全量 **1308 passed / 0 failed**；`cargo test -p druid --test registered_defect_fix_test --test sql_four_column_differential_test --test pool_filter_stat_high_risk_acceptance_test` 全绿（含解除 ignore 的 `pfs7_slow_sql_threshold_boundary`）。
- fmt/clippy：本缺陷批次触碰的 13 个 .rs 文件 `rustfmt --check` 通过；`cargo clippy -p druid-rdbc --all-targets -- -D warnings -A clippy::pedantic` 通过；`cargo clippy -p druid` 仅在并行任务正在改写的 `pool/connection_close_worker.rs` 报 1 个既有告警（stash 验证与本批次无关），wall/stats/sqlparser 相关零告警。
