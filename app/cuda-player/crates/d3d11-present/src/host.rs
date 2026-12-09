//! Direct3D 11 device creation (selecting the NVIDIA RTX adapter), DirectComposition
//! click-through child-HWND embedding behind Tauri WebView2, and headless offscreen render targets.

use crate::error::{D3d11Error, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11RenderTargetView,
    ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDesktopDevice, IDCompositionTarget,
    IDCompositionVisual2,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIFactory2,
    IDXGISwapChain1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, DXGI_PRESENT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{ClientToScreen, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindow, GetWindowLongPtrW,
    GetWindowRect, IsIconic, IsWindow, IsWindowVisible, PostMessageW, RegisterClassExW,
    SetWindowPos, CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE, GW_HWNDNEXT, HTTRANSPARENT,
    HWND_NOTOPMOST, HWND_TOPMOST, MA_NOACTIVATE, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WM_ACTIVATE, WM_APP,
    WM_DPICHANGED, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_MOVE, WM_NCDESTROY, WM_NCHITTEST,
    WM_SHOWWINDOW, WM_SIZE, WM_WINDOWPOSCHANGED, WNDCLASSEXW, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const NVIDIA_VENDOR_ID: u32 = 0x10DE;
const WM_APP_DESTROY_CHILD: u32 = WM_APP + 0x44;
const WM_APP_SYNC_BACKDROP: u32 = WM_APP + 0x45;
const CHILD_CLASS_NAME: PCWSTR = w!("DanmakuCudaPlayerDCompChild");
static BACKDROP_SYNC_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterInfo {
    pub index: u32,
    pub description: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_vram_bytes: usize,
    pub luid_low: u32,
    pub luid_high: i32,
    pub is_software: bool,
}

/// Core D3D11 device bound specifically to the NVIDIA DXGI adapter (0x10DE) for CUDA interop.
pub struct D3D11DeviceHost {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub factory: IDXGIFactory2,
    pub adapter: IDXGIAdapter1,
    pub adapter_info: AdapterInfo,
}

// SAFETY: D3D11 multithread protection is enabled via ID3D11Multithread::SetMultithreadProtected(true).
unsafe impl Send for D3D11DeviceHost {}
// SAFETY: D3D11 device/factory COM interfaces are thread-safe when synchronized or read-only.
unsafe impl Sync for D3D11DeviceHost {}

impl D3D11DeviceHost {
    /// Enumerates all DXGI adapters visible to DXGI 1.1.
    pub fn enumerate_adapters() -> Result<Vec<AdapterInfo>> {
        // SAFETY: CreateDXGIFactory1 initializes a standard DXGI factory.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }
            .map_err(|e| D3d11Error::win32("CreateDXGIFactory1", e))?;
        let mut list = Vec::new();
        let mut idx = 0u32;
        loop {
            // SAFETY: EnumAdapters1 iterates until DXGI_ERROR_NOT_FOUND.
            match unsafe { factory.EnumAdapters1(idx) } {
                Ok(adapter) => {
                    // SAFETY: GetDesc1 reads DXGI_ADAPTER_DESC1 for a valid adapter.
                    let desc = unsafe { adapter.GetDesc1() }
                        .map_err(|e| D3d11Error::win32("IDXGIAdapter1::GetDesc1", e))?;
                    list.push(desc_to_info(idx, &desc));
                    idx += 1;
                }
                Err(err) if err.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(err) => return Err(D3d11Error::win32("IDXGIFactory1::EnumAdapters1", err)),
            }
        }
        Ok(list)
    }

    /// Selects the hardware NVIDIA DXGI adapter (`VendorId == 0x10DE`) and creates a D3D11 device
    /// with `D3D11_CREATE_DEVICE_BGRA_SUPPORT`.
    pub fn new_nvidia() -> Result<Self> {
        // SAFETY: CreateDXGIFactory1 supports IDXGIFactory2 on Windows 8+.
        let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory1() }
            .map_err(|e| D3d11Error::win32("CreateDXGIFactory1<IDXGIFactory2>", e))?;

        let mut selected: Option<(IDXGIAdapter1, AdapterInfo)> = None;
        let mut idx = 0u32;
        loop {
            // SAFETY: EnumAdapters1 iterates adapters in priority order.
            match unsafe { factory.EnumAdapters1(idx) } {
                Ok(adapter) => {
                    // SAFETY: GetDesc1 reads vendor/flags metadata.
                    let desc = unsafe { adapter.GetDesc1() }
                        .map_err(|e| D3d11Error::win32("IDXGIAdapter1::GetDesc1", e))?;
                    let info = desc_to_info(idx, &desc);
                    tracing::debug!(
                        index = info.index,
                        vendor_id = format_args!("{:#06x}", info.vendor_id),
                        device_id = format_args!("{:#06x}", info.device_id),
                        vram_mb = info.dedicated_vram_bytes / (1024 * 1024),
                        software = info.is_software,
                        description = %info.description,
                        "discovered DXGI adapter"
                    );
                    if !info.is_software && info.vendor_id == NVIDIA_VENDOR_ID {
                        selected = Some((adapter, info));
                        break;
                    }
                    idx += 1;
                }
                Err(err) if err.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(err) => return Err(D3d11Error::win32("IDXGIFactory2::EnumAdapters1", err)),
            }
        }

        let (adapter, adapter_info) = selected.ok_or(D3d11Error::NvidiaAdapterNotFound)?;
        let base_adapter: IDXGIAdapter = adapter
            .cast()
            .map_err(|e| D3d11Error::win32("IDXGIAdapter1::cast::<IDXGIAdapter>", e))?;

        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let mut chosen_level = D3D_FEATURE_LEVEL_11_0;

        // SAFETY: Passing a specific IDXGIAdapter requires D3D_DRIVER_TYPE_UNKNOWN.
        unsafe {
            D3D11CreateDevice(
                &base_adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut chosen_level),
                Some(&mut context),
            )
        }
        .map_err(|e| D3d11Error::win32("D3D11CreateDevice", e))?;

        let device = device.ok_or_else(|| {
            D3d11Error::win32("D3D11CreateDevice(null device)", windows::core::Error::empty())
        })?;
        let context = context.ok_or_else(|| {
            D3d11Error::win32("D3D11CreateDevice(null context)", windows::core::Error::empty())
        })?;

        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            // SAFETY: Enables internal D3D11 immediate-context thread safety lock.
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        tracing::info!(
            adapter = %adapter_info.description,
            vendor_id = format_args!("{:#06x}", adapter_info.vendor_id),
            feature_level = format_args!("{:#x}", chosen_level.0),
            "initialized D3D11 device on NVIDIA adapter"
        );

        Ok(Self {
            device,
            context,
            factory,
            adapter,
            adapter_info,
        })
    }
}

