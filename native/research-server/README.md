# 原生任务 API（迁移期）

独立 Axum/Tokio 服务，默认仅监听 `127.0.0.1:8011`。启动、监控、取消和记录查询均在 Rust 中完成，不启动 Python。**尚未替换 FastAPI，也不是原有 Web 报告接口的兼容实现。** 此阶段没有部署或改动 systemd。

## 原生策略工程工作区

访问 `/strategies` 可导入和编辑 Rust 多文件工程；网页资源内嵌于服务二进制。先执行 `npm run typecheck && npm run build:native`，再构建服务。配置中的 `programs` 可以为空对象。

- `GET/POST /api/native/projects`：列表/创建；`GET/PUT/DELETE /api/native/projects/{id}`：读取/保存/删除。
- `POST .../{id}/copy`：复制源码；`POST .../{id}/build`：异步 Cargo 编译；GET 工程返回编译状态及日志末尾。
- `POST .../{id}/runs`：请求体为任务参数对象。要求当前源码编译成功，按下面的 Worker 协议启动。
- 工程使用 UUID，保存携带 `draft.revision`；文件只能为工程内相对路径。`entrypoint` 指定 Cargo bin，`resumable/readiness` 对应 worker 能力。
- 每次编译冻结源码与 Cargo.lock，运行再独立捕获源码和二进制。修改源码后禁止运行旧构建；删除工程不删除历史任务。

原生 `/runs/{id}` 提供回测绩效曲线、成交/持仓/日志分页、日期筛选、取消与导出。摘要接口为 `GET /api/native/runs/{id}/report`；分页接口为 `GET .../report/{trades|positions|logs|warnings}?page=1&page_size=30&start=&end=`，Excel 为 `GET .../export.xlsx`。收益分析子页提供周/月/日序列、分布、周/月热力图、基准比较与缩略日期选区。仍缺因子/模拟盘工作区等功能，不能替代全部生产功能。

浏览器验证：先构建服务与 `daily_replay` 示例，再运行 `node scripts/native_report_smoke.cjs`。需要 Playwright/Chromium，可用 `QS_PLAYWRIGHT_MODULE` 和 `QS_CHROMIUM` 指定本机已有安装。验证自行创建临时数据、随机本地端口和进程，不改生产服务。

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

## 旧 Web 报告读取适配

新增 `GET /api/runs/{id}`、`GET /api/runs/{id}/details/{section}` 与取消路径别名。详情使用原页面的 `start/end/page/page_size`，日期倒序、日内原顺序；positions 返回每天包含 positions 数组的持仓快照，不是扁平持仓。页码越界夹到末页，每页最多200条，与旧接口一致。

任务目录的 `web-report.sqlite` 是可删除重建的派生缓存。索引只追加 progress 已提交的新日文件，转换复用引擎 report serializer；SQLite事务避免并发查询重复索引。文件解析和索引在线程池完成，首次读取需构建已有历史，后续只索引新日期。查询仍会枚举日期文件名，摘要读取全部日级汇总；不会逐笔加载全历史成交。

运行中返回 preview、live_details 和 live_trade_totals，完成后返回 lazy_details 报告；每日成交额、费用、数量及持仓保持原生精度，绩效统计遵循原 performance.py 的252日、初始净值1和总体方差口径。无基准时不生成 Alpha/Beta 等基准指标。`tests/fixtures/performance.json` 是既有Python公式生成的公共合成黄金数据，覆盖基准缺失/平坦、单日、零净值及正常波动。

注册程序可加显示元数据，提交时固化到 job.json，不随以后注册修改而改变：

```json
"report": {"name": "策略名称", "source": "sdk", "frequency": "1d"}
```

