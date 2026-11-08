# 9.3 SQLx 三库真实数据库矩阵（MySQL / PostgreSQL / SQLite）

> 9.4 五族真实适配合同（Toasty/RBDC/DuckDB/libSQL/HTTP SQL）产物与本文件同目录，
> 见文末「9.4 五族真实适配合同」章节。

对应任务：`openspec/changes/migration-completion-roadmap/tasks.md` 9.3。
规格事实源：`openspec/changes/migration-completion-roadmap/specs/driver-evidence-matrix/spec.md`。
采集器：`crates/druid-wrapper/tests/sqlx_real_db_matrix_contract_test.rs`（`#![cfg(feature = "sqlx")]` 门控）。
统一 runner：`crates/druid-test/src/bin/driver_matrix.rs`（9.2 口径扩展，见下）。

## 本目录产物

| 文件 | 含义 |
|---|---|
| `sqlite-sqlx-real-results.tsv` | SQLite 真实引擎（`sqlite::memory:`）13 项正向合同 + 能力边界 + 负能力结果 |
| `sqlite-sqlx-real-env.json` | SQLite 运行环境（产品/版本/feature/平台/URL 脱敏） |
| `postgresql-sqlx-real-results.tsv` | PostgreSQL 真实容器（`postgres:16-alpine`）同套合同结果 |
| `postgresql-sqlx-real-env.json` | PostgreSQL 运行环境（Docker 版本/镜像/容器 id/宿主端口/真实服务器版本） |
| `mysql-sqlx-real-results.tsv` | MySQL 真实容器（`mysql:8`）同套合同结果 |
| `mysql-sqlx-real-env.json` | MySQL 运行环境（同上） |
| `driver-matrix-results-9.3.tsv` | 9.2 统一 runner 的 80-profile 全量矩阵快照（含三库真实运行结果或 NOT_RUN） |

runner 产物列语义与采集器产物一致，但 `product_version` 列沿用 9.2 口径取
目录 `artifact_version`（本批为 `unverified`，是目录声明而非运行取证）；三库的
真实服务器版本以各 `*-sqlx-real-env.json` 的 `product_name`/`product_version`
为准。runner 实跑口径：`sqlite` 恒实跑（内存库），`postgresql`/`mysql` 在配置
`DRUID_SQLX_MATRIX_PG_URL`/`DRUID_SQLX_MATRIX_MYSQL_URL` 时实跑、否则逐能力
写 NOT_RUN 并注明缺失的环境变量名。savepoint 探针已修为事务作用域（PG 的
25P01 与 MySQL autocommit 隐式提交都会让 autocommit 下的 SAVEPOINT 失效，
SQLite 的按需隐式事务掩盖了该差异），update 探针带 `DROP TABLE IF EXISTS`
前置清理，可对持久库重复运行。

**NOT_RUN 纪律**：环境缺失（无 Docker / 无镜像且 pull 失败 / 容器无法就绪）时采集器打印
`SQLX-MATRIX NOT_RUN profile=<id> reason=<原因>` 后直接通过，**不写任何产物文件**，
避免 NOT_RUN 状态覆盖真实证据。ignored / NOT_RUN 不计入通过，不晋升支持状态（9.8 的事）。

## TSV 格式（与 9.2 `driver-matrix-results.tsv` 同列）

```
profile_id  product_version  feature  platform  capability  status  detail
```

- `profile_id`：manifest profile（`sqlite` / `mysql` / `postgresql`）。
- `product_version`：**运行时真实取证**（`DatabaseMetaData` 产品名+版本，如
  `PostgreSQL 16.10` / `MySQL 8.4.x` / `SQLite 3.46.0`），不是目录声明。
- `feature`：provider id（本批全部 `sqlx`）。
- `platform`：`windows/x86_64` 等（单平台事实，不外推）。
- `capability`：正向 13 项与 9.2 一致（`connect` `query` `update` `prepared`
  `metadata` `types` `null` `batch` `transaction` `savepoint` `cancel` `close`
  `error`），另有扩展行 `generated_keys` `read_only` `metadata_tables` 与负能力行
  `neg:prepare_call` `neg:create_blob` `neg:create_sql_xml` `neg:create_array_of`
  `neg:generated_keys_column_selection`。