fn desc_to_info(
    index: u32,
    desc: &windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1,
) -> AdapterInfo {
    let end = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    let description = String::from_utf16_lossy(&desc.Description[..end]);
    let is_software = (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0;
    AdapterInfo {
        index,
        description,
        vendor_id: desc.VendorId,
        device_id: desc.DeviceId,
        dedicated_vram_bytes: desc.DedicatedVideoMemory,
        luid_low: desc.AdapterLuid.LowPart,
        luid_high: desc.AdapterLuid.HighPart,
        is_software,
    }
}

/// Composition-mode alpha behavior for `CreateSwapChainForComposition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositionAlphaMode {
    Ignore,
    Premultiplied,
}

/// DirectComposition video backdrop window Z-locked immediately behind Tauri's transparent WebView2 HWND.
pub struct CompositionHost {
    pub d3d: D3D11DeviceHost,
    pub parent_hwnd: HWND,
    pub child_hwnd: HWND,
    creator_thread_id: u32,
    pub dcomp_device: Option<IDCompositionDesktopDevice>,
    pub dcomp_target: Option<IDCompositionTarget>,
    pub dcomp_visual: Option<IDCompositionVisual2>,
    pub swap_chain: Option<IDXGISwapChain1>,
    pub backbuffer: Option<ID3D11Texture2D>,
    pub rtv: Option<ID3D11RenderTargetView>,
    pub width: u32,
    pub height: u32,
    pub alpha_mode: CompositionAlphaMode,
}

// SAFETY: Cross-thread Drop sends WM_APP_DESTROY_CHILD to creator thread if needed; D3D11 multithread
// protection is active and CompositionHost methods require `&mut self`.
unsafe impl Send for CompositionHost {}

