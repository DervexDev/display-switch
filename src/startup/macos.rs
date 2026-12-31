//! Install a personal copy and run its background watcher in the user's GUI session.
use anyhow::{Context, Result, bail, ensure};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, io};
use tempfile::tempdir_in;

const LABEL: &str = "dev.dervex.display-switch";
const EXE: &str = "Contents/MacOS/display-switch";

struct Paths {
    app: PathBuf,
    dev: PathBuf,
    agent: PathBuf,
}

fn run(cmd: &mut Command) -> Result<String> {
    let output = cmd
        .output()
        .with_context(|| format!("Cannot run {:?}", cmd.get_program()))?;
    ensure!(
        output.status.success(),
        "{:?} failed ({}): {}",
        cmd.get_program(),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

// Do not follow a link at a destination, including a dangling one.
fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            ensure!(
                !m.is_symlink(),
                "Refusing to modify a symlink at {}",
                path.display()
            );
            Ok(Some(m))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Cannot inspect {}", path.display())),
    }
}

// This app contains no frameworks or plug-ins. Never recursively replace a
// bundle that acquired extra user files, or a link into some other location.
fn check_bundle(app: &Path) -> Result<()> {
    ensure!(
        metadata(app)?.is_some_and(|m| m.is_dir()),
        "Missing app at {}",
        app.display()
    );
    for subdir in [
        "",
        "Contents",
        "Contents/MacOS",
        "Contents/Resources",
        "Contents/_CodeSignature",
    ] {
        let dir = app.join(subdir);
        if metadata(&dir)?.is_none() && subdir == "Contents/_CodeSignature" {
            continue;
        }
        for item in fs::read_dir(&dir)? {
            let item = item?;
            let path = item.path();
            let rel = path
                .strip_prefix(app)?
                .to_str()
                .context("Unexpected bundle filename")?;
            let ty = item.file_type()?;
            let expected = match rel {
                "Contents"
                | "Contents/MacOS"
                | "Contents/Resources"
                | "Contents/_CodeSignature" => ty.is_dir(),
                EXE
                | "Contents/Info.plist"
                | "Contents/Resources/AppIcon.icns"
                | "Contents/_CodeSignature/CodeResources"
                | "Contents/PkgInfo" => ty.is_file(),
                _ => item.file_name() == ".DS_Store" && ty.is_file(),
            };
            ensure!(
                expected,
                "Unexpected item in Display Switch: {}",
                path.display()
            );
        }
    }
    let id = run(Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleIdentifier", "raw"])
        .arg(app.join("Contents/Info.plist")))?;
    ensure!(
        id == LABEL && app.join(EXE).is_file(),
        "Unrecognized application at {}",
        app.display()
    );
    Ok(())
}

fn program(target: &Path) -> PathBuf {
    if target.extension().is_some_and(|s| s == "app") {
        target.join(EXE)
    } else {
        target.to_owned()
    }
}

// Record the copied item's inode outside the signed bundle. A user who
// placed the original app in ~/Applications keeps that app on uninstall.
fn plist(target: &Path, owned: Option<u64>) -> Result<String> {
    let exe = program(target);
    let exe = exe
        .to_str()
        .context("Non-UTF-8 executable path")?
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let receipt = owned
        .map(|id| format!("<!-- copy {id} -->\n"))
        .unwrap_or_default();
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
{receipt}<plist version="1.0">
<dict>
    <key>Label</key><string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>watch</string>
        <string>--background</string>
    </array>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
</dict>
</plist>
"#
    ))
}

// Keep the old file or bundle on the same volume until the next step succeeds.
fn replace(path: &Path, new: Option<&Path>, next: impl FnOnce() -> Result<()>) -> Result<()> {
    let backup = tempdir_in(path.parent().unwrap())?;
    let old = backup.path().join("previous");
    let had_old = metadata(path)?.is_some();
    if had_old {
        fs::rename(path, &old)?;
    }
    let mut moved = false;
    let result = (|| {
        if let Some(new) = new {
            fs::rename(new, path)?;
            moved = true;
        }
        next()
    })();
    if let Err(failure) = result {
        let rollback = (|| -> io::Result<()> {
            if moved {
                fs::rename(path, new.unwrap())?;
            }
            if had_old {
                fs::rename(&old, path)?;
            }
            Ok(())
        })();
        if let Err(err) = rollback {
            bail!(
                "{failure:#}. Restore failed ({err}). Backup kept at {}",
                backup.keep().display()
            );
        }
        return Err(failure);
    }
    Ok(())
}

impl Paths {
    fn new(home: &Path) -> Result<Self> {
        let paths = Self {
            app: home.join("Applications/Display Switch.app"),
            dev: home.join("Library/Application Support/DisplaySwitch/display-switch"),
            agent: home
                .join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist")),
        };
        for path in [&paths.app, &paths.dev, &paths.agent] {
            for dir in path.ancestors().skip(1).take_while(|p| *p != home) {
                metadata(dir)?;
            }
        }
        Ok(paths)
    }

