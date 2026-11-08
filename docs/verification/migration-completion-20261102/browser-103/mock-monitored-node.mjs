// 10.3 浏览器验收的被监控节点 mock：Java 兼容 poll 来源。
// /druid/datasource.json：2 个数据源；/druid/sql.json：55 条 SQL（5 条慢 SQL）。
// 用法：node mock-monitored-node.mjs [port]

import { createServer } from 'node:http';

const port = Number(process.argv[2] || 9601);

const datasources = [
  {
    Identity: 1,
    Name: 'orders-pool',
    DbType: 'mysql',
    URL: 'jdbc:mysql://10.0.0.7:3306/orders',
    UserName: 'orders_app',
    ActiveCount: 6,
    PoolingCount: 8,
    MaxActive: 32,
    ExecuteCount: 1240,
    ErrorCount: 3,
    CommitCount: 1180,
    RollbackCount: 4,
    WaitThreadCount: 0,
  },
  {
    Identity: 2,
    Name: 'billing-pool',
    DbType: 'postgresql',
    URL: 'jdbc:postgresql://10.0.0.8:5432/billing',
    UserName: 'billing_app',
    ActiveCount: 2,
    PoolingCount: 5,
    MaxActive: 20,
    ExecuteCount: 870,
    ErrorCount: 0,
    CommitCount: 850,
    RollbackCount: 1,
    WaitThreadCount: 1,
  },
];

const sqls = [];
for (let i = 1; i <= 55; i += 1) {
  const slow = i <= 5;
  sqls.push({
    ID: 1000 + i,
    DataSource: i % 2 === 0 ? 2 : 1,
    SQL: slow
      ? `select o.id, o.total from orders o join billing b on o.id = b.order_id where o.created_at > ?`
      : `select * from orders where id = ${i}`,
    ExecuteCount: slow ? 900 - i : 1500 - i,
    TotalTime: slow ? 990000 + i : 22000 + i,
    MaxTimespan: slow ? 1200 + i * 30 : 8 + i,
    ErrorCount: i === 5 ? 2 : 0,
    EffectedRowCount: 10 + i,
    RunningCount: 0,
    ConcurrentMax: 4,
  });
}

const server = createServer((request, response) => {
  const url = new URL(request.url, `http://127.0.0.1:${port}`);
  const payload = (() => {
    if (url.pathname === '/druid/datasource.json') {
      return { ResultCode: 1, Content: datasources };
    }
    if (url.pathname === '/druid/sql.json') {
      return { ResultCode: 1, Content: sqls };
    }
    if (url.pathname === '/druid/basic.json') {
      return { ResultCode: 1, Content: { Version: '1.2.23-mock', Drivers: ['mysql', 'postgresql'], ResetEnable: true } };
    }
    if (url.pathname === '/druid/wall.json') {
      return { ResultCode: 1, Content: [] };
    }
    return { ResultCode: 1, Content: [] };
  })();
  response.setHeader('Content-Type', 'application/json');
  response.end(JSON.stringify(payload));
});

server.listen(port, '127.0.0.1', () => {
  console.log(`mock monitored node listening on http://127.0.0.1:${port}`);
});
