//! ADR-CRATE-004 方案 B2 议题 1：[`FilterChainImpl`] 对内核
//! `druid_rdbc::filter::FilterChainOps` 装配/调用合同的实现。
//!
//! 内核只定义合同与顺序语义（注册顺序分发、错误反向退出、末端耗尽放行、
//! 批次降级），本实现全部**委托既有 inherent 方法**：实际 Filter 调用仍由
//! druid 的 chain 执行，既有调用点零改动；池生命周期四钩子经
//! `FilterContext::Connection`（= [`DruidPooledConnection`]）签名在内核表达。
//!
//! 不覆写内核默认实现的方法族（执行/批次/事件/SQL 折叠/属性读取）：内核
//! 默认经 B1 trait 对象桥接按槽位分发，语义与 inherent 方法逐字对应，由
//! `druid-rdbc/tests/filter_chain_ops_contract_test.rs` 锚定。
//!
//! 对应 Java: com.alibaba.druid.filter.FilterChainImpl（内核侧投影合同）。

use super::{
    AfterFilter, Arc, BeforeFilter, Blob, Clob, ClobProxy, Connection, ConnectionFactory,
    ConnectionOpenResult, DataSourceConnectionProvider, DataSourceGetConnectionFilterChain,
    DataSourceReleaseConnectionFilterChain, DruidError, DruidPooledConnection, Duration,
    FilterChainImpl, HashMap, NClob, RdbcClob, RdbcInputStream, RdbcOutputStream, RdbcReader,
    RdbcString, RdbcWriter, RegisteredLob, ResultSetFilter, SqlWarning, StandardLogicalPolicy,
    StandardResourceAdmission, StandardResourceRegistry,
};
use druid_rdbc::filter::{FilterChainOps, StatementMutation};
use druid_rdbc::statement::Statement;

/// LOB 创建钩子的资源治理束：受管资源登记表、资源准入与逻辑策略的聚合。
///
/// 内核合同 [`FilterChainOps::chain_connection_create_blob`] 等以
/// `LobGovernance` 关联类型引用该运行时三件套；内核不建模其内部形态，
/// 本类型即 `druid` 侧绑定。
#[derive(Clone)]
pub struct StandardLobGovernance {
    /// 受管资源登记表（Blob/Clob/NClob 创建后登记身份）。
    registry: Arc<StandardResourceRegistry>,
    /// 资源准入控制（并发/上限治理）。
    admission: Arc<StandardResourceAdmission>,
    /// 逻辑资源策略（登记可见性等治理裁决）。
    policy: Arc<StandardLogicalPolicy>,
}

impl StandardLobGovernance {
    /// 以治理三件套构造治理束。
    ///
    /// 供内核合同路径（`chain_connection_create_*` 的调用方）装配；仓库内
    /// 尚无产品调用点（既有调用走 inherent 方法自带三件套），故标注
    /// `dead_code` 豁免直至首个内核路径调用方落地。
    #[allow(dead_code)]
    pub(crate) fn new(
        registry: Arc<StandardResourceRegistry>,
        admission: Arc<StandardResourceAdmission>,
        policy: Arc<StandardLogicalPolicy>,
    ) -> Self {
        Self {
            registry,
            admission,
            policy,
        }
    }
}

#[async_trait::async_trait]
impl FilterChainOps<DruidPooledConnection> for FilterChainImpl {
    type BeforeObject = dyn BeforeFilter;
    type AfterObject = dyn AfterFilter;
    type ResultSetObject = dyn ResultSetFilter;
    type DataSourceTerminal = dyn DataSourceConnectionProvider;
    type ClobTerminal = dyn ClobProxy;
    type LobGovernance = StandardLobGovernance;
    type RegisteredBlob = RegisteredLob<dyn Blob>;
    type RegisteredClob = RegisteredLob<dyn Clob>;
    type RegisteredNClob = RegisteredLob<dyn NClob>;
    type Opened = ConnectionOpenResult;

    // ─────────────────────── 装配合同 ───────────────────────

    fn chain_is_empty(&self) -> bool {
        self.is_empty()
    }

    fn chain_before_count(&self) -> usize {
        self.before_count()
    }

    fn chain_after_count(&self) -> usize {
        self.after_count()
    }

    fn chain_result_set_count(&self) -> usize {
        self.result_set_count()
    }

    fn chain_filter_class_names(&self) -> &[String] {
        self.filter_class_names()
    }

    fn chain_contains_filter_class_name(&self, class_name: &str) -> bool {
        self.contains_filter_class_name(class_name)
    }

