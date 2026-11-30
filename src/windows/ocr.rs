use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null, null_mut};

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

use sleipnir_capture::image::Image;
use sleipnir_capture::ocr::{self, ABI_VERSION, Api, Engine, GET_API, GetApi};

use super::win;

pub fn package(directory: &Path) -> Option<PathBuf> {
    let library = ocr::package(directory, "sleipnir_ocr.dll")?;
    library
        .with_file_name("onnxruntime.dll")
        .is_file()
        .then_some(library)
}

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

pub struct NativeEngine {
    context: NonNull<c_void>,
    api: NonNull<Api>,
    _library: Library,
}

impl NativeEngine {
    pub fn load(path: &Path) -> io::Result<Self> {
        let directory = path
            .parent()
            .and_then(Path::to_str)
            .ok_or_else(|| io::Error::other("Invalid OCR package path."))?;
        let filename = win::wide(path);
        // Search only beside the plugin and in System32 for its dependencies.
        let module = unsafe {
            LoadLibraryExW(
                filename.as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return Err(io::Error::last_os_error());
        }
        let library = Library(module);
        let entry = unsafe { GetProcAddress(module, GET_API.as_ptr()) }
            .ok_or_else(|| io::Error::other("This OCR package has an incompatible interface."))?;
        let get_api: GetApi = unsafe { std::mem::transmute(entry) };
        let api = NonNull::new(unsafe { get_api(ABI_VERSION) }.cast_mut())
            .ok_or_else(|| io::Error::other("This OCR package has an incompatible version."))?;
        let context = unsafe { (api.as_ref().create)(directory.as_ptr(), directory.len()) };
        let context = NonNull::new(context)
            .ok_or_else(|| io::Error::other("Could not initialize the OCR models."))?;
        Ok(Self {
            context,
            api,
            _library: library,
        })
    }
}

impl Engine for NativeEngine {
    fn recognize(&mut self, image: &Image) -> io::Result<String> {
        let mut text = null();
        let mut length = 0;
        let status = unsafe {
            (self.api.as_ref().recognize)(
                self.context.as_ptr(),
                image.pixels.as_ptr().cast(),
                image.width,
                image.height,
                &mut text,
                &mut length,
            )
        };
        if status != 0 {
            return Err(io::Error::other(
                "The OCR engine could not recognize the selection.",
            ));
        }
        if length == 0 {
            return Ok(String::new());
        }
        if text.is_null() || length > isize::MAX as usize {
            return Err(io::Error::other(
                "The OCR engine returned an invalid result.",
            ));
        }
        let bytes = unsafe { std::slice::from_raw_parts(text, length) };
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(io::Error::other)
    }
}

impl Drop for NativeEngine {
    fn drop(&mut self) {
        unsafe { (self.api.as_ref().destroy)(self.context.as_ptr()) };
    }
}
