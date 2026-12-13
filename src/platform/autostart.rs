//! "Start with Windows" for the current user, through the registry `Run` key.

use std::io;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};

use super::windows::{UI_ACCESS_EXE, to_wide};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager and Settings record that the user turned a startup app off.
const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const VALUE_NAME: &str = crate::app::APP_ID;

/// Whether this copy of clink starts when the user signs in.
pub fn is_enabled() -> bool {
    launcher_path().is_ok_and(|exe| entry_enabled(RUN_KEY, APPROVED_KEY, &exe))
}

/// Make this copy of clink start, or stop starting, when the user signs in.
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    if enabled {
        set_entry(RUN_KEY, APPROVED_KEY, &launcher_path()?)
    } else {
        delete_value(RUN_KEY)
    }
}

/// The executable to start at sign-in: always `clink.exe`, which hands over to its UIAccess copy.
fn launcher_path() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if exe.file_name().is_some_and(|name| name == UI_ACCESS_EXE) {
        Ok(exe.with_file_name("clink.exe"))
    } else {
        Ok(exe)
    }
}

/// Starts in the tray without opening any window.
fn command_line(exe: &Path) -> String {
    format!("\"{}\" --background", exe.display())
}

fn entry_enabled(run_key: &str, approved_key: &str, exe: &Path) -> bool {
    let registered =
        read_string(run_key).is_some_and(|value| value.eq_ignore_ascii_case(&command_line(exe)));
    // An odd first byte means disabled; no value means never touched.
    let turned_off = read_binary(approved_key)
        .and_then(|data| data.first().copied())
        .is_some_and(|state| state % 2 == 1);
    registered && !turned_off
}

fn set_entry(run_key: &str, approved_key: &str, exe: &Path) -> io::Result<()> {
    let command = to_wide(&command_line(exe));
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            to_wide(run_key).as_ptr(),
            to_wide(VALUE_NAME).as_ptr(),
            REG_SZ,
            command.as_ptr().cast(),
            size_of_val(command.as_slice()) as u32,
        )
    })?;
    delete_value(approved_key)
}

fn delete_value(key: &str) -> io::Result<()> {
    match unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            to_wide(key).as_ptr(),
            to_wide(VALUE_NAME).as_ptr(),
        )
    } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        status => check(status),
    }
}

fn read_string(key: &str) -> Option<String> {
    let bytes = read_value(key, RRF_RT_REG_SZ)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .take_while(|&unit| unit != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn read_binary(key: &str) -> Option<Vec<u8>> {
    read_value(key, RRF_RT_REG_BINARY)
}

/// Read the raw bytes of clink's value under `key`, or `None` if missing or of another type.
fn read_value(key: &str, type_filter: u32) -> Option<Vec<u8>> {
    let (key, name) = (to_wide(key), to_wide(VALUE_NAME));
    let query = |data: *mut u8, size: &mut u32| unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            type_filter,
            null_mut(),
            data.cast(),
            size,
        )
    };
    let mut size = 0;
    if query(null_mut(), &mut size) != ERROR_SUCCESS {
        return None;
    }
    let mut data = vec![0; size as usize];
    if query(data.as_mut_ptr(), &mut size) != ERROR_SUCCESS {
        return None;
    }
    data.truncate(size as usize);
    Some(data)
}

fn check(status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::{REG_BINARY, RegDeleteTreeW};

    use super::*;

    /// Scratch registry keys, so tests never touch the user's real startup apps.
    struct TestKeys {
        root: String,
        run: String,
        approved: String,
    }

    impl TestKeys {
        fn new() -> Self {
            let root = format!(r"Software\clink-test-{}", uuid::Uuid::new_v4());
            Self {
                run: format!(r"{root}\Run"),
                approved: format!(r"{root}\Approved"),
                root,
            }
        }

        fn set_approved(&self, data: &[u8]) {
            check(unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    to_wide(&self.approved).as_ptr(),
                    to_wide(VALUE_NAME).as_ptr(),
                    REG_BINARY,
                    data.as_ptr().cast(),
                    data.len() as u32,
                )
            })
            .unwrap();
        }
    }

    impl Drop for TestKeys {
        fn drop(&mut self) {
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, to_wide(&self.root).as_ptr()) };
        }
    }

    #[test]
    fn registers_and_unregisters_this_executable() {
        let keys = TestKeys::new();
        let exe = Path::new(r"C:\Programs with spaces\clink.exe");
        let enabled = |exe| entry_enabled(&keys.run, &keys.approved, exe);

        assert!(!enabled(exe));
        set_entry(&keys.run, &keys.approved, exe).unwrap();
        assert!(enabled(exe));
        assert!(!enabled(Path::new(r"C:\elsewhere\clink.exe")));
        assert_eq!(
            read_string(&keys.run).as_deref(),
            Some(r#""C:\Programs with spaces\clink.exe" --background"#)
        );

        delete_value(&keys.run).unwrap();
        assert!(!enabled(exe));
        delete_value(&keys.run).expect("deleting twice is not an error");
    }

    #[test]
    fn respects_and_overrides_task_manager() {
        let keys = TestKeys::new();
        let exe = Path::new(r"C:\clink.exe");
        set_entry(&keys.run, &keys.approved, exe).unwrap();

        keys.set_approved(&[2, 0, 0, 0]);
        assert!(entry_enabled(&keys.run, &keys.approved, exe));
        keys.set_approved(&[3, 0, 0, 0]);
        assert!(!entry_enabled(&keys.run, &keys.approved, exe));

        set_entry(&keys.run, &keys.approved, exe).unwrap();
        assert!(entry_enabled(&keys.run, &keys.approved, exe));
    }
}
