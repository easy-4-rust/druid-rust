## MODIFIED Requirements

### Requirement: MC-08 Rust 完整实现 JDBC 接口及行为

实现 SHALL 以冻结 Java 8 / JDBC 4.2 的 java.sql 与 javax.sql 公共来源为完整接口分母，使用 Rust 实现。每个签名、重载、继承入口、默认方法及类型/常量 SHALL 保留可追溯映射；类型化描述符合并 Rust 入口不得消除 Java 签名身份。参数、NULL、返回值、异常/SQLState、资源生命周期及对象身份 SHALL 有对应实际行为证据。

分层证据判定 SHALL 维持五层（declaration/contract/adapter/logical_proxy/real_db）与既有状态语义，并增加以下收窄分支：`javax.sql.RowSet` 家族中不发起数据库 I/O、且其配置值不进入任何执行路径的纯客户端属性方法，其 real_db 层 MAY 登记为 `NOT_APPLICABLE`（前提是存在真实执行测试证明该配置不改变任何数据库可观察行为）；`java.sql.DriverManager`（冻结分母中唯一的静态方法类，无对应接口）的 `logical_proxy` 层 MAY 登记为 `NOT_APPLICABLE`；构造器（`<init>`)身份的 `logical_proxy` 层 MAY 登记为 `NOT_APPLICABLE`。上述两条新增分支均要求该身份的 `adapter` 层已有真实证据。进入执行路径的配置、`java.sql.Statement`/`Connection`/`ResultSet` 家族方法、以及 `getParameterClassName`/`getParameterType` 等真实生产缺口 SHALL NOT 使用 NOT_APPLICABLE。

#### Scenario: 已批准 Java Druid 差异
- **WHEN** 用户批准十四项 Java Druid 行为差异及 GetResultSet 枚举变更
- **THEN** 只逐项允许确切已观察的 Java Druid 差异，仍独立检验 JDBC 标准行为
- **AND** 不得据此豁免缺失的 JDBC 接口、错误的 Wrapper 语义或未验证方法

#### Scenario: 声称百分之百对齐
- **WHEN** 发布报告声称 JDBC 接口及行为完整对齐
- **THEN** 完整冻结分母中的每项均有入口映射和适用层的实际验证证据，不以声明或编译通过代替
- **AND** JDBC 允许的可选能力不支持须有对应精确标准异常证据，不得以统一不支持占位实现必需能力

#### Scenario: 静态方法类与构造器的 logical_proxy 判定
- **WHEN** 一条身份的 owner 是冻结分母中的静态方法类（DriverManager），或该身份是构造器 `<init>`
- **THEN** 其 logical_proxy 层可登记 NOT_APPLICABLE，且必须已有 adapter 层 PASS 证据

#### Scenario: 真实生产缺口不得豁免
- **WHEN** 一条身份是接口方法但 canonical trait 缺少对应入口（如 ParameterMetaData#getParameterClassName）
- **THEN** 不得登记 NOT_APPLICABLE，必须扩展 canonical trait 并补真实证据
