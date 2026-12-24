//! Draws the deck with Direct3D 11.
//!
//! Each card, dot and title is one quad, and the shaders in `deck.hlsl` find the
//! shape inside it. The numbers of one kind go to the GPU together.

mod gpu;
mod screen;
#[cfg(test)]
mod tests;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::core::{Result, s};

use super::{CardView, DotView, Frame, Picture, TitleView};
use gpu::{Code, Gpu, made};
use screen::Screen;

/// How far the shadow and the green halo reach, in pixels at 96 DPI. The shaders
/// know the same shapes.
const SHADOW_REACH: f32 = 74.0;
const HALO_REACH: f32 = 47.0;

/// One input of a shader, four numbers.
type Row = [f32; 4];

pub struct Renderer {
    gpu: Gpu,
    screen: Screen,
    shapes: Shapes,
    windows: Vec<Textures>,
}

/// The textures of one window. A missing one is drawn as nothing.
#[derive(Default)]
struct Textures {
    picture: Option<Texture>,
    icon: Option<Texture>,
    title: Option<Texture>,
}

struct Texture {
    view: ID3D11ShaderResourceView,
    size: (f32, f32),
}

/// The shaders, and the buffers for their numbers.
struct Shapes {
    backdrop: Program,
    dot: Program,
    card: Program,
    title: Program,
    overlay: ID3D11Buffer,
    dots: Rows<2>,
    cards: Rows<6>,
    titles: Rows<2>,
}

struct Program {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    /// The backdrop has no numbers of its own.
    layout: Option<ID3D11InputLayout>,
}

/// A buffer with `N` rows for each quad.
#[derive(Default)]
struct Rows<const N: usize> {
    buffer: Option<ID3D11Buffer>,
    room: usize,
}

impl Renderer {
    /// Makes the GPU parts and connects them to `window` with DirectComposition.
    /// Without a window it draws only into memory, for `read`.
    pub fn new(window: Option<HWND>, size: (u32, u32)) -> Result<Self> {
        // Making the device takes about as long as compiling the shaders.
        let (gpu, shaders) = std::thread::scope(|scope| {
            let shaders = scope.spawn(gpu::shaders);
            (Gpu::new(), gpu::finish(shaders))
        });
        Self::with_gpu(gpu?, shaders?, window, size)
    }

    fn with_gpu(
        gpu: Gpu,
        shaders: &gpu::Shaders,
        window: Option<HWND>,
        size: (u32, u32),
    ) -> Result<Self> {
        Ok(Self {
            shapes: Shapes::new(&gpu, shaders)?,
            screen: Screen::new(&gpu, window, size)?,
            windows: Vec::new(),
            gpu,
        })
    }