    fn chain_before_filters(&self) -> &[Arc<Self::BeforeObject>] {
        &self.before
    }

    fn chain_after_filters(&self) -> &[Arc<Self::AfterObject>] {
        &self.after
    }

    fn chain_result_set_filters(&self) -> &[Arc<Self::ResultSetObject>] {
        &self.result_set
    }

    fn chain_add_before(&mut self, filter: Arc<Self::BeforeObject>) {
        self.add_before(filter);
    }

    fn chain_add_after(&mut self, filter: Arc<Self::AfterObject>) {
        self.add_after(filter);
    }

    fn chain_add_result_set(&mut self, filter: Arc<Self::ResultSetObject>) {
        self.add_result_set(filter);
    }

    fn chain_add_registered_filter(
        &mut self,
        class_name: String,
        before: Arc<Self::BeforeObject>,
        after: Arc<Self::AfterObject>,
        result_set: Arc<Self::ResultSetObject>,
    ) {
        self.add_registered_filter(class_name, before, after, result_set);
    }

    async fn chain_init_filters(&self) -> Result<(), DruidError> {
        self.init_filters().await
    }

    async fn chain_configure_filters(
        &self,
        properties: &HashMap<String, String>,
        system_properties: &HashMap<String, String>,
    ) -> Result<(), DruidError> {
        self.configure_filters(properties, system_properties)
    }

    async fn chain_destroy_filters(&self) {
        self.destroy_filters().await;
    }

    // ─────────────── 池生命周期四钩子 ───────────────

    async fn chain_data_source_get_connection(
        &self,
        terminal: &Self::DataSourceTerminal,
        max_wait: Duration,
    ) -> Result<DruidPooledConnection, DruidError> {
        DataSourceGetConnectionFilterChain::new(&self.before, terminal)
            .data_source_get_connection(max_wait)
            .await
    }

    async fn chain_data_source_release_connection(
        &self,
        connection: &mut DruidPooledConnection,
    ) -> Result<(), DruidError> {
        DataSourceReleaseConnectionFilterChain::new(&self.before)
            .data_source_recycle(connection)
            .await
    }

    async fn chain_connection_open(
        &self,
        factory: &dyn ConnectionFactory,
        properties: &mut HashMap<String, String>,
        login_timeout_seconds: i32,
        next_connection_id: &mut (dyn FnMut() -> u64 + Send),
    ) -> Result<ConnectionOpenResult, DruidError> {
        self.connection_open(
            factory,
            properties,
            login_timeout_seconds,
            next_connection_id,
        )
        .await
    }

    async fn chain_connection_close(
        &self,
        factory: &dyn ConnectionFactory,
        physical: &mut Box<dyn Connection>,
        connection_id: u64,
        connection_age: Duration,
    ) -> Result<(), DruidError> {
        self.connection_close(factory, physical, connection_id, connection_age)
            .await
    }

    // ─────────────── 标准连接 around 钩子 ───────────────

    async fn chain_connection_get_warnings(
        &self,
        connection: &mut dyn Connection,
    ) -> Result<Option<SqlWarning>, DruidError> {
        self.connection_get_warnings(connection).await
    }

    async fn chain_connection_clear_warnings(
        &self,
        connection: &mut dyn Connection,
    ) -> Result<(), DruidError> {
        self.connection_clear_warnings(connection).await
    }

    async fn chain_standard_connection_get_meta_data(
        &self,
        connection: &mut dyn Connection,
        connection_id: u64,
    ) -> Result<Box<dyn druid_rdbc::metadata::DatabaseMetaData>, DruidError> {
        self.standard_connection_meta_data(connection, connection_id)
            .await
    }

    async fn chain_connection_create_blob(
        &self,
        connection: &mut dyn Connection,
        governance: &StandardLobGovernance,
    ) -> Result<RegisteredLob<dyn Blob>, DruidError> {
        self.connection_create_blob(
            connection,
            Arc::clone(&governance.registry),
            Arc::clone(&governance.admission),
            Arc::clone(&governance.policy),
        )
        .await
    }

    async fn chain_connection_create_clob(
        &self,
        connection: &mut dyn Connection,
        governance: &StandardLobGovernance,
    ) -> Result<RegisteredLob<dyn Clob>, DruidError> {
        self.connection_create_clob(
            connection,
            Arc::clone(&governance.registry),
            Arc::clone(&governance.admission),
            Arc::clone(&governance.policy),
        )
        .await
    }

