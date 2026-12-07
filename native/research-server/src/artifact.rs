//! Freeze exactly the executable launched and explicitly registered source files.
//! A source snapshot is provenance, not proof that it built the executable.
use crate::{conflict, internal, ApiResult, Program};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub root: PathBuf,
    pub files: Vec<PathBuf>,
}
#[derive(Serialize)]
struct Entry {
    path: String,
    bytes: u64,
    sha256: String,
}
fn copy(from: &Path, to: &Path, path: String) -> ApiResult<Entry> {
    // Refuse links rather than accidentally capturing data outside the registered project.
    if !fs::symlink_metadata(from)
        .map_err(internal)?
        .file_type()
        .is_file()
    {
        return Err(conflict("快照输入必须是普通文件"));
    }
    let mut input = File::open(from).map_err(internal)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(internal)?;
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut buffer = [0u8; 65536];
    loop {
        let n = input.read(&mut buffer).map_err(internal)?;
        if n == 0 {
            break;
        }
        output.write_all(&buffer[..n]).map_err(internal)?;
        hash.update(&buffer[..n]);
        bytes += n as u64;
    }
    output.sync_all().map_err(internal)?;
    Ok(Entry {
        path,
        bytes,
        sha256: format!("{:x}", hash.finalize()),
    })
}
pub fn capture(program: &Program, directory: &Path) -> ApiResult<Value> {
    let root = directory.join("artifact");
    fs::create_dir(&root).map_err(internal)?;
    let executable = copy(&program.executable, &root.join("worker"), "worker".into())?;
    if program
        .sha256
        .as_ref()
        .is_some_and(|expected| expected != &executable.sha256)
    {
        return Err(conflict("程序SHA-256与注册版本不一致；拒绝执行"));
    }
    // Preserve executable permissions; the private task copy is the launched image.
    fs::set_permissions(
        root.join("worker"),
        fs::metadata(&program.executable)
            .map_err(internal)?
            .permissions(),
    )
    .map_err(internal)?;
    let mut files = Vec::new();
    if let Some(source) = &program.source {
        let source_root = fs::canonicalize(&source.root).map_err(internal)?;
        fs::create_dir(root.join("source")).map_err(internal)?;
        for relative in &source.files {
            if relative.as_os_str().is_empty()
                || relative
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_)))
            {
                return Err(conflict("工程文件必须使用无父目录跳转的相对路径"));
            }
            let mut from = source_root.clone();
            for part in relative.components() {
                from.push(part);
                if fs::symlink_metadata(&from)
                    .map_err(internal)?
                    .file_type()
                    .is_symlink()
                {
                    return Err(conflict("工程快照不接受符号链接"));
                }
            }
            let to = root.join("source").join(relative);
            fs::create_dir_all(to.parent().unwrap()).map_err(internal)?;
            files.push(copy(&from, &to, relative.to_string_lossy().into_owned())?);
        }
    }
    let manifest = json!({"schema_version":1,"revision":program.revision,"executable":executable,"files":files,"args":program.args,"source_build_verified":false});
    crate::write(&root.join("manifest.json"), &manifest)?;
    Ok(manifest)
}

pub fn verify(path: &Path, expected: &str) -> ApiResult<()> {
    let mut file = File::open(path).map_err(internal)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = file.read(&mut buffer).map_err(internal)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    if format!("{:x}", hash.finalize()) != expected {
        return Err(conflict("任务程序副本摘要变化，拒绝续跑"));
    }
    Ok(())
}