- `status`：
  - `PASS` — 正向能力真实成功（boundary 细节写进 `detail`）；
  - `UNSUPPORTED_CONFIRMED` — 负能力返回了**精确**错误（`UnsupportedOperation` 或
    SQLState `0A000`），未被代理回退成成功；
  - `FAIL` — 其余一切偏差（含意外成功、错误类别不对）。
- `detail`：证据（观测到的真实 Value、错误 SQLState、能力边界说明）。

### 边界记录约定（`status=PASS` + `boundary:` 前缀 detail）

- `generated_keys`（postgresql）：PG 简单 INSERT 路径不回传生成键（键集合为空），
  是真实后端边界而非伪造成功；需要 RETURNING 计划另行支持。
- `read_only`（sqlite）：会话级 READ ONLY 不支持，返回精确
  `UnsupportedOperation(sqlx_sqlite_read_only_transaction)`；MySQL/PG 真实执行。
- `metadata_tables`（mysql/postgresql）：actor 只为 SQLite 实现 tables 元数据，
  其余后端返回精确 `UnsupportedOperation(sqlx_database_metadata_tables_backend)`。

## 复现方式

```bash
# SQLite（默认即可跑）
cargo test -p druid-wrapper --features sqlx \
  --test sqlx_real_db_matrix_contract_test sqlite -- --nocapture

# PostgreSQL / MySQL：自动探测本机 Docker + 本地镜像并自建一次性容器
cargo test -p druid-wrapper --features sqlx \
  --test sqlx_real_db_matrix_contract_test postgresql -- --nocapture
cargo test -p druid-wrapper --features sqlx \
  --test sqlx_real_db_matrix_contract_test mysql -- --nocapture

# 外部实例（免 Docker）：指向已配置好的库（凭据需与容器一致的测试账号语义）
DRUID_SQLX_MATRIX_PG_URL=postgres://druid_matrix:druid_matrix_pw@127.0.0.1:5432/druid_matrix \
  cargo test -p druid-wrapper --features sqlx --test sqlx_real_db_matrix_contract_test postgresql
DRUID_SQLX_MATRIX_MYSQL_URL=mysql://druid_matrix:druid_matrix_pw@127.0.0.1:3306/druid_matrix \
  cargo test -p druid-wrapper --features sqlx --test sqlx_real_db_matrix_contract_test mysql

# 统一 runner（80-profile 全量；三库在配置上述环境变量时实跑，否则 NOT_RUN）
DRUID_SQLX_MATRIX_PG_URL=... DRUID_SQLX_MATRIX_MYSQL_URL=... \
  cargo run -p druid-test --bin driver_matrix -- \
  --output docs/verification/migration-completion-20261102/driver-matrix/driver-matrix-results-9.3.tsv
```

容器安全：一次性容器随机空闲端口 + PID/毫秒命名；`ContainerGuard` 在任何退出
路径（含 panic）上 `docker rm -f` 重试 3 次；对齐 8.6 故障注入矩阵口径。

## 方言映射说明（同一套合同，最小方言适配）

| 项 | SQLite | MySQL | PostgreSQL |
|---|---|---|---|
| 占位符 | `?` | `?` | `$n` |
| 自增主键 | `id BIGINT PRIMARY KEY`（rowid 别名） | `id BIGINT PRIMARY KEY AUTO_INCREMENT` | `id BIGINT PRIMARY KEY GENERATED ALWAYS AS IDENTITY` |
| 二进制列 | `BLOB` | `BLOB` | `BYTEA` |
| 时间列 | `TIMESTAMP` | `DATETIME(6)`（免时区漂移） | `TIMESTAMP` |
| 结果位裸参数 | `SELECT ?` | `SELECT ?` | `SELECT $1::int8` / `$1::text`（需显式 cast） |