    fn current() -> Result<Self> {
        Self::new(&dirs::home_dir().context("Cannot locate the home directory")?)
    }

    fn registration(&self) -> Result<Option<(&Path, bool)>> {
        let Some(m) = metadata(&self.agent)? else {
            return Ok(None);
        };
        ensure!(
            m.is_file(),
            "Invalid login file at {}",
            self.agent.display()
        );
        let xml = fs::read_to_string(&self.agent)?;
        let receipt = xml
            .lines()
            .nth(1)
            .and_then(|line| line.strip_prefix("<!-- copy "))
            .and_then(|s| s.strip_suffix(" -->"))
            .and_then(|s| s.parse().ok());
        for path in [&self.app, &self.dev] {
            if xml == plist(path, receipt)? {
                let owned = metadata(path)?.is_some_and(|m| receipt == Some(m.ino()));
                return Ok(Some((path, owned)));
            }
        }
        bail!(
            "Unrecognized LaunchAgent at {}. Its contents were preserved.",
            self.agent.display()
        )
    }

    // Stop only after all copies have been staged and validated.
    fn change(&self, source: Option<&Path>, service: impl Fn(bool) -> Result<()>) -> Result<()> {
        let previous = self.registration()?;
        if let Some((old, true)) = previous {
            if old == self.app {
                check_bundle(old)?;
            } else {
                ensure!(old.is_file(), "Invalid executable at {}", old.display());
            }
        }
        let Some(exe) = source else {
            if previous.is_none() {
                return Ok(());
            }
            service(false)?;
            return replace(&self.agent, None, || {
                if let Some((old, true)) = previous {
                    replace(old, None, || Ok(()))?;
                }
                Ok(())
            });
        };
        let (src, dest) = match exe.ancestors().nth(3) {
            Some(app) if exe.ends_with(EXE) && app.extension().is_some_and(|s| s == "app") => {
                check_bundle(app)?;
                (app, &self.app)
            }
            _ => (exe, &self.dev),
        };
        let current = metadata(dest)?;
        let in_place = current.is_some() && dest.canonicalize()? == src.canonicalize()?;
        let owned = previous == Some((dest.as_path(), true));
        ensure!(
            current.is_none() || in_place || owned,
            "An existing item at {} was preserved. Move it first or open that copy.",
            dest.display()
        );
        let parent = dest.parent().unwrap();
        fs::create_dir_all(parent)?;
        fs::create_dir_all(self.agent.parent().unwrap())?;
        let staging = tempdir_in(parent)?;
        let copy = staging.path().join(dest.file_name().unwrap());
        let receipt = if !in_place {
            if dest == &self.app {
                run(Command::new("/usr/bin/ditto").arg(src).arg(&copy))?;
                check_bundle(&copy)?;
            } else {
                fs::copy(src, &copy)?;
            }
            Some(fs::metadata(&copy)?.ino())
        } else if owned {
            Some(fs::metadata(dest)?.ino())
        } else {
            None
        };
        let agent_dir = tempdir_in(self.agent.parent().unwrap())?;
        let new_agent = agent_dir.path().join("new.plist");
        fs::write(&new_agent, plist(dest, receipt)?)?;
        fs::set_permissions(&new_agent, fs::Permissions::from_mode(0o600))?;
        service(false)?;
        let register = || replace(&self.agent, Some(&new_agent), || service(true));
        let update = || {
            if in_place {
                register()
            } else {
                replace(dest, Some(&copy), register)
            }
        };
        if let Some((old, true)) = previous
            && old != dest
        {
            replace(old, None, update)
        } else {
            update()
        }
    }
}

fn domain() -> Result<String> {
    let uid = run(Command::new("/usr/bin/id").arg("-u"))?.parse::<u32>()?;
    Ok(format!("gui/{uid}"))
}

