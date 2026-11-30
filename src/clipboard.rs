use crate::windows_support::wide;
use anyhow::{Result, ensure};
use std::{ffi::OsStr, ptr, slice, thread, time::Duration};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HGLOBAL, HWND},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
            RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};
use zeroize::Zeroizing;

const PRIVATE_FORMATS: [&str; 3] = [
    "ExcludeClipboardContentFromMonitorProcessing",
    "CanIncludeInClipboardHistory",
    "CanUploadToCloudClipboard",
];

#[derive(Default)]
pub struct PasswordClipboard(Option<u32>);

impl PasswordClipboard {
    pub fn copy(&mut self, owner: HWND, password: &str) -> Result<()> {
        ensure!(!password.contains('\0'), "密码含有无法复制的空字符");
        let password = Zeroizing::new(wide(OsStr::new(password)));
        let bytes = unsafe {
            slice::from_raw_parts(password.as_ptr().cast(), size_of_val(password.as_slice()))
        };
        let text = Memory::new(bytes)?;
        let formats = PRIVATE_FORMATS
            .iter()
            .map(|name| {
                let id = unsafe { RegisterClipboardFormatW(wide(OsStr::new(name)).as_ptr()) };
                ensure!(id != 0, "无法注册 Windows 剪贴板隐私格式");
                Ok((id, Memory::new(&0u32.to_le_bytes())?))
            })
            .collect::<Result<Vec<_>>>()?;

        let clipboard = Clipboard::open(owner)?;
        ensure!(unsafe { EmptyClipboard() } != 0, "无法清空 Windows 剪贴板");
        for (id, marker) in formats {
            marker.transfer(id)?;
        }
        text.transfer(u32::from(CF_UNICODETEXT))?;
        let sequence = unsafe { GetClipboardSequenceNumber() };
        drop(clipboard);
        self.0 = Some(sequence);
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(30));
            clear_copy(sequence);
        });
        Ok(())
    }

    pub fn clear(&mut self) {
        if let Some(sequence) = self.0.take() {
            clear_copy(sequence);
        }
    }
}

fn clear_copy(sequence: u32) {
    for _ in 0..6 {
        if sequence == 0 || unsafe { GetClipboardSequenceNumber() } != sequence {
            return;
        }
        if let Ok(_clipboard) = Clipboard::open(ptr::null_mut()) {
            if unsafe { GetClipboardSequenceNumber() } == sequence {
                unsafe { EmptyClipboard() };
            }
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

struct Clipboard;

impl Clipboard {
    fn open(owner: HWND) -> Result<Self> {
        ensure!(
            unsafe { OpenClipboard(owner) } != 0,
            "Windows 剪贴板正在使用，请稍后重试"
        );
        Ok(Self)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

struct Memory(HGLOBAL, usize);

impl Memory {
    fn new(bytes: &[u8]) -> Result<Self> {
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            ensure!(!memory.is_null(), "无法分配剪贴板数据");
            let owned = Self(memory, bytes.len());
            let dst = GlobalLock(memory);
            ensure!(!dst.is_null(), "无法写入剪贴板数据");
            ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast(), bytes.len());
            GlobalUnlock(memory);
            Ok(owned)
        }
    }

    fn transfer(mut self, format: u32) -> Result<()> {
        ensure!(
            !unsafe { SetClipboardData(format, self.0) }.is_null(),
            "无法写入 Windows 剪贴板"
        );
        self.0 = ptr::null_mut();
        Ok(())
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let data = GlobalLock(self.0);
                if !data.is_null() {
                    use zeroize::Zeroize;
                    slice::from_raw_parts_mut(data.cast::<u8>(), self.1).zeroize();
                    GlobalUnlock(self.0);
                }
                GlobalFree(self.0);
            }
        }
    }
}
