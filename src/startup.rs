//! Per-user Windows installation. Explorer starts the watcher through a
//! Startup shortcut and opens the settings window through the Start menu.
use anyhow::{Context, Result, bail, ensure};
use std::ffi::OsString;
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::CommandExt,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};
use windows::{
    Win32::{
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
        },
        UI::Shell::{
            FOLDERID_Programs, FOLDERID_Startup, IShellLinkW, KF_FLAG_DONT_VERIFY,
            SHGetKnownFolderPath, ShellLink,
        },
    },
    core::{GUID, HSTRING, Interface},
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::Threading::{
            CREATE_NO_WINDOW, CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent,
            WaitForSingleObject,
        },
    },
    core::w,
};

const WATCH_ARGS: &str = "watch --background";
const STOP_EVENT: *const u16 = w!(r"Local\dev.dervex.display-switch.stop");
static STOP: OnceLock<OwnedHandle> = OnceLock::new();

fn executable() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("Cannot locate Local AppData")?
        .join("DisplaySwitch")
        .join("display-switch.exe"))
}

// Only the installed background watcher publishes the event. An uninstall
// can never terminate an unrelated process or an open settings window.
pub fn background_init() -> Result<()> {
    ensure!(
        env::current_exe()?.canonicalize()? == executable()?.canonicalize()?,
        "Background mode is reserved for the installed watcher"
    );
    let handle = unsafe { CreateEventW(null(), 1, 0, STOP_EVENT) };
    if handle.is_null() {
        return Err(io::Error::last_os_error()).context("Cannot create watcher stop event");
    }
    let existing = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };
    let event = unsafe { OwnedHandle::from_raw_handle(handle) };
    ensure!(
        !existing && STOP.set(event).is_ok(),
        "Watcher already running"
    );
    Ok(())
}

pub fn wait_for_stop(poll_ms: u64) -> Result<bool> {
    let event = STOP.get().context("Watcher did not initialize")?;
    match unsafe { WaitForSingleObject(event.as_raw_handle(), poll_ms.try_into()?) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()).context("Cannot wait for watcher stop event"),
    }
}

fn watcher() -> Result<Option<OwnedHandle>> {
    let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, STOP_EVENT) };
    if !handle.is_null() {
        return Ok(Some(unsafe { OwnedHandle::from_raw_handle(handle) }));
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
        return Ok(None);
    }
    Err(err).context("Cannot check installed watcher")
}

fn stop() -> Result<()> {
    if let Some(event) = watcher()? {
        if unsafe { SetEvent(event.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error()).context("Cannot signal watcher");
        }
        // The named event disappears after the last open handle closes.
        drop(event);
        let deadline = Instant::now() + Duration::from_secs(8);
        while watcher()?.is_some() {
            ensure!(
                Instant::now() < deadline,
                "Watcher is still stopping. Try again shortly."
            );
            thread::sleep(Duration::from_millis(40));
        }
    }
    Ok(())
}

fn start(exe: &Path) -> Result<()> {
    let mut child = Command::new(exe)
        .args(WATCH_ARGS.split_whitespace())
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot start installed watcher")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            bail!("The watcher exited ({status}). Check watcher.log in the installation folder.");
        }
        if watcher()?.is_some() {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "The installed watcher has not started yet."
        );
        thread::sleep(Duration::from_millis(50));
    }
}

// Read the product identity without loading or running the old executable.
// winresource writes the neutral-language Unicode string table in build.rs.
fn is_ours(path: &Path) -> Result<bool> {
    let name = HSTRING::from(path);
    let len = unsafe { GetFileVersionInfoSizeW(&name, None) };
    if len == 0 {
        return Ok(false);
    }
    let mut buf = vec![0u32; (len as usize).div_ceil(4)];
    let mut value = null_mut();
    let mut count = 0;
    unsafe {
        GetFileVersionInfoW(&name, None, len, buf.as_mut_ptr().cast())?;
        let key = windows::core::w!(r"\StringFileInfo\000004b0\InternalName");
        if !VerQueryValueW(buf.as_ptr().cast(), key, &mut value, &mut count).as_bool()
            || value.is_null()
        {
            return Ok(false);
        }
        // For strings VerQueryValueW reports a UTF-16 character count.
        let id = std::slice::from_raw_parts(value.cast::<u16>(), count as usize);
        Ok(id
            .strip_suffix(&[0])
            .unwrap_or(id)
            .iter()
            .copied()
            .eq("dev.dervex.display-switch".encode_utf16()))
    }
}

