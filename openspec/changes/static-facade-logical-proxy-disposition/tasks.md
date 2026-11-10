# Tasks

- [ ] 1. 扩展 `druid_rdbc::metadata::ParameterDescriptor`：增加可选 `class_name` 与 `type_code`（additive，不改 `new()` 签名），trait 增加 `parameter_class_name(index)` / `parameter_type(index)` 带默认实现（缺数据时返回精确 `UnsupportedOperation`）
- [ ] 2. druid 侧 `druid::sql::ParameterMetaData` 填充两个新字段，并补真实测试驱动 canonical trait 路径
- [ ] 3. 为 `DriverManager` 15 行与 `SQLPermission` 2 行按 MC-08 新分支登记 `logical_proxy = NOT_APPLICABLE`（引用 adapter 层既有证据）
- [ ] 4. 更新 `scripts/verify_java8_method_evidence.py`：NOT_APPLICABLE 的新分支需 fail-closed 校验（限 DriverManager 静态方法类 + 构造器身份，且 adapter 必须 PASS）
- [ ] 5. 同步账本 SHA、verifier 单测计数、baseline/progress 文档；跑通全部门禁后 sync/archive
