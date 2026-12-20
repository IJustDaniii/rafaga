use std::path::Path;

/// Bytes libres para el usuario en el disco de `dir`; `u64::MAX` si no se puede saber.
#[allow(unsafe_code)]
pub fn free(dir: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut free = 0u64;
    // SAFETY: `wide` termina en cero y vive durante la llamada; `free` es un u64 válido.
    let result = unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None) };
    if result.is_ok() {
        free
    } else {
        u64::MAX
    }
}