整数列统一 `BIGINT`：adapter 曾把 `Value::Int(i64)` 编码为 int8 二进制，PG 的
INTEGER (int4) 列槽位会报 `22P03 incorrect binary data format`（见下"实测
发现的真实缺陷与修复状态"，**已修复**）；BIGINT 列基线保留以免改动既有
合同产物。

## 实测发现的真实缺陷与修复状态（2026-11-08 修复）

原登记「只记录不修」的两项 PG 适配层缺陷已修复，修复后经真实 PG 容器
回归与三库矩阵复验。

1. **PG 参数类型推断缺失（22021）— 已修复**。
   原始事实：`prepare + describe` 两阶段（不带参数类型 hint）导致 PG 无法
   推断结果位裸参数（裸 `SELECT $1` 报 `22021 invalid byte sequence 0x00`，
   二进制 i64 payload 被当 TEXT 解析）。
   修复：`bind_postgresql_prepared_values` 按 **槽位目标类型** 编码——槽位
   类型取自 `PgStatement::parameters()`（prepare/describe 阶段服务端上报的
   ParameterDescription）。TEXT 族槽位（含裸参数的服务端推断结果）改按
   文本编码，与 pgjdbc「未知类型参数走文本协议」语义一致：裸 `SELECT $1`
   + `Value::Int` 可执行，结果按服务端推断返回 `Value::String("42")`
   （与 JDBC `getObject` 得 String 同构）。
2. **PG int4 列槽位不匹配（22P03）— 已修复**。
   原始事实：`Value::Int(i64)`（int8 二进制）绑定到 `INTEGER` (int4) 列
   参数时报 `22P03 incorrect binary data format in bind parameter 1`。
   修复：整数槽位按槽位宽度收窄编码（int4 槽位编 int4、int2 槽位编 int2），
   超出槽位宽度的值客户端诚实报错（等价 JDBC assignment cast 经服务端报
   22003 的语义，不产生静默截断）；float8/NUMERIC 槽位同理按槽位类型编码，
   消除 int8 位模式被 `float8recv` 静默重解释的位损坏风险。
3. **修复同时消除了同根因的缓存污染变体**：sqlx 持久 statement cache 只按
   SQL 文本缓存服务端推断的槽位类型，未准备的值类型编码（i64→int8）与
   缓存槽位（int4）在同一连接上先后执行同一 SQL 文本时同样报 22P03
   （`fetch` 先行、`executeUpdate` 复用同一 SQL 的合法 JDBC 序列即可触发）。
   修复后 PG 带参更新（`execute_update_core`）也统一走「prepare + 槽位感知
   绑定」路径，编码始终对齐缓存槽位类型；无参更新/控制命令保持 simple
   query 协议不变。MySQL/SQLite/Any 绑定路径零改动。
4. **方言映射规避不再是行为必需**：BIGINT 列 + 显式 cast 仅作既有合同
   基线保留。修复后三库矩阵实跑复验通过（SQLite 3.46.0 / PostgreSQL
   16.15 / MySQL 8.4.13 各 21/21 PASS，产物与登记内容一致，未因修复变化）。
5. **回归证据**（真实 postgres:16-alpine 一次性容器实跑）：
   - 新增合同 `crates/druid-wrapper/tests/postgres_param_binding_contract_test.rs`
     （`#![cfg(feature = "sqlx")]` 门控 + `PG-PARAM-BINDING NOT_RUN` 纪律，
     12 探针覆盖缓冲查询 / 预编译 / 按需游标 / 带参更新 / 越界诚实报错）：
     修复前红态 10 项 FAIL（`22021 invalid byte sequence for encoding
     "UTF8": 0x00` 与 `22P03 incorrect binary data format` 与登记一致，
     缓冲、游标、UPDATE 路径均复现）；修复后 12/12 PASS；
   - 9.3 三库矩阵段复验：`sqlx_real_db_matrix_contract_test` sqlite /
     postgresql / mysql 三段均 PASS，产物文件逐字节一致。

## profile 晋升纪律