合成程序必须标记 source=demo。读取接口把任务时间转成ISO字符串，区间取已提交曲线的首尾日期。当前没有原始请求日期和完整历史名称/基准元数据的生产提供者；新任务已提供账户财务汇总，旧任务缺失累计字段不补造。**读取适配不是完整Web功能切换**：尚无静态页面挂载、模拟盘创建/续跑接口；原页面导出和创建模拟盘按钮也未接入新服务。不得仅因读取路径相同就切换线上代理。

HTTP smoke 新增完整报告逐字段对照、实时成交汇总、日期分页、并发查询、绩效公式对照及删除派生索引重建验证。

## 基准与历史名称快照

worker通过自身SDK适配器获取数据后，构造内核`ReportContext`并在`FileTask::run`之前调用`set_report_context`。它保存任务专属`report-context.json`，只允许新任务设置一次；不会回写已有任务，也不会在查询时访问最新数据覆盖历史。该快照随任务目录搬迁，未嵌入账户检查点。

- 输入包含原请求start/end、datasets、namechange区间及可选benchmark。`Benchmark::build`接收交易所开市日历和指数收盘价，以开始日前最后一个交易日为基准；缺少该收盘价直接拒绝，不把首日当起点。
- 逐日指数缺口沿用旧回测的前值延续口径。模拟盘要求当日指数已更新的检查仍属于SDK/模拟盘调度层，本接口未替代该检查。
- 名称按记录日落在start_date/end_date闭区间判定；重叠取最新start_date，同起始日期保持输入中的第一条，与Python一致。没有有效名称时保留代码，不使用当前名称兜底。
- 名称补全覆盖成交、持仓、日志和警告；原生日文件不改写。报告索引计算benchmark_net_value及比值形式的excess_net_value，绩效层据此计算Alpha、Beta等。无基准快照时仍不补造。
- 索引版本升级自动重建派生数据。无新提交日期时复用索引，不反复读取全量名称快照；更新时按证券索引解析名称，避免逐条遍历全市场。

真实SDK验证代码留在忽略的var目录，使用quantstone-data/sdk/rust，只读数据服务，不读内部数据库。公共内核提供输入与解析协议，生产SDK提供者注册仍待整合；不引入只能在本机解析的跨仓库Cargo路径依赖。交易日历按现有SDK用法作为非分区表读取，日期范围在客户端筛选。


## Excel 导出

`GET /api/runs/{id}/export.xlsx` 仅接受 completed 任务，其他状态返回409。返回标准XLSX MIME及attachment文件名；七类工作表与旧报告一致。逐笔成交、每日持仓和日志按日期顺序从SQLite派生索引读取，金额以Excel数值写入（Excel本身采用浮点数）；权威资金记录仍为原生Decimal。超过工作表行数续表。未设置基准时对应数值留空。

日文件新增account财务摘要，旧日文件缺失字段保持未知。生成文件不调用Python，但当前仍在内存组装工作簿/ZIP，尚未做并发导出容量基准。该路由不代表现有Web已经切换至Rust服务。


## 程序与源码快照

服务注册项可增加：

```json
"sha256": "已构建可执行文件的64位小写SHA-256",
"source": {"root": "/absolute/project", "files": ["Cargo.toml", "Cargo.lock", "src/main.rs"]}
```

只复制显式文件，不扫描整个目录；不包含target、数据或未登记依赖。每次提交把程序复制到任务artifact/worker，计算摘要并核对可选sha256，之后只执行该副本。request.json中的executable_sha256可供worker配置检查点身份；旧revision仍保留。复制或校验失败记录为failed，不启动worker。新任务可GET `/api/native/runs/{id}/artifact`查看版本、实际程序摘要和文件清单；旧任务不存在快照返回404。

源码登记与程序构建没有自动绑定，清单source_build_verified始终为false；不能声称这些源码已验证能构建出该程序。固定args指向的外部输入、运行环境、动态链接库及外部数据没有冻结。运行程序必须能作为独立可执行文件启动，不依赖原可执行文件路径旁的隐式资源。快照尚未接入现有工程快照Web面板。


