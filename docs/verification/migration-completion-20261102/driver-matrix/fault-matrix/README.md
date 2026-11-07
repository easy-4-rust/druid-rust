# 9.7 SQLx 断连 / 重启 / 超时 / 致命异常 / 资源清理故障矩阵

对应任务：`openspec/changes/migration-completion-roadmap/tasks.md` 9.7
「执行断连、数据库重启、超时、致命异常和资源清理矩阵；验证恢复证据与
实际错误分类一致」。

采集器：`crates/druid-wrapper/tests/sqlx_fault_matrix_contract_test.rs`
（`#![cfg(feature = "sqlx")]` 门控；PG/MySQL 自建一次性 Docker 容器，
SQLite 嵌入式对照）。环境纪律与 8.6/9.3 一致：docker CLI/守护进程/本地
镜像任一缺失时打印 `FAULT-MATRIX NOT_RUN` 后通过，**不写任何产物文件**；
外部实例模式（`DRUID_SQLX_MATRIX_*_URL`）无法注入 stop/restart 故障，
显式 NOT_RUN。所有 docker 命令带硬超时，容器在任何退出路径（含 panic）
上 `docker rm -f`（实测零残留）。

## 本目录产物

| 文件 | 含义 |
|---|---|
| `fault-matrix-postgresql.tsv` | PostgreSQL 16.15（Docker `postgres:16-alpine`）7 行故障矩阵 |
| `fault-matrix-postgresql-env.json` | PG 运行环境（容器 id/镜像/端口/docker 版本/URL 脱敏） |
| `fault-matrix-mysql.tsv` | MySQL 8.4.13（Docker `mysql:8`）8 行故障矩阵 |
| `fault-matrix-mysql-env.json` | MySQL 运行环境（同上） |
| `fault-matrix-sqlite.tsv` | SQLite 3.46.0 对照行（7 行，网络类故障 N/A） |
| `fault-matrix-sqlite-env.json` | SQLite 运行环境 |

## TSV 列语义

```
profile_id  product_version  feature  platform  fault_class  probe  status  observed_error_classification  recovery_evidence  detail
```

- `product_version`：运行时真实取证（`SELECT version()` / `SELECT VERSION()` /
  `SELECT sqlite_version()`），不是目录声明。
- `fault_class`：`disconnect` / `restart` / `timeout` / `fatal_exception` /
  `resource_cleanup`。
- `status`：`PASS`（判据成立）/ `FAIL`（偏差，测试即失败且不写产物）/
  `N/A`（环境语义不适用，附说明，不伪造网络故障）。
- `observed_error_classification`：**实际观测**的错误分类
  （`SqlException(state=<SQLState>)` 或稳定变体名）；无错误的场景如实记
  `ok(...)` 说明，不按想象写期望。
- `recovery_evidence`：可复核的恢复事实（连接可复用性、停机窗口时长、
  持久性种子行、容器侧会话计数账本）。

## 实测矩阵结论（2026-11-08，windows/x86_64，单平台事实不外推）

### 错误分类清单（真实观测）

| 故障类 | PostgreSQL 16.15 | MySQL 8.4.13 | SQLite 3.46.0 |
|---|---|---|---|
| 致命异常-语法错 | `42601`，连接可复用 | `42000`，连接可复用 | SQLite 结果码 `1` + 消息 `syntax error`，连接可复用 |
| 致命异常-唯一键冲突 | `23505`，连接可复用 | `23000`，连接可复用 | SQLite 结果码 `1555` + 消息 `UNIQUE constraint failed`，连接可复用 |
| 超时 | `57014`（statement_timeout+pg_sleep），同连接可复用 | 行锁等待 `HY000`（ER_LOCK_WAIT_TIMEOUT 1205），等待连接可复用 | N/A（无服务器超时语义） |
| 断连-在飞 | `57P01`（admin shutdown），死连接后续查询 `08006` EOF | **无错误**：语句被关停中断并以截断结果成功返回，随后死连接 `08006`（os error 10053） | N/A（嵌入式无网络） |
| 断连-停机窗口新连接 | `08006` 连接拒绝 | `08006` 连接拒绝 | N/A |
| 重启 | 恢复后新连接可用（downtime ~0.5s），种子行持久 | 恢复后新连接可用（downtime ~1.5s），种子行持久 | 句柄 close/重开（其重启语义），数据持久 |
| 资源清理 | `pg_stat_activity` 账本 0→3→0 | `processlist` 账本 0→3→0 | 句柄 close+重开可用；无服务端会话台账 |

