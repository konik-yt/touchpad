//! Draws the switcher with Direct3D 11, in a window that covers the screen.

use std::mem::size_of;

use ::windows::{
    Win32::{
        Foundation::{COLORREF, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN,
                D3D_DRIVER_TYPE_WARP, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
                Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile},
                ID3DBlob,
            },
            Direct3D11::*,
            DirectComposition::{
                DCompositionCreateDevice, IDCompositionDevice, IDCompositionEffectGroup,
                IDCompositionTarget, IDCompositionVisual,
            },
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_SAMPLE_DESC,
                },
                CreateDXGIFactory1, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
                DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter,
                IDXGIAdapter1, IDXGIDevice1, IDXGIDevice3, IDXGIFactory1, IDXGIFactory2,
                IDXGISwapChain1,
            },
            Gdi::HMONITOR,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_TOPMOST,
            LWA_ALPHA, MSG, PM_REMOVE, PeekMessageW, RegisterClassExW, SW_SHOWNOACTIVATE,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowPos,
            ShowWindow, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    core::{Interface, PCSTR, Result, s, w},
};

use crate::live_switcher::motion::{Corners, Matrix, mix_corners, screen_to_card};

const SHADERS: &str = include_str!("card.hlsl");
const STEPS: usize = 16;

/// What `card.hlsl` calls Card.
#[repr(C)]
#[derive(Clone, Copy)]
struct Settings {
    path: [[[f32; 4]; 3]; STEPS + 1],
    area: [f32; 4],
    screen: [f32; 2],
    size: [f32; 2],
    radius: f32,
    alpha: f32,
    plain: f32,
    samples: f32,
    lod: f32,
    edge: f32,
    soft: f32,
    light: f32,
    color: [f32; 4],
}

/// A picture with four bytes for each pixel: blue, green, red and how solid it is.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// A picture on the graphics card, with smaller copies of itself.
pub struct Texture {
    view: ID3D11ShaderResourceView,
    pub width: f32,
    pub height: f32,
}

/// One flat thing to draw, and how it moves.
pub struct Card<'a> {
    pub corners: Corners,
    /// Where it was when the camera's shutter opened.
    pub before: Corners,
    /// In pixels, before it is turned.
    pub size: [f32; 2],
    pub radius: f32,
    pub alpha: f32,
    pub light: f32,
    pub edge: f32,
    /// None shows a plain color.
    pub texture: Option<&'a Texture>,
}

/// The color of a window without a picture, as amounts of light.
const PLAIN: [f32; 4] = [0.1, 0.102, 0.108, 1.0];

/// The parts that take a moment to make, kept while the program runs.
pub struct Painter {
    pub(super) device: ID3D11Device,
    pub(super) context: ID3D11DeviceContext,
    corner: ID3D11VertexShader,
    card: ID3D11PixelShader,
    shadow: ID3D11PixelShader,
    backdrop: ID3D11PixelShader,
    settings: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    blank: Texture,
    /// The graphics card of the screen, if one drives it.
    screen_card: Option<(u32, i32)>,
}

fn compile(entry: PCSTR, target: PCSTR) -> std::result::Result<Vec<u8>, String> {
    let (mut code, mut errors): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
    let bytes = |blob: &ID3DBlob| unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
            .to_vec()
    };
    let done = unsafe {
        D3DCompile(
            SHADERS.as_ptr().cast(),
            SHADERS.len(),
            s!("card.hlsl"),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    match (done, code) {
        (Ok(()), Some(code)) => Ok(bytes(&code)),
        (result, _) => Err(format!(
            "{result:?} {}",
            errors.map_or_else(String::new, |e| String::from_utf8_lossy(&bytes(&e))
                .into_owned())
        )),
    }
}

/// Windows fills in `None` whenever a call succeeds.
fn made<T>(value: Option<T>) -> T {
    value.expect("Direct3D made it")
}

/// The graphics card that drives a screen. Drawing on another one copies every
/// frame from card to card, which on a laptop can halve the frame rate or worse.
fn card_of(screen: HMONITOR) -> Option<IDXGIAdapter1> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    (0..)
        .map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok())
        .find(|card| {
            (0..)
                .map_while(|i| unsafe { card.EnumOutputs(i) }.ok())
                .any(|output| unsafe { output.GetDesc() }.is_ok_and(|o| o.Monitor == screen))
        })
}

/// What tells one graphics card from another while Windows runs.
fn name_of(card: &IDXGIAdapter1) -> Option<(u32, i32)> {
    let card = unsafe { card.GetDesc1() }.ok()?.AdapterLuid;
    Some((card.LowPart, card.HighPart))
}

