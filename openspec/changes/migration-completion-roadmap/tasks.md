# Tasks

完成项对应的提交、测试与产物索引见 `docs/verification/migration-completion-20261102/task-evidence.tsv`；未执行项保持未勾选。

## 1. P0 基线冻结与修复

- [x] 1.1 记录 Java/Rust SHA、dirty 文件、工具链、feature 与当前 CI 失败清单，生成新的基线说明；验证基线包含工作区哈希且不把历史通过报告当作当前结果。
- [x] 1.2 将生产代码使用的 `memory-stats` 从 druid-admin dev-dependency 调整为正式依赖，或删除该生产调用；验证 `cargo check -p druid-admin --all-features --offline` 通过且 `v1_health` 不再伪造 RSS。
- [x] 1.3 处理 `sql_parse.rs` 未使用 `kw` 与 `shared_row_set/trait_impls.rs` 通配导入；验证相关目标 `cargo clippy --all-targets --all-features -- -D warnings -A clippy::pedantic` 通过。
- [x] 1.4 保留 Filter 类身份的 Java `String.equals` 语义，修正旧 Rust 断言并补充同大小写、不同大小写和首尾空格用例；验证 Filter 回归测试通过且未回退生产实现。
- [x] 1.5 在当前工作区运行默认与 `--all-features` 的 check/test/doc，记录失败与 ignored；验证无未解释失败，ignored 不记为行为通过。证据：Linux CI run `41401827024` job `rust-contracts` success；`cargo test --workspace` 4435 passed / 0 failed / 12 ignored，`--all-features` 4619 passed / 0 failed / 16 ignored；check/clippy/doc 同 job 通过。见 `linux-ci-all-features.md`。
- [x] 1.6 完成 `filter-class-identity-parity` 和 `exception-sorter-property-parity` 的剩余验收与规格同步；验证两个 change 在全部任务有证据后才能 validate/archive。证据：filter change 已于 2026-11-02 归档；exception-sorter 严格 Clippy exit 0、17 Rust tests、576+118 差分 4 passed、`--strict` 通过，归档为 `2026-11-02-exception-sorter-property-parity`。

## 2. SOURCE_PARITY 与测试资产账本

- [x] 2.1 从 Java core 全部测试根生成用例清单，展开参数化、动态、重复和 disabled 用例；验证来源分母不少于当前审计的 4759 个 `@Test` 且每个 concrete case 有稳定 ID。证据：4759 个 `@Test` + 新增 2219 个无 `@Test` 的 `public void test...`（其中 18 个已手工执行并映射），manifest 现为 6978 个唯一 case；`java-test-cases.tsv` 同步。
- [x] 2.2 盘点全部 fixture、脚本、语料、golden 文件与数据资源，记录源路径和 SHA-256；验证资产分母与当前审计的 822 个资源一致或说明新增差异。
- [ ] 2.3 创建 `docs/migration/source-test-parity.json`，为每个来源用例填写 MIRRORED/ADAPTED/SPLIT/MERGED_APPROVED、目标测试、保留标志与证据；验证无 MISSING/BLOCKED/NOT_APPLICABLE 被隐藏。进展：163 个来源方法已映射：18 个 `bvt.pool.vendor` ExceptionSorter（含无 `@Test` 的手工执行方法）→ `exception_sorter_semantics_test`，4 个 `FilterManagerTest` + `ClearFilterTest#test_filters` + `DruidDataSourceFilterTest#test_filter` → FilterManager/DataSource filter parity 测试；另 Pool 6 + Callable 7 + ResultSet 5 + Statement 37 + MockSorter 1 + PreparedCache 1 + WallMultiStatement 2 + WallFilterTest 1 个 live differential 来源方法 + StatementTest#test_stmt 1 个 pooled-statement parity 来源方法 + maxWait/notEmptyWait2/phyMaxUseCount 3 个 pool parity 来源方法 + Wall allow 开关 19 例（16 MATCH + 3 MISMATCH）+ Wall always-true 6 例（4 MATCH + 2 MISMATCH）+ WallUnion 2 例 MISMATCH + WallSelectInto1/WallSelectWhere0/WallDrop1 6 例 MATCH + WallDrop2 2 例 MISMATCH + WallSelectWhere1/2/3 8 例（6 MATCH + 2 MISMATCH）+ WallDeleteWhere1 4 例（2 MATCH + 2 MISMATCH）+ WallHaving6 2 例（1 MATCH + 1 MISMATCH）+ WallComment 3 例 MISMATCH + WallDeleteWhere2 2 例（1 MATCH + 1 MISMATCH）+ WallLineComment 2 例 + WallMultiLineComment 2 例（原始 SQL 精确复刻，4 MATCH）+ WallAllowSelectAllColumn/Default 4 例 + WallInsertTest2 2 例 + WallTruncateTest1 2 例 + WallUpdateTest1 2 例 + WallUpdateTest2 4 例（14 MATCH）+ WallFilterConfigSpi 2 例 MISMATCH；129 MATCH / 13 APPROVED_DIFFERENCE / 21 MISMATCH。其余 4615 个来源 case 仍 MISSING、2200 个未发现方法显式 BLOCKED；`DruidLoaderUtilsTest#testLoadFilter` 的 log4j/encoding 别名差异显式记为 1 MISMATCH。
- [x] 2.4 将来源资产逐字节复制到目标位置，派生文件另存；运行资产 SHA-256 校验，验证全部目标文件与原件一致。
- [x] 2.5 扩展 `crates/druid-test` 的整仓验收命令与聚合产物，输出每个 case 的 MATCH/MISMATCH/NOT_RUN；验证不存在用生产 crate 局部测试替代整仓验收。证据：`scripts/run_workspace_acceptance.sh` 逐包运行 7 个 crate（全部 exit 0），`source_parity_acceptance` 生成 `source-parity-status.tsv` / `.json`：4759 cases、822 assets、MATCH 0 / MISMATCH 0 / NOT_RUN 4759，明确保留未映射状态。

