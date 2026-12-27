use egui::{ClippedPrimitive, Color32, Context, Pos2, Rect, TextureId, TexturesDelta, Vec2};
use epaint::{ImageData, ImageDelta, Primitive};
use rustc_hash::FxHashMap;
use std::ffi::CString;
use sunrise_abi::{ClockSpec, ColorValue, FlexDir, HandlerId, NodeId, UiEvent, UiNode, WidgetType};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_INDEX_BUFFER, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BIND_VERTEX_BUFFER, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE,
    D3D11_BLEND_OP_ADD, D3D11_BOX, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL,
    D3D11_CPU_ACCESS_WRITE, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_INPUT_ELEMENT_DESC, D3D11_INPUT_PER_VERTEX_DATA, D3D11_MAP_WRITE_DISCARD,
    D3D11_MAPPED_SUBRESOURCE, D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC,
    D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT, ID3D11BlendState, ID3D11Buffer,
    ID3D11Device, ID3D11DeviceContext, ID3D11InputLayout, ID3D11PixelShader,
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32G32_FLOAT,
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{DXGI_PRESENT, IDXGISwapChain1, IDXGIFactory2};
use windows::core::{PCSTR, s};

use crate::dcomp::{ClipRectF, create_premultiplied_swapchain_desc};
use crate::error::GpuiError;
use crate::theme_tokens::ManaThemeTokens;
use crate::ui_kit::{clock_text, clock_value, next_clock_change, unix_ms};

pub const OVERLAY_VS_HLSL: &str = r#"
cbuffer ScreenConstants : register(b0) {
    float2 screen_size;
    float2 pad0;
};

struct VsInput {
    float2 pos : POSITION;
    float2 uv  : TEXCOORD0;
    float4 col : COLOR0;
};

struct PsInput {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
    float4 col : COLOR0;
};

PsInput vs_main(VsInput input) {
    PsInput output;
    float ndc_x = (2.0 * input.pos.x / max(screen_size.x, 1.0)) - 1.0;
    float ndc_y = 1.0 - (2.0 * input.pos.y / max(screen_size.y, 1.0));
    output.pos = float4(ndc_x, ndc_y, 0.0, 1.0);
    output.uv = input.uv;
    output.col = input.col;
    return output;
}
"#;

pub const OVERLAY_PS_HLSL: &str = r#"
Texture2D ui_tex : register(t0);
SamplerState ui_sampler : register(s0);

struct PsInput {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
    float4 col : COLOR0;
};

float4 ps_main(PsInput input) : SV_TARGET {
    float4 tex_sample = ui_tex.Sample(ui_sampler, input.uv);
    float4 out_col = tex_sample * input.col;
    return out_col;
}
"#;

pub const UNDERLAY_VS_HLSL: &str = r#"
cbuffer UnderlayConstants : register(b0) {
    float2 uv_scale;
    float2 uv_offset;
    float2 texel_size;
    float opacity;
    float blur_px;
};

