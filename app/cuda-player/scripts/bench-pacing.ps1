[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
chcp 65001 > $null
$ErrorActionPreference = 'Stop'
$env:CUDA_PLAYER_MUTE = '1'
$env:NVDEC_TEST_MUTE = '1'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    cargo run --quiet --release --bin cuda-player-bench -- --muted --pacing
    exit $LASTEXITCODE
} finally {
    Pop-Location
}
