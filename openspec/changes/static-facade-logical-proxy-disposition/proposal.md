# Proposal

## Why

`java8-method-evidence.tsv` 的 2001 身份分母中，`logical_proxy` 层仍有 **19 行正向缺口**（非 UNSUPPORTED 定义性留白）：

- **`java.sql.DriverManager` 15 行**：Java 中 `DriverManager` 是**无接口的静态方法类**（final class + static methods），不存在可被代理的接口方法。Rust 侧 `druid_rdbc::driver::DriverManager` 同样是 inherent 静态方法结构体。`logical_proxy` 的定义是"Java **接口方法**由 canonical trait 代理暴露"——对静态方法类而言该层在结构上无对象，而 spec 第 336 行又把 DriverManager 明确排除在 NOT_APPLICABLE 之外，导致这 15 行永久无法合法退出 UNASSESSED。
- **`java.sql.SQLPermission` 2 行**：构造器（`<init>`）。构造器不属接口方法；Rust 侧 `druid::sql::SqlPermission::new` 是唯一入口，adapter 层已 PASS。
- **`java.sql.ParameterMetaData` 2 行**（`getParameterClassName` / `getParameterType`）：canonical trait `druid_rdbc::metadata::ParameterMetaData` 只有 `parameter_count()` 与 `parameter() -> ParameterDescriptor{type_name, mode, nullability}`，**无 Java class name 与 java.sql.Types 整数类型码入口**——这是真实生产缺口（adapter 层已 PASS，因 druid 侧 `druid::sql::ParameterMetaData` 有该方法）。

实测依据：`docs/verification/migration-completion-20261102/domain-differential-summary-4.6.md` §附（2026-11-10 刷新）与账本本层计数。

## What Changes

- 在 `rdbc-jdbc-method-conformance` 的 MC-08 增加两条收窄判定分支：
  1. **静态方法类**（Java 侧为 final class + 仅 static 方法、无对应接口）：`logical_proxy` 层允许登记 `NOT_APPLICABLE`，判据是该类在冻结 Java 分母中无 interface 声明（由 inventory 的 owner 类型可判定），且 `adapter` 层已有真实证据。适用范围**仅** `java.sql.DriverManager`（冻结分母中唯一的静态方法类）。
  2. **构造器**：`<init>` 身份不属接口方法，`logical_proxy` 允许 `NOT_APPLICABLE`，判据是 `adapter` 层已有真实构造测试。
- `ParameterMetaData#getParameterClassName` / `#getParameterType` **不使用**上述分支：它们是真实生产缺口，需扩展 canonical trait（`ParameterDescriptor` 增加可选 `class_name` 与 `type_code`，trait 增加两个带默认实现的访问器）。

## Capabilities

### Modified Capabilities

- `rdbc-jdbc-method-conformance`: MC-08 增加静态方法类与构造器的 logical_proxy NOT_APPLICABLE 分支，以及 ParameterMetaData 两个缺失入口的生产要求。
