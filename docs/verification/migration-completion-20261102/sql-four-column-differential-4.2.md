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
| wall | 47 | — | — | — | 8 |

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

## 6. wall 列 8 例 DIFFERENT 明细

| case | Java | Rust | 根因 | 登记 |
|---|---|---|---|---|
| mysql/oracle/pg/mssql/db2 `_wall_always_true` | false | true | Rust 五方言 wall 均未命中 `x OR 常量恒真`（`AlwaysTrueCondition` 变体存在但未触发） | D1 |
| oracle_merge | true | false | Rust Oracle wall `OperationNotAllowed("MERGE")` 过拦 | D2 |
| oracle_connect_by | true | false | parse 失败→SyntaxError（根因 D5） | D5 |
| mssql_top_percent_ties | false | true | Java parse 失败→SyntaxError；Rust parse 成功放行（D7） | D7 |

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

1. D1/D7 是 wall 安全性缺口（漏检方向），建议在生产代码修复任务中优先处理；冻结矩阵会把修复后的状态变化显式暴露为测试失败，届时同步更新矩阵与本报告。
2. format 列 44 例 DIFFERENT 属 pretty 布局族差，如需进一步收敛需单独立规格（Java Druid pretty 布局 vs sqlparser Display 不是同一合同的两侧）。
3. doris 方言（D5）若要达到 parse 列保真，需为 `dialect()` 增加 Doris（MySQL 族）与 Oracle（CONNECT BY 等）专属分支，属生产代码增量。
4. Java 侧 `BUCKETS 0` 归一化与悬空 `BUCKETS` 静默吞除（双侧同病）已如实记录，供后续方言实现参考。
