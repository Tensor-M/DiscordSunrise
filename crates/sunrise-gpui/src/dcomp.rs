use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use windows::Win32::Foundation::{BOOL, E_POINTER, HWND, S_OK};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDesktopDevice, IDCompositionDesktopDevice_Vtbl, IDCompositionDevice,
    IDCompositionDevice_Vtbl, IDCompositionDevice2, IDCompositionDevice2_Vtbl,
    IDCompositionDevice3, IDCompositionDevice3_Vtbl, IDCompositionGaussianBlurEffect,
    IDCompositionRectangleClip, IDCompositionTarget, IDCompositionTarget_Vtbl,
    IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE, DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_PRESENT_PARAMETERS, DXGI_SWAP_CHAIN_DESC1, IDXGISwapChain1,
};
use windows::Win32::System::Memory::{PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtect};
use windows::core::{GUID, HRESULT, IUnknown, Interface};

use crate::error::GpuiError;

pub const DCOMP_DISABLE_ENV: &str = "GPUI_DISABLE_DIRECT_COMPOSITION";

pub type FnDCompCreateDevice = unsafe extern "system" fn(
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

pub type FnDCompCreateDevice2 = unsafe extern "system" fn(
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

pub type FnDCompCreateDevice3 = unsafe extern "system" fn(
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

pub type FnCreateTargetForHwnd = unsafe extern "system" fn(
    *mut c_void,
    HWND,
    BOOL,
    *mut *mut c_void,
) -> HRESULT;

pub type FnTargetSetRoot = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT;

pub type FnDeviceCommit = unsafe extern "system" fn(*mut c_void) -> HRESULT;

pub type FnSwapChainPresent1 = unsafe extern "system" fn(
    *mut c_void,
    u32,
    DXGI_PRESENT,
    *const DXGI_PRESENT_PARAMETERS,
) -> HRESULT;

pub type FnCreateSwapChainForComposition = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    *const DXGI_SWAP_CHAIN_DESC1,
    *mut c_void,
    *mut *mut c_void,
) -> HRESULT;

const DCOMP_DEVICE_COMMIT_SLOT: usize =
    std::mem::offset_of!(IDCompositionDevice_Vtbl, Commit) / std::mem::size_of::<usize>();
const DCOMP_DEVICE_CREATE_TARGET_SLOT: usize =
    std::mem::offset_of!(IDCompositionDevice_Vtbl, CreateTargetForHwnd)
        / std::mem::size_of::<usize>();
const DCOMP_DEVICE2_COMMIT_SLOT: usize =
    std::mem::offset_of!(IDCompositionDevice2_Vtbl, Commit) / std::mem::size_of::<usize>();
const DCOMP_DEVICE3_COMMIT_SLOT: usize =
    std::mem::offset_of!(IDCompositionDevice3_Vtbl, base__) / std::mem::size_of::<usize>()
        + DCOMP_DEVICE2_COMMIT_SLOT;
const DCOMP_DESKTOP_COMMIT_SLOT: usize =
    std::mem::offset_of!(IDCompositionDesktopDevice_Vtbl, base__) / std::mem::size_of::<usize>()
        + DCOMP_DEVICE2_COMMIT_SLOT;
const DCOMP_DESKTOP_CREATE_TARGET_SLOT: usize =
    std::mem::offset_of!(IDCompositionDesktopDevice_Vtbl, CreateTargetForHwnd)
        / std::mem::size_of::<usize>();
const DCOMP_TARGET_SET_ROOT_SLOT: usize =
    std::mem::offset_of!(IDCompositionTarget_Vtbl, SetRoot) / std::mem::size_of::<usize>();

const _: () = assert!(DCOMP_DEVICE_COMMIT_SLOT == 3);
const _: () = assert!(DCOMP_DEVICE_CREATE_TARGET_SLOT == 6);
const _: () = assert!(DCOMP_DEVICE2_COMMIT_SLOT == 3);
const _: () = assert!(DCOMP_DEVICE3_COMMIT_SLOT == 3);
const _: () = assert!(DCOMP_DESKTOP_COMMIT_SLOT == 3);
const _: () = assert!(DCOMP_DESKTOP_CREATE_TARGET_SLOT == 24);
const _: () = assert!(DCOMP_TARGET_SET_ROOT_SLOT == 3);

static ORIG_DCOMP_CREATE_DEVICE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DCOMP_CREATE_DEVICE2: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DCOMP_CREATE_DEVICE3: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CREATE_TARGET_FOR_HWND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DESKTOP_CREATE_TARGET_FOR_HWND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_TARGET_SET_ROOT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DEVICE_COMMIT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DEVICE2_COMMIT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DEVICE3_COMMIT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DESKTOP_DEVICE_COMMIT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SWAPCHAIN_PRESENT1: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CREATE_SWAPCHAIN_FOR_COMP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static UNDERLAY_ACTIVE_GLOBAL: AtomicBool = AtomicBool::new(false);
static OVERLAY_VISIBLE_GLOBAL: AtomicBool = AtomicBool::new(false);
static FALLBACK_PRESENT_COUNT: AtomicU64 = AtomicU64::new(0);
static SET_ROOT_FALLBACK_COUNT: AtomicU64 = AtomicU64::new(0);

static ACTIVE_SANDWICH: OnceLock<Arc<Mutex<DCompSandwich>>> = OnceLock::new();
static COMMIT_CALLBACK: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);
static COMMIT_VTABLE_ORIGS: OnceLock<Mutex<FxHashMap<usize, usize>>> = OnceLock::new();
static CREATE_TARGET_VTABLE_ORIGS: OnceLock<Mutex<FxHashMap<usize, usize>>> = OnceLock::new();
static SET_ROOT_VTABLE_ORIGS: OnceLock<Mutex<FxHashMap<usize, usize>>> = OnceLock::new();
static VTABLE_PATCH_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    static IN_SET_ROOT: Cell<bool> = const { Cell::new(false) };
    static IN_COMMIT: Cell<bool> = const { Cell::new(false) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositionMode {
    DirectCompositionSandwich,
    FullFramePresentFallback,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ClipRectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl ClipRectF {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn intersect(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    pub fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandwichLayerSlot {
    UnderlayLayer,
    PhoenixGpuiRoot,
    OverlayLayer,
    StudioLayer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerTreeState {
    pub attached: bool,
    pub rewrap_count: u64,
    pub ordered_children: Vec<SandwichLayerSlot>,
    pub underlay_active: bool,
    pub hdr_alpha_overridden: bool,
    pub studio_attached: bool,
    pub mode: CompositionMode,
}

impl Default for LayerTreeState {
    fn default() -> Self {
        Self {
            attached: false,
            rewrap_count: 0,
            ordered_children: vec![
                SandwichLayerSlot::UnderlayLayer,
                SandwichLayerSlot::PhoenixGpuiRoot,
                SandwichLayerSlot::OverlayLayer,
            ],
            underlay_active: false,
            hdr_alpha_overridden: false,
            studio_attached: false,
            mode: detect_composition_mode(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SwapChainAlphaDecision {
    pub original_format: DXGI_FORMAT,
    pub original_alpha_mode: DXGI_ALPHA_MODE,
    pub patched_alpha_mode: DXGI_ALPHA_MODE,
    pub root_clear_rgba: [f32; 4],
    pub patched_for_hdr_underlay: bool,
}

pub fn is_direct_composition_disabled() -> bool {
    std::env::var(DCOMP_DISABLE_ENV)
        .map(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
        .unwrap_or(false)
}

pub fn detect_composition_mode() -> CompositionMode {
    if is_direct_composition_disabled() {
        CompositionMode::FullFramePresentFallback
    } else {
        CompositionMode::DirectCompositionSandwich
    }
}

pub fn patch_swapchain_desc_for_underlay(
    desc: &mut DXGI_SWAP_CHAIN_DESC1,
    underlay_active: bool,
) -> SwapChainAlphaDecision {
    let original_format = desc.Format;
    let original_alpha_mode = desc.AlphaMode;
    let mut patched_for_hdr_underlay = false;

    if underlay_active && desc.AlphaMode == DXGI_ALPHA_MODE_IGNORE {
        desc.AlphaMode = DXGI_ALPHA_MODE_PREMULTIPLIED;
        patched_for_hdr_underlay = desc.Format == DXGI_FORMAT_R10G10B10A2_UNORM;
    }

    let root_clear_rgba = root_clear_color(underlay_active);

    SwapChainAlphaDecision {
        original_format,
        original_alpha_mode,
        patched_alpha_mode: desc.AlphaMode,
        root_clear_rgba,
        patched_for_hdr_underlay,
    }
}

pub fn root_clear_color(underlay_active: bool) -> [f32; 4] {
    if underlay_active {
        [0.0, 0.0, 0.0, 0.0]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

pub fn should_force_full_frame_present(mode: CompositionMode, overlay_visible: bool) -> bool {
    mode == CompositionMode::FullFramePresentFallback && overlay_visible
}

pub fn sanitize_present_parameters(
    mode: CompositionMode,
    overlay_visible: bool,
    params: &mut DXGI_PRESENT_PARAMETERS,
) -> bool {
    if should_force_full_frame_present(mode, overlay_visible) {
        params.DirtyRectsCount = 0;
        params.pDirtyRects = std::ptr::null_mut();
        params.pScrollRect = std::ptr::null_mut();
        params.pScrollOffset = std::ptr::null_mut();
        FALLBACK_PRESENT_COUNT.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        false
    }
}

pub fn fallback_present_count() -> u64 {
    FALLBACK_PRESENT_COUNT.load(Ordering::Relaxed)
}

pub fn set_root_fallback_count() -> u64 {
    SET_ROOT_FALLBACK_COUNT.load(Ordering::Relaxed)
}

pub fn set_global_underlay_active(active: bool) {
    UNDERLAY_ACTIVE_GLOBAL.store(active, Ordering::Release);
}

pub fn is_global_underlay_active() -> bool {
    UNDERLAY_ACTIVE_GLOBAL.load(Ordering::Acquire)
}

pub fn set_global_overlay_visible(visible: bool) {
    OVERLAY_VISIBLE_GLOBAL.store(visible, Ordering::Release);
}

pub fn is_global_overlay_visible() -> bool {
    OVERLAY_VISIBLE_GLOBAL.load(Ordering::Acquire)
}

pub fn register_global_sandwich(sandwich: Arc<Mutex<DCompSandwich>>) {
    let _ = ACTIVE_SANDWICH.set(sandwich);
}

pub fn global_sandwich() -> Option<Arc<Mutex<DCompSandwich>>> {
    ACTIVE_SANDWICH.get().cloned()
}

pub fn register_commit_callback(cb: impl Fn() + Send + Sync + 'static) {
    *COMMIT_CALLBACK.lock() = Some(Arc::new(cb));
}

pub struct DCompIatHooks {
    pub dcomp_create_device: *const c_void,
    pub dcomp_create_device2: *const c_void,
    pub dcomp_create_device3: *const c_void,
}

pub fn dcomp_iat_hook_targets() -> DCompIatHooks {
    DCompIatHooks {
        dcomp_create_device: sunrise_dcomp_create_device as *const c_void,
        dcomp_create_device2: sunrise_dcomp_create_device2 as *const c_void,
        dcomp_create_device3: sunrise_dcomp_create_device3 as *const c_void,
    }
}

pub fn install_dcomp_orig_ptrs(
    create_device: *mut c_void,
    create_device2: *mut c_void,
    create_device3: *mut c_void,
) {
    if !create_device.is_null() {
        ORIG_DCOMP_CREATE_DEVICE.store(create_device, Ordering::Release);
    }
    if !create_device2.is_null() {
        ORIG_DCOMP_CREATE_DEVICE2.store(create_device2, Ordering::Release);
    }
    if !create_device3.is_null() {
        ORIG_DCOMP_CREATE_DEVICE3.store(create_device3, Ordering::Release);
    }
}

struct TargetSandwichEntry {
    hwnd: isize,
    owner_device_key: usize,
    owner_device: Option<IUnknown>,
    device: Option<IDCompositionDevice>,
    device2: Option<IDCompositionDevice2>,
    device3: Option<IDCompositionDevice3>,
    target: Option<IDCompositionTarget>,
    container_root: Option<IDCompositionVisual>,
    underlay_layer: Option<IDCompositionVisual>,
    gpui_root_layer: Option<IDCompositionVisual>,
    overlay_layer: Option<IDCompositionVisual>,
    studio_layer: Option<IDCompositionVisual>,
    fallback_passthrough: bool,
}

unsafe impl Send for TargetSandwichEntry {}

impl TargetSandwichEntry {
    fn from_device_unknown(hwnd: HWND, owner_key: usize, owner_unknown: Option<IUnknown>) -> Self {
        let device = owner_unknown
            .as_ref()
            .and_then(|u| u.cast::<IDCompositionDevice>().ok());
        let device2 = owner_unknown
            .as_ref()
            .and_then(|u| u.cast::<IDCompositionDevice2>().ok());
        let device3 = owner_unknown
            .as_ref()
            .and_then(|u| u.cast::<IDCompositionDevice3>().ok());
        Self {
            hwnd: hwnd.0 as isize,
            owner_device_key: owner_key,
            owner_device: owner_unknown,
            device,
            device2,
            device3,
            target: None,
            container_root: None,
            underlay_layer: None,
            gpui_root_layer: None,
            overlay_layer: None,
            studio_layer: None,
            fallback_passthrough: false,
        }
    }

    fn create_layer(&self) -> Result<IDCompositionVisual, GpuiError> {
        if let Some(dev) = &self.device {
            return unsafe { dev.CreateVisual() }
                .map_err(|e| GpuiError::DirectComposition(e.to_string()));
        }
        if let Some(dev2) = &self.device2 {
            let v2 = unsafe { dev2.CreateVisual() }
                .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            return v2
                .cast::<IDCompositionVisual>()
                .map_err(|e| GpuiError::DirectComposition(e.to_string()));
        }
        Err(GpuiError::DirectComposition(
            "no composition device bound to target".to_owned(),
        ))
    }

    fn ensure_layers(&mut self) -> Result<(), GpuiError> {
        if self.container_root.is_none() {
            self.container_root = Some(self.create_layer()?);
        }
        if self.underlay_layer.is_none() {
            self.underlay_layer = Some(self.create_layer()?);
        }
        if self.overlay_layer.is_none() {
            self.overlay_layer = Some(self.create_layer()?);
        }
        Ok(())
    }
}

pub struct DCompSandwich {
    pub state: LayerTreeState,
    hwnd: Option<isize>,
    active_target_key: Option<usize>,
    target_entries: FxHashMap<usize, TargetSandwichEntry>,
    registered_devices: Vec<usize>,
    device: Option<IDCompositionDevice>,
    device2: Option<IDCompositionDevice2>,
    device3: Option<IDCompositionDevice3>,
    target: Option<IDCompositionTarget>,
    container_root: Option<IDCompositionVisual>,
    underlay_layer: Option<IDCompositionVisual>,
    gpui_root_layer: Option<IDCompositionVisual>,
    overlay_layer: Option<IDCompositionVisual>,
    studio_layer: Option<IDCompositionVisual>,
    underlay_blur: Option<IDCompositionGaussianBlurEffect>,
    overlay_clip: Option<IDCompositionRectangleClip>,
    underlay_swapchain: Option<IDXGISwapChain1>,
    overlay_swapchain: Option<IDXGISwapChain1>,
    overlay_target_hwnd: Option<isize>,
}

unsafe impl Send for DCompSandwich {}

impl Default for DCompSandwich {
    fn default() -> Self {
        Self::new()
    }
}

impl DCompSandwich {
    pub fn new() -> Self {
        Self {
            state: LayerTreeState::default(),
            hwnd: None,
            active_target_key: None,
            target_entries: FxHashMap::default(),
            registered_devices: Vec::new(),
            device: None,
            device2: None,
            device3: None,
            target: None,
            container_root: None,
            underlay_layer: None,
            gpui_root_layer: None,
            overlay_layer: None,
            studio_layer: None,
            underlay_blur: None,
            overlay_clip: None,
            underlay_swapchain: None,
            overlay_swapchain: None,
            overlay_target_hwnd: None,
        }
    }

    pub fn set_mode(&mut self, mode: CompositionMode) {
        self.state.mode = mode;
    }

    pub fn mode(&self) -> CompositionMode {
        self.state.mode
    }

    pub fn hwnd(&self) -> Option<HWND> {
        self.hwnd.map(|raw| HWND(raw as *mut c_void))
    }

    pub fn set_hwnd(&mut self, hwnd: HWND) {
        self.hwnd = Some(hwnd.0 as isize);
    }

    pub fn device(&self) -> Option<&IDCompositionDevice> {
        self.device.as_ref()
    }

    pub fn device2(&self) -> Option<&IDCompositionDevice2> {
        self.device2.as_ref()
    }

    pub fn device3(&self) -> Option<&IDCompositionDevice3> {
        self.device3.as_ref()
    }

    pub fn overlay_layer(&self) -> Option<&IDCompositionVisual> {
        self.overlay_layer.as_ref()
    }

    pub fn underlay_layer(&self) -> Option<&IDCompositionVisual> {
        self.underlay_layer.as_ref()
    }

    pub fn studio_layer(&self) -> Option<&IDCompositionVisual> {
        self.studio_layer.as_ref()
    }

    pub fn target_count(&self) -> usize {
        self.target_entries.len()
    }

    pub fn target_owner_device_key(&self, target_key: usize) -> Option<usize> {
        self.target_entries
            .get(&target_key)
            .map(|e| e.owner_device_key)
    }

    pub fn is_target_fallback(&self, target_key: usize) -> bool {
        self.target_entries
            .get(&target_key)
            .map(|e| e.fallback_passthrough)
            .unwrap_or(false)
    }

    pub fn set_underlay_active(&mut self, active: bool) {
        self.state.underlay_active = active;
        set_global_underlay_active(active);
    }

    pub fn attach_device_from_unknown(&mut self, unknown: &IUnknown) -> Result<(), GpuiError> {
        let key = unknown.as_raw() as usize;
        if !self.registered_devices.contains(&key) {
            self.registered_devices.push(key);
        }
        if self.active_target_key.is_none() {
            if let Ok(dev) = unknown.cast::<IDCompositionDevice>() {
                self.device = Some(dev);
            }
            if let Ok(dev2) = unknown.cast::<IDCompositionDevice2>() {
                self.device2 = Some(dev2);
            }
            if let Ok(dev3) = unknown.cast::<IDCompositionDevice3>() {
                self.device3 = Some(dev3);
            }
        }
        Ok(())
    }

    pub fn register_target_for_device(
        &mut self,
        target_key: usize,
        owner_device_key: usize,
        owner_unknown: Option<IUnknown>,
        hwnd: HWND,
    ) {
        if !hwnd.0.is_null() {
            self.hwnd = Some(hwnd.0 as isize);
        }
        let entry = TargetSandwichEntry::from_device_unknown(hwnd, owner_device_key, owner_unknown);
        self.target_entries.insert(target_key, entry);
    }

    pub fn mark_target_fallback(&mut self, target_key: usize) {
        SET_ROOT_FALLBACK_COUNT.fetch_add(1, Ordering::Relaxed);
        if let Some(entry) = self.target_entries.get_mut(&target_key) {
            entry.fallback_passthrough = true;
        }
        if self.active_target_key == Some(target_key) {
            self.state.attached = false;
        }
    }

    fn create_layer(&self) -> Result<IDCompositionVisual, GpuiError> {
        if let Some(dev) = &self.device {
            return unsafe { dev.CreateVisual() }
                .map_err(|e| GpuiError::DirectComposition(e.to_string()));
        }
        if let Some(dev2) = &self.device2 {
            let v2 = unsafe { dev2.CreateVisual() }
                .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            return v2
                .cast::<IDCompositionVisual>()
                .map_err(|e| GpuiError::DirectComposition(e.to_string()));
        }
        Err(GpuiError::DirectComposition(
            "no composition device bound".to_owned(),
        ))
    }

    pub fn ensure_sandwich_layers(&mut self) -> Result<(), GpuiError> {
        if let Some(active_key) = self.active_target_key {
            if let Some(entry) = self.target_entries.get_mut(&active_key) {
                entry.ensure_layers()?;
                self.sync_active_fields_from_entry(active_key);
                return Ok(());
            }
        }
        if self.container_root.is_none() {
            self.container_root = Some(self.create_layer()?);
        }
        if self.underlay_layer.is_none() {
            self.underlay_layer = Some(self.create_layer()?);
        }
        if self.overlay_layer.is_none() {
            self.overlay_layer = Some(self.create_layer()?);
        }
        Ok(())
    }

    fn sync_active_fields_from_entry(&mut self, target_key: usize) {
        if let Some(entry) = self.target_entries.get(&target_key) {
            self.active_target_key = Some(target_key);
            if entry.hwnd != 0 {
                self.hwnd = Some(entry.hwnd);
            }
            self.device = entry.device.clone();
            self.device2 = entry.device2.clone();
            self.device3 = entry.device3.clone();
            self.target = entry.target.clone();
            self.container_root = entry.container_root.clone();
            self.underlay_layer = entry.underlay_layer.clone();
            self.gpui_root_layer = entry.gpui_root_layer.clone();
            self.overlay_layer = entry.overlay_layer.clone();
            self.studio_layer = entry.studio_layer.clone();
        }
    }

    pub fn bind_overlay_swapchain(&mut self, swapchain: IDXGISwapChain1) -> Result<(), GpuiError> {
        let hwnd = self.hwnd().unwrap_or(HWND(std::ptr::null_mut()));
        let _ = self.bind_overlay_swapchain_for_hwnd(hwnd, swapchain)?;
        Ok(())
    }

    pub fn bind_overlay_swapchain_for_hwnd(
        &mut self,
        hwnd: HWND,
        swapchain: IDXGISwapChain1,
    ) -> Result<bool, GpuiError> {
        let target_hwnd = hwnd.0 as isize;
        if target_hwnd != 0 {
            self.overlay_target_hwnd = Some(target_hwnd);
        }
        let matching_key = if target_hwnd != 0 {
            self.target_entries
                .iter()
                .find(|(_, e)| e.hwnd == target_hwnd && !e.fallback_passthrough)
                .map(|(&k, _)| k)
        } else {
            None
        }
        .or(self.active_target_key);

        if let Some(key) = matching_key {
            if let Some(entry) = self.target_entries.get_mut(&key) {
                entry.ensure_layers()?;
                if let Some(overlay) = &entry.overlay_layer {
                    let unk: IUnknown = swapchain
                        .cast()
                        .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                    unsafe { overlay.SetContent(&unk) }
                        .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                }
            }
            self.sync_active_fields_from_entry(key);
            self.overlay_swapchain = Some(swapchain);
            return Ok(true);
        }

        self.ensure_sandwich_layers()?;
        if let Some(overlay) = &self.overlay_layer {
            let unk: IUnknown = swapchain
                .cast()
                .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            unsafe { overlay.SetContent(&unk) }
                .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
        }
        self.overlay_swapchain = Some(swapchain);
        Ok(self.overlay_layer.is_some())
    }

    pub fn bind_underlay_swapchain(&mut self, swapchain: IDXGISwapChain1) -> Result<(), GpuiError> {
        self.ensure_sandwich_layers()?;
        if let Some(underlay) = &self.underlay_layer {
            let unk: IUnknown = swapchain
                .cast()
                .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            unsafe { underlay.SetContent(&unk) }
                .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
        }
        self.underlay_swapchain = Some(swapchain);
        Ok(())
    }

    pub fn set_underlay_blur_radius(&mut self, blur_px: f32) -> Result<(), GpuiError> {
        let Some(underlay) = &self.underlay_layer else {
            return Ok(());
        };
        if blur_px <= 0.01 {
            unsafe { underlay.SetEffect(None) }
                .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            self.underlay_blur = None;
            return Ok(());
        }
        if let Some(dev3) = &self.device3 {
            let effect = match &self.underlay_blur {
                Some(existing) => existing.clone(),
                None => {
                    let created = unsafe { dev3.CreateGaussianBlurEffect() }
                        .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                    self.underlay_blur = Some(created.clone());
                    created
                }
            };
            unsafe {
                effect
                    .SetStandardDeviation2((blur_px / 3.0).clamp(0.0, 250.0))
                    .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                underlay
                    .SetEffect(&effect)
                    .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            }
        }
        Ok(())
    }

    pub fn set_overlay_clip(&mut self, clip: Option<ClipRectF>) -> Result<(), GpuiError> {
        let Some(overlay) = &self.overlay_layer else {
            return Ok(());
        };
        match clip {
            None => unsafe {
                overlay
                    .SetClip(None)
                    .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            },
            Some(rect) => {
                let clip_obj = if let Some(existing) = &self.overlay_clip {
                    existing.clone()
                } else if let Some(dev) = &self.device {
                    let created = unsafe { dev.CreateRectangleClip() }
                        .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                    self.overlay_clip = Some(created.clone());
                    created
                } else if let Some(dev2) = &self.device2 {
                    let created = unsafe { dev2.CreateRectangleClip() }
                        .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                    self.overlay_clip = Some(created.clone());
                    created
                } else {
                    return Ok(());
                };
                unsafe {
                    clip_obj
                        .SetLeft2(rect.left)
                        .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                    clip_obj
                        .SetTop2(rect.top)
                        .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                    clip_obj
                        .SetRight2(rect.right)
                        .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                    clip_obj
                        .SetBottom2(rect.bottom)
                        .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                    overlay
                        .SetClip(&clip_obj)
                        .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
                }
            }
        }
        Ok(())
    }

    pub fn attach_studio_layer(&mut self) -> Result<IDCompositionVisual, GpuiError> {
        self.ensure_sandwich_layers()?;
        if let Some(existing) = &self.studio_layer {
            return Ok(existing.clone());
        }
        let studio = self.create_layer()?;
        if let (Some(container), Some(overlay)) = (&self.container_root, &self.overlay_layer) {
            unsafe {
                container
                    .AddVisual(&studio, true, overlay)
                    .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            }
        }
        if let Some(active_key) = self.active_target_key {
            if let Some(entry) = self.target_entries.get_mut(&active_key) {
                entry.studio_layer = Some(studio.clone());
            }
        }
        self.studio_layer = Some(studio.clone());
        self.state.studio_attached = true;
        self.sync_logical_order();
        Ok(studio)
    }

    pub fn detach_studio_layer(&mut self) -> Result<(), GpuiError> {
        if let (Some(container), Some(studio)) = (&self.container_root, self.studio_layer.take()) {
            let _ = unsafe { container.RemoveVisual(&studio) };
        }
        if let Some(active_key) = self.active_target_key {
            if let Some(entry) = self.target_entries.get_mut(&active_key) {
                entry.studio_layer = None;
            }
        }
        self.state.studio_attached = false;
        self.sync_logical_order();
        self.commit()
    }

    pub fn wrap_gpui_root_on_target(
        &mut self,
        target: IDCompositionTarget,
        gpui_root: Option<IDCompositionVisual>,
    ) -> Result<Option<IDCompositionVisual>, GpuiError> {
        let target_key = target.as_raw() as usize;
        let Some(entry) = self.target_entries.get_mut(&target_key) else {
            return Ok(None);
        };
        if entry.owner_device.is_none() || entry.fallback_passthrough {
            return Ok(None);
        }
        entry.target = Some(target);

        let Some(phoenix_root) = gpui_root else {
            if let Some(container) = &entry.container_root {
                if let Some(prev) = entry.gpui_root_layer.take() {
                    let _ = unsafe { container.RemoveVisual(&prev) };
                }
            }
            self.sync_active_fields_from_entry(target_key);
            self.state.attached = false;
            return Ok(None);
        };

        entry.ensure_layers()?;
        let container = entry.container_root.clone().ok_or_else(|| {
            GpuiError::DirectComposition("container root missing".to_owned())
        })?;
        let underlay = entry.underlay_layer.clone().ok_or_else(|| {
            GpuiError::DirectComposition("underlay layer missing".to_owned())
        })?;
        let overlay = entry.overlay_layer.clone().ok_or_else(|| {
            GpuiError::DirectComposition("overlay layer missing".to_owned())
        })?;

        if phoenix_root.as_raw() == container.as_raw() {
            self.sync_active_fields_from_entry(target_key);
            return Ok(Some(container));
        }

        if let Some(swapchain) = &self.underlay_swapchain {
            if let Ok(unk) = swapchain.cast::<IUnknown>() {
                let _ = unsafe { underlay.SetContent(&unk) };
            }
        }
        if let Some(swapchain) = &self.overlay_swapchain {
            let hwnd_matches = self
                .overlay_target_hwnd
                .map(|want| want == 0 || entry.hwnd == want)
                .unwrap_or(true);
            if hwnd_matches {
                if let Ok(unk) = swapchain.cast::<IUnknown>() {
                    let _ = unsafe { overlay.SetContent(&unk) };
                }
            }
        }

        unsafe {
            let _ = container.RemoveAllVisuals();
            container
                .AddVisual(&underlay, false, None)
                .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            container
                .AddVisual(&phoenix_root, true, &underlay)
                .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            container
                .AddVisual(&overlay, true, &phoenix_root)
                .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            if let Some(studio) = &entry.studio_layer {
                container
                    .AddVisual(studio, true, &overlay)
                    .map_err(|e| GpuiError::DirectComposition(e.to_string()))?;
            }
        }

        entry.gpui_root_layer = Some(phoenix_root);
        self.sync_active_fields_from_entry(target_key);
        self.state.attached = true;
        self.state.rewrap_count = self.state.rewrap_count.saturating_add(1);
        self.sync_logical_order();
        Ok(Some(container))
    }

    pub fn simulate_rewrap(&mut self, include_studio: bool) {
        self.state.attached = true;
        self.state.rewrap_count = self.state.rewrap_count.saturating_add(1);
        self.state.studio_attached = include_studio;
        self.sync_logical_order();
    }

    pub fn commit(&self) -> Result<(), GpuiError> {
        let (dev, dev2) = (self.device.clone(), self.device2.clone());
        commit_devices_without_callback(dev.as_ref(), dev2.as_ref())
    }

    pub fn commit_for_hwnd(&self, hwnd: HWND) -> Result<(), GpuiError> {
        let (dev, dev2) = self.commit_devices_for_hwnd(hwnd);
        commit_devices_without_callback(dev.as_ref(), dev2.as_ref())
    }

    pub fn commit_devices_for_hwnd(
        &self,
        hwnd: HWND,
    ) -> (Option<IDCompositionDevice>, Option<IDCompositionDevice2>) {
        let target_hwnd = hwnd.0 as isize;
        if target_hwnd != 0 {
            if let Some(entry) = self
                .target_entries
                .values()
                .find(|e| e.hwnd == target_hwnd && !e.fallback_passthrough)
            {
                if entry.device.is_some() || entry.device2.is_some() {
                    return (entry.device.clone(), entry.device2.clone());
                }
            }
        }
        (self.device.clone(), self.device2.clone())
    }

    fn sync_logical_order(&mut self) {
        self.state.ordered_children.clear();
        self.state
            .ordered_children
            .push(SandwichLayerSlot::UnderlayLayer);
        self.state
            .ordered_children
            .push(SandwichLayerSlot::PhoenixGpuiRoot);
        self.state
            .ordered_children
            .push(SandwichLayerSlot::OverlayLayer);
        if self.state.studio_attached {
            self.state
                .ordered_children
                .push(SandwichLayerSlot::StudioLayer);
        }
    }
}

pub fn commit_devices_without_callback(
    dev: Option<&IDCompositionDevice>,
    dev2: Option<&IDCompositionDevice2>,
) -> Result<(), GpuiError> {
    let prev = IN_COMMIT.with(|flag| flag.replace(true));
    let res = if let Some(d) = dev {
        unsafe { d.Commit() }.map_err(|e| GpuiError::DirectComposition(e.to_string()))
    } else if let Some(d2) = dev2 {
        unsafe { d2.Commit() }.map_err(|e| GpuiError::DirectComposition(e.to_string()))
    } else {
        Ok(())
    };
    IN_COMMIT.with(|flag| flag.set(prev));
    res
}

pub fn create_premultiplied_swapchain_desc(width: u32, height: u32) -> DXGI_SWAP_CHAIN_DESC1 {
    let mut desc = DXGI_SWAP_CHAIN_DESC1::default();
    desc.Width = width.max(1);
    desc.Height = height.max(1);
    desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.SampleDesc.Count = 1;
    desc.SampleDesc.Quality = 0;
    desc.BufferUsage = windows::Win32::Graphics::Dxgi::DXGI_USAGE_RENDER_TARGET_OUTPUT;
    desc.BufferCount = 2;
    desc.Scaling = windows::Win32::Graphics::Dxgi::DXGI_SCALING_STRETCH;
    desc.SwapEffect = windows::Win32::Graphics::Dxgi::DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
    desc.AlphaMode = DXGI_ALPHA_MODE_PREMULTIPLIED;
    desc
}

pub unsafe fn clear_swapchain_root_for_underlay(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    swapchain: &IDXGISwapChain1,
    underlay_active: bool,
) -> Result<(), GpuiError> {
    let backbuffer: ID3D11Texture2D = unsafe { swapchain.GetBuffer(0)? };
    let mut rtv: Option<ID3D11RenderTargetView> = None;
    unsafe { device.CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))? };
    let rtv = rtv.ok_or_else(|| GpuiError::D3D11("failed to create root rtv".to_owned()))?;
    let color = root_clear_color(underlay_active);
    unsafe {
        context.ClearRenderTargetView(&rtv, &color);
    }
    Ok(())
}

fn commit_vtable_map() -> &'static Mutex<FxHashMap<usize, usize>> {
    COMMIT_VTABLE_ORIGS.get_or_init(|| Mutex::new(FxHashMap::default()))
}

fn create_target_vtable_map() -> &'static Mutex<FxHashMap<usize, usize>> {
    CREATE_TARGET_VTABLE_ORIGS.get_or_init(|| Mutex::new(FxHashMap::default()))
}

fn set_root_vtable_map() -> &'static Mutex<FxHashMap<usize, usize>> {
    SET_ROOT_VTABLE_ORIGS.get_or_init(|| Mutex::new(FxHashMap::default()))
}

fn is_our_commit_thunk(addr: usize) -> bool {
    addr == (sunrise_dcomp_device_commit as *const c_void as usize)
        || addr == (sunrise_dcomp_device2_commit as *const c_void as usize)
        || addr == (sunrise_dcomp_device3_commit as *const c_void as usize)
        || addr == (sunrise_dcomp_desktop_device_commit as *const c_void as usize)
}

fn is_our_create_target_thunk(addr: usize) -> bool {
    addr == (sunrise_dcomp_create_target_for_hwnd as *const c_void as usize)
        || addr == (sunrise_dcomp_desktop_create_target_for_hwnd as *const c_void as usize)
}

pub unsafe fn patch_com_vtable_slot_dedup(
    object: *mut c_void,
    slot_index: usize,
    detour: *mut c_void,
    orig_store: &AtomicPtr<c_void>,
    vtable_map: &Mutex<FxHashMap<usize, usize>>,
    is_own_thunk: fn(usize) -> bool,
) -> bool {
    if object.is_null() || detour.is_null() {
        return false;
    }
    unsafe {
        let vtable = *(object as *const *mut *mut c_void);
        if vtable.is_null() {
            return false;
        }
        let vtable_key = vtable as usize;
        let mut map = vtable_map.lock();
        if map.contains_key(&vtable_key) {
            return true;
        }
        let _patch_guard = VTABLE_PATCH_LOCK.lock();
        let slot_ptr = vtable.add(slot_index);
        let slot_atomic = AtomicPtr::from_ptr(slot_ptr);
        let current = slot_atomic.load(Ordering::Acquire);
        let current_addr = current as usize;
        if current == detour || is_own_thunk(current_addr) {
            return true;
        }
        let mut old_protect = PAGE_PROTECTION_FLAGS(0);
        if VirtualProtect(
            slot_ptr as *const c_void,
            std::mem::size_of::<*mut c_void>(),
            PAGE_READWRITE,
            &mut old_protect,
        )
        .is_err()
        {
            return false;
        }
        map.insert(vtable_key, current_addr);
        let _ = orig_store.compare_exchange(
            std::ptr::null_mut(),
            current,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        slot_atomic.store(detour, Ordering::Release);
        let mut ignored = PAGE_PROTECTION_FLAGS(0);
        let _ = VirtualProtect(
            slot_ptr as *const c_void,
            std::mem::size_of::<*mut c_void>(),
            old_protect,
            &mut ignored,
        );
    }
    true
}

unsafe fn lookup_vtable_orig(
    object: *mut c_void,
    vtable_map: &Mutex<FxHashMap<usize, usize>>,
    fallback: &AtomicPtr<c_void>,
) -> *mut c_void {
    if !object.is_null() {
        let vtable_key = unsafe { *(object as *const usize) };
        if let Some(&orig_addr) = vtable_map.lock().get(&vtable_key) {
            if orig_addr != 0 {
                return orig_addr as *mut c_void;
            }
        }
    }
    fallback.load(Ordering::Acquire)
}

pub unsafe fn attach_hooks_to_dcomp_unknown(unknown: &IUnknown) {
    unsafe { attach_dcomp_device_hooks(unknown.as_raw(), std::ptr::null()) };
}

unsafe fn attach_dcomp_device_hooks(raw_device: *mut c_void, _iid: *const GUID) {
    if raw_device.is_null() {
        return;
    }
    let unknown_ref = unsafe { IUnknown::from_raw_borrowed(&raw_device) };
    let Some(unknown) = unknown_ref else {
        return;
    };

    if let Some(sandwich) = global_sandwich() {
        let _ = sandwich.lock().attach_device_from_unknown(unknown);
    }

    let c_map = commit_vtable_map();
    let t_map = create_target_vtable_map();

    if let Ok(dev) = unknown.cast::<IDCompositionDevice>() {
        unsafe {
            patch_com_vtable_slot_dedup(
                dev.as_raw(),
                DCOMP_DEVICE_COMMIT_SLOT,
                sunrise_dcomp_device_commit as *mut c_void,
                &ORIG_DEVICE_COMMIT,
                c_map,
                is_our_commit_thunk,
            );
            patch_com_vtable_slot_dedup(
                dev.as_raw(),
                DCOMP_DEVICE_CREATE_TARGET_SLOT,
                sunrise_dcomp_create_target_for_hwnd as *mut c_void,
                &ORIG_CREATE_TARGET_FOR_HWND,
                t_map,
                is_our_create_target_thunk,
            );
        }
    }

    if let Ok(dev2) = unknown.cast::<IDCompositionDevice2>() {
        unsafe {
            patch_com_vtable_slot_dedup(
                dev2.as_raw(),
                DCOMP_DEVICE2_COMMIT_SLOT,
                sunrise_dcomp_device2_commit as *mut c_void,
                &ORIG_DEVICE2_COMMIT,
                c_map,
                is_our_commit_thunk,
            );
        }
    }

    if let Ok(dev3) = unknown.cast::<IDCompositionDevice3>() {
        unsafe {
            patch_com_vtable_slot_dedup(
                dev3.as_raw(),
                DCOMP_DEVICE3_COMMIT_SLOT,
                sunrise_dcomp_device3_commit as *mut c_void,
                &ORIG_DEVICE3_COMMIT,
                c_map,
                is_our_commit_thunk,
            );
        }
    }

    if let Ok(desktop) = unknown.cast::<IDCompositionDesktopDevice>() {
        unsafe {
            patch_com_vtable_slot_dedup(
                desktop.as_raw(),
                DCOMP_DESKTOP_COMMIT_SLOT,
                sunrise_dcomp_desktop_device_commit as *mut c_void,
                &ORIG_DESKTOP_DEVICE_COMMIT,
                c_map,
                is_our_commit_thunk,
            );
            patch_com_vtable_slot_dedup(
                desktop.as_raw(),
                DCOMP_DESKTOP_CREATE_TARGET_SLOT,
                sunrise_dcomp_desktop_create_target_for_hwnd as *mut c_void,
                &ORIG_DESKTOP_CREATE_TARGET_FOR_HWND,
                t_map,
                is_our_create_target_thunk,
            );
        }
    }
}

pub unsafe extern "system" fn sunrise_dcomp_create_device(
    dxgi_device: *mut c_void,
    iid: *const GUID,
    out_device: *mut *mut c_void,
) -> HRESULT {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_dcomp_create_device",
        {
            let orig_raw = ORIG_DCOMP_CREATE_DEVICE.load(Ordering::Acquire);
            if orig_raw.is_null() {
                return E_POINTER;
            }
            let orig: FnDCompCreateDevice = unsafe { std::mem::transmute(orig_raw) };
            let hr = unsafe { orig(dxgi_device, iid, out_device) };
            done.set(Some(hr));
            if hr.is_ok() && !out_device.is_null() {
                let dev = unsafe { *out_device };
                unsafe { attach_dcomp_device_hooks(dev, iid) };
            }
            hr
        },
        fallback => done.get().unwrap_or(E_POINTER)
    )
}

pub unsafe extern "system" fn sunrise_dcomp_create_device2(
    rendering_device: *mut c_void,
    iid: *const GUID,
    out_device: *mut *mut c_void,
) -> HRESULT {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_dcomp_create_device2",
        {
            let orig_raw = ORIG_DCOMP_CREATE_DEVICE2.load(Ordering::Acquire);
            if orig_raw.is_null() {
                return E_POINTER;
            }
            let orig: FnDCompCreateDevice2 = unsafe { std::mem::transmute(orig_raw) };
            let hr = unsafe { orig(rendering_device, iid, out_device) };
            done.set(Some(hr));
            if hr.is_ok() && !out_device.is_null() {
                let dev = unsafe { *out_device };
                unsafe { attach_dcomp_device_hooks(dev, iid) };
            }
            hr
        },
        fallback => done.get().unwrap_or(E_POINTER)
    )
}

pub unsafe extern "system" fn sunrise_dcomp_create_device3(
    rendering_device: *mut c_void,
    iid: *const GUID,
    out_device: *mut *mut c_void,
) -> HRESULT {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_dcomp_create_device3",
        {
            let orig_raw = ORIG_DCOMP_CREATE_DEVICE3.load(Ordering::Acquire);
            if orig_raw.is_null() {
                return E_POINTER;
            }
            let orig: FnDCompCreateDevice3 = unsafe { std::mem::transmute(orig_raw) };
            let hr = unsafe { orig(rendering_device, iid, out_device) };
            done.set(Some(hr));
            if hr.is_ok() && !out_device.is_null() {
                let dev = unsafe { *out_device };
                unsafe { attach_dcomp_device_hooks(dev, iid) };
            }
            hr
        },
        fallback => done.get().unwrap_or(E_POINTER)
    )
}

unsafe fn hook_created_target(owner_device_raw: *mut c_void, hwnd: HWND, out_target: *mut *mut c_void) {
    if out_target.is_null() {
        return;
    }
    let target_raw = unsafe { *out_target };
    if target_raw.is_null() {
        return;
    }
    let owner_unknown = if owner_device_raw.is_null() {
        None
    } else {
        unsafe { IUnknown::from_raw_borrowed(&owner_device_raw) }.cloned()
    };
    if let Some(sandwich) = global_sandwich() {
        sandwich.lock().register_target_for_device(
            target_raw as usize,
            owner_device_raw as usize,
            owner_unknown,
            hwnd,
        );
    }
    unsafe {
        patch_com_vtable_slot_dedup(
            target_raw,
            DCOMP_TARGET_SET_ROOT_SLOT,
            sunrise_dcomp_target_set_root as *mut c_void,
            &ORIG_TARGET_SET_ROOT,
            set_root_vtable_map(),
            |addr| addr == (sunrise_dcomp_target_set_root as *const c_void as usize),
        );
    }
}

pub unsafe extern "system" fn sunrise_dcomp_create_target_for_hwnd(
    this: *mut c_void,
    hwnd: HWND,
    topmost: BOOL,
    out_target: *mut *mut c_void,
) -> HRESULT {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_dcomp_create_target_for_hwnd",
        {
            let orig_raw = unsafe {
                lookup_vtable_orig(this, create_target_vtable_map(), &ORIG_CREATE_TARGET_FOR_HWND)
            };
            if orig_raw.is_null() {
                return E_POINTER;
            }
            let orig: FnCreateTargetForHwnd = unsafe { std::mem::transmute(orig_raw) };
            let hr = unsafe { orig(this, hwnd, topmost, out_target) };
            done.set(Some(hr));
            if hr.is_ok() {
                unsafe { hook_created_target(this, hwnd, out_target) };
            }
            hr
        },
        fallback => done.get().unwrap_or(E_POINTER)
    )
}

pub unsafe extern "system" fn sunrise_dcomp_desktop_create_target_for_hwnd(
    this: *mut c_void,
    hwnd: HWND,
    topmost: BOOL,
    out_target: *mut *mut c_void,
) -> HRESULT {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_dcomp_desktop_create_target_for_hwnd",
        {
            let orig_raw = unsafe {
                lookup_vtable_orig(
                    this,
                    create_target_vtable_map(),
                    &ORIG_DESKTOP_CREATE_TARGET_FOR_HWND,
                )
            };
            if orig_raw.is_null() {
                return E_POINTER;
            }
            let orig: FnCreateTargetForHwnd = unsafe { std::mem::transmute(orig_raw) };
            let hr = unsafe { orig(this, hwnd, topmost, out_target) };
            done.set(Some(hr));
            if hr.is_ok() {
                unsafe { hook_created_target(this, hwnd, out_target) };
            }
            hr
        },
        fallback => done.get().unwrap_or(E_POINTER)
    )
}

pub unsafe extern "system" fn sunrise_dcomp_target_set_root(
    target_raw: *mut c_void,
    root_raw: *mut c_void,
) -> HRESULT {
    sunrise_abi::ffi_guard!(
        "sunrise_dcomp_target_set_root",
        {
            let orig_raw = unsafe {
                lookup_vtable_orig(target_raw, set_root_vtable_map(), &ORIG_TARGET_SET_ROOT)
            };
            if orig_raw.is_null() {
                return E_POINTER;
            }
            let orig: FnTargetSetRoot = unsafe { std::mem::transmute(orig_raw) };

            let Some(_reentrancy_guard) = sunrise_abi::ThreadLocalFlagGuard::try_enter(&IN_SET_ROOT)
            else {
                return unsafe { orig(target_raw, root_raw) };
            };

            let mut effective_root = root_raw;
            let mut keep_alive_container: Option<IDCompositionVisual> = None;
            if let Some(sandwich_arc) = global_sandwich() {
                if let Some(target_ref) =
                    unsafe { IDCompositionTarget::from_raw_borrowed(&target_raw) }
                {
                    let gpui_visual = if root_raw.is_null() {
                        None
                    } else {
                        unsafe { IDCompositionVisual::from_raw_borrowed(&root_raw) }.cloned()
                    };
                    let mut guard = sandwich_arc.lock();
                    if let Ok(Some(container)) =
                        guard.wrap_gpui_root_on_target(target_ref.clone(), gpui_visual)
                    {
                        effective_root = container.as_raw();
                        keep_alive_container = Some(container);
                    }
                }
            }

            let hr = unsafe { orig(target_raw, effective_root) };
            let final_hr = if hr.is_err() && effective_root != root_raw {
                if let Some(sandwich_arc) = global_sandwich() {
                    sandwich_arc.lock().mark_target_fallback(target_raw as usize);
                }
                unsafe { orig(target_raw, root_raw) }
            } else {
                hr
            };
            drop(keep_alive_container);
            final_hr
        },
        fallback => {
            let orig_raw = unsafe {
                lookup_vtable_orig(target_raw, set_root_vtable_map(), &ORIG_TARGET_SET_ROOT)
            };
            if orig_raw.is_null() {
                E_POINTER
            } else {
                let orig: FnTargetSetRoot = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(target_raw, root_raw) }
            }
        }
    )
}

unsafe fn run_commit_hook(device_raw: *mut c_void, orig_store: &AtomicPtr<c_void>) -> HRESULT {
    let orig_raw = unsafe { lookup_vtable_orig(device_raw, commit_vtable_map(), orig_store) };
    if orig_raw.is_null() {
        return S_OK;
    }
    let orig: FnDeviceCommit = unsafe { std::mem::transmute(orig_raw) };

    let _reentrancy_guard = sunrise_abi::ThreadLocalFlagGuard::try_enter(&IN_COMMIT);
    if _reentrancy_guard.is_some() {
        let callback = COMMIT_CALLBACK.lock().clone();
        if let Some(callback) = callback {
            callback();
        }
    }
    unsafe { orig(device_raw) }
}

pub unsafe extern "system" fn sunrise_dcomp_device_commit(device_raw: *mut c_void) -> HRESULT {
    sunrise_abi::ffi_guard!(
        "sunrise_dcomp_device_commit",
        unsafe { run_commit_hook(device_raw, &ORIG_DEVICE_COMMIT) },
        fallback => {
            let orig_raw = unsafe {
                lookup_vtable_orig(device_raw, commit_vtable_map(), &ORIG_DEVICE_COMMIT)
            };
            if orig_raw.is_null() {
                S_OK
            } else {
                let orig: FnDeviceCommit = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(device_raw) }
            }
        }
    )
}

pub unsafe extern "system" fn sunrise_dcomp_device2_commit(device_raw: *mut c_void) -> HRESULT {
    sunrise_abi::ffi_guard!(
        "sunrise_dcomp_device2_commit",
        unsafe { run_commit_hook(device_raw, &ORIG_DEVICE2_COMMIT) },
        fallback => {
            let orig_raw = unsafe {
                lookup_vtable_orig(device_raw, commit_vtable_map(), &ORIG_DEVICE2_COMMIT)
            };
            if orig_raw.is_null() {
                S_OK
            } else {
                let orig: FnDeviceCommit = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(device_raw) }
            }
        }
    )
}

pub unsafe extern "system" fn sunrise_dcomp_device3_commit(device_raw: *mut c_void) -> HRESULT {
    sunrise_abi::ffi_guard!(
        "sunrise_dcomp_device3_commit",
        unsafe { run_commit_hook(device_raw, &ORIG_DEVICE3_COMMIT) },
        fallback => {
            let orig_raw = unsafe {
                lookup_vtable_orig(device_raw, commit_vtable_map(), &ORIG_DEVICE3_COMMIT)
            };
            if orig_raw.is_null() {
                S_OK
            } else {
                let orig: FnDeviceCommit = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(device_raw) }
            }
        }
    )
}

