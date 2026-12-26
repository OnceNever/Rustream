#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use rustream_core::{App, ApiConfig, Config, Snapshot, Ticket, Route, WindowSize};
use std::{sync::{Arc,Mutex},path::Path};
use tauri::{AppHandle,Emitter,Manager,State,WebviewWindow,WindowEvent};
use tokio_util::sync::CancellationToken;

type StateApp<'a>=State<'a,Arc<App>>;
type CmdResult<T>=Result<T,String>;
fn error(e:impl std::fmt::Display)->String {rustream_core::store::mask(&e.to_string())}

#[derive(Default)]
struct ParseState(Mutex<Option<CancellationToken>>);

#[tauri::command]
fn snapshot(app:StateApp<'_>)->Snapshot{app.snapshot()}
#[tauri::command]
async fn parse_api(cfg:ApiConfig,url:String,parse:State<'_,ParseState>)->CmdResult<Vec<Route>>{
    let token=CancellationToken::new();
    {
        let mut p=parse.0.lock().map_err(error)?;
        if p.is_some(){return Err("已有解析请求正在执行".into())}
        *p=Some(token.clone());
    }
    let result=tokio::select!{
        _=token.cancelled()=>Err("已取消解析".into()),
        r=rustream_core::parser::fetch(&cfg,&url)=>r.map_err(error),
    };
    *parse.0.lock().map_err(error)?=None;
    result
}
#[tauri::command]
fn cancel_parse(parse:State<'_,ParseState>){if let Ok(p)=parse.0.lock(){if let Some(t)=p.as_ref(){t.cancel()}}}
#[tauri::command]
async fn submit(app:StateApp<'_>,tickets:Vec<Ticket>)->CmdResult<()>{app.inner().submit(tickets).map_err(error)}
#[tauri::command]
async fn set_concurrent(app:StateApp<'_>,n:usize)->CmdResult<()>{app.inner().set_concurrent(n).map_err(error)}
#[tauri::command]
async fn set_paused(app:StateApp<'_>,paused:bool)->CmdResult<()>{app.inner().set_paused(paused);Ok(())}
#[tauri::command]
async fn hold(app:StateApp<'_>,id:String)->CmdResult<()>{app.inner().hold(&id).map_err(error)}
#[tauri::command]
async fn reorder(app:StateApp<'_>,id:String,movement:i32)->CmdResult<()>{app.inner().reorder(&id,movement).map_err(error)}
#[tauri::command]
async fn cancel(app:StateApp<'_>,id:String)->CmdResult<()>{app.inner().cancel(&id).map_err(error)}
#[tauri::command]
async fn retry(app:StateApp<'_>,id:String)->CmdResult<()>{app.inner().retry(&id).map_err(error)}
#[tauri::command]
async fn retry_failed(app:StateApp<'_>)->CmdResult<()>{app.inner().retry_failed().map_err(error)}
#[tauri::command]
fn clear_done(app:StateApp<'_>){app.clear_done()}
#[tauri::command]
fn remove(app:StateApp<'_>,id:String)->CmdResult<()>{app.remove(&id).map_err(error)}
#[tauri::command]
fn clear_history(app:StateApp<'_>)->CmdResult<()>{app.clear_history().map_err(error)}
#[tauri::command]
fn remove_history(app:StateApp<'_>,index:usize)->CmdResult<()>{app.remove_history(index).map_err(error)}
#[tauri::command]
async fn save_config(app:StateApp<'_>,config:Config)->CmdResult<()>{app.inner().save_config(config).map_err(error)}
#[tauri::command]
fn file_exists(dir:String,name:String)->CmdResult<bool>{
    if !Path::new(&dir).is_absolute()||name.is_empty()||rustream_core::store::clean_name(&name)!=name {return Err("保存路径或文件名无效".into())}
    Ok(Path::new(&dir).join(format!("{name}.mp4")).exists())
}
#[tauri::command]
fn clean_name(name:String)->String{rustream_core::store::clean_name(&name)}
#[tauri::command]
fn suggest_name(route:String)->String{rustream_core::store::suggested_name(&route)}
#[tauri::command]
fn open_path(app:StateApp<'_>,path:String)->CmdResult<()>{open::that(app.openable_path(&path).map_err(error)?).map_err(error)}
#[tauri::command]
async fn ffmpeg_ready(path:String)->bool{
    let mut cmd=tokio::process::Command::new(if path.trim().is_empty(){"ffmpeg"}else{&path});
    #[cfg(windows)]{cmd.creation_flags(0x08000000);}
    cmd.kill_on_drop(true).arg("-version").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    tokio::time::timeout(std::time::Duration::from_secs(5),cmd.status()).await.ok().and_then(Result::ok).is_some_and(|s|s.success())
}
#[tauri::command]
async fn quit_confirmed(handle:AppHandle,app:StateApp<'_>,window:WebviewWindow,parse:State<'_,ParseState>)->CmdResult<()>{
    cancel_parse(parse);
    let current=app.snapshot().config.window;
    let maximized=window.is_maximized().unwrap_or(false);
    let size=window.inner_size().ok().and_then(|p|window.scale_factor().ok().map(|f|p.to_logical::<u32>(f)));
    let window_state=if maximized {WindowSize{maximized,..current}}
        else {WindowSize{width:size.map(|s|s.width).unwrap_or(current.width),height:size.map(|s|s.height).unwrap_or(current.height),maximized}};
    app.set_window(window_state).map_err(error)?;
    app.shutdown().await;handle.exit(0);Ok(())
}
fn main(){
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app,_,_|{if let Some(w)=app.get_webview_window("main"){let _=w.unminimize();let _=w.show();let _=w.set_focus();}}))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(ParseState::default())
        .setup(|app|{
            let dir=app.path().app_data_dir()?;
            let core=App::new(dir)?;
            let dims=core.snapshot().config.window;
            app.manage(core);
            if let Some(window)=app.get_webview_window("main"){
                let _=window.set_size(tauri::LogicalSize::new(dims.width.clamp(880,2400),dims.height.clamp(580,1600)));
                if dims.maximized{let _=window.maximize();}
                let w=window.clone();window.on_window_event(move|event|{
                    if let WindowEvent::CloseRequested{api,..}=event{
                        api.prevent_close();let _=w.emit("close-requested",());
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![snapshot,parse_api,cancel_parse,submit,set_concurrent,set_paused,hold,reorder,cancel,retry,retry_failed,clear_done,remove,clear_history,remove_history,save_config,file_exists,clean_name,suggest_name,open_path,ffmpeg_ready,quit_confirmed])
        .run(tauri::generate_context!()).expect("Rustream 启动失败");
}
