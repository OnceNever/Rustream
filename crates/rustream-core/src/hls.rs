use crate::{model::{DownloadConfig,Progress,Ticket},mux::{MediaMuxer,MuxInput},parser::headers,store::{clean_name,web}};
use aes::Aes128;
use anyhow::{anyhow,bail,Context,Result};
use async_trait::async_trait;
use cbc::cipher::{block_padding::Pkcs7,BlockDecryptMut,KeyIvInit};
use futures_util::{stream,StreamExt,TryStreamExt};
use reqwest::{header::{HeaderMap,HeaderValue,CONTENT_RANGE,LOCATION,RANGE},Client,Response,StatusCode};
use std::{collections::{BTreeMap,HashMap},path::{Path,PathBuf},sync::{Arc,Mutex,atomic::{AtomicU64,AtomicUsize,Ordering}},time::{Duration,Instant}};
use tempfile::NamedTempFile;
use crate::resume;
use sha2::{Digest,Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use url::Url;

const PLAYLIST_LIMIT:usize=4*1024*1024;
const RESOURCE_LIMIT:u64=256*1024*1024;
const ENCRYPTED_LIMIT:u64=64*1024*1024;

#[derive(Debug,Clone,PartialEq,Eq,Hash)]
struct ByteRange {start:u64,len:u64}
#[derive(Debug,Clone,PartialEq,Eq,Hash)]
struct Encryption {key_url:Url,iv:[u8;16]}
#[derive(Debug,Clone,PartialEq,Eq,Hash)]
struct Resource {url:Url, range:Option<ByteRange>, encryption:Option<Encryption>}
#[derive(Debug,Clone)]
struct Segment {res:Resource,duration:f64,map:Option<usize>,discontinuity:bool}
#[derive(Debug)]
struct Media {sequence:u64,segments:Vec<Segment>,maps:Vec<Resource>}
#[derive(Debug,Clone)]
struct Variant {url:Url, bandwidth:u64, audio:Option<String>}
#[derive(Debug)]
struct Master {variants:Vec<Variant>,audio:HashMap<String,(Url,bool)>}
enum Playlist {Media(Media),Master(Master)}

fn attributes(line:&str)->BTreeMap<String,String> {
    let mut result=BTreeMap::new();let mut start=0;let mut quoted=false;
    for (i,c) in line.char_indices().chain(std::iter::once((line.len(),','))) {
        if c=='"' {quoted=!quoted}
        if c==','&&!quoted {
            if let Some((k,v))=line[start..i].split_once('='){result.insert(k.trim().to_owned(),v.trim().trim_matches('"').to_owned());}
            start=i+1;
        }
    }
    result
}
fn resolve(base:&Url,s:&str)->Result<Url>{
    let u=base.join(s).map_err(|_|anyhow!("清单包含无效地址"))?;
    web(u.as_str())
}
fn parse_iv(raw:&str)->Result<[u8;16]> {
    let s=raw.strip_prefix("0x").or_else(||raw.strip_prefix("0X")).unwrap_or(raw);
    if s.is_empty()||s.len()>32||!s.chars().all(|c|c.is_ascii_hexdigit()){bail!("AES-128 IV 无效")}
    Ok(u128::from_str_radix(s,16)?.to_be_bytes())
}
fn range_for(text:&str,url:&Url,previous:&mut Option<(Url,ByteRange)>)->Result<ByteRange> {
    let (n,off)=text.split_once('@').map_or((text,None),|(a,b)|(a,Some(b)));
    let len=n.parse::<u64>().map_err(|_|anyhow!("无效的 HLS 字节范围"))?;
    if len==0||len>RESOURCE_LIMIT {bail!("HLS 字节范围超出限制")}
    let start=if let Some(off)=off {off.parse::<u64>()?}else{
        let (prev_url,prev_range)=previous.as_ref().ok_or_else(||anyhow!("HLS 隐式字节范围缺少前置范围"))?;
        if prev_url!=url {bail!("HLS 隐式字节范围资源不一致")}
        prev_range.start.checked_add(prev_range.len).ok_or_else(||anyhow!("字节范围溢出"))?
    };
    start.checked_add(len).ok_or_else(||anyhow!("字节范围溢出"))?;
    let r=ByteRange{start,len};*previous=Some((url.clone(),r.clone()));Ok(r)
}

fn parse_playlist(text:&str,base:&Url)->Result<Playlist>{
    let text=text.trim_start_matches('\u{feff}').trim_start();
    if !text.lines().next().is_some_and(|l|l.trim()=="#EXTM3U"){bail!("不是有效的 HLS M3U8 清单")}
    if text.lines().any(|l|l.trim_start().starts_with("#EXT-X-STREAM-INF:")) {
        let mut out=Master{variants:Vec::new(),audio:HashMap::new()};let mut pending=None;
        for line in text.lines().map(str::trim).filter(|s|!s.is_empty()) {
            if let Some(raw)=line.strip_prefix("#EXT-X-STREAM-INF:"){pending=Some(attributes(raw));}
            else if let Some(raw)=line.strip_prefix("#EXT-X-MEDIA:"){
                let a=attributes(raw);
                if a.get("TYPE").is_some_and(|x|x=="AUDIO"){
                    if let (Some(group),Some(uri))=(a.get("GROUP-ID"),a.get("URI")) {
                        let default=a.get("DEFAULT").is_some_and(|x|x=="YES");
                        let url=resolve(base,uri)?;
                        if !out.audio.contains_key(group)||default&&!out.audio.get(group).is_some_and(|x|x.1) {out.audio.insert(group.clone(),(url,default));}
                    }
                }
            }else if !line.starts_with('#') {
                if let Some(a)=pending.take(){
                    out.variants.push(Variant{url:resolve(base,line)?,bandwidth:a.get("AVERAGE-BANDWIDTH").or_else(||a.get("BANDWIDTH")).and_then(|s|s.parse().ok()).unwrap_or(0),audio:a.get("AUDIO").cloned()});
                }
            }
        }
        if out.variants.is_empty(){bail!("主清单没有可用的普通视频线路")}
        return Ok(Playlist::Master(out))
    }
    let mut out=Media{sequence:0,segments:Vec::new(),maps:Vec::new()};
    let mut sequence=0u64;let mut duration=None;let mut byte_range=None::<String>;let mut previous=None;
    let mut previous_map=None;let mut map=None;let mut key=None::<(Url,Option<[u8;16]>)>;let mut discontinuity=false;let mut end=false;
    for line in text.lines().map(str::trim).filter(|s|!s.is_empty()) {
        if let Some(v)=line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:"){sequence=v.trim().parse()?;}
        else if let Some(v)=line.strip_prefix("#EXTINF:"){
            let d:f64=v.split(',').next().unwrap_or("").parse().map_err(|_|anyhow!("HLS 分片时长无效"))?;
            if !d.is_finite()||d<0.0 {bail!("HLS 分片时长无效")}
            duration=Some(d);
        }
        else if let Some(v)=line.strip_prefix("#EXT-X-BYTERANGE:"){byte_range=Some(v.trim().into());}
        else if let Some(v)=line.strip_prefix("#EXT-X-KEY:"){
            let a=attributes(v);
            match a.get("METHOD").map(String::as_str){
                Some("NONE")=>key=None,
                Some("AES-128")=>{
                    if a.get("KEYFORMAT").is_some_and(|s|s!="identity"){bail!("不支持受 DRM 保护的媒体")}
                    let u=resolve(base,a.get("URI").ok_or_else(||anyhow!("AES-128 缺少密钥地址"))?)?;
                    let iv=a.get("IV").map(|x|parse_iv(x)).transpose()?;
                    key=Some((u,iv));
                }
                _=>bail!("不支持此加密方式（不处理 DRM 或 SAMPLE-AES）"),
            }
        }
        else if let Some(v)=line.strip_prefix("#EXT-X-MAP:"){
            let a=attributes(v);let url=resolve(base,a.get("URI").ok_or_else(||anyhow!("缺少初始化分片地址"))?)?;
            let range=a.get("BYTERANGE").map(|s|range_for(s,&url,&mut previous_map)).transpose()?;
            if range.is_none(){previous_map=None;}
            let encryption=key.as_ref().map(|(u,iv)|->Result<Encryption>{Ok(Encryption{key_url:u.clone(),iv:iv.ok_or_else(||anyhow!("加密的初始化分片需要显式 IV"))?})}).transpose()?;
            let r=Resource{url,range,encryption};
            map=Some(if let Some(i)=out.maps.iter().position(|x|x==&r){i}else{out.maps.push(r);out.maps.len()-1});
        }
        else if line=="#EXT-X-DISCONTINUITY" {discontinuity=true;}
        else if line=="#EXT-X-ENDLIST" {end=true;}
        else if line=="#EXT-X-GAP" {bail!("清单存在缺失分片（EXT-X-GAP），无法生成完整视频")}
        else if !line.starts_with('#'){
            let d=duration.take().ok_or_else(||anyhow!("分片缺少 EXTINF"))?;
            let url=resolve(base,line)?;
            let range=byte_range.take().map(|s|range_for(&s,&url,&mut previous)).transpose()?;
            if range.is_none(){previous=None;}
            let iv=sequence.checked_add(out.segments.len() as u64).ok_or_else(||anyhow!("分片序号溢出"))? as u128;
            let encryption=key.as_ref().map(|(u,explicit)|Encryption{key_url:u.clone(),iv:explicit.unwrap_or(iv.to_be_bytes())});
            out.segments.push(Segment{res:Resource{url,range,encryption},duration:d,map,discontinuity});discontinuity=false;
            if out.segments.len()>100_000 {bail!("分片太多，超过第一版安全限制")}
        }
    }
    if !end {bail!("第一版仅支持已结束的点播清单，不支持持续直播录制")}
    if out.segments.is_empty(){bail!("清单没有媒体分片")}
    out.sequence=sequence;
    Ok(Playlist::Media(out))
}

#[derive(Clone)]
struct Http {client:Client, origin:Url, headers:HeaderMap}
impl Http {
    fn new(origin:Url,cfg:&DownloadConfig)->Result<Self>{
        Ok(Self{origin,headers:headers(&cfg.media_headers)?,client:Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(cfg.timeout.clamp(1,600)))
            .build()?})
    }
    async fn get(&self,url:&Url,range:Option<&ByteRange>,cancel:&CancellationToken)->Result<Response>{
        let mut at=url.clone();
        for _ in 0..=5 {
            let mut h=self.headers.clone();
            // Credentials are scoped to the original URL origin. Across CDNs, only harmless headers survive.
            if at.origin()!=self.origin.origin(){h.retain(|name,_|matches!(name.as_str(),"user-agent"|"referer"|"accept"|"accept-language"));}
            if let Some(r)=range {h.insert(RANGE,HeaderValue::from_str(&format!("bytes={}-{}",r.start,r.start+r.len-1))?);}
            let res=tokio::select!{
                _=cancel.cancelled()=>bail!("已取消"),
                res=self.client.get(at.clone()).headers(h).send()=>res.map_err(|e|if e.is_timeout(){anyhow!("请求超时")}else{anyhow!("媒体网络连接失败")})?,
            };
            if res.status().is_redirection(){
                let location=res.headers().get(LOCATION).and_then(|x|x.to_str().ok()).ok_or_else(||anyhow!("重定向地址无效"))?;
                at=resolve(&at,location)?;
                continue
            }
            if let Some(r)=range {
                if res.status()!=StatusCode::PARTIAL_CONTENT {bail!("服务器没有返回所需的 HTTP 206 字节范围")}
                let val=res.headers().get(CONTENT_RANGE).and_then(|x|x.to_str().ok()).unwrap_or("");
                let prefix=format!("bytes {}-{}/",r.start,r.start+r.len-1);
                if !val.starts_with(&prefix){bail!("服务器字节范围响应不匹配")}
            }else if !res.status().is_success(){bail!("媒体请求 HTTP {}",res.status().as_u16())}
            return Ok(res)
        }
        bail!("媒体重定向次数过多")
    }
    async fn small(&self,url:&Url,limit:usize,cancel:&CancellationToken)->Result<(Url,Vec<u8>)>{
        let res=self.get(url,None,cancel).await?;
        let base=res.url().clone();
        if res.content_length().is_some_and(|n|n>limit as u64){bail!("清单或密钥内容过大")}
        let mut data=Vec::new();let mut chunks=res.bytes_stream();
        loop {
            let item=tokio::select!{_=cancel.cancelled()=>bail!("已取消"),v=chunks.next()=>v};
            let Some(chunk)=item else {break};
            let c=chunk.map_err(|e|if e.is_timeout(){anyhow!("请求超时")}else{anyhow!("媒体内容读取失败")})?;
            if data.len()+c.len()>limit{bail!("清单或密钥内容过大")}
            data.extend_from_slice(&c);
        }
        Ok((base,data))
    }
    async fn playlist(&self,url:&Url,cancel:&CancellationToken)->Result<Playlist>{
        let (base,bytes)=self.small(url,PLAYLIST_LIMIT,cancel).await?;
        parse_playlist(std::str::from_utf8(&bytes).map_err(|_|anyhow!("M3U8 清单不是 UTF-8"))?,&base)
    }
    async fn resolve_media(&self,url:&Url,cancel:&CancellationToken)->Result<(Media,Option<Media>)>{
        let mut at=url.clone();let mut audio=None;
        for _ in 0..=4 {
            match self.playlist(&at,cancel).await? {
                Playlist::Media(v)=>{
                    let audio=if let Some(a)=audio {match self.playlist(&a,cancel).await?{Playlist::Media(m)=>Some(m),_=>bail!("不支持嵌套独立音轨主清单")}}else{None};
                    return Ok((v,audio))
                }
                Playlist::Master(m)=>{
                    let selected=m.variants.iter().max_by_key(|x|x.bandwidth).unwrap();
                    if let Some(a)=selected.audio.as_ref().and_then(|id|m.audio.get(id)){audio=Some(a.0.clone());}
                    at=selected.url.clone();
                }
            }
        }
        bail!("HLS 主清单嵌套过深")
    }
}
pub type ProgressSink=Arc<dyn Fn(Progress)+Send+Sync>;
struct Tracker {
    start:Instant,received:AtomicU64,reused:AtomicUsize,damaged:AtomicUsize,bytes:AtomicU64,parts:AtomicUsize,total:AtomicUsize,retries:AtomicU64,timeouts:AtomicU64,stage:Mutex<String>,
}
impl Tracker{
    fn new()->Self {Self{start:Instant::now(),received:0.into(),reused:0.into(),damaged:0.into(),bytes:0.into(),parts:0.into(),total:0.into(),retries:0.into(),timeouts:0.into(),stage:Mutex::new("读取清单".into())}}
    fn stage(&self,s:&str){*self.stage.lock().unwrap()=s.to_owned();}
    fn update(&self,speed:f64,idle:u64)->Progress{
        let parts=self.parts.load(Ordering::Relaxed);let total=self.total.load(Ordering::Relaxed);let stage=self.stage.lock().unwrap().clone();
        Progress{reused:self.reused.load(Ordering::Relaxed),damaged:self.damaged.load(Ordering::Relaxed),percent:if total==0{0.0}else{(100.0*parts as f64/total as f64).min(99.0)},bytes:self.bytes.load(Ordering::Relaxed),speed:if stage=="下载中"{speed}else{0.0},parts,total_parts:total,retries:self.retries.load(Ordering::Relaxed),timeouts:self.timeouts.load(Ordering::Relaxed),elapsed_seconds:self.start.elapsed().as_secs_f64(),idle_seconds:idle,stage,message:String::new()}
    }
}
async fn report(t:Arc<Tracker>,sink:ProgressSink,done:CancellationToken){
    let mut interval=tokio::time::interval(Duration::from_millis(300));let mut prev=0;let mut last=Instant::now();let mut change=Instant::now();let mut smooth=0.0;
    loop {
        tokio::select!{_=done.cancelled()=>break,_=interval.tick()=>{
            let n=t.received.load(Ordering::Relaxed);let elapsed=last.elapsed().as_secs_f64().max(0.01);let delta=n.saturating_sub(prev);let rate=delta as f64/elapsed;
            if delta>0{change=Instant::now();}
            smooth=if smooth==0.0{rate}else{smooth*0.60+rate*0.40};
            if change.elapsed().as_secs()>=5 {smooth=0.0;}
            (sink)(t.update(smooth,change.elapsed().as_secs()));prev=n;last=Instant::now();
        }}
    }
}
async fn download_one(http:&Http,resource:&Resource,path:&Path,keys:&HashMap<Url,[u8;16]>,t:&Tracker,cancel:&CancellationToken)->Result<PathBuf> {
    let res=http.get(&resource.url,resource.range.as_ref(),cancel).await?;
    let limit=if resource.encryption.is_some(){ENCRYPTED_LIMIT}else{RESOURCE_LIMIT};
    if res.content_length().is_some_and(|n|n>limit){bail!("单个分片超出安全大小限制")}
    let mut digest=Sha256::new();
    let mut file=tokio::fs::OpenOptions::new().write(true).create_new(true).open(path).await.context("无法创建暂存分片")?;
    let mut chunks=res.bytes_stream();let mut size=0u64;
    loop {
        let item=tokio::select!{_=cancel.cancelled()=>bail!("已取消"),v=chunks.next()=>v};
        let Some(chunk)=item else {break};
        let c=chunk.map_err(|e|if e.is_timeout(){anyhow!("请求超时")}else{anyhow!("分片读取失败")})?;
        size+=c.len() as u64;if size>limit{bail!("单个分片超出安全大小限制")}
        file.write_all(&c).await?;
        if resource.encryption.is_none(){digest.update(&c);}
        t.received.fetch_add(c.len() as u64,Ordering::Relaxed);
    }
    file.flush().await?;drop(file);
    if size==0 {bail!("分片为空")}
    if resource.range.as_ref().is_some_and(|r|r.len!=size){bail!("字节范围长度不完整")}
    if let Some(enc)=&resource.encryption {
        let key=keys.get(&enc.key_url).ok_or_else(||anyhow!("未取得授权 HLS 密钥"))?;
        let mut buf=tokio::fs::read(path).await?;
        let clear=cbc::Decryptor::<Aes128>::new(key.into(),(&enc.iv).into())
            .decrypt_padded_mut::<Pkcs7>(&mut buf).map_err(|_|anyhow!("AES-128 分片解密失败，密钥或分片内容不匹配"))?;
        if clear.is_empty(){bail!("解密后分片为空")}
        digest.update(&*clear);
        size=clear.len() as u64;
        tokio::fs::write(path,clear).await?;
    }
    let base=path.with_extension("");
    let final_path=resume::committed(&base,&resume::hex(digest));
    // Commit and count without an await between them, including during shutdown.
    std::fs::rename(path,&final_path)?;
    t.bytes.fetch_add(size,Ordering::Relaxed);
    t.parts.fetch_add(1,Ordering::Relaxed);
    Ok(final_path)
}
async fn download_retry(http:&Http,resource:&Resource,path:&Path,keys:&HashMap<Url,[u8;16]>,cfg:&DownloadConfig,t:&Tracker,cancel:&CancellationToken)->Result<PathBuf> {
    for attempt in 0..=cfg.retries.min(10) {
        if cancel.is_cancelled(){bail!("已取消")}
        match download_one(http,resource,path,keys,t,cancel).await {
            Ok(file)=>return Ok(file),
            Err(e)=>{
                if cancel.is_cancelled(){bail!("已取消")}
                if e.to_string().contains("超时"){t.timeouts.fetch_add(1,Ordering::Relaxed);}
                if attempt>=cfg.retries.min(10){return Err(e)}
                t.retries.fetch_add(1,Ordering::Relaxed);
                let _=tokio::fs::remove_file(path).await;
                tokio::select!{_=cancel.cancelled()=>bail!("已取消"),_=tokio::time::sleep(Duration::from_millis(200*2u64.pow(attempt.min(4) as u32)))=>{}}
            }
        }
    }
    unreachable!()
}
fn local_playlist(media:&Media,names:&[String])->String{
    let target=media.segments.iter().map(|s|s.duration.ceil().max(1.0) as u64).max().unwrap_or(1);
    let mut out=format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n");
    let mut prev=None;
    for (i,s) in media.segments.iter().enumerate() {
        if s.discontinuity{out.push_str("#EXT-X-DISCONTINUITY\n");}
        if s.map!=prev{
            if let Some(m)=s.map{out.push_str(&format!("#EXT-X-MAP:URI=\"{}\"\n",names[m]));}
            prev=s.map;
        }
        out.push_str(&format!("#EXTINF:{:.6},\n{}\n",s.duration,names[media.maps.len()+i]));
    }
    out.push_str("#EXT-X-ENDLIST\n");out
}
// Length-delimited fields keep signed URLs and keys out of resume.json.
fn fingerprint(video:&Media,audio:Option<&Media>,stable:bool)->String {
    // Preserve every other query field verbatim, including its order and encoding.
    fn identity(url:&Url,stable:bool)->String{
        if !stable || url.query().is_none(){return url.to_string()}
        let mut u=url.clone();
        let query=url.query().unwrap().split('&').filter(|pair|{
            let Some((key,_))=pair.split_once('=') else{return true};
            !matches!(key.to_ascii_lowercase().as_str(),"sign"|"signature"|"expires"|"token"|"timestamp"|"auth_key"|"x-amz-signature"|"x-amz-date"|"x-amz-expires")
        }).collect::<Vec<_>>().join("&");
        u.set_query((!query.is_empty()).then_some(&query));
        u.to_string()
    }
    fn resource(h:&mut Sha256,r:&Resource,stable:bool) {
        let url=identity(&r.url,stable);
        h.update((url.len() as u64).to_le_bytes());
        h.update(url.as_bytes());
        h.update(r.range.as_ref().map_or(0,|b|b.start).to_le_bytes());
        h.update(r.range.as_ref().map_or(0,|b|b.len).to_le_bytes());
        if let Some(e)=&r.encryption {
            let key=identity(&e.key_url,stable);
            h.update((key.len() as u64).to_le_bytes());
            h.update(key.as_bytes());
            h.update(e.iv);
        }else{h.update(0u64.to_le_bytes());}
    }
    let mut h=Sha256::new();
    for m in std::iter::once(video).chain(audio) {
        h.update(m.sequence.to_le_bytes());
        h.update((m.maps.len() as u64).to_le_bytes());
        for map in &m.maps {resource(&mut h,map,stable);}
        h.update((m.segments.len() as u64).to_le_bytes());
        for s in &m.segments {
            resource(&mut h,&s.res,stable);
            h.update(s.duration.to_le_bytes());
            h.update(s.map.map_or(u64::MAX,|n|n as u64).to_le_bytes());
            h.update([s.discontinuity as u8]);
        }
    }
    resume::hex(h)
}

