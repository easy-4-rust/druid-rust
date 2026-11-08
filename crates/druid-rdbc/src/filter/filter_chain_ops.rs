//! Filter 链装配/调用合同（ADR-CRATE-004 方案 B2 议题 1）。
//!
//! 对应 Java：`com.alibaba.druid.filter.FilterChainImpl` 的公开方法集合与
//! `FilterManager#loadFilter` 的装配入口。本模块把 [`crate::filter::BeforeFilter`]
//! 等 trait 家族"留驻 `druid` 侧"的成员（签名引用产品运行时调用链/值类型的
//! 28 个成员，ADR §5 记 29 为含链级 dispatch 口径）的**装配与调用合同**下沉
//! 内核：
//!
//! - 内核只定义**合同与顺序语义**（注册顺序分发、错误反向退出、末端耗尽
//!   放行、批次降级），不复制执行逻辑；产品侧 [`crate::filter::FilterContext`]
//!   关联 `C::Connection`/`C::Error` 抽象池化连接与产品错误，池生命周期四钩子
//!   （获取/归还/建立/关闭连接）在内核返回或接收 `C::Connection`；
//! - 与内核类型系统尚不能表达的产品运行时形态（数据源状态视图、Clob 代理、
//!   资源治理三件套、已登记 LOB、建链产物等）经关联类型 opaque 绑定，由
//!   `druid` 侧绑定本地类型（`dyn DataSourceConnectionProvider`、
//!   `dyn ClobProxy`、`ConnectionOpenResult`、`RegisteredLob<_>` 等），既有
//!   调用点零改动；
//! - 结果集（ResultSetFilter）链级 dispatch 不在本合同内：B1 未桥接该 trait
//!   （含 GAT 成员），留待后续议题，见 [`FilterChainOps`] 关联类型
//!   `ResultSetObject` 的说明。
//!
//! `druid` 侧 `FilterChainImpl` 按本合同实现（委托既有 inherent 方法，保留
//! dyn 桥接）；合同测试见 `druid-rdbc/tests/filter_chain_ops_contract_test.rs`。

use super::filter_context::FilterContext;
use super::statement_mutation::StatementMutation;
use super::{
    AfterFilter, BatchExecContext, BeforeFilter, ConnectionEvent, ConnectionEventContext,
    ExecContext, StatementEvent, StatementEventContext, StatementPropertyEvent,
};
use crate::connection::Connection;
use crate::driver::ConnectionFactory;
use crate::error::SqlWarning;
use crate::metadata::DatabaseMetaData;
use crate::statement::{ExecResult, Statement};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Filter 链的装配/调用合同。
///
/// 泛型参数 `C` 是过滤器链运行时上下文（见 [`FilterContext`]）；错误经
/// `C::Error` 传播，池化连接经 `C::Connection` 传播。
///
/// # 顺序语义（本合同的定义性约定）
///
/// - **装配**：三类过滤器槽位（before/after/result_set）各自保持注册顺序；
///   同类名注册按 Java `FilterManager` 规则忽略大小写去重（由实现方在装配
///   入口保证，合同只暴露 [`Self::chain_contains_filter_class_name`] 查询）；
/// - **执行前置**：按 before 注册顺序分发；第 i 个过滤器失败时，对已完成的
///   `[0, i)` 按**逆序**通知 `before_execute_error`（错误反向退出），随后返回
///   首个错误；
/// - **执行后置**：按 after **逆序**分发；全部执行后返回首个错误（不短路，
///   保证通知完整性）；
/// - **批次降级**：单条入口失败不改变批次入口的独立分发；内核 [`AfterFilter`]
///   的 `after_batch` 默认降级为单条 [`AfterFilter::after`]（要求 `C::Error:
///   Clone`），本合同沿用同一方法级上界，不上提至 [`FilterContext::Error`]
///   （ADR-CRATE-004 B2 议题 3 裁决：上提是公共关联类型加约束，属 breaking
///   变更，B2 不做）；
/// - **around/末端耗尽**：包围型钩子按注册顺序逐层委托，最后一个过滤器之后
///   由**末端**（产品运行时终端：物理关闭、驱动语句、Clob 原生操作等）放行；
/// - **生命周期**：`init`/`configure` 按注册顺序执行，首个错误中止；`destroy`
///   按注册顺序执行且**不因单个过滤器失败中止**（逐个记录后继续）。
///
/// # 关联类型
///
/// 与内核类型系统尚不能表达的产品运行时形态经 opaque 关联类型绑定；`druid`
/// 侧绑定见 `druid::core::filter_chain_impl` 的合同实现。
#[async_trait::async_trait]
pub trait FilterChainOps<C: FilterContext>: Send + Sync {
    /// 前置过滤器槽位对象类型。
    ///
    /// `druid` 侧绑定本地 `dyn BeforeFilter`；其满足内核
    /// [`BeforeFilter<C>`](BeforeFilter)（ADR-CRATE-004 B1 trait 对象桥接），
    /// 内核默认实现因此可直接按合同驱动产品过滤器集合。
    type BeforeObject: ?Sized + BeforeFilter<C> + Send + Sync;

