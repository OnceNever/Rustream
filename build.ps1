param([switch]$Test,[switch]$Integration,[switch]$Bundle)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
if (!(Get-Command cargo -ErrorAction SilentlyContinue)) {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
}
if (!(Test-Path node_modules)) { npm ci; if($LASTEXITCODE -ne 0){throw 'npm ci failed'} }
if ($Test -or $Integration) {
    if($Integration){
        if(!$env:RUSTREAM_FFMPEG -and !(Get-Command ffmpeg -ErrorAction SilentlyContinue)){
            throw 'FFmpeg not in PATH. Set RUSTREAM_FFMPEG to a full FFmpeg build with HLS muxer and libx264.'
        }
        cargo test -p rustream-core -- --include-ignored
    }else{cargo test -p rustream-core}
    if($LASTEXITCODE -ne 0){throw 'Rust tests failed'}
    npm run build
    if($LASTEXITCODE -ne 0){throw 'frontend build failed'}
}elseif($Bundle){npm run package; if($LASTEXITCODE -ne 0){throw 'bundle failed'}}
else{npm run desktop; if($LASTEXITCODE -ne 0){throw 'desktop failed'}}