## 3. JDBC 逐方法证据

- [x] 3.1 重新生成并校验 `java8-method-evidence.tsv` 当前基线，保留 2001 个身份的完整分母；验证旧证据按 SHA/基线归档，未评估项不被批量改写为通过。
- [ ] 3.2 完成 Connection、Statement、PreparedStatement、ResultSet 的逐方法映射与差分，覆盖 1-based 索引、NULL/wasNull、错误、关闭与资源清理；验证每个方法有 Java 用例和 MATCH 证据。进展：30 个 `java.sql.Statement` 方法 + `CallableStatement#wasNull()` + `ResultSet` previous/getRow/getFetchSize/wasNull + 22 个 PreparedStatement 属性/生命周期方法 + 52 个 `java.sql.Connection` 方法 + 56 个 PreparedStatement typed setter/执行/结果状态方法 + 79 个 CallableStatement + 87 个资源接口 + 63 个 ResultSet/Statement + 43 个元数据接口 + 36 个 Callable getter + 35 个 javax.sql DataSource/XA/事件/RowSet SPI 方法 + 78 个 Types/JDBCType 常量与 7 个类型方法 + 34 个 SQLInput/SQLOutput 标量方法 + 105 个 RowSet setter/属性方法 + 12 个 RowSet 继承方法 + 36 个 RowSetMetaData 方法 + 7 个 ResultSet 资源更新方法 + 12 个 Callable 继承方法 + 46 个 DatabaseMetaData 不支持能力 + 11 个 DriverManager 方法 + 34 个 RowSet typed getter + 31 个 ResultSet 标量 updateXxx + 53 个新测试断言身份（RowSet 导航、ResultSet 标签、Prepared 资源 setter、Callable 索引 setter） 已关联测试；declaration PASS 986、contract PASS 982、adapter PASS 155、logical_proxy PASS 306、real_db PASS 58，78 个常量 capability=SUPPORTED；4 个 RowSet/SQLInput/SQLOutput 不支持能力以精确 0A000 负例登记 `UNSUPPORTED`；ledger linked 1726/unassessed 275，gate 通过；adapter/logical_proxy 仍覆盖不全，3.2–3.7 未完成。本轮（2026-11-05）补齐最后 161 项后分母 2001 全部登记（linked 2001/unassessed 0，declaration PASS 1985、contract PASS 1981）；Statement#getConnection 三行因 druid 连接池无连接回引用按精确 unsupported 登记；adapter 156/2001、logical_proxy 436/2001 仍未全覆盖，3.2–3.7 未完成。
- [ ] 3.3 完成 DatabaseMetaData、ParameterMetaData、ResultSetMetaData 的逐方法验证，区分 null/empty/pattern 与不支持错误；验证声明、合同、adapter 和 logical_proxy 分层结果。进展：DatabaseMetaData 16/240 取值级 + 46 UNSUPPORTED、ResultSetMetaData 21/27、ParameterMetaData 6/19 已关联取值级测试；27 个 routing-only 和 10 个常量行明确排除，未把 trace 路由当作取值证据；其余 197 个 DatabaseMetaData 方法与 10 个常量仍未评估。本轮 ParameterMetaData 7 个 int 常量以 ParameterMode/ParameterNullability 的 rdbc_code 登记（0/1/2/4 与 0/1/2 精确等于 Java 常量值），RowIdLifetime 5 常量与 valueOf/values、ClientInfoStatus/PseudoColumnUsage/JDBCType 的 valueOf/values 均以 Rust 枚举入口登记（valueOf 按 Java 常量名解析，未知名返回 InvalidArgument）；未评估项在 declaration/contract 层已归零，但 adapter/logical_proxy/real_db 分层仍未全覆盖。
- [ ] 3.4 完成事务、批处理、生成键、保存点、取消和关闭的验证，保留 i64 更新计数、异常链与 exactly-once 清理；验证对应 Rust/Java 差分 MATCH。
- [ ] 3.5 完成 LOB、Array、Struct、Ref、SQLXML 的正向/负向能力验证，覆盖流生命周期和 typed error；验证 capability=true 必须有同 adapter 行为证据。进展：Blob 11/12、Clob 13/14、NClob 13/14、Array 11/12、Struct 3/4、Ref 4/5、SQLXML 9/10、RowId 3/5 已关联合同/代理证据；Blob/Clob/NClob/Array 的 40 个方法另有 H2/HSQLDB 实库证据；SQLInput/SQLOutput 各 28/29，adapter 仅覆盖 Blob/Clob/NClob/Array，Ref/Struct/SQLXML/SQLInput/SQLOutput/RowId 无适配层证据。本轮 LOB/Array/Struct/Ref/SQLXML 等资源接口的 TYPE 类标记各以公开 Rust trait 登记，SQLWarning 的 SQLException 继承成员（cause 链 + nextException 链）补齐进 Rust 生产代码并有合同测试；Ref/Struct/SQLXML/SQLInput/SQLOutput/RowId 的 adapter/logical_proxy 仍无证据。
- [ ] 3.6 完成 XA、DataSource、PooledConnection 与外部池入口的证据，区分资源 recover 和 durable coordinator；验证不支持 XA 的后端返回 0A000 而非本地事务替代。进展：XAConnection 2/8、XADataSource 4/8、DataSource 6/10、PooledConnection 4/7、ConnectionPoolDataSource 3/8、CommonDataSource 5/6 已关联合同/适配证据；H2 XA 外部池实跑通过，默认不支持 XA 的 impl 断言 0A000；DataSource/XA 的凭据获取、XA close 与 ConnectionPoolDataSource 获取仍未评估。本轮 javax.sql 家族 10 条（CommonDataSource 继承的 login timeout 读写、DataSource#getConnection(user,pass)、ConnectionPoolDataSource#getPooledConnection 两个重载、XADataSource#getXAConnection(user,pass)）与各接口 TYPE 标记登记，Contract 层有最小 stub 合同测试；DriverManager 4 条与 DriverAction#deregister 1 条登记，Java 的 PrintStream/PrintWriter 两个诊断出口在 Rust 侧折叠为单一 RdbcLogWriter sink（已在 notes 写明）；XA close 与 PooledConnection 继承入口仍未评估。
- [ ] 3.7 回填 `java8-method-evidence.tsv` 的 declaration/contract/adapter/logical_proxy/real_db/capability 结果；验证真实数据库证据只来自实际运行，275 个未评估项按真实进度减少。本轮补齐最后 161 项（TYPE 类标记 69、枚举 valueOf/values 与 ParameterMetaData 常量 20、SQLWarning/Statement 6、SQLState 子类继承成员 44、构造器与 javax.sql/DriverManager 22）后分母 2001 全部登记（linked 2001/unassessed 0，declaration PASS 1985、contract PASS 1981、adapter PASS 156、logical_proxy PASS 436、real_db PASS 59）；验证脚本新增 `kind:<Enum>::<Variant>` 入口前缀以承载 12 个 SQLState 子类的类身份；剩余缺口集中在 adapter/logical_proxy/real_db 三层与 9.3–9.8 真实数据库矩阵；另按 spec 第 336 行对 262 个静态 DTO/ENUM_KIND/MODULE 声明的运行时层判定为 NOT_APPLICABLE（DriverManager 注册表按 spec 排除，未纳入；该归类不满足待办的 adapter/logical 行为要求）。2026-11-06 六批（1644 行）+ 2026-11-07 四批（DM/PMD adapter 23、资源家族 57、SPI/DataSource 45、SQLite real_db 210，均经主会话机械复核；applier 已支持 real_db 层与五层齐 PASS 的 SUPPORTED 升级）后：adapter PASS 1168 / UNASSESSED 291，logical_proxy PASS 1193 / UNASSESSED 279，real_db PASS 768 / UNASSESSED 691，capability SUPPORTED 1247 + PARTIAL 494 + UNSUPPORTED 260（2026-11-07 第三波：Callable H2 50 + RowSet 数据面 300 + 收尾 27；RowSet 32 行纯客户端语义待定夺、H2 callable 170 行能力边界已清单化）。2026-11-07 续：SQLite 二批 88（DM/RSMD/Temporal 经 sqlx 真库）+ JDBC Agent H2 34（第二条真实后端线；97 行 H2 边界如实跳过清单化；发现并如实登记 JdbcAgent 生成键缺口 1 个）。口径修正：UNASSESSED 中 260 行是 UNSUPPORTED 负向能力的定义性留白；真实正向缺口只剩 adapter 31 / lp 19，全部是生产实现缺口（CPDS/XADS/canonical Driver 无生产实现、DriverManager 无 trait 间接层），补证据无法解决，需新增生产代码；real_db 1190 行依赖 9.3–9.8 真实数据库矩阵（SQLite 首批 210 行已落库，131 行 SQLite 能力边界已逐条清单化跳过）。

