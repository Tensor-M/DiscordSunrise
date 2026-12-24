use std::path::{Path, PathBuf};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHCNE_UPDATEITEM, SHCNF_PATHW, SHChangeNotify, ShellLink,
};
use windows::core::{HSTRING, Interface};

use crate::error::LauncherError;

const TEXT_CAP: usize = 4096;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shortcut {
    pub target: PathBuf,
    pub args: String,
    pub icon: String,
    pub icon_index: i32,
}

struct ComScope(bool);

impl ComScope {
    fn enter() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn com_error(api: &'static str) -> impl Fn(windows::core::Error) -> LauncherError {
    move |err| LauncherError::Win32 {
        api,
        code: err.code().0 as u32,
    }
}

fn text_from(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn open_link(path: Option<&Path>) -> Result<(IShellLinkW, IPersistFile), LauncherError> {
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .map_err(com_error("CoCreateInstance"))?;
    let file: IPersistFile = link.cast().map_err(com_error("IPersistFile"))?;
    if let Some(path) = path {
        unsafe { file.Load(&HSTRING::from(path), STGM_READ) }
            .map_err(com_error("IPersistFile::Load"))?;
    }
    Ok((link, file))
}

pub fn read_shortcut(path: &Path) -> Result<Shortcut, LauncherError> {
    let _com = ComScope::enter();
    let (link, _) = open_link(Some(path))?;
    let mut buf = vec![0u16; TEXT_CAP];
    let mut icon_index = 0;
    unsafe {
        buf[0] = 0;
        link.GetPath(&mut buf, std::ptr::null_mut(), 0)
            .map_err(com_error("GetPath"))?;
        let target = PathBuf::from(text_from(&buf));
        buf[0] = 0;
        link.GetArguments(&mut buf).map_err(com_error("GetArguments"))?;
        let args = text_from(&buf);
        buf[0] = 0;
        link.GetIconLocation(&mut buf, &mut icon_index)
            .map_err(com_error("GetIconLocation"))?;
        Ok(Shortcut {
            target,
            args,
            icon: text_from(&buf),
            icon_index,
        })
    }
}

pub fn save_shortcut(path: &Path, shortcut: &Shortcut) -> Result<(), LauncherError> {
    let _com = ComScope::enter();
    let (link, file) = open_link(path.is_file().then_some(path))?;
    let full_path = HSTRING::from(path);
    unsafe {
        link.SetPath(&HSTRING::from(shortcut.target.as_path()))
            .map_err(com_error("SetPath"))?;
        link.SetArguments(&HSTRING::from(&shortcut.args))
            .map_err(com_error("SetArguments"))?;
        link.SetIconLocation(&HSTRING::from(&shortcut.icon), shortcut.icon_index)
            .map_err(com_error("SetIconLocation"))?;
        file.Save(&full_path, true)
            .map_err(com_error("IPersistFile::Save"))?;
        SHChangeNotify(
            SHCNE_UPDATEITEM,
            SHCNF_PATHW,
            Some(full_path.as_ptr().cast()),
            None,
        );
    }
    Ok(())
}