    /// 后置过滤器槽位对象类型（同 [`Self::BeforeObject`] 说明）。
    type AfterObject: ?Sized + AfterFilter<C> + Send + Sync;

    /// 结果集过滤器槽位对象类型。
    ///
    /// B2 保持 opaque（无内核上界）：B1 未桥接 [`crate::filter::ResultSetFilter`]
    /// （其含 GAT 成员），绑定内核上界待该 trait 桥接后收紧。
    type ResultSetObject: ?Sized + Send + Sync;

    /// 数据源直取终端（池生命周期钩子"获取连接"的末端）。
    ///
    /// 合同要求终端至少暴露：数据源名称、数据源池状态视图、绕过过滤器的
    /// 直取入口（Java: `DruidDataSource#getConnectionDirect`）。池状态视图
    /// 为产品运行时类型，内核不建模，故 opaque；`druid` 侧绑定
    /// `dyn DataSourceConnectionProvider`。
    type DataSourceTerminal: ?Sized + Send + Sync;

    /// Clob 代理终端（Clob 族钩子的末端）。
    ///
    /// 合同要求终端至少暴露：所属连接 ID 与原始 [`crate::resource::RdbcClob`]
    /// 句柄；`druid` 侧绑定 `dyn ClobProxy`。
    type ClobTerminal: ?Sized + Send + Sync;

    /// LOB 创建钩子的资源治理环境（registry/admission/policy 三件套）。
    ///
    /// 产品运行时治理类型，内核不建模，故 opaque；`druid` 侧绑定本合同
    /// 实现文件内的治理束类型。
    type LobGovernance: Send;

    /// Blob 创建钩子的产物类型；`druid` 侧绑定 `RegisteredLob<dyn Blob>`。
    type RegisteredBlob;

    /// Clob 创建钩子的产物类型；`druid` 侧绑定 `RegisteredLob<dyn Clob>`。
    type RegisteredClob;

    /// NClob 创建钩子的产物类型；`druid` 侧绑定 `RegisteredLob<dyn NClob>`。
    type RegisteredNClob;

    /// 连接建立链的产物类型。
    ///
    /// 池准入与所有权转移发生在链返回之后（`PoolInner`），产物非
    /// `C::Connection` 本身，故以关联类型抽象；`druid` 侧绑定
    /// `ConnectionOpenResult`。完全统一为 `C::Connection` 需池准入合同同步
    /// 下沉，超出 B2 议题范围（评审报告 §边界）。
    type Opened;

    // ─────────────────────── 装配合同 ───────────────────────

    /// 链是否未装配任何过滤器（三类槽位均为空）。
    fn chain_is_empty(&self) -> bool;