## HTTP 续跑（迁移中）

程序注册 `resumable: true` 后，worker必须：
1. 从request.json读取execution_id；首次执行如常创建FileTask。
2. mode=resume时从task/checkpoint.qsr恢复DailyRunner与策略，调用FileTask::open_for_resume/resume，日历包含完整历史前缀。
3. 完成时先保存新checkpoint.qsr，再写task/completion.json={"execution_id":"本次请求值"}。退出成功仍需回执匹配才能成为completed；取消不要求回执。

`POST /api/native/runs/{id}/resume` 请求为 `{"end":"2026-12-07"}`。只有完整完成且声明能力的任务接受；参数固定，只延长日期。同目标重复请求不重跑，活跃任务返回409；所有请求顺序保存在resume-NNNNNN.json。检查点格式、策略和配置校验仍由worker负责，建议策略身份使用executable_sha256。续跑不比较上游数据版本或文件摘要；保存的账户和历史结果作为起点，只追加新交易日，输入是否齐全由就绪检查判断。旧data_revision字段仅为兼容元数据，不参与续跑准入。

含报告输入快照的任务续跑前，worker必须调用`set_resume_report_context`提供新快照。原快照不覆盖；新日文件引用`report-contexts/首个新增日期.json`，报告重建按各日引用读取。基准代码、起点、基期价格不能改变，新增交易日必须有明确基准收盘价；缺失时拒绝推进。名称更新只用于新增日期，修订历史数据不会追溯改写旧报告。此接口是原生任务追加能力，尚非模拟盘创建/自动调度接口，线上模拟盘不受影响。异常任务不会自动重放或从过期检查点覆盖历史。

带报告快照的续跑要求完成回执声明 `report_context_resume_version: 1`；旧程序缺少声明返回409，避免原任务保存的旧程序绕过扩展校验。

原生 worker 完成后调用 `FileTask::complete_execution(&runner, &strategy, &identity, execution_id)`，统一先保存检查点，再原子发布包含扩展版本的完成回执。它拒绝空编号、未运行/未完成任务或与任务进度不一致的运行器；取消任务不得发布成功回执。HTTP监督器仍需校验进程退出和本次execution_id。


## 原生模拟盘：接续回测（迁移中）

`POST /api/native/simulations` 接受 `{"source_run":"原生回测UUID","name":"模拟盘名称","end":"2024-12-31"}`。仅接受已完成、可续跑、检查点及回执完整的回测。创建完成后自动启动更新至请求日期，不要求逐日点击。当前目标日期由调用方显式传入，并非服务已判断“最新行情日”；程序仍负责交易日历及数据有效性校验。

模拟盘获得新UUID，复制任务的程序/源码快照、检查点、已提交日文件、报告快照、完成回执及原始请求；不使用硬链接，不复制派生报告索引、SDK缓存或取消标记。复制期间持有源任务锁，拒绝链接/特殊文件，先写临时目录再发布。记录source_run/lineage用于追溯。注册程序后续变化不影响它执行自己的快照；manifest固定args引用的外部依赖仍不属于工程快照。

- `GET /api/native/simulations`：独立分页列表；`/api/native/runs`不再返回模拟盘。
- `GET /api/native/simulations/{id}`：持久化状态与进度。
- `POST /api/native/simulations/{id}/update {"end":"YYYY-MM-DD"}`：增量更新；相同完成目标幂等，倒退或重入拒绝。
- 报告、分页明细、Excel、程序快照和取消复用现有runs/{id}读取/操作接口。

初次更新在启动前被拒绝时仍保留已创建账户，响应与job记录update_error，后续成功启动时清除；程序执行中失败仍保留原任务失败语义，不自动重放。此阶段只支持接续历史与手工更新；空仓新起点、最新可运行日发现、定时调度、等待数据状态及旧Python模拟盘转换尚未接入。未切换生产Web或8010服务。


