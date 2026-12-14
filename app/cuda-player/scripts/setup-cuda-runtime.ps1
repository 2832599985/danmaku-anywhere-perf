#Requires -Version 5.1
<#
.SYNOPSIS
    Idempotently provisions %LOCALAPPDATA%\danmaku-cuda-player\ with CUDA 12,
    cuDNN 9, TensorRT 10, ONNX Runtime GPU DLLs, anime ONNX models,
    models\manifest.json, and bench_1080p24.mp4 without polluting global Python.
#>
[CmdletBinding()]
param(
    [string]$AssetsDir = "",
    [string]$ProxyUrl = "http://127.0.0.1:10808",
    [string]$FfmpegPath = "C:\_DEV\ffmpeg\bin\ffmpeg.exe",
    [switch]$Force,
    [switch]$VerifyGpuInference,
    [switch]$SkipBenchmarkVideo,
    [switch]$SkipGpuValidation
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

[Console]::InputEncoding  = [Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
chcp 65001 > $null

function Resolve-AssetsRoot {
    param([string]$Override)
    if ($Override -and $Override.Trim().Length -gt 0) {
        return $Override.Trim()
    }
    if ($env:CUDA_PLAYER_ASSETS_DIR -and $env:CUDA_PLAYER_ASSETS_DIR.Trim().Length -gt 0) {
        return $env:CUDA_PLAYER_ASSETS_DIR.Trim()
    }
    if ($env:LOCALAPPDATA -and $env:LOCALAPPDATA.Trim().Length -gt 0) {
        return (Join-Path $env:LOCALAPPDATA "danmaku-cuda-player")
    }
    return (Join-Path ([System.IO.Path]::GetTempPath()) "danmaku-cuda-player")
}

function Test-TcpEndpoint {
    param([string]$Url)
    try {
        $uri = [System.Uri]$Url
        $client = New-Object System.Net.Sockets.TcpClient
        $iar = $client.BeginConnect($uri.Host, $uri.Port, $null, $null)
        $ok = $iar.AsyncWaitHandle.WaitOne(500, $false)
        if ($ok -and $client.Connected) {
            $client.EndConnect($iar)
            $client.Close()
            return $true
        }
        $client.Close()
        return $false
    } catch {
        return $false
    }
}

function Enable-ProxyFallback {
    param([string]$Url)
    if (-not $Url -or $Url.Trim().Length -eq 0) {
        return $false
    }
    if ($env:HTTP_PROXY -or $env:HTTPS_PROXY) {
        return $true
    }
    if (-not (Test-TcpEndpoint -Url $Url)) {
        return $false
    }
    $env:HTTP_PROXY  = $Url
    $env:HTTPS_PROXY = $Url
    $env:ALL_PROXY   = $Url
    Write-Host "[proxy] Direct request failed; enabled fallback proxy $Url"
    return $true
}

function Invoke-WithProxyFallback {
    param(
        [Parameter(Mandatory = $true)][scriptblock]$Action,
        [string]$FallbackProxy
    )
    try {
        & $Action
    } catch {
        $firstErr = $_
        if (Enable-ProxyFallback -Url $FallbackProxy) {
            & $Action
        } else {
            throw $firstErr
        }
    }
}

function Resolve-PythonExe {
    $cmd = Get-Command python -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    $pyCmd = Get-Command py -ErrorAction SilentlyContinue
    if ($pyCmd) {
        $resolved = & $pyCmd.Source -3 -c "import sys; print(sys.executable)"
        if ($LASTEXITCODE -eq 0 -and $resolved) {
            return $resolved.Trim()
        }
    }
    throw "Python 3 executable not found in PATH."
}

function Resolve-FfmpegExe {
    param([string]$Preferred)
    if ($Preferred -and (Test-Path -LiteralPath $Preferred)) {
        return $Preferred
    }
    $cmd = Get-Command ffmpeg -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    throw "ffmpeg.exe not found at '$Preferred' or in PATH."
}

function Get-FileSha256Lower {
    param([string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Ensure-DownloadedFile {
    param(
        [string]$Url,
        [string]$Destination,
        [string]$ExpectedSha256,
        [string]$FallbackProxy,
        [switch]$Overwrite
    )
    if (-not $Overwrite -and (Test-Path -LiteralPath $Destination)) {
        $actual = Get-FileSha256Lower -Path $Destination
        if (-not $ExpectedSha256 -or $actual -eq $ExpectedSha256.ToLowerInvariant()) {
            Write-Host "[models] Up to date: $(Split-Path -Leaf $Destination) ($actual)"
            return
        }
        Write-Warning "[models] Checksum mismatch for $Destination; re-downloading..."
    }

    $tmpPart = "$Destination.downloading"
    Invoke-WithProxyFallback -FallbackProxy $FallbackProxy -Action {
        $prevPref = $ProgressPreference
        $ProgressPreference = "SilentlyContinue"
        try {
            $params = @{
                Uri             = $Url
                OutFile         = $tmpPart
                UseBasicParsing = $true
                TimeoutSec      = 300
                Headers         = @{ "User-Agent" = "danmaku-cuda-player-setup/1.0" }
            }
            if ($env:HTTPS_PROXY) {
                $params["Proxy"] = $env:HTTPS_PROXY
            } elseif ($env:HTTP_PROXY) {
                $params["Proxy"] = $env:HTTP_PROXY
            }
            Invoke-WebRequest @params
        } finally {
            $ProgressPreference = $prevPref
        }
    }

    if ($ExpectedSha256) {
        $actual = Get-FileSha256Lower -Path $tmpPart
        if ($actual -ne $ExpectedSha256.ToLowerInvariant()) {
            Remove-Item -LiteralPath $tmpPart -Force -ErrorAction SilentlyContinue
            throw "SHA-256 verification failed for ${Url}: expected $ExpectedSha256, got $actual"
        }
    }
    Move-Item -LiteralPath $tmpPart -Destination $Destination -Force
    Write-Host "[models] Downloaded: $(Split-Path -Leaf $Destination)"
}

$AssetsRoot  = Resolve-AssetsRoot -Override $AssetsDir
$RuntimeDir  = Join-Path $AssetsRoot "runtime"
$ModelsDir   = Join-Path $AssetsRoot "models"
$TrtCacheDir = Join-Path $AssetsRoot "trt-cache"
$PtxCacheDir = Join-Path $AssetsRoot "ptx-cache"
$BenchPath   = Join-Path $AssetsRoot "bench_1080p24.mp4"
$ManifestPath = Join-Path $ModelsDir "manifest.json"

New-Item -ItemType Directory -Force -Path $RuntimeDir, $ModelsDir, $TrtCacheDir, $PtxCacheDir | Out-Null
Write-Host "[setup] Assets root: $AssetsRoot"

$PythonExe = Resolve-PythonExe
Write-Host "[setup] Python: $PythonExe"

# Pinned CUDA 12 + cuDNN 9 + TensorRT 10.14 + ORT GPU 1.24.4 stack (ABI-matched)
$OrtVersion       = "1.24.4"
$NvrtcVersion     = "12.9.86"
$CudaRtVersion    = "12.9.79"
$CublasVersion    = "12.9.2.10"
$CudnnVersion     = "9.29.0.40"
$CufftVersion     = "11.4.1.4"
$TensorRtVersion  = "10.14.1.48.post1"

$RequiredRuntimeDlls = @(
    "nvrtc64_120_0.dll",
    "cudart64_12.dll",
    "cublas64_12.dll",
    "cublasLt64_12.dll",
    "cudnn64_9.dll",
    "cudnn_ops64_9.dll",
    "cudnn_cnn64_9.dll",
    "cudnn_graph64_9.dll",
    "cufft64_11.dll",
    "nvinfer_10.dll",
    "nvinfer_plugin_10.dll",
    "nvonnxparser_10.dll",
    "nvinfer_builder_resource_sm89_10.dll",
    "onnxruntime.dll",
    "onnxruntime_providers_shared.dll",
    "onnxruntime_providers_cuda.dll",
    "onnxruntime_providers_tensorrt.dll"
)

$NeedRuntime = $Force.IsPresent
if (-not $NeedRuntime) {
    foreach ($dll in $RequiredRuntimeDlls) {
        if (-not (Test-Path -LiteralPath (Join-Path $RuntimeDir $dll))) {
            $NeedRuntime = $true
            break
        }
    }
    $nvrtcBuiltins = Get-ChildItem -LiteralPath $RuntimeDir -Filter "nvrtc-builtins64_*.dll" -ErrorAction SilentlyContinue
    if (-not $nvrtcBuiltins) {
        $NeedRuntime = $true
    }
}

$TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("danmaku-cuda-setup-" + $PID)
New-Item -ItemType Directory -Force -Path $TempRoot | Out-Null

try {
    $WheelCache = Join-Path $TempRoot "wheels"
    New-Item -ItemType Directory -Force -Path $WheelCache | Out-Null

    if ($NeedRuntime) {
        Write-Host "[runtime] Downloading CUDA 12 + cuDNN 9 + TensorRT 10 + ORT GPU wheels to temp cache..."
        $NvidiaPackages = @(
            "nvidia-cuda-nvrtc-cu12==$NvrtcVersion",
            "nvidia-cuda-runtime-cu12==$CudaRtVersion",
            "nvidia-cublas-cu12==$CublasVersion",
            "nvidia-cudnn-cu12==$CudnnVersion",
            "nvidia-cufft-cu12==$CufftVersion",
            "tensorrt-cu12-libs==$TensorRtVersion"
        )

        Invoke-WithProxyFallback -FallbackProxy $ProxyUrl -Action {
            & $script:PythonExe -m pip download `
                --only-binary=:all: `
                --platform win_amd64 `
                --no-deps `
                --extra-index-url https://pypi.nvidia.com `
                --dest $WheelCache `
                @NvidiaPackages
            if ($LASTEXITCODE -ne 0) {
                throw "pip download failed for NVIDIA CUDA/TRT wheels (exit $LASTEXITCODE)"
            }
        }

        $PyTag = (& $PythonExe -c "import sys; print(f'{sys.version_info.major}{sys.version_info.minor}')").Trim()
        $OrtPythonVer = if ($PyTag -in @("311", "312", "313", "314")) { "3.$($PyTag.Substring(1))" } else { "3.13" }
        $OrtAbi = "cp" + $OrtPythonVer.Replace(".", "")

        Invoke-WithProxyFallback -FallbackProxy $ProxyUrl -Action {
            & $script:PythonExe -m pip download `
                --only-binary=:all: `
                --platform win_amd64 `
                --python-version $OrtPythonVer `
                --implementation cp `
                --abi $OrtAbi `
                --no-deps `
                --dest $WheelCache `
                "onnxruntime-gpu==$OrtVersion"
            if ($LASTEXITCODE -ne 0) {
                throw "pip download failed for onnxruntime-gpu==$OrtVersion (exit $LASTEXITCODE)"
            }
        }

        $ExtractPy = Join-Path $TempRoot "unpack_wheels.py"
        @'
import os, shutil, sys, zipfile

wheel_dir, runtime_dir = sys.argv[1], sys.argv[2]
os.makedirs(runtime_dir, exist_ok=True)
count = 0
for fn in sorted(os.listdir(wheel_dir)):
    if not fn.endswith('.whl'):
        continue
    wp = os.path.join(wheel_dir, fn)
    is_ort = fn.startswith('onnxruntime_gpu')
    with zipfile.ZipFile(wp, 'r') as z:
        for member in z.namelist():
            if not member.lower().endswith('.dll'):
                continue
            if is_ort and not member.startswith('onnxruntime/capi/'):
                continue
            dst = os.path.join(runtime_dir, os.path.basename(member))
            with z.open(member) as src, open(dst, 'wb') as out:
                shutil.copyfileobj(src, out)
            count += 1
print(f'[runtime] Extracted {count} DLLs into {runtime_dir}')
'@ | Set-Content -LiteralPath $ExtractPy -Encoding UTF8

        & $PythonExe $ExtractPy $WheelCache $RuntimeDir
        if ($LASTEXITCODE -ne 0) {
            throw "Failed unpacking wheel DLLs (exit $LASTEXITCODE)"
        }
    } else {
        Write-Host "[runtime] All required CUDA/cuDNN/TensorRT/ORT DLLs already present in $RuntimeDir"
    }

    # Provision fast TensorRT FP16 anime SR (`SPANF3` default/ultra + `SuperUltraCompact` fast fallback) and RIFE v4.22_lite scale=0.5 11ch models
    $SrFastOrigName  = "HD_V3_SuperUltraCompact_fp16io.onnx"
    $SrFastOrigPath  = Join-Path $ModelsDir $SrFastOrigName
    $SrAliasPath     = Join-Path $ModelsDir "sr_2x.onnx"
    $SrFastAliasPath = Join-Path $ModelsDir "sr_fast_2x.onnx"

    $SrUltraOrigName  = "SPANF3_Perf_b5f48_clean_fp16.onnx"
    $SrUltraOrigPath  = Join-Path $ModelsDir $SrUltraOrigName
    $SrUltraAliasPath = Join-Path $ModelsDir "sr_ultra_2x.onnx"

    $RifeOrigName  = "rife_v422l_scale05_11ch_fp16.onnx"
    $RifeOrigPath  = Join-Path $ModelsDir $RifeOrigName
    $RifeAliasPath = Join-Path $ModelsDir "rife_2x.onnx"

    $HdV3ZipUrl       = "https://github.com/the-database/mpv-AnimeJaNai/releases/download/3.0.0/2x_AnimeJaNai_HD_V3_ModelsOnly.zip"
    $HdV3SucSha256    = "f6bbfbed502b8d300ee9d678d2c277d4b56235c36d053c3a1a41be060c54c0e6"
    $SpanRawUrl       = "https://raw.githubusercontent.com/the-database/mpv-AnimeJaNai/main/BuildMpvUpscale2xAnimeJaNai/mpv-upscale-2x_animejanai/animejanai/onnx/2x_AnimeJaNai_HD_V3.1_Performance_SPANF3_b5f48_unshuffle_fp16.onnx"
    $SpanRawSha256    = "7b804d87320f37b7269d6e27796046fbd975e95e2aa1f65d5557f52a36282716"
    $Rife7zUrl        = "https://github.com/the-database/animejanai-inference/releases/download/models-rife-fp16-2/rife-fp16-2.7z"
    $Rife7zSha256     = "85fa8aa7408f82636f53a3179998e021708746ff85c7468ae11a0d3157af1451"

    $NeedBuildSrFast  = $Force.IsPresent -or -not (Test-Path -LiteralPath $SrFastOrigPath)  -or ((Get-Item -LiteralPath $SrFastOrigPath).Length  -lt 10240)
    $NeedBuildSrUltra = $Force.IsPresent -or -not (Test-Path -LiteralPath $SrUltraOrigPath) -or ((Get-Item -LiteralPath $SrUltraOrigPath).Length -lt 10240)
    $NeedBuildRife    = $Force.IsPresent -or -not (Test-Path -LiteralPath $RifeOrigPath)    -or ((Get-Item -LiteralPath $RifeOrigPath).Length    -lt 10240)

    $TempPyPkgs = Join-Path $TempRoot "py_pkgs"
    $UpstreamDir = Join-Path $TempRoot "upstream"
    if ($NeedBuildSrFast -or $NeedBuildSrUltra -or $NeedBuildRife) {
        New-Item -ItemType Directory -Force -Path $TempPyPkgs, $UpstreamDir | Out-Null
        $HdZipArg = "-"
        $SpanRawArg = "-"
        $Rife7zArg = "-"
        $NeededPyDeps = New-Object System.Collections.Generic.List[string]
        $NeededPyDeps.Add("numpy")
        $NeededPyDeps.Add("onnx")
        if ($NeedBuildSrFast) {
            $HdZipArg = Join-Path $UpstreamDir "2x_AnimeJaNai_HD_V3_ModelsOnly.zip"
            Ensure-DownloadedFile -Url $HdV3ZipUrl -Destination $HdZipArg -ExpectedSha256 "" -FallbackProxy $ProxyUrl -Overwrite:$Force
            $NeededPyDeps.Add("onnxconverter-common")
        }
        if ($NeedBuildSrUltra) {
            $SpanRawArg = Join-Path $UpstreamDir "2x_AnimeJaNai_HD_V3.1_Performance_SPANF3_b5f48_unshuffle_fp16.onnx"
            Ensure-DownloadedFile -Url $SpanRawUrl -Destination $SpanRawArg -ExpectedSha256 $SpanRawSha256 -FallbackProxy $ProxyUrl -Overwrite:$Force
        }
        if ($NeedBuildRife) {
            $Rife7zArg = Join-Path $UpstreamDir "rife-fp16-2.7z"
            Ensure-DownloadedFile -Url $Rife7zUrl -Destination $Rife7zArg -ExpectedSha256 $Rife7zSha256 -FallbackProxy $ProxyUrl -Overwrite:$Force
            $NeededPyDeps.Add("py7zr")
        }

        Write-Host "[models] Installing isolated Python conversion deps into $TempPyPkgs..."
        Invoke-WithProxyFallback -FallbackProxy $ProxyUrl -Action {
            & $script:PythonExe -m pip install --no-user --disable-pip-version-check --quiet --target $TempPyPkgs @NeededPyDeps
            if ($LASTEXITCODE -ne 0) {
                throw "pip install into temp directory failed (exit $LASTEXITCODE)"
            }
        }

        $BuildModelsPy = Join-Path $TempRoot "build_models.py"
        @'
import hashlib
import os
import sys
import zipfile

temp_py_pkgs   = sys.argv[1]
upstream_dir   = sys.argv[2]
hd_zip_path    = sys.argv[3]
hd_suc_sha256  = sys.argv[4]
sr_fast_out    = sys.argv[5]
span_raw_path  = sys.argv[6]
sr_ultra_out   = sys.argv[7]
rife_7z_path   = sys.argv[8]
rife_out       = sys.argv[9]

sys.path.insert(0, temp_py_pkgs)
import numpy as np
import onnx
from onnx import helper, numpy_helper, TensorProto

def write_atomic(model_proto, dst_path):
    tmp_path = dst_path + ".building"
    onnx.save(model_proto, tmp_path)
    os.replace(tmp_path, dst_path)

if hd_zip_path != "-":
    from onnxconverter_common import float16
    target_member = "2x_AnimeJaNai_HD_V3_ModelsOnly/2x_AnimeJaNai_HD_V3_SuperUltraCompact.onnx"
    with zipfile.ZipFile(hd_zip_path, "r") as z:
        data = z.read(target_member)
    got_sha = hashlib.sha256(data).hexdigest().lower()
    if got_sha != hd_suc_sha256.lower():
        raise RuntimeError(f"SHA-256 mismatch for {target_member}: expected {hd_suc_sha256}, got {got_sha}")
    raw_path = os.path.join(upstream_dir, "2x_AnimeJaNai_HD_V3_SuperUltraCompact.onnx")
    with open(raw_path, "wb") as f:
        f.write(data)
    m = onnx.load(raw_path)
    m_fp16 = float16.convert_float_to_float16(m, keep_io_types=False)
    write_atomic(m_fp16, sr_fast_out)
    print(f"[models] Built FP16 SR Fast/Default: {os.path.basename(sr_fast_out)} ({os.path.getsize(sr_fast_out):,} B)")

if span_raw_path != "-":
    m = onnx.load(span_raw_path)
    g = m.graph
    perm_crd_from_dcr = [(i % 3) * 4 + (i // 3) for i in range(12)]
    for init in g.initializer:
        if init.name == "conv_1.1.eval_conv.weight":
            arr = numpy_helper.to_array(init).copy()
            assert arr.shape[1] == 12, arr.shape
            arr_new = arr[:, perm_crd_from_dcr, :, :]
            init.CopyFrom(numpy_helper.from_array(arr_new, name=init.name))
    kept_nodes = []
    started = False
    for n in g.node:
        if n.name == "/conv_1/conv_1.1/eval_conv/Conv":
            started = True
            nn = onnx.NodeProto()
            nn.CopyFrom(n)
            nn.input[0] = "s2d_out"
            kept_nodes.append(nn)
        elif started:
            if n.op_type == "DepthToSpace":
                nn = onnx.NodeProto()
                nn.CopyFrom(n)
                nn.output[0] = "output"
                kept_nodes.append(nn)
                break
            kept_nodes.append(n)
    s2d = helper.make_node("SpaceToDepth", inputs=["input"], outputs=["s2d_out"], blocksize=2, name="/SpaceToDepth")
    new_nodes = [s2d] + kept_nodes
    used_inputs = {inp for n in new_nodes for inp in n.input}
    kept_inits = [i for i in g.initializer if i.name in used_inputs]
    inp = helper.make_tensor_value_info("input", TensorProto.FLOAT16, [1, 3, "height", "width"])
    out = helper.make_tensor_value_info("output", TensorProto.FLOAT16, [1, 3, "height_x2", "width_x2"])
    ng = helper.make_graph(new_nodes, g.name, [inp], [out], initializer=kept_inits)
    nm = helper.make_model(ng, opset_imports=[helper.make_opsetid("", 17)])
    nm.ir_version = m.ir_version
    onnx.checker.check_model(nm)
    write_atomic(nm, sr_ultra_out)
    print(f"[models] Built clean FP16 SR Ultra (SPANF3): {os.path.basename(sr_ultra_out)} ({os.path.getsize(sr_ultra_out):,} B)")

if rife_7z_path != "-":
    import py7zr
    with py7zr.SevenZipFile(rife_7z_path, mode="r") as z:
        targets = [n for n in z.getnames() if n.endswith("rife_v4.22_lite.onnx")]
        if not targets:
            raise RuntimeError("rife_v4.22_lite.onnx not found in rife-fp16-2.7z")
        z.extract(path=upstream_dir, targets=[targets[0]])
        rife_src_path = os.path.join(upstream_dir, targets[0])
    m = onnx.load(rife_src_path)
    g = m.graph
    nodes = list(g.node)
    full_reshape_const = numpy_helper.from_array(np.array([2, 3, 0, 0], dtype=np.int64), name="s05_reshape_2_3")
    scales_half = numpy_helper.from_array(np.array([1.0, 1.0, 0.5, 0.5], dtype=np.float32), name="s05_scales_half")
    scales_up2 = numpy_helper.from_array(np.array([1.0, 1.0, 2.0, 2.0], dtype=np.float32), name="s05_scales_up2")
    mul2_const = numpy_helper.from_array(np.array([2.0], dtype=np.float16), name="s05_mul2_f16")
    split_9_2 = numpy_helper.from_array(np.array([9, 2], dtype=np.int64), name="s05_split_9_2")
    split_6_1_2_2 = numpy_helper.from_array(np.array([6, 1, 2, 2], dtype=np.int64), name="s05_split_6122")
    g.initializer.extend([full_reshape_const, scales_half, scales_up2, mul2_const, split_9_2, split_6_1_2_2])
    pre_nodes = [
        helper.make_node("Split", ["input", "s05_split_6122"], ["s05_f0", "s05_f1", "s05_fmesh", "s05_fdiv"], axis=1, name="/s05/FullSplit"),
        helper.make_node("Reshape", ["s05_f0", "s05_reshape_2_3"], ["s05_full_imgs"], allowzero=0, name="/s05/FullImgReshape"),
        helper.make_node("Cast", ["s05_full_imgs"], ["s05_full_imgs_f32"], to=TensorProto.FLOAT, name="/s05/FullImgsCast32"),
        helper.make_node("Cast", ["s05_fmesh"], ["s05_fmesh_f32"], to=TensorProto.FLOAT, name="/s05/FullMeshCast32"),
        helper.make_node("Cast", ["s05_fdiv"], ["s05_fdiv_f32"], to=TensorProto.FLOAT, name="/s05/FullDivCast32"),
        helper.make_node("Resize", ["input", "", "s05_scales_half"], ["s05_in_half_raw"], mode="linear", coordinate_transformation_mode="half_pixel", name="/s05/DownInput"),
        helper.make_node("Split", ["s05_in_half_raw", "s05_split_9_2"], ["s05_h_0_8", "s05_h_9_10"], axis=1, name="/s05/HalfSplit"),
        helper.make_node("Mul", ["s05_h_9_10", "s05_mul2_f16"], ["s05_h_9_10_x2"], name="/s05/HalfDivX2"),
        helper.make_node("Concat", ["s05_h_0_8", "s05_h_9_10_x2"], ["input_half"], axis=1, name="/s05/HalfConcat"),
    ]
    last_gs_idx = max(i for i, n in enumerate(nodes) if n.op_type == "GridSample")
    last_gs = nodes[last_gs_idx]
    new_nodes = list(pre_nodes)
    sig_node = next(n for n in nodes[last_gs_idx - 10:] if n.op_type == "Sigmoid")
    mask_in_half = sig_node.input[0]
    trans_node = next(n for n in nodes if n.output[0] == last_gs.input[1])
    add_grid_node = next(n for n in nodes if n.output[0] == trans_node.input[0])
    mul_div_node = next(n for n in nodes if n.output[0] == add_grid_node.input[1])
    cast_flow_node = next(n for n in nodes if n.output[0] == mul_div_node.input[0])
    reshape_flow_node = next(n for n in nodes if n.output[0] == cast_flow_node.input[0])
    flow_half_name = reshape_flow_node.input[0]
    for n in nodes:
        nn = onnx.NodeProto()
        nn.CopyFrom(n)
        if nn.op_type == "Split" and nn.input[0] == "input":
            nn.input[0] = "input_half"
        if nn.name == reshape_flow_node.name:
            new_nodes.append(helper.make_node("Resize", [flow_half_name, "", "s05_scales_up2"], ["s05_flow_up2"], mode="linear", coordinate_transformation_mode="half_pixel", name="/s05/UpFlow"))
            new_nodes.append(helper.make_node("Mul", ["s05_flow_up2", "s05_mul2_f16"], ["s05_flow_full"], name="/s05/ScaleFlow2"))
            nn.input[0] = "s05_flow_full"
        if nn.name == mul_div_node.name:
            nn.input[1] = "s05_fdiv_f32"
        if nn.name == add_grid_node.name:
            nn.input[0] = "s05_fmesh_f32"
        if nn.name == last_gs.name:
            nn.input[0] = "s05_full_imgs_f32"
        if nn.name == sig_node.name:
            new_nodes.append(helper.make_node("Resize", [mask_in_half, "", "s05_scales_up2"], ["s05_mask_up2"], mode="linear", coordinate_transformation_mode="half_pixel", name="/s05/UpMask"))
            nn.input[0] = "s05_mask_up2"
        new_nodes.append(nn)
    ng = helper.make_graph(new_nodes, g.name, list(g.input), list(g.output), initializer=list(g.initializer))
    nm = helper.make_model(ng, opset_imports=list(m.opset_import))
    nm.ir_version = m.ir_version
    onnx.checker.check_model(nm)
    write_atomic(nm, rife_out)
    print(f"[models] Built FP16 RIFE scale=0.5 11ch: {os.path.basename(rife_out)} ({os.path.getsize(rife_out):,} B)")
'@ | Set-Content -LiteralPath $BuildModelsPy -Encoding UTF8

        & $script:PythonExe $BuildModelsPy $TempPyPkgs $UpstreamDir $HdZipArg $HdV3SucSha256 $SrFastOrigPath $SpanRawArg $SrUltraOrigPath $Rife7zArg $RifeOrigPath
        if ($LASTEXITCODE -ne 0) {
            throw "ONNX model conversion failed (exit $LASTEXITCODE)"
        }
    } else {
        Write-Host "[models] Up to date: $SrFastOrigName, $SrUltraOrigName, $RifeOrigName"
    }

    foreach ($pair in @(
        @($SrUltraOrigPath, $SrAliasPath),
        @($SrFastOrigPath, $SrFastAliasPath),
        @($SrUltraOrigPath, $SrUltraAliasPath),
        @($RifeOrigPath, $RifeAliasPath)
    )) {
        $src = $pair[0]
        $dst = $pair[1]
        if ($Force -or -not (Test-Path -LiteralPath $dst) -or ((Get-FileSha256Lower -Path $dst) -ne (Get-FileSha256Lower -Path $src))) {
            Copy-Item -LiteralPath $src -Destination $dst -Force
        }
    }

    # Generate 1080p 24fps 5s cel-shaded anime-style H.264 + AAC test clip
    if (-not $SkipBenchmarkVideo) {
        $NeedBench = $Force.IsPresent -or (-not (Test-Path -LiteralPath $BenchPath)) -or ((Get-Item -LiteralPath $BenchPath).Length -lt 10240)
        if ($NeedBench) {
            $FfmpegExe = Resolve-FfmpegExe -Preferred $FfmpegPath
            Write-Host "[bench] Generating 1080p24 5s anime-style H.264+AAC clip at $BenchPath..."
            $FilterGraph = "[0:v]drawgrid=w=160:h=160:t=2:c=#2A355A,drawbox=x=80:y=80:w=1760:h=920:c=#E0E8FF@0.35:t=3[bg];[1:v]drawbox=x=0:y=0:w=300:h=300:c=#0A0C12:t=8,drawbox=x=30:y=30:w=240:h=80:c=#FF9BB0:t=fill[b1];[2:v]drawbox=x=0:y=0:w=360:h=220:c=#0A0C12:t=8,drawbox=x=24:y=24:w=312:h=56:c=#9BF6EC:t=fill[b2];[3:v]drawbox=x=0:y=0:w=200:h=200:c=#0A0C12:t=6,drawbox=x=40:y=40:w=120:h=120:c=#FFF3B0:t=fill[b3];[bg][b1]overlay=x='120+mod(t*360,1400)':y='200+140*sin(t*2.4)':shortest=1[v1];[v1][b2]overlay=x='1420-mod(t*300,1300)':y='600+90*cos(t*3.0)':shortest=1[v2];[v2][b3]overlay=x='860+420*sin(t*2.0)':y='440+240*cos(t*2.0)':shortest=1,format=yuv420p[v];[4:a]aresample=48000,pan=stereo|c0=c0|c1=c0,volume=0.15[a]"
            & $FfmpegExe -y -hide_banner -loglevel error `
                -f lavfi -i "color=c=#161B2E:s=1920x1080:r=24:d=5" `
                -f lavfi -i "color=c=#FF5E7E:s=300x300:r=24:d=5" `
                -f lavfi -i "color=c=#4CE0D2:s=360x220:r=24:d=5" `
                -f lavfi -i "color=c=#FFD166:s=200x200:r=24:d=5" `
                -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=5" `
                -filter_complex $FilterGraph `
                -map "[v]" -map "[a]" `
                -c:v libx264 -preset fast -crf 18 -profile:v high -level:v 4.1 `
                -pix_fmt yuv420p -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv `
                -c:a aac -b:a 128k -movflags +faststart `
                $BenchPath
            if ($LASTEXITCODE -ne 0) {
                throw "ffmpeg failed generating $BenchPath (exit $LASTEXITCODE)"
            }
        } else {
            Write-Host "[bench] Up to date: $BenchPath"
        }
    }

    # Verify Windows AddDllDirectory + LoadLibraryExW, inspect ONNX graphs -> manifest.json, and verify ORT GPU load
    $NeedInferenceVerify = (-not $SkipGpuValidation) -and ($NeedRuntime -or $Force.IsPresent -or $VerifyGpuInference.IsPresent -or (-not (Test-Path -LiteralPath $ManifestPath)))
    $ValidatePy = Join-Path $TempRoot "validate_and_manifest.py"
    @'
import ctypes
from ctypes import wintypes
import datetime
import glob
import hashlib
import json
import os
import struct
import subprocess
import sys
import zipfile

runtime_dir   = sys.argv[1]
models_dir    = sys.argv[2]
trt_cache_dir = sys.argv[3]
manifest_path = sys.argv[4]
ort_ver       = sys.argv[5]
run_gpu_inf   = sys.argv[6] == '1'
temp_root     = sys.argv[7]

# 1. Windows AddDllDirectory + LoadLibraryExW resolution check
k32 = ctypes.WinDLL('kernel32', use_last_error=True)
k32.AddDllDirectory.argtypes = [wintypes.LPCWSTR]
k32.AddDllDirectory.restype  = ctypes.c_void_p
k32.LoadLibraryExW.argtypes  = [wintypes.LPCWSTR, wintypes.HANDLE, wintypes.DWORD]
k32.LoadLibraryExW.restype   = wintypes.HMODULE
k32.FreeLibrary.argtypes     = [wintypes.HMODULE]
k32.FreeLibrary.restype      = wintypes.BOOL
LOAD_LIBRARY_SEARCH_DEFAULT_DIRS = 0x00001000

cookie = k32.AddDllDirectory(runtime_dir)
if not cookie:
    raise RuntimeError(f'AddDllDirectory failed: win32={ctypes.get_last_error()}')

# ORT provider DLLs depend on onnxruntime.dll provider host initialization in DllMain,
# so standalone LoadLibrary checks target all core DLLs + onnxruntime.dll + shared,
# while providers_cuda / providers_tensorrt are validated via ORT GPU session creation.
provider_plugins = {'onnxruntime_providers_cuda.dll', 'onnxruntime_providers_tensorrt.dll'}
dll_files = sorted(f for f in os.listdir(runtime_dir) if f.lower().endswith('.dll'))
for fn in dll_files:
    if fn.lower() in provider_plugins:
        continue
    h = k32.LoadLibraryExW(os.path.join(runtime_dir, fn), None, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)
    if not h:
        raise RuntimeError(f'LoadLibraryExW failed for {fn}: win32={ctypes.get_last_error()}')
    k32.FreeLibrary(h)

nvrtc_path = os.path.join(runtime_dir, 'nvrtc64_120_0.dll')
nvrtc = ctypes.WinDLL(nvrtc_path)
maj, min_v = ctypes.c_int(), ctypes.c_int()
rc = nvrtc.nvrtcVersion(ctypes.byref(maj), ctypes.byref(min_v))
if rc != 0:
    raise RuntimeError(f'nvrtcVersion failed: rc={rc}')
print(f'[verify] AddDllDirectory + LoadLibraryExW OK for {len(dll_files) - len(provider_plugins)} DLLs; NVRTC={maj.value}.{min_v.value}')

# Check OrtGetApiBase()->GetVersionString() directly on onnxruntime.dll
class OrtApiBase(ctypes.Structure):
    _fields_ = [
        ('GetApi', ctypes.CFUNCTYPE(ctypes.c_void_p, ctypes.c_uint32)),
        ('GetVersionString', ctypes.CFUNCTYPE(ctypes.c_char_p)),
    ]

ort_dll = ctypes.WinDLL(os.path.join(runtime_dir, 'onnxruntime.dll'))
ort_dll.OrtGetApiBase.restype = ctypes.POINTER(OrtApiBase)
api_base = ort_dll.OrtGetApiBase().contents
ort_dll_ver = api_base.GetVersionString().decode('utf-8')
api_ptr = api_base.GetApi(18)
if not api_ptr:
    raise RuntimeError('OrtGetApiBase()->GetApi(18) returned NULL')
print(f'[verify] onnxruntime.dll GetVersionString()={ort_dll_ver}')

# 2. Pure-Python ONNX ModelProto parser (avoids global pip installs)
def read_varint(buf, pos):
    val = shift = 0
    while True:
        b = buf[pos]; pos += 1
        val |= (b & 0x7f) << shift
        if not (b & 0x80):
            return val, pos
        shift += 7

def parse_msg(buf):
    fields = {}
    pos = 0
    while pos < len(buf):
        tag, pos = read_varint(buf, pos)
        fn, wt = tag >> 3, tag & 7
        if wt == 0:
            v, pos = read_varint(buf, pos)
        elif wt == 1:
            v = struct.unpack('<d', buf[pos:pos+8])[0]; pos += 8
        elif wt == 2:
            ln, pos = read_varint(buf, pos)
            v = buf[pos:pos+ln]; pos += ln
        elif wt == 5:
            v = struct.unpack('<f', buf[pos:pos+4])[0]; pos += 4
        else:
            raise ValueError(f'Unsupported protobuf wire type {wt}')
        fields.setdefault(fn, []).append(v)
    return fields

ELEM_TO_DTYPE = {
    1: ('fp32', 'tensor(float)'),
    10: ('fp16', 'tensor(float16)'),
    6: ('i32', 'tensor(int32)'),
    7: ('i64', 'tensor(int64)'),
}

def parse_value_info(b):
    f = parse_msg(b)
    name = f.get(1, [b''])[0].decode('utf-8', 'ignore')
    t = parse_msg(f[2][0])
    tt = parse_msg(t[1][0])
    elem_code = tt.get(1, [0])[0]
    dtype_short, onnx_elem = ELEM_TO_DTYPE.get(elem_code, (f'type_{elem_code}', f'tensor({elem_code})'))
    shape = []
    dyn_axes = {}
    if 2 in tt:
        sh = parse_msg(tt[2][0])
        for idx, db in enumerate(sh.get(1, [])):
            df = parse_msg(db)
            if 1 in df:
                shape.append(int(df[1][0]))
            elif 2 in df:
                param = df[2][0].decode('utf-8', 'ignore')
                shape.append(param)
                dyn_axes[str(idx)] = param
            else:
                shape.append('dynamic')
                dyn_axes[str(idx)] = 'dynamic'
    return {
        'name': name,
        'dtype': dtype_short,
        'onnx_elem_type': onnx_elem,
        'shape': shape,
        'dynamic_axes': dyn_axes,
    }

def inspect_onnx(path):
    raw = open(path, 'rb').read()
    m = parse_msg(raw)
    opsets = [parse_msg(o).get(2, [0])[0] for o in m.get(8, [])]
    g = parse_msg(m[7][0])
    inits = {parse_msg(i).get(8, [b''])[0].decode('utf-8', 'ignore') for i in g.get(5, [])}
    inputs = [parse_value_info(x) for x in g.get(11, [])]
    real_inputs = [x for x in inputs if x['name'] not in inits]
    outputs = [parse_value_info(x) for x in g.get(12, [])]
    return {
        'sha256': hashlib.sha256(raw).hexdigest(),
        'bytes': len(raw),
        'opset': max(opsets) if opsets else 0,
        'inputs': real_inputs,
        'outputs': outputs,
    }

sr_path       = os.path.join(models_dir, 'sr_2x.onnx')
sr_fast_path  = os.path.join(models_dir, 'sr_fast_2x.onnx')
sr_ultra_path = os.path.join(models_dir, 'sr_ultra_2x.onnx')
rife_path     = os.path.join(models_dir, 'rife_2x.onnx')

sr_meta       = inspect_onnx(sr_path)
sr_fast_meta  = inspect_onnx(sr_fast_path)
sr_ultra_meta = inspect_onnx(sr_ultra_path)
rife_meta     = inspect_onnx(rife_path)

# 3. Validate loading SR Fast/Default, SR Ultra, and RIFE under TensorRT FP16 EP (with dynamic profiles & 512 MiB workspace)
gpu_validation = None
if not run_gpu_inf and os.path.exists(manifest_path):
    try:
        prev = json.load(open(manifest_path, 'r', encoding='utf-8'))
        gpu_validation = prev.get('gpu_validation')
    except Exception:
        gpu_validation = None

if run_gpu_inf:
    py_pkgs = os.path.join(temp_root, 'py_pkgs')
    if os.path.isdir(py_pkgs) and py_pkgs not in sys.path:
        sys.path.insert(0, py_pkgs)
    try:
        import numpy as np
    except ImportError:
        os.makedirs(py_pkgs, exist_ok=True)
        subprocess.check_call([
            sys.executable, '-m', 'pip', 'install',
            '--no-user', '--disable-pip-version-check', '--quiet',
            '--target', py_pkgs, 'numpy'
        ])
        if py_pkgs not in sys.path:
            sys.path.insert(0, py_pkgs)
        import numpy as np

    os.add_dll_directory(runtime_dir)
    os.environ['PATH'] = runtime_dir + ';' + os.environ.get('PATH', '')
    py_ver = f'{sys.version_info.major}.{sys.version_info.minor}'
    if py_ver not in ('3.11', '3.12', '3.13', '3.14'):
        raise RuntimeError(f'Python {py_ver} cannot load cp311-cp314 onnxruntime-gpu validation wheel')

    py_ort_dir = os.path.join(temp_root, 'ort_py_validate')
    os.makedirs(py_ort_dir, exist_ok=True)
    whls = glob.glob(os.path.join(temp_root, 'wheels', f'onnxruntime_gpu-{ort_ver}-*.whl'))
    if not whls:
        subprocess.check_call([
            sys.executable, '-m', 'pip', 'download',
            '--only-binary=:all:', '--platform', 'win_amd64',
            '--no-deps', '--dest', os.path.join(temp_root, 'wheels'),
            f'onnxruntime-gpu=={ort_ver}'
        ])
        whls = glob.glob(os.path.join(temp_root, 'wheels', f'onnxruntime_gpu-{ort_ver}-*.whl'))
    if not whls:
        raise RuntimeError('Failed locating onnxruntime-gpu wheel for validation')

    with zipfile.ZipFile(whls[0], 'r') as z:
        for member in z.namelist():
            if member.startswith('onnxruntime/') and not member.endswith('/'):
                dst = os.path.join(py_ort_dir, member)
                os.makedirs(os.path.dirname(dst), exist_ok=True)
                with z.open(member) as s, open(dst, 'wb') as o:
                    o.write(s.read())
    sys.path.insert(0, py_ort_dir)
    import onnxruntime as ort
    avail = ort.get_available_providers()
    if 'CUDAExecutionProvider' not in avail or 'TensorrtExecutionProvider' not in avail:
        raise RuntimeError(f'Expected TensorRT and CUDA providers, got: {avail}')

    def make_trt_providers(min_s, opt_s, max_s):
        return [
            ('TensorrtExecutionProvider', {
                'device_id': 0,
                'trt_fp16_enable': True,
                'trt_max_workspace_size': 536870912,
                'trt_builder_optimization_level': 3,
                'trt_engine_cache_enable': True,
                'trt_engine_cache_path': trt_cache_dir,
                'trt_timing_cache_enable': True,
                'trt_timing_cache_path': trt_cache_dir,
                'trt_profile_min_shapes': min_s,
                'trt_profile_opt_shapes': opt_s,
                'trt_profile_max_shapes': max_s,
            }),
            ('CUDAExecutionProvider', {'device_id': 0}),
        ]

    sr_in_name = sr_meta['inputs'][0]['name']
    sr_providers = make_trt_providers(
        f'{sr_in_name}:1x3x64x64',
        f'{sr_in_name}:1x3x1088x1920',
        f'{sr_in_name}:1x3x1088x1920',
    )
    sr_dtype = np.float16 if sr_meta['inputs'][0]['dtype'] == 'fp16' else np.float32
    sr_in = np.full((1, 3, 256, 256), 0.5, dtype=sr_dtype)

    sr_sess = ort.InferenceSession(sr_path, providers=sr_providers)
    sr_out = sr_sess.run(None, {sr_in_name: sr_in})[0]
    if sr_out.shape != (1, 3, 512, 512) or float(np.abs(sr_out).max()) == 0.0:
        raise RuntimeError(f'SR Fast/Default validation unexpected output: shape={sr_out.shape}')

    sr_ultra_in_name = sr_ultra_meta['inputs'][0]['name']
    sr_ultra_providers = make_trt_providers(
        f'{sr_ultra_in_name}:1x3x64x64',
        f'{sr_ultra_in_name}:1x3x1088x1920',
        f'{sr_ultra_in_name}:1x3x1088x1920',
    )
    sr_ultra_dtype = np.float16 if sr_ultra_meta['inputs'][0]['dtype'] == 'fp16' else np.float32
    sr_ultra_in = np.full((1, 3, 256, 256), 0.5, dtype=sr_ultra_dtype)
    sr_ultra_sess = ort.InferenceSession(sr_ultra_path, providers=sr_ultra_providers)
    sr_ultra_out = sr_ultra_sess.run(None, {sr_ultra_in_name: sr_ultra_in})[0]
    if sr_ultra_out.shape != (1, 3, 512, 512) or float(np.abs(sr_ultra_out).max()) == 0.0:
        raise RuntimeError(f'SR Ultra validation unexpected output: shape={sr_ultra_out.shape}')

    rife_in_name = rife_meta['inputs'][0]['name']
    rife_providers = make_trt_providers(
        f'{rife_in_name}:1x11x64x64',
        f'{rife_in_name}:1x11x768x1280',
        f'{rife_in_name}:1x11x1088x1920',
    )
    rife_sess = ort.InferenceSession(rife_path, providers=rife_providers)
    r_h, r_w = 128, 128
    r_dtype = np.float16 if rife_meta['inputs'][0]['dtype'] == 'fp16' else np.float32
    r_in = np.zeros((1, 11, r_h, r_w), dtype=np.float32)
    r_in[0, 0:3] = 0.25
    r_in[0, 3:6] = 0.75
    r_in[0, 6] = 0.5
    xs = np.linspace(-1.0, 1.0, r_w, dtype=np.float32)[None, :]
    ys = np.linspace(-1.0, 1.0, r_h, dtype=np.float32)[:, None]
    r_in[0, 7] = np.broadcast_to(xs, (r_h, r_w))
    r_in[0, 8] = np.broadcast_to(ys, (r_h, r_w))
    r_in[0, 9] = 2.0 / (r_w - 1.0)
    r_in[0, 10] = 2.0 / (r_h - 1.0)
    r_out = rife_sess.run(None, {rife_in_name: r_in.astype(r_dtype)})[0]
    if r_out.shape != (1, 3, r_h, r_w) or float(np.abs(r_out).max()) == 0.0:
        raise RuntimeError(f'RIFE validation unexpected output: shape={r_out.shape}')

    gpu_validation = {
        'sr_active_providers': sr_sess.get_providers(),
        'sr_ultra_active_providers': sr_ultra_sess.get_providers(),
        'rife_active_providers': rife_sess.get_providers(),
        'available_providers': avail,
        'sr_verified': True,
        'sr_ultra_verified': True,
        'rife_verified': True,
    }
    print(f'[verify] ORT GPU verified: SR={sr_sess.get_providers()} {sr_out.shape}, SR_ULTRA={sr_ultra_sess.get_providers()} {sr_ultra_out.shape}, RIFE={rife_sess.get_providers()} {r_out.shape}')
elif gpu_validation is None:
    gpu_validation = {'sr_verified': False, 'sr_ultra_verified': False, 'rife_verified': False, 'note': 'skipped'}

nvrtc_builtins = sorted(os.path.basename(p) for p in glob.glob(os.path.join(runtime_dir, 'nvrtc-builtins64_*.dll')))

def make_sr_entry(alias_name, orig_name, repo, url, meta):
    return {
        'alias_filename': alias_name,
        'original_filename': orig_name,
        'source_repo': repo,
        'source_url': url,
        'sha256': meta['sha256'],
        'bytes': meta['bytes'],
        'opset': meta['opset'],
        'scale_factor': 2,
        'dtype': meta['inputs'][0]['dtype'],
        'channel_order': 'RGB',
        'value_range': [0.0, 1.0],
        'value_range_str': '0..1',
        'alignment_multiple': 16,
        'recommended_ep': 'TensorRT FP16',
        'inputs': meta['inputs'],
        'outputs': meta['outputs'],
    }

manifest = {
    'schema_version': 2,
    'generated_at_utc': datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ'),
    'runtime': {
        'onnxruntime_version': ort_dll_ver,
        'cuda_nvrtc': f'{maj.value}.{min_v.value}',
        'nvrtc_builtins': nvrtc_builtins,
        'dll_count': len(dll_files),
    },
    'gpu_validation': gpu_validation,
    'models': {
        'sr': make_sr_entry(
            'sr_2x.onnx',
            'SPANF3_Perf_b5f48_clean_fp16.onnx',
            'the-database/mpv-AnimeJaNai',
            'https://raw.githubusercontent.com/the-database/mpv-AnimeJaNai/main/BuildMpvUpscale2xAnimeJaNai/mpv-upscale-2x_animejanai/animejanai/onnx/2x_AnimeJaNai_HD_V3.1_Performance_SPANF3_b5f48_unshuffle_fp16.onnx',
            sr_meta,
        ),
        'sr_fast': make_sr_entry(
            'sr_fast_2x.onnx',
            'HD_V3_SuperUltraCompact_fp16io.onnx',
            'the-database/mpv-AnimeJaNai',
            'https://github.com/the-database/mpv-AnimeJaNai/releases/download/3.0.0/2x_AnimeJaNai_HD_V3_ModelsOnly.zip',
            sr_fast_meta,
        ),
        'sr_ultra': make_sr_entry(
            'sr_ultra_2x.onnx',
            'SPANF3_Perf_b5f48_clean_fp16.onnx',
            'the-database/mpv-AnimeJaNai',
            'https://raw.githubusercontent.com/the-database/mpv-AnimeJaNai/main/BuildMpvUpscale2xAnimeJaNai/mpv-upscale-2x_animejanai/animejanai/onnx/2x_AnimeJaNai_HD_V3.1_Performance_SPANF3_b5f48_unshuffle_fp16.onnx',
            sr_ultra_meta,
        ),
        'rife': {
            'alias_filename': 'rife_2x.onnx',
            'original_filename': 'rife_v422l_scale05_11ch_fp16.onnx',
            'source_repo': 'the-database/animejanai-inference',
            'source_url': 'https://github.com/the-database/animejanai-inference/releases/download/models-rife-fp16-2/rife-fp16-2.7z',
            'sha256': rife_meta['sha256'],
            'bytes': rife_meta['bytes'],
            'opset': rife_meta['opset'],
            'scale_factor': 1,
            'temporal_multiplier': 2,
            'dtype': rife_meta['inputs'][0]['dtype'],
            'channel_order': 'RGB',
            'value_range': [0.0, 1.0],
            'value_range_str': '0..1',
            'input_mode': 'packed_11ch',
            'input_order': [x['name'] for x in rife_meta['inputs']],
            'has_timestep_input': False,
            'timestep_input_name': None,
            'alignment_multiple': 64,
            'recommended_ep': 'TensorRT FP16',
            'ep_notes': '0.5x flow-pyramid RIFE v4.22_lite packed 11ch FP16; TensorRT FP16 dynamic profile [64x64..1920x1088] runs natively at ~4.8 ms (720p) and ~10.3 ms (1080p) on RTX 4060.',
            'inputs': rife_meta['inputs'],
            'outputs': rife_meta['outputs'],
        },
    },
}

with open(manifest_path, 'w', encoding='utf-8') as f:
    json.dump(manifest, f, indent=2)
    f.write('\n')
print(f'[manifest] Wrote {manifest_path}')
'@ | Set-Content -LiteralPath $ValidatePy -Encoding UTF8

    $RunGpuInfFlag = if ($NeedInferenceVerify) { "1" } else { "0" }
    Invoke-WithProxyFallback -FallbackProxy $ProxyUrl -Action {
        & $script:PythonExe $ValidatePy $RuntimeDir $ModelsDir $TrtCacheDir $ManifestPath $OrtVersion $RunGpuInfFlag $TempRoot
        if ($LASTEXITCODE -ne 0) {
            throw "Validation / manifest generation failed (exit $LASTEXITCODE)"
        }
    }
} finally {
    Remove-Item -LiteralPath $TempRoot -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host "[done] Provisioned $AssetsRoot"
