## MODIFIED Requirements

### Requirement: MC-08 Rust 完整实现 JDBC 接口及行为

实现 SHALL 以冻结 Java 8 / JDBC 4.2 的 java.sql 与 javax.sql 公共来源为完整接口分母，使用 Rust 实现。每个签名、重载、继承入口、默认方法及类型/常量 SHALL 保留可追溯映射；类型化描述符合并 Rust 入口不得消除 Java 签名身份。参数、NULL、返回值、异常/SQLState、资源生命周期及对象身份 SHALL 有对应实际行为证据。

分层证据判定 SHALL 维持五层（declaration/contract/adapter/logical_proxy/real_db）与既有状态语义，并增加以下收窄分支：`javax.sql.RowSet` 家族中不发起数据库 I/O、且其配置值不进入任何执行路径的纯客户端属性方法（如 setUrl/getUrl、setDataSourceName、setTypeMap、addRowSetListener/removeRowSetListener），其 real_db 层 MAY 登记为 `NOT_APPLICABLE`，前提是存在一条真实执行测试证明该配置在 RowSet 数据面（真实数据库 reader/writer 循环）上不改变任何数据库可观察行为。进入执行路径的配置（maxRows、maxFieldSize、queryTimeout 等）SHALL NOT 使用该分支，必须维持真实 real_db 证据；`java.sql.Statement`/`Connection`/`ResultSet` 家族方法 SHALL NOT 使用该分支。

#### Scenario: 已批准 Java Druid 差异
- **WHEN** 用户批准十四项 Java Druid 行为差异及 GetResultSet 枚举变更
- **THEN** 只逐项允许确切已观察的 Java Druid 差异，仍独立检验 JDBC 标准行为
- **AND** 不得据此豁免缺失的 JDBC 接口、错误的 Wrapper 语义或未验证方法

#### Scenario: 声称百分之百对齐
- **WHEN** 发布报告声称 JDBC 接口及行为完整对齐
- **THEN** 完整冻结分母中的每项均有入口映射和适用层的实际验证证据，不以声明或编译通过代替
- **AND** JDBC 允许的可选能力不支持须有对应精确标准异常证据，不得以统一不支持占位实现必需能力

#### Scenario: 纯客户端配置方法

- **WHEN** 一条 RowSet 属性方法（如 setDataSourceName）在真实 reader/writer 数据面测试中被驱动，且数据库可观察行为与不设置时完全一致
- **THEN** 该行的 real_db 层可登记为 `NOT_APPLICABLE`，并引用该测试作为判定证据

#### Scenario: 执行配置不适用该分支

- **WHEN** 一条 RowSet 配置（如 setMaxRows）的值在 execute 路径被消费并改变数据库可观察行为（行数截断）
- **THEN** 该行必须维持真实 real_db PASS 证据，不得登记为 `NOT_APPLICABLE`
