//! Java `MySqlWallTest10`（Wall MySQL 默认配置综合放行）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/wall/mysql/MySqlWallTest10.java
//!
//! Java 断言默认 `MySqlWallProvider` 放行含 RIGHT JOIN ... USING、反引号
//! 标识符与 IN 列表的查询；SQL 逐字符照抄 Java 原文。

use druid::sql::WallUtils;

/// 对应 Java: com.alibaba.druid.bvt.filter.wall.mysql.MySqlWallTest10#test_true
///
/// 默认配置下 RIGHT JOIN USING(`tag_id`) 查询合法。
#[test]
fn mysql_wall_test10_test_true() {
    let sql = "SELECT t.*,a.param_id FROM lhwtag AS t RIGHT JOIN lhwtag_relation AS a USING(`tag_id`) WHERE a.`type_id`=1 AND a.`param_id` IN ('0', '1', '2', '3', '4', '5', '6', '7', '8', '9') ORDER BY t.`content_count`";
    let valid = WallUtils::is_validate_my_sql(sql).expect("Java asserts this passes validation");
    assert!(valid);
}
