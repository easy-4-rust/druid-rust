# XA 资源合同与 Durable 2PC 协调器的边界

日期：2026-11-07
状态：**边界文档（8.7）**；外部调用示例由 `crates/druid-rdbc/tests/durable_two_phase_boundary_examples_test.rs` 全量编译并运行覆盖。

## 1. 目的与范围

本文件回答两个问题：

1. Rust 迁移里的 **XA 资源合同**（`druid_rdbc::data_source::XaResource` 及配套类型）到底承诺了什么、**不承诺什么**；
2. **durable coordinator**（`druid_rdbc::governance::two_phase`）补充了什么能力、两者为什么**不互相替代**。

对应规格：`openspec/changes/migration-completion-roadmap/specs/durable-two-phase-commit/spec.md`
Requirement「XA 资源能力与协调器能力分别声明」——**仅实现 XA 资源操作，不得被描述为已具备持久化协调器**。

相关文件：

| 内容 | 位置 |
|---|---|
| XA 资源合同（分支操作 + recover） | `crates/druid-rdbc/src/data_source/xa_resource.rs` |
| XA 分支状态机（进程内，Java 对齐） | `crates/druid/src/core/xa.rs` |
| durable 协调日志模型与恢复矩阵（8.1） | `docs/migration/two-phase-recovery-model.md` |
| durable 协调器实现（8.2–8.5） | `crates/druid-rdbc/src/governance/two_phase/` |
| 六窗口故障注入矩阵（8.6，SQLite/PG/子进程 kill） | `crates/druid-rdbc/tests/durable_two_phase_fault_injection_test.rs`、`durable_two_phase_fault_injection_pg_test.rs` |

## 2. XA 资源合同：它是什么

XA 是**资源管理器（数据库/消息队列等）对事务管理器承诺的分支操作协议**：
资源侧只会"听命令、报状态"，它自己**没有**跨资源的全局决策，也没有崩溃后替
事务管理器续跑的义务。

`druid_rdbc::data_source::XaResource`（对齐 Java `javax.transaction.xa.XAResource`）提供：

```mermaid
sequenceDiagram
    participant TM as 事务管理器（外部）
    participant RM as 资源管理器（XaResource 实现）
    TM->>RM: start(xid, TMNOFLAGS)
    TM->>RM: end(xid, TMSUCCESS)
    TM->>RM: prepare(xid) → Ok | ReadOnly
    Note over RM: 分支推进到提交点（资源侧持久化）
    TM->>RM: commit(xid, one_phase=false)
    Note over TM: 决策由事务管理器做，XA 合同不保存它
    TM->>RM: recover(TMSTARTRSCAN|TMENDRSCAN) → Vec<Xid>
    Note over TM: recover 只返回"疑似未决分支"清单<br/>没有任何决策与重放语义
```

XA 侧（含 `crates/druid/src/core/xa.rs` 的进程内状态机）具备的能力：

- 分支生命周期命令：`start` / `end` / `prepare`（区分 `Ok` 与 `ReadOnly`）/
  `commit`（含一阶段）/ `rollback` / `forget`；
- 恢复扫描：`recover` 返回资源管理器侧"疑似未决"的 XID 清单与身份比较
  （`is_same_rm`、`resource_manager_identity`）；
- 进程内分支状态机与超时审计（`druid` 侧 `XaTransactionState`，见 6.3 的收敛
  计划，仍属进程内状态）。

XA 侧**不具备**的能力（这是边界的核心）：

- **没有协调日志**：不持久化"这个全局事务决定 commit 还是 rollback"；
- **没有决策顺序保证**：崩溃后重启，没有任何机制告诉事务管理器"决策已经落盘、
  只差重放"；
- **没有幂等重放**：`recover` 之后重发 `commit` 是否安全、是否会产生第二次
  效果，合同不回答；
- **没有 unknown/Mixed 治理**：网络失联后分支是提交了还是没提交，XA 合同只有
  启发式（heuristic）错误码（`XA_HEURCOM`/`XA_HEURMIX` 等），没有"禁止再次
  commit 探测"的护栏；
- **进程内状态机不是持久化**：`druid` 侧状态机使用内存 `Instant`/历史记录，
  进程重启即失忆，不能当作崩溃恢复。

一句话：**XA 合同 = 资源侧的两阶段分支协议；它是 durable coordinator 的"参与
者"角色，不是协调器本身。**

## 3. Durable coordinator：它是什么

`druid_rdbc::governance::two_phase` 在 XA（或任何分支资源）之上补齐**事务管理
器侧缺失的持久化协调**：

```mermaid
flowchart LR
    A[调用方 begin/prepare/commit] --> B[DurableTwoPhaseCoordinator]
    B --> C[(2pc:tx:{id} 协调日志<br/>SQLite WAL + synchronous=FULL)]
    B --> D[参与者 1<br/>TwoPhaseParticipant]
    B --> E[参与者 2<br/>TwoPhaseParticipant]
    D -.XA 分支协议.- F[(资源侧分支)]
    E -.XA 分支协议.- G[(资源侧分支)]
```

