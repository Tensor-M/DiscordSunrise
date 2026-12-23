//! Finds the window of a player.

use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, TRUE};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SW_RESTORE, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

/// The file name of a running program in lower case.
pub(super) fn program_of(process: u32) -> Option<String> {
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let name = PWSTR(path.as_mut_ptr());
        let result = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, name, &mut len);
        let _ = CloseHandle(handle);
        result.ok()?;
    }
    let path = String::from_utf16_lossy(&path[..len as usize]).to_ascii_lowercase();
    Some(path.rsplit('\\').next()?.to_owned())
}

/// Brings the program to the front. Windows allows that because the user has just clicked in
/// Discord. If the program has no window, `link` starts it or gets it out of the notification area.
pub(super) fn open(program: &str, link: &str) {
    unsafe {
        if let Some(window) = main_window(program) {
            if IsIconic(window).as_bool() {
                let _ = ShowWindow(window, SW_RESTORE);
            }
            let _ = SetForegroundWindow(window);
            return;
        }
        let link = HSTRING::from(link);
        ShellExecuteW(None, w!("open"), &link, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

fn main_window(program: &str) -> Option<HWND> {
    struct Search<'a> {
        program: &'a str,
        found: Option<HWND>,
    }

    unsafe extern "system" fn check(window: HWND, search: LPARAM) -> BOOL {
        let search = unsafe { &mut *(search.0 as *mut Search<'_>) };
        let mut process = 0;
        let is_wanted = unsafe {
            GetWindowThreadProcessId(window, Some(&mut process));
            IsWindowVisible(window).as_bool()
                && GetWindowTextLengthW(window) > 0
                && GetWindow(window, GW_OWNER).is_err()
        };
        if is_wanted && program_of(process).as_deref() == Some(search.program) {
            search.found = Some(window);
            return BOOL(0);
        }
        TRUE
    }

    let mut search = Search {
        program,
        found: None,
    };
    let _ = unsafe { EnumWindows(Some(check), LPARAM(&raw mut search as isize)) };
    search.found
}
