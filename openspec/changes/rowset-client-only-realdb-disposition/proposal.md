# Proposal

## Why

`java8-method-evidence.tsv` 的 2001 身份分母中，`javax.sql.RowSet` 的 25 行纯客户端配置/监听器方法（setUrl/getUrl、setCommand/getCommand、setUsername、setPassword、setDataSourceName、setTransactionIsolation、setTypeMap、setReadOnly、setType、setConcurrency、setEscapeProcessing、addRowSetListener/removeRowSetListener 等setter+getter 对）在 Java 语义里就是 disconnected 行集的本地属性读写，不产生任何数据库 I/O。当前 `rdbc-jdbc-method-conformance` 的 MC-08 分层判据只有 PASS/FAIL/UNASSESSED/NOT_RUN/NOT_APPLICABLE 五态，且第 336 行把 NOT_APPLICABLE 限定在静态 DTO/ENUM_KIND/MODULE 声明——这些行为方法永远无法满足 real_db 层，也无法合法退出 UNASSESSED，账本将永久滞留 25 行"看似未完成"的噪音，掩盖真实缺口（当前 691 行 real_db UNASSESSED 中其余为已清单化的后端能力边界）。

实测依据（2026-11-07，`crates/druid/tests/rowset_family_real_db_contract_test.rs`）：RowSet 配置中确有真实消费的三条（setMaxRows/setMaxFieldSize/setQueryTimeout，execute 路径真实截断/限时）已按"配置真实生效"口径升级登记 real_db PASS；本提案只处置其余 25 条经测试证实无数据库 I/O 的纯客户端行。

## What Changes

- 在 `rdbc-jdbc-method-conformance` 的 MC-08 增加一个明确的判定分支：**disconnected 行集的纯客户端配置方法**（不发起数据库 I/O 且其值不进入任何执行路径的属性 getter/setter 与监听器注册/注销）的 real_db 层允许登记为 `NOT_APPLICABLE`，判定证据为一条真实执行测试 demonstrating 该配置不改变任何数据库可观察行为。
- 该分支是**收窄的白名单**：仅适用于 javax.sql.RowSet 家族的属性方法；执行配置（maxRows/maxFieldSize/queryTimeout 等进入执行路径者）不适用，必须维持真实 real_db 证据；任何Statement/Connection/ResultSet 家族方法不适用。
- 4 条 updateObject(SQLType) 重载是 Rust 合同未表达的实现缺口，不属于本提案范围，继续留在生产缺口清单。

## Capabilities

### Modified Capabilities

- `rdbc-jdbc-method-conformance`: MC-08 新增 disconnected 纯客户端配置方法的 real_db NOT_APPLICABLE 分支与判定证据要求。
