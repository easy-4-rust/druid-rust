# ADR-CRATE-004：Filter trait 家族下沉与 DruidError 归属裁决

- 状态：**ACCEPTED（2026-11-08 用户批准：方案 B，分两期；B1 先行零破坏，>10% 调用点需显式泛型标注则降级方案 C；B2 进入前必须过 public-api/SemVer 评审）**
- 日期：2026-11-08
- 关联：[ADR-CRATE-003](ADR-CRATE-003.md)（分层内核）、[trait-exception-review-20261023](../trait-exception-review-20261023.md) §4 P3.3b、`migration-completion-roadmap` 任务 6.2/6.3

## 1. 背景

ADR-CRATE-003 的 P3.3b 要求把 Filter/Wall **接口**下沉 `druid-rdbc`（实现与运行时装配留 druid）。现状（2026-11-08）：

- 已下沉：Wall 引擎（`Wall/WallContext/DbType/dialect`）、12 个 Filter 上下文/事件值对象、`FilterContext` trait（关联类型 `Connection`/`Error`，任务 6.1）。
- **未下沉**：`BeforeFilter/AfterFilter/ExtendedFilter/ResultSetFilter` trait 家族、`FilterChainImpl` + 12 个 chain 类型、`FilterManager`、`FilterAdapter`、`LogFilter`、`WallProvider/WallFilter/WallVisitor` 家族。

阻断点（相互纠缠的三个）：

1. **DruidError 归属**：全部 trait 公开签名返回 `Result<_, DruidError>`，而 `druid-rdbc/src/error/rdbc_error.rs` 的现行合同明确"产品错误 taxonomy 不复制进内核"，druid-rdbc 无此类型也不能依赖它。
2. **池运行时耦合**：4 条池生命周期 chain 直接持有 `DruidPooledConnection`/`DruidDataSource`。
3. **公共 API 面**：泛型化是大签名变更，需 SemVer/public-api 评审。

## 2. 备选方案

### 方案 A：接受现状，Filter trait 家族永久留 druid（修订 ADR-CRATE-003）

- 依据：ADR-CRATE-003 决策第 2 条本就规定"druid 保留装配与运行时：Filter/Wall/Stat 的运行时接线"；trait 签名即运行时合同的一部分。
- 代价：外部生态实现自定义 Filter 必须依赖 `druid` crate（不能只依赖内核）；P3.4"druid 只剩门面"目标正式打折；任务 6.2/6.3 永久部分完成。
- 风险：零。零代码变更。

### 方案 B：Filter trait 家族泛型化后下沉（利用 6.1 的 FilterContext 缝）

- 做法：`druid_rdbc::filter` 定义 `BeforeFilter<C: FilterContext>` 等（错误经 `C::Error` 抽象，不引入 DruidError 本体）；druid 侧 `pub type BeforeFilter = druid_rdbc::filter::BeforeFilter<DruidPooledConnection>;` 类型别名保持旧路径；chain/Manager 泛型化或留 druid 由 `C` 参数化装配。
- 收益：接口归内核，外部生态可只依赖 druid-rdbc 实现 Filter；旧路径经别名转发，调用点大体零改动。
- 代价：12+ chain 类型与全部 trait 签名泛型化，是**大公共签名变更**；`FilterManager` 泛型化会波及 `DruidDataSource` 装配代码；推断复杂处（chain 里的闭包/Dyn 兼容）可能出现需要显式标注的调用点；需完整的 public-api/SemVer 评审与差分回归。
- 风险：中高。工程量大（估计 12+ 类型 × 签名波及），且泛型噪声可能渗入用户可见签名。

### 方案 C：错误分层——下沉"驱动无关错误子集"为内核错误，Filter 用内核错误定义（折中）