    /// 前置过滤器数量。
    fn chain_before_count(&self) -> usize;

    /// 后置过滤器数量。
    fn chain_after_count(&self) -> usize;

    /// 结果集过滤器数量。
    fn chain_result_set_count(&self) -> usize;

    /// 已装配过滤器的注册类名（注册顺序）。
    fn chain_filter_class_names(&self) -> &[String];

    /// 链中是否已有精确类名，区分大小写。
    /// 对应 Java: FilterManager#existsFilter。
    fn chain_contains_filter_class_name(&self, class_name: &str) -> bool;

    /// 前置过滤器槽位视图（注册顺序）。
    fn chain_before_filters(&self) -> &[Arc<Self::BeforeObject>];

    /// 后置过滤器槽位视图（注册顺序）。
    fn chain_after_filters(&self) -> &[Arc<Self::AfterObject>];

    /// 结果集过滤器槽位视图（注册顺序）。
    fn chain_result_set_filters(&self) -> &[Arc<Self::ResultSetObject>];

    /// 追加一个前置过滤器（注册顺序分发）。
    fn chain_add_before(&mut self, filter: Arc<Self::BeforeObject>);

    /// 追加一个后置过滤器（逆序分发）。
    fn chain_add_after(&mut self, filter: Arc<Self::AfterObject>);

    /// 追加一个结果集过滤器。
    fn chain_add_result_set(&mut self, filter: Arc<Self::ResultSetObject>);

    /// 以注册类名装配三视图过滤器（Java `FilterManager#loadFilter` 入口）。
    ///
    /// 合同等价于 [`Self::chain_add_before`] + [`Self::chain_add_after`] +
    /// [`Self::chain_add_result_set`] + 类名登记一次。
    fn chain_add_registered_filter(
        &mut self,
        class_name: String,
        before: Arc<Self::BeforeObject>,
        after: Arc<Self::AfterObject>,
        result_set: Arc<Self::ResultSetObject>,
    );

    /// 初始化全部前置过滤器；按注册顺序执行，首个错误中止。
    /// 对应 Java: FilterManager#filterInit（顺序语义）。
    async fn chain_init_filters(&self) -> Result<(), C::Error>;

    /// 从连接属性与系统属性装载全部前置过滤器配置；按注册顺序执行，
    /// 首个错误中止。对应 Java: FilterManager#filterConfig。
    async fn chain_configure_filters(
        &self,
        properties: &HashMap<String, String>,
        system_properties: &HashMap<String, String>,
    ) -> Result<(), C::Error>;

    /// 销毁全部前置过滤器；按注册顺序执行，单个失败不中止（逐个记录后
    /// 继续）。对应 Java: FilterManager#filterDestroy。
    async fn chain_destroy_filters(&self);

    // ─────────────── 池生命周期四钩子（返回/接收 C::Connection） ───────────────

    /// 池生命周期钩子：经过滤器链获取连接。
    ///
    /// 按前置注册顺序分发 [`crate::filter::FilterContext`] 上下文内的过滤
    /// 决策，全体放行或短路后由数据源直取终端放行；返回
    /// [`C::Connection`](FilterContext::Connection)。
    /// 对应 Java: FilterChainImpl#dataSource_getConnection。
    async fn chain_data_source_get_connection(
        &self,
        terminal: &Self::DataSourceTerminal,
        max_wait: Duration,
    ) -> Result<C::Connection, C::Error>;

    /// 池生命周期钩子：经过滤器链归还连接。
    ///
    /// 参数为 [`C::Connection`](FilterContext::Connection)；终端为池化连接
    /// 自身的回收入口。
    /// 对应 Java: FilterChainImpl#dataSource_releaseConnection。
    async fn chain_data_source_release_connection(
        &self,
        connection: &mut C::Connection,
    ) -> Result<(), C::Error>;

