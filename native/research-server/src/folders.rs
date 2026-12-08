//! Folder metadata is independent of project files, so empty folders persist.
use crate::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    kind: String,
    name: String,
    #[serde(default)]
    previous: Option<String>,
    #[serde(default)]
    remove: bool,
}
fn valid(kind: &str, name: &str) -> ApiResult<()> {
    if !matches!(kind, "factor" | "strategy")
        || name.trim().is_empty()
        || name.trim() != name
        || name.contains(['\n', '\r'])
    {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "目录类型或名称无效".into(),
        ));
    }
    Ok(())
}
fn all(s: &Service) -> ApiResult<Value> {
    let path = s.0.root.join("folders.json");
    let mut v = if path.exists() {
        read(&path)?
    } else {
        json!({"strategy":[],"factor":[]})
    };
    for entry in fs::read_dir(s.0.root.join("projects")).map_err(internal)? {
        let path = entry.map_err(internal)?.path().join("project.json");
        if !path.is_file() {
            continue;
        }
        let p = read(&path)?;
        let kind = p["draft"]["kind"].as_str().unwrap_or("strategy");
        let name = p["draft"]["folder"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("默认目录");
        let rows = v[kind]
            .as_array_mut()
            .ok_or_else(|| internal("目录元数据无效"))?;
        if !rows.iter().any(|r| r == name) {
            rows.push(json!(name));
        }
    }
    Ok(v)
}
pub async fn list(State(s): State<Service>) -> ApiResult<Json<Value>> {
    blocking(move || Ok(Json(all(&s)?))).await
}
pub async fn edit(State(s): State<Service>, Json(e): Json<Edit>) -> ApiResult<Json<Value>> {
    valid(&e.kind, &e.name)?;
    let _guard = s.0.mutation.lock().await;
    let mut v = all(&s)?;
    let names = v[&e.kind]
        .as_array_mut()
        .ok_or_else(|| internal("目录元数据无效"))?;
    if let Some(old) = &e.previous {
        valid(&e.kind, old)?;
    }
    let old = e.previous.as_deref().unwrap_or(&e.name);
    if !e.remove && names.iter().any(|r| r == &e.name) {
        return Err(conflict("同名目录已存在"));
    }
    let mut changes = vec![];
    for entry in fs::read_dir(s.0.root.join("projects")).map_err(internal)? {
        let path = entry.map_err(internal)?.path().join("project.json");
        if !path.is_file() {
            continue;
        }
        let mut p = read(&path)?;
        if p["draft"]["kind"].as_str().unwrap_or("strategy") != e.kind {
            continue;
        }
        let folder = p["draft"]["folder"]
            .as_str()
            .filter(|x| !x.is_empty())
            .unwrap_or("默认目录");
        if folder != old {
            continue;
        }
        if e.remove {
            return Err(conflict("目录内仍有工程，请先移动或删除工程"));
        }
        if e.previous.is_some() {
            p["draft"]["folder"] = json!(e.name);
            p["draft"]["revision"] = json!(p["draft"]["revision"].as_u64().unwrap_or(1) + 1);
            p["updated_at"] = json!(now());
            changes.push((path, p));
        }
    }
    if e.remove || e.previous.is_some() {
        names.retain(|n| n != old)
    }
    if !e.remove {
        names.push(json!(e.name));
    }
    for (path, p) in changes {
        write(&path, &p)?;
    }
    write(&s.0.root.join("folders.json"), &v)?;
    Ok(Json(v))
}
