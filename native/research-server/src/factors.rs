//! Factor calculation results are queried by observation and paginated in SQLite.
use crate::*;
use axum::http::header;
use rusqlite::{Connection, OpenFlags};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    name: String,
    #[serde(default)]
    folder: String,
}
pub async fn create(
    State(s): State<Service>,
    Json(r): Json<New>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let runtime = std::env::var_os("QUANTSTONE_FACTOR_RUNTIME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../factor-runtime"));
    let runtime = fs::canonicalize(runtime).map_err(internal)?;
    let manifest=format!("[package]\nname = \"factor\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nquantstone-factor-runtime = {{ path = {} }}\n",serde_json::to_string(&runtime.to_string_lossy()).map_err(internal)?);
    projects::create(
        State(s),
        Json(projects::Draft {
            kind: "factor".into(),
            configuration: json!({}),
            name: r.name,
            folder: r.folder,
            description: String::new(),
            tags: vec![],
            entrypoint: "factor".into(),
            files: BTreeMap::from([
                ("Cargo.toml".into(), manifest),
                ("src/main.rs".into(), SOURCE.into()),
            ]),
            resumable: false,
            readiness: false,
            source: "sdk".into(),
            revision: None,
        }),
    )
    .await
}
const SOURCE: &str = r#"use quantstone_factor_runtime::{Context, FactorRow, Result};