    /// 池生命周期钩子：经过滤器链建立物理连接。
    ///
    /// 过滤器可改写连接属性、短路或包超时；登录超时秒数与连接 ID 分配由
    /// 调用方注入。产物类型见 [`Self::Opened`]。
    /// 对应 Java: FilterChainImpl#connection_connect。
    async fn chain_connection_open(
        &self,
        factory: &dyn ConnectionFactory,
        properties: &mut HashMap<String, String>,
        login_timeout_seconds: i32,
        next_connection_id: &mut (dyn FnMut() -> u64 + Send),
    ) -> Result<Self::Opened, C::Error>;

    /// 池生命周期钩子：经过滤器链物理关闭连接。
    ///
    /// `physical` 为 owned 标准连接（内核 [`Connection`] 类型对象）；
    /// 对应 Java: FilterChainImpl#connection_close。
    async fn chain_connection_close(
        &self,
        factory: &dyn ConnectionFactory,
        physical: &mut Box<dyn Connection>,
        connection_id: u64,
        connection_age: Duration,
    ) -> Result<(), C::Error>;

    // ─────────────── 标准连接 around 钩子（内核类型直表达） ───────────────

    /// 按注册顺序读取标准连接警告，允许过滤器包围或短路；末端返回驱动警告。
    /// 对应 Java: FilterChainImpl#connection_getWarnings。
    async fn chain_connection_get_warnings(
        &self,
        connection: &mut dyn Connection,
    ) -> Result<Option<SqlWarning>, C::Error>;

    /// 按注册顺序清除标准连接警告，允许过滤器包围或短路。
    /// 对应 Java: FilterChainImpl#connection_clearWarnings。
    async fn chain_connection_clear_warnings(
        &self,
        connection: &mut dyn Connection,
    ) -> Result<(), C::Error>;

    /// 从首个过滤器包围完整标准 metadata 获取；末端返回受管原始对象。
    /// 对应 Java: FilterChainImpl#connection_getMetaData。
    async fn chain_standard_connection_get_meta_data(
        &self,
        connection: &mut dyn Connection,
        connection_id: u64,
    ) -> Result<Box<dyn DatabaseMetaData>, C::Error>;

    /// 在标准连接上以注册顺序创建 Blob，返回已登记产物。
    /// 对应 Java: FilterChainImpl#connection_createBlob。
    async fn chain_connection_create_blob(
        &self,
        connection: &mut dyn Connection,
        governance: &Self::LobGovernance,
    ) -> Result<Self::RegisteredBlob, C::Error>;

    /// 在标准连接上以注册顺序创建 Clob，返回已登记产物。
    /// 对应 Java: FilterChainImpl#connection_createClob。
    async fn chain_connection_create_clob(
        &self,
        connection: &mut dyn Connection,
        governance: &Self::LobGovernance,
    ) -> Result<Self::RegisteredClob, C::Error>;

    /// 在标准连接上以注册顺序创建 NClob，返回已登记产物。
    /// 对应 Java: FilterChainImpl#connection_createNClob。
    async fn chain_connection_create_n_clob(
        &self,
        connection: &mut dyn Connection,
        governance: &Self::LobGovernance,
    ) -> Result<Self::RegisteredNClob, C::Error>;

    // ─────────────── 标准语句/Callable around 钩子 ───────────────

    /// 包围标准语句批次清除；末端为驱动语句。按注册顺序分发。
    /// 对应 Java: FilterChainImpl#statement_clearBatch。
    async fn chain_standard_statement_clear_batch(
        &self,
        statement: &mut dyn Statement,
    ) -> Result<(), C::Error>;

    /// 包围语句设置或取消；返回最终生效参数（按注册顺序逐层改写）。
    /// 对应 Java: FilterChainImpl#statement_setXxx/statement_cancel。
    async fn chain_standard_statement_mutation(
        &self,
        statement: &mut dyn Statement,
        mutation: StatementMutation,
    ) -> Result<StatementMutation, C::Error>;

