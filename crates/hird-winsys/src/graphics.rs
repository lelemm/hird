use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, IDXGIFactory1,
};

/// Check DXGI hardware adapter descriptions without creating a render device.
/// Returns None if the probe could not establish whether hardware is present.
pub fn hardware_d3d_available() -> Option<bool> {
    // SAFETY: Factory creation takes no borrowed raw pointers.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    let mut complete = true;
    for index in 0.. {
        // SAFETY: The factory is live and DXGI validates the index.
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
        if !basic_render_driver && desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
            return Some(true);
        }
    }
    None
}


/// Whether Windows reports a Remote Desktop client for the current session.
pub fn remote_graphics_session() -> bool {
    use windows_sys::Win32::{
        System::RemoteDesktop::{
            WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSClientProtocolType,
            WTSFreeMemory, WTSQuerySessionInformationW,
        },
        UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION},
    };

    let mut buffer = std::ptr::null_mut();
    let mut bytes = 0;
    // SAFETY: WTS allocates the returned protocol value and writes to both output slots.
    let queried = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSClientProtocolType,
            &mut buffer, &mut bytes,
        )
    };
    if queried != 0 && !buffer.is_null() {
        // SAFETY: WTSClientProtocolType returns a USHORT when successful.
        let protocol = (bytes >= 2).then(|| unsafe { buffer.read_unaligned() });
        // SAFETY: This pointer came from the successful WTS query.
        unsafe { WTSFreeMemory(buffer.cast()) };
        if let Some(protocol) = protocol {
            return protocol != 0;
        }
    }
    // SAFETY: SM_REMOTESESSION is a read-only query with no pointer arguments.
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}