### 与预期不一致/值得记录的实测发现

1. **MySQL `max_execution_time` 对 `SELECT SLEEP` 只做静默截断**
   （timeout_sleep_truncation 行）：墙钟精确等于配置值（1501ms/1500ms），
   但语句以返回值 1 **成功完成**，不产生服务器错误。因此 MySQL 的
   「超时错误分类」证据由行锁等待探针（`innodb_lock_wait_timeout` +
   `FOR UPDATE` → ER_LOCK_WAIT_TIMEOUT 1205 / SQLState HY000）提供；
   SLEEP 截断行如实记录为 `ok(SELECT SLEEP truncated silently)`。
2. **MySQL 优雅关停期间在飞查询可能「成功返回截断结果」而非报错**
   （disconnect_inflight 行）：`docker stop` 触发 mysqld 优雅关停，在飞
   `SELECT SLEEP(30)` 在 ~2.4s 被中断并返回成功结果（Int(1)），之后连接
   才真正死亡（死连接 `SELECT 1` → `08006` os error 10053）。PostgreSQL
   则如实返回 `57P01`（terminating connection due to administrator
   command）。断连判据因此按库拆成两条真实路径：在飞「错误为连接类」
   或「早于正常时长被截断」，且死连接后续查询必须失败（连接类）。
3. **PG 16 容器侧会话计数必须过滤 `backend_type = 'client backend'`**：
   PG 的 `logical replication launcher` 等后台 worker 会继承 bootstrap
   用户名（实测 usename=druid_fault），按账号过滤会把后台 worker 误计为
   客户端会话（首次运行即因此误报残留）。资源清理账本现在只统计
   client backend 并在探针注释中归因。
4. **SQLite 经 sqlx 上报的是 SQLite 结果码而非 SQLState**（语法错=1、
   唯一键冲突=1555），adapter 未做 SQLite→SQLState 映射；矩阵按消息文本
   判定类别并如实记录观测码。分类保真度缺口登记于
   `.agent-tmp/fault_matrix_defects.txt`（只登记不修）。
5. **MySQL vendor error number 在 adapter 错误分类中丢失**：`code()`
   返回 SQLState（HY000/42000/23000），adapter 将其按整数解析失败后
   `error_code` 恒为 0；1064/1062/1205 等 vendor code 未保留（消息文本
   也不含）。对照 Java Druid 的 vendorCode 语义是保真度缺口，同上登记
   不修。

## 复现方式

```bash
# 三库矩阵（PG/MySQL 自动探测 Docker 并自建一次性容器；SQLite 直接实跑）
cargo test -p druid-wrapper --features sqlx \
  --test sqlx_fault_matrix_contract_test -- --nocapture

# 单库
cargo test -p druid-wrapper --features sqlx \
  --test sqlx_fault_matrix_contract_test postgresql_fault_matrix -- --nocapture
```

注意：`http`/`libsql`/`rbdc` 等 feature 组合由其他在途工作引入，若
workspace 处于中间态，以任务时的工具链快照为准复跑。

## profile 晋升纪律

本目录只登记实测事实：三库 × windows/x86_64 × sqlx provider 的故障行为
证据。单平台/单产品通过不外推；supportStatus 晋升由 9.8 按可复核产物
统一处理。