struct Link {
    path: PathBuf,
    args: &'static str,
}

impl Link {
    fn new(folder: &GUID, name: &str, args: &'static str) -> Result<Self> {
        let path = unsafe {
            let raw = SHGetKnownFolderPath(folder, KF_FLAG_DONT_VERIFY, None)?;
            let dir = OsString::from_wide(raw.as_wide());
            CoTaskMemFree(Some(raw.0.cast()));
            PathBuf::from(dir).join(name)
        };
        Ok(Self { path, args })
    }

    fn shell_link() -> Result<IShellLinkW> {
        Ok(unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)? })
    }

    // Validate both target and arguments before altering either shortcut.
    fn exists(&self, exe: &Path) -> Result<bool> {
        if !self.path.try_exists()? {
            return Ok(false);
        }
        let link = Self::shell_link()?;
        let persist: IPersistFile = link.cast()?;
        let mut target = [0u16; 260];
        let mut arguments = [0u16; 260];
        unsafe {
            persist.Load(&HSTRING::from(self.path.as_path()), STGM_READ)?;
            link.GetPath(&mut target, null_mut(), 0)?;
            link.GetArguments(&mut arguments)?;
        }
        let string = |buf: &[u16]| OsString::from_wide(buf.split(|c| *c == 0).next().unwrap());
        let target = PathBuf::from(string(&target));
        // Explorer can expand an 8.3 directory name (e.g. RUNNER~1) when
        // saving a shortcut. Compare resolved files when spellings differ.
        // A missing target must still match the exact expected path.
        let same_target = target.as_os_str().eq_ignore_ascii_case(exe.as_os_str())
            || (target.is_absolute()
                && matches!(
                    (target.canonicalize(), exe.canonicalize()),
                    (Ok(actual), Ok(expected)) if actual == expected
                ));
        ensure!(
            !self.path.is_symlink() && same_target && string(&arguments) == self.args,
            "Another shortcut already uses {} (target {}, expected {})",
            self.path.display(),
            target.display(),
            exe.display()
        );
        Ok(true)
    }

    fn create(&self, exe: &Path) -> Result<()> {
        let dir = self.path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let stage = tempfile::Builder::new()
            .suffix(".lnk")
            .tempfile_in(dir)?
            .into_temp_path();
        let link = Self::shell_link()?;
        let persist: IPersistFile = link.cast()?;
        unsafe {
            link.SetPath(&HSTRING::from(exe))?;
            if !self.args.is_empty() {
                link.SetArguments(&HSTRING::from(self.args))?;
            }
            persist.Save(&HSTRING::from(stage.as_os_str()), false)?;
        }
        stage.persist_noclobber(&self.path)?;
        Ok(())
    }
}

struct Installation {
    exe: PathBuf,
    login: Link,
    menu: Link,
}

// Explorer's shortcut APIs need a COM apartment. Use a short-lived thread so
// opening settings through a GUI with its own COM setup is safe as well.
fn with_shell<T: Send>(f: impl FnOnce(Installation) -> Result<T> + Send) -> Result<T> {
    thread::scope(|scope| {
        scope
            .spawn(|| {
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
                struct Apartment;
                impl Drop for Apartment {
                    fn drop(&mut self) {
                        unsafe { CoUninitialize() };
                    }
                }
                let _apartment = Apartment;
                f(Installation {
                    exe: executable()?,
                    login: Link::new(&FOLDERID_Startup, "Display Switch Watcher.lnk", WATCH_ARGS)?,
                    menu: Link::new(&FOLDERID_Programs, "Display Switch.lnk", "")?,
                })
            })
            .join()
            .map_err(|_| anyhow::anyhow!("Windows shortcut operation failed"))?
    })
}

