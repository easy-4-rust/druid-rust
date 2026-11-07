# 9.3 SQLx 三库真实数据库矩阵（MySQL / PostgreSQL / SQLite）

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

整数列统一 `BIGINT`：adapter 把 `Value::Int(i64)` 编码为 int8 二进制，PG 的
INTEGER (int4) 列槽位会报 `22P03 incorrect binary data format`（见下"真实缺陷"）。

## 本轮实测发现（测试暴露的真实缺陷，只记录不修）

1. **PG 参数类型推断缺失**：`prepare + describe` 两阶段（不带参数类型 hint）导致
   PG 无法推断结果位裸参数（裸 `SELECT $1` 报 `22021 invalid byte sequence 0x00`，
   二进制 i64 payload 被当 TEXT 解析）。真实业务需显式 cast；JDBC 侧同类 SQL
   也需 setObject 带类型，属适配器保真度缺口。
2. **PG int4 列槽位不匹配**：`Value::Int(i64)`（int8 二进制）绑定到
   `INTEGER` (int4) 列参数时报 `22P03 incorrect binary data format in bind
   parameter 1`（`INSERT INTO t(id INTEGER, ...) VALUES ($1, ...)` 实测复现）。
   JDBC 语义里 setInt 应产生 int4；当前 Value::Int 无宽度信息可表达。
3. 以上两项在 9.3 矩阵中以方言映射规避（BIGINT 列 + 显式 cast），不构成对
   "PASS" 的伪造；登记为待修生产缺口，交由后续任务处理。

## profile 晋升纪律

本目录只登记实测事实：三库 × windows/x86_64 平台的 sqlx profile 行为证据。
单平台通过不外推全平台；supportStatus 晋升由 9.8 按可复核产物统一处理。
