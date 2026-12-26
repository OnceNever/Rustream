use crate::{model::{ApiConfig, Route},store::web};
use anyhow::{anyhow,bail,Result};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;
use std::{collections::BTreeMap,time::Duration};

pub fn pairs(raw:&str,sep:char)->Result<BTreeMap<String,String>> {
    let mut result=BTreeMap::new();
    for line in raw.lines().filter(|s|!s.trim().is_empty()) {
        let (k,v)=line.split_once(sep).ok_or_else(||anyhow!("每行需要包含分隔符 {sep}"))?;
        if k.trim().is_empty() {bail!("参数名称不能为空")}
        result.insert(k.trim().to_string(),v.trim().to_string());
    }
    Ok(result)
}
pub fn headers(raw:&str)->Result<HeaderMap> {
    let mut h=HeaderMap::new();
    for (key,value) in pairs(raw,':')? {
        let key=HeaderName::from_bytes(key.as_bytes()).map_err(|_|anyhow!("请求头字段名称无效"))?;
        if matches!(key.as_str(),"host"|"content-length"|"transfer-encoding"|"range") {bail!("请求头字段由程序管理，不能手动设置")}
        let val=HeaderValue::from_str(&value).map_err(|_|anyhow!("请求头字段值无效"))?;
        h.insert(key,val);
    }
    Ok(h)
}
pub fn path_values<'a>(root:&'a Value,path:&str)->Vec<&'a Value>{
    let path=path.replace("[]","[*]");
    let tokens=path.split(|c|matches!(c,'.'|'['|']')).filter(|s|!s.is_empty());
    let mut current=vec![root];
    for t in tokens {
        let mut next=Vec::new();
        for v in current {
            if let Some(a)=v.as_array() {
                if t=="*" {next.extend(a)}
                else if let Ok(i)=t.parse::<usize>() {if let Some(x)=a.get(i){next.push(x)}}
                else {next.extend(a.iter().filter_map(|x|x.get(t)))}
            } else if let Some(x)=v.get(t) {next.push(x)}
        }
        current=next;
    }
    current
}
fn value_string(v:&Value)->String{
    match v {Value::Null=>String::new(),Value::String(s)=>s.clone(),Value::Number(n)=>n.to_string(),Value::Bool(b)=>b.to_string(),_=>String::new()}
}
fn field(v:&Value,path:&str)->String{
    if path.is_empty(){String::new()}else{path_values(v,path).first().map(|x|value_string(x)).unwrap_or_default()}
}
pub fn decode(cfg:&ApiConfig,body:&str)->Result<Vec<Route>>{
    let root:Value=serde_json::from_str(body).map_err(|_|anyhow!("解析接口没有返回有效 JSON"))?;
    if !cfg.code_path.is_empty()&&!cfg.code_value.is_empty()&&field(&root,&cfg.code_path)!=cfg.code_value {
        bail!("解析接口返回非成功状态，请检查配置、接口额度或服务状态")
    }
    let mut result=Vec::new();
    for obj in path_values(&root,&cfg.items_path) {
        let items:Vec<&Value>=match obj {Value::Array(a)=>a.iter().collect(),_=>vec![obj]};
        for item in items{
            let url=item.as_str().map(str::to_owned).unwrap_or_else(||field(item,&cfg.url_field));
            if web(&url).is_err(){continue}
            let name=field(item,&cfg.name_field);
            let mut duration=field(item,&cfg.duration_field);
            if let Ok(sec)=duration.parse::<f64>() {
                if (0.0..1e8).contains(&sec) {
                    let s=sec as u64;
                    duration=if s>=3600{format!("{:02}:{:02}:{:02}",s/3600,(s/60)%60,s%60)}else{format!("{:02}:{:02}",s/60,s%60)}
                }
            }
            result.push(Route{name:if name.trim().is_empty(){format!("线路 {}",result.len()+1)}else{name},url,duration});
        }
    }
    if result.is_empty(){bail!("未找到可用线路，请检查数组路径和地址字段")}
    Ok(result)
}
pub async fn fetch(cfg:&ApiConfig,page:&str)->Result<Vec<Route>>{
    web(page)?;
    let endpoint=web(&cfg.endpoint)?;
    if cfg.url_param.trim().is_empty() {bail!("URL 参数名不能为空")}
    let client=reqwest::Client::builder().timeout(Duration::from_secs(cfg.timeout_seconds.clamp(1,600)))
        .redirect(reqwest::redirect::Policy::none()).build()?;
    let mut params=pairs(&cfg.extra_params,'=')?;
    params.insert(cfg.url_param.clone(),page.to_string());
    let req=match cfg.method.as_str(){
        "GET"=>client.get(endpoint).query(&params),
        "POST_JSON"=>client.post(endpoint).json(&params),
        "POST_FORM"=>client.post(endpoint).form(&params),
        _=>bail!("不支持的解析请求方式"),
    }.headers(headers(&cfg.headers)?);
    let res=req.send().await.map_err(|e|if e.is_timeout(){anyhow!("解析接口请求超时")}else{anyhow!("解析接口连接失败")})?;
    if !res.status().is_success(){bail!("解析接口 HTTP {}",res.status().as_u16())}
    if res.content_length().is_some_and(|x|x>8*1024*1024){bail!("解析返回内容过大")}
    let mut bytes=Vec::new();
    use futures_util::StreamExt;
    let mut stream=res.bytes_stream();
    while let Some(chunk)=stream.next().await {
        let chunk=chunk.map_err(|_|anyhow!("解析接口读取失败"))?;
        if bytes.len()+chunk.len()>8*1024*1024 {bail!("解析返回内容过大")}
        bytes.extend_from_slice(&chunk);
    }
    decode(cfg,std::str::from_utf8(&bytes).map_err(|_|anyhow!("解析接口返回内容不是 UTF-8"))?)
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn nested(){let cfg=ApiConfig{items_path:"data.list[*]".into(),name_field:"title".into(),url_field:"play.url".into(),..Default::default()};
    let v=decode(&cfg,r#"{"code":200,"data":{"list":[{"title":"路线","play":{"url":"https://example.test/file?a=1"},"duration":125}]}}"#).unwrap();
    assert_eq!(v[0].duration,"02:05");assert_eq!(v[0].name,"路线");}
    #[test] fn error_paths(){assert!(decode(&ApiConfig::default(),r#"{"code":403,"data":[]}"#).is_err());}
}
