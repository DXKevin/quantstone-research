//! Generate a minimal user-owned Rust project backed by the shared runtime.
use crate::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    name: String,
    #[serde(default)]
    folder: String,
}
pub async fn create(
    State(s): State<Service>,
    Json(r): Json<Create>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let runtime = std::env::var_os("QUANTSTONE_STRATEGY_RUNTIME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../strategy-runtime"));
    let runtime = fs::canonicalize(runtime).map_err(internal)?;
    if !runtime.join("Cargo.toml").is_file() {
        return Err(conflict("未安装Rust策略运行库"));
    }
    let manifest=format!("[package]\nname = \"strategy\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nquantstone-strategy-runtime = {{ path = {} }}\n",serde_json::to_string(&runtime.to_string_lossy()).map_err(internal)?);
    let draft = projects::Draft {
        kind: "strategy".into(),
        configuration: json!({}),
        name: r.name,
        folder: r.folder,
        description: String::new(),
        tags: vec![],
        entrypoint: "strategy".into(),
        files: BTreeMap::from([
            ("Cargo.toml".into(), manifest),
            ("src/main.rs".into(), SOURCE.into()),
        ]),
        resumable: true,
        readiness: true,
        source: "sdk".into(),
        revision: None,
    };
    projects::create(State(s), Json(draft)).await
}
const SOURCE: &str = r#"use quantstone_strategy_runtime::{
    engine::{checkpoint::CheckpointStrategy, runner::{Context, Result, Strategy}},
    worker::{self, Settings},
};

#[derive(Default)]
struct MyStrategy;

impl Strategy for MyStrategy {
    fn before_open(&mut self, _context: &mut Context<'_>) -> Result<()> {
        // 开盘前计算信号；下单操作放在 handle_bar。
        Ok(())
    }
    fn handle_bar(&mut self, _context: &mut Context<'_>) -> Result<()> {
        // 编写交易逻辑。默认空仓，不生成示例交易。
        Ok(())
    }
    fn after_trading(&mut self, _context: &mut Context<'_>) -> Result<()> {
        // 收盘后可以使用当日完整日线。
        Ok(())
    }
}
impl CheckpointStrategy for MyStrategy {
    type State = ();
    fn checkpoint_state(&self) -> Result<Self::State> { Ok(()) }
    fn restore_state(&mut self, _state: Self::State) -> Result<()> { Ok(()) }
}
impl worker::RuntimeStrategy for MyStrategy {
    fn required_symbols(&self, _day: &str) -> Result<Vec<String>> {
        // 返回当天可能交易的证券，系统还会检查已有持仓。使用外部信号时实现 missing_inputs。
        Ok(vec![])
    }
}
fn main() { worker::main(MyStrategy, Settings::default()); }
"#;
