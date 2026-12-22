//! Shared Direct3D 11 + DXGI Flip-Sequential SwapChain + DirectComposition + Direct2D GPU
//! rendering backend for translucent desktop surfaces (with automatic WARP/CPU fallback).

use std::cell::RefCell;
use std::rc::Rc;
use windows::core::{Interface, Result};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1RenderTarget,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_NOZORDER,
};

/// Returns `true` when an HRESULT indicates the GPU device/render target must be recreated.
#[inline]
pub fn is_device_lost_error(err: &windows::core::Error) -> bool {
    let code = err.code();
    code == D2DERR_RECREATE_TARGET
        || code == DXGI_ERROR_DEVICE_REMOVED
        || code == DXGI_ERROR_DEVICE_RESET
}

struct GpuInner {
    d2d_factory: ID2D1Factory1,
    d3d_context: ID3D11DeviceContext,
    _d3d_device: ID3D11Device,
    dxgi_device: IDXGIDevice,
    dxgi_factory: IDXGIFactory2,
    d2d_device: ID2D1Device,
    dcomp_device: IDCompositionDevice,
    generation: u64,
}

impl GpuInner {
    fn create(d2d_factory: &ID2D1Factory1, generation: u64) -> Result<Self> {
        let levels = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut d3d_opt: Option<ID3D11Device> = None;
        let hw_res = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d_opt),
                None,
                None,
            )
        };
        if hw_res.is_err() || d3d_opt.is_none() {
            d3d_opt = None;
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_opt),
                    None,
                    None,
                )?;
            }
        }
        let d3d_device = d3d_opt.ok_or_else(windows::core::Error::from_win32)?;
        let d3d_context: ID3D11DeviceContext = unsafe { d3d_device.GetImmediateContext()? };
        let dxgi_device: IDXGIDevice = d3d_device.cast()?;
        let adapter: IDXGIAdapter = unsafe { dxgi_device.GetAdapter()? };
        let dxgi_factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };
        let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
        let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device)? };

        Ok(Self {
            d2d_factory: d2d_factory.clone(),
            d3d_context,
            _d3d_device: d3d_device,
            dxgi_device,
            dxgi_factory,
            d2d_device,
            dcomp_device,
            generation,
        })
    }
}

/// UI-thread shared Direct3D11 / Direct2D / DirectComposition device bundle.
pub struct GpuContext {
    inner: GpuInner,
}

impl GpuContext {
    pub fn try_new(d2d_factory: &ID2D1Factory1) -> Option<Rc<RefCell<Self>>> {
        let inner = GpuInner::create(d2d_factory, 1).ok()?;
        Some(Rc::new(RefCell::new(Self { inner })))
    }

    pub fn generation(&self) -> u64 {
        self.inner.generation
    }

    /// Recreates the shared D3D11/DXGI/D2D/DComp device stack after a driver reset or removal.
    pub fn recreate_device(&mut self) -> Result<()> {
        let next_gen = self.inner.generation.wrapping_add(1).max(1);
        let fresh = GpuInner::create(&self.inner.d2d_factory, next_gen)?;
        self.inner = fresh;
        Ok(())
    }

    pub fn flush_d3d(&self) {
        unsafe {
            self.inner.d3d_context.Flush();
        }
    }
}

/// COM resources owned by a `GpuWindowSurface`, ordered strictly for reverse-dependency drop.
struct GpuSurfaceResources {
    target_bmp: Option<ID2D1Bitmap1>,
    dc: ID2D1DeviceContext,
    swap_chain: IDXGISwapChain1,
    visual: IDCompositionVisual,
    dcomp_target: IDCompositionTarget,
    /// Owning DirectComposition device so `teardown()` / `present()` always commit the matching
    /// device even after a sibling window recreates the shared `GpuContext`.
    dcomp_device: IDCompositionDevice,
}

/// Per-window DirectComposition + DXGI SwapChain surface rendered purely on the GPU via `ID2D1DeviceContext`.
/// Window MUST be created with `WS_EX_NOREDIRECTIONBITMAP` (no GDI redirection bitmap allocation).
pub struct GpuWindowSurface {
    hwnd: HWND,
    device_gen: u64,
    // Declare `resources` BEFORE `gpu` so child COM objects always drop before `GpuContext`.
    resources: Option<GpuSurfaceResources>,
    gpu: Rc<RefCell<GpuContext>>,
    width: i32,
    height: i32,
    last_window_bounds: Option<(i32, i32, i32, i32)>,
}