fn loaded(service: &str) -> Result<bool> {
    let output = Command::new("/bin/launchctl")
        .args(["print", service])
        .output()?;
    ensure!(
        output.status.success() || output.status.code() == Some(113),
        "Cannot inspect {service}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.status.success())
}

fn change(source: Option<&Path>) -> Result<()> {
    let paths = Paths::current()?;
    let domain = domain()?;
    let name = format!("{domain}/{LABEL}");
    let active = loaded(&name)?;
    ensure!(
        !active || paths.registration()?.is_some(),
        "Another login service uses {LABEL}"
    );
    let service = |start| -> Result<()> {
        if start {
            run(Command::new("/bin/launchctl").args(["enable", &name]))?;
            run(Command::new("/bin/launchctl")
                .args(["bootstrap", &domain])
                .arg(&paths.agent))?;
        } else if active {
            run(Command::new("/bin/launchctl").args(["bootout", &name]))?;
        }
        Ok(())
    };
    let result = paths.change(source, service);
    if result.is_err() && active && !loaded(&name)? {
        service(true).context("Failed to restart the previous login watcher")?;
    }
    result
}

pub fn install() -> Result<()> {
    change(Some(&env::current_exe()?))
}

pub fn uninstall() -> Result<()> {
    change(None)
}

pub fn installed() -> Result<bool> {
    Ok(Paths::current()?
        .registration()?
        .is_some_and(|(path, _)| program(path).is_file()))
}

pub fn status() -> Result<String> {
    let paths = Paths::current()?;
    let state = match (
        paths.registration()?,
        loaded(&format!("{}/{LABEL}", domain()?))?,
    ) {
        (None, false) => "Not installed",
        (None, true) => "LaunchAgent loaded, login file missing",
        (Some((path, _)), _) if !program(path).is_file() => {
            "LaunchAgent installed, executable missing"
        }
        (Some(_), false) => "LaunchAgent installed, not loaded",
        (Some(_), true) => "LaunchAgent installed and loaded",
    };
    Ok(state.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn bundle(app: &Path) -> Result<PathBuf> {
        for sub in ["MacOS", "Resources", "_CodeSignature"] {
            fs::create_dir_all(app.join("Contents").join(sub))?;
        }
        let info = format!(
            r#"<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{LABEL}</string></dict></plist>"#
        );
        fs::write(app.join("Contents/Info.plist"), info)?;
        fs::write(app.join("Contents/Resources/AppIcon.icns"), "icon")?;
        fs::write(
            app.join("Contents/_CodeSignature/CodeResources"),
            "signature",
        )?;
        fs::write(app.join(EXE), "first")?;
        Ok(app.join(EXE))
    }

    #[test]
    fn bundle_plist_update_rollback_and_uninstall() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = Paths::new(&temp.path().join("Mike & Pat <local>"))?;
        let src = bundle(&temp.path().join("Download.app"))?;
        paths.change(Some(&src), |_| Ok(()))?;
        let original = fs::read(&paths.agent)?;
        run(Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&paths.agent))?;
        let args = run(Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments", "json", "-o", "-"])
            .arg(&paths.agent))?;
        assert!(args.contains("watch") && args.contains("--background"));
        assert_eq!(
            fs::read(paths.app.join("Contents/_CodeSignature/CodeResources"))?,
            b"signature"
        );
        assert_eq!(
            fs::read(paths.app.join("Contents/Resources/AppIcon.icns"))?,
            b"icon"
        );
        fs::write(&src, "second")?;
        let update = paths.change(Some(&src), |start| {
            ensure!(!start, "simulated bootstrap failure");
            Ok(())
        });
        assert!(update.is_err());
        assert_eq!(fs::read(&paths.agent)?, original);
        assert_eq!(fs::read(paths.app.join(EXE))?, b"first");
        paths.change(Some(&src), |_| Ok(()))?;
        assert_eq!(fs::read(paths.app.join(EXE))?, b"second");
        paths.change(Some(&paths.app.join(EXE)), |_| Ok(()))?;
        paths.change(None, |_| Ok(()))?;
        assert!(!paths.agent.exists() && !paths.app.exists() && src.exists());
        Ok(())
    }

    #[test]
    fn keeps_an_original_already_in_applications() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = Paths::new(temp.path())?;
        let src = bundle(&paths.app)?;
        paths.change(Some(&src), |_| Ok(()))?;
        paths.change(None, |_| Ok(()))?;
        assert!(src.is_file());
        Ok(())
    }

    #[test]
    fn refuses_collisions_symlinks_and_unrelated_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = Paths::new(temp.path())?;
        let src = bundle(&temp.path().join("Download.app"))?;
        fs::create_dir_all(paths.app.parent().unwrap())?;
        symlink(src.ancestors().nth(3).unwrap(), &paths.app)?;
        assert!(
            paths
                .change(Some(&src), |_| panic!("unexpected launch"))
                .is_err()
        );
        fs::remove_file(&paths.app)?;
        fs::write(&paths.app, "unrelated")?;
        assert!(
            paths
                .change(Some(&src), |_| panic!("unexpected launch"))
                .is_err()
        );
        assert_eq!(fs::read(&paths.app)?, b"unrelated");
        fs::remove_file(&paths.app)?;
        paths.change(Some(&src), |_| Ok(()))?;
        let extra = paths.app.join("notes.txt");
        fs::write(&extra, "keep")?;
        assert!(paths.change(None, |_| panic!("unexpected unload")).is_err());
        assert_eq!(fs::read(extra)?, b"keep");
        Ok(())
    }

    #[test]
    fn development_binary_uses_application_support() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = Paths::new(temp.path())?;
        let src = temp.path().join("binary");
        fs::write(&src, "development")?;
        paths.change(Some(&src), |_| Ok(()))?;
        assert_eq!(fs::read(&paths.dev)?, b"development");
        assert!(!paths.app.exists());
        paths.change(None, |_| Ok(()))?;
        assert!(!paths.dev.exists() && src.is_file());
        Ok(())
    }
}