struct Plan {
    dir:PathBuf,
    names:Vec<String>,
    missing:Vec<(usize,Resource,PathBuf)>,
}
fn prepare(media:&Media,dir:PathBuf,t:&Tracker,cancel:&CancellationToken)->Result<Plan>{
    let cached=resume::index(&dir)?;
    let mut entries:Vec<(Resource,PathBuf)>=media.maps.iter().enumerate().map(|(i,r)|(r.clone(),dir.join(format!("map-{i:06}.mp4")))).collect();
    entries.extend(media.segments.iter().enumerate().map(|(i,s)|(s.res.clone(),dir.join(format!("seg-{i:06}.{}",if s.map.is_some(){"m4s"}else{"ts"})))));
    let mut names=vec![String::new();entries.len()];
    let mut missing=Vec::new();
    for (i,(r,p)) in entries.into_iter().enumerate(){
        if cancel.is_cancelled(){bail!("已取消")}
        let name=p.file_name().unwrap().to_str().unwrap();
        if let Some(hash)=cached.get(name){
            if let Some(size)=resume::verify(&p,hash)?{
                names[i]=resume::committed(&p,hash).file_name().unwrap().to_string_lossy().into_owned();
                t.reused.fetch_add(1,Ordering::Relaxed);
                t.parts.fetch_add(1,Ordering::Relaxed);
                t.bytes.fetch_add(size,Ordering::Relaxed);
                continue
            }
            t.damaged.fetch_add(1,Ordering::Relaxed);
        }
        missing.push((i,r,dir.join(format!("{name}.part"))));
    }
    Ok(Plan{dir,names,missing})
}
// A 1.1.0 cache only has the strict fingerprint. For that migration and
// signed URL changes, compare plaintext bytes in an isolated directory.
async fn probe(http: &Http, media: &Media, plan: &Plan, cancel: &CancellationToken) -> Result<()> {
    let maps = media.maps.len();
    let cached: Vec<_> = plan
        .names
        .iter()
        .enumerate()
        .skip(maps)
        .filter_map(|(i, name)| (!name.is_empty()).then_some(i))
        .collect();
    let mut samples: Vec<_> = (0..maps).filter(|&i| !plan.names[i].is_empty()).collect();
    if !cached.is_empty() {
        for step in 0..=4 {
            let i = cached[step * (cached.len() - 1) / 4];
            if samples.last() != Some(&i) {
                samples.push(i);
            }
        }
    }
    if samples.is_empty() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let counter = Tracker::new();
    let mut keys = HashMap::new();
    for i in samples {
        let r = if i < maps {
            &media.maps[i]
        } else {
            &media.segments[i - maps].res
        };
        if let Some(enc) = &r.encryption {
            if !keys.contains_key(&enc.key_url) {
                let (_, key) = http.small(&enc.key_url, 16, cancel).await?;
                let key: [u8; 16] = key
                    .try_into()
                    .map_err(|_| anyhow!("校验密钥长度异常，已保留缓存"))?;
                keys.insert(enc.key_url.clone(), key);
            }
        }
        let expected = &plan.names[i];
        let (stem, ext) = expected.rsplit_once('.').unwrap();
        let base = stem.rsplit_once('-').unwrap().0;
        let path = dir.path().join(format!("{base}.{ext}.part"));
        let got = download_one(http, r, &path, &keys, &counter, cancel)
            .await
            .map_err(|e| anyhow!("无法核验分片，已保留缓存：{e}"))?;
        if got.file_name().and_then(|s| s.to_str()) != Some(expected) {
            bail!("媒体清单已变化，分片内容不匹配。已保留缓存，请核对来源")
        }
        tokio::fs::remove_file(got).await?;
    }
    Ok(())
}

