# 9.8 驱动 profile 晋升台账（80 profile 逐条对照）

对应任务：`openspec/changes/migration-completion-roadmap/tasks.md` 9.8
「用可复核产物晋升 profile 并更新矩阵报告；验证一个产品或单平台通过不外推全部
产品/平台，未验证项仍保持原状态。」

规格事实源：`openspec/changes/migration-completion-roadmap/specs/driver-evidence-matrix/spec.md`。
基线（9.1）：`docs/verification/migration-completion-20261102/driver-matrix-baseline.md`
与 `driver-profiles-baseline.tsv`（declared 46 / experimental 34 / verified 0 / certified 0）。

## 一、晋升判据（逐条）

按 spec delta 与代码中已落地的状态机，`verified`/`certified` 的晋升必须同时满足：

| # | 判据 | 代码/规格落点 |
|---|---|---|
| J1 | 正向合同：连接、查询、更新、预编译、元数据、类型、NULL、批处理、事务、保存点、取消、关闭、异常分拣 | spec「矩阵覆盖正向和负向合同」；`DriverVerificationRun::validates_contract_checks` 要求 13 项 canonical check |
| J2 | 负能力返回精确错误（非伪造成功） | spec 同上；矩阵 `UNSUPPORTED_CONFIRMED` 行 |
| J3 | 真实宿主实跑产物（NOT_RUN 不计通过） | spec「真实宿主结果不得被忽略替代」 |
| J4 | 故障与恢复证据（断连/重启/超时/致命异常/资源清理） | spec「故障与恢复属于支持证据」 |
| J5 | **证据合同完整性**：platforms 覆盖 linux+macos+windows；runs 覆盖 5 个 target（x86_64-linux-gnu、aarch64-linux-gnu、x86_64-darwin、aarch64-darwin、x86_64-windows-msvc）× 2 个 rust 工具链（"1.95"/"default"）= ≥10 次运行；每次运行含 13 项 canonical contract_checks、40–64 位十六进制 source_revision、以 `https://`/`file:`/`urn:` 开头的 evidence_ref、RFC 3339 passed_at、可选 artifact_sha256（顶层与逐 run 一致） | `driver_verification_evidence.rs::validates_support_contract`（L18–46）、`driver_verification_run.rs::validates`（L26–46） |
| J6 | 清单加载硬校验：`counts_as_supported()`（verified/certified）的 profile 若证据缺失或未通过 J5，`DriverManifest` 加载直接报 `InvalidManifest`，内置注册中心不可用 | `driver_manifest.rs::validate_profile_contract`（L83–105） |
| J7 | 能力最低合同：verified profile 必须 query/update/prepared/transactions（HttpSql 除外）全部为 true | `driver_manifest.rs` L85–95 |
| J8 | 平台边界：单一平台通过只能声明该具体边界，不得外推全平台 | spec「支持数量和平台范围保持真实」Scenario「仅在 SQLite 或单平台验证」；9.1 基线约束「目录存在、工厂实现、SQLite 路由或**单一平台测试都不能晋升 supportStatus**」 |

**状态粒度事实**：`DriverSupportStatus`（`driver_support_status.rs`）是**产品级**单值枚举
（declared/experimental/verified/certified），profile 上没有平台维度；平台维度只存在于
evidence 对象内部，且 J5 要求其**全量覆盖三 OS 平台**后才算有效。即：不存在
「verified on windows only」的合法表达。

## 二、本轮既有可复核产物清单（全部 windows/x86_64 单平台）

