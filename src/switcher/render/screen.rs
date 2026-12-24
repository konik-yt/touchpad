//! The place where the frames go: the window of the overlay, or only memory.

use std::cell::Cell;
use std::ffi::c_void;

use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{GUID, HRESULT, Interface, Owned, Result, s, w};

use super::gpu::{Gpu, function, load, made};
#[cfg(test)]
use crate::switcher::Picture;

/// A frame of the slowest screens takes 42 ms. After this time something is
/// wrong, and a late frame is better than a deck that hangs.
const LONGEST_WAIT_MS: u32 = 100;

type CreateComposition = unsafe extern "system" fn(
    device: *mut c_void,
    id: *const GUID,
    composition: *mut *mut c_void,
) -> HRESULT;

pub struct Screen {
    size: (u32, u32),
    /// Made again after a change of the size.
    view: Option<ID3D11RenderTargetView>,
    place: Place,
}

enum Place {
    Memory(ID3D11Texture2D),
    Window(Overlay),
}

struct Overlay {
    swap_chain: IDXGISwapChain2,
    /// Windows signals this when it has taken the last frame.
    ready: Owned<HANDLE>,
    /// `ready` is good for one frame. A second wait would last the whole time.
    waited: Cell<bool>,
    /// The content disappears from the window when these are released.
    _connection: (
        IDCompositionTarget,
        IDCompositionVisual,
        IDCompositionDevice,
    ),
}

impl Screen {
    pub fn new(gpu: &Gpu, window: Option<HWND>, size: (u32, u32)) -> Result<Self> {
        let size = at_least_one(size);
        let place = match window {
            Some(window) => Place::Window(Overlay::new(gpu, window, size)?),
            None => Place::Memory(texture(gpu, size, D3D11_USAGE_DEFAULT)?),
        };
        Ok(Self {
            size,
            view: None,
            place,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn resize(&mut self, gpu: &Gpu, size: (u32, u32)) -> Result<()> {
        let size = at_least_one(size);
        if size == self.size {
            return Ok(());
        }
        // The buffers can only change when nothing uses them.
        self.view = None;
        unsafe {
            gpu.context.OMSetRenderTargets(None, None);
            gpu.context.Flush();
        }
        match &mut self.place {
            Place::Memory(memory) => *memory = texture(gpu, size, D3D11_USAGE_DEFAULT)?,
            Place::Window(overlay) => unsafe {
                overlay.swap_chain.ResizeBuffers(
                    0,
                    size.0,
                    size.1,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                )?;
            },
        }
        self.size = size;
        Ok(())
    }

    /// Where the next frame is drawn.
    pub fn view(&mut self, gpu: &Gpu) -> Result<ID3D11RenderTargetView> {
        if let Some(view) = &self.view {
            return Ok(view.clone());
        }
        let mut view = None;
        unsafe {
            let buffer = match &self.place {
                Place::Memory(memory) => memory.clone(),
                Place::Window(overlay) => overlay.swap_chain.GetBuffer(0)?,
            };
            gpu.device
                .CreateRenderTargetView(&buffer, None, Some(&mut view))?;
        }
        self.view = view;
        made(self.view.clone())
    }

    pub fn wait(&self) {
        if let Place::Window(overlay) = &self.place
            && !overlay.waited.replace(true)
        {
            unsafe { WaitForSingleObject(*overlay.ready, LONGEST_WAIT_MS) };
        }
    }

    pub fn show(&self, gpu: &Gpu) -> Result<()> {
        match &self.place {
            // Without a window, nothing else tells that the device is lost.
            Place::Memory(_) => unsafe { gpu.device.GetDeviceRemovedReason() },
            Place::Window(overlay) => {
                overlay.waited.set(false);
                unsafe { overlay.swap_chain.Present(1, DXGI_PRESENT::default()) }.ok()
            }
        }
    }

    /// Copies the last frame that was shown.
    #[cfg(test)]
    pub fn read(&self, gpu: &Gpu) -> Result<Picture> {
        let (width, height) = self.size;
        let frame = match &self.place {
            Place::Memory(memory) => memory.clone(),
            // Showing a frame puts its buffer behind the other one, and its
            // pixels stay there until then.
            Place::Window(overlay) => unsafe { overlay.swap_chain.GetBuffer(BUFFERS - 1)? },
        };
        let copy = texture(gpu, self.size, D3D11_USAGE_STAGING)?;
        let mut pixels = Vec::with_capacity(width as usize * height as usize);
        unsafe {
            gpu.context.CopyResource(&copy, &frame);
            let mut memory = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context
                .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut memory))?;
            for row in 0..height as usize {
                let start = memory.pData.byte_add(row * memory.RowPitch as usize);
                pixels.extend_from_slice(std::slice::from_raw_parts(start.cast(), width as usize));
            }
            gpu.context.Unmap(&copy, 0);
        }
        Ok(Picture {
            width,
            height,
            pixels,
        })
    }
}

/// One frame is on the screen while the GPU draws the next.
const BUFFERS: u32 = 2;

impl Overlay {
    fn new(gpu: &Gpu, window: HWND, (width, height): (u32, u32)) -> Result<Self> {
        let description = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: BUFFERS,
            Scaling: DXGI_SCALING_STRETCH,
            // Unlike the discarding kind, this keeps the last frame for `read`.
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            ..Default::default()
        };
        unsafe {
            let device: IDXGIDevice = gpu.device.cast()?;
            let factory: IDXGIFactory2 = device.GetAdapter()?.GetParent()?;
            let swap_chain: IDXGISwapChain2 = factory
                .CreateSwapChainForComposition(&gpu.device, &description, None)?
                .cast()?;
            swap_chain.SetMaximumFrameLatency(1)?;
            let ready = Owned::new(swap_chain.GetFrameLatencyWaitableObject());

            let composition = composition(&device)?;
            let target = composition.CreateTargetForHwnd(window, true)?;
            let visual = composition.CreateVisual()?;
            visual.SetContent(&swap_chain)?;
            target.SetRoot(&visual)?;
            composition.Commit()?;
            Ok(Self {
                swap_chain,
                ready,
                waited: Cell::new(false),
                _connection: (target, visual, composition),
            })
        }
    }
}

fn composition(device: &IDXGIDevice) -> Result<IDCompositionDevice> {
    unsafe {
        let library = load(w!("dcomp.dll"))?;
        let create: CreateComposition =
            std::mem::transmute(function(library, s!("DCompositionCreateDevice"))?);
        let mut composition = None::<IDCompositionDevice>;
        create(
            device.as_raw(),
            &IDCompositionDevice::IID,
            (&raw mut composition).cast(),
        )
        .ok()?;
        made(composition)
    }
}

fn at_least_one((width, height): (u32, u32)) -> (u32, u32) {
    (width.max(1), height.max(1))
}

/// Memory for one frame, to draw into or to read from.
fn texture(gpu: &Gpu, (width, height): (u32, u32), usage: D3D11_USAGE) -> Result<ID3D11Texture2D> {
    let (bind, access) = if usage == D3D11_USAGE_STAGING {
        (0, D3D11_CPU_ACCESS_READ.0)
    } else {
        (D3D11_BIND_RENDER_TARGET.0, 0)
    };
    let description = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind as u32,
        CPUAccessFlags: access as u32,
        MiscFlags: 0,
    };
    let mut texture = None;
    unsafe {
        gpu.device
            .CreateTexture2D(&description, None, Some(&mut texture))?
    };
    made(texture)
}