impl CompositionHost {
    /// Creates an unowned click-through borderless `WS_POPUP` backdrop `HWND` locked directly
    /// behind `parent_hwnd` (`SetWindowPos(backdrop, parent, ...)`) and attaches a flip-model
    /// DirectComposition swap chain to it so transparent WebView2 pixels reveal live GPU video.
    pub fn new(parent_hwnd: isize, width: u32, height: u32) -> Result<Self> {
        let parent = HWND(parent_hwnd as *mut core::ffi::c_void);
        // SAFETY: IsWindow safely validates whether the passed HWND is currently valid.
        if parent_hwnd == 0 || !unsafe { IsWindow(Some(parent)) }.as_bool() {
            return Err(D3d11Error::InvalidParentWindow(parent_hwnd));
        }

        let (width, height) = resolve_window_size(parent, width, height);
        let d3d = D3D11DeviceHost::new_nvidia()?;

        register_child_window_class()?;
        // SAFETY: GetModuleHandleW(None) retrieves current executable HMODULE.
        let hmodule = unsafe { GetModuleHandleW(None) }
            .map_err(|e| D3d11Error::win32("GetModuleHandleW", e))?;
        let hinstance = HINSTANCE(hmodule.0);

        // Compute initial screen coordinates for `parent` client area.
        let mut origin = POINT { x: 0, y: 0 };
        // SAFETY: parent is valid; ClientToScreen resolves screen client origin.
        unsafe {
            let _ = ClientToScreen(parent, &mut origin);
        }

        // SAFETY: Creates a non-activating, click-through, unowned popup window without GDI redirection.
        // Keeping hwndParent = None ensures Windows allows placing it behind `parent` in Z-order.
        let child_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOREDIRECTIONBITMAP,
                CHILD_CLASS_NAME,
                w!("DanmakuCudaVideoLayer"),
                WS_POPUP | WS_CLIPSIBLINGS,
                origin.x,
                origin.y,
                width as i32,
                height as i32,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .map_err(|e| D3d11Error::win32("CreateWindowExW", e))?;

        // SAFETY: Synchronizes position, size, visibility, and Z-order behind `parent`.
        unsafe {
            sync_backdrop_to_owner(parent, child_hwnd);
            let _ = SetWindowSubclass(
                parent,
                Some(owner_subclass_proc),
                child_hwnd.0 as usize,
                child_hwnd.0 as usize,
            );
        }

        // SAFETY: GetCurrentThreadId is always valid.
        let creator_thread_id = unsafe { GetCurrentThreadId() };

        let dxgi_device: IDXGIDevice = d3d
            .device
            .cast()
            .map_err(|e| D3d11Error::win32("ID3D11Device::cast::<IDXGIDevice>", e))?;

        // SAFETY: DCompositionCreateDevice2 accepts IDXGIDevice as rendering device.
        let dcomp_device: IDCompositionDesktopDevice =
            unsafe { DCompositionCreateDevice2(&dxgi_device) }
                .map_err(|e| D3d11Error::win32("DCompositionCreateDevice2", e))?;

        // SAFETY: CreateTargetForHwnd binds DirectComposition visual tree directly to backdrop HWND.
        let dcomp_target = unsafe { dcomp_device.CreateTargetForHwnd(child_hwnd, true) }
            .map_err(|e| D3d11Error::win32("IDCompositionDesktopDevice::CreateTargetForHwnd", e))?;

        // SAFETY: Creates root visual for swapchain content.
        let dcomp_visual = unsafe { dcomp_device.CreateVisual() }
            .map_err(|e| D3d11Error::win32("IDCompositionDevice2::CreateVisual", e))?;

        let (swap_chain, alpha_mode) = create_composition_swapchain(&d3d, width, height)?;

        // SAFETY: Attaches DXGI composition swap chain to visual -> target -> Commit.
        unsafe {
            dcomp_visual
                .SetContent(&swap_chain)
                .map_err(|e| D3d11Error::win32("IDCompositionVisual::SetContent", e))?;
            dcomp_target
                .SetRoot(&dcomp_visual)
                .map_err(|e| D3d11Error::win32("IDCompositionTarget::SetRoot", e))?;
            dcomp_device
                .Commit()
                .map_err(|e| D3d11Error::win32("IDCompositionDevice2::Commit", e))?;
        }

        let (backbuffer, rtv) = create_swapchain_rtv(&d3d.device, &swap_chain)?;

        Ok(Self {
            d3d,
            parent_hwnd: parent,
            child_hwnd,
            creator_thread_id,
            dcomp_device: Some(dcomp_device),
            dcomp_target: Some(dcomp_target),
            dcomp_visual: Some(dcomp_visual),
            swap_chain: Some(swap_chain),
            backbuffer: Some(backbuffer),
            rtv: Some(rtv),
            width,
            height,
            alpha_mode,
        })
    }