| 产物 | 覆盖 profile | 实测产品/版本 | 内容 |
|---|---|---|---|
| `driver-matrix/sqlite-sqlx-real-results.tsv` + `-env.json` | sqlite (sqlx) | SQLite 3.46.0（嵌入式） | 13 正向 PASS + 3 边界 + 5 负能量 UNSUPPORTED_CONFIRMED |
| `driver-matrix/postgresql-sqlx-real-results.tsv` + `-env.json` | postgresql (sqlx) | PostgreSQL 16.15（Docker postgres:16-alpine） | 同套 21 行 |
| `driver-matrix/mysql-sqlx-real-results.tsv` + `-env.json` | mysql (sqlx) | MySQL 8.4.13（Docker mysql:8） | 同套 21 行 |
| `driver-matrix/driver-matrix-results-9.3.tsv` | 全部 80 | 三库实跑（39 PASS），其余 77 profile × 13 能力 = 1001 NOT_RUN | 9.2 口径 runner 快照 |
| `driver-matrix/toasty-real-results.tsv` + `-env.json` | （无 manifest profile，见 §5） | SQLite 3.46.0 经 toasty-driver-sqlite | 21 行（13 正向 + 边界 + 5 负能量） |
| `driver-matrix/duckdb-real-results.tsv` + `-env.json` | duckdb (native) | DuckDB v1.5.6（duckdb-rs bundled） | 20 行（事务/保存点按负能量验证） |
| `driver-matrix/http-sql-real-results.tsv` + `-env.json` | rqlite (http_sql) | rqlite v10.6.6（内嵌 SQLite 3.53.4，Docker） | 22 行（含 D1 缺陷行，修复后 bytes 往返已精确） |
| `driver-matrix/sqlx-bb8-external-pool-results.tsv` + `-env.json` | （非 profile，池包装层） | SQLite 3.46.0 + bb8 0.8.6 | 10 行 own:*/canonical:* 分组 |
| `driver-matrix/sqlx-deadpool-external-pool-results.tsv` + `-env.json` | （非 profile，池包装层） | SQLite 3.46.0 + deadpool 0.12.3 | 11 行 |
| `driver-matrix/libsql-NOT_RUN.json` | turso (libsql-native) | — 未实跑 | NOT_RUN 纪律登记（远程 Hrana-only，无可达服务端） |
| `driver-matrix/rbdc-NOT_RUN.json` | （rbdc 驱动族，无 profile） | — 未实跑 | NOT_RUN 纪律登记（依赖不兼容取证） |
| `driver-matrix/fault-matrix/fault-matrix-{postgresql,mysql,sqlite}.tsv` + `-env.json` | postgresql / mysql / sqlite (sqlx) | 同三库真实实例 | 22 行故障矩阵（断连/重启/超时/致命异常/资源清理） |

## 三、逐 profile 台账（80 条）

> 「判据缺口」列使用 §一 编号。「平台」列全部为 windows/x86_64（唯一实测平台）。
> 结论只有两种：`保持原状态`（全部如此）与 `晋升`（本轮 0 条，原因见 §四）。

### 3.1 sqlx runtime（34 个，全部 experimental）

| profile | 当前状态 | 实测产物 | 实测产品/版本 | 判据缺口 | 结论 |
|---|---|---|---|---|---|
| sqlite | experimental | sqlite-sqlx-real-*.tsv/json + fault-matrix-sqlite.* + bb8/deadpool 池产物 | SQLite 3.46.0 | J5（单平台，无 5 target × 2 工具链证据）、J4 部分覆盖（SQLite 网络类 N/A） | 保持 experimental |
| postgresql | experimental | postgresql-sqlx-real-*.tsv/json + fault-matrix-postgresql.* | PostgreSQL 16.15 | J5（单平台） | 保持 experimental |
| mysql | experimental | mysql-sqlx-real-*.tsv/json + fault-matrix-mysql.* | MySQL 8.4.13 | J5（单平台）；MySQL 超时/关停语义边界已如实登记 | 保持 experimental |
| mariadb | experimental | 无产品级产物（仅 9.3 runner 1001 NOT_RUN） | 未实测 | J3/J5 | 保持 experimental |
| tidb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| oceanbase-mysql | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| polardb-mysql | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| tdsql-mysql | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| greatsql | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| doris | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| starrocks | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| selectdb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| goldendb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| drds | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| polardb-x | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| analyticdb-mysql | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| manticore-search | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| cockroachdb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| redshift | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| opengauss | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| yugabytedb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| greenplum | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| cloudberry | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| gaussdb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| kingbase | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| highgo | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| uxdb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| vastbase | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| edb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| hologres | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| kwdb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| questdb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| timescaledb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |
| cratedb | experimental | 无 | 未实测 | J3/J5 | 保持 experimental |