    /// Changes the size of the overlay, for another monitor.
    pub fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        self.screen.resize(&self.gpu, size)
    }

    /// Forgets all windows and makes room for `count` new ones.
    pub fn clear(&mut self, count: usize) {
        self.windows.clear();
        self.windows.resize_with(count, Textures::default);
        // Direct3D frees a texture only when no shader holds it.
        unsafe {
            self.gpu
                .context
                .PSSetShaderResources(0, Some(&[None, None]));
        }
        self.gpu.trim();
    }

    pub fn set_picture(&mut self, index: usize, picture: &Picture) -> Result<()> {
        self.set(index, picture, |window| &mut window.picture)
    }

    pub fn set_icon(&mut self, index: usize, icon: &Picture) -> Result<()> {
        self.set(index, icon, |window| &mut window.icon)
    }

    pub fn set_title(&mut self, index: usize, title: &Picture) -> Result<()> {
        self.set(index, title, |window| &mut window.title)
    }

    fn set(
        &mut self,
        index: usize,
        picture: &Picture,
        part: impl Fn(&mut Textures) -> &mut Option<Texture>,
    ) -> Result<()> {
        if let Some(window) = self.windows.get_mut(index)
            && is_whole(picture)
        {
            *part(window) = Some(Texture::new(&self.gpu, picture)?);
        }
        Ok(())
    }

    /// Waits until the GPU can take the next frame. Call it before `Scene::step`,
    /// so the frame shows the newest movement.
    pub fn wait(&self) {
        self.screen.wait();
    }

    /// Draws a frame and shows it at the next refresh of the screen. `scale` is 1
    /// at 96 DPI. After an error the device may be lost, and only a new renderer
    /// helps.
    pub fn draw(&mut self, frame: &Frame, scale: f32) -> Result<()> {
        let view = self.screen.view(&self.gpu)?;
        let (width, height) = self.screen.size();
        let size = (width as f32, height as f32);
        let Self {
            gpu,
            shapes,
            windows,
            ..
        } = self;
        let context = &gpu.context;

        // Titles without a picture have no size, so they are left out first.
        let titles: Vec<_> = frame
            .titles
            .iter()
            .filter_map(|title| Some((title, windows.get(title.index)?.title.as_ref()?)))
            .collect();
        shapes.dots.fill(gpu, frame.dots.iter().map(dot_rows))?;
        let cards = frame.cards.iter().map(|card| {
            let window = windows.get(card.index);
            card_rows(card, window, scale)
        });
        shapes.cards.fill(gpu, cards)?;
        let rows = titles
            .iter()
            .map(|(title, texture)| title_rows(title, texture.size));
        shapes.titles.fill(gpu, rows)?;
        write(
            gpu,
            &shapes.overlay,
            [[size.0, size.1, scale, frame.dim]].into_iter(),
        )?;

        unsafe {
            context.ClearRenderTargetView(&view, &[0.0; 4]);
            // Showing a frame takes the target away, so set it every time.
            context.OMSetRenderTargets(Some(&[Some(view)]), None);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: size.0,
                Height: size.1,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            if frame.dim > 0.0 {
                shapes.backdrop.start(context);
                context.Draw(4, 0);
            }
            if !frame.dots.is_empty() {
                shapes.dot.start(context);
                shapes.dots.start(context);
                context.DrawInstanced(4, frame.dots.len() as u32, 0, 0);
            }
            shapes.card.start(context);
            shapes.cards.start(context);
            for (place, card) in (0..).zip(&frame.cards) {
                let window = windows.get(card.index);
                let view = |part: Option<&Texture>| part.map(|texture| texture.view.clone());
                let picture = view(window.and_then(|w| w.picture.as_ref()));
                let icon = view(window.and_then(|w| w.icon.as_ref()));
                context.PSSetShaderResources(0, Some(&[picture, icon]));
                context.DrawInstanced(4, 1, 0, place);
            }
            shapes.title.start(context);
            shapes.titles.start(context);
            for (place, (_, texture)) in (0..).zip(&titles) {
                context.PSSetShaderResources(0, Some(&[Some(texture.view.clone())]));
                context.DrawInstanced(4, 1, 0, place);
            }
        }
        self.screen.show(&self.gpu)
    }

    /// The last frame, for tests and pictures of the demo.
    pub fn read(&self) -> Result<Picture> {
        self.screen.read(&self.gpu)
    }
}

impl Drop for Renderer {
    /// Direct3D and the driver keep most things for later. The memory must be
    /// free while the app waits for the next slide.
    fn drop(&mut self) {
        unsafe { self.gpu.context.ClearState() };
        self.windows.clear();
        self.gpu.trim();
    }
}

impl Texture {
    /// Copies the pixels and makes the smaller versions for small and turned
    /// cards.
    fn new(gpu: &Gpu, picture: &Picture) -> Result<Self> {
        let description = D3D11_TEXTURE2D_DESC {
            Width: picture.width,
            Height: picture.height,
            // Zero makes every size down to one pixel.
            MipLevels: 0,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
        };
        let (mut texture, mut view) = (None, None);
        unsafe {
            gpu.device
                .CreateTexture2D(&description, None, Some(&mut texture))?;
            let texture = made(texture)?;
            gpu.device
                .CreateShaderResourceView(&texture, None, Some(&mut view))?;
            let view = made(view)?;
            gpu.context.UpdateSubresource(
                &texture,
                0,
                None,
                picture.pixels.as_ptr().cast(),
                picture.width * 4,
                0,
            );
            gpu.context.GenerateMips(&view);
            Ok(Self {
                view,
                size: (picture.width as f32, picture.height as f32),
            })
        }
    }
}