    /// Rebuilds the D3D11 device, DirectComposition tree, and swapchain **in place** on the
    /// existing `child_hwnd` created by the main UI thread. Safe to invoke from the playback
    /// worker thread without creating an unpumped worker-thread HWND or losing the main-thread
    /// `SetWindowSubclass` hook.
    pub fn recreate_device_in_place(&mut self) -> Result<()> {
        if self.child_hwnd.is_invalid() || !unsafe { IsWindow(Some(self.child_hwnd)) }.as_bool() {
            return Err(D3d11Error::InvalidParentWindow(self.parent_hwnd.0 as isize));
        }

        // Release all views, swapchain, and DirectComposition target bound to `child_hwnd` BEFORE
        // calling `CreateTargetForHwnd(self.child_hwnd, true)` (which otherwise fails with E_ACCESSDENIED).
        unsafe {
            self.d3d.context.OMSetRenderTargets(None, None);
            if let Some(vis) = &self.dcomp_visual {
                let _ = vis.SetContent(None);
            }
            if let Some(tgt) = &self.dcomp_target {
                let _ = tgt.SetRoot(None);
            }
            if let Some(dev) = &self.dcomp_device {
                let _ = dev.Commit();
            }
            self.d3d.context.Flush();
        }
        self.rtv = None;
        self.backbuffer = None;
        self.swap_chain = None;
        self.dcomp_visual = None;
        self.dcomp_target = None;
        self.dcomp_device = None;

        let (width, height) = resolve_window_size(self.parent_hwnd, self.width, self.height);
        let d3d = D3D11DeviceHost::new_nvidia()?;
        let dxgi_device: IDXGIDevice = d3d
            .device
            .cast()
            .map_err(|e| D3d11Error::win32("ID3D11Device::cast::<IDXGIDevice>", e))?;
        let dcomp_device: IDCompositionDesktopDevice =
            unsafe { DCompositionCreateDevice2(&dxgi_device) }
                .map_err(|e| D3d11Error::win32("DCompositionCreateDevice2", e))?;
        let dcomp_target = unsafe { dcomp_device.CreateTargetForHwnd(self.child_hwnd, true) }
            .map_err(|e| D3d11Error::win32("IDCompositionDesktopDevice::CreateTargetForHwnd", e))?;
        let dcomp_visual = unsafe { dcomp_device.CreateVisual() }
            .map_err(|e| D3d11Error::win32("IDCompositionDevice2::CreateVisual", e))?;
        let (swap_chain, alpha_mode) = create_composition_swapchain(&d3d, width, height)?;

        unsafe {
            dcomp_visual
                .SetContent(&swap_chain)
                .map_err(|e| D3d11Error::win32("IDCompositionVisual::SetContent", e))?;
            dcomp_target
                .SetRoot(&dcomp_visual)
                .map_err(|e| D3d11Error::win32("IDCompositionTarget::SetRoot", e))?;
            dcomp_device
                .Commit()
                .map_err(|e| D3d11Error::win32("IDCompositionDevice2::Commit", e))?;
        }
        let (backbuffer, rtv) = create_swapchain_rtv(&d3d.device, &swap_chain)?;

        self.d3d = d3d;
        self.dcomp_device = Some(dcomp_device);
        self.dcomp_target = Some(dcomp_target);
        self.dcomp_visual = Some(dcomp_visual);
        self.swap_chain = Some(swap_chain);
        self.backbuffer = Some(backbuffer);
        self.rtv = Some(rtv);
        self.width = width;
        self.height = height;
        self.alpha_mode = alpha_mode;

        if unsafe { GetCurrentThreadId() } == self.creator_thread_id {
            unsafe { sync_backdrop_to_owner(self.parent_hwnd, self.child_hwnd) };
        } else {
            let _ = unsafe {
                PostMessageW(
                    Some(self.child_hwnd),
                    WM_APP_SYNC_BACKDROP,
                    WPARAM(self.parent_hwnd.0 as usize),
                    LPARAM(0),
                )
            };
        }
        Ok(())
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }

        // All backbuffer views and context bindings MUST be released before ResizeBuffers.
        // SAFETY: Clears OM render target binding and drops COM views before ResizeBuffers.
        unsafe {
            self.d3d.context.OMSetRenderTargets(None, None);
        }
        self.rtv = None;
        self.backbuffer = None;
        // SAFETY: Flush ensures no deferred references keep backbuffer alive.
        unsafe {
            self.d3d.context.Flush();
        }

        let swap_chain = self.swap_chain.as_ref().ok_or_else(|| {
            D3d11Error::win32("missing composition swapchain", windows::core::Error::empty())
        })?;
        // SAFETY: ResizeBuffers with BufferCount=0 preserves existing count, Format=UNKNOWN preserves format.
        unsafe {
            swap_chain.ResizeBuffers(
                0,
                width,
                height,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG(0),
            )
        }
        .map_err(|e| {
            // SAFETY: Queries DXGI device removal reason when ResizeBuffers fails cleanly.
            let reason = unsafe { self.d3d.device.GetDeviceRemovedReason() };
            let reason_code = reason.err().map(|r| r.code().0 as u32).unwrap_or(0);
            D3d11Error::from_dxgi("IDXGISwapChain1::ResizeBuffers", e, Some(reason_code))
        })?;

