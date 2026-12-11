//! "Start with the computer": an XDG autostart entry on Linux, the Run key on Windows.

/// Turn starting at login on or off.
pub fn set(on: bool) {
    if let Err(e) = imp::set(on) {
        tracing::warn!("autostart: {e}");
        crate::app::app().main.set_message(format!("Could not change starting with the computer: {e}").into());
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::PathBuf;

    fn entry() -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(config.join("autostart").join("crazy-diamond.desktop"))
    }

    pub fn set(on: bool) -> std::io::Result<()> {
        let Some(path) = entry() else { return Ok(()) };
        if !on {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let exe = std::env::current_exe()?;
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(
            &path,
            format!(
                "[Desktop Entry]\nType=Application\nName=Crazy Diamond\nExec=\"{}\" --background\nIcon=crazy-diamond\nX-GNOME-Autostart-enabled=true\n",
                exe.display()
            ),
        )
    }
}

#[cfg(windows)]
mod imp {
    use std::process::Command;

    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

    pub fn set(on: bool) -> std::io::Result<()> {
        let mut cmd = Command::new("reg");
        if on {
            let exe = std::env::current_exe()?;
            cmd.args(["add", KEY, "/v", "CrazyDiamond", "/t", "REG_SZ", "/f", "/d"])
                .arg(format!("\"{}\" --background", exe.display()));
        } else {
            cmd.args(["delete", KEY, "/v", "CrazyDiamond", "/f"]);
        }
        let _ = cmd.status()?;
        Ok(())
    }
}
