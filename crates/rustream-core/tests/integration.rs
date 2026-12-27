use anyhow::{anyhow,Result};
use rustream_core::{App,Config,Ticket,Phase,ApiConfig,DownloadConfig};
use rustream_core::{hls::{NativeEngine,DownloadEngine,ProgressSink},mux::FfmpegMuxer,parser,store::Store};
use std::{collections::HashMap,path::Path,sync::{Arc,atomic::{AtomicUsize,Ordering}},time::Duration};
use tokio::{net::{TcpListener,TcpStream},io::{AsyncReadExt,AsyncWriteExt}};
use tokio_util::sync::CancellationToken;
use aes::Aes128;
use cbc::cipher::{KeyIvInit,BlockEncryptMut,block_padding::Pkcs7};

struct Server{url:String,task:tokio::task::JoinHandle<()>,requests:Arc<AtomicUsize>}
impl Drop for Server{fn drop(&mut self){self.task.abort();}}
async fn serve(files:Arc<HashMap<String,Vec<u8>>>)->Server{
    let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url=format!("http://{}",listener.local_addr().unwrap());
    let requests=Arc::new(AtomicUsize::new(0));let reqs=requests.clone();
    let task=tokio::spawn(async move{
        while let Ok((socket,_))=listener.accept().await{
            let files=files.clone();let reqs=reqs.clone();
            tokio::spawn(async move{let _=respond(socket,&files,&reqs).await;});
        }
    });
    Server{url,task,requests}
}
async fn respond(mut sock:TcpStream,files:&HashMap<String,Vec<u8>>,requests:&AtomicUsize)->Result<()>{
    let mut buf=Vec::new();let mut tmp=[0;2048];let end;
    loop {let n=sock.read(&mut tmp).await?;if n==0{ return Ok(()) }buf.extend_from_slice(&tmp[..n]);if let Some(i)=buf.windows(4).position(|w|w==b"\r\n\r\n"){end=i+4;break}if buf.len()>65536{return Ok(())}}
    let header=String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines=header.lines();let first=lines.next().unwrap_or("");let mut fields=first.split_whitespace();
    let method=fields.next().unwrap_or("");let requested=fields.next().unwrap_or("");
    let path=requested.split('?').next().unwrap_or("").trim_start_matches('/');
    let mut range=None;let mut content_length=0;
    for line in lines {if let Some((k,v))=line.split_once(':'){if k.eq_ignore_ascii_case("Range"){range=v.trim().strip_prefix("bytes=").and_then(|x|x.split_once('-')).and_then(|(s,e)|Some((s.parse::<usize>().ok()?,e.parse::<usize>().ok()?)));}if k.eq_ignore_ascii_case("Content-Length"){content_length=v.trim().parse().unwrap_or(0)}}}
    while buf.len()<end+content_length{let n=sock.read(&mut tmp).await?;if n==0{break}buf.extend_from_slice(&tmp[..n]);}
    if path=="api" {
        assert!(["GET","POST"].contains(&method));
        let body=br#"{"code":200,"data":[{"name":"local","url":"http://127.0.0.1/sample.m3u8","duration":125}]}"#;
        sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).as_bytes()).await?;
        sock.write_all(body).await?;return Ok(())
    }
    let mut file=path;
    if path=="slow.m3u8"{tokio::time::sleep(Duration::from_secs(1)).await;file="sample.m3u8";}
    if path.ends_with(".ts")||path.ends_with(".m4s"){tokio::time::sleep(Duration::from_millis(70)).await;requests.fetch_add(1,Ordering::Relaxed);}
    let Some(body)=files.get(file)else{sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;return Ok(())};
    let (status,body,extra)=if let Some((start,end))=range {
        if end>=body.len()||start>end{return Ok(())}
        ("206 Partial Content",&body[start..=end],format!("Content-Range: bytes {start}-{end}/{}\r\n",body.len()))
    }else{("200 OK",body.as_slice(),String::new())};
    sock.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",body.len()).as_bytes()).await?;
    sock.write_all(body).await?;Ok(())
}
fn ffmpeg()->String{std::env::var("RUSTREAM_FFMPEG").unwrap_or_else(|_|"ffmpeg".into())}
fn fixture(dir:&Path,name:&str,format:&str)->Result<()>{
    let mut cmd=std::process::Command::new(ffmpeg());
    cmd.current_dir(dir).args(["-hide_banner","-loglevel","error","-y","-f","lavfi","-i","testsrc2=size=160x90:rate=10","-t","3","-an","-c:v","libx264","-pix_fmt","yuv420p","-g","10","-sc_threshold","0","-f","hls","-hls_time","1","-hls_list_size","0","-hls_segment_type",format]);
    if format=="fmp4"{cmd.args(["-hls_fmp4_init_filename","init.mp4"]);}
    cmd.arg(format!("{name}.m3u8"));
    let out=cmd.output()?;
    if !out.status.success(){return Err(anyhow!("fixture generation failed: {}",String::from_utf8_lossy(&out.stderr)))} Ok(())
}
fn files(dir:&Path)->HashMap<String,Vec<u8>>{std::fs::read_dir(dir).unwrap().map(|e|{let e=e.unwrap();(e.file_name().to_string_lossy().into_owned(),std::fs::read(e.path()).unwrap())}).collect()}
fn ticket(dir:&Path,name:&str,url:String,replace:bool)->Ticket{
    Ticket{id:rustream_core::model::new_id(),page_url:url.clone(),media_url:url,file_name:name.into(),line_name:"本地测试".into(),save_dir:dir.to_string_lossy().into_owned(),replace,time:rustream_core::model::now()}
}
async fn wait_for<F:Fn()->bool>(f:F){
    for _ in 0..400 {if f(){return}tokio::time::sleep(Duration::from_millis(50)).await}
    panic!("queue timed out")
}
fn make_encrypted_and_ranged(map:&mut HashMap<String,Vec<u8>>){
    let key=[0x47;16];let mut all=Vec::new();let mut encrypted="#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n".to_owned();
    let mut ranged="#EXTM3U\n#EXT-X-VERSION:4\n#EXT-X-TARGETDURATION:1\n".to_owned();
    let mut names=map.keys().filter(|x|x.starts_with("sample")&&x.ends_with(".ts")).cloned().collect::<Vec<_>>();names.sort();
    assert_eq!(names.len(),3);
    for (i,n) in names.iter().enumerate(){
        let body=map[n].clone();let crypt=cbc::Encryptor::<Aes128>::new((&key).into(),(&(i as u128).to_be_bytes()).into()).encrypt_padded_vec_mut::<Pkcs7>(&body);
        map.insert(format!("cipher{i}.ts"),crypt);encrypted+=&format!("#EXTINF:1,\ncipher{i}.ts\n");
        ranged+=&format!("#EXTINF:1,\n#EXT-X-BYTERANGE:{}@{}\nrange.ts\n",body.len(),all.len());all.extend(body);
    }
    encrypted+="#EXT-X-ENDLIST\n";ranged+="#EXT-X-ENDLIST\n";
    map.insert("key.bin".into(),key.to_vec());map.insert("encrypted.m3u8".into(),encrypted.into_bytes());map.insert("range.m3u8".into(),ranged.into_bytes());map.insert("range.ts".into(),all);
}
#[tokio::test]
async fn parse_three_methods_and_restore_queue(){
    let server=serve(Arc::new(HashMap::new())).await;
    for method in ["GET","POST_FORM","POST_JSON"] {
        let api=ApiConfig{endpoint:format!("{}/api",server.url),method:method.into(),..Default::default()};
        let lines=parser::fetch(&api,"https://example.test/lecture").await.unwrap();
        assert_eq!(lines[0].duration,"02:05");
    }
    let dir=tempfile::tempdir().unwrap();let data=dir.path().join("data");let app=App::new(data.clone()).unwrap();
    app.set_paused(true);
    app.submit(vec![ticket(dir.path(),"一",format!("{}/unused.m3u8",server.url),false),ticket(dir.path(),"二",format!("{}/unused.m3u8",server.url),false),ticket(dir.path(),"三",format!("{}/unused.m3u8",server.url),false)]).unwrap();
    let s=app.snapshot();let first=s.jobs[0].ticket.id.clone();let second=s.jobs[1].ticket.id.clone();let third=s.jobs[2].ticket.id.clone();
    app.reorder(&third,-99).unwrap();app.hold(&first).unwrap();
    let reopened=App::new(data).unwrap();let s=reopened.snapshot();assert!(s.paused);assert_eq!(s.jobs[0].ticket.id,third);assert_eq!(s.jobs[1].state,Phase::Held);assert_eq!(s.jobs[2].ticket.id,second);
    app.cancel(&third).unwrap();app.retry(&third).unwrap();assert_eq!(app.snapshot().jobs[2].ticket.id,third);
    assert_eq!(app.snapshot().history[0].status,Phase::Cancelled);
}
#[tokio::test]
#[ignore = "Requires FFmpeg with libx264; run with --include-ignored for real loopback tests"]
async fn native_hls_real_media_and_queue(){
    let fixture_dir=tempfile::tempdir().unwrap();
    fixture(fixture_dir.path(),"sample","mpegts").unwrap();
    fixture(fixture_dir.path(),"fragment","fmp4").unwrap();
    let mut map=files(fixture_dir.path());make_encrypted_and_ranged(&mut map);
    map.insert("master.m3u8".into(),b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\nmissing.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2000\nsample.m3u8\n".to_vec());
    let server=serve(Arc::new(map)).await;
    let output=tempfile::tempdir().unwrap();let data=output.path().join("data");
    let store=Store::new(data.clone()).unwrap();
    let cfg=Config{downloader:DownloadConfig{ffmpeg_path:ffmpeg(),max_concurrent:2,threads:8,timeout:5,retries:0,save_dir:output.path().to_string_lossy().into_owned(),..Default::default()},..Default::default()};
    store.write("config.json",&cfg).unwrap();
    let app=App::new(data).unwrap();
    let url=|p:&str|format!("{}/{}",server.url,p);
    app.submit(vec![ticket(output.path(),"取消",url("slow.m3u8"),false),ticket(output.path(),"并行乙",url("sample.m3u8"),false),ticket(output.path(),"并行丙",url("master.m3u8"),false)]).unwrap();
    let s=app.snapshot();assert_eq!(s.jobs.iter().filter(|j|j.state==Phase::Active).count(),2);assert_eq!(s.jobs[2].state,Phase::Waiting);
    tokio::time::sleep(Duration::from_millis(100)).await;
    app.cancel(&s.jobs[0].ticket.id).unwrap();
    wait_for(||app.snapshot().jobs.iter().all(|j|!j.state.pending())).await;
    let s=app.snapshot();assert_eq!(s.jobs[0].state,Phase::Cancelled);for j in &s.jobs[1..]{assert_eq!(j.state,Phase::Done,"{}",j.error);assert!(std::fs::metadata(&j.output_file).unwrap().len()>1000);assert_eq!(j.progress.percent,100.0);assert!(j.progress.parts>=3);}
    assert!(server.requests.load(Ordering::Relaxed)>=6);
    // Existing output is protected when the replacement request fails.
    let old=output.path().join("保留.mp4");std::fs::write(&old,b"existing").unwrap();
    app.submit(vec![ticket(output.path(),"保留",url("missing.m3u8"),true)]).unwrap();
    wait_for(||app.snapshot().jobs.last().is_some_and(|j|!j.state.pending())).await;
    assert_eq!(std::fs::read(&old).unwrap(),b"existing");assert_eq!(app.snapshot().jobs.last().unwrap().state,Phase::Failed);
    // Queue pause only stops dispatch, active work runs to completion.
    app.submit(vec![ticket(output.path(),"第一",url("slow.m3u8"),false),ticket(output.path(),"第二",url("slow.m3u8"),false),ticket(output.path(),"第三",url("slow.m3u8"),false)]).unwrap();
    app.set_paused(true);
    wait_for(||app.snapshot().jobs.iter().all(|j|j.state!=Phase::Active)).await;
    assert_eq!(app.snapshot().jobs.last().unwrap().state,Phase::Waiting);
    app.set_paused(false);wait_for(||app.snapshot().jobs.iter().all(|j|!j.state.pending())).await;
    assert_eq!(app.snapshot().jobs.last().unwrap().state,Phase::Done);
    let native=NativeEngine::new(Arc::new(FfmpegMuxer));
    let sink:ProgressSink=Arc::new(|_|{});
    for (name,list) in [("fmp4","fragment.m3u8"),("aes","encrypted.m3u8"),("range","range.m3u8")] {
        let p=native.download(&ticket(output.path(),name,url(list),false),&cfg.downloader,CancellationToken::new(),sink.clone()).await.unwrap_or_else(|e|panic!("{name}: {e}"));
        assert!(std::fs::metadata(p).unwrap().len()>1000);
    }
    // Replacing successfully keeps the complete new file, and no-clobber rejects accidental reuse.
    native.download(&ticket(output.path(),"保留",url("sample.m3u8"),true),&cfg.downloader,CancellationToken::new(),sink.clone()).await.unwrap();
    assert!(std::fs::metadata(&old).unwrap().len()>1000);
    assert!(native.download(&ticket(output.path(),"保留",url("sample.m3u8"),false),&cfg.downloader,CancellationToken::new(),sink).await.is_err());
    assert!(!std::fs::read_dir(output.path()).unwrap().any(|e|e.unwrap().file_name().to_string_lossy().starts_with(".rustream-")));
}

#[tokio::test]
async fn empty_queue_restart_dispatches_the_first_job() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let app = App::new(data.clone()).unwrap();
    assert!(!app.snapshot().paused);
    app.shutdown().await;
    drop(app);

    let reopened = App::new(data).unwrap();
    let server = serve(Arc::new(HashMap::new())).await;
    reopened.submit(vec![ticket(dir.path(), "new", format!("{}/slow.m3u8", server.url), false)]).unwrap();
    let state = reopened.snapshot();
    assert!(!state.paused);
    assert_eq!(state.jobs[0].state, Phase::Active);
    reopened.shutdown().await;
}

