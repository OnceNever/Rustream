use serde::{Deserialize, Serialize};
use chrono::Local;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all="camelCase")]
pub struct ApiConfig {
    pub endpoint: String,
    pub method: String,
    pub url_param: String,
    pub extra_params: String,
    pub headers: String,
    pub items_path: String,
    pub name_field: String,
    pub url_field: String,
    pub duration_field: String,
    pub code_path: String,
    pub code_value: String,
    pub timeout_seconds: u64,
}
impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            endpoint: String::new(), method: "POST_FORM".into(), url_param: "url".into(),
            extra_params: String::new(), headers: String::new(), items_path: "data".into(),
            name_field: "name".into(), url_field: "url".into(), duration_field: "duration".into(),
            code_path: "code".into(), code_value: "200".into(), timeout_seconds: 15,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all="camelCase")]
pub struct DownloadConfig {
    pub ffmpeg_path: String,
    pub save_dir: String,
    pub max_concurrent: usize,
    pub threads: usize,
    pub timeout: u64,
    pub retries: usize,
    pub auto_open_folder: bool,
    pub media_headers: String,
}
impl Default for DownloadConfig {
    fn default() -> Self {
        let home = std::env::var_os("USERPROFILE").or_else(||std::env::var_os("HOME"));
        let save_dir = home.map(|h|std::path::PathBuf::from(h).join("Videos").to_string_lossy().into_owned()).unwrap_or_else(||".".into());
        Self {
            ffmpeg_path: std::env::var("RUSTREAM_FFMPEG").ok().filter(|p| !p.trim().is_empty())
                .unwrap_or_else(|| if cfg!(windows) { "ffmpeg.exe".into() } else { "ffmpeg".into() }),
            save_dir, max_concurrent: 1, threads: 12, timeout: 20, retries: 3, auto_open_folder: false,
            media_headers: String::new(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all="camelCase")]
pub struct WindowSize { pub width: u32, pub height:u32, pub maximized:bool }
impl Default for WindowSize { fn default()->Self { Self{width:1140,height:760,maximized:false} } }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all="camelCase")]
pub struct Config { pub api:ApiConfig, pub downloader:DownloadConfig, pub window:WindowSize }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
pub enum Phase { Waiting, Active, Held, Done, Failed, Cancelled }
impl Phase { pub fn pending(&self)->bool { matches!(self, Self::Waiting|Self::Active|Self::Held) } }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all="camelCase")]
pub struct Ticket {
    #[serde(default="new_id")] pub id: String,
    pub page_url: String,
    pub media_url: String,
    pub file_name: String,
    pub line_name: String,
    pub save_dir: String,
    #[serde(default)] pub replace: bool,
    #[serde(default="now")] pub time: String,
}
pub fn new_id()->String { Uuid::new_v4().simple().to_string() }
pub fn now()->String { Local::now().format("%Y-%m-%d %H:%M:%S").to_string() }
#[derive(Clone,Debug,Default,Serialize,Deserialize)]
#[serde(default,rename_all="camelCase")]
pub struct Progress {
    pub stage: String, pub percent:f64, pub bytes:u64, pub speed:f64,
    pub reused:usize, pub damaged:usize, pub parts:usize, pub total_parts:usize, pub retries:u64,
    pub timeouts:u64, pub elapsed_seconds:f64, pub idle_seconds:u64, pub message:String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all="camelCase")]
pub struct Job {
    pub ticket: Ticket,
    pub state:Phase,
    #[serde(default)] pub error:String,
    #[serde(default)] pub output_file:String,
    #[serde(default)] pub progress:Progress,
    #[serde(default)] pub stopping:bool,
}
impl Job {
    pub fn waiting(ticket:Ticket)->Self { Self{ticket,state:Phase::Waiting,error:String::new(),output_file:String::new(),progress:Progress::default(),stopping:false} }
}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
pub struct HistoryEntry {
    pub ticket:Ticket, pub time:String, pub status:Phase,
    pub output_file:String, pub error:String,
}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
pub struct Route {
    pub name:String, pub url:String, pub duration:String,
}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
pub struct Snapshot {
    pub config:Config, pub jobs:Vec<Job>, pub history:Vec<HistoryEntry>, pub paused:bool,
    pub data_dir:String, pub warning:String,
}
