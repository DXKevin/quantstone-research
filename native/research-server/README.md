# Rust 研究服务

Axum/Tokio 服务同时提供内嵌 Web、工程编译、任务管理、回测报告、因子计算与检测、模拟盘增量运行。运行链路不依赖 Python。生产切换状态见 [迁移清单](../../docs/rust-migration.md)，部署命令见 [项目说明](../../README.md)。

## 工程与任务

受管工程保存在任务根目录中，使用 UUID 标识。保存有 revision 检查，编译冻结多文件源码和 Cargo.lock；正式运行保存源码、参数与可执行文件快照。编译试跑不进入正式回测记录。删除工程不会删除已保存的任务快照。

任务在独立子进程中执行，HTTP 服务负责进度、取消、分页和结果索引。结果只有在进程正常退出且提交完整终态后才标记完成。回放结束与报告收尾是不同阶段。

模拟盘复用自身冻结程序，从资金、持仓和策略检查点增量推进。检查下一交易日所需数据；缺数据等待，不修改已经完成的历史，也不管理上游数据版本。支持手工更新、定时更新、接续回测和新起点。

## 持久化与接口

- /api/native/projects：多文件工程、编译与运行。
- /api/native/runs：任务与报告，成交、持仓和日志分页，Excel 和工程快照。
- /api/native/factor-runs：因子结果、截面分页、检测记录与行情查看。
- /api/native/simulations：模拟盘创建、设置与增量更新。
- /health：服务健康标识。

日文件和任务元数据是持久化结果；报告 SQLite 是可重建的派生索引。实时查询只读已提交结果，不把整个历史持仓载入图表响应。工程目录和私有数据不入 Git。

## 验证

先构建 Web、服务和合成 daily_replay worker，再运行：

```sh
cargo test --locked --manifest-path native/research-server/Cargo.toml
node scripts/native_api_smoke.cjs
node scripts/native_report_smoke.cjs
node scripts/native_snapshot_smoke.cjs
node scripts/native_simulation_smoke.cjs
node scripts/native_workspace_smoke.cjs
```

浏览器验证使用 Playwright Chromium，自动创建临时目录和独立端口，不修改正式数据。完整命令见 CI 配置。服务仅供可信内网使用，工程进程不是安全沙箱；监听地址和允许的 Host 必须与实际部署一致。