pub unsafe extern "system" fn sunrise_dcomp_desktop_device_commit(
    device_raw: *mut c_void,
) -> HRESULT {
    sunrise_abi::ffi_guard!(
        "sunrise_dcomp_desktop_device_commit",
        unsafe { run_commit_hook(device_raw, &ORIG_DESKTOP_DEVICE_COMMIT) },
        fallback => {
            let orig_raw = unsafe {
                lookup_vtable_orig(device_raw, commit_vtable_map(), &ORIG_DESKTOP_DEVICE_COMMIT)
            };
            if orig_raw.is_null() {
                S_OK
            } else {
                let orig: FnDeviceCommit = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(device_raw) }
            }
        }
    )
}

pub fn install_present1_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_SWAPCHAIN_PRESENT1.store(orig, Ordering::Release);
    }
}

pub fn present1_hook_target() -> *const c_void {
    sunrise_dxgi_present1 as *const c_void
}

pub unsafe extern "system" fn sunrise_dxgi_present1(
    swapchain: *mut c_void,
    sync_interval: u32,
    present_flags: DXGI_PRESENT,
    present_params: *const DXGI_PRESENT_PARAMETERS,
) -> HRESULT {
    sunrise_abi::ffi_guard!(
        "sunrise_dxgi_present1",
        {
            let orig_raw = ORIG_SWAPCHAIN_PRESENT1.load(Ordering::Acquire);
            if orig_raw.is_null() {
                return E_POINTER;
            }
            let orig: FnSwapChainPresent1 = unsafe { std::mem::transmute(orig_raw) };
            let mode = global_sandwich()
                .map(|s| s.lock().mode())
                .unwrap_or_else(detect_composition_mode);
            let overlay_vis = is_global_overlay_visible();

            if !present_params.is_null() && should_force_full_frame_present(mode, overlay_vis) {
                let mut sanitized = unsafe { *present_params };
                sanitize_present_parameters(mode, overlay_vis, &mut sanitized);
                return unsafe { orig(swapchain, sync_interval, present_flags, &sanitized) };
            }
            unsafe { orig(swapchain, sync_interval, present_flags, present_params) }
        },
        fallback => {
            let orig_raw = ORIG_SWAPCHAIN_PRESENT1.load(Ordering::Acquire);
            if orig_raw.is_null() {
                E_POINTER
            } else {
                let orig: FnSwapChainPresent1 = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(swapchain, sync_interval, present_flags, present_params) }
            }
        }
    )
}