协调器具备的能力（8.1–8.5 已冻结并验证）：

- **持久化边界**：事务与参与者名单（begin）、每张 prepare 投票、全局决策
  （不可逆点）全部**先于对应外部副作用**落盘，键形如 `2pc:tx:{id}`；
- **崩溃恢复重放**：进程崩溃后以新实例重开日志即可重建状态；`recover` 严格按
  8.1 冻结的 `plan_recovery` 决策顺序执行，只重放未完成分支的既有决策；
- **幂等键**：已确认 committed/aborted 的分支在重放中被跳过，外部效果至多一次
  （8.6 的 SQLite 真分支库、PostgreSQL `PREPARE TRANSACTION`、真子进程 kill
  三个口径逐点验证）；
- **unknown/Mixed 显式区分与治理**：网络错误记 unknown（绝不视为未提交）；
  矛盾证据记 Mixed 并**禁止以再次 commit 探测**，只允许只读核验
  （`verify` → `TransactionDiagnostics`）、重放既有决策、人工或已批准策略裁决
  （`adjudicate`）。

协调器**不具备**的能力：

- 它不替代参与者内部的 ACID：分支怎么把数据推进到提交点（XA `prepare`、PG
  `PREPARE TRANSACTION`、本地事务等）由参与者实现自己负责；
- 它不提供网络协议或分布式部署形态：协调器是库内类型，参与者通过
  `TwoPhaseParticipant` trait 由调用方接入（XA 资源可以包一层 trait 适配接入）；
- 它不承诺协调器自身的高可用：单协调日志写入方需调用方保证（日志存储本身由
  SQLite WAL/FULL 提供崩溃安全）。

一句话：**durable coordinator = 事务管理器侧的持久化决策与恢复；它需要 XA（或
等价分支协议）作为"手"，但 XA 自己没有这个"脑"。**

## 4. 能力边界对照表

| 能力 | 仅 XA 资源合同 | durable coordinator（`two_phase`） |
|---|---|---|
| 分支 prepare/commit/rollback 命令 | 有（`XaResource`） | 有（经 `TwoPhaseParticipant` 合同接入） |
| 全局决策（commit/rollback 二选一） | 无（决策者必须自带） | 有，且决策**先落盘后执行** |
| 决策持久化（崩溃后可重建） | 无 | 有（`2pc:tx:{id}`，WAL/FULL） |
| prepare 后、决策前崩溃的语义 | 未定义（in-doubt 靠启发式） | 显式：Prepared+Undecided → 人工/策略裁决，绝不误报终态 |
| 恢复重放幂等（效果至多一次） | 无保证 | 有（幂等键 + 重复重放零效果，8.6 验证） |
| unknown 与未提交的区分 | 无 | 有（unknown ≠ 未提交，禁止据此提交） |
| Mixed 矛盾证据治理 | 只有 heuristic 错误码 | 有（禁 commit 探测 + verify + adjudicate） |
| `recover` 的语义 | 返回疑似未决 XID 清单 | 按 `plan_recovery` 重放既有决策/只读核验/人工裁决 |
| 对应 Java Druid | `com.alibaba.druid.pool.xa.*` 有 | 无（Rust 扩展） |

## 5. 常见误述与正确表述

以下说法**都是错的**，出现在文档或注释中必须修正（8.7 已全仓排查）：

| 错误表述 | 为什么错 | 正确表述 |
|---|---|---|
| "XA 已实现，所以具备跨资源 2PC 崩溃恢复" | XA 只有资源分支操作，决策与日志不在其中 | "XA 提供资源分支合同；跨资源持久化协调由 `two_phase` 协调器提供" |
| "XA `recover` 等于持久化协调器的恢复重放" | `recover` 只列分支清单，无决策/重放/幂等语义 | "`recover` 是资源侧扫描；恢复重放见 `two_phase::recover`（按 8.1 决策矩阵）" |
| "进程内 XA 状态机提供了事务持久性" | 进程内状态重启即失忆 | "进程内状态机只约束协议转换；持久性以 `2pc:tx:{id}` 日志为准" |

## 6. 外部调用示例

以下代码块与
`crates/druid-rdbc/tests/durable_two_phase_boundary_examples_test.rs` 一一对应，
全部**只用公开 API**，CI 中逐块编译并运行。

### 6.1 仅用 XA 资源合同（能看到什么、缺什么）