        let (backbuffer, rtv) = create_swapchain_rtv(&self.d3d.device, swap_chain)?;
        self.backbuffer = Some(backbuffer);
        self.rtv = Some(rtv);
        self.width = width;
        self.height = height;

        // SAFETY: Commit visual updates after resize.
        if let Some(dcomp_device) = &self.dcomp_device {
            unsafe { dcomp_device.Commit() }
                .map_err(|e| D3d11Error::win32("IDCompositionDevice2::Commit(resize)", e))?;
        }

        // Re-sync child backdrop bounds & Z-order cleanly after resize.
        if !self.child_hwnd.is_invalid() && unsafe { IsWindow(Some(self.child_hwnd)) }.as_bool() {
            if unsafe { GetCurrentThreadId() } == self.creator_thread_id {
                unsafe { sync_backdrop_to_owner(self.parent_hwnd, self.child_hwnd) };
            } else {
                let _ = unsafe {
                    PostMessageW(
                        Some(self.child_hwnd),
                        WM_APP_SYNC_BACKDROP,
                        WPARAM(self.parent_hwnd.0 as usize),
                        LPARAM(0),
                    )
                };
            }
        }

        Ok(())
    }

    pub fn present(&self, sync_interval: u32) -> Result<()> {
        let swap_chain = self.swap_chain.as_ref().ok_or_else(|| {
            D3d11Error::win32("missing composition swapchain", windows::core::Error::empty())
        })?;
        // SAFETY: Presents the composition swapchain flip queue.
        let hr = unsafe { swap_chain.Present(sync_interval, DXGI_PRESENT(0)) };
        if hr.is_err() {
            let code = hr.0 as u32;
            if D3d11Error::is_device_lost_hresult(code) {
                // SAFETY: Queries device removed reason for diagnostics & recovery.
                let reason = unsafe { self.d3d.device.GetDeviceRemovedReason() };
                let reason_code = reason.as_ref().err().map(|r| r.code().0 as u32).unwrap_or(0);
                return Err(D3d11Error::DeviceLost {
                    hresult: code,
                    reason: reason_code,
                    detail: format!("IDXGISwapChain1::Present failed (reason={reason:?})"),
                });
            }
            let detail = windows::core::Error::from(hr).message();
            return Err(D3d11Error::PresentFailed {
                hresult: code,
                detail,
            });
        }
        Ok(())
    }

    pub fn rtv(&self) -> Result<&ID3D11RenderTargetView> {
        self.rtv
            .as_ref()
            .ok_or_else(|| D3d11Error::win32("missing swapchain RTV", windows::core::Error::empty()))
    }
}

impl Drop for CompositionHost {
    fn drop(&mut self) {
        // SAFETY: Unbind render targets and tear down DirectComposition tree cleanly.
        unsafe {
            self.d3d.context.OMSetRenderTargets(None, None);
            if let Some(vis) = &self.dcomp_visual {
                let _ = vis.SetContent(None);
            }
            if let Some(tgt) = &self.dcomp_target {
                let _ = tgt.SetRoot(None);
            }
            if let Some(dev) = &self.dcomp_device {
                let _ = dev.Commit();
            }
        }
        self.rtv = None;
        self.backbuffer = None;
        self.swap_chain = None;
        self.dcomp_visual = None;
        self.dcomp_target = None;
        self.dcomp_device = None;

        // SAFETY: DestroyWindow & RemoveWindowSubclass must run on creator thread; if dropped elsewhere, post destroy msg.
        unsafe {
            if !self.child_hwnd.is_invalid() && IsWindow(Some(self.child_hwnd)).as_bool() {
                if GetCurrentThreadId() == self.creator_thread_id {
                    if !self.parent_hwnd.is_invalid() && IsWindow(Some(self.parent_hwnd)).as_bool() {
                        let _ = RemoveWindowSubclass(
                            self.parent_hwnd,
                            Some(owner_subclass_proc),
                            self.child_hwnd.0 as usize,
                        );
                    }
                    let _ = DestroyWindow(self.child_hwnd);
                } else {
                    let _ = PostMessageW(
                        Some(self.child_hwnd),
                        WM_APP_DESTROY_CHILD,
                        WPARAM(self.parent_hwnd.0 as usize),
                        LPARAM(0),
                    );
                }
            }
        }
    }
}