    /// 包围 Callable NULL 状态读取；`terminal` 为惰性驱动读取，仅在最末层
    /// 被调用一次。对应 Java: FilterChainImpl#callableStatement_wasNull。
    async fn chain_standard_callable_was_null(
        &self,
        terminal: &mut (dyn FnMut() -> Result<bool, C::Error> + Send),
    ) -> Result<bool, C::Error>;

    /// 按注册顺序读取标准语句警告；末端返回完整警告链。
    /// 对应 Java: FilterChainImpl#statement_getWarnings。
    async fn chain_standard_statement_get_warnings(
        &self,
        statement: &mut dyn Statement,
    ) -> Result<Option<SqlWarning>, C::Error>;

    /// 按注册顺序清除标准语句警告；末端为驱动操作。
    /// 对应 Java: FilterChainImpl#statement_clearWarnings。
    async fn chain_standard_statement_clear_warnings(
        &self,
        statement: &mut dyn Statement,
    ) -> Result<(), C::Error>;

    // ─────────────── Clob 族 around 钩子（终端为 Self::ClobTerminal） ───────────────

    /// 包围 Clob 长度读取；末端为 [`Self::ClobTerminal`] 的原生操作。
    /// 对应 Java: FilterChainImpl#clob_length。
    async fn chain_clob_length(&self, wrapper: &Self::ClobTerminal) -> Result<i64, C::Error>;

    /// 包围 Clob 子串读取。对应 Java: FilterChainImpl#clob_getSubString。
    async fn chain_clob_get_sub_string(
        &self,
        wrapper: &Self::ClobTerminal,
        position: i64,
        length: i32,
    ) -> Result<crate::types::RdbcString, C::Error>;

    /// 包围 Clob 字符流获取。对应 Java: FilterChainImpl#clob_getCharacterStream。
    async fn chain_clob_get_character_stream(
        &self,
        wrapper: &Self::ClobTerminal,
    ) -> Result<crate::resource::RdbcReader, C::Error>;

    /// 包围 Clob ASCII 流获取。对应 Java: FilterChainImpl#clob_getAsciiStream。
    async fn chain_clob_get_ascii_stream(
        &self,
        wrapper: &Self::ClobTerminal,
    ) -> Result<crate::resource::RdbcInputStream, C::Error>;

    /// 包围 Clob 字符流区间获取。
    /// 对应 Java: FilterChainImpl#clob_getCharacterStream(pos,len)。
    async fn chain_clob_get_character_stream_range(
        &self,
        wrapper: &Self::ClobTerminal,
        position: i64,
        length: i64,
    ) -> Result<crate::resource::RdbcReader, C::Error>;

    /// 包围 Clob 模式定位（字符串）。对应 Java: FilterChainImpl#clob_position。
    async fn chain_clob_position_string(
        &self,
        wrapper: &Self::ClobTerminal,
        pattern: &crate::types::RdbcString,
        start: i64,
    ) -> Result<Option<i64>, C::Error>;

    /// 包围 Clob 模式定位（Clob）。对应 Java: FilterChainImpl#clob_position。
    async fn chain_clob_position_clob(
        &self,
        wrapper: &Self::ClobTerminal,
        pattern: &crate::resource::RdbcClob,
        start: i64,
    ) -> Result<Option<i64>, C::Error>;

    /// 包围 Clob 字符串写入。对应 Java: FilterChainImpl#clob_setString。
    async fn chain_clob_set_string(
        &self,
        wrapper: &Self::ClobTerminal,
        position: i64,
        value: &crate::types::RdbcString,
    ) -> Result<i32, C::Error>;

