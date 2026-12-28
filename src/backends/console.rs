use std::sync::Arc;
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
    System::{
        Console::{
            FreeConsole, GetConsoleProcessList, GetConsoleWindow, GetStdHandle, STD_ERROR_HANDLE,
            STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        },
        LibraryLoader::{GetModuleHandleW, GetProcAddress},
        Threading::{GetStartupInfoW, STARTF_USESTDHANDLES, STARTUPINFOW},
    },
};

pub(super) struct Hidden;

#[repr(C)]
struct Options {
    mode: i32,
    use_show_window: i32,
    show_window: u16,
}

type Allocate = unsafe extern "system" fn(*const Options, *mut i32) -> i32;
const ALLOC_CONSOLE_MODE_NO_WINDOW: i32 = 2;
const ALLOC_CONSOLE_RESULT_NEW_CONSOLE: i32 = 1;

impl Hidden {
    pub fn reusable(&self) -> bool {
        let mut pid = 0;
        unsafe {
            GetConsoleWindow().is_null()
                && GetConsoleProcessList(&mut pid, 1) == 1
                && pid == std::process::id()
        }
    }

    pub fn open() -> Option<Arc<Self>> {
        let mut startup = STARTUPINFOW::default();
        let mut pid = 0;
        unsafe {
            GetStartupInfoW(&mut startup);
            if startup.dwFlags & STARTF_USESTDHANDLES == 0
                || GetConsoleProcessList(&mut pid, 1) != 0
                || ![STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
                    .into_iter()
                    .all(|stream| GetFileType(GetStdHandle(stream)) == FILE_TYPE_PIPE)
            {
                return None;
            }
            // AllocConsoleWithOptions is absent on older Windows. AllocConsole can show a window.
            let module = GetModuleHandleW(windows_sys::w!("kernel32.dll"));
            if module.is_null() {
                return None;
            }
            let addr = GetProcAddress(module, c"AllocConsoleWithOptions".as_ptr().cast())?;
            let allocate =
                std::mem::transmute::<unsafe extern "system" fn() -> isize, Allocate>(addr);
            let options = Options {
                mode: ALLOC_CONSOLE_MODE_NO_WINDOW,
                use_show_window: 1,
                show_window: 0,
            };
            let mut result = 0;
            if allocate(&options, &mut result) >= 0 && result == ALLOC_CONSOLE_RESULT_NEW_CONSOLE {
                return Some(Arc::new(Self));
            }
        }
        None
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        unsafe { FreeConsole() };
    }
}