说明：除 sqlite/postgresql/mysql 外的 31 个 sqlx profile 的 `experimental` 是目录设计
期按 mysql/postgresql **协议族**授予的存量状态（早于证据矩阵），并非 9.8 所升；
本轮不回溯降级（超出 9.8「晋升」范围），但按 J8 该状态不构成任何产品级运行声明，
且 9.3 runner 中这些 profile 全部为 1001 行 NOT_RUN 的组成部分。

### 3.2 jdbc_agent runtime（42 个，全部 declared）

| profile | 当前状态 | 实测产物 | 判据缺口 | 结论 |
|---|---|---|---|---|
| h2 | declared | 无 9.x 矩阵产物（另有 3.7 方法证据线 JDBC Agent H2 34 行，属方法符合性而非本矩阵合同，且无 evidence 对象） | J3/J4/J5 | 保持 declared |
| hsqldb | declared | 无（runner NOT_RUN） | J3/J5 | 保持 declared |
| access | declared | 无 | J3/J5 | 保持 declared |
| derby | declared | 无 | J3/J5 | 保持 declared |
| firebird | declared | 无 | J3/J5 | 保持 declared |
| oracle | declared | 无 | J3/J5 | 保持 declared |
| oceanbase-oracle | declared | 无 | J3/J5 | 保持 declared |
| dameng | declared | 无 | J3/J5 | 保持 declared |
| yashandb | declared | 无 | J3/J5 | 保持 declared |
| gbase8a | declared | 无 | J3/J5 | 保持 declared |
| gbase8s | declared | 无 | J3/J5 | 保持 declared |
| xugudb | declared | 无 | J3/J5 | 保持 declared |
| oscar | declared | 无 | J3/J5 | 保持 declared |
| sundb | declared | 无 | J3/J5 | 保持 declared |
| iris | declared | 无 | J3/J5 | 保持 declared |
| sap-hana | declared | 无 | J3/J5 | 保持 declared |
| db2 | declared | 无 | J3/J5 | 保持 declared |
| informix | declared | 无 | J3/J5 | 保持 declared |
| db2-for-i | declared | 无 | J3/J5 | 保持 declared |
| sap-maxdb | declared | 无 | J3/J5 | 保持 declared |
| sqlserver | declared | 无 | J3/J5 | 保持 declared |
| azure-sql | declared | 无 | J3/J5 | 保持 declared |
| azure-synapse | declared | 无 | J3/J5 | 保持 declared |
| sybase-ase | declared | 无 | J3/J5 | 保持 declared |
| clickhouse | declared | 无 | J3/J5 | 保持 declared |
| databend | declared | 无 | J3/J5 | 保持 declared |
| databricks-sql | declared | 无 | J3/J5 | 保持 declared |
| snowflake | declared | 无 | J3/J5 | 保持 declared |
| teradata | declared | 无 | J3/J5 | 保持 declared |
| vertica | declared | 无 | J3/J5 | 保持 declared |
| exasol | declared | 无 | J3/J5 | 保持 declared |
| trino | declared | 无 | J3/J5 | 保持 declared |
| prestosql | declared | 无 | J3/J5 | 保持 declared |
| hive | declared | 无 | J3/J5 | 保持 declared |
| spark-sql | declared | 无 | J3/J5 | 保持 declared |
| bigquery | declared | 无 | J3/J5 | 保持 declared |
| kylin | declared | 无 | J3/J5 | 保持 declared |
| phoenix | declared | 无 | J3/J5 | 保持 declared |
| impala | declared | 无 | J3/J5 | 保持 declared |
| athena | declared | 无 | J3/J5 | 保持 declared |
| maxcompute | declared | 无 | J3/J5 | 保持 declared |
| tdengine | declared | 无 | J3/J5 | 保持 declared |