#[tokio::test]
async fn legacy_empty_queue_ignores_shutdown_pause() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("queue.json"), r#"{"jobs":[],"paused":true}"#).unwrap();
    let app = App::new(dir.path().to_owned()).unwrap();
    assert!(!app.snapshot().paused);
}

#[tokio::test]
async fn explicit_pause_survives_restart_until_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let app = App::new(data.clone()).unwrap();
    app.set_paused(true);
    app.shutdown().await;
    drop(app);

    let app = App::new(data).unwrap();
    let server = serve(Arc::new(HashMap::new())).await;
    app.submit(vec![ticket(dir.path(), "manual", format!("{}/slow.m3u8", server.url), false)]).unwrap();
    assert!(app.snapshot().paused);
    assert_eq!(app.snapshot().jobs[0].state, Phase::Waiting);
    app.set_paused(false);
    assert_eq!(app.snapshot().jobs[0].state, Phase::Active);
    app.shutdown().await;
}

#[tokio::test]
async fn recovery_pause_ends_when_last_restored_job_is_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let app = App::new(data.clone()).unwrap();
    let server = serve(Arc::new(HashMap::new())).await;
    app.submit(vec![ticket(dir.path(), "restored", format!("{}/slow.m3u8", server.url), false)]).unwrap();
    app.shutdown().await;
    drop(app);

    let app = App::new(data).unwrap();
    let restored = app.snapshot();
    assert!(restored.paused);
    assert_eq!(restored.jobs[0].state, Phase::Waiting);
    app.cancel(&restored.jobs[0].ticket.id).unwrap();
    assert!(!app.snapshot().paused);
}
