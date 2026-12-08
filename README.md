# QuantStone Research

A 股策略研究、因子开发与模拟交易工作台。后端为 Rust，Web 为 TypeScript；行情通过 QuantStone Rust SDK 只读访问。策略和因子是独立 Rust 工程，编译后由服务启动独立工作进程。

## 构建与运行

需要 Rust 1.89 或更新版本、Node.js 22、可访问的 QuantStone Data API。Cargo 首次构建需要下载固定版本依赖。

```bash
./scripts/build-native.sh
mkdir -p var/native-research
# 首次部署时创建；已有配置不要覆盖。
test -f var/native-research/config.json || printf '%s\n' '{"root":"var/native-research","programs":{}}' > var/native-research/config.json
QUANTSTONE_API_URL=http://127.0.0.1:5173/api/v1 \
QUANTSTONE_FACTOR_DETECTION="$PWD/native/factor-runtime/target/release/quantstone-factor-detection" \
QS_NATIVE_PORT=8010 \
native/research-server/target/release/quantstone-research-server var/native-research/config.json
```

默认仅监听本机。局域网部署设置 `QS_NATIVE_HOST=0.0.0.0`，并将访问地址加入逗号分隔的 `QS_ALLOWED_HOSTS`。这是可信内网代码执行工作台，不是多租户沙箱；不要直接暴露到公网。

页面入口：`/strategies`、`/factors`、`/simulations`。新建工程后可编辑多个源码文件、保存、编译和运行。策略编译成功会试跑并显示预览，不生成正式回测记录；正式运行才保存报告。因子编译不进行全量计算；计算记录下分别查看数据分析和检测记录。

## 目录

| 路径 | 职责 |
|---|---|
| `native/backtest-engine` | 账户、委托、撮合、日线/分钟调度、审计与检查点 |
| `native/strategy-runtime` | Rust 策略接口、SDK 行情与独立 worker |
| `native/factor-runtime` | 因子输出协议、股票池、SDK 检测数据准备 |
| `native/factor-engine` | Rank IC、收益标签、分组组合与统计 |
| `native/research-server` | HTTP、工程编译、任务、报告、导出与模拟盘调度 |
| `web/native` | TypeScript 页面与构建产物 |
| `var/native-research` | 私有工程、源码快照、编译缓存、运行记录 |

`var/` 不提交。旧研究数据和私有源码保留原位；本版不提供旧 Python 记录、接口或检查点兼容。模拟盘由新 Rust 回测创建，追加新交易日，不重算已提交历史，也不检查上游历史数据是否修订。

## 验证

```bash
npm ci
npm run typecheck && npm run build:native
for module in backtest-engine factor-engine strategy-runtime factor-runtime research-server; do
  cargo test --locked --manifest-path native/$module/Cargo.toml
done
cargo build --locked --manifest-path native/research-server/Cargo.toml
cargo build --locked --manifest-path native/backtest-engine/Cargo.toml --example daily_replay
node scripts/native_api_smoke.cjs
npx playwright install chromium
node scripts/native_report_smoke.cjs
node scripts/native_snapshot_smoke.cjs
node scripts/native_simulation_smoke.cjs
node scripts/native_workspace_smoke.cjs
```

HTTP 验收的 Excel 检查需要 `unzip`。浏览器验证使用合成数据和临时目录，不修改正式研究数据。

## 服务部署

`deploy/quantstone-research.service` 为 systemd 用户服务模板。构建并准备配置后，复制到 `~/.config/systemd/user/`，执行 `systemctl --user daemon-reload` 和 `systemctl --user enable --now quantstone-research.service`。局域网 Host 等本机配置放入 `~/.config/quantstone-research.env`。如需开机后无需登录启动，启用该用户的 linger。

更多说明：[策略接口](docs/strategy-api.md)、[因子开发](docs/factor-research.md)、[数据契约](docs/data-contracts.md)、[架构](docs/architecture.md)、[切换验收](docs/rust-migration.md)。
