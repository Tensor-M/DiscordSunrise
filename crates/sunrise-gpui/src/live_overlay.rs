use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext,
};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice, IDXGIFactory2};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::Interface;

use crate::d3d11_renderer::D3D11OverlayRenderer;
use crate::dcomp::{commit_devices_without_callback, set_global_overlay_visible};
use crate::drawer::DrawerCommand;
use crate::error::GpuiError;
use crate::slots::{BoundsTreeSnapshot, MapTemplateContext, TemplateContextProvider};
use crate::underlay::D3D11UnderlayRenderer;
use crate::GpuiSubsystem;

static OVERLAY_ACTIVE_FAST: AtomicBool = AtomicBool::new(false);
static OVERLAY_NEEDS_CLEAR_FRAME: AtomicBool = AtomicBool::new(false);
static OVERLAY_NEXT_TIMER_MS: AtomicU32 = AtomicU32::new(0);
static LIVE_RENDERED_FRAMES: AtomicU64 = AtomicU64::new(0);

pub fn desired_timer_interval_ms() -> u32 {
    OVERLAY_NEXT_TIMER_MS.load(Ordering::Relaxed)
}

pub fn set_desired_timer_interval_ms(ms: u32) {
    OVERLAY_NEXT_TIMER_MS.store(ms, Ordering::Release);
}

pub fn is_live_overlay_active_fast() -> bool {
    OVERLAY_ACTIVE_FAST.load(Ordering::Relaxed)
        || OVERLAY_NEEDS_CLEAR_FRAME.load(Ordering::Relaxed)
}

pub fn set_live_overlay_active_fast(active: bool) {
    let prev = OVERLAY_ACTIVE_FAST.swap(active, Ordering::AcqRel);
    if prev && !active {
        OVERLAY_NEEDS_CLEAR_FRAME.store(true, Ordering::Release);
    }
    set_global_overlay_visible(active);
}

pub fn live_overlay_rendered_frames() -> u64 {
    LIVE_RENDERED_FRAMES.load(Ordering::Relaxed)
}

struct LiveGpuState {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    factory: IDXGIFactory2,
    overlay_renderer: D3D11OverlayRenderer,
    underlay_renderer: Option<D3D11UnderlayRenderer>,
    bound_to_sandwich: bool,
    width: u32,
    height: u32,
}

unsafe impl Send for LiveGpuState {}

pub struct LiveOverlayHost {
    gpu: Option<LiveGpuState>,
    start_instant: Instant,
    last_frame_instant: Instant,
    was_visible: bool,
    rendered_frames: u64,
}