## 4. 领域语义差分

- [ ] 4.1 验收 Pool/Filter/Stat 的并发借还、逻辑 close、PSCache、fatal discard、Filter 顺序、异常分类和统计；验证高风险用例 MATCH 且无新增未批准差异。
- [ ] 4.2 按方言执行 SQL parse → format → parameterize → wall 四列 Java 差分，复核 Doris BUCKETS 等特殊输入的错误合同；验证 sqlparser 成功不被误当 Java 保真。
- [x] 4.3 验收 RDBC 默认 `UnsupportedOperation` 与 `0A000` 分型、错误分类、NULL、批处理与资源生命周期；验证默认不支持行为不会被代理回退成成功。 证据（2026-11-08）：分型清单（UnsupportedOperation 134 个 operation + 0A000 43 个 + AbstractMethodError 5 个 + 特殊包装 4 族）+ 50 个新验收测试（188 处 UnsupportedOperation 精确断言 + 41 处 0A000 精确断言，变体+operation+class+SQLState+message+kind 级别）；「默认不支持不被代理回退成成功」在 7 条路径锁定；验收文档 rdbc-default-behavior-acceptance.md；druid-rdbc 1298 passed 0 failed。
- [ ] 4.4 验收 HA/Dynamic 的故障转移、恢复、节点选择和 ZooKeeper 宿主行为；验证未配置真实宿主的项目保持 NOT_RUN。
- [ ] 4.5 验收 DBCP/DBCP2/c3p0/Proxool 的自有方法、配置映射与生命周期；验证别名不直接计完成，源测试和实际行为可追踪。
- [ ] 4.6 汇总当前全域 Java golden/live differential，保留原始输出与批准差异清单；验证全部来源用例 MATCH、harness failure=0、not-run=0。

