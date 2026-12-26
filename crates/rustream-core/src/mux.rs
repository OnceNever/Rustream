use anyhow::{anyhow,bail,Result};
use async_trait::async_trait;
use std::path::{Path,PathBuf};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub struct MuxInput { pub video:PathBuf, pub audio:Option<PathBuf> }

#[async_trait]
pub trait MediaMuxer: Send+Sync {
    async fn mux(&self, input:&MuxInput, output:&Path, ffmpeg:&str, cancel:&CancellationToken)->Result<()>;
}

pub struct FfmpegMuxer;
#[async_trait]
impl MediaMuxer for FfmpegMuxer {
    async fn mux(&self,input:&MuxInput,output:&Path,ffmpeg:&str,cancel:&CancellationToken)->Result<()> {
        let mut cmd=Command::new(if ffmpeg.trim().is_empty(){"ffmpeg"}else{ffmpeg});
        #[cfg(windows)]
        {cmd.creation_flags(0x08000000);}
        cmd.kill_on_drop(true).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        // FFmpeg never contacts remote media: only generated local playlists and segments enter this stage.
        cmd.args(["-hide_banner","-nostdin","-loglevel","error","-y","-protocol_whitelist","file,crypto,data","-allowed_extensions","ALL","-i"]).arg(&input.video);
        if let Some(a)=&input.audio {
            cmd.args(["-protocol_whitelist","file,crypto,data","-allowed_extensions","ALL","-i"]).arg(a);
            cmd.args(["-map","0:v:0?","-map","1:a:0?"]);
        } else {cmd.args(["-map","0:v:0?","-map","0:a:0?"]);}
        cmd.args(["-c","copy","-movflags","+faststart","-f","mp4"]).arg(output);
        let process=cmd.spawn().map_err(|_|anyhow!("无法启动 FFmpeg，请检查设置中的程序路径"))?;
        let result=tokio::select! {
            _=cancel.cancelled()=>bail!("已取消"),
            r=process.wait_with_output()=>r.map_err(|_|anyhow!("FFmpeg 执行失败"))?,
        };
        if !result.status.success() {
            // Do not store raw FFmpeg stderr or local file paths in diagnostics.
            bail!("FFmpeg 合并失败（退出码 {}），请检查分片完整性和音视频格式",result.status.code().unwrap_or(-1));
        }
        if tokio::fs::metadata(output).await.map(|m|m.len()).unwrap_or(0)==0 {bail!("FFmpeg 没有生成有效文件")}
        Ok(())
    }
}