async fn download_media(http:&Http,media:&Media,plan:Plan,cfg:&DownloadConfig,t:&Tracker,cancel:&CancellationToken)->Result<PathBuf>{
    let Plan{dir,mut names,missing}=plan;
    let mut keys=HashMap::new();
    for (_,r,_) in &missing {
        if let Some(enc)=&r.encryption {
            if !keys.contains_key(&enc.key_url) {
                let (_,key)=http.small(&enc.key_url,16,cancel).await?;
                let key:[u8;16]=key.try_into().map_err(|_|anyhow!("AES-128 密钥长度不是 16 字节"))?;
                keys.insert(enc.key_url.clone(),key);
            }
        }
    }
    // Limit concurrency also for memory-bound AES decryption.
    let budget=(cfg.threads/cfg.max_concurrent.max(1)).clamp(1,32);
    let limit=if keys.is_empty(){budget}else{budget.min(8)};
    let keys=&keys;
    let finished=stream::iter(missing).map(|(i,r,p)|async move{
        let file=download_retry(http,&r,&p,keys,cfg,t,cancel).await?;
        Ok::<_,anyhow::Error>((i,file))
    }).buffer_unordered(limit).try_collect::<Vec<_>>().await?;
    for (i,file) in finished {names[i]=file.file_name().unwrap().to_string_lossy().into_owned();}
    resume::write_list(&dir,&local_playlist(media,&names))
}

