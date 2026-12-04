use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{
        Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
        Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDeviceAndSwapChain},
        Dxgi::{
            Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
            CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND,
            DXGI_SWAP_CHAIN_DESC, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory1,
        },
    },
    UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP},
};
use windows::core::{PCWSTR, w};

/// Test whether a non-software DXGI adapter can create a device and window swap chain.
/// Returns None if the probe itself could not run or enumeration was incomplete.
pub fn hardware_d3d_available() -> Option<bool> {
    // SAFETY: Factory creation takes no borrowed raw pointers.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    // SAFETY: STATIC is a predefined class. The probe owns the hidden HWND.
    let window = unsafe {
        CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), PCWSTR::null(), WS_POPUP,
            0, 0, 1, 1, None, None, None, None)
    }.ok()?;
    let result = (|| {
        let mut complete = true;
        for index in 0.. {
            // SAFETY: The factory is live and Windows validates the index.
            let adapter = match unsafe { factory.EnumAdapters1(index) } {
                Ok(adapter) => adapter,
                Err(err) if err.code() == DXGI_ERROR_NOT_FOUND => return complete.then_some(false),
                Err(_) => return None,
            };
            // SAFETY: The adapter is live.
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                complete = false;
                continue;
            };
            let basic_render_driver = desc.VendorId == 0x1414 && desc.DeviceId == 0x008c;
            if basic_render_driver || desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let mut swap_desc = DXGI_SWAP_CHAIN_DESC {
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 1,
                OutputWindow: window,
                Windowed: true.into(),
                ..Default::default()
            };
            swap_desc.BufferDesc.Width = 1;
            swap_desc.BufferDesc.Height = 1;
            swap_desc.BufferDesc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
            let mut chain = None;
            let mut device = None;
            // SAFETY: The adapter, HWND and descriptor live through the call. The COM output
            // bindings take ownership of both returned interfaces.
            let usable = unsafe {
                D3D11CreateDeviceAndSwapChain(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION,
                    Some(&swap_desc), Some(&mut chain), Some(&mut device), None, None)
            }.is_ok() && chain.is_some() && device.is_some();
            if usable {
                return Some(true);
            }
        }
        None
    })();
    // SAFETY: The swap chain and device were dropped before releasing the HWND.
    let _ = unsafe { DestroyWindow(window) };
    result
}
