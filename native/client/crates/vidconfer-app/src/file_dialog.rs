//! The Windows file dialog for an own background picture (IFileOpenDialog), without another
//! dependency: the `windows` crate is already used by the core. Runs on its own thread.

use std::path::PathBuf;

/// Shows "Öffnen" for pictures and returns the chosen file, `None` if cancelled.
#[cfg(windows)]
pub fn pick_image(title: &str) -> Option<PathBuf> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };
    use windows::core::{HSTRING, PCWSTR};

    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let result = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let name = HSTRING::from("Bilder (PNG, JPEG, WebP)");
            let spec = HSTRING::from("*.png;*.jpg;*.jpeg;*.webp");
            let filters = [COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }];
            dialog.SetFileTypes(&filters)?;
            dialog.SetTitle(&HSTRING::from(title))?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)?;
            if dialog.Show(None).is_err() {
                // Cancelled (HRESULT_FROM_WIN32(ERROR_CANCELLED)) or no dialog possible.
                return Ok(None);
            }
            let item = dialog.GetResult()?;
            let path = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = path.to_string().ok();
            CoTaskMemFree(Some(path.0 as *const _));
            Ok(text.map(PathBuf::from))
        })();
        if initialized {
            CoUninitialize();
        }
        result.ok().flatten()
    }
}

#[cfg(not(windows))]
pub fn pick_image(_title: &str) -> Option<PathBuf> {
    None
}