### 3.3 native / http_sql runtime（4 个）

| profile | 当前状态 | 实测产物 | 实测产品/版本 | 判据缺口 | 结论 |
|---|---|---|---|---|---|
| duckdb | declared | duckdb-real-*.tsv/json（20 行，13 正向中 11 PASS + 事务/保存点负能量 UNSUPPORTED_CONFIRMED + 5 负能量） | DuckDB v1.5.6 | J5（单平台）；若准许 declared→experimental 亦受 J8「单一平台测试不能晋升 supportStatus」约束 | 保持 declared |
| turso | declared | libsql-NOT_RUN.json（未实跑，远程 Hrana-only 无可达服务端） | 未实测 | J3（NOT_RUN 明确不计通过） | 保持 declared |
| rqlite | declared | http-sql-real-*.tsv/json（22 行） | rqlite v10.6.6 / SQLite 引擎 3.53.4 | J5（单平台）；J8 同上；另 D1 bytes 缺陷已修复但 D3/D4 边界仍在 | 保持 declared |
| cloudflare-d1 | declared | 无（仅工厂注册，无任何真实运行） | 未实测 | J3（spec 场景「仅有目录、注册表或连接工厂」） | 保持 declared |

### 3.4 非 profile 实体（不计入 80）

| 实体 | 产物 | 处理 |
|---|---|---|
| toasty-sqlite（toasty 驱动路径，`toasty-real-*.tsv/json` 自称 profile_id） | 21 行真实合同 | **manifest 中不存在该 profile**（catalog 80 条中无 toasty）；无可晋升对象。登记为目录缺口，见 §六 |
| sqlx-bb8 / sqlx-deadpool（外部池包装，9.6） | 10/11 行 own:*/canonical:* | 池层不是数据库产品 profile，无 supportStatus；产物间接支撑 sqlite (sqlx) 的 J4/J1 证据 |
| rbdc 驱动族 | rbdc-NOT_RUN.json | 无 profile；NOT_RUN 不晋升 |

## 四、晋升执行结果与原因分类

**本轮晋升 0 条，80 条全部保持原状态**（manifest 未改动，supported_count 仍为 0，
符合 9.1 基线「supported_count() 当前必须为 0」约束）。

原因分类计数（80 条）：

| 原因类别 | 数量 | 说明 |
|---|---|---:|
| 证据完整但仅单平台（J5/J8 粒度限制） | 3 | sqlite / postgresql / mysql (sqlx)：13 正向 PASS + 负能量精确 + 故障矩阵齐备，但全部只有 windows/x86_64；verified 所需 5 target × 2 rust 工具链 × 3 OS 平台证据不存在 |
| 有真实单平台产物、状态可下一段但受同一粒度限制（J5/J8） | 2 | duckdb / rqlite：declared→experimental 的依据同样来自单平台测试，被 9.1 基线约束与 spec「仅在单平台验证」场景同等禁止 |
| 仅有目录/注册表/工厂，无真实运行（J3，spec 场景一） | 43 | 41 个未实测 jdbc_agent profile + cloudflare-d1 + turso（NOT_RUN） |
| 存量 experimental 无产品级运行产物（J3/J8，不回溯降级） | 31 | mariadb、tidb、doris 等 sqlx 协议族成员：experimental 为目录设计期状态，9.8 不据此晋升也不降级 |
| 非 profile 实体（不适用） | 1 | toasty-sqlite（manifest 无此 profile，另行登记目录缺口） |
| **合计** | **80** | |