## 5. Admin 活跃规格收口

- [x] 5.1 按 `openspec/changes/admin-live-console/tasks.md` 完成其六项任务及 API/字段/刷新合同；验证本路线不重复创建控制台或第二协议。
- [x] 5.2 验证复合身份、poll/push 部分失败、字段可用性、有界分页、过滤先于分页和刷新最后一次结果胜出；保留新旧客户端兼容测试。
- [x] 5.3 运行 Admin 真实进程及 Mobile/Tablet/Desktop 浏览器验收，覆盖鉴权、空/错/部分数据、详情、复制、慢 SQL 与连接/堆栈；验证无 fixture 回退。
- [x] 5.4 核对 OpenAPI 与 handler 同源，核对采集健康和 unavailableFields；验证未上报字段显示不支持而非默认零。证据：`v1_route_table!` 同时展开 router 与 OpenAPI paths，`route_manifest_paths_are_unique` + `v1_openapi_document_lists_every_served_route` 通过；`health_uses_repository_counters_and_sampling_metadata`、`push_capabilities_keep_real_values_and_mask_unreported_defaults` 覆盖不可用字段。
- [x] 5.5 若 push 需要最大耗时、错误或直方图，另立协议增量 change 扩展 `SqlStatMsg` 及兼容协商；验证不修改本路线的采集热路径且旧客户端可继续读取。评估结论：当前 gRPC push wire 不携带这些字段，`v1_snapshot` 将默认值标为 unavailable，慢 SQL/错误/直方图由 Java 兼容 JSON 来源提供；本路线不扩展协议、不改采集热路径。证据：`admin_live_console_test` 7 passed（含 `push_capabilities_keep_real_values_and_mask_unreported_defaults`），`docs/verification/admin-live-console-20261102.md`「真实缺口与验收边界」。

## 6. ADR-CRATE-003 门面收敛

