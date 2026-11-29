//! **Windows 保存对话框**（T-FIX-1120）。
//!
//! `rfd` 的保存对话框使用系统公共对话框；文件名框把 `C:/Users/...` 当成**文件名**，
//! `:` 与 `/` 都是非法文件名，系统会在用户点「保存」时弹「文件名无效」，而调用方
//! 只拿到 `None`（与「用户取消」无法区分）。本模块用 Win32 `GetSaveFileNameW`，
//! 通过 `OFN_NOVALIDATE` 让对话框把**用户原样输入**交回来；随后交给
//! [`crate::save_path::parse_save_path`] 归一、拆分目录与文件名，再决定落点。
//!
//! 错误口径：路径/文件名确属无效时用 [`rfd::MessageDialog`] **点名原因和改法**，
//! 不把「文件名校验失败」伪装成静默取消。

#[cfg(windows)]
use std::mem::size_of;
use std::path::PathBuf;

#[cfg(windows)]
use windows_sys::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, GetSaveFileNameW, OFN_EXPLORER, OFN_NOCHANGEDIR, OFN_NOVALIDATE,
    OFN_OVERWRITEPROMPT, OPENFILENAMEW,
};
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

#[cfg(windows)]
use crate::file_picker::PickerRequest;
#[cfg(windows)]
use crate::save_path::parse_save_path;

/// 弹出保存对话框，返回**已解析、已校验**的落点。
///
/// 用户取消 / 关窗 ⇒ `None`（不弹错误）；系统对话框打不开或路径非法 ⇒ 弹一次
/// 带原因与改法的错误，再返回 `None`。
#[cfg(windows)]
pub(crate) fn choose_save(request: &PickerRequest) -> Option<PathBuf> {
    let raw = show_dialog(request)?;

    let parsed = match parse_save_path(&raw) {
        Ok(parsed) => parsed,
        Err(error) => {
            show_error(request, &format!("无法保存到这个路径：{error}"));
            return None;
        }
    };
    let path = parsed.into_path_buf();

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        show_error(
            request,
            &format!(
                "目录不存在：{}。请先创建这个目录，或把路径改到已有的目录后重试。",
                parent.display()
            ),
        );
        return None;
    }

    // `OFN_OVERWRITEPROMPT` 对「导航到目录 + 只填文件名」有效；但完整路径是
    // `OFN_NOVALIDATE` 原样交回的，系统不一定替我们判已存在。两条都补上，
    // 保证「另存为」覆盖旧文件前仍有确认。
    if path.is_file()
        && rfd::MessageDialog::new()
            .set_title(request.title.clone())
            .set_description(format!("{} 已存在。要覆盖它吗？", path.display()))
            .set_buttons(rfd::MessageButtons::OkCancel)
            .set_level(rfd::MessageLevel::Warning)
            .show()
            != rfd::MessageDialogResult::Ok
    {
        return None;
    }

    Some(path)
}

#[cfg(windows)]
fn show_dialog(request: &PickerRequest) -> Option<String> {
    let title = wide(&request.title);
    let suggested = request.file_name.as_deref().unwrap_or_default();
    let mut file_buffer = vec![0u16; 32_768];
    copy_utf16(suggested, &mut file_buffer);

    let (filter, pattern) = filter_for(request);
    let filter_label = wide(&filter);
    let filter_pattern = wide(&pattern);
    let mut filter_spec = filter_label;
    filter_spec.extend(filter_pattern);
    filter_spec.push(0);

    let initial_dir = request
        .directory
        .as_ref()
        .map(|directory| wide(&directory.to_string_lossy()));
    let def_ext = request
        .extensions
        .first()
        .map(|extension| wide(extension.trim_start_matches('.')));

    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        // SAFETY: 只是在当前进程内读取前台窗口句柄；句柄若为空，
        // `GetSaveFileNameW` 会把对话框作为无主窗口打开（公共对话框允许）。
        hwndOwner: unsafe { GetForegroundWindow() },
        hInstance: std::ptr::null_mut(),
        lpstrFilter: filter_spec.as_ptr(),
        lpstrCustomFilter: std::ptr::null_mut(),
        nMaxCustFilter: 0,
        nFilterIndex: 1,
        lpstrFile: file_buffer.as_mut_ptr(),
        nMaxFile: file_buffer.len() as u32,
        lpstrFileTitle: std::ptr::null_mut(),
        nMaxFileTitle: 0,
        lpstrInitialDir: initial_dir
            .as_ref()
            .map_or(std::ptr::null(), |value| value.as_ptr()),
        lpstrTitle: title.as_ptr(),
        Flags: OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_NOVALIDATE | OFN_OVERWRITEPROMPT,
        nFileOffset: 0,
        nFileExtension: 0,
        lpstrDefExt: def_ext
            .as_ref()
            .map_or(std::ptr::null(), |value| value.as_ptr()),
        lCustData: 0,
        lpfnHook: None,
        lpTemplateName: std::ptr::null(),
        pvReserved: std::ptr::null_mut(),
        dwReserved: 0,
        FlagsEx: 0,
    };

    // SAFETY: `OPENFILENAMEW` 的尺寸/指针/缓冲区都在本帧存活；`lpstrFile`
    // 与 `nMaxFile` 一致，filter/title/initial-dir/def-ext 指针也都指向
    // 本函数内持有到调用结束的 UTF-16 缓冲。`OFN_NOVALIDATE` 只关闭系统的
    // 文件名字符预校验，路径校验由 `parse_save_path` 负责。
    let opened = unsafe { GetSaveFileNameW(&mut ofn) };
    if opened == 0 {
        // SAFETY: `CommDlgExtendedError` 无参数、无全局状态写入，仅返回上一次
        // 公共对话框调用的扩展错误码；在 `GetSaveFileNameW` 返回 0 后读取属常规用法。
        let error = unsafe { CommDlgExtendedError() };
        if error == 0 {
            return None; // 用户取消 / 关窗：不是错误。
        }
        show_error(
            request,
            &format!(
                "系统保存对话框打开失败（错误码 0x{error:04X}）。请重试；若仍失败，先在文件名框只填文件名，再在对话框里选目录。"
            ),
        );
        return None;
    }

    let length = file_buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(file_buffer.len());
    let raw = String::from_utf16_lossy(&file_buffer[..length]);
    if raw.trim().is_empty() {
        show_error(
            request,
            "没有拿到文件名。请重新输入文件名，或粘贴完整路径（例如 `C:\\Users\\Administrator\\Work\\我的工程.yeban`）。",
        );
        return None;
    }
    Some(raw)
}

#[cfg(windows)]
fn filter_for(request: &PickerRequest) -> (String, String) {
    let Some(extension) = request.extensions.first() else {
        return ("所有文件 (*.*)".to_owned(), "*.*".to_owned());
    };
    let extension = extension.trim_start_matches('.');
    (
        format!("{} (*.{extension})", request.title),
        format!("*.{extension}"),
    )
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn copy_utf16(text: &str, buffer: &mut [u16]) {
    let units: Vec<u16> = text.encode_utf16().collect();
    let count = units.len().min(buffer.len().saturating_sub(1));
    buffer[..count].copy_from_slice(&units[..count]);
}

#[cfg(windows)]
fn show_error(request: &PickerRequest, description: &str) {
    let _ = rfd::MessageDialog::new()
        .set_title(request.title.clone())
        .set_description(description.to_owned())
        .set_buttons(rfd::MessageButtons::Ok)
        .set_level(rfd::MessageLevel::Error)
        .show();
}
