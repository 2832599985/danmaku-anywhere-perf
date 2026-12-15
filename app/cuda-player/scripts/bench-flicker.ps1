param([switch]$Edges)
[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
chcp 65001 > $null
$ErrorActionPreference = 'Stop'
$env:CUDA_PLAYER_MUTE = '1'
$env:NVDEC_TEST_MUTE = '1'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    if ($Edges) {
        cargo test --quiet -p danmaku-cuda-player --test fi_edges -- --ignored --nocapture --test-threads=1
        exit $LASTEXITCODE
    }
    Add-Type -AssemblyName System.Drawing
    $dir = New-Item -ItemType Directory -Force 'target/flicker-bench'
    $env:FI_GLYPH_PATH = Join-Path $dir.FullName 'subtitle.bgra'
    $bmp = New-Object Drawing.Bitmap 768,96
    $g = [Drawing.Graphics]::FromImage($bmp)
    $path = New-Object Drawing.Drawing2D.GraphicsPath
    $font = New-Object Drawing.FontFamily 'Microsoft YaHei'
    $pen = New-Object Drawing.Pen ([Drawing.Color]::Black), 5
    try {
        $g.SmoothingMode = [Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $pen.LineJoin = [Drawing.Drawing2D.LineJoin]::Round
        # Keep the script ASCII for Windows PowerShell 5.1.
        $text = -join [char[]](0x5b57,0x5e55,0x7a33,0x5b9a,0x6027,0x6d4b,0x8bd5)
        $path.AddString("$text / Frame 24", $font, 0, 48, [Drawing.Point]::new(30,8), [Drawing.StringFormat]::GenericDefault)
        $g.DrawPath($pen, $path)
        $g.FillPath([Drawing.Brushes]::White, $path)
        $rect = [Drawing.Rectangle]::new(0,0,768,96)
        $bits = $bmp.LockBits($rect, [Drawing.Imaging.ImageLockMode]::ReadOnly, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
        try {
            $data = New-Object byte[] (768*96*4)
            [Runtime.InteropServices.Marshal]::Copy($bits.Scan0, $data, 0, $data.Length)
            [IO.File]::WriteAllBytes($env:FI_GLYPH_PATH, $data)
        } finally { $bmp.UnlockBits($bits) }
    } finally {
        $pen.Dispose()
        $font.Dispose()
        $path.Dispose()
        $g.Dispose()
        $bmp.Dispose()
    }
    # Integration tests also build the app binary. Keep them out of the desktop
    # shortcut's release directory. GPU kernels are compiled by NVRTC in both profiles.
    cargo test --quiet -p danmaku-cuda-player --test fi_flicker -- --ignored --nocapture --test-threads=1
    exit $LASTEXITCODE
} finally { Pop-Location }