impl Shapes {
    fn new(gpu: &Gpu, shaders: &gpu::Shaders) -> Result<Self> {
        let over = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let blending = D3D11_BLEND_DESC {
            RenderTarget: [over; 8],
            ..Default::default()
        };
        let sides = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            // Leaves out what is behind the viewer.
            DepthClipEnable: true.into(),
            ..Default::default()
        };
        let sampling = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_ANISOTROPIC,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            // Takes a slightly larger version than usual, so text on a small card
            // stays sharp, and a card at its full size is an exact copy.
            MipLODBias: -0.4,
            MaxAnisotropy: 8,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let (mut blend, mut both_sides, mut filtering) = (None, None, None);
        unsafe {
            gpu.device.CreateBlendState(&blending, Some(&mut blend))?;
            gpu.device
                .CreateRasterizerState(&sides, Some(&mut both_sides))?;
            gpu.device
                .CreateSamplerState(&sampling, Some(&mut filtering))?;
        }
        let overlay = buffer(gpu, size_of::<Row>(), D3D11_BIND_CONSTANT_BUFFER)?;
        let shapes = Self {
            backdrop: Program::new(gpu, &shaders.backdrop, 0)?,
            dot: Program::new(gpu, &shaders.dot, 2)?,
            card: Program::new(gpu, &shaders.card, 6)?,
            title: Program::new(gpu, &shaders.title, 2)?,
            dots: Rows::default(),
            cards: Rows::default(),
            titles: Rows::default(),
            overlay,
        };
        // Nothing else uses this context, so these stay set.
        unsafe {
            let context = &gpu.context;
            let overlay = [Some(shapes.overlay.clone())];
            context.OMSetBlendState(&made(blend)?, None, u32::MAX);
            context.RSSetState(&made(both_sides)?);
            context.PSSetSamplers(0, Some(&[filtering]));
            context.VSSetConstantBuffers(0, Some(&overlay));
            context.PSSetConstantBuffers(0, Some(&overlay));
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        }
        Ok(shapes)
    }
}

impl Program {
    /// `rows` is how many inputs the vertex shader has for each quad.
    fn new(gpu: &Gpu, code: &Code, rows: u32) -> Result<Self> {
        let inputs: Vec<_> = (0..rows)
            .map(|row| D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("ROW"),
                SemanticIndex: row,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                AlignedByteOffset: row * size_of::<Row>() as u32,
                InputSlotClass: D3D11_INPUT_PER_INSTANCE_DATA,
                InstanceDataStepRate: 1,
                ..Default::default()
            })
            .collect();
        let (mut vertex, mut pixel, mut layout) = (None, None, None);
        unsafe {
            gpu.device
                .CreateVertexShader(&code.vertex, None, Some(&mut vertex))?;
            gpu.device
                .CreatePixelShader(&code.pixel, None, Some(&mut pixel))?;
            if rows > 0 {
                gpu.device
                    .CreateInputLayout(&inputs, &code.vertex, Some(&mut layout))?;
            }
        }
        Ok(Self {
            vertex: made(vertex)?,
            pixel: made(pixel)?,
            layout,
        })
    }

    fn start(&self, context: &ID3D11DeviceContext) {
        unsafe {
            context.IASetInputLayout(self.layout.as_ref());
            context.VSSetShader(&self.vertex, None);
            context.PSSetShader(&self.pixel, None);
        }
    }
}

impl<const N: usize> Rows<N> {
    /// Replaces the numbers. The buffer grows when there are more quads than
    /// ever before.
    fn fill(&mut self, gpu: &Gpu, quads: impl ExactSizeIterator<Item = [Row; N]>) -> Result<()> {
        let count = quads.len();
        if count > self.room {
            let room = count.next_power_of_two().max(16);
            let size = room * size_of::<[Row; N]>();
            self.buffer = Some(buffer(gpu, size, D3D11_BIND_VERTEX_BUFFER)?);
            self.room = room;
        }
        match &self.buffer {
            Some(buffer) if count > 0 => write(gpu, buffer, quads),
            _ => Ok(()),
        }
    }

    fn start(&self, context: &ID3D11DeviceContext) {
        let stride = size_of::<[Row; N]>() as u32;
        unsafe {
            context.IASetVertexBuffers(0, 1, Some(&self.buffer), Some(&stride), Some(&0));
        }
    }
}

/// A buffer that gets new content in every frame.
fn buffer(gpu: &Gpu, size: usize, purpose: D3D11_BIND_FLAG) -> Result<ID3D11Buffer> {
    let description = D3D11_BUFFER_DESC {
        ByteWidth: size as u32,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: purpose.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        ..Default::default()
    };
    let mut buffer = None;
    unsafe {
        gpu.device
            .CreateBuffer(&description, None, Some(&mut buffer))?;
    }
    made(buffer)
}

