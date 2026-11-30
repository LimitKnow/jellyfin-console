use anyhow::{Context, Result, ensure};
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    ptr, slice,
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, LocalFree},
    Globalization::{MB_ERR_INVALID_CHARS, MultiByteToWideChar},
    System::{
        Environment::ExpandEnvironmentStringsW,
        Registry::{
            HKEY, HKEY_CURRENT_USER, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
            RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
        },
        SystemInformation::GetSystemDirectoryW,
    },
    UI::{
        Shell::{CommandLineToArgvW, ShellExecuteW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

const STARTUP_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_VALUE: &str = "JellyfinConsoleServer";

pub fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

pub fn system_binary(name: &str) -> Result<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let count = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    ensure!(
        count > 0 && count < buffer.len(),
        "无法定位 Windows 系统目录"
    );
    Ok(PathBuf::from(OsString::from_wide(&buffer[..count])).join(name))
}

pub fn open_target(value: &OsStr) -> Result<()> {
    let operation = wide(OsStr::new("open"));
    let value = wide(value);
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            operation.as_ptr(),
            value.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    ensure!(result as isize > 32, "Windows 无法打开该目录或链接");
    Ok(())
}

pub fn expand_environment(value: &str) -> Result<String> {
    let input = wide(OsStr::new(value));
    let length = unsafe { ExpandEnvironmentStringsW(input.as_ptr(), ptr::null_mut(), 0) };
    ensure!(length > 0, "无法展开 Windows 环境变量");
    let mut output = vec![0; length as usize];
    let count = unsafe { ExpandEnvironmentStringsW(input.as_ptr(), output.as_mut_ptr(), length) };
    ensure!(count > 0 && count <= length, "无法展开 Windows 环境变量");
    Ok(String::from_utf16(&output[..count as usize - 1])?)
}

pub fn command_args(command: &str) -> Result<Vec<String>> {
    if command.trim().is_empty() {
        return Ok(Vec::new());
    }
    let input = wide(OsStr::new(command));
    let mut count = 0;
    unsafe {
        let args = CommandLineToArgvW(input.as_ptr(), &mut count);
        if args.is_null() {
            return Err(io::Error::last_os_error()).context("无法解析 Windows 启动参数");
        }
        let values = slice::from_raw_parts(args, count as usize)
            .iter()
            .map(|&arg| {
                let length = (0..).take_while(|&offset| *arg.add(offset) != 0).count();
                String::from_utf16_lossy(slice::from_raw_parts(arg, length))
            })
            .collect();
        LocalFree(args.cast());
        Ok(values)
    }
}

pub fn decode_task_xml(bytes: &[u8], fallback_code_page: u32) -> Result<String> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[b'<', 0]) {
        ensure!(
            bytes.len().is_multiple_of(2),
            "任务 XML 的 UTF-16 数据长度无效"
        );
        let data = bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(bytes);
        return Ok(String::from_utf16(
            &data
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        )?);
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return Ok(utf8.trim_start_matches('\u{feff}').to_owned());
    }
    let length = bytes.len().try_into()?;
    unsafe {
        let capacity = MultiByteToWideChar(
            fallback_code_page,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            length,
            ptr::null_mut(),
            0,
        );
        ensure!(capacity > 0, "无法按系统代码页解码任务 XML");
        let mut result = vec![0; capacity as usize];
        let written = MultiByteToWideChar(
            fallback_code_page,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            length,
            result.as_mut_ptr(),
            capacity,
        );
        ensure!(written > 0, "任务 XML 解码失败");
        Ok(String::from_utf16(&result[..written as usize])?)
    }
}

pub fn registry_string(root: HKEY, key: &str, name: &str) -> Result<Option<String>> {
    let key = wide(OsStr::new(key));
    let name = wide(OsStr::new(name));
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    let mut bytes = 0;
    unsafe {
        let status = RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut bytes,
        );
        if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
            return Ok(None);
        }
        registry_result(status)?;
        let mut value = vec![0u16; (bytes as usize).div_ceil(2)];
        registry_result(RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        ))?;
        let end = value
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(value.len());
        Ok(Some(String::from_utf16(&value[..end])?))
    }
}

pub fn startup_command() -> Result<Option<String>> {
    registry_string(HKEY_CURRENT_USER, STARTUP_KEY, STARTUP_VALUE)
}

pub fn set_startup_command(command: Option<&str>) -> Result<()> {
    let key = wide(OsStr::new(STARTUP_KEY));
    let name = wide(OsStr::new(STARTUP_VALUE));
    let status = unsafe {
        if let Some(command) = command {
            let value = wide(OsStr::new(command));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                value.as_ptr().cast(),
                std::mem::size_of_val(value.as_slice()) as u32,
            )
        } else {
            let status = RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr());
            if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
                return Ok(());
            }
            status
        }
    };
    registry_result(status).context("无法更新 Windows 登录启动项")
}

fn registry_result(status: u32) -> Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_task_xml_in_windows_encodings() -> Result<()> {
        let xml = "<Command>C:\\中文\\jellyfin.exe</Command>";
        let utf16 = xml
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(decode_task_xml(&utf16, 936)?, xml);
        assert_eq!(
            decode_task_xml(&[&[0xff, 0xfe][..], &utf16].concat(), 936)?,
            xml
        );
        assert_eq!(decode_task_xml(xml.as_bytes(), 936)?, xml);
        let gbk = b"<Command>C:\\\xd6\xd0\xce\xc4\\jellyfin.exe</Command>";
        assert_eq!(decode_task_xml(gbk, 936)?, xml);
        Ok(())
    }
}