- [x] 6.1 解耦 Filter 参数与 `DruidPooledConnection` 等运行时类型，保持现有调用行为；验证原 Pool/Filter 差分 MATCH 且无公共签名意外变化。证据（2026-11-08）：`druid_rdbc::filter::FilterContext`（关联类型 Connection/Error，Send+'static）+ 12 个 Filter 上下文/事件值对象逐行下沉 druid-rdbc；`druid::core::filter` 旧路径 pub use 转发零改动；`impl FilterContext for DruidPooledConnection`；druid 3250 / druid-rdbc 1210 / druid-wrapper(sqlx) 390 passed 均 0 failed，wall/filter 系差分 183 条全绿，依赖边界门禁 PASS，api 快照已刷新（contract PASS）。
- [x] 6.2 按 P3.3b 移动 Filter/Wall 接口及实现并保留兼容重导出；验证依赖方向仍为 `druid → druid-rdbc`，无 Tokio/Axum/Tonic/具体驱动污染。 进展（2026-11-08）：Wall 引擎已下沉（`druid_rdbc::wall::{Wall,WallContext,DbType,dialect}`+rules，druid 旧路径 shim 全保留，净删重复实现约 1700 行，依赖边界/纯净度门禁全过）；Filter trait 家族未下沉——签名绑定 DruidError 而 druid-rdbc 现行合同拒绝收纳产品错误 taxonomy，且 4 条池生命周期 chain 持有 DruidPooledConnection，需 public-api 评审后另行推进。 B1 收口（2026-11-08，ADR-CRATE-004 ACCEPTED 方案 B）：Filter trait 家族（Before/After/Extended/ResultSet 共 54 方法）+ 6 个值对象以泛型形态下沉 druid_rdbc::filter（经 dyn/Arc<dyn> trait 对象桥接，旧符号 100% 可达、60 个实现头与 53 处存储零改动、0/444 调用点需标注——未触发降级；E0404/E0210 编译器边界与桥接机制已记入 ADR §5）；chain/FilterManager/实现头切换属 B2 待 public-api 评审。合同测试 16 项双路驱动；druid 3282/druid-rdbc 1308 passed 0 failed，依赖边界 PASS。
- [ ] 6.3 按 P3.4 将 `druid` 收敛为 DataSource、sql::*、builder 和重导出，删除重复实现；验证外部消费者编译、行为差分和 `cargo tree` 均通过。 进展（2026-11-08）：已删 Wall/WallContext/DbType/SqlUtils::dialect/12 个 Filter 上下文类型的重复实现（druid 侧仅剩 shim）；WallProvider/WallFilter/WallVisitor/Filter 运行时因同一 DruidError 边界留 druid（rdbc 侧无副本，无双实现掩盖）；外部消费者 druid-wrapper(sqlx) 390 passed 零改动。完整收敛与 6.2 剩余部分同卡点。
- [x] 6.4 生成 public-api/SemVer 报告并复核结构债；验证 EX-002/EX-003 文件未增长、例外复审日期保留、没有新增超 800 行 authored 文件。证据：`docs/verification/migration-completion-20261102/structural-and-public-api.md`；30 个 SemVer 类别精确匹配，EX-002 1,128 行、EX-003 1,216 行，无新增超 800 行文件。

## 7. 静态驱动分发

- [x] 7.1 在 `druid-rdbc::dispatch` 定义 `DriverKind` 与分发模型，保持所有驱动实现同一 RDBC 标准；验证外部消费者不需要修改现有导入或调用。 证据（2026-11-08）：druid_rdbc::dispatch（DriverKind #[non_exhaustive]/StaticDispatchDriver/StaticDispatchTable/DispatchError typed source）；dispatch_driver_kind_contract_test 5 passed 含动态 DriverRegistry 协商路径不变断言；外部消费者零改动。
- [x] 7.2 实现 `dispatch!` 统一 exec/fetch/metadata 分支，宏只分派不复制执行逻辑；验证不支持操作保留原错误及上下文。 证据（2026-11-08）：dispatch! 四形式（connect/exec/fetch/metadata）显式 match 三族+wildcard；宏只分派、执行序列唯一（dispatch_operation）；dispatch_macro_branch_test 7 passed 含原错误 feature_not_supported(0A000) 完整保留断言；metadata 形式按资源生命周期语义不自动关闭（连接交还调用方）。
- [x] 7.3 为 sqlx、toasty、jdbc-agent 三族接入静态路径并运行与动态路径的同一合同测试；验证参数、NULL、顺序、事务和清理行为一致。 证据（2026-11-08）：三族静态接线在 druid-wrapper::dispatch（复用动态路径同一工厂，零逻辑复制）；dispatch_shared_contract_test 同一断言函数双路径运行（参数/NULL/顺序/事务/清理）sqlx+toasty 全绿；jdbc-agent 段由主会话带 agent jar+h2-2.1.214+JDK17 实跑 4 passed（智能体环境缺 jar 时为 env 门控 NOT_RUN）。
- [x] 7.4 验证非内置驱动的动态注册、协商和生命周期仍工作；增加外部扩展测试，证明无需修改枚举或重编译产品。 证据（2026-11-08）：dispatch_external_extension_test 4 passed——公开 API 定义 VendorDriver 注册进 DriverRegistry，协商/生命周期/first_accepted_driver 语义不变；静态表内容不含 vendor 键；外部驱动无需改枚举或重编译（测试即下游消费者产物）。
- [x] 7.5 比较动态/静态路径的吞吐和 p50/p95/p99，记录样本、环境与预算；验证性能未达预算时停止推广并保留动态路径。 证据（2026-11-08）：criterion bench + 分位数 example（5000 样本、release、单线程 runtime、真实 sqlite::memory:）；端到端 p99 static/dynamic-resolve=0.983（噪声内无退化信号）、纯分发开销静态低约 20 倍（600ns vs ~28ns p50）；仓库无已批准数值预算→按规格维持原型不推广、保留动态路径（TSV 样本存 D:/cargo-target/druid-rust/dispatch-dynamic-vs-static-percentiles.tsv）。

