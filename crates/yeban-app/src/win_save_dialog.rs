//! **Windows 保存对话框**（T-FIX-1120）。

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
#[cfg(windows)]
pub(crate) fn choose_save(request: &PickerRequest) -> Option<PathBuf> {
    let raw = show_dialog(request)?;

    let parsed = match parse_save_path(&raw) {
        Ok(parsed) => parsed,
        Err(error) => {
            show_error(
                request,
                &crate::l9!(crate::host::current_language(); format!("无法保存到这个路径：{error}。请更换文件名或路径。"); format!("Cannot save to this path: {error}. Please choose a different file name or path."); format!("Impossible d'enregistrer à cet emplacement : {error}. Veuillez choisir un autre nom de fichier ou un autre emplacement."); format!("No se puede guardar en esta ruta: {error}. Elige otro nombre de archivo o ruta."); format!("Não foi possível salvar neste caminho: {error}. Escolha outro nome de arquivo ou caminho."); format!("このパスには保存できません：{error}。別のファイル名またはパスを選んでください。"); format!("이 경로에는 저장할 수 없습니다: {error}. 다른 파일 이름이나 경로를 선택하세요."); format!("Не удалось сохранить по этому пути: {error}. Выберите другое имя файла или путь."); format!("An diesem Pfad kann nicht gespeichert werden: {error}. Bitte wählen Sie einen anderen Dateinamen oder Pfad.")),
            );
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
