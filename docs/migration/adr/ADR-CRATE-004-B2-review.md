# ADR-CRATE-004 方案 B 第二期（B2）评审报告

- 状态：**已完成（2026-11-09）**
- 评审对象：ADR-CRATE-004 §5 列出的三条 B2 议题；进入条件为「public-api/SemVer 评审」（本报告即该评审）。
- 结论速览：
  1. **议题 2（60 个实现头切换为内核实例）：不切换。** 量化影响 53%/15.5% > 10% 降级线，且有可复现编译探针证明字面切换物理不可行；**trait 对象桥接（B1 形态）升格为终态**。
  2. **议题 1（chain 装配合同下沉）：已交付。** `druid_rdbc::filter::FilterChainOps<C: FilterContext>` + `druid` 侧 `FilterChainImpl` 合同实现，调用点零改动，含 17 项合同测试。
  3. **议题 3（`C::Error: Clone` 上提至 `FilterContext::Error`）：不上提。** 属公共关联类型加约束 = breaking 变更，且仅单方法需要。
  4. **SemVer 门禁：PASS。** `cargo semver-checks`（baseline `93ac8301`）druid-rdbc 与 druid 均 229 checks 全过、无需 major bump；`verify_task6_external_public_contract.py` PASS。

## 1. 证据基线（2026-11-09 工作树实测）

### 1.1 api/ 三包快照（B2 代码变更前）

| 快照 | SHA-256 |
|---|---|
| `api/druid-rdbc.single-standard.after.txt` | `ef413089f8eaaecf8affa4d85fe2a238a80ff479285904614bda1881fbf2dcb7` |
| `api/druid.single-standard.after.txt` | `a8cb869bc679f6ff704900278b5b4b32c0bce2c634d63195893a44b74e6786a7` |
| `api/druid-wrapper.single-standard.after.txt` | `fe392a6e6b502919187e4eff36d5a6027af50370d90c5284ee23902f8023362f` |

`cargo semver-checks` 基线（本次评审实跑采用）：HEAD 提交 `93ac8301451aabb2eb7ffbb6dd73d09602b50f98`（B1 交付后的最新提交）；历史观测记录见 `api/observed/*.semver-checks.txt`（历史 baseline `2c421efa…`）。

### 1.2 调用面统计（复核口径，逐成员比对脚本化）

- **60 个实现头**：`impl (Before|After|Extended|Result)Filter for …` 共 60 处不变 —— 生产 32（LogFilter/StatFilter/WallFilter/MergeStatFilter/ConfigFilter/EncodingConvertFilter/MySQL8DateTimeSqlTypeFilter/FilterAdapter/FilterEventAdapter/RandomDataSourceValidateFilter 各 3–4 处）+ 诊断探针 28（`druid_pooled_result_set/diagnostic_tests`）。
- **留驻成员**：druid 侧 `BeforeFilter` 48 个成员中，B1 内核桥接转发 20 个、**留驻 28 个**（池生命周期四钩子 4 + 标准链 around 11 + Clob 族 13）。ADR §5 记"29"为含链级 dispatch 口径（多计 1 处链入口），本评审以逐成员口径为准，不影响结论方向。
- **调用点**：按 60 个成员名在 `crates/druid/src` 全量匹配方法调用得 398 处（生产 239 + 测试 159）；B1 原口径 444。数量级一致，**调用面未收缩**。
- **留驻成员覆写者**：60 个实现头中 4 个生产实现覆写了留驻成员（`log_filter`/`stat_filter` 覆写池四钩子、`filter_event_adapter` 覆写 `connection_connect`、`encoding_convert_filter` 覆写 6 个 Clob 成员）——它们是切换方案行为风险的集中点。

## 2. 议题 2 裁决：不切换实现头（降级条件命中）

### 2.1 量化影响（B1 已测口径 + 本次复核）

| 口径 | 分子 | 分母 | 比例 | >10% 线 |
|---|---|---|---|---|
| 实现头切换（B1 探针口径） | 32 处实现头需显式泛型标注/双实现 | 60 | **53%** | 命中 |
| 调用点（B1 口径） | 69 处需显式泛型标注 | 444 | **15.5%** | 命中 |
| 调用点（本次复核口径） | 69 | 398 | ≈17.3% | 命中 |

按 ADR §3 预设的裁决条件（>10% 触发降级），字面切换不执行。

### 2.2 编译器边界（本次新增可复现探针，D 盘独立 crate 实跑）

1. **E0407（切换带留驻成员）**：把本地 trait 的留驻成员照抄进内核 impl 头 →
   `error[E0407]: method 'data_source_get_connection' is not a member of trait 'BeforeFilter'`（`clob_length`、`standard_callable_was_null` 同判）。内核 `BeforeFilter<C>` 成员集不含 28 个留驻成员，**字面切换物理不可表达**。