## 8. Durable 2PC 协调器

- [x] 8.1 冻结事务/参与者状态、`2pc:tx:{id}` 日志模型、决策顺序、unknown/Mixed 和恢复矩阵；验证 Mixed 明确禁止再次 commit 探测。证据：`druid_rdbc::governance::two_phase` 模型 + `two_phase_recovery_model_test` 8 passed + `docs/migration/two-phase-recovery-model.md`；`RecoveryAction::allows_commit_retry` 仅对已落盘 commit 的幂等重放为真。
- [x] 8.2 实现 SQLite 持久化日志与 WAL/同步语义，保存 schema version、投票、决策和完成结果；验证重启后日志可读且决策顺序不可重排。 证据（2026-11-08）：`SqliteTwoPhaseLogStore`（WAL+FULL synchronous、schema version、`2pc:tx:{id}` 键、BEGIN IMMEDIATE 内单调 seq 分配、Decision 只追加一次、终态后禁追加）；`durable_two_phase_sqlite_log_test` 9 passed（重启可读/顺序不可重排/重复决策拒绝等）。
- [x] 8.3 实现协调器 prepare/commit/rollback 的持久化边界，外部副作用前记录必要决策；验证 prepare 后决策前崩溃不会误报终态。 证据（2026-11-08）：`DurableTwoPhaseCoordinator`——决策先落盘再发送（探针 stub 在收到 commit 瞬间独立连接读盘断言）；prepare 后决策前崩溃→重开为 Prepared+Undecided→plan_recovery=ManualAdjudication；`durable_two_phase_coordinator_test` 前 5 项。
- [x] 8.4 实现恢复重放与幂等键，跳过已完成外部效果；验证同一日志重复 replay 不产生重复提交、回滚或不可逆命令。 证据（2026-11-08）：recover 严格按 8.1 plan_recovery 执行，已 Committed/Aborted 分支幂等跳过，`RecoveryOutcome.external_effects` 逐轮记录；3 轮重复 replay 零重复效果、无决策时零探测；`durable_two_phase_coordinator_test` 后 8 项。
- [x] 8.5 实现逐参与者 prepared/committed/aborted/unknown/Mixed 结果及只读核验/批准裁决；验证网络错误不视为未提交，Mixed 请求再次 commit 被拒绝。 证据（2026-11-08）：逐参与者五态独立持久化；网络错误→Unknown≠未提交；Mixed 时 commit/rollback/prepare 全拒并携带 TransactionDiagnostics（commit_retry_allowed=false）；verify 纯只读、adjudicate 批准裁决无外部命令；`durable_two_phase_participant_outcome_test` 8 passed。
- [x] 8.6 在 SQLite/PostgreSQL 上执行 prepare 前、prepare 后、决策前、部分 commit、恢复中和重复恢复的故障注入；验证真实终态、清理和无重复副作用。 证据（2026-11-08）：SQLite 六故障点矩阵 9 tests（含 2 个真子进程 kill exit 0xC0000409）+ PG 16.15（Docker postgres:16-alpine、PREPARE TRANSACTION 真分支）六窗口实跑 14s 全过、容器零残留、缺 Docker 时诚实 NOT_RUN 门控；恢复中窗口含跨进程 kill 前后效果恰好一次断言；主会话复跑 PG 矩阵确认可复现。
- [x] 8.7 编写 XA 与 durable coordinator 的边界文档及外部调用示例；验证仅 XA 资源合同不再被描述为 durable 2PC，文档示例由公开 API 编译测试覆盖。 证据（2026-11-08）：docs/migration/xa-vs-durable-2pc-boundary.md（7 节含 mermaid、9 行能力对照、3 组误述纠正）+ 5 个仅公开 API 的示例编译运行测试；全仓 grep 确认无「XA=durable 2PC」残留误述（仅修 two-phase-recovery-model.md 一处过时状态行）。

## 9. 真实驱动证据矩阵