/// Replaces the content of a buffer, which must have room for all items.
fn write<T>(gpu: &Gpu, buffer: &ID3D11Buffer, items: impl Iterator<Item = T>) -> Result<()> {
    let mut memory = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        gpu.context
            .Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut memory))?;
        for (place, item) in items.enumerate() {
            memory.pData.cast::<T>().add(place).write(item);
        }
        gpu.context.Unmap(buffer, 0);
    }
    Ok(())
}

/// Whether the picture has pixels, and as many as it says.
fn is_whole(picture: &Picture) -> bool {
    let count = u64::from(picture.width) * u64::from(picture.height);
    count > 0 && count == picture.pixels.len() as u64
}

fn dot_rows(dot: &DotView) -> [Row; 2] {
    [
        [dot.x, dot.y, dot.radius, dot.lit],
        [dot.opacity, 0.0, 0.0, 0.0],
    ]
}

fn title_rows(title: &TitleView, (width, height): (f32, f32)) -> [Row; 2] {
    [
        [title.x, title.y, width / 2.0, height / 2.0],
        [title.opacity, 0.0, 0.0, 0.0],
    ]
}

/// The inputs of `card_vs`, in the same order.
fn card_rows(card: &CardView, window: Option<&Textures>, scale: f32) -> [Row; 6] {
    let (width, height) = card.size;
    let numbers = [width, height, card.radius, card.opacity];
    if !(width > 0.0 && height > 0.0 && numbers.iter().all(|n| n.is_finite())) {
        // A quad without a size draws nothing.
        return [[0.0; 4]; 6];
    }
    let half = (width / 2.0, height / 2.0);
    let radius = card.radius.clamp(0.0, half.0.min(half.1));
    // The scene may make a card small with its size or with its matrix. Lines and
    // shadows look the same in both cases.
    let (across, down) = stretch(&card.matrix, (0.0, 0.0));
    let unit = scale / across.max(down).max(0.001);

    // The quad has room for what lies around the card, and for a smooth edge on
    // the side of a turned card that is far away.
    let around = if card.glow > 0.0 { HALO_REACH } else { 0.0 };
    let around = around.max(if card.shadow > 0.0 { SHADOW_REACH } else { 0.0 }) * unit;
    let corners = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)];
    let smallest = corners
        .map(|(x, y)| stretch(&card.matrix, (x * half.0, y * half.1)))
        .into_iter()
        .fold((f32::MAX, f32::MAX), |a, b| (a.0.min(b.0), a.1.min(b.1)));
    let edge = |stretch: f32, half: f32| (2.0 / stretch.max(0.001)).min(half);

    let has_picture = window.is_some_and(|w| w.picture.is_some());
    let icon = window.and_then(|w| w.icon.as_ref());
    let icon = icon.map_or((0.0, 0.0), |icon| icon_size(icon.size, card.size));
    let [x, y, _, middle] = card.matrix;
    [
        [x[0], x[1], x[3], radius],
        [y[0], y[1], y[3], unit],
        [
            middle[0],
            middle[1],
            middle[3],
            if has_picture { card.picture } else { 0.0 },
        ],
        [
            half.0,
            half.1,
            half.0 + around + edge(smallest.0, half.0),
            half.1 + around + edge(smallest.1, half.1),
        ],
        [card.opacity, card.shade, card.shadow, card.glow],
        [icon.0 / 2.0, icon.1 / 2.0, 0.0, 0.0],
    ]
}

/// How many overlay pixels one step to the right and one step down on the card
/// cover, at a point of the card.
fn stretch(matrix: &[[f32; 4]; 4], (x, y): (f32, f32)) -> (f32, f32) {
    let [across, down, _, middle] = matrix;
    let at = |i: usize| x * across[i] + y * down[i] + middle[i];
    let w = at(3);
    let length = |step: &[f32; 4]| {
        let moved = |i: usize| (step[i] * w - at(i) * step[3]) / (w * w);
        moved(0).hypot(moved(1))
    };
    (length(across), length(down))
}

/// An icon keeps its own size on a normal card. It grows up to twice on a large
/// one, where it would look lost, and it never fills a small one.
fn icon_size(icon: (f32, f32), card: (f32, f32)) -> (f32, f32) {
    let room = card.0.min(card.1) / icon.0.max(icon.1);
    let factor = (0.25 * room).clamp(1.0, 2.0).min(0.6 * room);
    (icon.0 * factor, icon.1 * factor)
}
