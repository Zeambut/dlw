use crate::model::WallpaperCustomization;
use anyhow::{anyhow, Result};
use std::ffi::c_void;
use windows::core::{s, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RasterizerState,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_CULL_NONE,
    D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_RASTERIZER_DESC, D3D11_SAMPLER_DESC,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

const HLSL_SRC: &str = r#"
Texture2D videoTex : register(t0);
SamplerState linearSamp : register(s0);

cbuffer GradeParams : register(b0) {
    float brightness;
    float contrast;
    float saturation;
    float hueRad;
    float blurPx;
    float invW;
    float invH;
    float vignette;
    float parallax;
    float mouseX;
    float mouseY;
    float audioLevel;
    float uvScaleX;
    float uvScaleY;
    float uvOffsetX;
    float uvOffsetY;
};

struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

VSOut vs_main(uint vid : SV_VertexID) {
    VSOut o;
    float2 p = float2((vid == 2) ? 3.0 : -1.0, (vid == 1) ? 3.0 : -1.0);
    o.pos = float4(p, 0.0, 1.0);
    o.uv  = float2((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return o;
}

float3 rotate_hue(float3 col, float angle) {
    float cosA = cos(angle);
    float sinA = sin(angle);
    float3 k = float3(0.57735027, 0.57735027, 0.57735027);
    return col * cosA + cross(k, col) * sinA + k * dot(k, col) * (1.0 - cosA);
}

float4 ps_main(VSOut inp) : SV_TARGET {
    float2 uv = (inp.uv - 0.5) * float2(uvScaleX, uvScaleY) + 0.5 + float2(uvOffsetX, uvOffsetY);
    if (parallax > 0.001) {
        float zoom = 1.0 - parallax * 0.08;
        float2 offset = (float2(mouseX, mouseY) - 0.5) * (parallax * 0.08);
        uv = (uv - 0.5) * zoom + 0.5 + offset;
    }
    if (audioLevel > 0.001) {
        float beatZoom = 1.0 - audioLevel * 0.035;
        uv = (uv - 0.5) * beatZoom + 0.5;
    }

    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }

    float3 col;
    if (blurPx > 0.05) {
        float2 stepUv = float2(invW * blurPx, invH * blurPx);
        col  = videoTex.Sample(linearSamp, uv).rgb * 0.25;
        col += videoTex.Sample(linearSamp, uv + float2( stepUv.x,  0.0)).rgb * 0.125;
        col += videoTex.Sample(linearSamp, uv + float2(-stepUv.x,  0.0)).rgb * 0.125;
        col += videoTex.Sample(linearSamp, uv + float2( 0.0,  stepUv.y)).rgb * 0.125;
        col += videoTex.Sample(linearSamp, uv + float2( 0.0, -stepUv.y)).rgb * 0.125;
        col += videoTex.Sample(linearSamp, uv + float2( stepUv.x,  stepUv.y)).rgb * 0.0625;
        col += videoTex.Sample(linearSamp, uv + float2(-stepUv.x,  stepUv.y)).rgb * 0.0625;
        col += videoTex.Sample(linearSamp, uv + float2( stepUv.x, -stepUv.y)).rgb * 0.0625;
        col += videoTex.Sample(linearSamp, uv + float2(-stepUv.x, -stepUv.y)).rgb * 0.0625;
    } else {
        col = videoTex.Sample(linearSamp, uv).rgb;
    }

    // Brightness
    col *= brightness;
    // Contrast
    col = (col - 0.5) * contrast + 0.5;
    // Saturation
    float luma = dot(col, float3(0.2126, 0.7152, 0.0722));
    col = lerp(float3(luma, luma, luma), col, saturation);
    // Hue
    if (abs(hueRad) > 0.001) {
        col = rotate_hue(col, hueRad);
    }
    // Vignette
    if (vignette > 0.001) {
        float2 d = inp.uv - 0.5;
        float dist = length(d) * 1.41421356;
        float vig = saturate(1.0 - pow(dist, 1.8) * vignette * 0.85);
        col *= vig;
    }
    // Audio-Reactive beat glow & subtle bottom ambient bar
    if (audioLevel > 0.001) {
        col *= 1.0 + audioLevel * 0.22;
        float bottomMask = smoothstep(0.96, 1.0, inp.uv.y);
        float centerWave = 1.0 - abs(inp.uv.x - 0.5) * 1.6;
        col += float3(0.35, 0.65, 1.0) * (bottomMask * saturate(centerWave) * audioLevel * 0.45);
    }

    return float4(saturate(col), 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct GradeCBuffer {
    brightness: f32,
    contrast: f32,
    saturation: f32,
    hue_rad: f32,
    blur_px: f32,
    inv_w: f32,
    inv_h: f32,
    vignette: f32,
    parallax: f32,
    mouse_x: f32,
    mouse_y: f32,
    audio_level: f32,
    uv_scale_x: f32,
    uv_scale_y: f32,
    uv_offset_x: f32,
    uv_offset_y: f32,
}

fn compile_hlsl(entry: PCSTR, target: PCSTR) -> Result<Vec<u8>> {
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        let mut err_blob: Option<ID3DBlob> = None;
        let res = D3DCompile(
            HLSL_SRC.as_ptr() as *const c_void,
            HLSL_SRC.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut blob,
            Some(&mut err_blob),
        );
        if let Err(e) = res {
            let msg = err_blob
                .map(|b| {
                    let slice = std::slice::from_raw_parts(
                        b.GetBufferPointer() as *const u8,
                        b.GetBufferSize(),
                    );
                    String::from_utf8_lossy(slice).to_string()
                })
                .unwrap_or_default();
            return Err(anyhow!("D3DCompile failed: {e} {msg}"));
        }
        let blob = blob.ok_or_else(|| anyhow!("D3DCompile returned null blob"))?;
        let slice = std::slice::from_raw_parts(
            blob.GetBufferPointer() as *const u8,
            blob.GetBufferSize(),
        );
        Ok(slice.to_vec())
    }
}

pub struct ColorGradePass {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,
    cbuffer: ID3D11Buffer,
    stage: Option<(u32, u32, ID3D11Texture2D, ID3D11ShaderResourceView)>,
}

impl ColorGradePass {
    pub fn is_grading_active(c: &WallpaperCustomization) -> bool {
        (c.brightness - 1.0).abs() > 0.005
            || (c.contrast - 1.0).abs() > 0.005
            || (c.saturation - 1.0).abs() > 0.005
            || c.blur_px > 0
            || c.hue_deg != 0
            || c.vignette > 0.005
            || c.parallax > 0.005
            || c.audio_reactive > 0.005
    }

    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let vs_bytes = compile_hlsl(s!("vs_main"), s!("vs_5_0"))?;
        let ps_bytes = compile_hlsl(s!("ps_main"), s!("ps_5_0"))?;

        unsafe {
            let mut vs: Option<ID3D11VertexShader> = None;
            device.CreateVertexShader(&vs_bytes, None, Some(&mut vs))?;
            let vs = vs.ok_or_else(|| anyhow!("CreateVertexShader null"))?;

            let mut ps: Option<ID3D11PixelShader> = None;
            device.CreatePixelShader(&ps_bytes, None, Some(&mut ps))?;
            let ps = ps.ok_or_else(|| anyhow!("CreatePixelShader null"))?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
            };
            let mut sampler: Option<ID3D11SamplerState> = None;
            device.CreateSamplerState(&samp_desc, Some(&mut sampler))?;
            let sampler = sampler.ok_or_else(|| anyhow!("CreateSamplerState null"))?;

            let rs_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                FrontCounterClockwise: false.into(),
                DepthBias: 0,
                DepthBiasClamp: 0.0,
                SlopeScaledDepthBias: 0.0,
                DepthClipEnable: false.into(),
                ScissorEnable: false.into(),
                MultisampleEnable: false.into(),
                AntialiasedLineEnable: false.into(),
            };
            let mut rasterizer: Option<ID3D11RasterizerState> = None;
            device.CreateRasterizerState(&rs_desc, Some(&mut rasterizer))?;
            let rasterizer = rasterizer.ok_or_else(|| anyhow!("CreateRasterizerState null"))?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<GradeCBuffer>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut cbuffer: Option<ID3D11Buffer> = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut cbuffer))?;
            let cbuffer = cbuffer.ok_or_else(|| anyhow!("CreateBuffer null"))?;

            Ok(Self {
                vs,
                ps,
                sampler,
                rasterizer,
                cbuffer,
                stage: None,
            })
        }
    }

    pub fn ensure_stage_texture(
        &mut self,
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
        if let Some((w, h, ref tex, ref srv)) = self.stage {
            if w == width && h == height {
                return Ok((tex.clone(), srv.clone()));
            }
        }
        self.stage = None;
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width.max(1),
                Height: height.max(1),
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
            let mut tex: Option<ID3D11Texture2D> = None;
            device.CreateTexture2D(&desc, None, Some(&mut tex))?;
            let tex = tex.ok_or_else(|| anyhow!("CreateTexture2D stage null"))?;

            let mut srv: Option<ID3D11ShaderResourceView> = None;
            device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
            let srv = srv.ok_or_else(|| anyhow!("CreateShaderResourceView stage null"))?;

            self.stage = Some((width, height, tex.clone(), srv.clone()));
            Ok((tex, srv))
        }
    }

    pub fn clear_stage(&mut self) {
        self.stage = None;
    }

    pub fn render_srv_to_backbuffer(
        &self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        srv: &ID3D11ShaderResourceView,
        backbuffer: &ID3D11Texture2D,
        width: u32,
        height: u32,
        custom: &WallpaperCustomization,
    ) -> Result<()> {
        self.render_srv_to_backbuffer_with_uv(
            device,
            ctx,
            srv,
            backbuffer,
            width,
            height,
            custom,
            [1.0, 1.0],
            [0.0, 0.0],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_srv_to_backbuffer_with_uv(
        &self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        srv: &ID3D11ShaderResourceView,
        backbuffer: &ID3D11Texture2D,
        width: u32,
        height: u32,
        custom: &WallpaperCustomization,
        uv_scale: [f32; 2],
        uv_offset: [f32; 2],
    ) -> Result<()> {
        unsafe {
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            device.CreateRenderTargetView(backbuffer, None, Some(&mut rtv))?;
            let rtv = rtv.ok_or_else(|| anyhow!("CreateRenderTargetView null"))?;

            let (mouse_x, mouse_y) = if custom.parallax > 0.005 {
                crate::windows_desktop::normalized_cursor_pos()
            } else {
                (0.5, 0.5)
            };
            let audio_level = if custom.audio_reactive > 0.005 {
                crate::audio_reactive::ensure_started();
                crate::audio_reactive::current_audio_level() * custom.audio_reactive.clamp(0.0, 1.0)
            } else {
                0.0
            };

            let cb = GradeCBuffer {
                brightness: custom.brightness.clamp(0.1, 2.5),
                contrast: custom.contrast.clamp(0.1, 2.5),
                saturation: custom.saturation.clamp(0.0, 2.5),
                hue_rad: (custom.hue_deg as f32).clamp(-180.0, 180.0).to_radians(),
                blur_px: (custom.blur_px as f32).clamp(0.0, 24.0),
                inv_w: 1.0 / (width.max(1) as f32),
                inv_h: 1.0 / (height.max(1) as f32),
                vignette: custom.vignette.clamp(0.0, 1.0),
                parallax: custom.parallax.clamp(0.0, 1.0),
                mouse_x,
                mouse_y,
                audio_level,
                uv_scale_x: uv_scale[0],
                uv_scale_y: uv_scale[1],
                uv_offset_x: uv_offset[0],
                uv_offset_y: uv_offset[1],
            };
            ctx.UpdateSubresource(
                &self.cbuffer,
                0,
                None,
                &cb as *const GradeCBuffer as *const c_void,
                0,
                0,
            );

            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width.max(1) as f32,
                Height: height.max(1) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };

            // Bind only the states we need instead of ClearState() to avoid
            // flushing the entire D3D11 pipeline on Intel UHD every frame
            ctx.RSSetState(&self.rasterizer);
            ctx.OMSetRenderTargets(Some(&[Some(rtv)]), None);
            ctx.RSSetViewports(Some(&[vp]));
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            ctx.Draw(3, 0);

            // Unbind SRV & RTV so MediaFoundation / SwapChain can safely reuse textures next frame
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(Some(&[None]), None);
        }
        Ok(())
    }
}
