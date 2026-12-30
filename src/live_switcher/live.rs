//! Live frames for the window that was in front when the switcher opened.

use ::windows::{
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct3D11::{ID3D11Device, ID3D11Multithread, ID3D11Texture2D},
            Dxgi::IDXGIDevice,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
    },
    core::{Interface, Result, factory},
};

use super::draw::{Painter, Texture};

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const BUFFERS: i32 = 2;

pub(crate) struct Frame {
    pub source: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    // The pool can reuse the surface once this frame is released.
    _frame: ::windows::Graphics::Capture::Direct3D11CaptureFrame,
}

pub struct Live {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    device: IDirect3DDevice,
    size: SizeInt32,
}

impl Live {
    pub fn start(graphics: &ID3D11Device, id: isize) -> Result<Option<Self>> {
        if !GraphicsCaptureSession::IsSupported()? {
            return Ok(None);
        }
        let factory = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { factory.CreateForWindow(HWND(id as *mut _))? };
        let size = item.Size()?;
        if size.Width <= 0 || size.Height <= 0 {
            return Ok(None);
        }
        // The pool uses its own worker thread and shares the renderer's device.
        let device: IDirect3DDevice = unsafe {
            let _ = graphics
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true);
            CreateDirect3D11DeviceFromDXGIDevice(&graphics.cast::<IDXGIDevice>()?)?.cast()?
        };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, FORMAT, BUFFERS, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        let live = Self {
            session,
            pool,
            device,
            size,
        };
        let _ = live.session.SetIsCursorCaptureEnabled(false);
        // No yellow border around the window. Older Windows cannot turn it off.
        let _ = live.session.SetIsBorderRequired(false);
        live.session.StartCapture()?;
        Ok(Some(live))
    }

    /// Never wait for the source to draw. A paused video can go a long time between frames.
    pub fn update(&mut self, painter: &Painter, picture: &mut Option<Texture>) -> Result<bool> {
        let Some(frame) = self.frame()? else {
            return Ok(false);
        };
        painter.copy_frame(&frame.source, frame.width, frame.height, picture)?;
        Ok(true)
    }

    pub(crate) fn frame(&mut self) -> Result<Option<Frame>> {
        let Ok(frame) = self.pool.TryGetNextFrame() else {
            return Ok(None);
        };
        let size = frame.ContentSize()?;
        if size.Width <= 0 || size.Height <= 0 {
            return Ok(None);
        }
        if size != self.size {
            drop(frame);
            self.pool.Recreate(&self.device, FORMAT, BUFFERS, size)?;
            self.size = size;
            return Ok(None);
        }
        let surface: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let source = unsafe { surface.GetInterface()? };
        Ok(Some(Frame {
            source,
            width: size.Width as u32,
            height: size.Height as u32,
            _frame: frame,
        }))
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
