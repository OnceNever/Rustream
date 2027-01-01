use crate::{resume,hls::{DownloadEngine,NativeEngine,ProgressSink},model::*,mux::FfmpegMuxer,parser,store::{self,Store}};
use anyhow::{anyhow,bail,Result};
use serde::{Serialize,Deserialize};
use std::{collections::{HashMap,HashSet},path::{Path,PathBuf},sync::{Arc,Mutex},time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(Default,Serialize,Deserialize)]
#[serde(default,rename_all="camelCase")]
struct SavedQueue { jobs:Vec<Job>, user_paused:bool }

#[derive(Clone, Copy, PartialEq, Eq)]
enum PauseReason { Manual, Recovery }

struct Inner {
    config:Config, jobs:Vec<Job>, history:Vec<HistoryEntry>, pause:Option<PauseReason>, closing:bool,
    tokens:HashMap<String,CancellationToken>, warning:String,
}
pub struct App { store:Store, inner:Mutex<Inner>, engine:Arc<dyn DownloadEngine> }

impl App {
    pub fn new(dir:PathBuf)->Result<Arc<Self>>{ Self::with_engine(dir,Arc::new(NativeEngine::new(Arc::new(FfmpegMuxer)))) }
    pub fn with_engine(dir:PathBuf,engine:Arc<dyn DownloadEngine>)->Result<Arc<Self>> {
        let store=Store::new(dir)?;
        let mut config:Config=store.read("config.json")?;config.downloader.max_concurrent=config.downloader.max_concurrent.clamp(1,5);
        config.downloader.threads=config.downloader.threads.clamp(1,128);
        let queue:SavedQueue=store.read("queue.json")?;
        let mut jobs=queue.jobs.into_iter().filter(|j|j.state.pending() || j.state==Phase::Failed).collect::<Vec<_>>();
        for j in &mut jobs {
            if j.state==Phase::Active {j.state=Phase::Waiting;}
            j.ticket.replace=false;j.progress.speed=0.0;j.stopping=false;
        }
        let mut history:Vec<HistoryEntry>=store.read("history.json")?;history.truncate(200);
        // Older versions saved paused=true on every exit, even with an empty queue.
        // Only an explicit user pause should survive independently of pending work.
        let pause = if queue.user_paused {
            Some(PauseReason::Manual)
        } else if jobs.iter().any(|j|j.state.pending()) {
            Some(PauseReason::Recovery)
        } else {
            None
        };
        Ok(Arc::new(Self{store,engine,inner:Mutex::new(Inner{config,jobs,history,pause,closing:false,tokens:HashMap::new(),warning:String::new()})}))
    }
    pub fn snapshot(&self)->Snapshot{
        let i=self.inner.lock().unwrap();
        Snapshot{config:i.config.clone(),jobs:i.jobs.clone(),history:i.history.clone(),paused:i.pause.is_some(),data_dir:self.store.dir.to_string_lossy().into_owned(),warning:i.warning.clone()}
    }
    fn persist(&self,i:&mut Inner) {
        let q=SavedQueue {jobs:i.jobs.iter().filter(|j|j.state.pending() || j.state==Phase::Failed).map(|j|{
            let mut x=j.clone();if x.state==Phase::Active{x.state=Phase::Waiting;}
            x.ticket.replace=false;x.progress.speed=0.0;x.stopping=false;x
        }).collect(),user_paused:i.pause == Some(PauseReason::Manual)};
        if self.store.write("queue.json",&q).is_err(){i.warning="未完成任务保存失败，退出前请检查数据目录".into();}
    }
    fn persist_config(&self,i:&mut Inner)->Result<()> {self.store.write("config.json",&i.config)}
    fn record(&self,i:&mut Inner,j:&Job){
        i.history.insert(0,HistoryEntry{ticket:j.ticket.clone(),time:now(),status:j.state.clone(),output_file:j.output_file.clone(),error:j.error.clone()});
        i.history.truncate(200);
        if self.store.write("history.json",&i.history).is_err(){i.warning="历史保存失败，请检查数据目录".into()}
        self.store.log(&format!("任务 {} {:?} 分片 {}/{} 复用 {} 字节 {} 重试 {} 超时 {}",j.ticket.id,j.state,j.progress.parts,j.progress.total_parts,j.progress.reused,j.progress.bytes,j.progress.retries,j.progress.timeouts));
    }
    pub fn save_config(self:&Arc<Self>,mut cfg:Config)->Result<()>{
        let mut i=self.inner.lock().unwrap();
        if !cfg.api.endpoint.is_empty(){store::web(&cfg.api.endpoint)?;if cfg.api.url_param.trim().is_empty(){bail!("URL 参数名不能为空")}}
        if !matches!(cfg.api.method.as_str(),"GET"|"POST_JSON"|"POST_FORM"){bail!("不支持的解析方式")}
        if cfg.api.timeout_seconds==0||cfg.api.timeout_seconds>600{bail!("解析超时应为 1～600 秒")}
        parser::headers(&cfg.api.headers)?;parser::pairs(&cfg.api.extra_params,'=')?;parser::headers(&cfg.downloader.media_headers)?;
        if !(1..=128).contains(&cfg.downloader.threads)||!(1..=600).contains(&cfg.downloader.timeout)||cfg.downloader.retries>10{bail!("下载线程为 1～128，请求超时 1～600 秒，重试 0～10 次")}
        if !Path::new(&cfg.downloader.save_dir).is_absolute(){bail!("请选择完整的保存路径")}
        if cfg.downloader.ffmpeg_path.trim().is_empty(){bail!("FFmpeg 程序路径不能为空")}
        // Concurrent edits from the top-level queue control must not be lost in the settings form.
        cfg.downloader.max_concurrent=i.config.downloader.max_concurrent;
        cfg.window=i.config.window.clone();
        self.store.write("config.json",&cfg)?;
        i.config=cfg;drop(i);self.pump();
        Ok(())
    }
    pub fn set_window(&self,window:WindowSize)->Result<()>{
        let mut i=self.inner.lock().unwrap();let prev=i.config.window.clone();i.config.window=window;
        if let Err(e)=self.persist_config(&mut i){i.config.window=prev;return Err(e)}Ok(())
    }
    pub fn set_concurrent(self:&Arc<Self>,n:usize)->Result<()> {
        if !(1..=5).contains(&n){bail!("同时下载任务数为 1～5")}
        let mut i=self.inner.lock().unwrap();let prev=i.config.downloader.max_concurrent;
        i.config.downloader.max_concurrent=n;
        if let Err(e)=self.persist_config(&mut i){i.config.downloader.max_concurrent=prev;return Err(e)}
        drop(i);self.pump();Ok(())
    }
    pub fn set_paused(self:&Arc<Self>,paused:bool) {
        let mut i=self.inner.lock().unwrap();
        i.pause = paused.then_some(PauseReason::Manual);
        self.persist(&mut i);drop(i);self.pump();
    }
    pub fn submit(self:&Arc<Self>,mut tickets:Vec<Ticket>)->Result<()> {
        if tickets.is_empty(){bail!("没有可提交的任务")}
        if tickets.len()>1000 {bail!("一次最多提交 1000 个任务")}
        let mut i=self.inner.lock().unwrap();
        if i.closing{bail!("程序正在退出")}
        let mut destinations:HashSet<_>=i.jobs.iter().filter(|j|j.state.pending()).filter_map(|j|store::destination_key(&j.ticket.save_dir,&j.ticket.file_name).ok()).collect();
        for t in &mut tickets {
            // Always generate identifiers on the trusted side.
            t.id=new_id();t.time=now();
            store::web(&t.page_url)?;store::web(&t.media_url)?;
            if t.file_name!=store::clean_name(&t.file_name)||t.file_name.is_empty(){bail!("文件名含有非法字符或为空")}
            let key=store::destination_key(&t.save_dir,&t.file_name)?;
            if !destinations.insert(key){bail!("已有同名任务，请更改文件名")}
            if Path::new(&t.save_dir).join(format!("{}.mp4",t.file_name)).exists()&&!t.replace {bail!("目标文件已存在，请先确认覆盖")}
        }
        let save_dir=tickets.last().unwrap().save_dir.clone();
        let mut config=i.config.clone();config.downloader.save_dir=save_dir;
        self.store.write("config.json",&config)?;i.config=config;
        i.jobs.extend(tickets.into_iter().map(Job::waiting));self.persist(&mut i);drop(i);self.pump();Ok(())
    }
    fn index(i:&Inner,id:&str)->Result<usize>{i.jobs.iter().position(|j|j.ticket.id==id).ok_or_else(||anyhow!("找不到该任务"))}
    pub fn hold(self:&Arc<Self>,id:&str)->Result<()>{
        let mut i=self.inner.lock().unwrap();let ix=Self::index(&i,id)?;
        i.jobs[ix].state=match i.jobs[ix].state{Phase::Waiting=>Phase::Held,Phase::Held=>Phase::Waiting,_=>bail!("只有等待任务可以暂停或继续")};
        self.persist(&mut i);drop(i);self.pump();Ok(())
    }
    pub fn reorder(self:&Arc<Self>,id:&str,movement:i32)->Result<()>{
        let mut i=self.inner.lock().unwrap();let ix=Self::index(&i,id)?;
        if i.jobs[ix].state!=Phase::Waiting{bail!("只有等待任务可以调整顺序")}
        let waiting=i.jobs.iter().enumerate().filter(|(_,j)|j.state==Phase::Waiting).map(|(n,_)|n).collect::<Vec<_>>();
        let pos=waiting.iter().position(|n|*n==ix).unwrap();
        let dest=waiting[(pos as i64+movement as i64).clamp(0,waiting.len() as i64-1) as usize];
        let job=i.jobs.remove(ix);i.jobs.insert(dest,job);self.persist(&mut i);drop(i);self.pump();Ok(())
    }
    pub fn cancel(self:&Arc<Self>,id:&str)->Result<()>{
        let mut i=self.inner.lock().unwrap();let ix=Self::index(&i,id)?;
        if !i.jobs[ix].state.pending(){bail!("任务已经结束")}
        if i.jobs[ix].state==Phase::Active {
            i.jobs[ix].stopping=true;
            if let Some(t)=i.tokens.get(id){t.cancel();}
        }else{
            resume::clear(&i.jobs[ix].ticket)?;
            i.jobs[ix].progress=Progress::default();
            i.jobs[ix].state=Phase::Cancelled;
            if i.pause == Some(PauseReason::Recovery) && !i.jobs.iter().any(|j| j.state.pending()) {
                i.pause = None;
            }
            let job=i.jobs[ix].clone();self.record(&mut i,&job);self.persist(&mut i);
        }
        drop(i);self.pump();Ok(())
    }
    pub fn retry(self:&Arc<Self>,id:&str)->Result<()>{
        let mut i=self.inner.lock().unwrap();let ix=Self::index(&i,id)?;
        if !matches!(i.jobs[ix].state,Phase::Failed|Phase::Cancelled){bail!("只可重试失败或取消的任务")}
        let key=store::destination_key(&i.jobs[ix].ticket.save_dir,&i.jobs[ix].ticket.file_name)?;
        if i.jobs.iter().any(|j|j.state.pending()&&store::destination_key(&j.ticket.save_dir,&j.ticket.file_name).ok().as_ref()==Some(&key)){bail!("队列中已有同名任务")}
        let mut j=i.jobs.remove(ix);j.state=Phase::Waiting;j.error.clear();j.output_file.clear();j.stopping=false;j.ticket.replace=false;
        i.jobs.push(j);self.persist(&mut i);drop(i);self.pump();Ok(())
    }
    pub fn retry_failed(self:&Arc<Self>)->Result<()> {
        let ids=self.inner.lock().unwrap().jobs.iter().filter(|j|j.state==Phase::Failed).map(|j|j.ticket.id.clone()).collect::<Vec<_>>();
        for id in ids{self.retry(&id)?}
        Ok(())
    }
    pub fn remove(&self,id:&str)->Result<()>{
        let mut i=self.inner.lock().unwrap();let ix=Self::index(&i,id)?;
        if i.jobs[ix].state.pending(){bail!("请先取消任务")}
        if i.jobs[ix].state==Phase::Failed {resume::clear(&i.jobs[ix].ticket)?;}
        i.jobs.remove(ix);self.persist(&mut i);Ok(())
    }
    pub fn clear_done(&self){self.inner.lock().unwrap().jobs.retain(|j|j.state!=Phase::Done);}
    pub fn remove_history(&self,index:usize)->Result<()> {
        let mut i=self.inner.lock().unwrap();
        if index>=i.history.len(){bail!("历史记录不存在")}
        let mut h=i.history.clone();h.remove(index);self.store.write("history.json",&h)?;i.history=h;Ok(())
    }
    pub fn clear_history(&self)->Result<()>{
        let mut i=self.inner.lock().unwrap();self.store.write("history.json",&Vec::<HistoryEntry>::new())?;i.history.clear();Ok(())
    }
    pub fn openable_path(&self,s:&str)->Result<PathBuf>{
        let p=PathBuf::from(s);
        if p==self.store.dir && p.is_dir(){return Ok(p)}
        let i=self.inner.lock().unwrap();
        if i.jobs.iter().any(|j|j.ticket.save_dir==s&&p.is_dir()||j.output_file==s&&p.is_file()) ||
           i.history.iter().any(|h|h.ticket.save_dir==s&&p.is_dir()||h.output_file==s&&p.is_file()) {
            return Ok(p)
        }
        bail!("文件或目录不存在")
    }
    pub fn begin_shutdown(&self) {
        let mut i=self.inner.lock().unwrap();
        i.closing=true;
        self.persist(&mut i);
        for token in i.tokens.values(){token.cancel();}
    }
    pub async fn shutdown(&self){
        self.begin_shutdown();
        loop {if self.inner.lock().unwrap().tokens.is_empty(){break}tokio::time::sleep(Duration::from_millis(100)).await}
        let mut i=self.inner.lock().unwrap();self.persist(&mut i);
    }
    pub fn pump(self:&Arc<Self>){
        let mut i=self.inner.lock().unwrap();
        if i.closing||i.pause.is_some(){return}
        while i.tokens.len()<i.config.downloader.max_concurrent {
            let Some(ix)=i.jobs.iter().position(|j|j.state==Phase::Waiting)else{break};
            let cfg=i.config.downloader.clone();let job=&mut i.jobs[ix];
            job.state=Phase::Active;job.progress.stage="准备中".into();
            let ticket=job.ticket.clone();let id=ticket.id.clone();let token=CancellationToken::new();
            i.tokens.insert(id.clone(),token.clone());self.store.log(&format!("启动任务 {id}"));
            let this=Arc::clone(self);
            tokio::spawn(async move{
                let tracker=Arc::clone(&this);let tracker_id=id.clone();
                let sink:ProgressSink=Arc::new(move|p|{let mut i=tracker.inner.lock().unwrap();if let Some(j)=i.jobs.iter_mut().find(|j|j.ticket.id==tracker_id&&j.state==Phase::Active){
                    if matches!(p.stage.as_str(),"读取清单"|"校验缓存") && j.progress.parts>0 {
                        j.progress.stage=p.stage;
                    }else{j.progress=p;}
                }});
                let result=this.engine.download(&ticket,&cfg,token.clone(),sink).await;
                this.finish(&id,result,token.is_cancelled());
            });
        }
        self.persist(&mut i);
    }
    fn finish(self:&Arc<Self>,id:&str,result:Result<PathBuf>,cancelled:bool){
        let mut i=self.inner.lock().unwrap();
        i.tokens.remove(id);
        let closing=i.closing;let mut open_folder=None;
        if let Ok(ix)=Self::index(&i,id) {
            let j=&mut i.jobs[ix];let requested=j.stopping;j.stopping=false;j.progress.speed=0.0;
            match result {
                Ok(p)=>{j.state=Phase::Done;j.progress.percent=100.0;j.progress.stage="已完成".into();j.output_file=p.to_string_lossy().into_owned();}
                Err(e)=>{
                    if requested || (cancelled && !closing) {
                        if resume::clear(&j.ticket).is_ok(){
                            j.state=Phase::Cancelled;j.error.clear();j.progress=Progress::default();
                        }else{j.state=Phase::Failed;j.error="缓存清理失败，请检查保存目录".into();}
                    }
                    else if closing {j.state=Phase::Waiting;j.ticket.replace=false;j.error.clear();}
                    else {j.state=Phase::Failed;j.error=store::mask(&e.to_string());}
                }
            }
            let record=j.clone();
            if !record.state.pending() {self.record(&mut i,&record);}
            if record.state==Phase::Done&&i.config.downloader.auto_open_folder {open_folder=Some(record.ticket.save_dir);}
        }
        self.persist(&mut i);drop(i);
        if let Some(folder)=open_folder{
            // Opens only a local save directory chosen by the user; failure is nonfatal.
            #[cfg(windows)]{let _=std::process::Command::new("explorer.exe").arg(folder).spawn();}
            #[cfg(target_os="macos")]{let _=std::process::Command::new("open").arg(folder).spawn();}
            #[cfg(all(unix,not(target_os="macos")))]{let _=std::process::Command::new("xdg-open").arg(folder).spawn();}
        }
        self.pump();
    }
}