fn create_device(card: Option<&IDXGIAdapter1>) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let start = |card: Option<&IDXGIAdapter1>, kind: D3D_DRIVER_TYPE| -> Result<_> {
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                card.and_then(|card| card.cast::<IDXGIAdapter>().ok())
                    .as_ref(),
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        Ok((made(device), made(context)))
    };
    match card {
        // A card that was chosen has no driver type of its own.
        Some(card) => start(Some(card), D3D_DRIVER_TYPE_UNKNOWN)
            .or_else(|_| start(None, D3D_DRIVER_TYPE_HARDWARE)),
        None => start(None, D3D_DRIVER_TYPE_HARDWARE),
    }
    .or_else(|_| start(None, D3D_DRIVER_TYPE_WARP))
}

impl Painter {
    /// Whether this painter draws on the graphics card of `screen`.
    pub fn suits(&self, screen: HMONITOR) -> bool {
        self.screen_card == card_of(screen).as_ref().and_then(name_of)
    }

    /// A painter for the screen `screen`.
    pub fn new(screen: HMONITOR) -> std::result::Result<Self, String> {
        let text = |e: ::windows::core::Error| e.to_string();
        let card_of_screen = card_of(screen);
        let (device, context) = create_device(card_of_screen.as_ref()).map_err(text)?;
        let vertex = compile(s!("corner"), s!("vs_5_0"))?;
        let pixel = |entry| -> std::result::Result<_, String> {
            let mut shader = None;
            unsafe {
                device.CreatePixelShader(&compile(entry, s!("ps_5_0"))?, None, Some(&mut shader))
            }
            .map_err(text)?;
            Ok(made(shader))
        };
        let (card, shadow, backdrop) = (
            pixel(s!("card"))?,
            pixel(s!("shadow"))?,
            pixel(s!("backdrop"))?,
        );
        let (mut corner, mut settings, mut sampler, mut blend) = (None, None, None, None);
        unsafe {
            device
                .CreateVertexShader(&vertex, None, Some(&mut corner))
                .map_err(text)?;
            let buffer = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Settings>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            device
                .CreateBuffer(&buffer, None, Some(&mut settings))
                .map_err(text)?;
            let clamp = D3D11_TEXTURE_ADDRESS_CLAMP;
            let look = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: clamp,
                AddressV: clamp,
                AddressW: clamp,
                MaxLOD: f32::MAX,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                ..Default::default()
            };
            device
                .CreateSamplerState(&look, Some(&mut sampler))
                .map_err(text)?;
            let mut over = D3D11_BLEND_DESC::default();
            over.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            device
                .CreateBlendState(&over, Some(&mut blend))
                .map_err(text)?;
        }
        let white = Picture {
            width: 1,
            height: 1,
            pixels: vec![255; 4],
        };
        let blank =
            upload(&device, &context, white.width, white.height, &white.pixels).map_err(text)?;
        Ok(Self {
            screen_card: card_of_screen.as_ref().and_then(name_of),
            device,
            context,
            corner: made(corner),
            card,
            shadow,
            backdrop,
            settings: made(settings),
            sampler: made(sampler),
            blend: made(blend),
            blank,
        })
    }

    pub fn upload(&self, picture: &Picture) -> Result<Texture> {
        upload(
            &self.device,
            &self.context,
            picture.width,
            picture.height,
            &picture.pixels,
        )
    }

    /// Keep the original pixels for the expansion. Refresh a matching texture
    /// in place so that opening the row again doesn't allocate a second copy.
    pub(super) fn photo(&self, photo: &Picture, picture: &mut Option<Texture>) -> Result<()> {
        if let Some(full) = picture.as_ref()
            && full.width == photo.width as f32
            && full.height == photo.height as f32
        {
            return update(&self.context, full, &photo.pixels);
        }
        *picture = Some(self.upload(photo)?);
        Ok(())
    }

    /// Upload the screen directly from its GDI bitmap, then copy the foreground
    /// window on the GPU. Neither needs a second full-sized bitmap in RAM.
    pub(super) fn screen(
        &self,
        area: RECT,
        pixels: &[u8],
        front: Option<RECT>,
    ) -> Result<(Texture, Option<Texture>)> {
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        let behind = upload(
            &self.device,
            &self.context,
            width as u32,
            height as u32,
            pixels,
        )?;
        let Some([left, top, right, bottom]) = front.and_then(|front| part_of(area, front)) else {
            return Ok((behind, None));
        };
        let bounds = D3D11_BOX {
            left,
            top,
            right,
            bottom,
            back: 1,
            ..Default::default()
        };
        let first = texture(&self.device, right - left, bottom - top)?;
        unsafe {
            self.context.CopySubresourceRegion(
                &first.view.GetResource()?,
                0,
                0,
                0,
                0,
                &behind.view.GetResource()?,
                0,
                Some(&bounds),
            );
            self.context.GenerateMips(&first.view);
        }
        Ok((behind, Some(first)))
    }

    fn quad(
        &self,
        target: &Target,
        shader: &ID3D11PixelShader,
        texture: &Texture,
        settings: &Settings,
    ) {
        let [left, top, right, bottom] = settings.area;
        if left >= right || top >= bottom {
            return;
        }
        let c = &self.context;
        unsafe {
            let mut memory = D3D11_MAPPED_SUBRESOURCE::default();
            if c.Map(
                &self.settings,
                0,
                D3D11_MAP_WRITE_DISCARD,
                0,
                Some(&mut memory),
            )
            .is_err()
            {
                return; // the graphics card is gone, which `present` reports
            }
            memory.pData.cast::<Settings>().write(*settings);
            c.Unmap(&self.settings, 0);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            c.VSSetShader(&self.corner, None);
            c.PSSetShader(shader, None);
            let buffer = [Some(self.settings.clone())];
            c.VSSetConstantBuffers(0, Some(&buffer));
            c.PSSetConstantBuffers(0, Some(&buffer));
            c.PSSetShaderResources(0, Some(&[Some(texture.view.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.OMSetBlendState(&self.blend, None, u32::MAX);
            c.OMSetRenderTargets(Some(&[Some(target.view.clone())]), None);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: target.size[0],
                Height: target.size[1],
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            c.Draw(4, 0);
        }
    }

    /// Draws the screen as it was, blurred and darkened. 0 leaves it as it was, 1 is all the way.
    /// A hidden screen is drawn black.
    pub fn backdrop(&self, target: &Target, screen: &Texture, amount: f32, hidden: bool) {
        // The same blur on every screen size.
        let most = (target.size[1] / 1080.0).log2() + 4.9;
        let settings = Settings {
            area: [0.0, 0.0, target.size[0], target.size[1]],
            lod: amount * most,
            light: if hidden { 0.0 } else { 1.0 - 0.68 * amount },
            plain: amount,
            ..blank(target)
        };
        self.quad(target, &self.backdrop, screen, &settings);
    }

    pub fn shadow(&self, target: &Target, card: &Card, soft: f32) {
        let drop = |c: Corners| c.map(|[x, y]| [x, y + soft * 0.28]);
        let (before, corners) = (drop(card.before), drop(card.corners));
        if let Some(path) = path(before, corners) {
            let settings = Settings {
                path,
                area: area(&[before, corners], soft + 2.0, target),
                size: card.size,
                radius: card.radius,
                alpha: card.alpha * 0.5,
                soft,
                ..blank(target)
            };
            self.quad(target, &self.shadow, &self.blank, &settings);
        }
    }

    pub fn card(&self, target: &Target, card: &Card) {
        let Some(path) = path(card.before, card.corners) else {
            return;
        };
        if card.alpha <= 0.002 {
            return;
        }
        let texture = card.texture.unwrap_or(&self.blank);
        let moved = (0..4)
            .map(|i| {
                let ([ax, ay], [bx, by]) = (card.before[i], card.corners[i]);
                (ax - bx).hypot(ay - by)
            })
            .fold(0.0, f32::max);
        let samples = (moved / 2.5).ceil().clamp(1.0, STEPS as f32);
        // The smaller copy that fits: about one of its pixels for each pixel on the screen,
        // or for each step of the blur, as the blur hides the difference.
        let height = (card.corners[3][1] - card.corners[0][1])
            .abs()
            .max((card.corners[2][1] - card.corners[1][1]).abs());
        let shrink = texture.height / height.max(1.0);
        // At rest and during the final zoom, favor the sharper of the two
        // adjacent mip levels. Keep the wider filter for fast sideways motion.
        let step = (moved / samples * 0.5).max(1.0);
        let detail = if samples == 1.0 { 0.5 } else { 0.0 };
        let settings = Settings {
            path,
            area: area(&[card.before, card.corners], 2.0, target),
            size: card.size,
            radius: card.radius,
            alpha: card.alpha,
            plain: if card.texture.is_some() { 0.0 } else { 1.0 },
            samples,
            lod: ((shrink * step).log2() - detail).max(0.0),
            edge: card.edge,
            light: card.light,
            ..blank(target)
        };
        self.quad(target, &self.card, texture, &settings);
    }
}

/// The left, top, right and bottom of the part of a screen that a window covers,
/// in the screen's pixels. `None` if it covers none.
fn part_of(area: RECT, window: RECT) -> Option<[u32; 4]> {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    let left = (window.left - area.left).max(0) as u32;
    let top = (window.top - area.top).max(0) as u32;
    let right = (window.right - area.left).clamp(0, width) as u32;
    let bottom = (window.bottom - area.top).clamp(0, height) as u32;
    (right > left && bottom > top).then_some([left, top, right, bottom])
}

fn upload(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    width: u32,
    height: u32,
    pixels: &[u8],
) -> Result<Texture> {
    let texture = texture(device, width, height)?;
    update(context, &texture, pixels)?;
    Ok(texture)
}

fn update(context: &ID3D11DeviceContext, texture: &Texture, pixels: &[u8]) -> Result<()> {
    let (width, height) = (texture.width as u32, texture.height as u32);
    assert_eq!(pixels.len(), width as usize * height as usize * 4);
    unsafe {
        context.UpdateSubresource(
            &texture.view.GetResource()?,
            0,
            None,
            pixels.as_ptr().cast(),
            width * 4,
            0,
        );
        context.GenerateMips(&texture.view);
    }
    Ok(())
}

fn texture(device: &ID3D11Device, width: u32, height: u32) -> Result<Texture> {
    let shape = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 0, // all of them
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
        ..Default::default()
    };
    let (mut texture, mut view) = (None, None);
    unsafe {
        device.CreateTexture2D(&shape, None, Some(&mut texture))?;
        let texture: ID3D11Texture2D = made(texture);
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
        Ok(Texture {
            view: made(view),
            width: width as f32,
            height: height as f32,
        })
    }
}

impl Painter {
    /// Drop the last frame's bindings and let the driver release its scratch buffers.
    pub(super) fn idle(&self) {
        unsafe {
            self.context.ClearState();
            self.context.Flush();
            if let Ok(device) = self.device.cast::<IDXGIDevice3>() {
                device.Trim();
            }
        }
    }

    /// Copy the frame before returning its surface to the capture pool. The same
    /// texture can then be drawn with motion blur and kept as the last preview.
    pub(super) fn copy_frame(
        &self,
        source: &ID3D11Texture2D,
        width: u32,
        height: u32,
        picture: &mut Option<Texture>,
    ) -> Result<()> {
        if !picture
            .as_ref()
            .is_some_and(|p| p.width == width as f32 && p.height == height as f32)
        {
            *picture = Some(texture(&self.device, width, height)?);
        }
        let view = &picture.as_ref().unwrap().view;
        let bounds = D3D11_BOX {
            right: width,
            bottom: height,
            back: 1,
            ..Default::default()
        };
        unsafe {
            self.context.PSSetShaderResources(0, Some(&[None]));
            self.context.CopySubresourceRegion(
                &view.GetResource()?,
                0,
                0,
                0,
                0,
                source,
                0,
                Some(&bounds),
            );
            self.context.GenerateMips(view);
        }
        Ok(())
    }
}

fn blank(target: &Target) -> Settings {
    Settings {
        path: [[[0.0; 4]; 3]; STEPS + 1],
        area: [0.0; 4],
        screen: target.size,
        size: [1.0; 2],
        radius: 0.0,
        alpha: 1.0,
        plain: 0.0,
        samples: 1.0,
        lod: 0.0,
        edge: 0.0,
        soft: 1.0,
        light: 1.0,
        color: PLAIN,
    }
}

fn path(before: Corners, now: Corners) -> Option<[[[f32; 4]; 3]; STEPS + 1]> {
    let row = |[a, b, c]: [f32; 3]| [a, b, c, 0.0];
    let mut path = [[[0.0; 4]; 3]; STEPS + 1];
    for (i, step) in path.iter_mut().enumerate() {
        let m: Matrix = screen_to_card(&mix_corners(before, now, i as f32 / STEPS as f32))?;
        *step = m.map(row);
    }
    Some(path)
}

/// The part of the screen that all corners are in, and `more` around it.
fn area(all: &[Corners], more: f32, target: &Target) -> [f32; 4] {
    let points = || all.iter().flatten();
    let least = |i: usize| points().map(|p| p[i]).fold(f32::MAX, f32::min) - more;
    let most = |i: usize| points().map(|p| p[i]).fold(f32::MIN, f32::max) + more;
    [
        least(0).max(0.0),
        least(1).max(0.0),
        most(0).min(target.size[0]),
        most(1).min(target.size[1]),
    ]
}

/// Lets the whole picture become see-through, so that it can fade into the real windows.
struct Fader {
    device: IDCompositionDevice,
    effect: IDCompositionEffectGroup,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

/// The window that covers one screen.
pub struct Target {
    window: HWND,
    chain: IDXGISwapChain1,
    view: ID3D11RenderTargetView,
    fader: Fader,
    pub size: [f32; 2],
    shown: bool,
}

unsafe extern "system" fn respond(
    window: HWND,
    message: u32,
    wide: WPARAM,
    long: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(window, message, wide, long) }
}

impl Target {
    /// Makes the window. It shows with the first picture.
    pub fn new(painter: &Painter, area: RECT) -> Result<Self> {
        unsafe {
            let program = GetModuleHandleW(None)?.into();
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(respond),
                hInstance: program,
                lpszClassName: w!("TouchpadLiveSwitcher"),
                ..Default::default()
            };
            RegisterClassExW(&class); // fails harmlessly the second time
            // Never takes focus or clicks, and stays out of Alt+Tab.
            let window = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOREDIRECTIONBITMAP,
                class.lpszClassName,
                w!("touchpad switcher"),
                WS_POPUP,
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
                None,
                None,
                Some(program),
                None,
            )?;
            // A window that passes clicks on is layered, and a layered window
            // shows only after its opacity is set.
            SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA)
                .and_then(|()| Self::fill(painter, window, area))
                .inspect_err(|_| {
                    let _ = DestroyWindow(window);
                })
        }
    }

    unsafe fn fill(painter: &Painter, window: HWND, area: RECT) -> Result<Self> {
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        unsafe {
            let dxgi: IDXGIDevice1 = painter.device.cast()?;
            dxgi.SetMaximumFrameLatency(1)?; // less delay between the stick and the screen
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let shape = DXGI_SWAP_CHAIN_DESC1 {
                Width: width as u32,
                Height: height as u32,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            // Drawn through DirectComposition, which can fade the whole switcher.
            let device: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let chain = factory.CreateSwapChainForComposition(&painter.device, &shape, None)?;
            let target = device.CreateTargetForHwnd(window, true)?;
            let visual = device.CreateVisual()?;
            let effect = device.CreateEffectGroup()?;
            visual.SetContent(&chain)?;
            visual.SetEffect(&effect)?;
            target.SetRoot(&visual)?;
            device.Commit()?;
            let fader = Fader {
                device,
                effect,
                _target: target,
                _visual: visual,
            };
            let back: ID3D11Texture2D = chain.GetBuffer(0)?;
            // Colors are blended as amounts of light and stored the way screens want them.
            let light = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: DXGI_FORMAT(DXGI_FORMAT_B8G8R8A8_UNORM_SRGB.0),
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            let mut view = None;
            painter
                .device
                .CreateRenderTargetView(&back, Some(&light), Some(&mut view))?;
            Ok(Self {
                window,
                chain,
                view: made(view),
                fader,
                size: [width as f32, height as f32],
                shown: false,
            })
        }
    }

    /// 1 is solid, 0 is gone.
    pub fn fade(&self, solid: f32) {
        // Worst case, the switcher disappears at once instead of fading.
        unsafe {
            let _ = self.fader.effect.SetOpacity2(solid);
            let _ = self.fader.device.Commit();
        }
    }

    /// Shows what was drawn, and waits for the screen's next refresh.
    pub fn present(&mut self) -> Result<()> {
        unsafe { self.chain.Present(1, DXGI_PRESENT(0)) }.ok()?;
        if !self.shown {
            self.shown = true;
            unsafe {
                let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
                let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                let _ = SetWindowPos(self.window, Some(HWND_TOPMOST), 0, 0, 0, 0, keep);
            }
        }
        Ok(())
    }

    /// Answers Windows, which else counts the window as hung.
    pub fn pump(&self) {
        let mut message = MSG::default();
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn a_window_beside_the_screen_covers_no_part_of_it() {
        let screen = rect(2560, -404, 5120, 1196);
        let whole = Some([0, 0, 2560, 1600]);
        assert_eq!(part_of(screen, screen), whole);
        // A window can reach a pixel past the screen and still count as on it.
        assert_eq!(part_of(screen, rect(2559, -405, 5121, 1197)), whole);
        // A window without width or height, a pixel off the screen, is nowhere
        // on it.
        for window in [
            rect(2559, 0, 2559, 100),
            rect(3000, -405, 3100, -405),
            rect(2559, -405, 2559, -405),
        ] {
            assert_eq!(part_of(screen, window), None, "{window:?}");
        }
    }
}
