# Danmaku CUDA Player (`app/cuda-player`) — AI 交接与当前状态存档

> 存档日期：2026-12-15
>
> 当前分支：`feat/cuda-player`（本地提交，**未执行 `git push`**）
>
> 最新合并内容：在 `6df3ac4d` 基线之上合并了 Track 1（FI+AI SR 协同 ROI 局部超分）与 Track 2（常驻 `bench:temporal` 时域回归 + 大运动遮挡去溢色/对手色域门控 + 低分补帧黑芯匹配），全部经 RTX 4060 串行 A/B 与实片 4K 放大图验收通过。

---

## 1. 当前总体状态

`app/cuda-player` 已完成画质增强、8通道 Anime4K `VL` 真实网络、TensorRT FP16 默认超分模型升级以及“AI 超分 + RIFE 补帧”协同管线重构，并完成了全量前后端检查、Rust 测试、静音 UI Smoke 与桌面正式发布包 (`tauri build`) 构建验证。

### 本机实测环境与运行时资产
- **GPU / 运行时**：NVIDIA GeForce RTX 4060；`%LOCALAPPDATA%\danmaku-cuda-player\models\manifest.json`（`schema_version: 2`，`onnxruntime 1.24.4`，CUDA NVRTC `12.9`）。
- **已验证 TensorRT FP16 Active Providers**：`sr`、`sr_ultra`、`rife` 均为 `["TensorrtExecutionProvider", "CUDAExecutionProvider", "CPUExecutionProvider"]`。
- **模型文件清单**（位于 `%LOCALAPPDATA%\danmaku-cuda-player\models\`）：
  - `sr_2x.onnx` (`728,690 B`)：指向 `SPANF3_Perf_b5f48_clean_fp16.onnx`（默认 `Quality` AI 超分）
  - `sr_ultra_2x.onnx` (`728,690 B`)：指向 `SPANF3_Perf_b5f48_clean_fp16.onnx`
  - `sr_fast_2x.onnx` (`96,437 B`)：指向 `HD_V3_SuperUltraCompact_fp16io.onnx`（高速回退 / `Fast`）
  - `rife_2x.onnx` (`9,783,482 B`)：指向 `rife_v422l_scale05_11ch_fp16.onnx`（`packed_11ch`，0.5x flow-pyramid RIFE v4.22_lite FP16）
- **桌面快捷方式与正式包**：
  - `C:\Users\Administrator\Desktop\danmaku-cuda-player.exe - 快捷方式.lnk` 指向 `app/cuda-player/target/release/danmaku-cuda-player.exe`。
  - **重要陷阱提醒**：必须使用 `corepack pnpm -C app/cuda-player tauri build`（或加 `--no-bundle`）构建桌面正式程序！直接运行 `cargo build --release` 会让 `tauri-build` 注入 `cargo:rustc-cfg=dev`，导致 `release/danmaku-cuda-player.exe` 启动时请求 `http://localhost:3061` 而报 `ERR_CONNECTION_REFUSED`。当前 `target/release/danmaku-cuda-player.exe`（`31,641,088 B`）及 NSIS/MSI 安装包已通过 `tauri build` 正确内置 `../dist` 并验证渲染正常。

---

## 2. 最新一轮已完成的核心改动

1. **8 通道 RGB Anime4K `VL` 网络 + `>2.4x` 级联放大**
   - [vl_weights.rs](crates/cuda-core/src/vl_weights.rs) & [lib.rs](crates/cuda-core/src/lib.rs)：从 `packages/upscale-engine/node_modules/anime4k-webgpu/lib/index.js` 原生提取并校验 `CNNVL`（8,796 floats）、`CNNSoftVL`（8,796 floats）、`CNNx2VL`（8,540 floats）、`DenoiseCNNx2VL`（8,540 floats），汇总为 `A4K_VL_WEIGHTS: [f32; 34672]`。
   - [video_ops.cu](crates/cuda-core/kernels/video_ops.cu) & [kernels.rs](crates/cuda-core/src/kernels.rs)：新增 8 个核函数（`a4k_half4_resample_f16`、`a4k_deband_f16`、`nchw_condition`、`a4k_cnn_vl_layer0_f16`、`a4k_cnn_vl_hidden_f16`、`a4k_cnn_vl_restore_out_f16`、`a4k_cnn_vl_upscale_x2_to_rgba8`、`a4k_cnn_vl_upscale_x2_to_f16`）。通过 `__shared__ float s_w[...]` 权重缓存 + `float4` 合并加载消除寄存器溢出，`Quality`/`Ultra` 走 8ch `VL` 网络，缩放 `> 2.4x` 时级联 `2x -> CNNx2M` 细化。