pub fn install_create_swapchain_for_comp_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_CREATE_SWAPCHAIN_FOR_COMP.store(orig, Ordering::Release);
    }
}

pub fn create_swapchain_for_comp_hook_target() -> *const c_void {
    sunrise_dxgi_create_swapchain_for_composition as *const c_void
}

pub unsafe extern "system" fn sunrise_dxgi_create_swapchain_for_composition(
    factory: *mut c_void,
    device: *mut c_void,
    desc: *const DXGI_SWAP_CHAIN_DESC1,
    restrict_to_output: *mut c_void,
    out_swapchain: *mut *mut c_void,
) -> HRESULT {
    sunrise_abi::ffi_guard!(
        "sunrise_dxgi_create_swapchain_for_composition",
        {
            let orig_raw = ORIG_CREATE_SWAPCHAIN_FOR_COMP.load(Ordering::Acquire);
            if orig_raw.is_null() {
                return E_POINTER;
            }
            let orig: FnCreateSwapChainForComposition = unsafe { std::mem::transmute(orig_raw) };
            if !desc.is_null() && is_global_underlay_active() {
                let mut patched = unsafe { *desc };
                let decision = patch_swapchain_desc_for_underlay(&mut patched, true);
                if decision.patched_for_hdr_underlay {
                    if let Some(sandwich) = global_sandwich() {
                        sandwich.lock().state.hdr_alpha_overridden = true;
                    }
                }
                return unsafe {
                    orig(factory, device, &patched, restrict_to_output, out_swapchain)
                };
            }
            unsafe { orig(factory, device, desc, restrict_to_output, out_swapchain) }
        },
        fallback => {
            let orig_raw = ORIG_CREATE_SWAPCHAIN_FOR_COMP.load(Ordering::Acquire);
            if orig_raw.is_null() {
                E_POINTER
            } else {
                let orig: FnCreateSwapChainForComposition =
                    unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(factory, device, desc, restrict_to_output, out_swapchain) }
            }
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicU32;
    use windows::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_READONLY,
        VirtualAlloc, VirtualFree, VirtualQuery,
    };

    #[test]
    fn concurrent_vtable_slot_patching_across_separate_maps_is_serialized() {
        const NUM_THREADS: usize = 8;
        const VTABLES_PER_THREAD: usize = 16;
        const SLOTS_PER_VTABLE: usize = 4;
        const SLOT_INDEX: usize = 2;
        const TOTAL_VTABLES: usize = NUM_THREADS * VTABLES_PER_THREAD;

        let page_size = 4096usize;
        assert!(
            TOTAL_VTABLES * SLOTS_PER_VTABLE * std::mem::size_of::<*mut c_void>() <= page_size
        );

        let page = unsafe {
            VirtualAlloc(
                None,
                page_size,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        assert!(!page.is_null(), "VirtualAlloc failed");

        let vtable_slots = page as *mut *mut c_void;
        for i in 0..TOTAL_VTABLES {
            let orig_fn = (0x1000_0000usize + i * 0x10) as *mut c_void;
            unsafe {
                *vtable_slots.add(i * SLOTS_PER_VTABLE + SLOT_INDEX) = orig_fn;
            }
        }

        let mut old_protect = PAGE_PROTECTION_FLAGS(0);
        unsafe {
            VirtualProtect(page, page_size, PAGE_READONLY, &mut old_protect)
                .expect("protect page PAGE_READONLY");
        }

        let barrier = Arc::new(Barrier::new(NUM_THREADS));
        let maps: Vec<Arc<Mutex<FxHashMap<usize, usize>>>> = (0..NUM_THREADS)
            .map(|_| Arc::new(Mutex::new(FxHashMap::default())))
            .collect();
        let orig_stores: Vec<Arc<AtomicPtr<c_void>>> = (0..NUM_THREADS)
            .map(|_| Arc::new(AtomicPtr::new(std::ptr::null_mut())))
            .collect();

        let page_addr = page as usize;
        let mut handles = Vec::with_capacity(NUM_THREADS);
        for tid in 0..NUM_THREADS {
            let barrier = barrier.clone();
            let map = maps[tid].clone();
            let orig_store = orig_stores[tid].clone();
            handles.push(std::thread::spawn(move || {
                let detour = (0x2000_0000usize + tid * 0x100) as *mut c_void;
                let base_slots = page_addr as *mut *mut c_void;
                barrier.wait();
                for local_idx in 0..VTABLES_PER_THREAD {
                    let global_idx = tid * VTABLES_PER_THREAD + local_idx;
                    let mut vtable_ptr = unsafe { base_slots.add(global_idx * SLOTS_PER_VTABLE) };
                    let fake_object = (&mut vtable_ptr as *mut *mut *mut c_void) as *mut c_void;
                    let patched = unsafe {
                        patch_com_vtable_slot_dedup(
                            fake_object,
                            SLOT_INDEX,
                            detour,
                            &orig_store,
                            &map,
                            |_| false,
                        )
                    };
                    assert!(patched, "patch_com_vtable_slot_dedup failed for {global_idx}");

                    // Re-patching the same vtable must be idempotent and preserve the original.
                    let repatched = unsafe {
                        patch_com_vtable_slot_dedup(
                            fake_object,
                            SLOT_INDEX,
                            detour,
                            &orig_store,
                            &map,
                            |_| false,
                        )
                    };
                    assert!(repatched);
                }
            }));
        }

        for h in handles {
            h.join().expect("worker thread panicked");
        }

        for tid in 0..NUM_THREADS {
            let expected_detour = (0x2000_0000usize + tid * 0x100) as *mut c_void;
            let map = maps[tid].lock();
            assert_eq!(map.len(), VTABLES_PER_THREAD);
            assert!(!orig_stores[tid].load(Ordering::Acquire).is_null());

            for local_idx in 0..VTABLES_PER_THREAD {
                let global_idx = tid * VTABLES_PER_THREAD + local_idx;
                let vtable_ptr = unsafe { vtable_slots.add(global_idx * SLOTS_PER_VTABLE) };
                let expected_orig = 0x1000_0000usize + global_idx * 0x10;
                assert_eq!(map.get(&(vtable_ptr as usize)).copied(), Some(expected_orig));
                let actual_slot = unsafe { *vtable_ptr.add(SLOT_INDEX) };
                assert_eq!(actual_slot, expected_detour);
            }
        }

        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let queried = unsafe {
            VirtualQuery(
                Some(page),
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        assert_ne!(queried, 0);
        assert_eq!(mbi.Protect, PAGE_READONLY);

        unsafe {
            let _ = VirtualFree(page, 0, MEM_RELEASE);
        }
    }

    static FIRST: AtomicU32 = AtomicU32::new(0);
    static SECOND: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn first_commit(_device: *mut c_void) -> HRESULT {
        FIRST.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "system" fn second_commit(_device: *mut c_void) -> HRESULT {
        SECOND.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    #[test]
    fn a_failed_frame_is_committed_by_the_device_it_belongs_to() {
        let mut vtables = [[first_commit as *mut c_void; 4], [second_commit as *mut c_void; 4]];
        let mut devices = [vtables[0].as_mut_ptr(), vtables[1].as_mut_ptr()];
        let [first, second] = devices.each_mut().map(|device| (&raw mut *device).cast::<c_void>());
        for device in [first, second] {
            assert!(unsafe {
                patch_com_vtable_slot_dedup(
                    device,
                    DCOMP_DEVICE_COMMIT_SLOT,
                    sunrise_dcomp_device_commit as *mut c_void,
                    &ORIG_DEVICE_COMMIT,
                    commit_vtable_map(),
                    is_our_commit_thunk,
                )
            });
        }
        register_commit_callback(|| panic!("Sunrise could not draw"));
        assert!(unsafe { sunrise_dcomp_device_commit(second) }.is_ok());
        *COMMIT_CALLBACK.lock() = None;
        let calls = [&FIRST, &SECOND].map(|count| count.load(Ordering::Relaxed));
        assert_eq!(calls, [0, 1]);
    }
}