## 数据就绪与自动调度（实验服务）

注册程序可显式声明`readiness:true`；能力随任务提交固化，既有旧程序默认不支持。新建模拟盘可以省略end，创建后调用只读就绪检查；`POST /api/native/simulations/{id}/update-latest {}`同样检查最新可运行日。测试/回放可传`through: YYYY-MM-DD`，不得超过上海时间已经收盘的日期。该日期只是检查上界，交易日由程序提供，不能将周末或今天直接当作交易日。

服务运行任务自己的程序快照与固定args，传入`mode=probe`、独立execution_id、after（最后完成日）和through，以及最后完成日的positions持仓数组，输出目录为`checks/{execution_id}`而非账户task目录。程序必须只读检查，写readiness.json：

```json
{"schema_version":1,"execution_id":"本次检查编号","after":"2024-01-01","through":"2024-01-05","calendar_complete":true,"missing":[],"days":[{"date":"2024-01-02","missing":[]},{"date":"2024-01-03","missing":["因子结果尚未发布"]}]}
```

`days`必须是(after,through]内完整、递增的交易日列表，休市日不列入；calendar_complete表示日历覆盖了整个检查范围。每一天missing由该策略实现检查：行情、涨跌停、复权、基准及策略因子输入等，正常停牌应按策略规则识别，不能只用“某个数据集存在一行”判断齐全。框架验证回执/边界/顺序并只取连续就绪前缀；任一天缺失后即使后面就绪也不跨过，全局missing或日历不完整时不推进。真实交易执行仍需复核，检查并不是上游数据的事务快照。

无新日期保持账户完成状态，data_readiness单独标明up_to_date、waiting_data、ready或check_failed。检查进程失败/120秒超时不会将已完成账户改为失败；各检查保留日志，单账户检查排他，其他账户不被全局锁阻塞。程序实际回放失败仍保留failed状态，不盲目自动重放。

`POST /api/native/simulations/{id}/settings {"automatic":true,"time":"18:30"}`启用上海时间运行；automatic=false关闭。服务每30秒扫描，到指定时间后执行就绪检查，间隔5分钟重试，next_check_at在检查前持久化，重启不丢设置。仅completed账户自动检查，运行中/失败/取消/中断账户不自动重放。关闭自动模式不强行取消已经开始的检查/回放。main仅在独立原生服务启动此调度器，未修改生产systemd。

公共合成worker验证缺口与调度；私有真实SDK worker已接入固定历史因子的probe并完成真实增量对照。持仓数组从最后完成日快照传入，缺少持仓快照时拒绝检查，不能默认为空仓；不传检查点路径。旧冻结程序不自动获得readiness能力。当前私有适配保守检查持仓和检查区间候选证券的并集，正常全天停牌及退市按执行规则识别。它不代表任意策略都具备就绪检查，也不代表已解决持续追加因子数据的版本身份问题。后续还需因子增量版本管理、空仓新起点和生产Web接入。

收益展示口径测试：`node scripts/native_returns_test.cjs`（先 `npm ci`），无需启动服务或Python。

## 工程快照

报告“工程快照”可查看冻结源码、运行参数和构建信息，下载ZIP或从受管工程快照创建独立策略草稿。接口：

- `GET /api/native/runs/{id}/artifact`：文件清单、构建信息及运行参数。
- `GET .../artifact/file?path=src%2Fmain.rs`：清单内UTF-8源码。
- `GET .../artifact/download`：源码与元数据ZIP，无行情和构建产物。
- `POST .../artifact/project`：`{"name":"新策略","folder":"目录"}`；不复制编译状态，须重新编译。

原工程删除后以上操作仍使用任务自身快照。外部注册程序没有受管工程配置时不能一键恢复，但保存的源码可下载。
浏览器验证：`node scripts/native_snapshot_smoke.cjs`，Playwright配置与报告验证相同。
