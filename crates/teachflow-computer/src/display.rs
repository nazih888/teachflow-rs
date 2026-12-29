//! A second display that is not shown anywhere.
//!
//! The mini browser shows Chrome inside the Teachflow window, so Chrome's own
//! windows must not appear next to it. Many chats refuse Chrome's windowless
//! mode, so on Linux it runs normally on a display of its own (Xvfb).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// Larger than any window Teachflow opens on it.
const SCREEN: &str = "2200x1700x24";

pub struct HiddenDisplay {
    /// Stops the display when this is dropped; `None` for a display that
    /// belongs to somebody else.
    _server: Option<Child>,
    number: u32,
    key_file: PathBuf,
}

pub fn find_xvfb() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .chain([PathBuf::from("/usr/bin")])
        .map(|dir| dir.join("Xvfb"))
        .find(|path| path.is_file())
}

/// One entry of an X authority file: any display, `MIT-MAGIC-COOKIE-1`.
fn authority_entry(key: &[u8; 16]) -> Vec<u8> {
    const NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";
    let mut entry = vec![0xff, 0xff, 0, 0, 0, 0];
    for part in [NAME, &key[..]] {
        entry.extend((part.len() as u16).to_be_bytes());
        entry.extend(part);
    }
    entry
}

impl HiddenDisplay {
    /// Start it, or say why that is not possible.
    pub async fn start(state_dir: &Path) -> Result<Self, String> {
        Self::start_sized(state_dir, 2200, 1700).await
    }

    /// A display of this size, for programs that open windows on it.
    pub async fn start_sized(state_dir: &Path, width: u32, height: u32) -> Result<Self, String> {
        let program = find_xvfb().ok_or("Xvfb is not installed")?;
        let screen = if (width, height) == (2200, 1700) {
            SCREEN.to_string()
        } else {
            format!("{width}x{height}x24")
        };
        // Without a key, every program of every user here could look at the
        // display and type into it.
        let key_file = state_dir.join("display-key");
        write_private(&key_file, &authority_entry(uuid::Uuid::new_v4().as_bytes()))
            .map_err(|e| format!("cannot write {}: {e}", key_file.display()))?;
        let mut command = Command::new(program);
        command
            .args(["-displayfd", "1", "-screen", "0", &screen, "-nolisten", "tcp", "-noreset", "-auth"])
            .arg(&key_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        end_with_parent(&mut command);
        let mut server = command.spawn().map_err(|e| format!("cannot start Xvfb: {e}"))?;
        let output = server.stdout.take().ok_or("Xvfb has no output")?;
        let mut line = String::new();
        let mut output = BufReader::new(output);
        match tokio::time::timeout(Duration::from_secs(8), output.read_line(&mut line)).await {
            Ok(Ok(_)) => {}
            _ => return Err("Xvfb did not start".into()),
        }
        let number = line
            .trim()
            .parse()
            .map_err(|_| "Xvfb ended before it had a display".to_string())?;
        Ok(Self {
            _server: Some(server),
            number,
            key_file,
        })
    }

    /// A display that somebody else started (the browser's own).
    pub fn adopted(number: u32, key_file: PathBuf) -> Self {
        Self { _server: None, number, key_file }
    }

    pub fn number(&self) -> u32 {
        self.number
    }

    pub fn key_file(&self) -> &Path {
        &self.key_file
    }

    /// Make a program use this display.
    pub fn apply_to(&self, command: &mut Command) {
        command
            .env("DISPLAY", format!(":{}", self.number))
            .env("XAUTHORITY", &self.key_file)
            .env_remove("WAYLAND_DISPLAY");
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

/// Let the system stop a helper when Teachflow itself ends without cleaning up.
/// A browser that is left behind keeps its profile locked.
pub(crate) fn end_with_parent(command: &mut Command) {
    #[cfg(target_os = "linux")]
    // SAFETY: prctl() with these arguments is a plain system call, which is
    // allowed between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as libc::c_ulong);
            Ok(())
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_has_the_format_x_programs_expect() {
        let entry = authority_entry(&[7; 16]);
        assert_eq!(entry[..6], [0xff, 0xff, 0, 0, 0, 0]);
        assert_eq!(entry[6..8], [0, 18]);
        assert_eq!(&entry[8..26], b"MIT-MAGIC-COOKIE-1");
        assert_eq!(entry[26..28], [0, 16]);
        assert_eq!(entry[28..], [7; 16]);
    }
}