```rust
// 资源侧：一个最小 XaResource 实现（内存记账，模拟单个资源管理器）。
// 事务管理器可以 start/end/prepare/commit/rollback/recover——但注意：
// recover 只返回 XID 清单；这里没有任何"全局决策已落盘"的记录。
let mut resource = InMemoryXaResource::new("rm-demo");
let xid = Xid::new(1, b"gt-example".to_vec(), b"bq-1".to_vec())?;
futures::executor::block_on(async {
    resource.start(&xid, XaFlags::TMNOFLAGS).await?;
    resource.end(&xid, XaFlags::TMSUCCESS).await?;
    let vote = resource.prepare(&xid).await?; // XaPrepareResult::Ok | ReadOnly
    assert_eq!(vote, XaPrepareResult::Ok);
    resource.commit(&xid, false).await?;
    // recover：只是"疑似未决分支"扫描，没有决策、没有重放语义。
    let scan = resource
        .recover(XaFlags::TMSTARTRSCAN | XaFlags::TMENDRSCAN)
        .await?;
    assert!(scan.is_empty());
    Ok::<(), XaError>(())
})?;
```

### 6.2 用 durable coordinator 编排两个分支（决策先落盘）

```rust
// 参与者按 TwoPhaseParticipant 合同接入（XA 资源可包一层适配器接入）。
let store = SqliteTwoPhaseLogStore::open_in_memory()?;
let mut coordinator = DurableTwoPhaseCoordinator::new(
    store,
    vec![MemoryBranch::new("rm-a"), MemoryBranch::new("rm-b")],
);
coordinator.begin("tx-demo")?;      // 参与者名单先落盘
coordinator.prepare("tx-demo")?;    // 每张投票独立落盘
let log = coordinator.commit("tx-demo")?; // 决策先落盘（不可逆点）再发送
assert_eq!(log.state, TransactionState::Committed);
```

### 6.3 崩溃恢复：prepare 后、决策前崩溃绝不误报终态

```rust
// 第一阶段：begin + prepare 后"崩溃"（丢弃协调器与日志句柄）。
{
    let store = SqliteTwoPhaseLogStore::open(&log_path)?;
    let mut coordinator = DurableTwoPhaseCoordinator::new(store, participants);
    coordinator.begin("tx-recovery")?;
    coordinator.prepare("tx-recovery")?;
    // drop：决策前崩溃。
}
// 第二阶段：重开同一日志文件。in-doubt 事务显式可辨：
let store = SqliteTwoPhaseLogStore::open(&log_path)?;
let mut coordinator = DurableTwoPhaseCoordinator::new(store, Vec::new());
let diagnostics = coordinator.verify("tx-recovery")?;
assert_eq!(diagnostics.decision, GlobalDecision::Undecided);
assert!(!diagnostics.terminal);
// 恢复规划：无落盘决策 → 只允许人工/策略裁决，绝不猜测提交或回滚。
let outcome = coordinator.recover("tx-recovery")?;
assert_eq!(outcome.action, RecoveryAction::ManualAdjudication);
assert!(outcome.external_effects.is_empty());
```

### 6.4 Mixed 治理：禁止以再次 commit 探测

```rust
// 参与者报告矛盾证据（分支已本地提交）→ 协调器记 Mixed。
// 再次 commit 被拒绝并携带可诊断状态；只读核验后按批准裁决收敛。
let error = coordinator.commit("tx-mixed").unwrap_err();
let CoordinatorError::MixedCommitForbidden(diagnostics) = error else {
    panic!("expected MixedCommitForbidden");
};
assert!(!diagnostics.commit_retry_allowed);
assert!(!diagnostics.verification_steps.is_empty());
// 运维只读核验确认 b 实际已提交 → 录入批准裁决（不发任何外部命令）。
let log = coordinator.adjudicate("tx-mixed", &[("rm-b", ParticipantState::Committed)])?;
assert_eq!(log.state, TransactionState::Committed);
```

## 7. 验收边界：怎样算"只有 XA"

实现同时满足以下条件时，**只能声明 XA 资源合同**，不得描述为 durable 2PC：

1. 有 `start`/`end`/`prepare`/`commit`/`rollback`/`recover` 之类的分支操作；
2. 没有 `2pc:tx:{id}` 形态的持久化协调日志（或日志不含逐参与者投票/决策/完成
   结果）；
3. 没有决策先于副作用的落盘证据（崩溃注入下无法证明"副作用发生时决策已在盘
   上"）；
4. 没有重复重放零效果的测试证据（8.6 口径：重开存储句柄 / 子进程 kill / 真实
   数据库终态）。

durable coordinator 的验收口径见 8.6 两个测试文件与
`docs/verification/` 下的任务证据索引；本文件两侧声明的运行证据：

- XA 侧：`durable_two_phase_boundary_examples_test::xa_resource_contract_demo`
  （示例 6.1）；
- 协调器侧：示例 6.2–6.4 + `durable_two_phase_fault_injection_test`（SQLite 九例）
  + `durable_two_phase_fault_injection_pg_test`（PG 六窗口）。
