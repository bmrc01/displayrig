use anyhow::Result;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    DialogBoxParamW, EndDialog, GWLP_USERDATA, GetDlgItemTextW, GetWindowLongPtrW, IDCANCEL, IDOK,
    SendDlgItemMessageW, SetDlgItemTextW, SetWindowLongPtrW, WM_CLOSE, WM_COMMAND, WM_INITDIALOG,
};
use windows::core::PCWSTR;

// Control and resource IDs from assets/profile-name.rc.
const DIALOG_ID: usize = 101;
const NAME_EDIT: i32 = 1001;
const MAX_NAME: usize = 80;
const EM_SETLIMITTEXT: u32 = 0x00c5;

struct NameInput {
    initial: Vec<u16>,
    result: Option<String>,
}

pub(crate) fn ask(initial: &str) -> Result<Option<String>> {
    let mut input = NameInput {
        initial: initial.encode_utf16().chain([0]).collect(),
        result: None,
    };
    // SAFETY: The executable owns the specified dialog resource. The modal
    // call and its UI-thread callbacks finish before the input is dropped.
    let result = unsafe {
        let module = GetModuleHandleW(PCWSTR::null())?;
        let owner = GetActiveWindow();
        DialogBoxParamW(
            Some(HINSTANCE(module.0)),
            PCWSTR(DIALOG_ID as *const u16),
            (!owner.is_invalid()).then_some(owner),
            Some(dialog_proc),
            LPARAM(std::ptr::from_mut(&mut input) as isize),
        )
    };
    if result == -1 {
        return Err(windows::core::Error::from_win32().into());
    }
    Ok(input.result)
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    // SAFETY: User data is the NameInput pointer passed by ask, valid for the
    // lifetime of this modal dialog. Win32 invokes this procedure on the UI thread.
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp.0);
            let ptr = lp.0 as *const NameInput;
            let _ = SetDlgItemTextW(hwnd, NAME_EDIT, PCWSTR((*ptr).initial.as_ptr()));
            SendDlgItemMessageW(
                hwnd,
                NAME_EDIT,
                EM_SETLIMITTEXT,
                WPARAM(MAX_NAME),
                LPARAM(0),
            );
            return 1;
        }
        let command = (wp.0 & 0xffff) as i32;
        if msg == WM_CLOSE || (msg == WM_COMMAND && command == IDCANCEL.0) {
            let _ = EndDialog(hwnd, IDCANCEL.0 as isize);
            return 1;
        }
        if msg == WM_COMMAND && command == IDOK.0 {
            let mut text = [0; MAX_NAME + 1];
            let len = GetDlgItemTextW(hwnd, NAME_EDIT, &mut text) as usize;
            let name = String::from_utf16_lossy(&text[..len]);
            let name = name.trim();
            if !name.is_empty() {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut NameInput;
                (*ptr).result = Some(name.to_owned());
                let _ = EndDialog(hwnd, IDOK.0 as isize);
            }
            return 1;
        }
    }
    0
}
