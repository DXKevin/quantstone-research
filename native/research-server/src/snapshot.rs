//! Browse and export only the source files frozen in a run's manifest.
use crate::*;
use std::{collections::BTreeMap, io::Cursor, path::Component};

fn manifest(dir: &FsPath) -> ApiResult<Value> {
    if fs::symlink_metadata(dir.join("artifact"))
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(conflict("快照目录不能是符号链接"));
    }
    let path = dir.join("artifact/manifest.json");
    if !path.is_file() {
        return Err(ApiError(StatusCode::NOT_FOUND, "任务没有工程快照".into()));
    }
    read(&path)
}
pub(crate) fn source(dir: &FsPath, name: &str) -> ApiResult<Vec<u8>> {
    if name.is_empty()
        || name.contains('\\')
        || name
            .split('/')
            .any(|v| v.is_empty() || v == "." || v == "..")
        || FsPath::new(name)
            .components()
            .any(|v| !matches!(v, Component::Normal(_)))
    {
        return Err(conflict("非法工程文件路径"));
    }
    let m = manifest(dir)?;
    let entry = m["files"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["path"] == name))
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "文件不在当次工程快照中".into()))?;
    let mut path = dir.join("artifact");
    // Refuse symlinks at every source component, including the source root.
    for part in std::iter::once("source").chain(name.split('/')) {
        path.push(part);
        if fs::symlink_metadata(&path)
            .map_err(internal)?
            .file_type()
            .is_symlink()
        {
            return Err(conflict("快照文件不能是符号链接"));
        }
    }
    let bytes = fs::read(path).map_err(internal)?;
    use sha2::{Digest, Sha256};
    if entry["sha256"] != format!("{:x}", Sha256::digest(&bytes)) {
        return Err(conflict("快照文件校验失败，文件可能已被修改"));
    }
    Ok(bytes)
}
#[derive(Deserialize)]
pub struct FileQuery {
    path: String,
}
pub async fn file(
    State(s): State<Service>,
    Path(id): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<Json<Value>> {
    blocking(move || {
        let bytes = source(&s.directory(&id)?, &q.path)?;
        let text = String::from_utf8(bytes)
            .map_err(|_| conflict("此文件不是UTF-8文本，请下载工程查看"))?;
        Ok(Json(json!({"path":q.path,"content":text})))
    })
    .await
}
pub(crate) fn archive(dir: &FsPath) -> ApiResult<Vec<u8>> {
    let m = manifest(dir)?;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for entry in m["files"]
        .as_array()
        .ok_or_else(|| internal("缺少工程文件清单"))?
    {
        let name = entry["path"]
            .as_str()
            .ok_or_else(|| internal("非法文件清单"))?;
        let bytes = source(dir, name)?;
        zip.start_file(format!("source/{name}"), options)
            .map_err(internal)?;
        zip.write_all(&bytes).map_err(internal)?;
    }
    for (name, bytes) in [
        (
            "manifest.json",
            serde_json::to_vec_pretty(&m).map_err(internal)?,
        ),
        (
            "request.json",
            serde_json::to_vec_pretty(&read(&dir.join("request.json"))?).map_err(internal)?,
        ),
    ] {
        zip.start_file(name, options).map_err(internal)?;
        zip.write_all(&bytes).map_err(internal)?;
    }
    Ok(zip.finish().map_err(internal)?.into_inner())
}
pub async fn download(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Response> {
    blocking(move || {
        let bytes = archive(&s.directory(&id)?)?;
        Ok((
            [
                ("content-type", "application/zip".to_owned()),
                (
                    "content-disposition",
                    format!("attachment; filename=project-{id}.zip"),
                ),
                ("cache-control", "no-store".into()),
            ],
            bytes,
        )
            .into_response())
    })
    .await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Restore {
    name: String,
    #[serde(default)]
    folder: Option<String>,
}
pub async fn restore(
    State(s): State<Service>,
    Path(id): Path<String>,
    Json(input): Json<Restore>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let reader = s.clone();
    let d = blocking(move || {
        let dir = reader.directory(&id)?;
        let m = manifest(&dir)?;
        let p = &m["project"];
        if !p.is_object() {
            return Err(conflict("该快照未记录可恢复的工程配置，可下载源码另行导入"));
        }
        let mut files = BTreeMap::new();
        for entry in m["files"]
            .as_array()
            .ok_or_else(|| internal("缺少工程文件清单"))?
        {
            let name = entry["path"]
                .as_str()
                .ok_or_else(|| internal("非法文件清单"))?;
            files.insert(
                name.to_owned(),
                String::from_utf8(source(&dir, name)?)
                    .map_err(|_| conflict("工程包含非UTF-8文件，请下载后处理"))?,
            );
        }
        Ok(projects::Draft {
            configuration: p.get("configuration").cloned().unwrap_or(json!({})),
            kind: p["kind"].as_str().unwrap_or("strategy").into(),
            name: input.name,
            folder: input
                .folder
                .unwrap_or_else(|| p["folder"].as_str().unwrap_or("").to_owned()),
            description: p["description"].as_str().unwrap_or("").into(),
            tags: serde_json::from_value(p["tags"].clone()).map_err(internal)?,
            entrypoint: p["entrypoint"]
                .as_str()
                .ok_or_else(|| internal("快照缺少入口"))?
                .into(),
            files,
            resumable: p["resumable"].as_bool().unwrap_or(false),
            readiness: p["readiness"].as_bool().unwrap_or(false),
            source: p["source"]
                .as_str()
                .ok_or_else(|| internal("快照缺少数据源"))?
                .into(),
            revision: None,
        })
    })
    .await?;
    projects::create(State(s), Json(d)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    #[test]
    fn archive_contents_and_rejected_source_changes() {
        let dir = std::env::temp_dir().join(format!("qs-snapshot-{}", Uuid::new_v4()));
        fs::create_dir_all(dir.join("artifact/source/src")).unwrap();
        let bytes = b"fn main() {}";
        fs::write(dir.join("artifact/source/src/main.rs"), bytes).unwrap();
        write(&dir.join("artifact/manifest.json"),&json!({"files":[{"path":"src/main.rs","sha256":format!("{:x}",Sha256::digest(bytes))}]})).unwrap();
        write(
            &dir.join("request.json"),
            &json!({"parameters":{"initial_cash":"10000000"}}),
        )
        .unwrap();
        let data = archive(&dir).unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(data)).unwrap();
        assert_eq!(zip.len(), 3);
        use std::io::Read;
        let mut text = String::new();
        zip.by_name("source/src/main.rs")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "fn main() {}");
        assert!(zip.by_name("worker").is_err());
        assert!(source(&dir, "../request.json").is_err());
        assert!(source(&dir, "src/unknown.rs").is_err());
        fs::write(dir.join("artifact/source/src/main.rs"), b"changed").unwrap();
        assert!(source(&dir, "src/main.rs").is_err());
        assert!(archive(&dir).is_err());
        fs::remove_file(dir.join("artifact/source/src/main.rs")).unwrap();
        std::os::unix::fs::symlink(
            dir.join("request.json"),
            dir.join("artifact/source/src/main.rs"),
        )
        .unwrap();
        assert!(source(&dir, "src/main.rs").is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