本目录只登记实测事实：三库 × windows/x86_64 平台的 sqlx profile 行为证据。
单平台通过不外推全平台；supportStatus 晋升由 9.8 按可复核产物统一处理。

---

# 9.4 五族真实适配合同（Toasty / RBDC / DuckDB / libSQL / HTTP SQL）

对应任务：`openspec/changes/migration-completion-roadmap/tasks.md` 9.4。
采集器（feature 门控，9.3 同款子集 + 负能量精确断言 + NOT_RUN 纪律）：
`crates/druid-wrapper/tests/{toasty,duckdb,http_sql,libsql}_real_contract_test.rs`。

## 逐族可行性判定与连接分类

| 族 | profile | feature | 判定 | 连接分类 | 依据 |
|---|---|---|---|---|---|
| Toasty | toasty-sqlite | toasty-sqlite | 真实实跑 | **原生嵌入引擎** | `ToastyConnectionFactory::new("sqlite::memory:")` 经 toasty-driver-sqlite 连进程内 SQLite 3.46.0 |
| DuckDB | duckdb | duckdb-native | 真实实跑 | **原生嵌入引擎** | `DuckDbConnectionFactory::new("duckdb::memory:")` 经 duckdb-rs bundled 连内嵌 DuckDB v1.5.6 |
| HTTP SQL | rqlite-http | rqlite-http | 真实实跑 | **协议兼容客户端** | `POST {endpoint}/db/request` JSON 协议（reqwest）连真实 rqlite v10.6.6（内嵌 SQLite 3.53.4 引擎），Docker 一次性 `rqlite/rqlite:latest` 容器 |
| libSQL | turso | libsql-native | NOT_RUN | 协议兼容客户端（未实跑） | 适配器只接 libsql:// 或 https:// 且一律经 `Builder::new_remote`（Hrana over HTTPS）；`libsql://` 被客户端强制升级为 https，内嵌/本地文件模式未接线、无自定义 TLS 根入口 → 本地 sqld 无法经适配器连通，无远程账号 → 见 `libsql-NOT_RUN.json` |
| RBDC | — | rbdc | NOT_RUN | —（驱动族未实跑） | 无已发布 rbdc 驱动与 workspace rbdc 4.9.10 兼容：rbdc-sqlite 的 libsqlite3-sys ^0.36 与锁定 0.30.1 `links="sqlite3"` workspace 级冲突；rbdc-mysql 4.9.6 引用 rbdc ≤4.9.6 的 `rbdc::net::MaybeTlsStream`（4.9.10 已移除）→ 见 `rbdc-NOT_RUN.json` |

## 本目录 9.4 产物

| 文件 | 含义 |
|---|---|
| `toasty-real-results.tsv` / `toasty-real-env.json` | Toasty 真实 SQLite 引擎 21 行合同（13 正向 + 能力边界 + 5 负能量） |
| `duckdb-real-results.tsv` / `duckdb-real-env.json` | DuckDB 真实内嵌引擎 20 行合同（事务/保存点按负能量验证） |
| `http-sql-real-results.tsv` / `http-sql-real-env.json` | rqlite 真实服务器 22 行合同（含 `types_bytes_defect` 缺陷证据行） |
| `libsql-NOT_RUN.json` | libSQL NOT_RUN 登记（精确原因 + 源码取证 + 环境门控说明） |
| `rbdc-NOT_RUN.json` | RBDC NOT_RUN 登记（依赖不兼容取证 + 保留的探针集清单） |

## 复现方式

```bash
# Toasty（默认 feature 即可）
cargo test -p druid-wrapper --features toasty-sqlite --test toasty_real_contract_test -- --nocapture

# DuckDB（bundled 编译较重，D:/cargo-target 缓存可复用）
cargo test -p druid-wrapper --features duckdb-native --test duckdb_real_contract_test -- --nocapture

# HTTP SQL：自动探测 Docker + rqlite/rqlite:latest（缺失时尝试一次 pull）自建一次性容器；
# 容器随机空闲端口 + Drop 强制删除；也可外部实例（免 Docker）：
DRUID_HTTPSQL_MATRIX_URL=http://127.0.0.1:4001 \
  cargo test -p druid-wrapper --features http-sql --test http_sql_real_contract_test -- --nocapture

# libSQL：需可达的远程 Turso/libSQL 服务端（有效 TLS 链）；未配置时打印 NOT_RUN 后通过、不写产物
DRUID_LIBSQL_MATRIX_URL=libsql://<your-db>.turso.io DRUID_LIBSQL_MATRIX_TOKEN=<token> \
  cargo test -p druid-wrapper --features libsql-native --test libsql_real_contract_test -- --nocapture
```

