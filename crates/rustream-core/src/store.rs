use anyhow::{anyhow, Context, Result};
use serde::{de::DeserializeOwned, Serialize};
use std::{path::{Path, PathBuf}, fs, io::{Write,Read}};
use tempfile::NamedTempFile;
use url::Url;

#[derive(Clone)]
pub struct Store { pub dir:PathBuf }
impl Store {
    pub fn new(dir:PathBuf)->Result<Self> { fs::create_dir_all(&dir).context("无法创建数据目录")?; Ok(Self{dir}) }
    pub fn read<T:DeserializeOwned+Default>(&self,name:&str)->Result<T> {
        let p=self.dir.join(name); if !p.exists(){return Ok(T::default())}
        let mut file=fs::File::open(&p).context("无法读取数据文件")?;
        let mut text=String::new();
        Read::by_ref(&mut file).take(16*1024*1024+1).read_to_string(&mut text).context("数据文件不是 UTF-8")?;
        if text.len()>16*1024*1024 {return Err(anyhow!("数据文件过大，原文件未修改"))}
        serde_json::from_str(text.trim_start_matches('\u{feff}')).with_context(||format!("无法解析 {name}，原文件保留"))
    }
    pub fn write<T:Serialize>(&self,name:&str,value:&T)->Result<()> {
        let mut tmp=NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer_pretty(&mut tmp,value)?;
        tmp.write_all(b"\n")?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.dir.join(name)).map_err(|e|anyhow!("数据保存失败：{}",e.error))?;
        Ok(())
    }
    // Persist only app-generated messages, not source URLs or HTTP responses.
    pub fn log(&self,text:&str) {
        let result=(||->Result<()>{
            let dir=self.dir.join("logs");fs::create_dir_all(&dir)?;
            let mut f=fs::OpenOptions::new().append(true).create(true).open(dir.join("app.log"))?;
            writeln!(f,"[{}] {}",crate::model::now(),mask(text))?;
            Ok(())
        })();
        let _=result;
    }
}
pub fn mask(s:&str)->String {
    s.split_whitespace().map(|part|{
        let lower=part.to_ascii_lowercase();
        if lower.contains("http://") || lower.contains("https://") || lower.contains("cookie") || lower.contains("authorization") || lower.contains("token") || lower.contains("fingerprint") {
            "[已隐藏]"
        } else {part}
    }).collect::<Vec<_>>().join(" ")
}
pub fn web(s:&str)->Result<Url> {
    let u=Url::parse(s).map_err(|_|anyhow!("请输入有效的 HTTP 或 HTTPS 地址"))?;
    if !matches!(u.scheme(),"http"|"https") || u.host_str().is_none() || s.chars().any(|c|c.is_control()||c=='"') {
        return Err(anyhow!("请输入有效的 HTTP 或 HTTPS 地址"));
    }
    Ok(u)
}
pub fn direct_m3u8(s:&str)->bool { web(s).map(|u|u.path().to_ascii_lowercase().ends_with(".m3u8")).unwrap_or(false) }
pub fn clean_name(s:&str)->String {
    let mut text=s.trim().to_string();
    for ext in [".mp4",".mkv",".mov",".ts",".m4v",".flv",".m3u8",".webm",".m4a"] {
        if text.to_ascii_lowercase().ends_with(ext) {text.truncate(text.len()-ext.len());break}
    }
    text=text.chars().take(144).map(|c|if c.is_control()||r#"/\:*?"<>|"#.contains(c){'_'}else{c}).collect();
    text=text.trim().trim_end_matches(['.',' ']).to_string();
    let base=text.split('.').next().unwrap_or("").to_ascii_lowercase();
    if matches!(base.as_str(),"con"|"prn"|"aux"|"nul") || ((base.starts_with("com")||base.starts_with("lpt"))&&base[3..].len()==1&&base[3..].chars().all(|c|c.is_ascii_digit())) {text.insert(0,'_')}
    text
}
pub fn suggested_name(route:&str)->String {
    clean_name(&format!("{}_{}",chrono::Local::now().format("%Y%m%d_%H%M%S"),route))
}
pub fn destination_key(dir:&str,name:&str)->Result<String> {
    let dir=Path::new(dir);
    if !dir.is_absolute(){return Err(anyhow!("请选择完整的保存路径"))}
    // Resolve dot components without requiring a yet-to-be-created directory.
    let mut normalized = PathBuf::new();
    for part in dir.components() {
        use std::path::Component::*;
        match part { ParentDir=>{normalized.pop();},CurDir=>{}, _=>normalized.push(part.as_os_str()) }
    }
    let p=normalized.join(format!("{name}.mp4")).to_string_lossy().into_owned();
    Ok(if cfg!(windows) {p.to_lowercase()}else{p})
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn names(){assert_eq!(clean_name("CON.mp4"),"_CON");assert_eq!(clean_name("中:文.ts"),"中_文");assert_eq!(clean_name(".."),"");assert!(direct_m3u8("https://example.test/stream.M3U8?q=x"));}
    #[test] fn storage(){let d=tempfile::tempdir().unwrap();let s=Store::new(d.path().to_path_buf()).unwrap();s.write("x.json",&vec![1]).unwrap();s.write("x.json",&vec![2]).unwrap();assert_eq!(s.read::<Vec<u32>>("x.json").unwrap(),vec![2]);}
}