#[async_trait]
pub trait DownloadEngine:Send+Sync {
    async fn download(&self,ticket:&Ticket,cfg:&DownloadConfig,cancel:CancellationToken,progress:ProgressSink)->Result<PathBuf>;
}
pub struct NativeEngine{muxer:Arc<dyn MediaMuxer>}
impl NativeEngine {pub fn new(muxer:Arc<dyn MediaMuxer>)->Self{Self{muxer}}}
#[async_trait]
impl DownloadEngine for NativeEngine {
    async fn download(&self,ticket:&Ticket,cfg:&DownloadConfig,cancel:CancellationToken,sink:ProgressSink)->Result<PathBuf>{
        let origin=web(&ticket.media_url)?;
        if ticket.file_name.is_empty()||clean_name(&ticket.file_name)!=ticket.file_name {bail!("文件名无效")}
        let dest=Path::new(&ticket.save_dir);
        if !dest.is_absolute(){bail!("保存目录必须为绝对路径")}
        tokio::fs::create_dir_all(dest).await.context("保存目录不可写")?;
        let output=dest.join(format!("{}.mp4",ticket.file_name));
        if output.exists()&&!ticket.replace {bail!("同名文件已存在，请重新提交并确认替换")}
        let http=Http::new(origin.clone(),cfg)?;
        let t=Arc::new(Tracker::new());let done=CancellationToken::new();
        let reporter=tokio::spawn(report(t.clone(),sink.clone(),done.clone()));
        let result=async{
            let (video,audio)=http.resolve_media(&origin,&cancel).await.map_err(|e|anyhow!("{e}，请检查清单地址是否有效"))?;
            let total=video.segments.len()+video.maps.len()+audio.as_ref().map(|a|a.segments.len()+a.maps.len()).unwrap_or(0);
            t.total.store(total,Ordering::Relaxed);
            t.stage("校验缓存");
            let tracker=t.clone();
            let token=cancel.clone();
            let job=ticket.clone();
            let (session,video,audio,vplan,aplan)=tokio::task::spawn_blocking(move || -> Result<_>{
                let session=resume::open(&job,fingerprint(&video,audio.as_ref(),false),fingerprint(&video,audio.as_ref(),true),total)?;
                let staging=&session.path;
                let v=prepare(&video,staging.join("video"),&tracker,&token)?;
                let a=audio.as_ref().map(|m|prepare(m,staging.join("audio"),&tracker,&token)).transpose()?;
                Ok((session,video,audio,v,a))
            }).await??;
            if session.needs_probe(){
                t.stage("核验分片内容");
                probe(&http,&video,&vplan,&cancel).await?;
                if let (Some(a),Some(plan))=(&audio,&aplan){
                    probe(&http,a,plan,&cancel).await?;
                }
                if cancel.is_cancelled(){bail!("已取消")}
            }
            let staging=session.confirm()?;
            t.stage("下载中");
            (sink)(t.update(0.0,0));
            let video=download_media(&http,&video,vplan,cfg,&t,&cancel).await?;
            let audio=if let Some((a,plan))=audio.zip(aplan){Some(download_media(&http,&a,plan,cfg,&t,&cancel).await?)}else{None};
            if cancel.is_cancelled(){bail!("已取消")}
            t.stage("合并中");(sink)(t.update(0.0,0));
            // NamedTempFile is on the same filesystem as the destination. Nothing replaces the old file until success.
            let part=NamedTempFile::with_suffix_in(".mp4",staging.as_path())?;
            self.muxer.mux(&MuxInput{video,audio},part.path(),&cfg.ffmpeg_path,&cancel).await?;
            if cancel.is_cancelled(){bail!("已取消")}
            if part.as_file().metadata()?.len()==0 {bail!("生成文件为空")}
            part.as_file().sync_all()?;
            let commit=if !ticket.replace {part.persist_noclobber(&output)} else {part.persist(&output)};
            if let Err(e)=commit {
                // Preserve the newly muxed file for recovery if publication fails; never delete the pre-existing output.
                let keep_staging=e.file.keep().is_ok();
                bail!("无法发布目标文件，原文件保留{}",if keep_staging {format!("；已保留暂存目录 {}",staging.as_path().display())}else{String::new()});
            }
            Ok(output)
        }.await;
        done.cancel();let _=reporter.await;
        let mut p=t.update(0.0,0);
        if result.is_ok(){if resume::clear(ticket).is_err(){p.message="已完成，缓存清理失败".into();}p.percent=100.0;p.stage="已完成".into();}
        (sink)(p);
        result
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn media_ranges_and_iv(){
        let root=Url::parse("https://example.test/a/playlist.m3u8").unwrap();
        let text="#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:41\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n#EXTINF:1,\n#EXT-X-BYTERANGE:16@32\ns.ts\n#EXTINF:1,\n#EXT-X-BYTERANGE:16\ns.ts\n#EXT-X-ENDLIST";
        let Playlist::Media(m)=parse_playlist(text,&root).unwrap() else {panic!()};
        assert_eq!(m.segments[1].res.range.as_ref().unwrap().start,48);
        assert_eq!(m.segments[1].res.encryption.as_ref().unwrap().iv,42u128.to_be_bytes());
        assert_eq!(m.segments[0].res.url.as_str(),"https://example.test/a/s.ts");
    }
    #[test]fn master_audio(){let root=Url::parse("https://example.test/a/").unwrap();let Playlist::Master(m)=parse_playlist("#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"one,two\",DEFAULT=YES,URI=\"audio.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=100,AUDIO=\"a\"\nv.m3u8",&root).unwrap()else{panic!()};assert_eq!(m.audio["a"].0.path(),"/a/audio.m3u8");assert_eq!(m.variants[0].audio.as_deref(),Some("a"));}
    #[test]fn reject_live_and_drm(){let root=Url::parse("https://example.test/").unwrap();assert!(parse_playlist("#EXTM3U\n#EXTINF:1,\ns.ts",&root).is_err());assert!(parse_playlist("#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"key\"\n#EXTINF:1,\ns.ts\n#EXT-X-ENDLIST",&root).is_err());}
}