fn compute(context: &mut Context) -> Result<()> {
    // 用 context.config.start/end 与 params 读取所需数据。
    // 通过 quantstone_factor_runtime::sdk 使用数据服务。
    // context.emit(&[FactorRow { symbol, name, as_of, available_at, value }])?;
    // 时间使用含时区的 RFC3339 格式；缺失值使用 None，零值使用 Some(0.0)。
    let _ = context;
    Err("请先编写因子计算逻辑".into())
}
fn main() { quantstone_factor_runtime::main(compute); }
"#;
fn directory(s: &Service, id: &str) -> ApiResult<PathBuf> {
    let d = s.directory(id)?;
    if read(&d.join("job.json"))?["kind"] != "factor_compute" {
        return Err(conflict("不是因子计算记录"));
    }
    Ok(d)
}
fn database(dir: &FsPath) -> ApiResult<Connection> {
    Connection::open_with_flags(
        dir.join("task/results.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(internal)
}
#[derive(Deserialize)]
pub struct Runs {
    pub project: Option<String>,
}
// Counts are the authoritative statistics. Derived fields are computed here for
// both report and history responses, including extended/imported calculations.
fn result_summary(path: &FsPath) -> ApiResult<Value> {
    let mut result = read(path)?;
    let rows = result["rows"].as_u64().filter(|n| *n > 0)
        .ok_or_else(|| internal("因子统计缺少有效的总记录数"))?;
    let valid = result["valid"].as_u64().filter(|n| *n <= rows)
        .ok_or_else(|| internal("因子有效记录数缺失或超过总记录数"))?;
    if let Some(missing) = result.get("missing") {
        if missing.as_u64() != Some(rows - valid) {
            return Err(internal("因子有效数与缺失数之和不等于总记录数"));
        }
    }
    result["missing"] = json!(rows - valid);
    result["valid_ratio"] = json!(valid as f64 / rows as f64);
    Ok(result)
}
pub async fn runs(State(s): State<Service>, Query(q): Query<Runs>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let mut items = vec![];
        for e in fs::read_dir(&s.0.root).map_err(internal)? {
            let p = e.map_err(internal)?.path();
            if !p.join("job.json").is_file() {
                continue;
            }
            let mut j = read(&p.join("job.json"))?;
            if j["kind"] != "factor_compute"
                || q.project.as_ref().is_some_and(|id| j["program"] != *id)
            {
                continue;
            }
            j["parameters"] = read(&p.join("request.json"))?["parameters"].clone();
            if j["status"] == "completed" {
                j["summary"] = result_summary(&p.join("task/result.json"))?;
            }
            items.push(j);
        }
        items.sort_by_key(|j| std::cmp::Reverse(j["created_at"].as_u64().unwrap_or(0)));
        Ok(Json(json!({"items":items})))
    })
    .await
}
pub async fn summary(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    blocking(move||{
 let dir=directory(&s,&id)?;let job=read(&dir.join("job.json"))?;
 let progress=if dir.join("task/progress.json").is_file(){read(&dir.join("task/progress.json"))?}else{Value::Null};
 let result=if job["status"]=="completed"{result_summary(&dir.join("task/result.json"))?}else{Value::Null};
 let mut observations=vec![];
 if job["status"]=="completed"{let db=database(&dir)?;let mut stmt=db.prepare("SELECT as_of,day,COUNT(*) FROM values_table GROUP BY as_of ORDER BY as_of").map_err(internal)?;let rows=stmt.query_map([],|r|Ok(json!({"as_of":r.get::<_,String>(0)?,"day":r.get::<_,String>(1)?,"rows":r.get::<_,u64>(2)?}))).map_err(internal)?;for row in rows {observations.push(row.map_err(internal)?);}}
 Ok(Json(json!({"job":job,"progress":progress,"summary":result,"observations":observations})))
}).await
}
#[derive(Deserialize)]
pub struct Slice {
    as_of: String,
    #[serde(default = "first_page")]
    page: u64,
    #[serde(default = "web_page_size")]
    page_size: u64,
    #[serde(default)]
    search: String,
    #[serde(default)]
    ascending: bool,
}
pub async fn section(
    State(s): State<Service>,
    Path(id): Path<String>,
    Query(q): Query<Slice>,
) -> ApiResult<Json<Value>> {
    blocking(move||{
 if q.page==0||q.page_size==0||q.page_size>500{return Err(conflict("分页范围无效"))}
 let dir=directory(&s,&id)?;if read(&dir.join("job.json"))?["status"]!="completed"{return Err(conflict("请等待计算完成"))}let db=database(&dir)?;
 let mut stmt=db.prepare("SELECT value FROM values_table WHERE as_of=?1 AND value IS NOT NULL ORDER BY value").map_err(internal)?;
 let values:Vec<f64>=stmt.query_map([&q.as_of],|r|r.get(0)).map_err(internal)?.collect::<std::result::Result<_,_>>().map_err(internal)?;
 let n=values.len();let quantile=|p:f64|->Value{if n==0{return Value::Null}let x=(n-1) as f64*p;let lo=x.floor() as usize;let hi=x.ceil() as usize;json!(values[lo]+(values[hi]-values[lo])*(x-lo as f64))};
 let total:u64=db.query_row("SELECT COUNT(*) FROM values_table WHERE as_of=?1",[&q.as_of],|r|r.get(0)).map_err(internal)?;
 let mut histogram=vec![];
 if n>0 {let low=values[0];let high=values[n-1];let bins=if high==low{1}else{30};let width=if bins==1{1.0}else{(high-low)/bins as f64};let mut counts=vec![0;bins];for v in &values{let b=(((v-low)/width).floor() as usize).min(bins-1);counts[b]+=1;}for (i,count) in counts.into_iter().enumerate(){histogram.push(json!({"low":low+i as f64*width,"high":if bins==1{high}else{low+(i+1)as f64*width},"count":count}));}}
 // Rank before filtering/pagination; tied values receive their average rank.
 let cte="WITH ranked AS (SELECT *,CASE WHEN value IS NULL THEN NULL ELSE RANK() OVER(ORDER BY value IS NULL,value DESC)+(COUNT(*) OVER(PARTITION BY value)-1)/2.0 END AS rank FROM values_table WHERE as_of=?1)";
 let where_sql=" WHERE (?2='' OR instr(lower(symbol),lower(?2))>0 OR instr(lower(name),lower(?2))>0)";
 let filtered:u64=db.query_row(&format!("{cte} SELECT COUNT(*) FROM ranked{where_sql}"),rusqlite::params![q.as_of,q.search],|r|r.get(0)).map_err(internal)?;
 let order=if q.ascending{"ASC"}else{"DESC"};
 let mut stmt=db.prepare(&format!("{cte} SELECT symbol,name,value,rank,as_of,available_at FROM ranked{where_sql} ORDER BY value IS NULL,value {order},symbol LIMIT ?3 OFFSET ?4")).map_err(internal)?;
 let offset=(q.page-1).checked_mul(q.page_size).ok_or_else(||conflict("页码过大"))?;
 let rows=stmt.query_map(rusqlite::params![q.as_of,q.search,q.page_size,offset],|r|{let rank=r.get::<_,Option<f64>>(3)?;let group=rank.map(|rank|(((n as f64-rank)/n.max(1) as f64*5.0).floor() as usize+1).clamp(1,5));Ok(json!({"symbol":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"value":r.get::<_,Option<f64>>(2)?,"rank":rank,"group":group,"as_of":r.get::<_,String>(4)?,"available_at":r.get::<_,String>(5)?}))}).map_err(internal)?;
 let items=rows.collect::<std::result::Result<Vec<_>,_>>().map_err(internal)?;
 Ok(Json(json!({"total":filtered,"page":q.page,"page_size":q.page_size,"items":items,"stats":{"total":total,"valid":n,"missing":total-n as u64,"mean":if n==0{None}else{Some(values.iter().sum::<f64>()/n as f64)},"median":quantile(0.5),"p10":quantile(0.1),"p90":quantile(0.9)},"histogram":histogram})))
}).await
}
pub async fn export(
    State(s): State<Service>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let bytes = blocking(move || {
        let d = directory(&s, &id)?;
        if read(&d.join("job.json"))?["status"] != "completed" {
            return Err(conflict("计算尚未完成"));
        }
        fs::read(d.join("task/output.parquet")).map_err(internal)
    })
    .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"factor.parquet\"",
            ),
        ],
        bytes,
    ))
}

