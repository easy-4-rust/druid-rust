# SQLx Connection 会话状态与驱动值对象修复验证（2026-12-07）

## 修复范围

`SqlxConnectionAdapter` 原来对 client-info、`createSQLXML`、`createStruct` 只返回不支持错误。本次实现：

- `getClientInfo()` / `getClientInfo(String)` / `setClientInfo(String,String)`：驱动侧属性读写、NULL 删除、独立快照；`setClientInfo(Properties)` 复用 canonical 默认整组替换逻辑。
- client-info 使用 `Arc<Mutex<HashMap<...>>>`，raw adapter 转 owned actor 时共享同一状态，避免 actor 化后属性丢失。
- `createSQLXML`：驱动侧 SQLXML 值对象，支持文本、UTF-16 字符流、UTF-8 字节流、一次性读写、writer 关闭校验与幂等 `free`。
- `createStruct`：保留 SQL 类型名与有序属性；空 type map 等价默认读取，非空 type map 在没有 Java 类注册表时精确拒绝。
- `nativeSQL` 继续使用 canonical identity 默认实现，不做猜测性方言重写，本次只补真实数据库证据。
- 更新两处旧的「必须不支持」测试：wrapper 内置 SQLite 合同与 SQLx 真库矩阵，使断言与新的真实能力一致。

未伪造的能力：`setHoldability`、`getNetworkTimeout`、`setNetworkTimeout` 仍保留 UNASSESSED。原因逐条见 `real-db-remaining-disposition-20261207.tsv`。

## TDD 证据

修复前运行：

```text
cargo test -p druid-wrapper --features sqlx --test sqlite_connection_session_objects_test
```

结果：`nativeSQL` 1 passed；client-info、`createSQLXML`、`createStruct` 3 failed，均因原实现返回 0A000。

修复后同一文件扩展为 actor 化、快照隔离、一次性读写、writer 关闭、非空 type map 拒绝、关闭连接拒绝等断言：

```text
running 4 tests
test result: ok. 4 passed; 0 failed
```

## 回归与静态检查

- `cargo test -p druid-wrapper --features sqlx --tests --no-fail-fast -j 4`：**84 suites，439 passed / 0 failed / 14 ignored**。
- `cargo test -p druid --test connection_family_layer_contract_test --test sqlite_real_db_batch2_contract_test --test rowset_family_real_db_contract_test`：**12 + 24 + 27 = 63 passed / 0 failed**。
- `cargo check -p druid-wrapper --no-default-features --lib`：通过，确认零特性组合不受新模块影响。
- `cargo clippy ... --no-deps -- -D warnings`：本次改动无新增警告；命令仅豁免该工作树已有的 wildcard import、matrix `needless_continue/match_same_arms/single_match(_else)` lint。未把这些既有问题算作本次修复。
- 曾出现 rlib 元数据损坏；实测 D 盘 100% 满，改到 E 盘独立 target 后取得上述有效结果，未将损坏构建计为测试证据。

## real_db 账本

`scripts/apply_agent_evidence.py layer .agent-tmp/layer_connection_session_objects.tsv --apply` 回填 7 行：

- `Connection#createSQLXML`
- `Connection#createStruct(String,Object[])`
- `Connection#getClientInfo()`
- `Connection#getClientInfo(String)`
- `Connection#setClientInfo(String,String)`
- `Connection#setClientInfo(Properties)`
- `Connection#nativeSQL(String)`

机械核验：7/7 引用函数存在且包含对应 Rust 入口调用；每行引用真实 SQLite 测试。

门禁结果：

```text
EVIDENCE_INTEGRITY_PASS inventory=2001 ledger=2001 linked=2001 unassessed=0 not_run=0 failed_layers=0
incomplete=416
```

real_db 正向缺口由 122 降为 **115**；这 7 行均由 PARTIAL 升为 SUPPORTED，依据是五层证据全部 PASS，而不是勾选任务或文档声明。
