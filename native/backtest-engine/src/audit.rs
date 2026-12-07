//! Authoritative order history and immutable fills. Separate from pending events:
//! draining callback notifications must never remove historical records.
use crate::models::{Event, Fill, Order};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
pub struct LogRecord {
    pub time: String,
    pub message: String,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Audit {
    pub orders: BTreeMap<u64, Order>,
    pub fills: Vec<Fill>,
    #[serde(default)]
    pub logs: Vec<LogRecord>,
    #[serde(default)]
    pub sessions: Vec<crate::valuation::SessionSnapshot>,
}
impl Audit {
    pub fn record(&mut self, event: &Event) {
        match event {
            Event::Order(order) => {
                self.orders.insert(order.id, order.clone());
            }
            Event::Fill(fill) => self.fills.push(fill.clone()),
        }
    }
}

// A portable checkpoint embeds an independently serialized audit section. The
// caller can copy the bundle as one file; no references to another run survive.
impl crate::matching::Exchange {
    pub fn state_bytes(&self) -> Result<Vec<u8>, String> {
        #[derive(Serialize)]
        struct State<'a> {
            account: &'a crate::account::Account,
            active: &'a BTreeMap<u64, Order>,
            next_order: u64,
            next_fill: u64,
            events: &'a [Event],
        }
        serde_json::to_vec(&State {
            account: &self.account,
            active: &self.active,
            next_order: self.next_order,
            next_fill: self.next_fill,
            events: &self.events,
        })
        .map_err(|e| e.to_string())
    }
    pub fn append_audit(&self, path: &str) -> Result<(), String> {
        use std::io::{BufWriter, Seek, SeekFrom, Write};
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        let mut writer = BufWriter::new(file);
        let start = writer.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        writer
            .write_all(&0u64.to_le_bytes())
            .map_err(|e| e.to_string())?;
        writer.write_all(b"ZST1").map_err(|e| e.to_string())?;
        {
            let mut compressed =
                zstd::stream::write::Encoder::new(&mut writer, 1).map_err(|e| e.to_string())?;
            serde_json::to_writer(&mut compressed, &self.audit).map_err(|e| e.to_string())?;
            compressed.finish().map_err(|e| e.to_string())?;
        }
        let end = writer.stream_position().map_err(|e| e.to_string())?;
        writer
            .seek(SeekFrom::Start(start))
            .map_err(|e| e.to_string())?;
        writer
            .write_all(&(end - start - 8).to_le_bytes())
            .map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())
    }
    pub fn restore_audit_section(
        state: &[u8],
        path: &str,
        offset: u64,
        length: u64,
    ) -> Result<Self, String> {
        use std::io::{BufReader, Read, Seek, SeekFrom};
        let mut engine: Self = serde_json::from_slice(state).map_err(|e| e.to_string())?;
        let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        if offset > size || length > size - offset {
            return Err("检查点审计区间损坏".into());
        }
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| e.to_string())?;
        let mut section = file.take(length);
        let mut version = [0u8; 4];
        section
            .read_exact(&mut version)
            .map_err(|e| e.to_string())?;
        if &version != b"ZST1" {
            return Err("未知审计区段格式".into());
        }
        let compressed =
            zstd::stream::read::Decoder::new(BufReader::new(section)).map_err(|e| e.to_string())?;
        engine.audit = serde_json::from_reader(compressed).map_err(|e| e.to_string())?;
        if Some(engine.audit.orders.len() as u64) != engine.next_order.checked_sub(1)
            || Some(engine.audit.fills.len() as u64) != engine.next_fill.checked_sub(1)
        {
            return Err("检查点状态与审计记录数量不一致".into());
        }
        Ok(engine)
    }
}