fn create_composition_swapchain(
    d3d: &D3D11DeviceHost,
    width: u32,
    height: u32,
) -> Result<(IDXGISwapChain1, CompositionAlphaMode)> {
    let mut desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: 0,
    };

    // Try opaque IGNORE first; fall back to PREMULTIPLIED if a driver rejects IGNORE for composition.
    // SAFETY: CreateSwapChainForComposition creates a flip-model DirectComposition swap chain.
    if let Ok(sc) = unsafe {
        d3d.factory
            .CreateSwapChainForComposition(&d3d.device, &desc, None)
    } {
        return Ok((sc, CompositionAlphaMode::Ignore));
    }

    desc.AlphaMode = DXGI_ALPHA_MODE_PREMULTIPLIED;
    // SAFETY: Premultiplied alpha is universally supported for composition swap chains.
    let sc = unsafe {
        d3d.factory
            .CreateSwapChainForComposition(&d3d.device, &desc, None)
    }
    .map_err(|e| D3d11Error::win32("IDXGIFactory2::CreateSwapChainForComposition", e))?;
    Ok((sc, CompositionAlphaMode::Premultiplied))
}

fn create_swapchain_rtv(
    device: &ID3D11Device,
    swap_chain: &IDXGISwapChain1,
) -> Result<(ID3D11Texture2D, ID3D11RenderTargetView)> {
    // SAFETY: Buffer 0 is the current backbuffer texture of the flip-model swapchain.
    let backbuffer: ID3D11Texture2D = unsafe { swap_chain.GetBuffer(0) }
        .map_err(|e| D3d11Error::win32("IDXGISwapChain1::GetBuffer(0)", e))?;
    let mut rtv: Option<ID3D11RenderTargetView> = None;
    // SAFETY: Creates default render target view for BGRA8 backbuffer.
    unsafe { device.CreateRenderTargetView(&backbuffer, None, Some(&mut rtv)) }
        .map_err(|e| D3d11Error::win32("ID3D11Device::CreateRenderTargetView", e))?;
    let rtv = rtv.ok_or_else(|| {
        D3d11Error::win32(
            "CreateRenderTargetView returned null",
            windows::core::Error::empty(),
        )
    })?;
    Ok((backbuffer, rtv))
}

fn resolve_window_size(parent: HWND, width: u32, height: u32) -> (u32, u32) {
    if width > 0 && height > 0 {
        return (width, height);
    }
    let mut rect = RECT::default();
    // SAFETY: rect is a valid RECT out-pointer for an existing HWND.
    if unsafe { GetClientRect(parent, &mut rect) }.is_ok() {
        let w = (rect.right - rect.left).max(1) as u32;
        let h = (rect.bottom - rect.top).max(1) as u32;
        return (
            if width == 0 { w } else { width },
            if height == 0 { h } else { height },
        );
    }
    (width.max(1), height.max(1))
}

fn register_child_window_class() -> Result<()> {
    static CLASS_ONCE: Once = Once::new();
    let mut init_err: Option<D3d11Error> = None;

    CLASS_ONCE.call_once(|| {
        // SAFETY: Registers process-wide click-through video child window class.
        let hmodule = match unsafe { GetModuleHandleW(None) } {
            Ok(m) => m,
            Err(e) => {
                init_err = Some(D3d11Error::win32("GetModuleHandleW", e));
                return;
            }
        };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(video_child_wndproc),
            hInstance: HINSTANCE(hmodule.0),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: CHILD_CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: wc is valid for RegisterClassExW.
        if unsafe { RegisterClassExW(&wc) } == 0 {
            init_err = Some(D3d11Error::win32(
                "RegisterClassExW",
                windows::core::Error::from_win32(),
            ));
        }
    });

    if let Some(err) = init_err {
        return Err(err);
    }
    Ok(())
}

