use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::fs::{File, Metadata};
use std::io::{Cursor, Read};
use std::path::{Component, Path, Prefix};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;
use sunrise_abi::WallpaperSpec;
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BLEND_ONE,
    D3D11_BLEND_OP_ADD, D3D11_BLEND_ZERO, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL,
    D3D11_CPU_ACCESS_WRITE, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_WRITE_DISCARD,
    D3D11_MAPPED_SUBRESOURCE, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC,
    D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT, ID3D11BlendState, ID3D11Buffer, ID3D11Device,
    ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{DXGI_PRESENT, IDXGISwapChain1, IDXGIFactory2};

use crate::d3d11_renderer::{UNDERLAY_PS_HLSL, UNDERLAY_VS_HLSL, compile_hlsl};
use crate::dcomp::create_premultiplied_swapchain_desc;
use crate::error::GpuiError;

pub const MAX_WALLPAPER_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_WALLPAPER_WIDTH: u32 = 16384;
pub const MAX_WALLPAPER_HEIGHT: u32 = 16384;
pub const MAX_WALLPAPER_GIF_FRAMES: usize = 2000;
pub const MAX_WALLPAPER_DECODED_BYTES: usize = 128 * 1024 * 1024;

fn wallpaper_decode_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_WALLPAPER_WIDTH);
    limits.max_image_height = Some(MAX_WALLPAPER_HEIGHT);
    limits
}

fn validate_frame_dimensions(width: u32, height: u32) -> Result<usize, GpuiError> {
    if width == 0 || height == 0 {
        return Err(GpuiError::WallpaperDecode(
            "wallpaper image has zero width or height".to_owned(),
        ));
    }
    if width > MAX_WALLPAPER_WIDTH || height > MAX_WALLPAPER_HEIGHT {
        return Err(GpuiError::WallpaperDecode(format!(
            "wallpaper dimensions {width}x{height} exceed maximum allowed {MAX_WALLPAPER_WIDTH}x{MAX_WALLPAPER_HEIGHT}"
        )));
    }
    let rgba_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| {
            GpuiError::WallpaperDecode("wallpaper decoded byte size overflow".to_owned())
        })?;
    if rgba_bytes > MAX_WALLPAPER_DECODED_BYTES {
        return Err(GpuiError::WallpaperDecode(format!(
            "wallpaper decoded size ({rgba_bytes} bytes) exceeds maximum allowed ({MAX_WALLPAPER_DECODED_BYTES} bytes)"
        )));
    }
    Ok(rgba_bytes)
}

static LAST_WALLPAPER_ID: AtomicU64 = AtomicU64::new(0);

