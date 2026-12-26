//! Narrow Windows boundary for file selection, entropy and registered URL handlers.
use std::path::PathBuf;
use std::ptr::{null, null_mut};

use anyhow::{Result, ensure};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
};
use windows_sys::Win32::UI::{
    Controls::Dialogs as dialogs, Shell::ShellExecuteW, WindowsAndMessaging as wm,
};

/// Encode a temporary Windows string.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Generate a fresh capability for this session only.
pub(super) fn token() -> Result<String> {
    let mut bytes = [0u8; 32];
    // SAFETY: The system provider fills the exact writable buffer length.
    let status = unsafe {
        BCryptGenRandom(
            null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    ensure!(status == 0, "system random generator unavailable");
    Ok(blake3::Hash::from(bytes).to_hex().to_string())
}

/// Open only application-built URLs. No shell command line is constructed.
pub(super) fn open(url: &str) -> Result<()> {
    // SAFETY: The URL buffer is valid until the synchronous call returns.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            null(),
            wide(url).as_ptr(),
            null(),
            null(),
            wm::SW_SHOWNORMAL,
        )
    };
    ensure!(result as usize > 32, "missingEditor");
    Ok(())
}

/// Keep the current directory stable while the user chooses a trusted file.
pub(super) fn pick(kind: &str, locale: &str) -> Option<PathBuf> {
    let all = if locale == "ja" {
        "すべてのファイル"
    } else {
        "All files"
    };
    let filter = match kind {
        "database" => wide(&format!("SQLite\0*.db;*.sqlite;*.sqlite3\0{all}\0*.*\0")),
        "asset" => wide("Blueprint\0*.uasset\0"),
        _ => wide(&format!(
            "Unreal / C++\0*.uproject;*.uplugin;*.cpp;*.h\0{all}\0*.*\0"
        )),
    };
    let mut buffer = vec![0u16; 32768];
    let mut options = dialogs::OPENFILENAMEW {
        lStructSize: size_of::<dialogs::OPENFILENAMEW>() as u32,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        Flags: dialogs::OFN_FILEMUSTEXIST | dialogs::OFN_NOCHANGEDIR | dialogs::OFN_EXPLORER,
        ..Default::default()
    };
    // SAFETY: The buffers outlive the modal call.
    if unsafe { dialogs::GetOpenFileNameW(&mut options) } == 0 {
        return None;
    }
    let end = buffer.iter().position(|unit| *unit == 0)?;
    Some(PathBuf::from(String::from_utf16_lossy(&buffer[..end])))
}

/// Show startup errors for double-click launches.
pub(super) fn error(message: &str) {
    // SAFETY: Both strings remain valid for the modal call.
    unsafe {
        wm::MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide("UnrealCodeGraph").as_ptr(),
            wm::MB_ICONERROR,
        );
    }
}
