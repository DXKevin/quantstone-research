//! Portable native checkpoints. Strategies/providers explicitly declare their
//! persistent state; database connections and SDK clients are supplied on load.
use crate::{audit::LogRecord, matching::Exchange, models::D, runner::*};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File, OpenOptions},
    io::{BufReader, BufWriter, Read, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

const MAGIC: &[u8; 8] = b"QSRUN01\n";
const VERSION: u32 = 1;
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Resume binds strategy code and execution settings, not upstream data contents.
/// Completed history and account state are restored from the checkpoint.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckpointIdentity {
    pub strategy_revision: String,
    pub config_revision: String,
    /// Legacy metadata retained for reading existing checkpoints; never a resume gate.
    #[serde(default)]
    pub data_revision: String,
}
impl CheckpointIdentity {
    fn validate(&self) -> Result<()> {
        if [&self.strategy_revision, &self.config_revision]
            .iter()
            .any(|v| v.trim().is_empty())
        {
            return Err("检查点必须提供策略与配置标识".into());
        }
        Ok(())
    }
}
pub trait CheckpointStrategy: Strategy {
    type State: Serialize + DeserializeOwned;
    fn checkpoint_state(&self) -> Result<Self::State>;
    fn restore_state(&mut self, state: Self::State) -> Result<()>;
}
pub trait CheckpointMarket: MarketData {
    type State: Serialize + DeserializeOwned;
    fn checkpoint_state(&self) -> Result<Self::State>;
    /// Restore history/adjustment seeds before any resumed strategy callback.
    fn restore_state(&mut self, state: Self::State, last_day: &str) -> Result<()>;
}
#[derive(Serialize)]
struct SnapshotRef<'a, S, M> {
    minute_mode: bool,
    version: u32,
    identity: &'a CheckpointIdentity,
    exchange: &'a Exchange,
    curve: &'a [EquityPoint],
    warnings: &'a [LogRecord],
    loaded: &'a BTreeSet<String>,
    references: &'a HashMap<String, D>,
    strategy: S,
    market: M,
}
#[derive(Deserialize)]
struct Snapshot<S, M> {
    minute_mode: bool,
    version: u32,
    identity: CheckpointIdentity,
    exchange: Exchange,
    curve: Vec<EquityPoint>,
    warnings: Vec<LogRecord>,
    loaded: BTreeSet<String>,
    references: HashMap<String, D>,
    strategy: S,
    market: M,
}
impl<M: CheckpointMarket> DailyRunner<M> {
    /// Saves a complete end-of-day state. Streams compressed history once at
    /// explicit save points; do not call every day for large research runs.
    pub fn save_checkpoint<S: CheckpointStrategy>(
        &self,
        strategy: &S,
        path: &Path,
        identity: &CheckpointIdentity,
    ) -> Result<()> {
        identity.validate()?;
        if !self.started
            || !self.at_day_end
            || self.curve.is_empty()
            || !self.exchange.active.is_empty()
            || !self.exchange.events.is_empty()
        {
            return Err("检查点只能保存完整交易日结束状态".into());
        }
        let snapshot = SnapshotRef {
            minute_mode: self.minute_mode,
            version: VERSION,
            identity,
            exchange: &self.exchange,
            curve: &self.curve,
            warnings: &self.warnings,
            loaded: &self.loaded,
            references: &self.references,
            strategy: strategy.checkpoint_state()?,
            market: self.market.checkpoint_state()?,
        };
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = path
            .file_name()
            .ok_or("检查点路径缺少文件名")?
            .to_string_lossy();
        let temporary = parent.join(format!(
            ".{name}.{}.{}.pending",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| e.to_string())?;
        let result = (|| -> Result<()> {
            let mut writer = BufWriter::new(file);
            writer.write_all(MAGIC).map_err(|e| e.to_string())?;
            let mut compressed =
                zstd::stream::write::Encoder::new(writer, 1).map_err(|e| e.to_string())?;
            compressed
                .include_checksum(true)
                .map_err(|e| e.to_string())?;
            serde_json::to_writer(&mut compressed, &snapshot).map_err(|e| e.to_string())?;
            let mut writer = compressed.finish().map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
            writer.get_ref().sync_all().map_err(|e| e.to_string())?;
            fs::rename(&temporary, path).map_err(|e| e.to_string())?;
            File::open(parent)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
    /// Returns fresh owned runtime objects, never mutates a live account on
    /// restore failure. Python checkpoints intentionally are not accepted.
    pub fn load_checkpoint<S: CheckpointStrategy>(
        path: &Path,
        expected: &CheckpointIdentity,
        mut market: M,
        mut strategy: S,
    ) -> Result<(Self, S)> {
        expected.validate()?;
        let mut file = BufReader::new(File::open(path).map_err(|e| e.to_string())?);
        let mut magic = [0; 8];
        file.read_exact(&mut magic).map_err(|e| e.to_string())?;
        if &magic != MAGIC {
            return Err("不支持的原生检查点格式".into());
        }
        let mut decoder = zstd::stream::read::Decoder::new(file).map_err(|e| e.to_string())?;
        // Read through EOF to validate the compressed frame/checksum, then use
        // slice parsing: a byte-at-a-time serde reader is costly for long audits.
        let mut decoded = Vec::new();
        decoder
            .read_to_end(&mut decoded)
            .map_err(|e| e.to_string())?;
        let saved: Snapshot<S::State, M::State> =
            serde_json::from_slice(&decoded).map_err(|e| e.to_string())?;
        drop(decoded);
        if saved.version != VERSION {
            return Err("原生检查点版本不兼容".into());
        }
        if saved.identity.strategy_revision != expected.strategy_revision
            || saved.identity.config_revision != expected.config_revision
        {
            return Err("检查点策略或配置不一致".into());
        }
        let last = saved.curve.last().ok_or("检查点缺少已完成交易日")?;
        if saved.curve.windows(2).any(|p| p[0].date >= p[1].date)
            || saved.curve.len() != saved.exchange.audit.sessions.len()
            || !saved.exchange.active.is_empty()
            || !saved.exchange.events.is_empty()
            || saved
                .curve
                .iter()
                .zip(&saved.exchange.audit.sessions)
                .any(|(p, s)| p.date != s.date)
        {
            return Err("检查点日历史或委托状态不一致".into());
        }
        for p in &saved.curve {
            stamp(&p.date, 9, 0)?;
        }
        if saved
            .exchange
            .audit
            .orders
            .keys()
            .next_back()
            .is_some_and(|id| *id >= saved.exchange.next_order)
            || saved
                .exchange
                .audit
                .fills
                .iter()
                .any(|f| f.id >= saved.exchange.next_fill)
        {
            return Err("检查点委托或成交序号不一致".into());
        }
        market.restore_state(saved.market, &last.date)?;
        strategy.restore_state(saved.strategy)?;
        Ok((
            Self {
                minute_mode: saved.minute_mode,
                exchange: saved.exchange,
                market,
                curve: saved.curve,
                warnings: saved.warnings,
                loaded: saved.loaded,
                references: saved.references,
                started: true,
                at_day_end: true,
                changed_orders: BTreeSet::new(),
            },
            strategy,
        ))
    }
}
