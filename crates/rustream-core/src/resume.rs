use crate::model::Ticket;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Serialize, Deserialize)]
struct Header {
    version: u8,
    task: String,
    fingerprint: String,
    total: usize,
    #[serde(default)]
    layout: Option<String>,
}

fn root(t: &Ticket) -> Result<PathBuf> {
    if t.id.len() != 32
        || !t.id.bytes().all(|b| b.is_ascii_hexdigit())
        || !Path::new(&t.save_dir).is_absolute()
    {
        bail!("无效的缓存路径")
    }
    Ok(Path::new(&t.save_dir).join(format!(".rustream-{}", t.id)))
}
fn check(path: &Path, dir: bool) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            bail!("缓存不能使用重解析点")
        }
    }
    if !(if dir { m.is_dir() } else { m.is_file() }) {
        bail!("缓存路径类型异常")
    }
    Ok(())
}
fn header(path: &Path, t: &Ticket) -> Result<Header> {
    check(path, true)?;
    let p = path.join("resume.json");
    check(&p, false)?;
    let h: Header =
        serde_json::from_reader(fs::File::open(p)?.take(4096)).context("续传信息损坏")?;
    if h.version != 1 || h.task != t.id {
        bail!("缓存不属于当前任务")
    }
    Ok(h)
}
pub struct Session {
    pub path: PathBuf,
    replacement: Option<Header>,
}
impl Session {
    pub fn needs_probe(&self) -> bool {
        self.replacement.is_some()
    }
    // Keep the previous identity on disk until all tracks have passed.
    pub fn confirm(self) -> Result<PathBuf> {
        if let Some(header) = self.replacement {
            let mut tmp = NamedTempFile::new_in(&self.path)?;
            serde_json::to_writer(&mut tmp, &header)?;
            tmp.as_file().sync_all()?;
            tmp.persist(self.path.join("resume.json"))?;
        }
        Ok(self.path)
    }
}

pub fn open(t: &Ticket, fingerprint: String, layout: String, total: usize) -> Result<Session> {
    let current = Header {
        version: 1,
        task: t.id.clone(),
        fingerprint,
        total,
        layout: Some(layout),
    };
    let mut replacement = None;
    let path = root(t)?;
    if path.try_exists()? {
        let h = header(&path, t)?;
        if h.total != total || (h.layout.is_some() && h.layout != current.layout) {
            bail!("媒体清单已变化，已保留缓存。请核对来源或新建任务")
        }
        if h.fingerprint != current.fingerprint {
            replacement = Some(current);
        }
    } else {
        let tmp = tempfile::Builder::new()
            .prefix(".rustream-init-")
            .tempdir_in(&t.save_dir)?;
        let mut f = fs::File::create(tmp.path().join("resume.json"))?;
        serde_json::to_writer(&mut f, &current)?;
        f.sync_all()?;
        drop(f);
        fs::rename(tmp.path(), &path)?;
    }
    Ok(Session { path, replacement })
}
pub fn clear(t: &Ticket) -> Result<()> {
    let path = root(t)?;
    if path.try_exists()? {
        header(&path, t)?;
        fs::remove_dir_all(path)?;
    }
    Ok(())
}
pub fn write_list(dir: &Path, content: &str) -> Result<PathBuf> {
    let path = dir.join("local.m3u8");
    let mut f = NamedTempFile::new_in(dir)?;
    f.write_all(content.as_bytes())?;
    f.persist(&path)?;
    Ok(path)
}

// Only committed files carry a digest. Never trust names from disk in an HLS playlist.
pub fn index(dir: &Path) -> Result<HashMap<String, String>> {
    if !dir.try_exists()? {
        fs::create_dir(dir)?;
    }
    check(dir, true)?;
    let mut names = HashMap::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name.ends_with(".part") {
            check(&item.path(), false)?;
            fs::remove_file(item.path())?;
            continue;
        }
        if let Some((stem, ext)) = name.rsplit_once('.') {
            if let Some((base, hash)) = stem.rsplit_once('-') {
                if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                    names.insert(format!("{base}.{ext}"), hash.to_owned());
                }
            }
        }
    }
    Ok(names)
}
pub fn committed(path: &Path, hash: &str) -> PathBuf {
    let stem = path.file_stem().unwrap().to_string_lossy();
    let ext = path.extension().unwrap().to_string_lossy();
    path.with_file_name(format!("{stem}-{hash}.{ext}"))
}
pub fn verify(path: &Path, hash: &str) -> Result<Option<u64>> {
    let path = committed(path, hash);
    check(&path, false)?;
    let mut f = fs::File::open(&path)?;
    let mut digest = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
        size += n as u64;
    }
    drop(f);
    if size > 0 && hex(digest) == hash {
        return Ok(Some(size));
    }
    fs::remove_file(path)?;
    Ok(None)
}

pub fn hex(h: Sha256) -> String {
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