pub fn installed() -> Result<bool> {
    with_shell(|app| {
        Ok(app.exe.is_file()
            && !app.exe.is_symlink()
            && app.login.exists(&app.exe)?
            && is_ours(&app.exe)?)
    })
}

pub fn status() -> Result<String> {
    let login = if installed()? {
        "Startup shortcut installed"
    } else {
        "No startup shortcut"
    };
    let running = if watcher()?.is_some() {
        "running"
    } else {
        "stopped"
    };
    Ok(format!("{login}, watcher {running}"))
}

pub fn install() -> Result<()> {
    with_shell(|app| {
        let exe = &app.exe;
        ensure!(
            exe.as_os_str().encode_wide().count() < 260,
            "Windows shortcut path is too long"
        );
        let login = app.login.exists(exe)?;
        let menu = app.menu.exists(exe)?;
        let source = env::current_exe()?;
        let exists = exe.try_exists()?;
        ensure!(
            !exe.is_symlink() && (!exists || is_ours(exe)?),
            "An unrelated file already exists at {}",
            exe.display()
        );
        let same = exists && source.canonicalize()? == exe.canonicalize()?;
        let stage = if same {
            None
        } else {
            let dir = exe.parent().unwrap();
            fs::create_dir_all(dir)?;
            let stage = tempfile::NamedTempFile::new_in(dir)?.into_temp_path();
            fs::copy(source, &stage)?;
            Some(stage)
        };
        stop()?;
        if let Some(stage) = stage {
            let replace = if exists {
                stage.persist(exe)
            } else {
                stage.persist_noclobber(exe)
            };
            if let Err(e) = replace {
                if login && exists {
                    let _ = start(exe);
                }
                return Err(e).context(
                    "Cannot update the app. Close the installed settings window and retry.",
                );
            }
        }
        if !menu {
            app.menu.create(exe)?;
        }
        if !login {
            app.login.create(exe)?;
        }
        start(exe)
    })
}

pub fn uninstall() -> Result<()> {
    with_shell(|app| {
        let exe = &app.exe;
        let login = app.login.exists(exe)?;
        let menu = app.menu.exists(exe)?;
        let exists = exe.try_exists()?;
        ensure!(
            !exists || (!exe.is_symlink() && is_ours(exe)?),
            "Cannot verify ownership of {}",
            exe.display()
        );
        stop()?;
        if login {
            fs::remove_file(app.login.path)?;
        }
        if menu {
            fs::remove_file(app.menu.path)?;
        }
        if exists {
            // Windows can keep a running GUI executable locked. Startup and
            // both shortcuts are already gone even if this file must remain.
            if exe.canonicalize()? == env::current_exe()?.canonicalize()? {
                eprintln!(
                    "Windows keeps the open app at {} until you delete it after exit.",
                    exe.display()
                );
            } else {
                fs::remove_file(exe)
                    .context("Close the installed settings window and try again")?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_embedded_identity_before_replacement() -> Result<()> {
        assert!(is_ours(&env::current_exe()?)?);
        let temp = tempfile::tempdir()?;
        let other = temp.path().join("display-switch.exe");
        fs::write(&other, b"unrelated file")?;
        assert!(!is_ours(&other)?);
        Ok(())
    }

    #[test]
    fn shortcuts_distinguish_settings_from_watcher_and_reject_other_apps() -> Result<()> {
        with_shell(|_| {
            let temp = tempfile::tempdir()?;
            let exe = temp.path().join("Test & Żółć.exe");
            fs::write(&exe, [])?;
            for args in ["", WATCH_ARGS] {
                let path = temp.path().join(format!("Test {args}.lnk"));
                let link = Link { path, args };
                assert!(!link.exists(&exe)?);
                link.create(&exe)?;
                assert!(link.exists(&exe)?);
                assert!(link.exists(&exe.canonicalize()?)?);
                let other_exe = temp.path().join("other.exe");
                fs::write(&other_exe, [])?;
                assert!(link.exists(&other_exe).is_err());
                let other = Link {
                    path: link.path,
                    args: "other",
                };
                assert!(other.exists(&exe).is_err());
            }
            Ok(())
        })
    }
}
