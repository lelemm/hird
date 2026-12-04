//! Resolve WGL entry points from the same module that owns the context.

use std::ffi::{c_char, c_void, CStr, OsString};
use std::io::Error as IoError;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use glutin_wgl_sys::wgl::types::HGLRC;
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::Graphics::{Gdi::HDC, OpenGL::PIXELFORMATDESCRIPTOR as Pfd};
use windows_sys::Win32::System::LibraryLoader as loader;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

use crate::error::{ErrorKind, Result};

fn system_opengl() -> Result<PathBuf> {
    // Windows reports a larger required size if the buffer cannot fit the path.
    let mut buffer = vec![0; 260];
    loop {
        let size = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        if size == 0 {
            return Err(IoError::last_os_error().into());
        }
        if size < buffer.len() {
            return Ok(PathBuf::from(OsString::from_wide(&buffer[..size])).join("opengl32.dll"));
        }
        buffer.resize(size + 1, 0);
    }
}

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

macro_rules! dispatch {
    ($($field:ident($($arg:ty),*) -> $ret:ty = $symbol:literal;)*) => {
        pub(super) struct Wgl {
            library: Library,
            $(pub(super) $field: unsafe extern "system" fn($($arg),*) -> $ret,)*
        }

        impl Wgl {
            pub(super) fn load(path: Option<&Path>) -> Result<Self> {
                let system_path;
                let mut flags = loader::LOAD_LIBRARY_SEARCH_SYSTEM32;
                let path = match path {
                    Some(path) if path.is_absolute() => {
                        flags |= loader::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR;
                        path
                    }
                    Some(_) => return Err(ErrorKind::NotSupported("WGL DLL path must be absolute").into()),
                    None => {
                        system_path = system_opengl()?;
                        &system_path
                    }
                };
                let name: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
                let module = unsafe { loader::LoadLibraryExW(name.as_ptr(), 0, flags) };
                if module == 0 {
                    return Err(IoError::last_os_error().into());
                }
                let library = Library(module);
                $(let $field = unsafe {
                    let address = loader::GetProcAddress(module, concat!($symbol, "\0").as_ptr())
                        .ok_or(ErrorKind::NotSupported(concat!("WGL DLL missing ", $symbol)))?;
                    // The exported function has the declared Win32 ABI.
                    std::mem::transmute::<_, unsafe extern "system" fn($($arg),*) -> $ret>(address)
                };)*
                Ok(Self { library, $($field,)* })
            }
        }
    };
}

dispatch! {
    create_context(HDC) -> HGLRC = "wglCreateContext";
    delete_context(HGLRC) -> i32 = "wglDeleteContext";
    make_current(HDC, HGLRC) -> i32 = "wglMakeCurrent";
    share_lists(HGLRC, HGLRC) -> i32 = "wglShareLists";
    get_current_context() -> HGLRC = "wglGetCurrentContext";
    get_current_dc() -> HDC = "wglGetCurrentDC";
    get_proc_address(*const c_char) -> *const c_void = "wglGetProcAddress";
    choose_pixel_format(HDC, *const Pfd) -> i32 = "wglChoosePixelFormat";
    describe_pixel_format(HDC, i32, u32, *mut Pfd) -> i32 = "wglDescribePixelFormat";
    get_pixel_format(HDC) -> i32 = "wglGetPixelFormat";
    set_pixel_format(HDC, i32, *const Pfd) -> i32 = "wglSetPixelFormat";
    swap_buffers(HDC) -> i32 = "wglSwapBuffers";
}

impl Wgl {
    pub(super) fn extension(&self, name: &CStr) -> *const c_void {
        let address = unsafe { (self.get_proc_address)(name.as_ptr()) };
        match address as usize {
            0..=3 | usize::MAX => std::ptr::null(),
            _ => address,
        }
    }

    pub(super) fn proc_address(&self, name: &CStr) -> *const c_void {
        let address = self.extension(name);
        if !address.is_null() {
            return address;
        }
        unsafe { loader::GetProcAddress(self.library.0, name.as_ptr().cast()) }
            .map_or(std::ptr::null(), |address| address as *const _)
    }
}