unsafe fn sync_backdrop_to_owner(owner_hwnd: HWND, backdrop_hwnd: HWND) {
    if owner_hwnd.is_invalid()
        || backdrop_hwnd.is_invalid()
        || !IsWindow(Some(owner_hwnd)).as_bool()
        || !IsWindow(Some(backdrop_hwnd)).as_bool()
    {
        return;
    }
    if BACKDROP_SYNC_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let mut client_rect = RECT::default();
    let mut origin = POINT { x: 0, y: 0 };
    let has_bounds = GetClientRect(owner_hwnd, &mut client_rect).is_ok()
        && ClientToScreen(owner_hwnd, &mut origin).as_bool();
    let w = if has_bounds {
        client_rect.right - client_rect.left
    } else {
        0
    };
    let h = if has_bounds {
        client_rect.bottom - client_rect.top
    } else {
        0
    };

    let owner_visible =
        IsWindowVisible(owner_hwnd).as_bool() && !IsIconic(owner_hwnd).as_bool() && w > 0 && h > 0;
    if !owner_visible {
        if IsWindowVisible(backdrop_hwnd).as_bool() {
            let _ = SetWindowPos(
                backdrop_hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_HIDEWINDOW,
            );
        }
        BACKDROP_SYNC_ACTIVE.store(false, Ordering::Release);
        return;
    }

    let owner_topmost = (GetWindowLongPtrW(owner_hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0;
    let backdrop_topmost =
        (GetWindowLongPtrW(backdrop_hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0;
    let band_changed = owner_topmost != backdrop_topmost;
    if band_changed {
        // Hide before toggling HWND_TOPMOST / HWND_NOTOPMOST so the backdrop never flashes over owner_hwnd.
        if IsWindowVisible(backdrop_hwnd).as_bool() {
            let _ = SetWindowPos(
                backdrop_hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_HIDEWINDOW,
            );
        }
        let band = if owner_topmost {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        let _ = SetWindowPos(
            backdrop_hwnd,
            Some(band),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }

    let is_visible = IsWindowVisible(backdrop_hwnd).as_bool();
    let mut cur_rect = RECT::default();
    let rect_match = GetWindowRect(backdrop_hwnd, &mut cur_rect).is_ok()
        && cur_rect.left == origin.x
        && cur_rect.top == origin.y
        && (cur_rect.right - cur_rect.left) == w
        && (cur_rect.bottom - cur_rect.top) == h;
    let z_ok = GetWindow(owner_hwnd, GW_HWNDNEXT).ok() == Some(backdrop_hwnd);

    if band_changed || !is_visible || !rect_match || !z_ok {
        let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        if !is_visible || band_changed {
            flags |= SWP_SHOWWINDOW;
        }
        let _ = SetWindowPos(
            backdrop_hwnd,
            Some(owner_hwnd),
            origin.x,
            origin.y,
            w,
            h,
            flags,
        );
    }

    BACKDROP_SYNC_ACTIVE.store(false, Ordering::Release);
}

unsafe extern "system" fn owner_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    dw_ref_data: usize,
) -> LRESULT {
    let backdrop_hwnd = HWND(dw_ref_data as *mut core::ffi::c_void);
    let result = DefSubclassProc(hwnd, msg, wparam, lparam);

    match msg {
        WM_WINDOWPOSCHANGED | WM_MOVE | WM_SIZE | WM_SHOWWINDOW | WM_ACTIVATE | WM_DPICHANGED => {
            sync_backdrop_to_owner(hwnd, backdrop_hwnd);
        }
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(owner_subclass_proc), uid_subclass);
            if !backdrop_hwnd.is_invalid() && IsWindow(Some(backdrop_hwnd)).as_bool() {
                let _ = PostMessageW(Some(backdrop_hwnd), WM_APP_DESTROY_CHILD, WPARAM(0), LPARAM(0));
            }
        }
        _ => {}
    }

    result
}

unsafe extern "system" fn video_child_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_APP_SYNC_BACKDROP => {
            if wparam.0 != 0 {
                let parent = HWND(wparam.0 as *mut core::ffi::c_void);
                unsafe {
                    sync_backdrop_to_owner(parent, hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_DESTROY_CHILD => {
            // SAFETY: Runs on the window's creator thread.
            if wparam.0 != 0 {
                let parent = HWND(wparam.0 as *mut core::ffi::c_void);
                if unsafe { IsWindow(Some(parent)) }.as_bool() {
                    let _ = unsafe {
                        RemoveWindowSubclass(parent, Some(owner_subclass_proc), hwnd.0 as usize)
                    };
                }
            }
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        // SAFETY: Standard Win32 default message processing.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Headless D3D11 offscreen render target (`DXGI_FORMAT_B8G8R8A8_UNORM`) for automated GPU tests
/// and CLI benchmarking without opening a window.
pub struct OffscreenHost {
    pub d3d: D3D11DeviceHost,
    pub target_texture: ID3D11Texture2D,
    pub rtv: ID3D11RenderTargetView,
    pub width: u32,
    pub height: u32,
    pub present_count: u64,
}

// SAFETY: D3D11 multithread protection is active and OffscreenHost methods require `&mut self`.
unsafe impl Send for OffscreenHost {}

impl OffscreenHost {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let width = width.max(1);
        let height = height.max(1);
        let d3d = D3D11DeviceHost::new_nvidia()?;
        let (target_texture, rtv) = create_offscreen_target(&d3d.device, width, height)?;
        Ok(Self {
            d3d,
            target_texture,
            rtv,
            width,
            height,
            present_count: 0,
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }
        // SAFETY: Clears bound RTVs before replacing the offscreen render target.
        unsafe {
            self.d3d.context.OMSetRenderTargets(None, None);
        }
        let (target_texture, rtv) = create_offscreen_target(&self.d3d.device, width, height)?;
        self.target_texture = target_texture;
        self.rtv = rtv;
        self.width = width;
        self.height = height;
        Ok(())
    }

    pub fn present(&mut self) -> Result<()> {
        // SAFETY: Flushes immediate command buffer so offscreen work is submitted promptly.
        unsafe {
            self.d3d.context.Flush();
        }
        self.present_count += 1;
        Ok(())
    }
}

pub(crate) fn create_offscreen_target(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<(ID3D11Texture2D, ID3D11RenderTargetView)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture: Option<ID3D11Texture2D> = None;
    // SAFETY: Creates default BGRA8 render-target texture for offscreen rendering.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .map_err(|e| D3d11Error::win32("ID3D11Device::CreateTexture2D(offscreen)", e))?;
    let texture = texture.ok_or_else(|| {
        D3d11Error::win32(
            "CreateTexture2D(offscreen) returned null",
            windows::core::Error::empty(),
        )
    })?;

    let mut rtv: Option<ID3D11RenderTargetView> = None;
    // SAFETY: Creates default RTV for the offscreen texture.
    unsafe { device.CreateRenderTargetView(&texture, None, Some(&mut rtv)) }
        .map_err(|e| D3d11Error::win32("ID3D11Device::CreateRenderTargetView(offscreen)", e))?;
    let rtv = rtv.ok_or_else(|| {
        D3d11Error::win32(
            "CreateRenderTargetView(offscreen) returned null",
            windows::core::Error::empty(),
        )
    })?;
    Ok((texture, rtv))
}

/// Unified host target supporting both embedded DirectComposition behind WebView2 and headless
/// offscreen surfaces.
pub enum D3D11Host {
    Composition(CompositionHost),
    Offscreen(OffscreenHost),
}

impl D3D11Host {
    pub fn new_composition(parent_hwnd: isize, width: u32, height: u32) -> Result<Self> {
        Ok(Self::Composition(CompositionHost::new(
            parent_hwnd,
            width,
            height,
        )?))
    }

    pub fn new_offscreen(width: u32, height: u32) -> Result<Self> {
        Ok(Self::Offscreen(OffscreenHost::new(width, height)?))
    }

    pub fn d3d(&self) -> &D3D11DeviceHost {
        match self {
            Self::Composition(h) => &h.d3d,
            Self::Offscreen(h) => &h.d3d,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        match self {
            Self::Composition(h) => (h.width, h.height),
            Self::Offscreen(h) => (h.width, h.height),
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        match self {
            Self::Composition(h) => h.resize(width, height),
            Self::Offscreen(h) => h.resize(width, height),
        }
    }

    pub fn present(&mut self, sync_interval: u32) -> Result<()> {
        match self {
            Self::Composition(h) => h.present(sync_interval),
            Self::Offscreen(h) => h.present(),
        }
    }

    pub fn rtv(&self) -> Result<&ID3D11RenderTargetView> {
        match self {
            Self::Composition(h) => h.rtv(),
            Self::Offscreen(h) => Ok(&h.rtv),
        }
    }

    pub fn target_texture(&self) -> Option<&ID3D11Texture2D> {
        match self {
            Self::Composition(h) => h.backbuffer.as_ref(),
            Self::Offscreen(h) => Some(&h.target_texture),
        }
    }

    pub fn child_hwnd(&self) -> Option<isize> {
        match self {
            Self::Composition(h) => Some(h.child_hwnd.0 as isize),
            Self::Offscreen(_) => None,
        }
    }

    pub fn parent_hwnd(&self) -> Option<isize> {
        match self {
            Self::Composition(h) => Some(h.parent_hwnd.0 as isize),
            Self::Offscreen(_) => None,
        }
    }

    pub fn is_composition(&self) -> bool {
        matches!(self, Self::Composition(_))
    }

    pub fn recreate_after_device_lost(&mut self) -> Result<()> {
        match self {
            Self::Composition(h) => h.recreate_device_in_place(),
            Self::Offscreen(h) => {
                *h = OffscreenHost::new(h.width, h.height)?;
                Ok(())
            }
        }
    }
}
