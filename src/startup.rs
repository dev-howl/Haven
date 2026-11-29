//! Per-user startup registration. The operating system owns the enabled state.
use std::io;

#[cfg(target_os = "macos")]
mod platform {
    use super::io;
    use std::{fs, path::PathBuf};

    fn agent() -> io::Result<PathBuf> {
        let home = std::env::var_os("HOME")
            .ok_or_else(|| io::Error::other("Home folder unavailable"))?;
        Ok(PathBuf::from(home).join("Library/LaunchAgents/com.haven.player.startup.plist"))
    }

    pub fn is_enabled() -> bool {
        agent().is_ok_and(|path| path.is_file())
    }

    pub fn set_enabled(enabled: bool) -> io::Result<()> {
        let path = agent()?;
        if !enabled {
            return match fs::remove_file(path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            };
        }

        let executable = std::env::current_exe()?;
        let bundle = executable.ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
            .ok_or_else(|| io::Error::other("Launch Haven from its installed app bundle"))?;
        let bundle = bundle.to_str()
            .ok_or_else(|| io::Error::other("App path is not valid Unicode"))?
            .replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let plist = format!(r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>com.haven.player.startup</string>
<key>ProgramArguments</key><array>
<string>/usr/bin/open</string><string>{bundle}</string>
</array>
<key>RunAtLoad</key><true/>
</dict></plist>
"#);
        fs::create_dir_all(path.parent().unwrap())?;
        let pending = path.with_extension("tmp");
        fs::write(&pending, plist)?;
        fs::rename(pending, path)
    }
}

#[cfg(windows)]
mod platform {
    use super::io;
    use std::{ffi::OsString, os::windows::process::CommandExt, process::Command};

    fn registry(action: &str) -> Command {
        let mut command = Command::new("reg.exe");
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        command.args([action, r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "Haven"]);
        command
    }

    pub fn is_enabled() -> bool {
        registry("query").output().is_ok_and(|result| result.status.success())
    }

    pub fn set_enabled(enabled: bool) -> io::Result<()> {
        let result = if enabled {
            let mut executable = OsString::from("\"");
            executable.push(std::env::current_exe()?);
            executable.push("\"");
            registry("add").args(["/t", "REG_SZ", "/f", "/d"]).arg(executable).output()?
        } else {
            registry("delete").arg("/f").output()?
        };
        if result.status.success() || (!enabled && !is_enabled()) {
            Ok(())
        } else {
            Err(io::Error::other("Could not update Windows startup registration"))
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::io;
    pub fn is_enabled() -> bool { false }
    pub fn set_enabled(_: bool) -> io::Result<()> {
        Err(io::Error::other("Startup is unavailable on this platform"))
    }
}

pub use platform::{is_enabled, set_enabled};