## 方言与语义适配（同一套合同，最小适配，均已在采集器注释）

| 项 | toasty | duckdb | rqlite | 说明 |
|---|---|---|---|---|
| 参数化读 | `fetch` 扩展 | `fetch` 扩展 | Statement 路径 + `fetch_extension` 边界行 | http-sql/libsql 未覆写 `Connection::fetch`（缺陷 D4） |
| 裸参数 | `SELECT ?` | `SELECT CAST(? AS BIGINT/VARCHAR)` | `SELECT ?` | DuckDB 裸参数需显式类型 |
| 自增键 | rowid 别名 | 无（探针用显式 id） | rowid 别名 | DuckDB `PRIMARY KEY` 不隐含自增 |
| 事务 | PASS（rollback/commit 均结束事务，commit 路径重新 BEGIN） | `neg:transaction` UNSUPPORTED_CONFIRMED | 同左 | toasty 与 sqlx 的事务会话语义差异见缺陷登记 D6 |
| 生成键 | keys=[1]（覆写通道） | boundary keys=[]（D3） | boundary keys=[]（D3） | 默认更新通道丢弃 last_insert_id |

## 本轮实测发现（真实缺陷，只登记不修）

明细见 `.agent-tmp/driver_9_4_defects.txt`（D1–D6），要点：

1. **D1（HIGH，http-sql）**：`Value::Bytes` → `{"b64":...}` 参数对象被真实 rqlite
   v10.6.6 **静默存为 NULL**（直连协议探针证实；正确编码是 JSON 字节数组）。
   二进制数据经 rqlite 通道静默丢失。矩阵以 `types_bytes_defect` 行固定该实测
   FAIL 证据（修复后该行自然变 PASS，采集器两侧都接受）。
2. **D2（MEDIUM，http-sql）**：rqlite 把 BLOB 结果回传为 b64 字符串（非对象），
   适配器按 String 解码——读回侧类型错乱。
3. **D3（MEDIUM，标准适配器默认通道）**：`standard_execute_update_result_core`
   默认丢弃 last_insert_id → http-sql/rbdc/duckdb 三族 `ReturnGeneratedKeys`
   返回空键集合（toasty 因覆写不受影响）。
4. **D4（LOW）**：http_sql / libsql 适配器未覆写 `Connection::fetch` 扩展
   （精确 `UnsupportedOperation(connection_fetch)`，矩阵 `fetch_extension` 行）。
5. **D5（INFO，上游）**：RBDC 驱动族与 workspace rbdc 4.9.10 全量不兼容
   （见 `rbdc-NOT_RUN.json`），真实合同 NOT_RUN。
6. **D6（INFO，语义差异）**：toasty rollback/commit 都结束事务，与 sqlx 会话保持
   tx 模式不同，矩阵 commit 路径前重新开启事务。

## profile 晋升纪律

本章节只登记实测事实：toasty-sqlite / duckdb / rqlite-http × windows/x86_64 平台
的行为证据。单平台、单产品通过不外推；libSQL 与 RBDC 保持 NOT_RUN，不晋升；
supportStatus 晋升由 9.8 按可复核产物统一处理（已完成，见下节与本目录
`driver-profile-promotion.md` 台账）。

---

# 9.8 profile 晋升执行结果（2026-11-08）

对应任务：`openspec/changes/migration-completion-roadmap/tasks.md` 9.8。
逐 profile 台账（80 条 × 判据 × 产物引用 × 结论）：
`docs/verification/migration-completion-20261102/driver-profile-promotion.md`。