impl Default for LiveOverlayHost {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveOverlayHost {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            gpu: None,
            start_instant: now,
            last_frame_instant: now,
            was_visible: false,
            rendered_frames: 0,
        }
    }

    pub fn is_initialized(&self) -> bool {
        self.gpu.is_some()
    }

    pub fn rendered_frames(&self) -> u64 {
        self.rendered_frames
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.gpu.as_ref().map(|g| (g.width, g.height)).unwrap_or((0, 0))
    }

    fn ensure_gpu_initialized(
        &mut self,
        gpui: &GpuiSubsystem,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<&mut LiveGpuState, GpuiError> {
        if self.gpu.is_none() {
            let (device, context) = create_dedicated_d3d11_device()?;
            let dxgi_device: IDXGIDevice = device.cast()?;
            let adapter: IDXGIAdapter = unsafe { dxgi_device.GetAdapter()? };
            let factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };
            let overlay_renderer = D3D11OverlayRenderer::new_for_composition(
                device.clone(),
                context.clone(),
                &factory,
                width,
                height,
            )?;
            let mut bound = false;
            if let Some(sc) = overlay_renderer.swapchain() {
                if let Ok(ok) = gpui
                    .dcomp
                    .lock()
                    .bind_overlay_swapchain_for_hwnd(hwnd, sc.clone())
                {
                    bound = ok;
                }
            }
            self.gpu = Some(LiveGpuState {
                device,
                context,
                factory,
                overlay_renderer,
                underlay_renderer: None,
                bound_to_sandwich: bound,
                width: width.max(1),
                height: height.max(1),
            });
        }
        let state = self.gpu.as_mut().expect("gpu initialized");
        if !state.bound_to_sandwich {
            if let Some(sc) = state.overlay_renderer.swapchain() {
                if let Ok(ok) = gpui
                    .dcomp
                    .lock()
                    .bind_overlay_swapchain_for_hwnd(hwnd, sc.clone())
                {
                    state.bound_to_sandwich = ok;
                }
            }
        }
        Ok(state)
    }

    pub fn render_on_ui_thread(
        &mut self,
        gpui: &GpuiSubsystem,
        hwnd: HWND,
        bounds_tree: &BoundsTreeSnapshot,
        template_ctx_provider: &TemplateContextProvider<'_>,
        on_drawer_cmd: &mut dyn FnMut(DrawerCommand),
    ) -> Result<bool, GpuiError> {
        let now = Instant::now();
        let now_ms = now.duration_since(self.start_instant).as_millis() as u64;
        let delta_ms = now
            .duration_since(self.last_frame_instant)
            .as_millis()
            .min(100) as u32;
        self.last_frame_instant = now;

        let (width, height, dpi_scale) = query_hwnd_metrics(hwnd);
        let step = gpui.tick_frame(
            width as f32,
            height as f32,
            dpi_scale,
            now_ms,
            delta_ms,
            bounds_tree,
            template_ctx_provider,
        );

        for cmd in step.drawer_commands {
            on_drawer_cmd(cmd);
        }

        let overlay_active = gpui.sync_post_command_state(step.fallback_batch_count > 0);
        let (underlay_active, underlay_animated) = {
            let u = gpui.underlay.read();
            (u.is_active(), u.is_animated())
        };
        let needs_clear = self.was_visible && !overlay_active;

        if !overlay_active && !needs_clear && !step.underlay_dirty {
            set_live_overlay_active_fast(false);
            set_desired_timer_interval_ms(0);
            OVERLAY_NEEDS_CLEAR_FRAME.store(false, Ordering::Release);
            return Ok(false);
        }

        let gpu = self.ensure_gpu_initialized(gpui, hwnd, width, height)?;
        if gpu.width != width || gpu.height != height {
            gpu.overlay_renderer.resize(width, height)?;
            if let Some(ul) = &mut gpu.underlay_renderer {
                ul.resize(width, height)?;
            }
            gpu.width = width;
            gpu.height = height;
        }

        if underlay_active && step.underlay_dirty {
            if gpu.underlay_renderer.is_none() {
                let ul = D3D11UnderlayRenderer::new(
                    gpu.device.clone(),
                    gpu.context.clone(),
                    &gpu.factory,
                    width,
                    height,
                )?;
                let _ = gpui.dcomp.lock().bind_underlay_swapchain(ul.swapchain().clone());
                gpu.underlay_renderer = Some(ul);
            }
            if let Some(ul) = &mut gpu.underlay_renderer {
                let mut wp = gpui.underlay.write();
                ul.render(&mut wp)?;
            }
        }

        gpu.overlay_renderer
            .apply_textures_delta(&step.egui_output.textures_delta)?;

        if overlay_active {
            let repaint_delay = step
                .egui_output
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map(|v| v.repaint_delay)
                .unwrap_or(Duration::MAX);
            let next_timer_ms = if underlay_animated {
                33
            } else if repaint_delay <= Duration::from_millis(120) {
                repaint_delay.as_millis().clamp(16, 120) as u32
            } else {
                0
            };
            let prims = gpui
                .egui_ctx
                .lock()
                .tessellate(step.egui_output.shapes, dpi_scale);
            gpu.overlay_renderer
                .render_primitives(&prims, dpi_scale, None, true)?;
            self.was_visible = true;
            set_live_overlay_active_fast(true);
            set_desired_timer_interval_ms(next_timer_ms);
            OVERLAY_NEEDS_CLEAR_FRAME.store(false, Ordering::Release);
        } else if needs_clear {
            gpu.overlay_renderer
                .render_primitives(&[], dpi_scale, None, true)?;
            self.was_visible = false;
            set_live_overlay_active_fast(false);
            set_desired_timer_interval_ms(0);
            OVERLAY_NEEDS_CLEAR_FRAME.store(false, Ordering::Release);
        } else if underlay_animated {
            set_desired_timer_interval_ms(33);
        } else {
            set_desired_timer_interval_ms(0);
        }

        self.rendered_frames = self.rendered_frames.saturating_add(1);
        LIVE_RENDERED_FRAMES.fetch_add(1, Ordering::Relaxed);
        let (dev, dev2) = gpui.dcomp.lock().commit_devices_for_hwnd(hwnd);
        let _ = commit_devices_without_callback(dev.as_ref(), dev2.as_ref());
        Ok(overlay_active)
    }

    pub fn test_create_headless_renderer(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<(), GpuiError> {
        let (device, context) = create_dedicated_d3d11_device()?;
        let dxgi_device: IDXGIDevice = device.cast()?;
        let adapter: IDXGIAdapter = unsafe { dxgi_device.GetAdapter()? };
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };
        let overlay_renderer = D3D11OverlayRenderer::new_for_composition(
            device.clone(),
            context.clone(),
            &factory,
            width,
            height,
        )?;
        self.gpu = Some(LiveGpuState {
            device,
            context,
            factory,
            overlay_renderer,
            underlay_renderer: None,
            bound_to_sandwich: false,
            width: width.max(1),
            height: height.max(1),
        });
        Ok(())
    }

    pub fn test_render_headless_egui(
        &mut self,
        gpui: &GpuiSubsystem,
        width: u32,
        height: u32,
    ) -> Result<usize, GpuiError> {
        if self.gpu.is_none() {
            self.test_create_headless_renderer(width, height)?;
        }
        let bounds = BoundsTreeSnapshot::new();
        let empty_ctx = MapTemplateContext::default();
        let step = gpui.tick_frame(
            width as f32,
            height as f32,
            1.0,
            1000,
            16,
            &bounds,
            &|_, _, _, eval| eval(&empty_ctx),
        );
        let prims = gpui.egui_ctx.lock().tessellate(step.egui_output.shapes, 1.0);
        let gpu = self.gpu.as_mut().expect("gpu initialized");
        gpu.overlay_renderer
            .apply_textures_delta(&step.egui_output.textures_delta)?;
        gpu.overlay_renderer
            .render_primitives(&prims, 1.0, None, true)?;
        self.rendered_frames = self.rendered_frames.saturating_add(1);
        LIVE_RENDERED_FRAMES.fetch_add(1, Ordering::Relaxed);
        Ok(prims.len())
    }
}

fn create_dedicated_d3d11_device() -> Result<(ID3D11Device, ID3D11DeviceContext), GpuiError> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let res = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        if res.is_ok() {
            if let (Some(d), Some(c)) = (device, context) {
                return Ok((d, c));
            }
        }
    }
    Err(GpuiError::D3D11(
        "D3D11CreateDevice failed for both hardware and WARP".to_owned(),
    ))
}

pub fn query_hwnd_metrics(hwnd: HWND) -> (u32, u32, f32) {
    if hwnd.0.is_null() {
        return (1280, 720, 1.0);
    }
    let mut rect = RECT::default();
    let ok = unsafe { GetClientRect(hwnd, &mut rect) }.is_ok();
    let width = if ok {
        (rect.right - rect.left).max(1) as u32
    } else {
        1280
    };
    let height = if ok {
        (rect.bottom - rect.top).max(1) as u32
    } else {
        720
    };
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi >= 48 {
        (dpi as f32 / 96.0).clamp(0.5, 4.0)
    } else {
        1.0
    };
    (width, height, scale)
}