impl GpuWindowSurface {
    pub fn new(
        hwnd: HWND,
        gpu: Rc<RefCell<GpuContext>>,
        init_w: i32,
        init_h: i32,
    ) -> Result<Self> {
        let w = init_w.max(1);
        let h = init_h.max(1);
        let (device_gen, resources) = {
            let ctx = gpu.borrow();
            let inner = &ctx.inner;
            let dc = unsafe {
                inner
                    .d2d_device
                    .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?
            };
            unsafe {
                dc.SetDpi(96.0, 96.0);
            }
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w as u32,
                Height: h as u32,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            let swap_chain = unsafe {
                inner
                    .dxgi_factory
                    .CreateSwapChainForComposition(&inner.dxgi_device, &desc, None)?
            };
            let dcomp_target = unsafe { inner.dcomp_device.CreateTargetForHwnd(hwnd, true)? };
            let visual = unsafe { inner.dcomp_device.CreateVisual()? };
            unsafe {
                visual.SetContent(&swap_chain)?;
                dcomp_target.SetRoot(&visual)?;
                inner.dcomp_device.Commit()?;
            }
            (
                inner.generation,
                GpuSurfaceResources {
                    target_bmp: None,
                    dc,
                    swap_chain,
                    visual,
                    dcomp_target,
                    dcomp_device: inner.dcomp_device.clone(),
                },
            )
        };

        let mut surf = Self {
            hwnd,
            device_gen,
            resources: Some(resources),
            gpu,
            width: w,
            height: h,
            last_window_bounds: None,
        };
        surf.bind_backbuffer()?;
        Ok(surf)
    }

    pub fn render_target(&self) -> ID2D1RenderTarget {
        self.resources
            .as_ref()
            .expect("GpuWindowSurface::render_target called after teardown")
            .dc
            .clone()
            .into()
    }

    pub fn device_gen(&self) -> u64 {
        self.device_gen
    }

    pub fn notify_bounds_changed(&mut self, win_x: i32, win_y: i32, win_w: i32, win_h: i32) {
        self.last_window_bounds = Some((win_x, win_y, win_w, win_h));
    }

    fn bind_backbuffer(&mut self) -> Result<()> {
        let Some(ref mut res) = self.resources else {
            return Err(D2DERR_RECREATE_TARGET.into());
        };
        let dxgi_surface: IDXGISurface = unsafe { res.swap_chain.GetBuffer(0)? };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let bmp = unsafe { res.dc.CreateBitmapFromDxgiSurface(&dxgi_surface, Some(&props))? };
        unsafe {
            res.dc.SetTarget(&bmp);
        }
        res.target_bmp = Some(bmp);
        Ok(())
    }

    pub fn ensure_size(&mut self, width: i32, height: i32) -> Result<()> {
        if self.device_gen != self.gpu.borrow().generation() {
            return Err(D2DERR_RECREATE_TARGET.into());
        }
        let w = width.max(1);
        let h = height.max(1);
        {
            let Some(ref mut res) = self.resources else {
                return Err(D2DERR_RECREATE_TARGET.into());
            };
            if w == self.width && h == self.height && res.target_bmp.is_some() {
                return Ok(());
            }
            unsafe {
                res.dc.SetTarget(None);
            }
            res.target_bmp = None;
        }
        // Flush deferred D3D11 RTV/backbuffer releases before ResizeBuffers.
        self.gpu.borrow().flush_d3d();
        {
            let Some(ref mut res) = self.resources else {
                return Err(D2DERR_RECREATE_TARGET.into());
            };
            unsafe {
                res.swap_chain.ResizeBuffers(
                    2,
                    w as u32,
                    h as u32,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
        }
        self.width = w;
        self.height = h;
        self.bind_backbuffer()
    }

    /// Presents the GPU swap chain and commits DirectComposition; only calls `SetWindowPos`
    /// when window origin or dimensions actually changed.
    pub fn present(&mut self, win_x: i32, win_y: i32) -> Result<()> {
        if self.device_gen != self.gpu.borrow().generation() {
            return Err(D2DERR_RECREATE_TARGET.into());
        }
        let Some(ref res) = self.resources else {
            return Err(D2DERR_RECREATE_TARGET.into());
        };
        let desired = (win_x, win_y, self.width, self.height);
        if self.last_window_bounds != Some(desired) {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    win_x,
                    win_y,
                    self.width,
                    self.height,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING,
                );
            }
            self.last_window_bounds = Some(desired);
        }
        unsafe {
            res.swap_chain.Present(0, DXGI_PRESENT(0)).ok()?;
            res.dcomp_device.Commit()
        }
    }

    /// Detaches and immediately drops DirectComposition root, target, visual, and DXGI references
    /// prior to `CreateTargetForHwnd` recovery or `DestroyWindow`. Idempotent.
    pub fn teardown(&mut self) {
        if let Some(mut res) = self.resources.take() {
            unsafe {
                res.dc.SetTarget(None);
                res.target_bmp = None;
                let _ = res.visual.SetContent(None);
                let _ = res.dcomp_target.SetRoot(None);
                let _ = res.dcomp_device.Commit();
            }
            // `res` drops here, releasing the HWND's `IDCompositionTarget` slot immediately.
        }
    }
}

impl Drop for GpuWindowSurface {
    fn drop(&mut self) {
        self.teardown();
    }
}