## 执行结果：晋升 0 条，80 条全部保持原状态

- 基线（9.1）：declared 46 / experimental 34 / verified 0 / certified 0，
  `supported_count() = 0`。
- 9.8 复查（`driver-profiles-baseline-9.8-recheck.tsv`，由
  `cargo run -p druid-test --bin driver_profile_baseline` 实跑生成）：
  `profiles=80 declared=46 experimental=34 supported=0`，与基线逐条一致。
- `database-drivers.manifest.json` 未改动；openspec、账本、api、tests 均未触碰。

## 晋升判据核对（为何三库 + duckdb + rqlite 也不晋升）

代码状态机（`crates/druid-wrapper/src/driver/`）对 `verified`/`certified` 的硬性
合同——`driver_verification_evidence.rs::validates_support_contract` +
`driver_verification_run.rs::validates` + `driver_manifest.rs::validate_profile_contract`：

1. platforms 必须覆盖 linux + macOS + windows；
2. runs 必须覆盖 5 个编译 target（x86_64/aarch64 linux、x86_64/aarch64 darwin、
   x86_64 windows-msvc）× 2 个 rust 工具链（"1.95"/"default"）≥ 10 次运行；
3. 每次运行 13 项 canonical contract_checks + 40–64 hex source_revision +
   `https://`/`file:`/`urn:` evidence_ref + RFC 3339 passed_at；
4. 证据缺失或无效时 `DriverManifest::builtin()` 直接 `InvalidManifest`（防伪：
   不允许「部分证据的 verified」存在）。

本目录全部产物均为 **windows/x86_64 单平台**实测（spec「支持数量和平台范围保持
真实」Scenario：仅在单平台验证 ⇒ 只能声明该具体边界）。9.1 基线约束同步规定
「目录存在、工厂实现、SQLite 路由或**单一平台测试都不能晋升 supportStatus**」。
因此：三库 sqlx 不得升 verified（其余 4 平台/双工具链证据不存在，填写即伪造）；
duckdb / rqlite 的 declared→experimental 依据同为单平台测试，受同一约束禁止；
libSQL（turso）NOT_RUN、cloudflare-d1 无真实运行、41 个未实测 jdbc_agent profile
维持 declared；31 个仅协议族依据的存量 experimental sqlx profile 不据此晋升也不
回溯降级。

## 未晋升原因分类（计数见台账 §四）

| 原因类别 | 数量 |
|---|---:|
| 证据齐备但仅单平台（状态机 verified 需 5 target × 2 工具链 × 3 OS；粒度限制） | 3（sqlite / postgresql / mysql） |
| 有单平台真实产物、declared→experimental 受同一粒度限制 | 2（duckdb / rqlite） |
| 仅有目录/注册表/工厂或 NOT_RUN（spec 场景一；J3） | 43 |
| 存量 experimental 无产品级运行产物（不回溯降级） | 31 |
| 非 profile 实体（toasty-sqlite 无 manifest 条目，登记目录缺口） | 1 |
| **合计** | **80** |

## 粒度限制结论与建议

`DriverSupportStatus` 为产品级单值枚举，不存在「verified（限 windows/x86_64 ×
PostgreSQL 16.15 × sqlx）」的合法表达——平台维度只在 evidence 对象内部且被要求
全量覆盖三平台后才有效。**在当前数据模型下，全部保持原状态是唯一诚实的执行
结果**；已实测边界（平台/版本/能力/故障）以本目录 `*-env.json`、
`*-real-results.tsv`、`fault-matrix/` 为规范落点。

建议（不在 9.8 实施，不改数据结构）：在 manifest 增设逐平台
`(profile, platform, product_version, provider)` 证据维度（可复用现有
`DriverVerificationRun` 结构），使「该平台已验证」与「公开支持数量（仍只统计
全平台 verified/certified）」两个口径分离；跨平台补证时以 CI 产物固化 evidence_ref；
toasty-sqlite / rbdc 的目录纳入由独立目录变更提案决定。