2. **行为缺口（切换不带留驻成员）**：删去留驻成员后 impl 可编译，但 druid 调用链按本地 trait 对象分发池钩子/Clob 钩子，切换后的过滤器这些行为**静默丢失**；要保行为只能每实现双份（本地 + 内核），实现头翻倍至 120、且正是 B1 桥接已消除的包装层。探针两变体均实跑（`D:/cargo-target/b2-63-probe`，run 后清理）。

**裁决**：维持 trait 对象桥接为终态；内核合同经本报告 §3 的 `FilterChainOps` 下沉，"接口归内核"目标以合同面达成，不以实现头形态达成。

## 3. 议题 1 交付：chain 装配/调用合同下沉

### 3.1 交付物

| 文件 | 内容 |
|---|---|
| `crates/druid-rdbc/src/filter/filter_chain_ops.rs`（新增） | `FilterChainOps<C: FilterContext>` 合同：装配（14 方法）+ 池生命周期四钩子（返回/接收 `C::Connection`）+ 标准连接/语句/Callable/Clob 族（19 方法）+ 执行/批次/事件分发默认实现（11 方法，内核顺序语义的可执行定义）；9 个 opaque 关联类型绑定产品运行时形态（数据源终端/Clob 终端/LOB 治理束/已登记 LOB×3/建链产物/结果集槽位） |
| `crates/druid-rdbc/src/filter/mod.rs` | 模块注册 + `pub use FilterChainOps` |
| `crates/druid/src/core/filter_chain_impl/chain_ops.rs`（新增） | `impl FilterChainOps<DruidPooledConnection> for FilterChainImpl`：44 个必需方法**全部委托既有 inherent 方法**（调用点零改动、执行逻辑零复制）+ `StandardLobGovernance` 治理束；执行/批次/事件 11 方法继承内核默认（经 B1 dyn 桥接按槽位分发） |
| `crates/druid/src/core/filter_chain_impl.rs` | 注册 `mod chain_ops` |
| `crates/druid/src/core/filter.rs` | `pub use druid_rdbc::filter::FilterChainOps`（产品路径可命名） |
| `crates/druid-rdbc/tests/filter_chain_ops_contract_test.rs`（新增） | 17 项合同测试：独立上下文（`Connection=u64`/`Error=String`，非产品类型）实现并驱动合同，锚定装配顺序/大小写敏感去重/首错中止/逆序退出/末端耗尽放行/终端惰性单调/属性改写可见性等 |

### 3.2 明确不复制/不下沉的边界（防"STUB 充数"与逻辑漂移）

- **内核不复制执行逻辑**：`FilterChainImpl` 的 inherent 分发路径原样保留（既有调用点继续走原路径）；合同实现是委托，不是第二份实现。执行/批次/事件组的内核默认实现仅服务内核合同路径，语义与 inherent 逐字对应并由合同测试锚定。
- **结果集链级 dispatch 不在 B2**：`ResultSetFilter` B1 未桥接（含 GAT 成员），合同 `ResultSetObject` 保持 opaque；为 B3 候选。
- **`chain_connection_open_with_owner` 不入合同**：其回调签名含 `pub(crate) ConnectionInfo`，进入公共内核 trait 即 E0446（private-in-public）；属池取消安全特化，留 druid 侧。
- **`Opened` 关联类型非 `C::Connection`**：池准入与所有权转移在 `PoolInner`（链后），建链产物以关联类型抽象；完全统一为 `C::Connection` 需池准入合同同步下沉，超出 B2 议题。
- **`FilterManager` 泛型化装配（`register_filter<T>`/`load_filter`）留 druid**：其泛型上界引用本地三 trait 且无法经孤儿规则转发（E0210，B1 已证）；别名表/properties 解析等产品面不属内核合同。

## 4. 议题 3 裁决：`C::Error: Clone` 不上提

- 上提即 `FilterContext::Error: Send + Sync + Clone`——公共关联类型**加约束是 breaking 变更**（外部 `FilterContext` 实现者的 `Error` 未必 `Clone`），与本次评审"零破坏"目标冲突；`cargo semver-checks` 也会判定 major。
- 需求方仅一处（内核 `AfterFilter::after_batch` 默认降级及本合同 `chain_after_batch` 默认），维持**方法级上界**，成本可控（`DruidError` 已 `Clone`，`druid` 侧零感知）。

## 5. SemVer / public-api 评审结果（实跑）

