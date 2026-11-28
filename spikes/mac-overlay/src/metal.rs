// SPDX-License-Identifier: GPL-3.0-or-later
//! One `CAMetalLayer` per display: instanced quads, with the glyphs in an
//! atlas. Every show and every hide draws a whole frame.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::mpsc::Sender;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlendFactor, MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue,
    MTLCreateSystemDefaultDevice, MTLDevice, MTLDrawable, MTLLibrary, MTLLoadAction, MTLOrigin,
    MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLResourceOptions, MTLSize,
    MTLStoreAction, MTLTexture, MTLTextureDescriptor,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

use crate::hints::{COLORS, GLYPH_H, GLYPH_W, Glyph, HINT_H, Hint, MARKER, PAD};

const SHADER: &str = r"
#include <metal_stdlib>
using namespace metal;

struct Quad { float4 rect; float4 color; float4 uv; float4 kind; };
struct Out { float4 position [[position]]; float2 at; float2 size; float4 color; float2 uv; float kind; };

vertex Out quad_vertex(uint v [[vertex_id]], uint i [[instance_id]],
                       const device Quad *quads [[buffer(0)]],
                       constant float2 &view [[buffer(1)]]) {
    float2 c = float2(v & 1, v >> 1);
    Quad q = quads[i];
    float2 p = q.rect.xy + c * q.rect.zw;
    Out o;
    o.position = float4(p.x / view.x * 2 - 1, 1 - p.y / view.y * 2, 0, 1);
    o.at = c * q.rect.zw;
    o.size = q.rect.zw;
    o.color = q.color;
    o.uv = q.uv.xy + c * q.uv.zw;
    o.kind = q.kind.x;
    return o;
}

fragment float4 quad_fragment(Out in [[stage_in]], texture2d<float> atlas [[texture(0)]]) {
    if (in.kind > 1.5) {
        constexpr sampler s(filter::linear);
        return in.color * atlas.sample(s, in.uv).r;
    }
    if (in.kind > 0.5) {
        float2 d = abs(in.at - in.size / 2) - in.size / 2 + 4;
        float out = length(max(d, 0)) - 4;
        return in.color * saturate(0.5 - out * 2);
    }
    return in.color;
}
";

#[repr(C)]
#[derive(Clone, Copy)]
struct Quad {
    rect: [f32; 4],
    color: [f32; 4],
    uv: [f32; 4],
    kind: [f32; 4],
}

/// How many frames may be in flight; each has its own quads.
const FRAMES: usize = 3;

pub struct Metal {
    layer: Retained<CAMetalLayer>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    atlas: Retained<ProtocolObject<dyn MTLTexture>>,
    buffers: Vec<Retained<ProtocolObject<dyn MTLBuffer>>>,
    frame: usize,
    most: usize,
    view: [f32; 2],
    /// Where presented times go: display, trigger, time in ns.
    presented: Sender<(usize, u64, u64)>,
    display: usize,
}