**为什么不"补齐"证据后晋升 verified**：J5 证据合同的每个字段都可复核（平台、target、
工具链、source_revision、evidence_ref、逐 run 13 项 canonical check）。当前仓库不存在
Linux/macOS 运行、双工具链矩阵、CI evidence_ref 与 artifact SHA；凭空填写即伪造证据，
违反 spec「真实宿主结果不得被忽略替代」与本任务「不外推」的硬约束。且即便填写不完整
证据，J6 会让 `DriverManifest::builtin()` 直接加载失败（InvalidManifest），破坏内置
注册中心与其全部消费者——这是状态机自身的防伪设计，不是实现缺陷。

## 五、粒度限制结论（诚实结论）

`DriverSupportStatus` 是产品级单值，profile 状态机上不存在
「verified（限 windows/x86_64 × PostgreSQL 16.15 × sqlx）」的合法表达：
- 晋升到 verified/certified = 对全平台声称（外推），被 J5/J6/J8 三重禁止；
- declared→experimental 的现有语义（目录存量用法：适配器实现 + 协议族预期）没有
  平台维度，单平台运行证据无法以平台限定方式落入该字段；
- 因此**所有 80 条维持原状态是当前数据模型下唯一诚实的执行结果**。

## 六、建议（不在本轮实施，不改数据结构）

1. **新增 (profile, platform, product_version, provider) 维度的证据台账**：建议在
   `DriverVerificationEvidence`/manifest 中允许 `verified_scoped` 类表达——例如顶层
   `supportStatus` 保持不变，另设逐平台 `platformEvidence` 列表（复用现有
   `DriverVerificationRun`：target/database_version/rust_version/contract_checks/
   source_revision/evidence_ref），使「该平台已验证」与「公开支持数量（全平台
   verified/certified）」两个口径分离。公开支持计数仍只统计全平台 verified/certified。
2. **evidence_ref 与产物绑定**：矩阵产物目前落 docs/ 目录（file: 引用即可满足
   `is_evidence_reference`）；跨平台补证时应在 CI 产物（https://）中固化
   `driver-matrix-results-9.3.tsv` 同构输出，避免报告与证据脱钩。
3. **catalog 缺口**：toasty-sqlite 有完整单平台合同产物但无 manifest profile；
   rbdc 驱动族因依赖不兼容无 profile。是否纳入目录应由独立的目录变更提案决定
  （涉及 80-profile 基线与 baseline 计数），不在 9.8 晋升范围内。
4. **存量 experimental 回填**：31 个仅有协议族依据的 sqlx experimental profile，
   建议后续按 §六.1 的平台维度逐产品补证或显式降级，避免「experimental」被读成
   产品级运行声明。
5. **单平台已测边界的忠实记录位置**：sqlite/postgresql/mysql 的实测平台、版本与
   能力/故障边界已在本目录 `*-real-env.json`、`*-real-results.tsv`、`fault-matrix/`
   与 README 中按「单平台事实，不外推」登记——在状态机补平台维度之前，这里就是
   该边界的规范落点。

## 七、静态核对与验证证据

- manifest 未改动：`git status` 对 `crates/druid-wrapper/assets/database-drivers.manifest.json`
  无差异（本轮零晋升 ⇒ 无需触碰 profile 状态定义文件）。
- 状态机防伪路径复核：`driver_verification_evidence.rs` L18–46（三平台 + 5 target ×
  2 rust 版本全等收敛）、`driver_verification_run.rs` L26–92（13 项 canonical check、
  source_revision/evidence_ref/passed_at 形参校验）、`driver_manifest.rs` L83–105
  （verified 无全量证据 ⇒ InvalidManifest）。
- 测试影响复核：`task6_driver_registry_test_parity.rs` 仅断言内置目录
  `declared > 0`（L103–109），未硬编码 46/34 分布计数；零晋升不触碰任何测试。
- 运行验证：`cargo run -p druid-test --bin driver_profile_baseline -- --output
  <driver-matrix>/driver-profiles-baseline-9.8-recheck.tsv`（重跑结果与本台账一致，
  declared=46 experimental=34 supported=0；见 driver-matrix 目录回执文件）。
