# Rust 策略接口

从页面新建策略会生成使用 `quantstone-strategy-runtime` 的完整 Cargo 工程。实现 `Strategy`、`CheckpointStrategy` 和 `RuntimeStrategy`，由 `worker::main(strategy, settings)` 启动。

| 回调/方法 | 含义 |
|---|---|
| `init` | 初始化用户状态，不下单 |
| `before_trading`、`before_open` | 盘前准备、读取可用信号，不下单 |
| `handle_bar` | 日线为09:30；分钟为已完成分钟的结束时刻；唯一交易提交入口 |
| `after_trading` | 完整收盘数据可用，可为下一交易日生成计划 |
| `Context::history/current` | 仅已完成日线；分钟盘中不会暴露当日日线收盘 |
| `minute_history/current_minute` | 仅已完成分钟；日线策略无未完成分钟数据 |
| `portfolio/available_cash` | 当前持仓和可用资金 |
| `order_value(symbol, budget)` | 按预算开盘买入，考虑费用和整手 |
| `order(symbol, side, shares, price, limit)` | 固定股数委托；开盘买卖，或预先提交的全天均价卖出。限价是成交条件，不伪造限价成交 |
| `sell_all(symbol, price)` | 卖出全部可卖持仓，`open` 或 `vwap` |
| `log/warn` | 策略信息/警告；系统另写成交和拒绝原因 |

日线开盘订单在当日开盘执行；分钟信号在下一分钟开盘执行。11:30信号可在13:00执行，15:00信号不能倒回最后一分钟成交。全天 VWAP 卖出必须在日线开盘计划时提交，盘中不能回溯成交。

`Settings` 设置基准和费用（佣金率、最低佣金、印花税、过户费）。默认基准000300.SH，默认费用见生成代码使用的运行库；如不需要基准将 benchmark 设为 None。

`checkpoint_state/restore_state` 明确保存和恢复策略变量。不能依靠进程全局变量或遗漏状态实现模拟盘续跑。`required_symbols(day)` 和 `missing_inputs(day)` 用于检查策略所需输入；框架同时核验已有持仓。可覆写 `validate_frequency` 拒绝不适用的频率。

框架行情接口隔离未完成数据；可信策略直接调用 SDK 时，策略作者负责时间可见性。回测不会限制外部 SDK 读取来构造虚假的安全保证。