2. **底层色彩重建、去色带、抗振铃缩放与亚 LSB 抖动**
   - **亮度引导 4:2:0 UV 色度升采样**：`sample_yuv_1to1_pair_rgb` 与 `sample_yuv_rgb` 引入 luma-guided chroma gating，抑制高对比线条彩边/渗色。
   - **黄金角 IGN 自适应去色带**：`a4k_deband_f16` 与 `nchw_condition`（`dev_sinf` / `dev_cosf` / `dev_fractf` / `ign_noise`）消除渐变暗场色带。
   - **SSAA 降采样 + Catmull-Rom 严格防振铃**：`nchw_resize_sharpen_rgba8` 与 `a4k_half4_upscale_rgba8` 在降采样/小倍数区间启用 Mitchell-Netravali（`B=1/3, C=1/3`，`scale <= 2.20`）与对称 Hann-cosine SSAA（`scale > 2.20`），并用邻域 `[min, max]` 夹紧消除振铃白边。
   - **亚 LSB TPDF 抖动量化**：`write_rgba8_*_dithered` 通过 `tpdf_sub_lsb`（`|tpdf| <= 0.495 LSB`）平滑 8-bit 量化输出。

3. **AI 超分 Mode A/B/C/A+A/B+B/C+A 差异化 & 默认模型升级**
   - [manifest.rs](crates/ai-pipeline/src/manifest.rs) & [setup-cuda-runtime.ps1](scripts/setup-cuda-runtime.ps1)：将 `models.sr`（`sr_2x.onnx` / `Default` / `Quality`）从 `HD_V3_SuperUltraCompact_fp16io.onnx`（96 KB）升级为 `SPANF3_Perf_b5f48_clean_fp16.onnx`（728 KB，`sha256: 6ca3fc0459c784a09bcdaaa7c390561a61b9361cec8c4234c39743fdfd142eba`）；保留 `HD_V3_SuperUltraCompact_fp16io.onnx` 作为 `sr_fast_2x.onnx`。
   - [pipeline.rs](src-tauri/src/pipeline.rs)：新增 `nchw_conditioning_for_enhance`、`prepare_conditioned_sr_input` 与校准后非零 `cuda_sharpen_for_enhance`，接入全部 AI SR 路径（`render_decoded_to_rgba_clean`、Path A、`emit_rife_tensor`、`emit_native_keyframe_ai_sr`），使 TensorRT SR 在推理前后真实响应 Mode A/B/C/A+A/B+B/C+A。

4. **“超分 + 补帧”混合管线三项关键重构（`pipeline.rs`）**
   - **关键帧优先混合超分（Keyframe-Priority Hybrid SR）**：`AI SR + FI` 超出预算时，`subframe_use_ai_sr` 降阶至高速 CUDA Anime4K，同时保留 `keyframe_use_ai_sr = true`（`Hybrid AI+Anime4K ... (SR auto)`）。
   - **低分辨率补帧不伤关键帧清晰度**：当 `FI Resolution` 将 `rife_curr_buf` 降至 `480p`/`720p`（`proc_w < decoded.width || proc_h < decoded.height`）时，关键帧由 `emit_native_keyframe_ai_sr` 直接从原始解码分辨率执行 AI 超分。
   - **`4x` 补帧直推连续时间步**：当 `fi_mult == 4` 且 `supports_continuous_timestep()` 为真时，直接由 `(prev_ptr, curr_ptr)` 推理 `t = 0.25, 0.50, 0.75`，消除递归中点二次光流模糊。

