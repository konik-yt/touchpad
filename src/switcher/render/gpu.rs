//! The Direct3D device and the compiled shaders.
//!
//! The libraries are loaded when the first deck needs them. If the program
//! linked to them, every start would load them, also without the switcher.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use windows::Win32::Foundation::{E_FAIL, HMODULE};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCOMPILE_OPTIMIZATION_LEVEL3;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{
    DXGI_CREATE_FACTORY_FLAGS, DXGI_GPU_PREFERENCE_MINIMUM_POWER, IDXGIAdapter1, IDXGIDevice3,
    IDXGIFactory6,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{Error, GUID, HRESULT, Interface, Owned, PCSTR, PCWSTR, Result, s, w};

const SOURCE: &str = include_str!("../deck.hlsl");

type CreateDevice = unsafe extern "system" fn(
    adapter: *mut c_void,
    driver: D3D_DRIVER_TYPE,
    software: HMODULE,
    flags: D3D11_CREATE_DEVICE_FLAG,
    levels: *const D3D_FEATURE_LEVEL,
    level_count: u32,
    sdk: u32,
    device: *mut Option<ID3D11Device>,
    level: *mut D3D_FEATURE_LEVEL,
    context: *mut Option<ID3D11DeviceContext>,
) -> HRESULT;

type CreateFactory = unsafe extern "system" fn(
    flags: DXGI_CREATE_FACTORY_FLAGS,
    id: *const GUID,
    factory: *mut *mut c_void,
) -> HRESULT;

type Compile = unsafe extern "system" fn(
    source: *const c_void,
    length: usize,
    name: PCSTR,
    defines: *const D3D_SHADER_MACRO,
    include: *mut c_void,
    entry: PCSTR,
    target: PCSTR,
    flags: u32,
    effect_flags: u32,
    code: *mut Option<ID3DBlob>,
    messages: *mut Option<ID3DBlob>,
) -> HRESULT;

pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
}

impl Gpu {
    /// Takes the graphics card that needs the least power. The deck is easy to
    /// draw, and the driver of a second, faster card can hold programs in the
    /// background to 30 frames per second. Without a graphics card, Windows draws
    /// on the CPU.
    pub fn new() -> Result<Self> {
        saving_adapter()
            .and_then(|adapter| Self::with(adapter.as_raw(), D3D_DRIVER_TYPE_UNKNOWN))
            .or_else(|_| Self::with(null_mut(), D3D_DRIVER_TYPE_WARP))
    }

    /// An adapter needs the unknown driver type.
    fn with(adapter: *mut c_void, driver: D3D_DRIVER_TYPE) -> Result<Self> {
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1];
        let (mut device, mut context) = (None, None);
        unsafe {
            let library = load(w!("d3d11.dll"))?;
            let create: CreateDevice =
                std::mem::transmute(function(library, s!("D3D11CreateDevice"))?);
            create(
                adapter,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                levels.as_ptr(),
                levels.len() as u32,
                D3D11_SDK_VERSION,
                &mut device,
                null_mut(),
                &mut context,
            )
            .ok()?;
        }
        Ok(Self {
            device: made(device)?,
            context: made(context)?,
        })
    }

    /// Gives memory back that nothing uses. Without this the driver keeps the
    /// pictures of a whole deck, 200 MB or more.
    pub fn trim(&self) {
        unsafe {
            self.context.Flush();
            if let Ok(device) = self.device.cast::<IDXGIDevice3>() {
                device.Trim();
            }
        }
    }
}

/// The graphics card for programs that should save power. On a laptop with two,
/// that is the one in the processor.
fn saving_adapter() -> Result<IDXGIAdapter1> {
    unsafe {
        let library = load(w!("dxgi.dll"))?;
        let create: CreateFactory =
            std::mem::transmute(function(library, s!("CreateDXGIFactory2"))?);
        let mut factory = None::<IDXGIFactory6>;
        create(
            DXGI_CREATE_FACTORY_FLAGS(0),
            &IDXGIFactory6::IID,
            (&raw mut factory).cast(),
        )
        .ok()?;
        made(factory)?.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_MINIMUM_POWER)
    }
}

/// Direct3D returns an object in an `Option`, although success always fills it.
pub fn made<T>(object: Option<T>) -> Result<T> {
    object.ok_or_else(|| E_FAIL.into())
}

/// Loads a library from the system folder only. It stays loaded.
pub fn load(name: PCWSTR) -> Result<HMODULE> {
    unsafe { LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
}

/// The caller turns the result into the right type.
pub fn function(library: HMODULE, name: PCSTR) -> Result<unsafe extern "system" fn() -> isize> {
    unsafe { GetProcAddress(library, name) }.ok_or_else(Error::from_thread)
}

/// The code of one kind of shape for the GPU.
pub struct Code {
    pub vertex: Vec<u8>,
    pub pixel: Vec<u8>,
}

pub struct Shaders {
    pub backdrop: Code,
    pub dot: Code,
    pub card: Code,
    pub title: Code,
}

/// Compiles the shaders the first time. They stay in memory, a few kilobytes,
/// so the next renderer starts faster.
pub fn shaders() -> Result<&'static Shaders> {
    static SHADERS: OnceLock<Shaders> = OnceLock::new();
    if let Some(shaders) = SHADERS.get() {
        return Ok(shaders);
    }
    // The compiler is large and has no more work after this, so unload it.
    let library = unsafe { Owned::new(load(w!("d3dcompiler_47.dll"))?) };
    let compile: Compile = unsafe { std::mem::transmute(function(*library, s!("D3DCompile"))?) };
    // Direct3D 10.1 is enough for these versions.
    let code = |vertex, pixel| {
        Ok::<_, Error>(Code {
            vertex: compile_one(compile, vertex, s!("vs_4_0"))?,
            pixel: compile_one(compile, pixel, s!("ps_4_0"))?,
        })
    };
    let compiled = Shaders {
        backdrop: code(s!("backdrop_vs"), s!("backdrop_ps"))?,
        dot: code(s!("dot_vs"), s!("dot_ps"))?,
        card: code(s!("card_vs"), s!("card_ps"))?,
        title: code(s!("title_vs"), s!("title_ps"))?,
    };
    Ok(SHADERS.get_or_init(|| compiled))
}

fn compile_one(compile: Compile, entry: PCSTR, version: PCSTR) -> Result<Vec<u8>> {
    let (mut code, mut messages) = (None, None);
    unsafe {
        let result = compile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            s!("deck.hlsl"),
            null(),
            null_mut(),
            entry,
            version,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            &mut messages,
        );
        if result.is_err() {
            let text = messages.map(|m| String::from_utf8_lossy(bytes(&m)).into_owned());
            return Err(Error::new(result, text.unwrap_or_default().trim()));
        }
        Ok(bytes(&made(code)?).to_vec())
    }
}

unsafe fn bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}
