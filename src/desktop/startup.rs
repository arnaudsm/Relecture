use anyhow::Result;

pub const BACKGROUND_ARGUMENT: &str = "--background";

#[cfg(target_os = "linux")]
pub async fn set_enabled(enabled: bool, parent: Option<ashpd::WindowIdentifier>) -> Result<bool> {
    use ashpd::desktop::background::Background;

    if relecture::config::is_flatpak() {
        let response = Background::request()
            .identifier(parent)
            .reason("Start Relecture in the background when you sign in.")
            .auto_start(enabled)
            .dbus_activatable(false)
            .command(["relecture", BACKGROUND_ARGUMENT])
            .send()
            .await?
            .response()?;
        return Ok(response.auto_start());
    }

    let path = gtk::glib::user_config_dir()
        .join("autostart")
        .join(format!("{}.desktop", relecture::config::ID));
    write_desktop_entry(&path, enabled, std::env::current_exe)?;
    Ok(enabled)
}

#[cfg(target_os = "linux")]
fn write_desktop_entry(
    path: &std::path::Path,
    enabled: bool,
    executable: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
) -> Result<()> {
    use anyhow::Context;
    use std::{fs, io::Write};

    if !enabled {
        return Ok(fs::remove_file(path).or_else(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(error)
            }
        })?);
    }

    let executable = executable()?;
    let executable = executable.to_str().context("Invalid executable path")?;
    // Desktop Entry Exec has its own quoting rules and percent field codes.
    let escaped = executable
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
        .replace('%', "%%");
    let entry = gtk::glib::KeyFile::new();
    entry.set_string("Desktop Entry", "Type", "Application");
    entry.set_string("Desktop Entry", "Name", "Relecture");
    entry.set_string(
        "Desktop Entry",
        "Exec",
        &format!("\"{escaped}\" {BACKGROUND_ARGUMENT}"),
    );
    let directory = path.parent().context("Missing autostart directory")?;
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(entry.to_data().as_bytes())?;
    temporary.persist(path)?;
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn set_enabled(enabled: bool) -> Result<bool> {
    use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW},
    };

    let wide = |text: &str| {
        OsStr::new(text)
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let name = wide("Relecture");
    let status = if enabled {
        let executable = std::env::current_exe()?;
        let command = ['"' as u16]
            .into_iter()
            .chain(executable.as_os_str().encode_wide())
            .chain(wide(&format!("\" {BACKGROUND_ARGUMENT}")))
            .collect::<Vec<_>>();
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                command.as_ptr().cast(),
                (command.len() * size_of::<u16>()) as u32,
            )
        }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) }
    };
    if status != ERROR_SUCCESS && (enabled || status != ERROR_FILE_NOT_FOUND) {
        return Err(io::Error::from_raw_os_error(status as i32).into());
    }
    Ok(enabled)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_passes_background_flag_and_can_be_removed_twice() {
        let root = tempfile::tempdir().unwrap();
        let entry = root.path().join("autostart/relecture.desktop");
        write_desktop_entry(&entry, true, || Ok("/opt/Relecture 100%/relecture".into())).unwrap();
        let data = std::fs::read_to_string(&entry).unwrap();
        assert!(data.contains("Exec=\"/opt/Relecture 100%%/relecture\" --background"));
        for _ in 0..2 {
            write_desktop_entry(&entry, false, || unreachable!()).unwrap();
            assert!(!entry.exists());
        }
    }
}