pub fn is_safe_local_wallpaper_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.starts_with('\\')
        || trimmed.starts_with("//")
        || trimmed.starts_with("/??/")
        || (trimmed.contains('/') && trimmed.contains('\\'))
        || trimmed.contains("://")
        || trimmed
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
        || trimmed.split(['/', '\\']).any(|seg| seg == "..")
    {
        return false;
    }

    let bytes = trimmed.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if has_drive_prefix {
        if bytes.len() < 3 || (bytes[2] != b'\\' && bytes[2] != b'/') {
            return false;
        }
        if trimmed[2..].contains(':') {
            return false;
        }
    } else if trimmed.contains(':') {
        return false;
    }

    for comp in Path::new(trimmed).components() {
        match comp {
            Component::ParentDir => return false,
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(_) => {}
                Prefix::UNC(_, _)
                | Prefix::VerbatimUNC(_, _)
                | Prefix::DeviceNS(_)
                | Prefix::Verbatim(_)
                | Prefix::VerbatimDisk(_) => return false,
            },
            Component::RootDir | Component::CurDir | Component::Normal(_) => {}
        }
    }

    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WallpaperFitMode {
    #[default]
    Cover,
    Contain,
    Stretch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedWallpaperFrame {
    pub width: u32,
    pub height: u32,
    pub rgba_premultiplied: Vec<u8>,
    pub delay_ms: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct UnderlayConstants {
    uv_scale: [f32; 2],
    uv_offset: [f32; 2],
    texel_size: [f32; 2],
    opacity: f32,
    blur_px: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WallpaperSourceFingerprint {
    pub path: String,
    pub len: u64,
    pub modified: SystemTime,
}

impl WallpaperSourceFingerprint {
    pub fn from_metadata(trimmed_path: &str, meta: &Metadata) -> Option<Self> {
        let modified = meta.modified().ok()?;
        Some(Self {
            path: trimmed_path.to_owned(),
            len: meta.len(),
            modified,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct UnderlayWallpaper {
    pub id: u64,
    pub source_label: String,
    pub frames: Vec<DecodedWallpaperFrame>,
    pub current_frame: usize,
    pub elapsed_ms: u32,
    pub opacity: f32,
    pub blur_px: f32,
    pub fit_mode: WallpaperFitMode,
    pub dirty: bool,
}

impl UnderlayWallpaper {
    pub fn empty() -> Self {
        Self {
            id: 0,
            source_label: String::new(),
            frames: Vec::new(),
            current_frame: 0,
            elapsed_ms: 0,
            opacity: 1.0,
            blur_px: 0.0,
            fit_mode: WallpaperFitMode::Cover,
            dirty: false,
        }
    }

    pub fn is_active(&self) -> bool {
        !self.frames.is_empty() && self.opacity > 0.001
    }

    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }

    pub fn load_from_path(path: &Path, spec: &WallpaperSpec) -> Result<Self, GpuiError> {
        Self::load_from_path_with_fingerprint(path, spec).map(|(wallpaper, _)| wallpaper)
    }

    pub(crate) fn load_from_path_with_fingerprint(
        path: &Path,
        spec: &WallpaperSpec,
    ) -> Result<(Self, Option<WallpaperSourceFingerprint>), GpuiError> {
        let Some(path_str) = path.to_str() else {
            return Err(GpuiError::WallpaperDecode(
                "wallpaper path is not valid UTF-8".to_owned(),
            ));
        };
        if !is_safe_local_wallpaper_path(path_str) {
            return Err(GpuiError::WallpaperDecode(
                "unsafe wallpaper path rejected".to_owned(),
            ));
        }

        let max_bytes = MAX_WALLPAPER_BYTES as u64;
        let pre_meta = std::fs::metadata(path)
            .map_err(|e| GpuiError::WallpaperDecode(format!("{}: {e}", path.display())))?;
        if !pre_meta.is_file() {
            return Err(GpuiError::WallpaperDecode(
                "wallpaper path is not a regular file".to_owned(),
            ));
        }
        if pre_meta.len() > max_bytes {
            return Err(GpuiError::WallpaperDecode(
                "wallpaper file exceeds maximum size".to_owned(),
            ));
        }

        let file = File::open(path)
            .map_err(|e| GpuiError::WallpaperDecode(format!("{}: {e}", path.display())))?;
        let open_meta = file
            .metadata()
            .map_err(|e| GpuiError::WallpaperDecode(format!("{}: {e}", path.display())))?;
        if !open_meta.is_file() {
            return Err(GpuiError::WallpaperDecode(
                "wallpaper path is not a regular file".to_owned(),
            ));
        }
        if open_meta.len() > max_bytes {
            return Err(GpuiError::WallpaperDecode(
                "wallpaper file exceeds maximum size".to_owned(),
            ));
        }

        let mut bytes = Vec::new();
        file.take(max_bytes + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| GpuiError::WallpaperDecode(format!("{}: {e}", path.display())))?;
        if bytes.len() > MAX_WALLPAPER_BYTES {
            return Err(GpuiError::WallpaperDecode(
                "wallpaper file exceeds maximum size".to_owned(),
            ));
        }

        let fingerprint = WallpaperSourceFingerprint::from_metadata(path_str.trim(), &open_meta);
        let wallpaper = Self::load_from_bytes(&bytes, spec)?;
        Ok((wallpaper, fingerprint))
    }

    pub fn apply_spec_params(&mut self, spec: &WallpaperSpec) -> bool {
        let next_opacity = spec.opacity.clamp(0.0, 1.0);
        let next_blur_px = spec.blur_px.max(0.0);
        if self.opacity == next_opacity && self.blur_px == next_blur_px {
            return false;
        }
        self.opacity = next_opacity;
        self.blur_px = next_blur_px;
        self.dirty = true;
        true
    }

    pub fn load_from_bytes(bytes: &[u8], spec: &WallpaperSpec) -> Result<Self, GpuiError> {
        let format = image::guess_format(bytes)
            .map_err(|e| GpuiError::WallpaperDecode(e.to_string()))?;

        let frames = if format == ImageFormat::Gif {
            decode_gif_frames(bytes)?
        } else {
            let mut decode_reader = ImageReader::with_format(Cursor::new(bytes), format);
            decode_reader.limits(wallpaper_decode_limits());
            let mut dyn_img = decode_reader
                .decode()
                .map_err(|e| GpuiError::WallpaperDecode(e.to_string()))?;
            let (mut fit_w, mut fit_h) = (dyn_img.width(), dyn_img.height());
            while fit_w as usize * fit_h as usize * 4 > MAX_WALLPAPER_DECODED_BYTES {
                fit_w /= 2;
                fit_h /= 2;
            }
            if fit_w < dyn_img.width() {
                dyn_img = dyn_img.thumbnail_exact(fit_w, fit_h);
            }
            let rgba = dyn_img.into_rgba8();
            let (width, height) = rgba.dimensions();
            validate_frame_dimensions(width, height)?;
            let mut raw = rgba.into_raw();
            premultiply_rgba_in_place(&mut raw);
            vec![DecodedWallpaperFrame {
                width,
                height,
                rgba_premultiplied: raw,
                delay_ms: 0,
            }]
        };

        if frames.is_empty() {
            return Err(GpuiError::WallpaperDecode(
                "decoded image contained zero frames".to_owned(),
            ));
        }

        Ok(Self {
            id: LAST_WALLPAPER_ID.fetch_add(1, Ordering::Relaxed) + 1,
            source_label: spec.url_or_path.clone(),
            frames,
            current_frame: 0,
            elapsed_ms: 0,
            opacity: spec.opacity.clamp(0.0, 1.0),
            blur_px: spec.blur_px.max(0.0),
            fit_mode: WallpaperFitMode::Cover,
            dirty: true,
        })
    }

    pub fn clear(&mut self) {
        self.frames.clear();
        self.current_frame = 0;
        self.elapsed_ms = 0;
        self.dirty = true;
    }

    pub fn current(&self) -> Option<&DecodedWallpaperFrame> {
        self.frames.get(self.current_frame)
    }

    pub fn tick(&mut self, delta_ms: u32) -> bool {
        if self.frames.len() <= 1 {
            return false;
        }
        self.elapsed_ms = self.elapsed_ms.saturating_add(delta_ms);
        let mut advanced = false;
        loop {
            let delay = self.frames[self.current_frame].delay_ms.max(16);
            if self.elapsed_ms < delay {
                break;
            }
            self.elapsed_ms -= delay;
            self.current_frame = (self.current_frame + 1) % self.frames.len();
            self.dirty = true;
            advanced = true;
        }
        advanced
    }

    pub fn compute_uv_transform(&self, viewport_w: f32, viewport_h: f32) -> ([f32; 2], [f32; 2]) {
        let Some(frame) = self.current() else {
            return ([1.0, 1.0], [0.0, 0.0]);
        };
        if viewport_w <= 0.0 || viewport_h <= 0.0 || frame.width == 0 || frame.height == 0 {
            return ([1.0, 1.0], [0.0, 0.0]);
        }
        let img_aspect = frame.width as f32 / frame.height as f32;
        let view_aspect = viewport_w / viewport_h;
        match self.fit_mode {
            WallpaperFitMode::Stretch => ([1.0, 1.0], [0.0, 0.0]),
            WallpaperFitMode::Cover => {
                if view_aspect > img_aspect {
                    let scale_y = img_aspect / view_aspect;
                    ([1.0, scale_y], [0.0, (1.0 - scale_y) * 0.5])
                } else {
                    let scale_x = view_aspect / img_aspect;
                    ([scale_x, 1.0], [(1.0 - scale_x) * 0.5, 0.0])
                }
            }
            WallpaperFitMode::Contain => {
                if view_aspect > img_aspect {
                    let scale_x = view_aspect / img_aspect;
                    ([scale_x, 1.0], [(1.0 - scale_x) * 0.5, 0.0])
                } else {
                    let scale_y = img_aspect / view_aspect;
                    ([1.0, scale_y], [0.0, (1.0 - scale_y) * 0.5])
                }
            }
        }
    }
}

fn decode_gif_frames(bytes: &[u8]) -> Result<Vec<DecodedWallpaperFrame>, GpuiError> {
    let mut decoder = GifDecoder::new(Cursor::new(bytes))
        .map_err(|e| GpuiError::WallpaperDecode(e.to_string()))?;
    decoder
        .set_limits(wallpaper_decode_limits())
        .map_err(|e| GpuiError::WallpaperDecode(e.to_string()))?;
    let (canvas_w, canvas_h) = decoder.dimensions();
    validate_frame_dimensions(canvas_w, canvas_h)?;

    let mut decoded = Vec::new();
    let mut total_decoded_bytes: usize = 0;

    for frame_res in decoder.into_frames() {
        if decoded.len() >= MAX_WALLPAPER_GIF_FRAMES {
            keep_first_frame(&mut decoded);
            break;
        }
        let frame = frame_res.map_err(|e| GpuiError::WallpaperDecode(e.to_string()))?;
        let (num, den) = frame.delay().numer_denom_ms();
        let delay_ms = if den == 0 {
            100
        } else {
            (num / den).max(16)
        };
        let buffer = frame.into_buffer();
        let (width, height) = buffer.dimensions();
        let frame_bytes = validate_frame_dimensions(width, height)?;
        let mut raw = buffer.into_raw();
        let accounted_bytes = frame_bytes.max(raw.len());
        total_decoded_bytes = total_decoded_bytes.saturating_add(accounted_bytes);
        if total_decoded_bytes > MAX_WALLPAPER_DECODED_BYTES {
            keep_first_frame(&mut decoded);
            break;
        }
        premultiply_rgba_in_place(&mut raw);
        decoded.push(DecodedWallpaperFrame {
            width,
            height,
            rgba_premultiplied: raw,
            delay_ms,
        });
    }
    Ok(decoded)
}

fn keep_first_frame(frames: &mut Vec<DecodedWallpaperFrame>) {
    tracing::warn!("animated wallpaper is too large, showing its first frame only");
    frames.truncate(1);
    frames.shrink_to_fit();
    if let Some(first) = frames.first_mut() {
        first.delay_ms = 0;
    }
}

pub fn premultiply_rgba_in_place(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
        px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
        px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
    }
}

pub fn premultiply_rgba(raw: &[u8]) -> Vec<u8> {
    let mut out = raw.to_vec();
    premultiply_rgba_in_place(&mut out);
    let rem = out.len() % 4;
    if rem != 0 {
        let start = out.len() - rem;
        out[start..].fill(0);
    }
    out
}

pub struct D3D11UnderlayRenderer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swapchain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cbuffer: ID3D11Buffer,
    blend_state: ID3D11BlendState,
    sampler: ID3D11SamplerState,
    texture: Option<ID3D11Texture2D>,
    srv: Option<ID3D11ShaderResourceView>,
    uploaded_id: u64,
    uploaded_frame_idx: usize,
    uploaded_dims: (u32, u32),
    width: u32,
    height: u32,
}

impl D3D11UnderlayRenderer {
    pub fn new(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        factory: &IDXGIFactory2,
        width: u32,
        height: u32,
    ) -> Result<Self, GpuiError> {
        let desc = create_premultiplied_swapchain_desc(width, height);
        let swapchain =
            unsafe { factory.CreateSwapChainForComposition(&device, &desc, None)? };

        let vs_bytes = compile_hlsl(UNDERLAY_VS_HLSL, "vs_main", "vs_5_0")?;
        let ps_bytes = compile_hlsl(UNDERLAY_PS_HLSL, "ps_main", "ps_5_0")?;

        let mut vs = None;
        unsafe { device.CreateVertexShader(&vs_bytes, None, Some(&mut vs))? };
        let vs = vs.ok_or_else(|| GpuiError::D3D11("underlay vs creation failed".to_owned()))?;

        let mut ps = None;
        unsafe { device.CreatePixelShader(&ps_bytes, None, Some(&mut ps))? };
        let ps = ps.ok_or_else(|| GpuiError::D3D11("underlay ps creation failed".to_owned()))?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<UnderlayConstants>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cbuffer = None;
        unsafe { device.CreateBuffer(&cb_desc, None, Some(&mut cbuffer))? };
        let cbuffer =
            cbuffer.ok_or_else(|| GpuiError::D3D11("underlay cbuffer failed".to_owned()))?;

        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: false.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_ZERO,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_ZERO,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut blend_state = None;
        unsafe { device.CreateBlendState(&blend_desc, Some(&mut blend_state))? };
        let blend_state = blend_state
            .ok_or_else(|| GpuiError::D3D11("underlay blend state failed".to_owned()))?;

        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut sampler = None;
        unsafe { device.CreateSamplerState(&sampler_desc, Some(&mut sampler))? };
        let sampler =
            sampler.ok_or_else(|| GpuiError::D3D11("underlay sampler failed".to_owned()))?;

        let mut renderer = Self {
            device,
            context,
            swapchain,
            rtv: None,
            vs,
            ps,
            cbuffer,
            blend_state,
            sampler,
            texture: None,
            srv: None,
            uploaded_id: 0,
            uploaded_frame_idx: usize::MAX,
            uploaded_dims: (0, 0),
            width: width.max(1),
            height: height.max(1),
        };
        renderer.rebuild_rtv()?;
        Ok(renderer)
    }

    pub fn swapchain(&self) -> &IDXGISwapChain1 {
        &self.swapchain
    }

    fn rebuild_rtv(&mut self) -> Result<(), GpuiError> {
        self.rtv = None;
        let backbuffer: ID3D11Texture2D = unsafe { self.swapchain.GetBuffer(0)? };
        let mut rtv = None;
        unsafe { self.device.CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))? };
        self.rtv = rtv;
        Ok(())
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), GpuiError> {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return Ok(());
        }
        self.rtv = None;
        unsafe {
            self.swapchain.ResizeBuffers(
                2,
                w,
                h,
                windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0),
            )?;
        }
        self.width = w;
        self.height = h;
        self.rebuild_rtv()
    }

    fn upload_frame(
        &mut self,
        frame: &DecodedWallpaperFrame,
        id: u64,
        frame_idx: usize,
    ) -> Result<(), GpuiError> {
        let needs_recreate = self.texture.is_none() || self.uploaded_dims != (frame.width, frame.height);
        if needs_recreate {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: frame.width.max(1),
                Height: frame.height.max(1),
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: frame.rgba_premultiplied.as_ptr() as *const _,
                SysMemPitch: frame.width * 4,
                SysMemSlicePitch: 0,
            };
            let mut tex = None;
            unsafe { self.device.CreateTexture2D(&desc, Some(&init), Some(&mut tex))? };
            let tex = tex.ok_or_else(|| GpuiError::D3D11("underlay texture failed".to_owned()))?;
            let mut srv = None;
            unsafe { self.device.CreateShaderResourceView(&tex, None, Some(&mut srv))? };
            self.texture = Some(tex);
            self.srv = srv;
            self.uploaded_dims = (frame.width, frame.height);
            self.uploaded_id = id;
            self.uploaded_frame_idx = frame_idx;
        } else if self.uploaded_id != id || self.uploaded_frame_idx != frame_idx {
            if let Some(tex) = &self.texture {
                unsafe {
                    self.context.UpdateSubresource(
                        tex,
                        0,
                        None,
                        frame.rgba_premultiplied.as_ptr() as *const _,
                        frame.width * 4,
                        0,
                    );
                }
            }
            self.uploaded_id = id;
            self.uploaded_frame_idx = frame_idx;
        }
        Ok(())
    }

    pub fn render(&mut self, wallpaper: &mut UnderlayWallpaper) -> Result<(), GpuiError> {
        let Some(rtv) = self.rtv.clone() else {
            return Ok(());
        };
        let clear = [0.0f32, 0.0, 0.0, 0.0];
        unsafe {
            self.context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            self.context.ClearRenderTargetView(&rtv, &clear);
        }

        if let Some(frame) = wallpaper.current() {
            if wallpaper.opacity > 0.001 {
                self.upload_frame(frame, wallpaper.id, wallpaper.current_frame)?;
                let (uv_scale, uv_offset) =
                    wallpaper.compute_uv_transform(self.width as f32, self.height as f32);
                let constants = UnderlayConstants {
                    uv_scale,
                    uv_offset,
                    texel_size: [
                        1.0 / (frame.width.max(1) as f32),
                        1.0 / (frame.height.max(1) as f32),
                    ],
                    opacity: wallpaper.opacity,
                    blur_px: wallpaper.blur_px,
                };
                unsafe {
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    self.context.Map(
                        &self.cbuffer,
                        0,
                        D3D11_MAP_WRITE_DISCARD,
                        0,
                        Some(&mut mapped),
                    )?;
                    std::ptr::copy_nonoverlapping(
                        &constants as *const UnderlayConstants as *const u8,
                        mapped.pData as *mut u8,
                        std::mem::size_of::<UnderlayConstants>(),
                    );
                    self.context.Unmap(&self.cbuffer, 0);

                    let vp = D3D11_VIEWPORT {
                        TopLeftX: 0.0,
                        TopLeftY: 0.0,
                        Width: self.width as f32,
                        Height: self.height as f32,
                        MinDepth: 0.0,
                        MaxDepth: 1.0,
                    };
                    self.context.RSSetViewports(Some(&[vp]));
                    self.context
                        .IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    self.context.IASetInputLayout(None);
                    self.context.VSSetShader(&self.vs, None);
                    self.context.PSSetShader(&self.ps, None);
                    self.context
                        .VSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
                    self.context
                        .PSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
                    self.context
                        .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
                    self.context
                        .PSSetShaderResources(0, Some(&[self.srv.clone()]));
                    self.context.OMSetBlendState(&self.blend_state, None, u32::MAX);
                    self.context.Draw(3, 0);
                }
            }
        }

        wallpaper.dirty = false;
        let hr = unsafe { self.swapchain.Present(0, DXGI_PRESENT(0)) };
        hr.ok().map_err(GpuiError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn encode_test_gif() -> Vec<u8> {
        let mut gif_bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            let f1 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(50, 1),
            );
            let f2 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(50, 1),
            );
            encoder.encode_frames([f1, f2]).expect("encode test gif");
        }
        gif_bytes
    }

    #[test]
    fn apply_spec_params_updates_in_place_without_resetting_animation_frame() {
        let gif_bytes = encode_test_gif();
        let initial = WallpaperSpec {
            url_or_path: "anim.gif".to_owned(),
            opacity: 0.5,
            blur_px: 4.0,
            animated: true,
        };
        let mut wp = UnderlayWallpaper::load_from_bytes(&gif_bytes, &initial).expect("decode gif");
        assert!(wp.tick(60));
        assert_eq!(wp.current_frame, 1);
        wp.dirty = false;

        // Identical params are a no-op and do not mark dirty.
        assert!(!wp.apply_spec_params(&initial));
        assert!(!wp.dirty);
        assert_eq!(wp.current_frame, 1);

        // Updated params clamp/sanitize, mark dirty, and preserve current_frame.
        let updated = WallpaperSpec {
            url_or_path: "anim.gif".to_owned(),
            opacity: 1.5,
            blur_px: -3.0,
            animated: true,
        };
        assert!(wp.apply_spec_params(&updated));
        assert!(wp.dirty);
        assert_eq!(wp.opacity, 1.0);
        assert_eq!(wp.blur_px, 0.0);
        assert_eq!(wp.current_frame, 1);
    }

    #[test]
    fn source_fingerprint_tracks_path_length_and_mtime() {
        let unique = format!(
            "sunrise_wp_fp_test_{}_{}.bin",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::write(&path, b"abcd").expect("write temp file");
        let path_str = path.to_str().expect("utf-8 temp path");

        let meta1 = std::fs::metadata(&path).expect("metadata 1");
        let fp1 = WallpaperSourceFingerprint::from_metadata(path_str, &meta1)
            .expect("fingerprint 1");
        assert_eq!(fp1.path, path_str);
        assert_eq!(fp1.len, 4);

        let fp_other_path = WallpaperSourceFingerprint::from_metadata("other.png", &meta1)
            .expect("fingerprint other path");
        assert_ne!(fp1, fp_other_path);

        // Update mtime while keeping the same byte length.
        let file = File::options().write(true).open(&path).expect("open for mtime");
        file.set_modified(fp1.modified + Duration::from_secs(5))
            .expect("set_modified");
        drop(file);
        let meta2 = std::fs::metadata(&path).expect("metadata 2");
        let fp2 = WallpaperSourceFingerprint::from_metadata(path_str, &meta2)
            .expect("fingerprint 2");
        assert_ne!(fp1, fp2);

        // Update byte length.
        std::fs::write(&path, b"abcdefgh").expect("rewrite temp file");
        let meta3 = std::fs::metadata(&path).expect("metadata 3");
        let fp3 = WallpaperSourceFingerprint::from_metadata(path_str, &meta3)
            .expect("fingerprint 3");
        assert_eq!(fp3.len, 8);
        assert_ne!(fp2, fp3);

        let _ = std::fs::remove_file(&path);
    }
}