---

## 3. 已验证指标与测试结果

> 2026-12-15 新增帧节奏回归检查：改动 FI、播放时钟、等待策略或呈现后，发布前单独运行 `corepack pnpm -C app/cuda-player bench:pacing`。六组必须全部通过，勿与其他 GPU 任务并行。指标、阈值和初始基线见 [PERF_TRIALS.md](PERF_TRIALS.md#帧节奏回归门槛)。
>
> 改动补帧、超分、缩放或静态细节保护时，另行运行 `corepack pnpm -C app/cuda-player bench:flicker`，确认[画面内字幕闪烁回归](PERF_TRIALS.md#画面内字幕闪烁回归)九组通过。帧时间稳定不代表笔画亮度稳定。
>
> 4K/8× 超分同时开补帧的移动轮廓另用 `corepack pnpm -C app/cuda-player bench:edges` 验证。16×、32× 的 8K 输出条件及测试数据见 `PERF_TRIALS.md`。
>
> 多帧时域连贯性（关键帧-插帧黑芯呼吸、静态背景闪烁、大运动高对比遮挡溢色与重影）另用 `corepack pnpm -C app/cuda-player bench:temporal` 验证；FI + AI SR 零误差 ROI 协同用 `cargo test --manifest-path "app/cuda-player/Cargo.toml" -p danmaku-cuda-player --test fi_sr_roi -- --test-threads=1` 验证。

### 3.1 测试与构建基线
- **Rust 全工作区测试**（`cargo test --manifest-path "app/cuda-player/Cargo.toml" --workspace -- --test-threads=1`）：
  - 总计：`116 passed; 0 failed; 1 ignored`（`subtitle::speech::tests::real_detector_finds_speech` 需外部模型故按预期 ignored）
  - 分 crate：`ai-pipeline` 13 passed、`cuda-core` 2 unit + 17 `gpu_kernels` passed、`cuda-types` 1 passed、`d3d11-present` 6 `rtx4060_interop` passed、`danmaku-cuda-player` lib 59 passed (1 ignored)、`nvdec` 11 unit + 7 `nvdec_e2e` passed。
- **前端检查与测试**：
  - `corepack pnpm -C app/cuda-player lint:ci`：110 个文件，0 修复
  - `corepack pnpm -C app/cuda-player type-check`：通过
  - `corepack pnpm -C app/cuda-player test`（`vitest run`）：24 个测试文件 / 238 个用例全部通过
  - `corepack pnpm -C app/cuda-player test:smoke`（静音模式）：`ALL CUDA-PLAYER FULL-PARITY UI SMOKE CHECKS PASSED`
- **桌面安装包构建**：
  - `corepack pnpm -C app/cuda-player tauri build`：通过（生成 `target/release/danmaku-cuda-player.exe`、`Danmaku CUDA Player_0.0.1_x64-setup.exe`、`Danmaku CUDA Player_0.0.1_x64_en-US.msi`），并经 `--muted` 实测窗口与 WebView UI 渲染通过。

### 3.2 RTX 4060 实测速度与画质数据
- **CUDA Kernels（`1080p -> 4K` / `2K`）**：
  - `nv12_to_rgba8`: `0.5449 ms` (`1835.3 fps`) | `nv12_to_nchw_f16`: `0.0647 ms` (`15456.5 fps`) | `nchw_f16_to_rgba8`: `0.4098 ms` (`2440.5 fps`)
  - `Anime4K Fast (1080p -> 4K)`: `1.3810 - 1.7643 ms` (`566.8 - 724.1 fps`)
  - `Anime4K Balanced 4ch M (1080p -> 4K)`: `2.9452 - 3.3679 ms` (`296.9 - 339.5 fps`)
  - `Anime4K Balanced 4ch M (1080p -> 2K)`: `3.9862 - 4.3922 ms` (`227.7 - 250.9 fps`)
  - `Anime4K Quality 8ch VL (1080p -> 4K)`: Mode A/B/A+A/B+B/C+A `18.9318 - 19.4246 ms` (`51.5 - 52.8 fps`)；Mode C `9.4007 ms` (`106.4 fps`)
  - `Anime4K Ultra VL + 2x M refine (1080p -> 4K)`: `29.3988 - 30.0531 ms` (`33.3 - 34.0 fps`)
- **TensorRT FP16 SR（`360p / 720p / 1080p`）**：
  - `HD_V3_SuperUltraCompact_fp16io`: `2.93 / 11.58 / 26.23 ms` (`341.1 / 86.3 / 38.1 fps`)
  - `SPANF3_Perf_b5f48_clean_fp16`: `3.26 / 13.42 / 30.32 ms` (`306.9 / 74.5 / 33.0 fps`)
  - `realesr_animevideov3_x2`: `13.70 / 52.41 / 119.39 ms` (`73.0 / 19.1 / 8.4 fps`)
- **真实番剧（《魔法使借贷公司》#1500，`960x540 -> 1920x1080`，GT `mean=76.1`）**：
  - `SPANF3 [Raw RGB]`: `PSNR=36.541 dB | SSIM=0.9987 | sharp=6.3 | 8.16 ms`
  - `SPANF3 [Conditioned ModeA RGB]`: `PSNR=36.267 dB | SSIM=0.9986 | sharp=6.5 | 6.58 ms`
  - `RealESR_AnimeVideoV3`: `PSNR=30.369 dB | SSIM=0.9955 | sharp=6.9 | 35.47 ms`
  - `Anime4K Quality (VL 8ch RGB)`: `PSNR=32.532 dB | SSIM=0.9969 | sharp=6.7 | 9.36 ms`
  - `Anime4K Balanced (M 4ch)`: `PSNR=34.332 dB | SSIM=0.9973 | sharp=6.8`

---

## 4. 接手 AI 必读规范与工作区遗留项

1. **Windows Shell & 静音规范**：
   - 任何命令前先初始化 UTF-8：
     ```powershell
     [Console]::InputEncoding  = [Text.UTF8Encoding]::new($false)
     [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
     chcp 65001 > $null
     ```
   - PowerShell 5.1 禁用 `&&`/`||` 及 `rg`，请用 `;` + `$LASTEXITCODE` 和 `Select-String`。
   - **静音运行**：运行播放器、e2e 或音频相关测试时必须设置 `$env:CUDA_PLAYER_MUTE = "1"`、`$env:NVDEC_TEST_MUTE = "1"`，启动 exe 加 `--muted`，结束后确认 `Get-Process danmaku*` 无残留。
2. **未推送 & 未跟踪文件提醒**：
   - 当前所有修改仅在本地分支 `feat/cuda-player` 提交，**不要私自执行 `git push`**。
   - `app/player/e2e/` 目录下存在 23 个历史遗留的未跟踪脚本（如 `a4k-cost.mjs`、`scratch-*.mjs`、`ui-survey.mjs`），**请保持其未跟踪状态，勿修改或提交**。
   - 根工作区 `git worktree list` 中仍挂着历史 swarm 调试遗留 worktree（`swarm-ai-eng-*`、`swarm-cuda-eng-*` 等），主仓工作在 `app/cuda-player` 内，互不干扰。
3. **日常高频命令速查**：
   ```powershell
   # Rust 全量测试（必须 --test-threads=1，避免多线程争抢 GPU / NVDEC 上下文）
   cargo test --manifest-path "app/cuda-player/Cargo.toml" --workspace -- --test-threads=1

   # 前端检查 + 单测 + Smoke
   corepack pnpm -C app/cuda-player lint:ci
   corepack pnpm -C app/cuda-player type-check
   corepack pnpm -C app/cuda-player test
   corepack pnpm -C app/cuda-player test:smoke

   # 构建桌面端可双击运行的正式版本（务必用 tauri build，不要单独 cargo build --release）
   corepack pnpm -C app/cuda-player tauri build --no-bundle
   ```