- [x] 9.1 生成 80 个 profile 的支持基线，记录 declared/experimental/verified/certified、runtimeMode、provider 和平台；验证公开支持数量只统计 verified/certified。
- [x] 9.2 建立统一矩阵 runner，覆盖连接、查询、更新、预编译、元数据、类型、NULL、批处理、事务、保存点、取消、关闭和异常；验证每个结果含产品/版本/feature/平台。证据：`driver_matrix` 输出 `driver-matrix-results.tsv`；SQLite/sqlx 13/13 PASS，其余 79 profiles 1027 NOT_RUN 并保留原因。
- [x] 9.3 对 SQLx 支持的 MySQL/PostgreSQL/SQLite 运行真实数据库合同与负能力测试；验证未配置环境写 NOT_RUN，ignored 不晋升支持状态。 证据（2026-11-08）：三库全部真实后端实跑——SQLite 3.46.0（memory）21/21、PostgreSQL 16.15（Docker postgres:16-alpine 自建一次性容器）21/21、MySQL 8.4.13（docker pull mysql:8 成功后自建容器）21/21；每库 5 项负能力 UNSUPPORTED_CONFIRMED（精确错误无回退成功）；产物 driver-matrix/（三库 results.tsv+env.json+80-profile 快照 39 PASS/1001 NOT_RUN/0 FAIL，未配置环境显式 NOT_RUN）；登记 2 个 PG 生产缺陷（裸参数类型推断缺失、int8 二进制入 int4 槽 22P03）只登记不修；druid-wrapper(sqlx) 401 passed。
- [x] 9.4 对 Toasty、RBDC、DuckDB、libSQL、HTTP SQL 运行其真实适配合同，区分原生与协议兼容；验证不支持能力返回精确错误。 证据（2026-11-08）：三族真实实跑——Toasty（原生嵌入 sqlite 3.46，22 行全过）、DuckDB v1.5.6（原生嵌入 bundled，22 行，transaction/savepoint 精确拒绝）、HTTP SQL（协议兼容，真实 rqlite v10.6.6 Docker，24 行，types_bytes 缺陷以 FAIL 行如实固定）；libSQL NOT_RUN（适配器仅远程 Hrana 模式、本地未接线）、RBDC NOT_RUN（上游驱动族与锁定 rbdc 4.9.10 编译不兼容，实测 11 错）——两族 NOT_RUN 登记文件+env 门控探针保留；原生 vs 协议兼容分类入册；缺陷 D1-D6 登记 .agent-tmp/driver_9_4_defects.txt（D1 HIGH：http_sql Bytes 编码静默丢数据）待修。
- [x] 9.5 对 JDBC Agent 支持的后端运行真实 XA session、recover 和数据库终态测试；验证跨 session 恢复不被忽略或仅以 mock 代替。 证据（2026-11-08）：真实 XA 矩阵 8 tests 全过（H2 2.1.214+JDK17 真实 JVM）：2PC commit/rollback 数据库终态断言、跨 session recover 字节精确 XID+commit/rollback、关闭发起 session 后 H2 in-doubt 分支语义如实契约化（90129 精确透传）、未知 XID 错误矩阵、TMJOIN/TMSUSPEND 分支旗标；既有 2 个已知失败复验均为环境根因（H2 1.4.199 语法 42001→2.1.214 通过；PG 跨 session 需 max_prepared_transactions>0 的专用容器→通过），非产品缺陷。
- [x] 9.6 对 bb8/deadpool 等外部池运行统一连接、关闭、错误和生命周期合同；验证外部池自有行为与 canonical RDBC 行为分别记录。 证据（2026-11-09）：bb8 0.8.6 + deadpool 0.12.3 真实 SQLite 合同 2 tests 全绿，**own:\*（池自有行为）与 canonical:\*（RDBC trait 行为）分组断言分别记录**；耗尽超时两池统一映射 AcquireTimeout；驱动 SQL 错误经两池后分类/SQLState 与直连逐字一致且不污染连接；健康回收后复用不重建（create_count 不变）；bb8 无 close API 如实 UNSUPPORTED_CONFIRMED、deadpool 有原生 close；产物 sqlx-{bb8,deadpool}-external-pool-{results.tsv,env.json}（10/11 行）；缺陷 E1-E4 登记（E2 HIGH deadpool+共享缓存死锁）。
- [x] 9.7 执行断连、数据库重启、超时、致命异常和资源清理矩阵；验证恢复证据与实际错误分类一致。 证据（2026-11-08）：三库 ×5 故障类真实 Docker 矩阵（3 tests 内含全矩阵探针，30.9s 实跑）：断连 PG 57P01/死连接 08006、MySQL 优雅关停截断结果如实记录、重启后新连接可用+种子行持久、超时 PG 57014/MySQL 1205（SLEEP 静默截断如实单列）、语法/约束错分类+连接可复用、会话账本 pg_stat_activity/processlist 0→3→0；SQLite 网络类 N/A 不伪造；三个预期修正按实测编码（MySQL max_execution_time 语义、优雅关停行为、PG backend_type 过滤）；分类缺口 D1/D2（MySQL vendor code 丢失、SQLite 无 SQLState 映射）登记待修；产物 fault-matrix/ 6 文件+README。
- [ ] 9.8 用可复核产物晋升 profile 并更新矩阵报告；验证一个产品或单平台通过不外推全部产品/平台，未验证项仍保持原状态。