struct PsInput {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

PsInput vs_main(uint vid : SV_VERTEXID) {
    PsInput output;
    float2 uv = float2((vid << 1) & 2, vid & 2);
    output.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    output.uv = uv * uv_scale + uv_offset;
    return output;
}
"#;

pub const UNDERLAY_PS_HLSL: &str = r#"
cbuffer UnderlayConstants : register(b0) {
    float2 uv_scale;
    float2 uv_offset;
    float2 texel_size;
    float opacity;
    float blur_px;
};

Texture2D bg_tex : register(t0);
SamplerState bg_sampler : register(s0);

struct PsInput {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

float4 ps_main(PsInput input) : SV_TARGET {
    float4 color;
    if (blur_px <= 0.25) {
        color = bg_tex.Sample(bg_sampler, input.uv);
    } else {
        float2 step_uv = texel_size * clamp(blur_px * 0.5, 0.5, 12.0);
        float4 acc = bg_tex.Sample(bg_sampler, input.uv) * 0.25;
        acc += bg_tex.Sample(bg_sampler, input.uv + float2( step_uv.x,  0.0)) * 0.125;
        acc += bg_tex.Sample(bg_sampler, input.uv + float2(-step_uv.x,  0.0)) * 0.125;
        acc += bg_tex.Sample(bg_sampler, input.uv + float2( 0.0,  step_uv.y)) * 0.125;
        acc += bg_tex.Sample(bg_sampler, input.uv + float2( 0.0, -step_uv.y)) * 0.125;
        acc += bg_tex.Sample(bg_sampler, input.uv + float2( step_uv.x,  step_uv.y)) * 0.0625;
        acc += bg_tex.Sample(bg_sampler, input.uv + float2(-step_uv.x,  step_uv.y)) * 0.0625;
        acc += bg_tex.Sample(bg_sampler, input.uv + float2( step_uv.x, -step_uv.y)) * 0.0625;
        acc += bg_tex.Sample(bg_sampler, input.uv + float2(-step_uv.x, -step_uv.y)) * 0.0625;
        color = acc;
    }
    return color * saturate(opacity);
}
"#;

/// Safely constructs a byte slice from a raw D3D blob pointer and length.
///
/// Returns `None` when `ptr` is null, `len == 0`, or `len > isize::MAX as usize`,
/// preventing undefined behavior in `std::slice::from_raw_parts`.
unsafe fn d3d_blob_slice<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if ptr.is_null() || len == 0 || len > isize::MAX as usize {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

unsafe fn d3d_error_message_from_raw(ptr: *const u8, len: usize) -> String {
    unsafe { d3d_blob_slice(ptr, len) }
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .unwrap_or_else(|| "unknown d3dcompiler error".to_owned())
}

unsafe fn d3d_shader_bytes_from_raw(
    ptr: *const u8,
    len: usize,
    stage: &str,
) -> Result<Vec<u8>, GpuiError> {
    unsafe { d3d_blob_slice(ptr, len) }
        .map(|slice| slice.to_vec())
        .ok_or_else(|| GpuiError::ShaderCompile {
            stage: stage.to_owned(),
            message: "empty shader blob".to_owned(),
        })
}

pub fn compile_hlsl(source: &str, entry_point: &str, target: &str) -> Result<Vec<u8>, GpuiError> {
    let entry_c = CString::new(entry_point).map_err(|e| GpuiError::ShaderCompile {
        stage: target.to_owned(),
        message: e.to_string(),
    })?;
    let target_c = CString::new(target).map_err(|e| GpuiError::ShaderCompile {
        stage: target.to_owned(),
        message: e.to_string(),
    })?;
    let name_c = CString::new("sunrise_shader.hlsl").map_err(|e| GpuiError::ShaderCompile {
        stage: target.to_owned(),
        message: e.to_string(),
    })?;

    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;

    let res = unsafe {
        D3DCompile(
            source.as_ptr() as *const _,
            source.len(),
            PCSTR(name_c.as_ptr() as *const u8),
            None,
            None,
            PCSTR(entry_c.as_ptr() as *const u8),
            PCSTR(target_c.as_ptr() as *const u8),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };

    if res.is_err() {
        let msg = errors
            .map(|blob| unsafe {
                let ptr = blob.GetBufferPointer() as *const u8;
                let len = blob.GetBufferSize();
                d3d_error_message_from_raw(ptr, len)
            })
            .unwrap_or_else(|| "unknown d3dcompiler error".to_owned());
        return Err(GpuiError::ShaderCompile {
            stage: target.to_owned(),
            message: msg,
        });
    }

    let blob = code.ok_or_else(|| GpuiError::ShaderCompile {
        stage: target.to_owned(),
        message: "empty shader blob".to_owned(),
    })?;
    unsafe {
        let ptr = blob.GetBufferPointer() as *const u8;
        let len = blob.GetBufferSize();
        d3d_shader_bytes_from_raw(ptr, len, target)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ScreenConstants {
    screen_size: [f32; 2],
    pad0: [f32; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct OverlayVertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [u8; 4],
}

struct GpuTexture {
    texture: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
}

#[derive(Debug, Clone)]
pub struct ScissorUiBatch {
    pub slot_id: String,
    pub target_id: u64,
    pub anchor_bounds: ClipRectF,
    pub content_mask: ClipRectF,
    pub root: NodeId,
    pub nodes: Vec<UiNode>,
}

pub struct D3D11OverlayRenderer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swapchain: Option<IDXGISwapChain1>,
    rtv: Option<ID3D11RenderTargetView>,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    input_layout: ID3D11InputLayout,
    cbuffer: ID3D11Buffer,
    blend_state: ID3D11BlendState,
    rasterizer: ID3D11RasterizerState,
    sampler: ID3D11SamplerState,
    vb: Option<ID3D11Buffer>,
    vb_cap: usize,
    ib: Option<ID3D11Buffer>,
    ib_cap: usize,
    textures: FxHashMap<TextureId, GpuTexture>,
    width: u32,
    height: u32,
}

impl D3D11OverlayRenderer {
    pub fn new_for_composition(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        factory: &IDXGIFactory2,
        width: u32,
        height: u32,
    ) -> Result<Self, GpuiError> {
        let desc = create_premultiplied_swapchain_desc(width, height);
        let swapchain =
            unsafe { factory.CreateSwapChainForComposition(&device, &desc, None)? };
        Self::new_with_swapchain(device, context, Some(swapchain), width, height)
    }

    pub fn new_for_present_fallback(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self, GpuiError> {
        Self::new_with_swapchain(device, context, None, width, height)
    }

    fn new_with_swapchain(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        swapchain: Option<IDXGISwapChain1>,
        width: u32,
        height: u32,
    ) -> Result<Self, GpuiError> {
        let vs_bytes = compile_hlsl(OVERLAY_VS_HLSL, "vs_main", "vs_5_0")?;
        let ps_bytes = compile_hlsl(OVERLAY_PS_HLSL, "ps_main", "ps_5_0")?;

        let mut vs = None;
        unsafe { device.CreateVertexShader(&vs_bytes, None, Some(&mut vs))? };
        let vs = vs.ok_or_else(|| GpuiError::D3D11("overlay vs creation failed".to_owned()))?;

        let mut ps = None;
        unsafe { device.CreatePixelShader(&ps_bytes, None, Some(&mut ps))? };
        let ps = ps.ok_or_else(|| GpuiError::D3D11("overlay ps creation failed".to_owned()))?;

        let layout_desc = [
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 8,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("COLOR"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                InputSlot: 0,
                AlignedByteOffset: 16,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];
        let mut input_layout = None;
        unsafe { device.CreateInputLayout(&layout_desc, &vs_bytes, Some(&mut input_layout))? };
        let input_layout =
            input_layout.ok_or_else(|| GpuiError::D3D11("input layout failed".to_owned()))?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<ScreenConstants>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cbuffer = None;
        unsafe { device.CreateBuffer(&cb_desc, None, Some(&mut cbuffer))? };
        let cbuffer = cbuffer.ok_or_else(|| GpuiError::D3D11("cbuffer failed".to_owned()))?;

        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut blend_state = None;
        unsafe { device.CreateBlendState(&blend_desc, Some(&mut blend_state))? };
        let blend_state =
            blend_state.ok_or_else(|| GpuiError::D3D11("blend state failed".to_owned()))?;

        let rast_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            ScissorEnable: true.into(),
            DepthClipEnable: true.into(),
            ..Default::default()
        };
        let mut rasterizer = None;
        unsafe { device.CreateRasterizerState(&rast_desc, Some(&mut rasterizer))? };
        let rasterizer =
            rasterizer.ok_or_else(|| GpuiError::D3D11("rasterizer failed".to_owned()))?;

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
        let sampler = sampler.ok_or_else(|| GpuiError::D3D11("sampler failed".to_owned()))?;

        let mut renderer = Self {
            device,
            context,
            swapchain,
            rtv: None,
            vs,
            ps,
            input_layout,
            cbuffer,
            blend_state,
            rasterizer,
            sampler,
            vb: None,
            vb_cap: 0,
            ib: None,
            ib_cap: 0,
            textures: FxHashMap::default(),
            width: width.max(1),
            height: height.max(1),
        };
        if renderer.swapchain.is_some() {
            renderer.rebuild_rtv()?;
        }
        Ok(renderer)
    }

    pub fn swapchain(&self) -> Option<&IDXGISwapChain1> {
        self.swapchain.as_ref()
    }

    fn rebuild_rtv(&mut self) -> Result<(), GpuiError> {
        self.rtv = None;
        if let Some(sc) = &self.swapchain {
            let backbuffer: ID3D11Texture2D = unsafe { sc.GetBuffer(0)? };
            let mut rtv = None;
            unsafe { self.device.CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))? };
            self.rtv = rtv;
        }
        Ok(())
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), GpuiError> {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return Ok(());
        }
        self.rtv = None;
        if let Some(sc) = &self.swapchain {
            unsafe {
                sc.ResizeBuffers(
                    2,
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
        }
        self.width = w;
        self.height = h;
        self.rebuild_rtv()
    }

    pub fn apply_textures_delta(&mut self, delta: &TexturesDelta) -> Result<(), GpuiError> {
        for (id, image_delta) in &delta.set {
            self.upload_texture(*id, image_delta)?;
        }
        for id in &delta.free {
            self.textures.remove(id);
        }
        Ok(())
    }

    fn upload_texture(&mut self, id: TextureId, delta: &ImageDelta) -> Result<(), GpuiError> {
        let (width, height, pixels) = image_data_to_premultiplied_rgba(&delta.image);
        if width == 0 || height == 0 {
            return Ok(());
        }

        if let Some([x, y]) = delta.pos {
            if let Some(existing) = self.textures.get(&id) {
                let dst_box = D3D11_BOX {
                    left: x as u32,
                    top: y as u32,
                    front: 0,
                    right: (x as u32 + width).min(existing.width),
                    bottom: (y as u32 + height).min(existing.height),
                    back: 1,
                };
                unsafe {
                    self.context.UpdateSubresource(
                        &existing.texture,
                        0,
                        Some(&dst_box),
                        pixels.as_ptr() as *const _,
                        width * 4,
                        0,
                    );
                }
                return Ok(());
            }
        }

        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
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
            pSysMem: pixels.as_ptr() as *const _,
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        unsafe { self.device.CreateTexture2D(&desc, Some(&init), Some(&mut texture))? };
        let texture =
            texture.ok_or_else(|| GpuiError::D3D11("egui texture creation failed".to_owned()))?;
        let mut srv = None;
        unsafe { self.device.CreateShaderResourceView(&texture, None, Some(&mut srv))? };
        let srv = srv.ok_or_else(|| GpuiError::D3D11("egui srv creation failed".to_owned()))?;

        self.textures.insert(
            id,
            GpuTexture {
                texture,
                srv,
                width,
                height,
            },
        );
        Ok(())
    }

    fn ensure_buffers(&mut self, vert_count: usize, idx_count: usize) -> Result<(), GpuiError> {
        if vert_count > self.vb_cap {
            let next_cap = vert_count.next_power_of_two().max(1024);
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: (next_cap * std::mem::size_of::<OverlayVertex>()) as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut vb = None;
            unsafe { self.device.CreateBuffer(&desc, None, Some(&mut vb))? };
            self.vb = vb;
            self.vb_cap = next_cap;
        }
        if idx_count > self.ib_cap {
            let next_cap = idx_count.next_power_of_two().max(2048);
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: (next_cap * std::mem::size_of::<u32>()) as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_INDEX_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut ib = None;
            unsafe { self.device.CreateBuffer(&desc, None, Some(&mut ib))? };
            self.ib = ib;
            self.ib_cap = next_cap;
        }
        Ok(())
    }

    pub fn render_primitives(
        &mut self,
        primitives: &[ClippedPrimitive],
        pixels_per_point: f32,
        external_rtv: Option<&ID3D11RenderTargetView>,
        clear_first: bool,
    ) -> Result<(), GpuiError> {
        let target_rtv = match external_rtv {
            Some(r) => r.clone(),
            None => match &self.rtv {
                Some(r) => r.clone(),
                None => return Ok(()),
            },
        };

        let clear = [0.0f32, 0.0, 0.0, 0.0];
        unsafe {
            self.context
                .OMSetRenderTargets(Some(&[Some(target_rtv.clone())]), None);
            if clear_first {
                self.context.ClearRenderTargetView(&target_rtv, &clear);
            }
        }

        let mut total_verts = 0usize;
        let mut total_indices = 0usize;
        for prim in primitives {
            if let Primitive::Mesh(mesh) = &prim.primitive {
                total_verts += mesh.vertices.len();
                total_indices += mesh.indices.len();
            }
        }

        if total_verts > 0 && total_indices > 0 {
            self.ensure_buffers(total_verts, total_indices)?;
            let vb = self
                .vb
                .as_ref()
                .ok_or_else(|| GpuiError::D3D11("vertex buffer missing".to_owned()))?;
            let ib = self
                .ib
                .as_ref()
                .ok_or_else(|| GpuiError::D3D11("index buffer missing".to_owned()))?;

            let mut verts = Vec::with_capacity(total_verts);
            let mut indices = Vec::with_capacity(total_indices);
            let mut draw_calls: Vec<(TextureId, RECT, u32, u32, i32)> =
                Vec::with_capacity(primitives.len());

            let ppp = pixels_per_point.max(0.5);
            for prim in primitives {
                if let Primitive::Mesh(mesh) = &prim.primitive {
                    if mesh.indices.is_empty() || mesh.vertices.is_empty() {
                        continue;
                    }
                    let base_vertex = verts.len() as i32;
                    let start_index = indices.len() as u32;
                    for v in &mesh.vertices {
                        verts.push(OverlayVertex {
                            pos: [v.pos.x, v.pos.y],
                            uv: [v.uv.x, v.uv.y],
                            color: v.color.to_array(),
                        });
                    }
                    indices.extend_from_slice(&mesh.indices);

                    let scissor = RECT {
                        left: (prim.clip_rect.min.x * ppp).floor().max(0.0) as i32,
                        top: (prim.clip_rect.min.y * ppp).floor().max(0.0) as i32,
                        right: (prim.clip_rect.max.x * ppp)
                            .ceil()
                            .min(self.width as f32) as i32,
                        bottom: (prim.clip_rect.max.y * ppp)
                            .ceil()
                            .min(self.height as f32) as i32,
                    };
                    if scissor.right > scissor.left && scissor.bottom > scissor.top {
                        draw_calls.push((
                            mesh.texture_id,
                            scissor,
                            mesh.indices.len() as u32,
                            start_index,
                            base_vertex,
                        ));
                    }
                }
            }

            let logical_w = (self.width as f32) / ppp;
            let logical_h = (self.height as f32) / ppp;
            let screen_cb = ScreenConstants {
                screen_size: [logical_w, logical_h],
                pad0: [0.0, 0.0],
            };

            unsafe {
                let mut mapped_cb = D3D11_MAPPED_SUBRESOURCE::default();
                self.context.Map(
                    &self.cbuffer,
                    0,
                    D3D11_MAP_WRITE_DISCARD,
                    0,
                    Some(&mut mapped_cb),
                )?;
                std::ptr::copy_nonoverlapping(
                    &screen_cb as *const ScreenConstants as *const u8,
                    mapped_cb.pData as *mut u8,
                    std::mem::size_of::<ScreenConstants>(),
                );
                self.context.Unmap(&self.cbuffer, 0);

                let mut mapped_vb = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(vb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped_vb))?;
                std::ptr::copy_nonoverlapping(
                    verts.as_ptr() as *const u8,
                    mapped_vb.pData as *mut u8,
                    verts.len() * std::mem::size_of::<OverlayVertex>(),
                );
                self.context.Unmap(vb, 0);

                let mut mapped_ib = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(ib, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped_ib))?;
                std::ptr::copy_nonoverlapping(
                    indices.as_ptr() as *const u8,
                    mapped_ib.pData as *mut u8,
                    indices.len() * std::mem::size_of::<u32>(),
                );
                self.context.Unmap(ib, 0);

                let vp = D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: self.width as f32,
                    Height: self.height as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                self.context.RSSetViewports(Some(&[vp]));
                self.context.RSSetState(&self.rasterizer);
                self.context.OMSetBlendState(&self.blend_state, None, u32::MAX);
                self.context
                    .IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                self.context.IASetInputLayout(&self.input_layout);

                let stride = std::mem::size_of::<OverlayVertex>() as u32;
                let offset = 0u32;
                let vb_opt = Some(vb.clone());
                self.context.IASetVertexBuffers(
                    0,
                    1,
                    Some(&vb_opt),
                    Some(&stride),
                    Some(&offset),
                );
                self.context
                    .IASetIndexBuffer(ib, DXGI_FORMAT_R32_UINT, 0);
                self.context.VSSetShader(&self.vs, None);
                self.context.PSSetShader(&self.ps, None);
                self.context
                    .VSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
                self.context
                    .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

                for (tex_id, scissor, index_count, start_index, base_vertex) in draw_calls {
                    if let Some(gpu_tex) = self.textures.get(&tex_id) {
                        self.context.RSSetScissorRects(Some(&[scissor]));
                        self.context
                            .PSSetShaderResources(0, Some(&[Some(gpu_tex.srv.clone())]));
                        self.context
                            .DrawIndexed(index_count, start_index, base_vertex);
                    }
                }
            }
        }

        if external_rtv.is_none() {
            if let Some(sc) = &self.swapchain {
                let hr = unsafe { sc.Present(0, DXGI_PRESENT(0)) };
                hr.ok()?;
            }
        }
        Ok(())
    }
}

fn image_data_to_premultiplied_rgba(image: &ImageData) -> (u32, u32, Vec<u8>) {
    match image {
        ImageData::Color(color_img) => {
            let width = color_img.size[0] as u32;
            let height = color_img.size[1] as u32;
            let mut out = Vec::with_capacity(color_img.pixels.len() * 4);
            for pixel in &color_img.pixels {
                out.extend_from_slice(&pixel.to_array());
            }
            (width, height, out)
        }
        ImageData::Font(font_img) => {
            let width = font_img.size[0] as u32;
            let height = font_img.size[1] as u32;
            let mut out = Vec::with_capacity(font_img.pixels.len() * 4);
            for pixel in font_img.srgba_pixels(None) {
                out.extend_from_slice(&pixel.to_array());
            }
            (width, height, out)
        }
    }
}

pub fn render_scissor_ui_batches_in_egui(
    ctx: &Context,
    batches: &[ScissorUiBatch],
    tokens: &ManaThemeTokens,
    on_event: &mut dyn FnMut(HandlerId, UiEvent),
) {
    for batch in batches {
        let clip = batch.content_mask;
        if clip.is_empty() {
            continue;
        }
        let area_id = egui::Id::new(("sunrise_overlay_batch", &batch.slot_id, batch.target_id));
        egui::Area::new(area_id)
            .fixed_pos(Pos2::new(batch.anchor_bounds.left, batch.anchor_bounds.top))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let egui_clip = Rect::from_min_max(
                    Pos2::new(clip.left, clip.top),
                    Pos2::new(clip.right, clip.bottom),
                );
                ui.set_clip_rect(egui_clip);
                let map: FxHashMap<NodeId, &UiNode> =
                    batch.nodes.iter().map(|n| (n.id, n)).collect();
                render_ui_node_tree(ui, &map, batch.root, tokens, on_event);
            });
    }
}

pub fn color_value_to_egui(
    value: &ColorValue,
    tokens: &ManaThemeTokens,
    fallback: Color32,
) -> Color32 {
    match tokens.resolve_color(value) {
        Some([r, g, b, a]) => Color32::from_rgba_unmultiplied(r, g, b, a),
        None => fallback,
    }
}

fn repaint_with_clock(ui: &egui::Ui, clock: &ClockSpec) {
    if let Some(delay) = next_clock_change(clock, unix_ms()) {
        ui.ctx().request_repaint_after(delay);
    }
}

pub fn render_ui_node_tree(
    ui: &mut egui::Ui,
    nodes: &FxHashMap<NodeId, &UiNode>,
    node_id: NodeId,
    tokens: &ManaThemeTokens,
    on_event: &mut dyn FnMut(HandlerId, UiEvent),
) {
    let Some(node) = nodes.get(&node_id).copied() else {
        return;
    };

    let fg = node
        .style
        .fg
        .as_ref()
        .map(|c| color_value_to_egui(c, tokens, Color32::from_rgb(242, 243, 245)))
        .unwrap_or(Color32::from_rgb(242, 243, 245));
    let bg = node
        .style
        .bg
        .as_ref()
        .map(|c| color_value_to_egui(c, tokens, Color32::TRANSPARENT));

    match &node.widget_type {
        WidgetType::Box => {
            let mut frame = egui::Frame::none();
            if let Some(fill) = bg {
                frame = frame.fill(fill);
            }
            if let Some(radius) = node.style.radius {
                frame = frame.rounding(radius);
            }
            if let Some(pad) = node.style.padding {
                frame = frame.inner_margin(egui::Margin {
                    left: pad.left,
                    right: pad.right,
                    top: pad.top,
                    bottom: pad.bottom,
                });
            }
            frame.show(ui, |ui| {
                let dir = node.style.direction.unwrap_or(FlexDir::Column);
                match dir {
                    FlexDir::Row => {
                        ui.horizontal(|ui| {
                            for &child in &node.children {
                                render_ui_node_tree(ui, nodes, child, tokens, on_event);
                            }
                        });
                    }
                    FlexDir::Column => {
                        ui.vertical(|ui| {
                            for &child in &node.children {
                                render_ui_node_tree(ui, nodes, child, tokens, on_event);
                            }
                        });
                    }
                }
            });
        }
        WidgetType::Row => {
            ui.horizontal(|ui| {
                if let Some(gap) = node.style.gap {
                    ui.spacing_mut().item_spacing.x = gap;
                }
                for &child in &node.children {
                    render_ui_node_tree(ui, nodes, child, tokens, on_event);
                }
            });
        }
        WidgetType::Column => {
            ui.vertical(|ui| {
                if let Some(gap) = node.style.gap {
                    ui.spacing_mut().item_spacing.y = gap;
                }
                for &child in &node.children {
                    render_ui_node_tree(ui, nodes, child, tokens, on_event);
                }
            });
        }
        WidgetType::ScrollView => {
            egui::ScrollArea::vertical()
                .id_salt(node.id)
                .show(ui, |ui| {
                    for &child in &node.children {
                        render_ui_node_tree(ui, nodes, child, tokens, on_event);
                    }
                });
        }
        WidgetType::Spacer => {
            let w = node.style.width.unwrap_or(4.0);
            let h = node.style.height.unwrap_or(4.0);
            ui.add_space(w.max(h));
        }
        WidgetType::Divider => {
            ui.separator();
        }
        WidgetType::Text(text) => {
            let mut rich = egui::RichText::new(text).color(fg);
            if let Some(sz) = node.style.font_size {
                rich = rich.size(sz);
            }
            if node.style.monospace == Some(true) {
                rich = rich.monospace();
            }
            if node.style.font_weight.unwrap_or(400) >= 600 {
                rich = rich.strong();
            }
            let resp = ui.label(rich);
            if resp.clicked() {
                if let Some(handler) = node.on_click {
                    on_event(handler, UiEvent::Click);
                }
            }
        }
        WidgetType::Icon(name) => {
            let resp = ui.label(egui::RichText::new(format!("[{name}]")).color(fg).small());
            if resp.clicked() {
                if let Some(handler) = node.on_click {
                    on_event(handler, UiEvent::Click);
                }
            }
        }
        WidgetType::Image { url, width, height } => {
            let size = Vec2::new(width.unwrap_or(24.0), height.unwrap_or(24.0));
            let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
            ui.painter()
                .rect_filled(rect, node.style.radius.unwrap_or(4.0), bg.unwrap_or(Color32::from_rgb(56, 58, 64)));
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                url.chars().take(6).collect::<String>(),
                egui::FontId::proportional(9.0),
                fg,
            );
            if resp.clicked() {
                if let Some(handler) = node.on_click {
                    on_event(handler, UiEvent::Click);
                }
            }
        }
        WidgetType::Button {
            label,
            variant,
            disabled,
        } => {
            let fill = bg.unwrap_or_else(|| match variant.as_str() {
                "primary" => Color32::from_rgb(88, 101, 242),
                "danger" => Color32::from_rgb(218, 55, 60),
                "positive" => Color32::from_rgb(35, 165, 90),
                _ => Color32::from_rgb(78, 80, 88),
            });
            let btn = egui::Button::new(egui::RichText::new(label).color(fg)).fill(fill);
            let resp = ui.add_enabled(!*disabled, btn);
            if resp.clicked() {
                if let Some(handler) = node.on_click {
                    on_event(handler, UiEvent::Click);
                }
            }
        }
        WidgetType::Toggle(checked) => {
            let mut val = *checked;
            if ui.checkbox(&mut val, "").changed() {
                if let Some(handler) = node.on_change {
                    on_event(handler, UiEvent::Toggle(val));
                }
            }
        }
        WidgetType::Input {
            value,
            placeholder,
            password,
        } => {
            let mut buf = value.clone();
            let edit = egui::TextEdit::singleline(&mut buf)
                .hint_text(placeholder)
                .password(*password);
            if ui.add(edit).changed() {
                if let Some(handler) = node.on_change {
                    on_event(handler, UiEvent::Input(buf));
                }
            }
        }
        WidgetType::Select { selected, options } => {
            let mut current = selected.clone();
            egui::ComboBox::from_id_salt(node.id)
                .selected_text(current.clone())
                .show_ui(ui, |ui| {
                    for (val, label) in options {
                        if ui.selectable_value(&mut current, val.clone(), label).changed() {
                            if let Some(handler) = node.on_change {
                                on_event(handler, UiEvent::Select(current.clone()));
                            }
                        }
                    }
                });
        }
        WidgetType::Slider {
            value,
            min,
            max,
            step,
        } => {
            let mut current = *value;
            let slider = egui::Slider::new(&mut current, *min..=*max).step_by(*step as f64);
            if ui.add(slider).changed() {
                if let Some(handler) = node.on_change {
                    on_event(handler, UiEvent::Slider(current));
                }
            }
        }
        WidgetType::Badge(text) => {
            let pill_bg = bg.unwrap_or(Color32::from_rgba_unmultiplied(88, 101, 242, 48));
            egui::Frame::none()
                .fill(pill_bg)
                .rounding(node.style.radius.unwrap_or(4.0))
                .inner_margin(egui::Margin::symmetric(5.0, 1.0))
                .show(ui, |ui| {
                    let resp = ui.label(
                        egui::RichText::new(text)
                            .color(fg)
                            .size(node.style.font_size.unwrap_or(11.0)),
                    );
                    if resp.clicked() {
                        if let Some(handler) = node.on_click {
                            on_event(handler, UiEvent::Click);
                        }
                    }
                });
        }
        WidgetType::Tooltip(text) => {
            ui.label(egui::RichText::new(text).color(fg).small());
        }
        WidgetType::CodeBlock { language, code } => {
            egui::Frame::none()
                .fill(bg.unwrap_or(Color32::from_rgb(30, 31, 34)))
                .rounding(6.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    if !language.is_empty() {
                        ui.label(
                            egui::RichText::new(language)
                                .small()
                                .color(Color32::from_rgb(148, 155, 164)),
                        );
                    }
                    ui.label(egui::RichText::new(code).monospace().color(fg));
                });
        }
        WidgetType::Checkbox {
            checked,
            label,
            disabled,
        } => {
            let mut val = *checked;
            let txt = label.as_deref().unwrap_or("");
            ui.add_enabled_ui(!*disabled && !node.disabled, |ui| {
                if ui.checkbox(&mut val, txt).changed() {
                    let ev = UiEvent::Toggle(val);
                    if let Some(ref b) = node.bind {
                        crate::interaction::apply_bind_target_event(b, &ev);
                    }
                    if let Some(handler) = node.on_change.or(node.on_click) {
                        on_event(handler, ev);
                    }
                }
            });
        }
        WidgetType::Radio {
            selected,
            value,
            label,
            disabled,
        } => {
            let txt = label.as_deref().unwrap_or(value.as_str());
            ui.add_enabled_ui(!*disabled && !node.disabled, |ui| {
                if ui.radio(*selected, txt).clicked() {
                    let ev = UiEvent::Radio(value.clone());
                    if let Some(ref b) = node.bind {
                        crate::interaction::apply_bind_target_event(b, &ev);
                    }
                    if let Some(handler) = node.on_change.or(node.on_click) {
                        on_event(handler, ev);
                    }
                }
            });
        }
        WidgetType::Progress {
            value,
            indeterminate,
            label,
        } => {
            if let Some(lbl) = label {
                ui.label(egui::RichText::new(lbl).small().color(fg));
            }
            let ratio = if *indeterminate {
                0.5
            } else {
                value.unwrap_or(0.0).clamp(0.0, 1.0)
            };
            ui.add(egui::ProgressBar::new(ratio));
        }
        WidgetType::Spinner { .. } => {
            ui.spinner();
        }
        WidgetType::Clock(clock) => {
            ui.label(egui::RichText::new(clock_text(clock, unix_ms())).color(fg));
            repaint_with_clock(ui, clock);
        }
        WidgetType::TimeBar { clock, length_ms } => {
            let ratio = clock_value(clock, unix_ms()) / length_ms.max(1.0);
            ui.add(egui::ProgressBar::new(ratio as f32));
            repaint_with_clock(ui, clock);
        }
        WidgetType::Tabs { active, items } => {
            ui.horizontal_wrapped(|ui| {
                for item in items {
                    let is_active = item.id == *active;
                    let text = if let Some(ref b) = item.badge {
                        format!("{} ({b})", item.label)
                    } else {
                        item.label.clone()
                    };
                    if ui.selectable_label(is_active, text).clicked() {
                        let ev = UiEvent::TabChange(item.id.clone());
                        if let Some(ref b) = node.bind {
                            crate::interaction::apply_bind_target_event(b, &ev);
                        }
                        if let Some(handler) = node.on_change.or(node.on_click) {
                            on_event(handler, ev);
                        }
                    }
                }
            });
        }
        WidgetType::Card {
            title,
            subtitle,
            collapsible,
            open,
        } => {
            let mut frame = egui::Frame::none()
                .fill(bg.unwrap_or(Color32::from_rgb(36, 36, 41)))
                .rounding(node.style.radius.unwrap_or(10.0))
                .inner_margin(12.0);
            if let Some(r) = node.style.radius {
                frame = frame.rounding(r);
            }
            frame.show(ui, |ui| {
                if let Some(t) = title {
                    ui.heading(egui::RichText::new(t).color(fg));
                }
                if let Some(sub) = subtitle {
                    ui.label(egui::RichText::new(sub).small().color(Color32::from_rgb(181, 186, 193)));
                }
                if !*collapsible || *open {
                    for &child in &node.children {
                        render_ui_node_tree(ui, nodes, child, tokens, on_event);
                    }
                }
            });
        }
        WidgetType::Markdown(md) => {
            for line in md.lines().take(24) {
                let clean = line.trim();
                if clean.is_empty() {
                    continue;
                }
                let mut rich = egui::RichText::new(clean.trim_start_matches('#').trim()).color(fg);
                if clean.starts_with('#') {
                    rich = rich.strong();
                }
                ui.label(rich);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d3d_blob_slice_rejects_null_zero_len_and_oversized() {
        let data = b"compiled shader bytes";

        assert_eq!(unsafe { d3d_blob_slice(std::ptr::null(), 0) }, None);
        assert_eq!(unsafe { d3d_blob_slice(std::ptr::null(), 16) }, None);
        assert_eq!(unsafe { d3d_blob_slice(data.as_ptr(), 0) }, None);
        assert_eq!(
            unsafe { d3d_blob_slice(data.as_ptr(), (isize::MAX as usize) + 1) },
            None
        );
        assert_eq!(
            unsafe { d3d_blob_slice(data.as_ptr(), data.len()) },
            Some(&data[..])
        );
    }

    #[test]
    fn d3d_error_and_shader_helpers_handle_null_and_empty_blobs() {
        let err_msg = b"syntax error at line 1";
        assert_eq!(
            unsafe { d3d_error_message_from_raw(std::ptr::null(), 0) },
            "unknown d3dcompiler error"
        );
        assert_eq!(
            unsafe { d3d_error_message_from_raw(std::ptr::null(), 8) },
            "unknown d3dcompiler error"
        );
        assert_eq!(
            unsafe { d3d_error_message_from_raw(err_msg.as_ptr(), 0) },
            "unknown d3dcompiler error"
        );
        assert_eq!(
            unsafe { d3d_error_message_from_raw(err_msg.as_ptr(), err_msg.len()) },
            "syntax error at line 1"
        );

        let bytecode = b"\x44\x58\x42\x43";
        for (ptr, len) in [
            (std::ptr::null(), 0),
            (std::ptr::null(), 4),
            (bytecode.as_ptr(), 0),
        ] {
            let err = unsafe { d3d_shader_bytes_from_raw(ptr, len, "ps_5_0") }.unwrap_err();
            match err {
                GpuiError::ShaderCompile { stage, message } => {
                    assert_eq!(stage, "ps_5_0");
                    assert_eq!(message, "empty shader blob");
                }
                other => panic!("expected ShaderCompile, got {other:?}"),
            }
        }
        assert_eq!(
            unsafe { d3d_shader_bytes_from_raw(bytecode.as_ptr(), bytecode.len(), "ps_5_0") }
                .expect("valid shader bytes"),
            bytecode.to_vec()
        );
    }
}