#[derive(Deserialize)]
pub struct Log {
    #[serde(default)]
    channel: String,
}
pub async fn log(
    State(s): State<Service>,
    Path(id): Path<String>,
    Query(q): Query<Log>,
) -> ApiResult<Json<Value>> {
    blocking(move || {
        use std::io::{Read, Seek, SeekFrom};
        let dir = s.directory(&id)?;
        let path = match q.channel.as_str() {
            "" | "process" => dir.join("process.log"),
            "warning" => dir.join("task/warning.log"),
            _ => return Err(conflict("日志频道不存在")),
        };
        if !path.is_file() {
            return Ok(Json(json!({"text":"","truncated":false})));
        }
        let mut file = File::open(path).map_err(internal)?;
        let size = file.metadata().map_err(internal)?.len();
        let start = size.saturating_sub(256 * 1024);
        file.seek(SeekFrom::Start(start)).map_err(internal)?;
        let mut bytes = vec![];
        file.read_to_end(&mut bytes).map_err(internal)?;
        let bytes = if start > 0 {
            bytes.splitn(2, |b| *b == b'\n').nth(1).unwrap_or(&[])
        } else {
            &bytes
        };
        Ok(Json(
            json!({"text":String::from_utf8_lossy(bytes),"truncated":start>0}),
        ))
    })
    .await
}

pub async fn active(State(s): State<Service>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let mut items = vec![];
        for e in fs::read_dir(&s.0.root).map_err(internal)? {
            let d = e.map_err(internal)?.path();
            if !d.join("job.json").is_file() {
                continue;
            }
            let mut j = read(&d.join("job.json"))?;
            if !matches!(
                j["kind"].as_str(),
                Some("factor_compute" | "factor_detection")
            ) || !matches!(
                j["status"].as_str(),
                Some("starting" | "running" | "cancelling")
            ) {
                continue;
            }
            j["progress"] = if d.join("task/progress.json").is_file() {
                read(&d.join("task/progress.json"))?
            } else {
                Value::Null
            };
            items.push(j);
        }
        items.sort_by_key(|j| j["created_at"].as_u64());
        Ok(Json(json!({"items":items})))
    })
    .await
}