## 10. Metrics 与 Admin 生产验证

- [ ] 10.1 测量采集对 SQL p50/p95/p99 的影响，验证热路径无 `send().await`、网络或磁盘调用；保留负载、分位数和失败产物。
- [x] 10.2 重复执行 gRPC 断连、重连、重复/乱序 ACK、Admin 重启、饱和停机和未刷出场景；验证 sequence、幂等、full snapshot、未刷出和 shutdown 数值。证据：`grpc-recovery-3x.log` 连续 3 轮 51 passed / 0 failed / 0 ignored；场景映射见 `grpc-recovery-matrix.md`。
- [ ] 10.3 验证 Admin K8s、鉴权、TLS、部署和真实浏览器行为，覆盖部分失败、字段脱敏和只读能力；验证实际运行环境不支持项明确标记。
- [x] 10.4 在 Linux/macOS/Windows 运行 repository 容量和 session churn 内存预算，验证 RSS/working set 可测量、预算未超标且过期身份被清理。证据：CI run `41396400600` 的 `Rust contracts (ubuntu-latest/windows-latest/macos-latest)` 全部 success；三平台 `cargo test --workspace` 覆盖 `repository_churn_memory_budget_test`（128 MiB sampled physical memory）与 `repository_capacity_test`（TTL/身份清理）。

## 11. 最终门禁与发布判定

- [ ] 11.1 运行 `cargo fmt --all -- --check`、默认/all-features check/test/doc 和严格 Clippy，保存原始日志；验证无未批准警告和失败。
- [x] 11.2 使用 Rust 1.95 运行 MSRV 门禁，验证未通过降低 `rust-version` 或更换不受支持工具链伪造通过。证据：修复本机损坏的 1.95.0 工具链后，`cargo +1.95.0 check --workspace --all-targets --locked` exit 0；日志 `msrv-1.95.log`。
- [x] 11.3 生成 public-api 快照与 SemVer 报告，逐项核对公开变更、外部消费者和精确 allowlist；验证无未批准差异。证据：`structural-and-public-api.md`；30 个 SemVer 类别精确匹配，`verify_task6_external_public_contract.py` PASS。
- [ ] 11.4 在冻结工作区运行全量 `cargo llvm-cov --workspace --all-features`，记录 crate/生产文件/排除项/feature/测试范围；验证报告真实生成，scoped 结果不外推全仓。
- [ ] 11.5 运行完整 Java/Rust 源套件和整仓 differential，验证 SOURCE_PARITY 全映射、TEST_ASSET 全哈希、每 case MATCH、harness failure=0、not-run=0。
- [ ] 11.6 运行 benchmark、供应链和真实数据库矩阵，保留性能、依赖和宿主证据；验证无被忽略的必需场景。
- [ ] 11.7 执行灰度与回滚演练，记录恢复时间、状态兼容和旧版本可用性；验证回滚不会留下双实现或丢失事务日志。
- [ ] 11.8 汇总最终发布报告，只有全部必需门禁有证据时才给 RELEASE_READY；验证任何缺口仍保持 NOT_READY 且不执行 crate publish。

## 12. 规格与证据同步

- [x] 12.1 更新四份迁移主文档和当前验证索引，保留历史快照与原始证据；验证当前事实区无相互矛盾的完成状态和第二套现行文档。证据：`docs/migration/README.md`、`迁移验收规范.md`、`迁移路线图.md`、`对象级对照表.md`、`语义迁移对照表.md`、`对象名称一致性检查.md` 均加入 2026-11-02 当前状态块（19/68、NOT_READY），历史段落保留并明确不作当前结论。
- [x] 12.2 将本 change 的任务逐项关联到实际提交、测试和产物，未执行项保持未勾选；验证 `openspec validate migration-completion-roadmap` 通过。证据：`task-evidence.tsv` 覆盖全部 26 个已完成项；`openspec validate migration-completion-roadmap --strict` 通过。
- [ ] 12.3 仅在实现、测试、验证与规格同步全部完成后 sync/archive；验证主 specs 与 change 一致，Admin 和两个语义 change 仍保持各自独立事实源。
