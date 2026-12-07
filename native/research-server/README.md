# 原生任务 API（迁移期）

独立 Axum/Tokio 服务，默认仅监听 `127.0.0.1:8011`。启动、监控、取消和记录查询均在 Rust 中完成，不启动 Python。**尚未替换 FastAPI，也不是原有 Web 报告接口的兼容实现。** 此阶段没有部署或改动 systemd。

## 启动

```sh
cargo build --release --locked --manifest-path native/research-server/Cargo.toml
native/research-server/target/release/quantstone-research-server /absolute/path/config.json
```

配置示例（保存在忽略的 var 目录，实际策略及路径不入库）：

```json
{
  "root": "/absolute/path/native-tasks",
  "programs": {
    "strategy-id": {
      "executable": "/absolute/path/compiled-rust-strategy",
      "args": [],
      "revision": "immutable-build-revision"
    }
  }
}
```

程序由服务配置注册。HTTP 请求只能选择注册名并传递 JSON 参数对象，不能指定命令、工作目录或环境变量；启动不经 shell。revision 当前是操作方提供的标识，尚未自动验证二进制摘要或生成工程快照。`QS_NATIVE_PORT` 可指定隔离验证端口。

## Worker 协议

服务按下列方式启动程序：

```text
executable [注册的固定参数...] /task-parent/request.json /task-parent/task
```

`request.json` 包含 `schema_version: 1`、program、revision、parameters。worker 自行校验参数，再创建 `FileTask` 指定的 task 子目录，运行并提交日文件/进度/最终索引。服务拥有外层任务目录、job.json 和进程 stdout/stderr 合并后的 process.log；worker 不应修改这些元数据。

每个请求启动独立进程；当前未实现等待队列、定时调度或并发数量配置。结果需同时满足进程正常退出、任务状态 completed、result.json 已存在才标记完成，避免回放100%而收尾未完成时误报。进程退出但未提交完整终态标为失败。启动失败也保存失败任务。

取消请求先持久化在外层目录，监督器在 worker 创建 task 目录后传递 cancel.request；执行器在完整交易日边界取消，不强行中断日内账户记账。启动期间也可请求取消。SIGINT/SIGTERM 关闭服务时，所属子进程由进程句柄退出清理；服务重启将非终态记录标记 interrupted，**不自动重放或恢复**。SIGKILL/机器中断后的残留 worker 仍需核验；不能凭 PID 自动判定任务可重启。

## HTTP

| 方法 | 路径 | 内容 |
|---|---|---|
| GET | `/health` | 服务标识 |
| POST | `/api/native/runs` | `{"program":"strategy-id","parameters":{}}`；返回202与任务ID |
| GET | `/api/native/runs?offset=0&limit=50` | 元数据分页列表 |
| GET | `/api/native/runs/{id}` | 任务终态与原生 runtime 进度 |
| POST | `/api/native/runs/{id}/cancel` | 请求取消 |
| GET | `/api/native/runs/{id}/result` | 完成后的日文件索引与净值曲线 |
| GET | `/api/native/runs/{id}/details/trades?date=2024-01-02&offset=0&limit=50` | 日期内分页；类型支持 orders/trades/logs/warnings/positions |

详情只读已提交日文件，正在运行时也可查询。文件解析在线程池执行，不在异步 HTTP 执行线程加载历史。单日查询会解析该日完整文件；列表扫描任务元数据后分页，尚未建立数据库索引。错误使用 HTTP 状态码及 `{"detail":"..."}`。

## 验证

```sh
cargo test --locked --manifest-path native/research-server/Cargo.toml
cargo build --locked --manifest-path native/research-server/Cargo.toml
cargo build --locked --manifest-path native/backtest-engine/Cargo.toml --example daily_replay
python3 scripts/native_api_smoke.py --server native/research-server/target/debug/quantstone-research-server --worker native/backtest-engine/target/debug/examples/daily_replay
```

Python 只作为外部 HTTP 测试驱动。服务和执行器是 Rust 二进制。示例用合成数据验证运行中分页、其他请求响应、完整2000日结果、立即取消和原历史不变；不是市场效果/生产性能基准，也不含私有策略。

下一步：原生请求的代码/参数快照及摘要、真实策略程序注册与行情适配、旧 Web 报告契约、检查点续跑启动协议、模拟盘调度与历史记录兼容。完成这些之前不切换线上服务。