    /// 包围 Clob 字符串区间写入。
    /// 对应 Java: FilterChainImpl#clob_setString(pos,str,offset,len)。
    async fn chain_clob_set_string_range(
        &self,
        wrapper: &Self::ClobTerminal,
        position: i64,
        value: &crate::types::RdbcString,
        offset: i32,
        length: i32,
    ) -> Result<i32, C::Error>;

    /// 包围 Clob ASCII 流写入。对应 Java: FilterChainImpl#clob_setAsciiStream。
    async fn chain_clob_set_ascii_stream(
        &self,
        wrapper: &Self::ClobTerminal,
        position: i64,
    ) -> Result<crate::resource::RdbcOutputStream, C::Error>;

    /// 包围 Clob 字符流写入。
    /// 对应 Java: FilterChainImpl#clob_setCharacterStream。
    async fn chain_clob_set_character_stream(
        &self,
        wrapper: &Self::ClobTerminal,
        position: i64,
    ) -> Result<crate::resource::RdbcWriter, C::Error>;

    /// 包围 Clob 截断。对应 Java: FilterChainImpl#clob_truncate。
    async fn chain_clob_truncate(
        &self,
        wrapper: &Self::ClobTerminal,
        length: i64,
    ) -> Result<(), C::Error>;

    /// 包围 Clob 释放。对应 Java: FilterChainImpl#clob_free。
    async fn chain_clob_free(&self, wrapper: &Self::ClobTerminal) -> Result<(), C::Error>;

    // ─────────────── 执行/批次/事件 分发合同（内核默认实现） ───────────────
    //
    // 以下成员的完整分发语义可由槽位视图 + 内核 Filter trait 表达，内核给出
    // 默认实现（即 §顺序语义 的可执行定义）。产品侧可覆写以委托自身既有
    // 执行路径；`druid` 侧 B2 不覆写本组（既有调用点仍走 inherent 方法，
    // 内核路径语义与之逐字对应并由合同测试锚定）。

    /// 预编译 SQL 改写；按注册顺序折叠，首个错误中止。
    /// 对应 Java: FilterChainImpl#statement_prepare。
    async fn chain_prepare_statement_sql(&self, sql: &str) -> Result<String, C::Error> {
        let mut current = sql.to_owned();
        for filter in self.chain_before_filters() {
            current = filter.prepare_statement_sql(&current)?;
        }
        Ok(current)
    }

    /// 批次 SQL 改写；按注册顺序折叠，首个错误中止。
    /// 对应 Java: FilterChainImpl#statement_addBatch。
    async fn chain_statement_add_batch_sql(&self, sql: &str) -> Result<String, C::Error> {
        let mut current = sql.to_owned();
        for filter in self.chain_before_filters() {
            current = filter.statement_add_batch_sql(&current)?;
        }
        Ok(current)
    }

    /// 按注册顺序检查标准语句属性读取；首个错误中止。
    /// 对应 Java: FilterChainImpl#statement_getMaxRows 等属性读取族。
    async fn chain_standard_statement_property_read(
        &self,
        event: &StatementPropertyEvent,
    ) -> Result<(), C::Error> {
        for filter in self.chain_before_filters() {
            filter.standard_statement_property_read(event)?;
        }
        Ok(())
    }

    /// 执行前置分发；按注册顺序执行，第 i 个过滤器失败时对已完成 `[0, i)`
    /// 逆序通知 [`BeforeFilter::before_execute_error`] 后返回首个错误。
    /// 对应 Java: FilterChainImpl#statement_execute 前置族。
    async fn chain_before_execute(&self, context: &mut ExecContext<'_>) -> Result<(), C::Error> {
        for (index, filter) in self.chain_before_filters().iter().enumerate() {
            if let Err(error) = filter.before(context).await {
                for completed in self.chain_before_filters()[..index].iter().rev() {
                    let _ = completed.before_execute_error(context, &error).await;
                }
                return Err(error);
            }
        }
        Ok(())
    }