    async fn chain_connection_create_n_clob(
        &self,
        connection: &mut dyn Connection,
        governance: &StandardLobGovernance,
    ) -> Result<RegisteredLob<dyn NClob>, DruidError> {
        self.connection_create_n_clob(
            connection,
            Arc::clone(&governance.registry),
            Arc::clone(&governance.admission),
            Arc::clone(&governance.policy),
        )
        .await
    }

    // ─────────────── 标准语句/Callable around 钩子 ───────────────

    async fn chain_standard_statement_clear_batch(
        &self,
        statement: &mut dyn Statement,
    ) -> Result<(), DruidError> {
        self.standard_statement_clear_batch(statement)
    }

    async fn chain_standard_statement_mutation(
        &self,
        statement: &mut dyn Statement,
        mutation: StatementMutation,
    ) -> Result<StatementMutation, DruidError> {
        self.standard_statement_mutation(statement, mutation)
    }

    async fn chain_standard_callable_was_null(
        &self,
        terminal: &mut (dyn FnMut() -> Result<bool, DruidError> + Send),
    ) -> Result<bool, DruidError> {
        self.standard_callable_was_null(terminal)
    }

    async fn chain_standard_statement_get_warnings(
        &self,
        statement: &mut dyn Statement,
    ) -> Result<Option<SqlWarning>, DruidError> {
        self.standard_statement_get_warnings(statement)
    }

    async fn chain_standard_statement_clear_warnings(
        &self,
        statement: &mut dyn Statement,
    ) -> Result<(), DruidError> {
        self.standard_statement_clear_warnings(statement)
    }

    // ─────────────── Clob 族 around 钩子 ───────────────

    async fn chain_clob_length(&self, wrapper: &dyn ClobProxy) -> Result<i64, DruidError> {
        self.clob_length(wrapper).await
    }

    async fn chain_clob_get_sub_string(
        &self,
        wrapper: &dyn ClobProxy,
        position: i64,
        length: i32,
    ) -> Result<RdbcString, DruidError> {
        self.clob_get_sub_string(wrapper, position, length).await
    }

    async fn chain_clob_get_character_stream(
        &self,
        wrapper: &dyn ClobProxy,
    ) -> Result<RdbcReader, DruidError> {
        self.clob_get_character_stream(wrapper).await
    }

    async fn chain_clob_get_ascii_stream(
        &self,
        wrapper: &dyn ClobProxy,
    ) -> Result<RdbcInputStream, DruidError> {
        self.clob_get_ascii_stream(wrapper).await
    }

    async fn chain_clob_get_character_stream_range(
        &self,
        wrapper: &dyn ClobProxy,
        position: i64,
        length: i64,
    ) -> Result<RdbcReader, DruidError> {
        self.clob_get_character_stream_range(wrapper, position, length)
            .await
    }

    async fn chain_clob_position_string(
        &self,
        wrapper: &dyn ClobProxy,
        pattern: &RdbcString,
        start: i64,
    ) -> Result<Option<i64>, DruidError> {
        self.clob_position_string(wrapper, pattern, start).await
    }

    async fn chain_clob_position_clob(
        &self,
        wrapper: &dyn ClobProxy,
        pattern: &RdbcClob,
        start: i64,
    ) -> Result<Option<i64>, DruidError> {
        self.clob_position_clob(wrapper, pattern, start).await
    }

    async fn chain_clob_set_string(
        &self,
        wrapper: &dyn ClobProxy,
        position: i64,
        value: &RdbcString,
    ) -> Result<i32, DruidError> {
        self.clob_set_string(wrapper, position, value).await
    }

    async fn chain_clob_set_string_range(
        &self,
        wrapper: &dyn ClobProxy,
        position: i64,
        value: &RdbcString,
        offset: i32,
        length: i32,
    ) -> Result<i32, DruidError> {
        self.clob_set_string_range(wrapper, position, value, offset, length)
            .await
    }

    async fn chain_clob_set_ascii_stream(
        &self,
        wrapper: &dyn ClobProxy,
        position: i64,
    ) -> Result<RdbcOutputStream, DruidError> {
        self.clob_set_ascii_stream(wrapper, position).await
    }

    async fn chain_clob_set_character_stream(
        &self,
        wrapper: &dyn ClobProxy,
        position: i64,
    ) -> Result<RdbcWriter, DruidError> {
        self.clob_set_character_stream(wrapper, position).await
    }

    async fn chain_clob_truncate(
        &self,
        wrapper: &dyn ClobProxy,
        length: i64,
    ) -> Result<(), DruidError> {
        self.clob_truncate(wrapper, length).await
    }

    async fn chain_clob_free(&self, wrapper: &dyn ClobProxy) -> Result<(), DruidError> {
        self.clob_free(wrapper).await
    }
}
