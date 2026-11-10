# Tasks

- [x] 1. 扩展 `druid_rdbc::metadata::ParameterDescriptor`：增加可选 `class_name` 与 `type_code`（additive，不改 `new()` 签名），trait 增加 `parameter_class_name(index)` / `parameter_type(index)` 带默认实现（缺数据时返回精确 `UnsupportedOperation`）
- [x] 2. druid 侧 `druid::sql::ParameterMetaData` 填充两个新字段，并补真实测试驱动 canonical trait 路径
- [x] 3. 为 `DriverManager` 15 行与 `SQLPermission` 2 行按 MC-08 新分支登记 `logical_proxy = NOT_APPLICABLE`（引用 adapter 层既有证据）
- [x] 4. 更新 `scripts/verify_java8_method_evidence.py`：NOT_APPLICABLE 的新分支需 fail-closed 校验（限 DriverManager 静态方法类 + 构造器身份，且 adapter 必须 PASS）
- [ ] 5. 同步账本 SHA、verifier 单测计数、baseline/progress 文档；跑通全部门禁后 sync/archive

## 实施记录（2026-11-11）

- 任务 1：`ParameterDescriptor` 增加 `class_name`/`type_code`（`with_class_name`/`with_type_code`，`new()` 签名不变）；trait 增加 `parameter_class_name`/`parameter_type`，缺数据时返回精确 `UnsupportedOperation`（`parameter_meta_data_class_name` / `parameter_meta_data_type`）
- 任务 2：druid `parameter()` 填充两字段；`parameter_meta_data_canonical_entries_test` 6 tests 全绿
- 任务 3：DriverManager 15 行 + SQLPermission 2 行 `logical_proxy = NOT_APPLICABLE`；ParameterMetaData 2 行 `logical_proxy = PASS`（canonical 入口真实驱动）。**logical_proxy 正向缺口 19 → 0**（UNASSESSED 260 全为 UNSUPPORTED 负向定义性留白）
- 任务 4：verifier 新增 fail-closed 规则（限 DriverManager 静态方法类 + 构造器身份，且要求 adapter PASS）；单测 21 → 24（3 项覆盖允许/跨家族拒绝/缺 adapter 拒绝）
- 任务 5（待办）：sync/archive 需在 12.3 归档批次统一执行
