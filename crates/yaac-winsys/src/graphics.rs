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