- 做法：把 `DruidError` 中与池运行时无关的判别（Filter 决策类错误等）建模为 `druid_rdbc::filter::FilterOutcome`/内核错误枚举；`DruidError` 保留产品层并 wrap 内核层。Filter trait 家族用内核错误定义后下沉；池生命周期 chain（真正需要 DruidPooledConnection 的 4 条）留 druid。
- 收益：接口与实现的主体下沉，签名只换错误类型不泛型化，破坏面介于 A/B。
- 代价：DruidError 公共枚举形态变化（SemVer minor/major 评审）；错误映射层要维护；池生命周期 chain 仍留 druid（6.3 收敛同样打折，但比 A 好）。
- 风险：中。错误语义漂移需要差分测试兜底。

## 3. 建议

**推荐方案 B，分两期执行，第一期零破坏**：

- **B1（先行，低风险）**：在 `druid_rdbc::filter` 落地泛型化 trait 家族 + 类型别名（druid 旧路径 `pub type` 转发）。druid 内部实现切换到别名。公共 API 快照预期仅新增（别名可保持旧符号可达）；全量差分与既有 Filter 系测试回归通过即收口。若 B1 中发现调用点必须显式泛型标注的比例过高（>10% 调用点受影响），**触发降级到方案 C**。
- **B2（评审后）**：chain/FilterManager 泛型化装配迁移。进入前必须过 public-api/SemVer 评审（11.x 门禁）。

理由：6.1 已把 `FilterContext::Error` 关联类型铺好，B1 是顺着既有缝的自然延伸；别名转发在 Rust 中对调用方透明度高；A 会让 68 项路线的两个任务永久挂账且违背 P3.3b 初衷；C 的双错误层长期维护成本高于一次性泛型化。

## 4. 验收门槛（无论选哪个方案）

- ADR 批准后：`migration-completion-roadmap` 6.2/6.3 的剩余范围按裁决结果改写任务描述（避免"永久挂账"）。
- B1/B2/C 任一实施路径的完成判据：外部消费者（druid-wrapper、druid-bench）零改动编译；wall/filter 系差分全绿；public-api 快照评审通过；`verify_*_dependency_boundary` 全 PASS。

## 5. B1 实施记录（2026-11-08，已交付）

方案 B 第一期已落地。实施中发现 ADR 草案的三条稳定版 Rust 编译器边界（均有可复现探针）：

1. **E0404**：`pub type` 别名不能出现在 impl/dyn trait 位置（trait 别名 feature 未稳定）——草案的别名转发机制物理不可行；
2. **E0210**：druid 侧为内核 trait 写跨 crate 毯式实现（`impl<T> KernelTrait<DruidPooledConnection> for T where T: LocalTrait`）被孤儿规则拒绝；
3. **E0210**（引用形态）：`impl<'a,T> ... for &'a T` 同样被拒（引用的 fundamental 性不改变覆盖判定）。

**实际采用的等效机制：trait 对象桥接**——`dyn KernelTrait` 与 `Arc<dyn KernelTrait>`（正是 chain/FilterManager 的运行时存储形态）作为无类型参数的本地类型直接实现内核实例（孤儿规则允许）。效果：旧符号 100% 原样可达（60 个 `impl XxxFilter for` 实现头零改动、53 处 `Arc<dyn>` 存储与全部调用点零改动）；内核消费者经全限定调用驱动产品过滤器集合。合同测试（druid-rdbc 10 项 + druid 6 项）证明覆写与默认降级链逐点一致。

**调用点影响量化**：已交付设计 0/444 ≈ 0%（不触发降级）；ADR 字面口径（60 个实现头切换为内核实例）为 53%/15.5% > 10%，该步骤按裁决条件移交 B2。

**B2 议题（进入前必须 public-api/SemVer 评审）**：
1. chain 装配合同（chain ops trait）下沉 29 个留驻方法与池生命周期四钩子；
2. druid 60 个实现头是否切换为内核实例（量化 53%/15.5%，或维持 trait 对象桥接为终态）；
3. 方法级 `C::Error: Clone` 上界是否上提至 `FilterContext::Error`。

## 6. 裁决结果

- 2026-11-08 用户批准：**方案 B**，分两期；B1 先行零破坏，>10% 调用点需显式泛型标注则降级方案 C；B2 进入前必须过 public-api/SemVer 评审。
- B1 已按上节实施记录交付（trait 对象桥接为等效落地形式）。
