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

    # Download real anime SR 2x and RIFE v4.26 2x ONNX models
    $SrOriginalName   = "realesr_animevideov3_x2.onnx"
    $SrUrl            = "https://huggingface.co/Gaurox/frameshift-models/resolve/main/upscale-video-onnx/realesr_animevideov3_x2.onnx"
    $SrSha256         = "b3c1b93492c7be8ca2c7b2eeadca311bf1adc709c296aa3ad14abfa7890e4a44"
    $SrOriginalPath   = Join-Path $ModelsDir $SrOriginalName
    $SrAliasPath      = Join-Path $ModelsDir "sr_2x.onnx"

    $RifeOriginalName = "rife_v426_x2.onnx"
    $RifeUrl          = "https://huggingface.co/Gaurox/frameshift-models/resolve/main/rife/rife_v426_x2.onnx"
    $RifeSha256       = "51dde376c8bd71baab7ffab7e436188b5493f8e5e0308b6b05b0f3c700ae2737"
    $RifeOriginalPath = Join-Path $ModelsDir $RifeOriginalName
    $RifeAliasPath    = Join-Path $ModelsDir "rife_2x.onnx"

    Ensure-DownloadedFile -Url $SrUrl   -Destination $SrOriginalPath   -ExpectedSha256 $SrSha256   -FallbackProxy $ProxyUrl -Overwrite:$Force
    Ensure-DownloadedFile -Url $RifeUrl -Destination $RifeOriginalPath -ExpectedSha256 $RifeSha256 -FallbackProxy $ProxyUrl -Overwrite:$Force

    if ($Force -or -not (Test-Path -LiteralPath $SrAliasPath) -or ((Get-FileSha256Lower -Path $SrAliasPath) -ne $SrSha256)) {
        Copy-Item -LiteralPath $SrOriginalPath -Destination $SrAliasPath -Force
    }
    if ($Force -or -not (Test-Path -LiteralPath $RifeAliasPath) -or ((Get-FileSha256Lower -Path $RifeAliasPath) -ne $RifeSha256)) {
        Copy-Item -LiteralPath $RifeOriginalPath -Destination $RifeAliasPath -Force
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

sr_path   = os.path.join(models_dir, 'sr_2x.onnx')
rife_path = os.path.join(models_dir, 'rife_2x.onnx')
sr_meta   = inspect_onnx(sr_path)
rife_meta = inspect_onnx(rife_path)

# 3. Validate loading both models in ONNX Runtime GPU cleanly (using temp unpacked ORT wheel)
gpu_validation = None
if not run_gpu_inf and os.path.exists(manifest_path):
    try:
        prev = json.load(open(manifest_path, 'r', encoding='utf-8'))
        gpu_validation = prev.get('gpu_validation')
    except Exception:
        gpu_validation = None

if run_gpu_inf:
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
    import numpy as np
    import onnxruntime as ort
    avail = ort.get_available_providers()
    if 'CUDAExecutionProvider' not in avail or 'TensorrtExecutionProvider' not in avail:
        raise RuntimeError(f'Expected TensorRT and CUDA providers, got: {avail}')

    sr_sess = ort.InferenceSession(sr_path, providers=[
        ('TensorrtExecutionProvider', {
            'device_id': 0,
            'trt_fp16_enable': True,
            'trt_engine_cache_enable': True,
            'trt_engine_cache_path': trt_cache_dir,
        }),
        ('CUDAExecutionProvider', {'device_id': 0}),
    ])
    sr_in = np.full((1, 3, 360, 640), 0.5, dtype=np.float32)
    sr_out = sr_sess.run(None, {sr_meta['inputs'][0]['name']: sr_in})[0]
    if sr_out.shape != (1, 3, 720, 1280) or float(np.abs(sr_out).max()) == 0.0:
        raise RuntimeError(f'SR validation unexpected output: shape={sr_out.shape}')

    rife_sess = ort.InferenceSession(rife_path, providers=[('CUDAExecutionProvider', {'device_id': 0})])
    r_in0 = np.full((1, 3, 64, 64), 0.25, dtype=np.float32)
    r_in1 = np.full((1, 3, 64, 64), 0.75, dtype=np.float32)
    r_out = rife_sess.run(None, {
        rife_meta['inputs'][0]['name']: r_in0,
        rife_meta['inputs'][1]['name']: r_in1,
    })[0]
    if r_out.shape != (1, 3, 64, 64) or float(np.abs(r_out).max()) == 0.0:
        raise RuntimeError(f'RIFE validation unexpected output: shape={r_out.shape}')

    gpu_validation = {
        'sr_active_providers': sr_sess.get_providers(),
        'rife_active_providers': rife_sess.get_providers(),
        'available_providers': avail,
        'sr_verified': True,
        'rife_verified': True,
    }
    print(f'[verify] ORT GPU verified: SR={sr_sess.get_providers()} {sr_out.shape}, RIFE={rife_sess.get_providers()} {r_out.shape}')
elif gpu_validation is None:
    gpu_validation = {'sr_verified': False, 'rife_verified': False, 'note': 'skipped'}

nvrtc_builtins = sorted(os.path.basename(p) for p in glob.glob(os.path.join(runtime_dir, 'nvrtc-builtins64_*.dll')))

manifest = {
    'schema_version': 1,
    'generated_at_utc': datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ'),
    'runtime': {
        'onnxruntime_version': ort_dll_ver,
        'cuda_nvrtc': f'{maj.value}.{min_v.value}',
        'nvrtc_builtins': nvrtc_builtins,
        'dll_count': len(dll_files),
    },
    'gpu_validation': gpu_validation,
    'models': {
        'sr': {
            'alias_filename': 'sr_2x.onnx',
            'original_filename': 'realesr_animevideov3_x2.onnx',
            'source_repo': 'Gaurox/frameshift-models',
            'source_url': 'https://huggingface.co/Gaurox/frameshift-models/resolve/main/upscale-video-onnx/realesr_animevideov3_x2.onnx',
            'sha256': sr_meta['sha256'],
            'bytes': sr_meta['bytes'],
            'opset': sr_meta['opset'],
            'scale_factor': 2,
            'dtype': sr_meta['inputs'][0]['dtype'],
            'channel_order': 'RGB',
            'value_range': [0.0, 1.0],
            'value_range_str': '0..1',
            'alignment_multiple': 16,
            'recommended_ep': 'TensorRT FP16',
            'inputs': sr_meta['inputs'],
            'outputs': sr_meta['outputs'],
        },
        'rife': {
            'alias_filename': 'rife_2x.onnx',
            'original_filename': 'rife_v426_x2.onnx',
            'source_repo': 'Gaurox/frameshift-models',
            'source_url': 'https://huggingface.co/Gaurox/frameshift-models/resolve/main/rife/rife_v426_x2.onnx',
            'sha256': rife_meta['sha256'],
            'bytes': rife_meta['bytes'],
            'opset': rife_meta['opset'],
            'scale_factor': 1,
            'temporal_multiplier': 2,
            'dtype': rife_meta['inputs'][0]['dtype'],
            'channel_order': 'RGB',
            'value_range': [0.0, 1.0],
            'value_range_str': '0..1',
            'input_mode': 'two_tensors',
            'input_order': [x['name'] for x in rife_meta['inputs']],
            'has_timestep_input': False,
            'timestep_input_name': None,
            'alignment_multiple': 64,
            'recommended_ep': 'CUDA EP',
            'ep_notes': 'Dynamic Shape/Range/GridSample ops may stall or partition under TensorRT without static profiles; CUDA EP runs natively at ~12 ms/frame (640x384).',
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