| 门禁 | 命令 | 结果 |
|---|---|---|
| druid-rdbc | `cargo semver-checks --package druid-rdbc --baseline-rev 93ac8301… --release-type patch --all-features` | **229 checks: 229 pass, 31 skip；no semver update required**（exit 0） |
| druid | 同上（`--package druid`） | **229 checks: 229 pass, 31 skip；no semver update required**（exit 0） |
| druid-wrapper | 同上（`--package druid-wrapper`） | 工具内部 `cargo update` 需联网，本沙箱两次（含 `CARGO_NET_OFFLINE=true`）均在解析阶段失败（exit 101），**非 API 判定**；补偿证据：wrapper 源码零改动 + `cargo check -p druid-wrapper` PASS + wrapper 快照增量与本任务无关（§6）+ druid/druid-rdbc 门禁 PASS（wrapper API 面由 druid 派生，增量仅为新增） |
| 外部合同 | `verify_task6_external_public_contract.py` | **PASS** |
| 依赖边界 | `verify_rdbc_dependency_boundary.py` / `verify_workspace_dag.py` | **PASS** / PASS（7 包 11 边） |
| wrapper 导入边界 | `verify_wrapper_rdbc_import_boundary.py` | **FAIL（先于 B2 已存在）**：`druid_rdbc::dispatch::DriverKind` 未分类。以 HEAD 快照（43 处 dispatch 路径）复跑同样 FAIL，与本次快照刷新无关；修复需改 `docs/verification/rdbc-first/rdbc-public-path-map.tsv`（不在本任务文件边界内），移交后续 |

**结论：无需 major bump。** API 面变化全部为新增（additions-only）：
- `druid-rdbc` 快照 +133 行，**全部为 B2**（`filter_chain_ops` 模块声明 + `FilterChainOps` trait/关联类型/默认方法签名投影）。
- `druid` 快照 +794 行中 B2 自身为 11 行（`FilterChainOps` re-export + 合同实现投影）；其余 783 行为工作树中**先于 B2 已合并未刷新**的公共面（并行池任务的 `ComboPooledDataSource`/XA 适配、wrapper 的 `SqlxDriver` 等）——快照刷新如实收录，归属在账本侧，不计入 B2 破坏面。

## 6. 验收证据（B2 代码边界内）

1. **合同测试**：`cargo test -p druid-rdbc --test filter_chain_ops_contract_test` → **17 passed / 0 failed**。
2. **全量回归**：`cargo test -p druid-rdbc` exit 0（全部套件绿，含 doc-tests 3 项）；`cargo test -p druid` **exit 0：3514 passed / 0 failed**（其中 wall 系 64 个套件全绿 = wall/filter 差分覆盖）；另以独立探针 crate 验证 `FilterChainImpl` 的合同路径编译可达（关联类型绑定 + 内核默认方法解析，探针已清理）。
3. **外部消费者零改动编译**：`cargo check -p druid-wrapper -p druid-bench -p druid-admin -p druid-metrics` PASS（2m39s）。
4. **fmt/clippy**：本任务 6 个变更文件 `rustfmt --check` 干净；`cargo clippy -p druid -p druid-rdbc` 对新增文件 **0 warning**（既有 warning 先于本任务存在）。
5. **快照刷新**：三包快照重生成并写入 `api/*.single-standard.after.txt`，新 SHA 于提交记录（druid-rdbc `78a6b15d…`、druid `83410916…`、wrapper `f303c721…`）。

## 7. 对路线图 6.3 的勾选判断

**建议勾选（按 ADR 裁决后的改写口径）**：ADR-CRATE-004 已裁决 Filter trait 家族下沉以"内核泛型 trait + trait 对象桥接 + 链装配合同"三项达成；本评审以量化证据关闭了"60 实现头切换"这一唯一未执行步骤（降级条件命中 + 编译探针证明不可行 + 双实现代价更高）。6.3 的剩余范围自此**收敛为终态而非挂账**：

- 已达成：接口归内核（Before/After/Extended/ResultSet + FilterContext + FilterChainOps）、外部生态可只依赖 druid-rdbc 实现过滤器（合同测试以独立上下文证明）、池生命周期四钩子内核签名化（`C::Connection`）、wall/filter 差分与全量回归绿、依赖边界 PASS。
- 显式遗留（B3 候选，非 6.3 判据）：结果集链级 dispatch 合同、`Opened` 与 `C::Connection` 的统一（需池准入合同）、wrapper 导入边界 TSV 对 `druid_rdbc::dispatch` 的分类（先于 B2）。

## 8. 变更文件清单（本任务独占边界内）

- `crates/druid-rdbc/src/filter/filter_chain_ops.rs`（新增）
- `crates/druid-rdbc/src/filter/mod.rs`（注册 + 导出）
- `crates/druid-rdbc/tests/filter_chain_ops_contract_test.rs`（新增）
- `crates/druid/src/core/filter.rs`（re-export + 注释）
- `crates/druid/src/core/filter_chain_impl.rs`（注册 `mod chain_ops`）
- `crates/druid/src/core/filter_chain_impl/chain_ops.rs`（新增）
- `api/druid-rdbc.single-standard.after.txt`、`api/druid.single-standard.after.txt`、`api/druid-wrapper.single-standard.after.txt`（刷新）
- `docs/migration/adr/ADR-CRATE-004-B2-review.md`（本文件）

未触碰：`openspec/**`、迁移账本、`crates/druid/src/pool/**`、其余 crate 与测试。