impl Metal {
    pub fn new(
        display: usize,
        (w, h): (f64, f64),
        scale: f64,
        most: usize,
        glyphs: &[Glyph],
        presented: Sender<(usize, u64, u64)>,
        unsynced: bool,
    ) -> Result<Self, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("no Metal device")?;
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setFramebufferOnly(true);
        layer.setOpaque(false);
        layer.setDisplaySyncEnabled(!unsynced);
        layer.setContentsScale(scale);
        layer.setDrawableSize(CGSize {
            width: w * scale,
            height: h * scale,
        });
        // SAFETY: a constant of the framework's.
        let srgb = unsafe { kCGColorSpaceSRGB };
        layer.setColorspace(CGColorSpace::with_name(Some(srgb)).as_deref());

        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER), None)
            .map_err(|e| format!("shader: {}", e.localizedDescription()))?;
        let function = |name: &str| {
            library
                .newFunctionWithName(&NSString::from_str(name))
                .ok_or(format!("no {name}"))
        };
        let descriptor = MTLRenderPipelineDescriptor::new();
        let (vertex, fragment) = (function("quad_vertex")?, function("quad_fragment")?);
        descriptor.setVertexFunction(Some(&vertex));
        descriptor.setFragmentFunction(Some(&fragment));
        // SAFETY: attachment 0 always exists.
        let target = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
        target.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        // Premultiplied colours over what's there.
        target.setBlendingEnabled(true);
        target.setSourceRGBBlendFactor(MTLBlendFactor::One);
        target.setSourceAlphaBlendFactor(MTLBlendFactor::One);
        target.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        target.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        let pipeline = device
            .newRenderPipelineStateWithDescriptor_error(&descriptor)
            .map_err(|e| format!("pipeline: {}", e.localizedDescription()))?;

        // Two quads of glyphs per hint at most, one behind them, the marker.
        let quads = (most * 3 + 1) * size_of::<Quad>();
        let buffers = (0..FRAMES)
            .map(|_| {
                device
                    .newBufferWithLength_options(quads, MTLResourceOptions::StorageModeShared)
                    .ok_or("no buffer")
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            layer,
            queue: device.newCommandQueue().ok_or("no queue")?,
            pipeline,
            atlas: atlas(&device, glyphs)?,
            buffers,
            frame: 0,
            most,
            view: [w as f32, h as f32],
            presented,
            display,
        })
    }

    pub fn layer(&self) -> &CAMetalLayer {
        &self.layer
    }

    pub fn show(&mut self, hints: &[Hint], marker: (f64, f64), color: usize, trigger: u64) {
        let mut quads = Vec::with_capacity(hints.len() * 3 + 1);
        let glyphs = crate::hints::ALPHABET.len() as f32;
        for h in hints.iter().take(self.most) {
            quads.push(Quad {
                rect: [h.x as f32, h.y as f32, h.width() as f32, HINT_H as f32],
                color: [1.0, 0.83, 0.2, 1.0],
                uv: [0.0; 4],
                kind: [1.0, 0.0, 0.0, 0.0],
            });
            for n in 0..h.len {
                quads.push(Quad {
                    rect: [
                        (h.x + PAD + n as f64 * GLYPH_W) as f32,
                        (h.y + 1.0) as f32,
                        GLYPH_W as f32,
                        GLYPH_H as f32,
                    ],
                    color: [0.0, 0.0, 0.0, 1.0],
                    uv: [h.keys[n] as f32 / glyphs, 0.0, 1.0 / glyphs, 1.0],
                    kind: [2.0, 0.0, 0.0, 0.0],
                });
            }
        }
        let c = COLORS[color];
        quads.push(Quad {
            rect: [
                marker.0 as f32,
                marker.1 as f32,
                MARKER as f32,
                MARKER as f32,
            ],
            color: [c[0] as f32, c[1] as f32, c[2] as f32, 1.0],
            uv: [0.0; 4],
            kind: [0.0; 4],
        });
        self.draw(&quads, Some(trigger));
    }

    pub fn hide(&mut self) {
        self.draw(&[], None);
    }

    fn draw(&mut self, quads: &[Quad], trigger: Option<u64>) {
        let Some(drawable) = self.layer.nextDrawable() else {
            return;
        };
        self.frame = (self.frame + 1) % FRAMES;
        let buffer = &self.buffers[self.frame];
        // SAFETY: the buffer has room for `most` hints and the marker, and
        // the GPU finished with this one two frames ago: there are as many
        // drawables as buffers.
        unsafe {
            std::ptr::copy_nonoverlapping(
                quads.as_ptr(),
                buffer.contents().as_ptr().cast::<Quad>(),
                quads.len(),
            );
        }
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: attachment 0 always exists.
        let target = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        target.setTexture(Some(&drawable.texture()));
        target.setLoadAction(MTLLoadAction::Clear);
        target.setStoreAction(MTLStoreAction::Store);
        target.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 0.0,
        });
        let Some(commands) = self.queue.commandBuffer() else {
            return;
        };
        let Some(encoder) = commands.renderCommandEncoderWithDescriptor(&pass) else {
            return;
        };
        if !quads.is_empty() {
            encoder.setRenderPipelineState(&self.pipeline);
            // SAFETY: the bindings match the shader's, the view size is
            // copied during the call, and the buffers outlive the frame.
            unsafe {
                encoder.setVertexBuffer_offset_atIndex(Some(buffer), 0, 0);
                encoder.setVertexBytes_length_atIndex(
                    NonNull::from(&self.view).cast::<c_void>(),
                    size_of_val(&self.view),
                    1,
                );
                encoder.setFragmentTexture_atIndex(Some(&self.atlas), 0);
                encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                    MTLPrimitiveType::TriangleStrip,
                    0,
                    4,
                    quads.len(),
                );
            }
        }
        encoder.endEncoding();
        if let Some(trigger) = trigger {
            let (sender, display) = (self.presented.clone(), self.display);
            let handler = RcBlock::new(move |d: NonNull<ProtocolObject<dyn MTLDrawable>>| {
                // SAFETY: Metal passes the drawable for the length of the call.
                let at = unsafe { d.as_ref() }.presentedTime();
                // 0 means that it was never shown.
                let _ = sender.send((display, trigger, (at * 1e9) as u64));
            });
            // SAFETY: the block copies what it uses, and Metal keeps it.
            unsafe { drawable.addPresentedHandler(RcBlock::as_ptr(&handler)) };
        }
        let presentable: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
        commands.presentDrawable(presentable);
        commands.commit();
    }
}

/// All glyphs side by side.
fn atlas(
    device: &ProtocolObject<dyn MTLDevice>,
    glyphs: &[Glyph],
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, String> {
    let first = glyphs.first().ok_or("no glyphs")?;
    let (w, h) = (first.w, first.h);
    // SAFETY: plain sizes, not mipmapped.
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::R8Unorm,
            w * glyphs.len(),
            h,
            false,
        )
    };
    let texture = device
        .newTextureWithDescriptor(&descriptor)
        .ok_or("no atlas")?;
    for (i, g) in glyphs.iter().enumerate() {
        let region = MTLRegion {
            origin: MTLOrigin {
                x: i * w,
                y: 0,
                z: 0,
            },
            size: MTLSize {
                width: w,
                height: h,
                depth: 1,
            },
        };
        let bytes = NonNull::new(g.coverage.as_ptr().cast_mut().cast::<c_void>());
        let bytes = bytes.ok_or("empty glyph")?;
        // SAFETY: `coverage` has w × h bytes, in rows of w.
        unsafe { texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, w) };
    }
    Ok(texture)
}