    /// 执行后置分发；按后置注册逆序执行，不短路，返回首个错误。
    /// 对应 Java: FilterChainImpl#statement_execute 后置族。
    async fn chain_after_execute(
        &self,
        context: &ExecContext<'_>,
        result: &Result<ExecResult, C::Error>,
        elapsed: Duration,
    ) -> Result<(), C::Error> {
        let mut first_error = None;
        for filter in self.chain_after_filters().iter().rev() {
            if let Err(error) = filter.after(context, result, elapsed).await {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// 批次前置分发；语义同 [`Self::chain_before_execute`]。
    /// 对应 Java: FilterChainImpl#statement_executeBatch 前置。
    async fn chain_before_batch(&self, context: &mut BatchExecContext<'_>) -> Result<(), C::Error> {
        for (index, filter) in self.chain_before_filters().iter().enumerate() {
            if let Err(error) = filter.before_batch(context).await {
                for completed in self.chain_before_filters()[..index].iter().rev() {
                    let _ = completed.before_batch_error(context, &error).await;
                }
                return Err(error);
            }
        }
        Ok(())
    }

    /// 批次后置分发；按后置注册逆序执行，不短路，返回首个错误。
    /// 对应 Java: FilterChainImpl#statement_executeBatch 后置。
    async fn chain_after_batch(
        &self,
        context: &BatchExecContext<'_>,
        result: &Result<Vec<i32>, C::Error>,
        elapsed: Duration,
    ) -> Result<(), C::Error>
    where
        C::Error: Clone,
    {
        let mut first_error = None;
        for filter in self.chain_after_filters().iter().rev() {
            if let Err(error) = filter.after_batch(context, result, elapsed).await {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// 连接事件前置分发；以逻辑连接 ID 构造上下文后按注册顺序通知。
    /// 对应 Java: FilterChainImpl#connection_connectBefore 等事件族。
    async fn chain_before_connection_event_with_identity(
        &self,
        connection_id: u64,
        event: &ConnectionEvent,
    ) -> Result<(), C::Error> {
        let context = ConnectionEventContext {
            connection_id,
            event,
        };
        for filter in self.chain_before_filters() {
            filter.on_connection_event_context(&context).await?;
        }
        Ok(())
    }

    /// 连接事件后置分发；按后置注册逆序通知。
    /// 对应 Java: FilterChainImpl#connection_* 后置事件族。
    async fn chain_after_connection_event_with_identity(
        &self,
        connection_id: u64,
        event: &ConnectionEvent,
        elapsed: Duration,
    ) -> Result<(), C::Error> {
        let context = ConnectionEventContext {
            connection_id,
            event,
        };
        for filter in self.chain_after_filters().iter().rev() {
            filter
                .after_connection_event_context(&context, elapsed)
                .await?;
        }
        Ok(())
    }

    /// 语句事件后置分发；按前置注册逆序通知。
    /// 对应 Java: FilterChainImpl#statementCreateAfter 等事件族。
    async fn chain_after_statement_event_with_identity(
        &self,
        connection_id: u64,
        statement_id: u64,
        event: &StatementEvent,
    ) -> Result<(), C::Error> {
        let context = StatementEventContext {
            connection_id,
            statement_id,
            event,
        };
        for filter in self.chain_before_filters().iter().rev() {
            filter.on_statement_event_context(&context).await?;
        }
        Ok(())
    }

    /// 语句关闭后置分发；按前置注册逆序通知，首个错误中止。
    /// 对应 Java: FilterChainImpl#statement_close 后置。
    fn chain_after_statement_close_with_identity(
        &self,
        connection_id: u64,
        statement_id: u64,
    ) -> Result<(), C::Error> {
        let event = StatementEvent::Close;
        let context = StatementEventContext {
            connection_id,
            statement_id,
            event: &event,
        };
        for filter in self.chain_before_filters().iter().rev() {
            filter.on_statement_close_context(&context)?;
        }
        Ok(())
    }
}
