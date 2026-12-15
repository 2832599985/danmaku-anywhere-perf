[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
chcp 65001 > $null
$ErrorActionPreference = 'Stop'
$env:CUDA_PLAYER_MUTE = '1'
$env:NVDEC_TEST_MUTE = '1'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    $null = New-Item -ItemType Directory -Force 'target/temporal-bench'
    # Keep the script ASCII for Windows PowerShell 5.1.
    # Integration tests also build the app binary in debug profile; GPU kernels
    # are compiled by NVRTC in both profiles.
    cargo test --quiet -p danmaku-cuda-player --test fi_temporal -- --ignored --nocapture --test-threads=1
    exit $LASTEXITCODE
} finally { Pop-Location }
