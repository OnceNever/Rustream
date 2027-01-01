use anyhow::{anyhow,Result};
use rustream_core::{App,Config,Ticket,Phase,ApiConfig,DownloadConfig};
use rustream_core::{hls::{NativeEngine,DownloadEngine,ProgressSink},mux::FfmpegMuxer,parser,store::Store};
use std::{collections::HashMap,path::Path,sync::{Arc,atomic::{AtomicUsize,Ordering}},time::Duration};
use tokio::{net::{TcpListener,TcpStream},io::{AsyncReadExt,AsyncWriteExt}};
use tokio_util::sync::CancellationToken;
use aes::Aes128;
use cbc::cipher::{KeyIvInit,BlockEncryptMut,block_padding::Pkcs7};

type Hits=Arc<std::sync::Mutex<Vec<(String,Option<(usize,usize)>)>>>;
struct Server{hits:Hits,hold:Arc<AtomicUsize>,url:String,task:tokio::task::JoinHandle<()>,requests:Arc<AtomicUsize>}
impl Drop for Server{fn drop(&mut self){self.task.abort();}}
async fn serve(files:Arc<HashMap<String,Vec<u8>>>)->Server{
    let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url=format!("http://{}",listener.local_addr().unwrap());
    let requests=Arc::new(AtomicUsize::new(0));let reqs=requests.clone();
    let hits=Hits::default();
    let seen=hits.clone();
    let hold=Arc::new(AtomicUsize::new(usize::MAX));
    let gate=hold.clone();
    let task=tokio::spawn(async move{
        while let Ok((socket,_))=listener.accept().await{
            let hits=seen.clone();let gate=gate.clone();let files=files.clone();let reqs=reqs.clone();
            tokio::spawn(async move{let _=respond(socket,&files,&reqs,hits,gate).await;});
        }
    });
    Server{url,task,requests,hits,hold}
}
async fn respond(mut sock:TcpStream,files:&HashMap<String,Vec<u8>>,requests:&AtomicUsize,hits:Hits,gate:Arc<AtomicUsize>)->Result<()>{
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
    if !path.ends_with(".m3u8") && !path.ends_with(".bin") {
        let n={let mut seen=hits.lock().unwrap();seen.push((path.to_owned(),range));seen.len()};
        if n>gate.load(Ordering::SeqCst){tokio::time::sleep(Duration::from_secs(30)).await;}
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

// Run inside a fresh process to ensure no in-memory state can carry progress.
#[tokio::test]
async fn resume_worker() {
    let Some(root) = std::env::var_os("RUSTREAM_TEST_ROOT") else {
        return;
    };
    let dir = Path::new(&root);
    let data = dir.join("data");
    let mode = std::env::var("RUSTREAM_TEST_MODE").unwrap();
    if mode == "start" || mode == "crash" {
        let cfg = Config {
            downloader: DownloadConfig {
                threads: 1,
                retries: 0,
                ffmpeg_path: ffmpeg(),
                ..Default::default()
            },
            ..Default::default()
        };
        Store::new(data.clone())
            .unwrap()
            .write("config.json", &cfg)
            .unwrap();
        let app = App::new(data).unwrap();
        app.submit(vec![ticket(
            dir,
            "result",
            std::env::var("RUSTREAM_TEST_URL").unwrap(),
            false,
        )])
        .unwrap();
        wait_for(|| app.snapshot().jobs[0].progress.parts == 2).await;
        if mode == "crash" {
            std::process::exit(0)
        }
        app.shutdown().await;
    } else {
        let app = App::new(data).unwrap();
        let s = app.snapshot();
        assert!(s.paused);
        if mode != "after_crash" {
            assert_eq!(s.jobs[0].progress.parts, 2);
        }
        app.set_paused(false);
        wait_for(|| !app.snapshot().jobs[0].state.pending()).await;
        let job = &app.snapshot().jobs[0];
        assert_eq!(job.state, Phase::Done, "{}", job.error);
        assert_eq!(job.progress.reused, if mode == "repair" { 1 } else { 2 });
        assert_eq!(job.progress.damaged, usize::from(mode == "repair"));
        app.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Requires FFmpeg"]
async fn separate_process_resume_verifies_http_requests() {
    let fixtures = tempfile::tempdir().unwrap();
    fixture(fixtures.path(), "sample", "mpegts").unwrap();
    fixture(fixtures.path(), "fragment", "fmp4").unwrap();
    let mut map = files(fixtures.path());
    make_encrypted_and_ranged(&mut map);
    let server = serve(Arc::new(map)).await;
    for (name, mode) in [
        ("sample", "resume"),
        ("fragment", "resume"),
        ("encrypted", "resume"),
        ("range", "resume"),
        ("sample", "repair"),
        ("sample", "after_crash"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let worker = |stage: &str| {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "resume_worker", "--nocapture"])
                .env("RUSTREAM_TEST_ROOT", tmp.path())
                .env("RUSTREAM_TEST_MODE", stage)
                .env("RUSTREAM_TEST_URL", format!("{}/{name}.m3u8", server.url))
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        };
        server.hits.lock().unwrap().clear();
        server.hold.store(2, Ordering::SeqCst);
        worker(if mode == "after_crash" {
            "crash"
        } else {
            "start"
        });
        let first = std::mem::take(&mut *server.hits.lock().unwrap());
        assert_eq!(first.len(), 3);
        if mode == "repair" {
            let cache = std::fs::read_dir(tmp.path())
                .unwrap()
                .flatten()
                .find(|e| e.file_name().to_string_lossy().starts_with(".rustream-"))
                .unwrap()
                .path()
                .join("video");
            let file = std::fs::read_dir(&cache)
                .unwrap()
                .flatten()
                .find(|e| e.file_name().to_string_lossy().starts_with("seg-000000-"))
                .unwrap()
                .path();
            let mut content = std::fs::read(&file).unwrap();
            content[0] ^= 1;
            std::fs::write(file, content).unwrap();
            std::fs::write(cache.join("seg-000002.ts.part"), b"incomplete").unwrap();
        }
        server.hold.store(usize::MAX, Ordering::SeqCst);
        worker(mode);
        let second = server.hits.lock().unwrap().clone();
        println!(
            "{name}/{mode} committed {:?}, after restart {:?}",
            &first[..2],
            second
        );
        assert_eq!(
            second.len(),
            if name == "fragment" || mode == "repair" {
                2
            } else {
                1
            }
        );
        assert!(!second.contains(&first[1]));
        assert_eq!(second.contains(&first[0]), mode == "repair");
        assert!(second.contains(&first[2]));
        assert!(!std::fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(".rustream-")));
        let output = std::process::Command::new(ffmpeg())
            .args(["-v", "error", "-xerror", "-i"])
            .arg(tmp.path().join("result.mp4"))
            .args(["-f", "null", "-"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test]
#[ignore = "Requires FFmpeg"]
async fn failed_mux_survives_restart_and_reuses_every_part() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path(), "sample", "mpegts").unwrap();
    let server = serve(Arc::new(files(tmp.path()))).await;
    let data = tmp.path().join("data");
    let app = App::new(data.clone()).unwrap();
    let mut cfg = app.snapshot().config;
    cfg.downloader.ffmpeg_path = "missing-rustream-test-ffmpeg.exe".into();
    cfg.downloader.save_dir = tmp.path().to_string_lossy().into_owned();
    app.save_config(cfg.clone()).unwrap();
    app.submit(vec![ticket(
        tmp.path(),
        "result",
        format!("{}/sample.m3u8", server.url),
        false,
    )])
    .unwrap();
    wait_for(|| app.snapshot().jobs[0].state == Phase::Failed).await;
    app.shutdown().await;
    drop(app);
    let app = App::new(data).unwrap();
    cfg.downloader.ffmpeg_path = ffmpeg();
    app.save_config(cfg).unwrap();
    server.hits.lock().unwrap().clear();
    app.retry_failed().unwrap();
    wait_for(|| !app.snapshot().jobs[0].state.pending()).await;
    let j = &app.snapshot().jobs[0];
    assert_eq!(j.state, Phase::Done, "{}", j.error);
    assert_eq!(j.progress.reused, 3);
    assert!(server.hits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn multiple_restarts_and_manifest_change_preserve_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let mut media = HashMap::new();
    let mut list = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:1\n");
    for i in 0..100 {
        let path = format!("p{i}.ts");
        list += &format!("#EXTINF:1,\n{path}\n");
        media.insert(path, vec![i; 32]);
    }
    list += "#EXT-X-ENDLIST\n";
    media.insert(
        "changed.m3u8".into(),
        list.replace("p0.ts", "p1.ts").into_bytes(),
    );
    media.insert("sample.m3u8".into(), list.into_bytes());
    let server = serve(Arc::new(media)).await;
    let cfg = Config {
        downloader: DownloadConfig {
            threads: 8,
            retries: 0,
            ffmpeg_path: "missing-rustream-test.exe".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let store = Store::new(data.clone()).unwrap();
    store.write("config.json", &cfg).unwrap();
    let mut committed = Vec::<usize>::new();
    for goal in [40, 70, 90, 100] {
        let completed = committed.len();
        server.hits.lock().unwrap().clear();
        server.hold.store(goal - completed, Ordering::SeqCst);
        let app = App::new(data.clone()).unwrap();
        if completed == 0 {
            app.submit(vec![ticket(
                tmp.path(),
                "progress",
                format!("{}/sample.m3u8", server.url),
                false,
            )])
            .unwrap();
        } else {
            assert_eq!(app.snapshot().jobs[0].progress.parts, completed);
            app.set_paused(false);
        }
        wait_for(|| app.snapshot().jobs[0].progress.parts == goal).await;
        if goal == 100 {
            wait_for(|| app.snapshot().jobs[0].state == Phase::Failed).await;
        }
        app.shutdown().await;
        let s = app.snapshot();
        assert_eq!(s.jobs[0].progress.reused, completed);
        let hits = server.hits.lock().unwrap();
        for n in &committed {
            assert!(!hits.contains(&(format!("p{n}.ts"), None)));
        }
        println!("100 parts: {completed} reused, {goal} complete, 0 repeated");
        let dir = tmp
            .path()
            .join(format!(".rustream-{}/video", s.jobs[0].ticket.id));
        committed = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                if !name.ends_with(".ts") {
                    return None;
                }
                name.strip_prefix("seg-")?.split('-').next()?.parse().ok()
            })
            .collect();
        assert_eq!(committed.len(), goal);
    }
    let mut queue: serde_json::Value = store.read("queue.json").unwrap();
    queue["jobs"][0]["ticket"]["mediaUrl"] = format!("{}/changed.m3u8", server.url).into();
    store.write("queue.json", &queue).unwrap();
    let app = App::new(data).unwrap();
    server.hits.lock().unwrap().clear();
    app.retry_failed().unwrap();
    wait_for(|| app.snapshot().jobs[0].state == Phase::Failed).await;
    let j = &app.snapshot().jobs[0];
    assert!(j.error.contains("清单已变化"), "{}", j.error);
    assert!(server.hits.lock().unwrap().is_empty());
    let dir = tmp.path().join(format!(".rustream-{}", j.ticket.id));
    assert!(dir.exists());
    app.remove(&j.ticket.id).unwrap();
    assert!(!dir.exists());
}

#[tokio::test]
async fn parallel_shutdown_then_cancel_cleans_only_selected_job() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let server = serve(Arc::new(HashMap::from([
        (
            "sample.m3u8".into(),
            b"#EXTM3U\n#EXTINF:1,\nx.ts\n#EXTINF:1,\ny.ts\n#EXT-X-ENDLIST\n".to_vec(),
        ),
        ("x.ts".into(), vec![1; 64]),
        ("y.ts".into(), vec![2; 64]),
    ])))
    .await;
    let cfg = Config {
        downloader: DownloadConfig {
            threads: 2,
            max_concurrent: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    Store::new(data.clone())
        .unwrap()
        .write("config.json", &cfg)
        .unwrap();
    let app = App::new(data.clone()).unwrap();
    server.hold.store(2, Ordering::SeqCst);
    app.submit(
        ["one", "two"]
            .iter()
            .map(|n| ticket(tmp.path(), n, format!("{}/sample.m3u8", server.url), false))
            .collect(),
    )
    .unwrap();
    wait_for(|| app.snapshot().jobs.iter().all(|j| j.progress.parts == 1)).await;
    app.shutdown().await;
    let app = App::new(data).unwrap();
    let s = app.snapshot();
    let cache = |i: usize| {
        tmp.path()
            .join(format!(".rustream-{}", s.jobs[i].ticket.id))
    };
    app.cancel(&s.jobs[0].ticket.id).unwrap();
    assert!(!cache(0).exists() && cache(1).exists());
    app.cancel(&s.jobs[1].ticket.id).unwrap();
    assert!(!cache(1).exists());
}

#[tokio::test]
#[ignore = "Requires FFmpeg"]
async fn independent_audio_resumes_after_complete_video() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path(), "sample", "mpegts").unwrap();
    let audio = std::process::Command::new(ffmpeg())
        .current_dir(tmp.path())
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000:cl=stereo",
            "-t",
            "3",
            "-c:a",
            "aac",
            "-f",
            "hls",
            "-hls_time",
            "1",
            "audio.m3u8",
        ])
        .output()
        .unwrap();
    assert!(audio.status.success());
    let mut map = files(tmp.path());
    map.insert("master.m3u8".into(),b"#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"main\",DEFAULT=YES,URI=\"audio.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1000,AUDIO=\"audio\"\nsample.m3u8\n".to_vec());
    let server = serve(Arc::new(map)).await;
    let data = tmp.path().join("data");
    let cfg = Config {
        downloader: DownloadConfig {
            threads: 1,
            ffmpeg_path: ffmpeg(),
            ..Default::default()
        },
        ..Default::default()
    };
    Store::new(data.clone())
        .unwrap()
        .write("config.json", &cfg)
        .unwrap();
    server.hold.store(4, Ordering::SeqCst);
    let app = App::new(data.clone()).unwrap();
    app.submit(vec![ticket(
        tmp.path(),
        "joined",
        format!("{}/master.m3u8", server.url),
        false,
    )])
    .unwrap();
    wait_for(|| app.snapshot().jobs[0].progress.parts == 4).await;
    app.shutdown().await;
    server.hits.lock().unwrap().clear();
    server.hold.store(usize::MAX, Ordering::SeqCst);
    let app = App::new(data).unwrap();
    app.set_paused(false);
    wait_for(|| !app.snapshot().jobs[0].state.pending()).await;
    let j = &app.snapshot().jobs[0];
    assert_eq!(j.state, Phase::Done, "{}", j.error);
    assert_eq!(j.progress.reused, 4);
    assert!(server
        .hits
        .lock()
        .unwrap()
        .iter()
        .all(|(n, _)| n.starts_with("audio") && n != "audio0.ts"));
    let output = std::process::Command::new(ffmpeg())
        .args(["-v", "error", "-xerror", "-i"])
        .arg(&j.output_file)
        .args(["-map", "0:v", "-map", "0:a", "-f", "null", "-"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[tokio::test]
async fn signed_playlist_checks_legacy_and_rejects_wrong_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let mut files = HashMap::new();
    for i in 0..9 {
        files.insert(format!("{i}.ts"), vec![i; 16]);
    }
    for (sign, id) in [("a", 1), ("b", 1), ("c", 1), ("d", 2)] {
        let mut list = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:1\n");
        for i in 0..9 {
            list += &format!("#EXTINF:1,\n{i}.ts?id={id}&sign={sign}\n");
        }
        list += "#EXT-X-ENDLIST\n";
        files.insert(format!("{sign}.m3u8"), list.into_bytes());
    }
    let server = serve(Arc::new(files)).await;
    let mut job = ticket(
        tmp.path(),
        "signed",
        format!("{}/a.m3u8", server.url),
        false,
    );
    let cfg = DownloadConfig {
        threads: 1,
        ffmpeg_path: "missing-test-ffmpeg.exe".into(),
        retries: 0,
        ..Default::default()
    };
    let engine = NativeEngine::new(Arc::new(FfmpegMuxer));
    let sink: ProgressSink = Arc::new(|_| {});
    let dir = tmp.path().join(format!(".rustream-{}", job.id));
    let path = dir.join("resume.json");
    let run = |j: Ticket| {
        let engine = &engine;
        let cfg = &cfg;
        let sink = sink.clone();
        async move {
            engine
                .download(&j, cfg, CancellationToken::new(), sink)
                .await
                .unwrap_err()
                .to_string()
        }
    };
    assert!(run(job.clone()).await.contains("FFmpeg"));
    let mut old: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("layout");
    std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    for sign in ["b", "c"] {
        server.hits.lock().unwrap().clear();
        job.media_url = format!("{}/{sign}.m3u8", server.url);
        assert!(run(job.clone()).await.contains("FFmpeg"));
        assert_eq!(server.hits.lock().unwrap().len(), 5);
    }
    let header = std::fs::read(&path).unwrap();
    server.hits.lock().unwrap().clear();
    job.media_url = format!("{}/d.m3u8", server.url);
    assert!(run(job.clone()).await.contains("清单已变化"));
    assert!(server.hits.lock().unwrap().is_empty());
    let first = std::fs::read_dir(dir.join("video"))
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("seg-000000-"))
        .unwrap();
    let other = first
        .file_name()
        .to_string_lossy()
        .replace("000000-", "000004-");
    let replacement = dir.join("video").join(other);
    let middle = std::fs::read_dir(dir.join("video"))
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("seg-000004-"))
        .unwrap();
    std::fs::remove_file(middle.path()).unwrap();
    std::fs::copy(first.path(), replacement).unwrap();
    job.media_url = format!("{}/a.m3u8", server.url);
    assert!(run(job).await.contains("分片内容不匹配"));
    assert_eq!(header, std::fs::read(&path).unwrap());
}
