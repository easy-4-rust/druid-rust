# migration-completion-roadmap 11.8 —— 最终发布报告（RELEASE_READY 判定）

- **任务**：`openspec/changes/migration-completion-roadmap/tasks.md` 11.8——「汇总最终发布报告，只有全部必需门禁有证据时才给 RELEASE_READY；验证任何缺口仍保持 NOT_READY 且不执行 crate publish。」
- **汇总日期**：2026-11-08
- **判定基准**：本地 `main` HEAD `d12c2ff1`（2026-11-08，「docs(tasks): check off 11.6 (52/68)」）；工作树含外部 workstream `connection-creation-cancellation-safety` 的 6 个未提交修改 + 1 个未跟踪测试文件（不属于本 change，不参与判定）
- **性质**：只读汇总。未修改任何源码/测试/Cargo.toml/openspec/**/账本/api/**；未执行任何 publish。

---

## 0. 一句话结论

**NOT_READY。** 68 个任务完成 52 个（76.5%）、16 个未完成；proposal 规定的 8 项发布判定输入中 4 项达标（MSRV、public-api/SemVer、benchmark、供应链）、4 项不达标（全量 llvm-cov、全测试、真实宿主全矩阵、回滚演练），另有 CI 与发布形态 2 项流程级阻断——共 **8 组阻断（B1–B8，见 §2）**，全部必需门禁没有完整证据，按任务原文与 proposal 保持 NOT_READY，不执行 crate publish。

```mermaid
flowchart LR
    subgraph 达标["已达标（4）"]
        G1["MSRV 1.95<br/>11.2 PASS"]
        G2["public-api/SemVer<br/>11.3 PASS 30类精确allowlist"]
        G3["benchmark 13/13<br/>11.6 PASS"]
        G4["供应链 deny/audit<br/>11.6 PASS"]
    end
    subgraph 未达标["阻断（B1–B8）"]
        B1["B1 llvm-cov 未执行<br/>11.4"]
        B2["B2 all-features test 环境阻塞<br/>+默认14 failed<br/>11.1"]
        B3["B3 整仓差分 not-run≈8372<br/>未批准差异103<br/>11.5"]
        B4["B4 真实宿主缺口<br/>两族NOT_RUN/矩阵1001<br/>supported=0"]
        B5["B5 回滚演练未执行<br/>11.7"]
        B6["B6 HEAD无CI记录<br/>领先origin 38提交"]
        B7["B7 生产实现缺口<br/>adapter31+lp19+BLOCKED2200"]
        B8["B8 无可交付发布物<br/>publish=false×7<br/>version=0.0.0-design"]
    end
    达标 --> V["发布判定"]
    未达标 --> V
    V --> R["NOT_READY<br/>不执行 crate publish"]
    style R fill:#f9d6d2,stroke:#c0392b,stroke-width:2px
    style 达标 fill:#d5f5e3,stroke:#1e8449
    style 未达标 fill:#fdebd0,stroke:#ca6f1e
```

---

## 1. 发布判定条件逐条对照（proposal 「What Changes」最后一条）

> 原文：「以全量 `cargo llvm-cov`、全测试、MSRV、public-api/SemVer、benchmark、供应链、真实宿主和回滚演练形成最终发布判定；未闭合前保持 `NOT_READY`，不发布 crate。」

| # | 条件 | 对应任务 | 当前状态 | 判定 |
|---|------|---------|---------|------|
| 1 | 全量 `cargo llvm-cov --workspace --all-features` | 11.4 | 从未执行（工具 cargo-llvm-cov 0.9.1 已装，见 `release-gates-11.6.md` §2） | **阻断 B1** |
| 2 | 全测试 | 11.1 | fmt 7/7 PASS、check 默认+all-features PASS、doc 严格 0 error（3 坏链接已修）、clippy type_complexity 已修；但 test all-features 环境阻塞（磁盘 108G 满，0 测试执行）、test 默认 5541 passed/14 failed 未归属清零、clippy `needless_borrows` 待全量复跑、`large_enum_variant` 属外部 workstream | **阻断 B2** |
| 3 | MSRV | 11.2 | `cargo +1.95.0 check --workspace --all-targets --locked` exit 0（`msrv-1.95.log`），已勾选 | 达标 |
| 4 | public-api/SemVer | 11.3 | 30 个批准破坏类别精确匹配 allowlist（count+SHA-256 指纹），`verify_task6_external_public_contract.py` PASS，已勾选；但快照生成自 CI aarch64 工件、PR 门禁脚本 `scripts/verify_pr_semver.py` 依赖 CI 事实源——见 B6 | 达标（附 B6 条件） |
| 5 | benchmark | 11.6 | 13/13 已批准 p99 预算项本机实跑 PASS；runtime p99 预算判定权在 Linux CI（2026-11-08 run `42465116513` 全绿）；已勾选 | 达标 |
| 6 | 供应链 | 11.6 | cargo deny exit 0（四节全 ok）；cargo audit 4 vuln+1 unmaintained+14 unsound 全部在 deny.toml 书面 waiver 内；735 包无 GPL/AGPL/LGPL/EPL/CDDL；已勾选；16 条失效 waiver 建议清理（非阻断） | 达标 |
| 7 | 真实宿主 | 9.x / 11.6 | 9.3 三库 21/21×3、9.4 三族实跑、9.6 双外部池、9.7 三库故障矩阵 22 行均有当日新鲜真实证据；但 libSQL/RBDC 两族整体 NOT_RUN、9.3 矩阵 1,001 行 NOT_RUN（77 profiles）、80 profile 晋升 0 条（supported=0） | **阻断 B4** |
| 8 | 回滚演练 | 11.7 | 灰度与回滚演练从未执行，无恢复时间/状态兼容/旧版本可用性证据 | **阻断 B5** |

跨条件补充阻断（不属单一条件，属"形成最终发布判定"的流程完整性）：

- **B3（整仓差分终态）**：全域 NOT_RUN/未评估 ≈ **8,372**（2.3 用例 6,688 + 3.x 身份 681 至少一层未评估 + 9.3 矩阵 1,001 + 9.4 族级登记 2；4.6 报告口径 8,408，2.3 账本当日 19:21 再刷新 -36）；未批准差异 **103**（2.3 MISMATCH 14 [账本 2026-11-08 19:21 当前值] + 4.2 DIFFERENT 89）。
- **B6（CI 事实源）**：当前 HEAD `d12c2ff1` 领先 `origin/main` **38 个提交**且未推送——当前 HEAD 无任何 CI 运行记录；origin/main 上 public-api snapshot 校验与 clippy -D warnings 两个 job 红（滞后推送态）。全部 CI 绿证据（runtime-benchmark `42465116513`、contracts `41396400600`、`41401827024`）均产生于早于当前 HEAD 的提交。
- **B7（生产实现缺口）**：3.x adapter 正向 31（CPDS 7/XADS 7/canonical Driver 7 无生产实现）+ logical_proxy 正向 19（DriverManager 无 trait 间接层 15）+ 2.3 BLOCKED 2,200 + 4.5 c3p0 89 访问器 0 实现 + 缺陷台账 HIGH 项（E2 deadpool 死锁、D2 testOnReturn）未修。
- **B8（发布形态）**：7 个 crate 全部 `publish = false`（护栏正确，见 §3），workspace 版本 `0.0.0-design` 非可发布语义版本，仓库无 Dockerfile/Helm/K8s manifest/docker-compose——当前**不存在任何可交付给外部用户的发布物形态**。

---

## 2. 阻断清单汇总（RELEASE_READY 的全部缺口）

| 阻断号 | 内容 | 归属 | 解锁路径 |
|---|---|---|---|
| B1 | 全量 `cargo llvm-cov --workspace --all-features` 报告未生成 | 本 change 未完成 | 在磁盘充裕窗口执行并记录 crate/文件/排除项/feature/测试范围 |
| B2 | test all-features 环境阻塞（0 执行）+ 默认 14 failed 未清零 + 1 项 clippy 待复跑 | 环境限制 + 外部 workstream + 既有 druid-admin 缺陷 | ≥120G 独占 target + `CARGO_INCREMENTAL=0` 重跑；druid-admin 13 失败另立整改项；外部 workstream 复验 `create_cancel_07` |
| B3 | not-run≈8,372、未批准差异 103 | 本 change 未完成（2.3/4.6/11.5 未勾） | 桶 A/B/C 分解，见 §5 |
| B4 | libSQL/RBDC 两族 NOT_RUN、9.3 矩阵 1,001 NOT_RUN、supported=0/80 | 外部条件 + 架构约束 | 桶 B（环境/上游）+ 桶 D（平台证据维度） |
| B5 | 灰度/回滚演练未执行 | 本 change 未完成 | 首次设计并执行演练（桶 D 方案 → 桶 C 实施） |
| B6 | 当前 HEAD 无 CI 记录；origin/main 两 job 红 | 流程（未推送） | 推送 38 提交后 CI 复绿（public-api/clippy/runtime-benchmark/contracts 全绿于当前 HEAD） |
| B7 | 3.x adapter 31 + lp 19 生产实现、2.3 BLOCKED 2,200、c3p0、HIGH 缺陷 | 真实缺陷/生产缺口 | 桶 C 生产变更 |
| B8 | 无可交付发布物（publish=false×7、version=0.0.0-design、无部署产物） | 架构/发布决策 | 桶 D 发布形态决策 |

---

## 3. 发布形态核查（RELEASE_READY 硬条件）

| 核查项 | 事实（本报告当日直接取证） | 判定 |
|---|---|---|
| crate publish 状态 | 7 个 crate（druid、druid-rdbc、druid-wrapper、druid-metrics、druid-admin、druid-bench、druid-test）的 `Cargo.toml` **全部 `publish = false`** | 护栏成立：任务原文「不执行 crate publish」在 manifest 层被硬禁止；`cargo publish` 对任一 crate 都会失败 |
| 版本号 | workspace `[workspace.package] version = "0.0.0-design"`，7 crate 全部 `version.workspace = true` | **非可发布语义版本**：`0.0.0-design` 是设计期占位符，crates.io 拒收 0.0.0 且 `-design` 后缀无发布语义；发布前需正式版本策略（semver 初始版本 + 各 crate 独立版本 or lockstep） |
| 可部署产物 | 全仓扫描（排除 vendor/target/node_modules）无 `Dockerfile*`、`*.dockerfile`、`Chart.yaml`、K8s manifest、`docker-compose*`；与 10.3 报告（`admin-production-validation.md` §4「NOT_SUPPORTED：仓库无部署产物」）独立复核一致 | **无可部署产物**。当前交付形态是 crate（不可发布）+ 自包含二进制（无打包/发布通道）。RELEASE_READY 硬条件不成立 |
| api/ 快照与 SemVer 门禁 | `api/*.single-standard.after.txt` ×3 + `api/public-api.aarch64-apple-darwin.sha256`（CI `cargo-public-api 0.52.0` / nightly-2026-08-07 / aarch64-apple-darwin 生成，2026-11-02 刷新；api/ 目录最后提交 2026-11-08，6.1 Wall 下沉后已刷新且 contract PASS）；`api/*.semver-checks.txt` + `api/rdbc-single-standard-breaking.allowlist.tsv`（30 批准破坏类别）；`api/observed/` 保留历史观测 | 快照在位且与 11.3 结论一致；但快照基于 CI 工件、当前 HEAD 未经 CI 校验（B6）。PR 门禁脚本 `scripts/verify_pr_semver.py`（对 PR base 三 crate `cargo semver-checks --release-type patch`）+ `scripts/test_verify_pr_semver.py` 自测在位 |
| 工程护栏（旁证） | workspace `edition 2021`、`rust-version = 1.95`（MSRV 显式声明）、`[workspace.lints.rust] unsafe_code = "forbid"`、`deny.toml` 四节齐全、`rust-toolchain.toml` 在位、4 个 CI workflow（driver-matrix 含 supply-chain job、runtime-benchmark、database-profile-certification、deploy-docs） | 工程化门禁齐备，为未来发布提供了正确基础——但这些护栏目前服务于「设计期不发布」，不构成发布物 |

**结论**：发布形态核查 4 项中 0 项满足"可发布"（publish=false 是**正确的当前护栏**，但同时意味着没有任何发布通道：版本号占位、无部署产物）。B8 成立。

---

## 4. 68 任务状态总表 与 11.x 门禁矩阵

### 4.1 任务状态（52 完成 / 16 未完成）

| 章节 | 完成 | 未完成（未勾选） |
|---|---|---|
| 1. P0 基线冻结与修复（6） | 1.1–1.6 全部 ✅ | — |
| 2. SOURCE_PARITY 与测试资产账本（5） | 2.1、2.2、2.4、2.5 ✅ | **2.3**（163 方法已映射；账本当前：MATCH 263 / APPROVED_DIFFERENCE 13 / MISMATCH 14 / NOT_RUN 6,688 = MISSING 4,488 + BLOCKED 2,200） |
| 3. JDBC 逐方法证据（7） | 3.1 ✅ | **3.2–3.7**（2,001 身份全登记：declaration PASS 1,985/16、contract 1,981/20、adapter 1,168/NA 542/291、logical_proxy 1,193/NA 529/279、real_db 771/NA 567/663；capability SUPPORTED 1,275 + PARTIAL 466 + UNSUPPORTED 260；正向生产缺口 adapter 31 + lp 19） |
| 4. 领域语义差分（6） | 4.1、4.2、4.3、4.4 ✅ | **4.5**（DBCP 别名/DBCP2/Proxool 成立，c3p0 89 访问器 0 实现 + D2 HIGH 缺陷）、**4.6**（harness failure=0 已成立；not-run≈8,372、未批准差异 103 未达终态） |
| 5. Admin 活跃规格收口（5） | 5.1–5.5 全部 ✅ | — |
| 6. ADR-CRATE-003 门面收敛（4） | 6.1、6.2（Wall 全量 + Filter B1 下沉）、6.4 ✅ | **6.3**（剩余收敛与 6.2 B2 同卡点：Filter chain/FilterManager/实现头切换待 public-api 评审） |
| 7. 静态驱动分发（5） | 7.1–7.5 全部 ✅ | — |
| 8. Durable 2PC 协调器（7） | 8.1–8.7 全部 ✅ | — |
| 9. 真实驱动证据矩阵（8） | 9.1–9.8 全部 ✅（9.8 以「晋升 0 条是判据下的诚实结论」收口） | —（结构缺口见桶 D） |
| 10. Metrics 与 Admin 生产验证（4） | 10.1–10.4 全部 ✅ | — |
| 11. 最终门禁与发布判定（8） | 11.2、11.3、11.6 ✅ | **11.1**（all-features test 环境阻塞 + 14 failed 未清零）、**11.4**（llvm-cov 未执行）、**11.5**（not-run≠0）、**11.7**（回滚演练未执行）、**11.8**（本任务） |
| 12. 规格与证据同步（3） | 12.1、12.2 ✅ | **12.3**（sync/archive 待全部完成后；另 `task-evidence.tsv` 仅覆盖 11-02 批次 26 项，落后当前 52 项） |

> 注：9.x 全部勾选的含义是"按判据诚实收口"（未验证不晋升、NOT_RUN 登记），不等于 80 profile 达到可声明支持状态——supported=0 仍是发布阻断（B4）。

### 4.2 11.x 门禁矩阵

| 门禁 | 判定 | 勾选 | 关键证据 | FAIL/BLOCKED 归属 |
|---|---|---|---|---|
| 11.1 全量质量门禁 | **BLOCKED（部分 FAIL）** | ❌ | `release-gates-11.1.md` + `.agent-tmp/gate_111_logs/`：fmt 7/7 PASS、check 默认+all-features PASS、doc 严格修复后 0 error、test 默认 5541/14 failed、test all-features 磁盘满 0 执行 | 环境限制（磁盘/os error 206）+ 外部 workstream（create_cancel_07、large_enum_variant）+ 既有 druid-admin 缺陷（13 failed） |
| 11.2 MSRV 1.95 | PASS | ✅ | `msrv-1.95.log`，`cargo +1.95.0 check --workspace --all-targets --locked` exit 0 | — |
| 11.3 public-api/SemVer | PASS | ✅ | `structural-and-public-api.md`：30 类别精确匹配；EX-002/EX-003 未增长 | CI 复核依赖推送（B6） |
| 11.4 llvm-cov | **NOT_RUN** | ❌ | 无产物，无执行记录 | 本 change 未完成（B1） |
| 11.5 整仓 differential | **FAIL（终态未达）** | ❌ | `domain-differential-summary-4.6.md`：harness failure=0 已成立（bench 10 目标 26+2 tests、SQL 四列 2、source-parity failed=0、账本门禁 EVIDENCE_INTEGRITY_PASS）；not-run≈8,372、未批准差异 103 | 本 change 未完成（B3；依赖 2.3/3.x/9.x） |
| 11.6 benchmark/供应链/真实数据库矩阵 | PASS | ✅ | `release-gates-11.6.md`：13/13 预算 PASS、deny exit 0、audit 全豁免、矩阵当日新鲜、250 命中分类零未处置失败；4 条告警移交本报告（失效 waiver、runtime p99 平台差异、libSQL/RBDC NOT_RUN、origin/main CI 红） | —（告警并入 B4/B6） |
| 11.7 灰度与回滚演练 | **NOT_RUN** | ❌ | 无任何演练产物 | 本 change 未完成（B5） |
| 11.8 最终发布报告 | **本次产出，判定 NOT_READY** | 见 §7 | 本报告 | — |

---

## 5. 缺口四桶清单

### 桶 A：可推进（无需新环境，工作量/修复型）

| # | 缺口 | 数字 | 任务号 |
|---|---|---|---|
| A1 | 2.3 来源用例 MISSING 映射（分批、只做真实断言映射、禁名称猜测） | MISSING 4,488 | 2.3 → 4.6/11.5 |
| A2 | 2.3 MISMATCH 对齐 WallProvider 行为或逐条走批准流程 | MISMATCH 14 | 2.3/4.6 |
| A3 | 3.x declaration/contract 未评估收尾 | 16 + 20 | 3.2–3.7 |
| A4 | 3.x real_db updateObject SQLType 合同缺口 | 4 条 | 3.7 |
| A5 | 4.2 wall 恒真漏检同根因修复 + D7 TOP PERCENT 解析缺口 | 5 + 1 条 | 4.2/4.6 |
| A6 | 4.2 parameterize AST 化改造（DIFFERENT 主要消解路径） | 37 条 | 4.2/4.6 |
| A7 | Admin `sqlTextVisible` 三面口径统一（P3 一致性） | 1 项 | 5.x/10.3 遗留 |
| A8 | deny.toml 失效 waiver 清理 | 16 条 | 11.6 告警 |
| A9 | `task-evidence.tsv` 补 11-03 之后 26 个完成项的关联（12.2 账本滞后） | 26 项 | 12.2/12.3 |
| A10 | 11.1 已修项的全量复跑确认（clippy `needless_borrows` all-features 口径） | 1 项 | 11.1 |
| A11 | 11.4 llvm-cov 执行（工具已装，需磁盘规划） | 1 项 | 11.4（B1） |

### 桶 B：需外部条件（环境/许可/上游/流程）

| # | 缺口 | 数字 | 任务号 |
|---|---|---|---|
| Bb1 | test all-features 重跑窗口：≥120G 独占磁盘 + `CARGO_INCREMENTAL=0` | 1 个窗口 | 11.1（B2） |
| Bb2 | 9.3 其余 77 profiles 真实 runtime + 凭据（Oracle/DB2/达梦等商业库需许可） | 1,001 行 NOT_RUN | 9.3 → B4 |
| Bb3 | libSQL 可达远端（适配器仅 Hrana-over-HTTPS，本地 sqld 不接） | 1 族 | 9.4 → B4 |
| Bb4 | RBDC 上游兼容（驱动族与 workspace 锁定 rbdc 4.9.10 全量不兼容） | 1 族 | 9.4 → B4 |
| Bb5 | 推送 38 个本地提交并等待 CI 复绿（public-api/clippy/runtime-benchmark/contracts 于当前 HEAD） | 38 commits | B6 |
| Bb6 | Windows 环境限制存档（`cargo fmt --all` os error 206 → 逐包绕行；runtime p99 预算判定权在 Linux CI） | 2 项 | 11.1/11.6 |
| Bb7 | K8s 集群实跑（kubectl 无可达集群；且先决于部署产物存在） | 1 项 | 10.3 |

### 桶 C：需生产变更（新增代码/缺陷修复）

| # | 缺口 | 数字 | 任务号 |
|---|---|---|---|
| C1 | 3.x adapter 正向生产实现（CPDS 7 / XADS 7 / canonical Driver 7 + 散点） | 31 条 | 3.5/3.6/3.7（B7） |
| C2 | 3.x logical_proxy 生产实现（DriverManager trait 间接层 15 + 散点） | 19 条 | 3.2/3.7（B7） |
| C3 | 2.3 BLOCKED 对应的 Filter 家族/方言/能力生产实现 | 2,200 case | 2.3（B7） |
| C4 | c3p0 兼容层实现（89 个访问器 0 实现）+ D2 HIGH（testOnReturn 归还即丢弃） | 89 + 1 缺陷 | 4.5 |
| C5 | 9.7 错误分类缺口（MySQL vendor code 丢失、SQLite 无 SQLState 映射） | 2 缺陷 | 9.7 |
| C6 | 9.6 外部池缺陷 E1–E4（E2 HIGH：deadpool+共享缓存死锁） | 4 缺陷 | 9.6 |
| C7 | 9.3 PG 生产缺陷 2 个（裸参数类型推断缺失、int8 入 int4 槽 22P03） | 2 缺陷 | 9.3 |
| C8 | 6.2 B2 实施：Filter chain/FilterManager/实现头切换（评审后） | 1 批 | 6.2/6.3 |
| C9 | 部署产物（Dockerfile/Helm/K8s manifest）——若发布定义包含可部署形态 | 0 → N | B8 |
| C10 | Admin 遗留：OpenAPI 全参数/schema 同源生成、push wire 字段扩展（另立 change）、跨重启持久化 | 3 项 | 5.5/10.3 遗留 |
| C11 | 会话 TTL 可注入时钟（解锁 10.3 的 TTL NOT_RUN 验证） | 1 项 | 10.3 |

### 桶 D：需架构决策

| # | 决策 | 影响面 | 任务号 |
|---|---|---|---|
| D1 | 6.2 B2 的 public-api 评审：Filter trait 家族（54 方法）chain/FilterManager/实现头切换 vs `DruidError` 边界 | 6.3 完成与门面终态 | 6.2/6.3 |
| D2 | `DriverSupportStatus` 数据模型增加逐平台证据维度（当前无平台维度 → 全部证据单平台 windows/x86_64 → supported=0 是结构性上界） | 9.8、80 profile 晋升通道、B4 | 9.8 |
| D3 | 4.2 format pretty printer：自研 AST pretty（44 条结构性 DIFFERENT 唯一消解路径）vs 接受差异走批准 | 4.6/11.5 终态 | 4.2/4.6 |
| D4 | Wall 系 MISMATCH 逐条「生产行为对齐 vs 批准差异」处置原则 | 2.3/4.6 | 2.3 |
| D5 | 发布形态决策：`0.0.0-design` → 正式 semver 版本策略；publish=false 解除条件与节奏；发布物形态（crate only / crate+容器 / 仅二进制） | B8 全部 | 11.8 后续 |
| D6 | 11.7 灰度/回滚演练方案设计（恢复时间、状态兼容、旧版本可用性、无双实现/事务日志丢失的判据） | B5 | 11.7 |
| D7 | 12.3 sync/archive 时机（依赖 11.x 全部闭合 + Admin/两个语义 change 保持独立事实源） | change 生命周期 | 12.3 |

---

## 6. 证据索引

全部验收产物（相对仓库根 `E:\workspaces\workspace-github-easy-4-rust\druid-rust\`）：

| 产物路径（`docs/verification/migration-completion-20261102/` 下） | 日期 | 对应任务 |
|---|---|---|
| `baseline.md`、`baseline-dirty-paths.txt` | 2026-11-02 | 1.1 |
| `linux-ci-all-features.md` / `.log`（CI 41401827024：默认 4435/0、all-features 4619/0） | 2026-11-02 | 1.5 |
| `java-test-cases.tsv`（6,978 case）、`java-test-assets.tsv`（822 资产） | 2026-11-02 | 2.1/2.2 |
| `source-parity-status.tsv` / `source-parity-summary.json`（MATCH 263 / APPROVED 13 / MISMATCH 14 / NOT_RUN 6,688） | 2026-11-08 19:21 | 2.3/2.5/4.6/11.5 |
| `workspace-acceptance-cargo.log`、`workspace-test-*.log/.exit`（整仓验收与门禁日志族） | 2026-11-02 | 2.5/11.1 |
| `java8-method-evidence-baseline.tsv`（2,001 身份基线）、`jdbc-method-baseline.md` | 2026-11-02 / 11-08 | 3.1 |
| `docs/verification/rdbc-first/java8-method-evidence.tsv`（当前分层计数见下） | 2026-11-08 | 3.2–3.7 |
| `pool-filter-stat-acceptance-4.1.md`（七面 29 tests 全绿） | 2026-11-08 | 4.1 |
| `sql-four-column-differential-4.2.md` + `sql-differential/`（220 比较 + 冻结状态矩阵） | 2026-11-08 | 4.2 |
| `rdbc-default-behavior-acceptance.md`（188+41 精确断言） | 2026-11-08 | 4.3 |
| `ha-dynamic-acceptance-4.4.md`（18 tests + D-1/D-2/D-3 登记） | 2026-11-08 | 4.4 |
| `dbcp-compat-acceptance-4.5.md`（22 tests；c3p0 NOT_IMPLEMENTED + D2） | 2026-11-08 | 4.5 |
| `domain-differential-summary-4.6.md` / `.tsv`、`approved-differences-4.6.md`（29 条批准差异） | 2026-11-08 | 4.6/11.5 |
| `structural-and-public-api.md` + `api/` 快照族（最后提交 2026-11-08） | 2026-11-02 / 11-08 | 6.4/11.3 |
| `metrics-overhead-10.1.md` + `metrics-overhead-10.1-percentiles{,-run2,-final}.tsv` | 2026-11-08 | 10.1 |
| `grpc-recovery-3x.log`、`grpc-recovery-matrix.md`（3 轮 51/0） | 2026-11-02 | 10.2 |
| `admin-production-validation.md` + `browser-103/`（14 截图 + validation-result.json） | 2026-11-08 | 10.3 |
| `release-gates-11.1.md` + `.agent-tmp/gate_111_logs/`（24 日志） | 2026-11-08 | 11.1 |
| `msrv-1.95.log` | 2026-11-02 | 11.2 |
| `release-gates-11.6.md` + `.agent-tmp/gate_116_logs/` | 2026-11-08 | 11.6 |
| `driver-matrix-baseline.md`、`driver-profiles-baseline.tsv` | 2026-11-02 | 9.1/9.2 |
| `driver-matrix/`（三库 21×3、toasty/duckdb/http-sql、libsql/rbdc NOT_RUN 登记、bb8/deadpool 外部池、`fault-matrix/` 22 行、`driver-matrix-results-9.3.tsv`、`driver-profiles-baseline-9.8-recheck.tsv`） | 2026-11-08 | 9.3–9.7 |
| `driver-profile-promotion.md`（80 profile 逐条台账，晋升 0 条） | 2026-11-08 | 9.8 |
| `java-rust-differential.log` / `.exit`（11 differential 目标 exit 0） | 2026-11-02 | 4.6/11.5 |
| `task-evidence.tsv`（26 项，11-02 批次） | 2026-11-02 | 12.2 |
| `.agent-tmp/release_118/evidence-collection.log`（本报告取证命令原始输出） | 2026-11-08 | 11.8 |

`java8-method-evidence.tsv` 当前计数（本报告当日 awk 直取证，含 1 行内嵌表头，身份分母 2,001）：declaration PASS 1,985 / UNASSESSED 16；contract PASS 1,981 / UNASSESSED 20；adapter PASS 1,168 / NOT_APPLICABLE 542 / UNASSESSED 291；logical_proxy PASS 1,193 / NOT_APPLICABLE 529 / UNASSESSED 279；real_db PASS 771 / NOT_APPLICABLE 567 / UNASSESSED 663；capability SUPPORTED 1,275 / PARTIAL 466 / UNSUPPORTED 260。

---

## 7. 11.8 能否勾选（判定与依据）

**结论：可以勾选。**

依据（以 tasks.md 11.8 原文为准，逐句对照）：

1. 「**汇总最终发布报告**」——本报告即交付物：68 任务状态表（§4.1）、11.x 门禁矩阵（§4.2）、发布形态核查（§3）、发布判定（§0/§1）、缺口四桶（§5）、证据索引（§6）全部具备。
2. 「**只有全部必需门禁有证据时才给 RELEASE_READY**」——已正确执行：8 组阻断（B1–B8）逐条列明，未给 RELEASE_READY。该句约束的是判定纪律（不许在缺证据时给 READY），不是"必须先达成 READY 才能完成本任务"。
3. 「**验证任何缺口仍保持 NOT_READY 且不执行 crate publish**」——已验证并成立：缺口存在 → 判定 NOT_READY（§0）；7 个 crate manifest 全部 `publish = false`（§3），本任务为只读汇总，未执行任何 publish。

任务文本自身预设了 NOT_READY 分支（「验证任何缺口**仍保持** NOT_READY」），即"诚实判定 NOT_READY"是本任务的合法完成态。因此 11.8 的勾选语义是**「汇总与诚实判定已完成」**，而非「发布就绪」。

两点边界必须与勾选同时成立：

- **勾选 11.8 ≠ change 可 archive**：12.3 仍要求全部实现/测试/验证/规格同步完成后 sync/archive，当前被 B1–B8 与 12.3 自身阻断。
- **勾选 11.8 后 B1–B8 仍是活的阻断清单**：后续推进以 §5 四桶为准，任何一组阻断清零后需更新本报告的 §0/§1 判定（或在全部门禁闭合时以新报告重走 RELEASE_READY 判定）。

（注：按本次任务约束，本 agent 不修改 `openspec/**`；tasks.md 的勾选动作由主会话依据本节依据执行。）

---

## 8. 本报告独占产物与未动文件声明

- 新建：`docs/verification/migration-completion-20261102/final-release-report-11.8.md`（本文件）
- 辅助：`.agent-tmp/release_118/evidence-collection.log`（取证命令原始输出）
- 未修改：任何源码、测试、`Cargo.toml`、`openspec/**`、账本（`source-parity-*`、`java8-method-evidence.tsv`、`task-evidence.tsv`）、`api/**`、`deny.toml`
- 未执行：任何 `cargo build/test`（全部结论来自既有产物 + 只读取证）；任何 publish 动作

---

## 附：报告出具后的即时变更（2026-11-09 主会话补记）

本报告出具时 11.7 尚在并行执行，故 B5 被列为"回滚演练未执行"。**11.7 已于同日完成**（见 `rollback-drill-11.7.md`）：
- 回滚演练真跑：检出 1s → 旧版本全量编译 210s → 状态面确认 248s → 全量确认 1305s（warm 缓存）
- 状态兼容：2PC SQLite 日志同版本跨二进制静默兼容；更高/非法 schema version **fail-loud 拒绝打开**且原始事件零丢失（5 用例新旧两版均通过）
- 旧版本可用性：编译 0 error、druid-rdbc 1313/1313 全绿；workspace 5542 pass / 11 failed（全为既有 admin grpc 红例）
- 无双实现/无丢日志：回滚增量 0 字节，`impl TwoPhaseLogStore` 全仓唯一
- **B5 关闭**；新登记 2 个 feature 门控缺陷（sqlite_real_db_layer_contract_test 无门控、postgres_param_binding/sqlx_real_db_matrix 缺 driver-catalog）→ 并入 B6（CI feature-matrix 必红）

另：门禁修复进展（同日）——doc `-D warnings` 3 处坏链接已修复现 0 error、clippy type_complexity 已修（详见 release-gates-11.1.md 附录）。

**结论不变：RELEASE_READY 不成立，剩余阻断 B1/B2/B3/B4/B6/B7/B8（B5 已关闭）。**
