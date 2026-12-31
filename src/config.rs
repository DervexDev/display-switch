use crate::{Profile, UsbDevice};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trigger {
    pub id: String,
    pub name: Option<String>,
    pub serial: Option<String>,
}

impl Trigger {
    pub fn parse(id: &str) -> Result<Self> {
        ensure!(
            id.len() == 9
                && id.as_bytes()[4] == b':'
                && id
                    .bytes()
                    .enumerate()
                    .all(|(i, b)| i == 4 || b.is_ascii_hexdigit()),
            "USB ID {id:?} must have four hex digits per part, like 1234:abcd"
        );
        Ok(Self {
            id: id.to_ascii_lowercase(),
            name: None,
            serial: None,
        })
    }

    pub fn matches(&self, device: &UsbDevice) -> bool {
        self.id.eq_ignore_ascii_case(&device.id())
            && self
                .serial
                .as_ref()
                .is_none_or(|s| Some(s) == device.serial.as_ref())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Monitor {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub profile: Profile,
    pub on_connect: String,
    pub on_disconnect: Option<String>,
}

impl Monitor {
    pub fn label(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }

    pub fn target(&self, present: bool) -> Option<&str> {
        if present {
            Some(&self.on_connect)
        } else {
            self.on_disconnect.as_deref()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub switch_on_start: bool,
    pub poll_ms: u64,
    pub debounce_ms: u64,
    pub retry_ms: u64,
    pub retries: u8,
    pub usb: Vec<Trigger>,
    pub monitors: Vec<Monitor>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            switch_on_start: true,
            poll_ms: 300,
            debounce_ms: 500,
            retry_ms: 1000,
            retries: 5,
            usb: vec![],
            monitors: vec![],
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (100..=10_000).contains(&self.poll_ms),
            "poll_ms must be 100 to 10000"
        );
        ensure!(self.debounce_ms <= 30_000, "debounce_ms must be 0 to 30000");
        ensure!(
            (100..=30_000).contains(&self.retry_ms),
            "retry_ms must be 100 to 30000"
        );
        ensure!(self.retries <= 30, "retries must be 0 to 30");
        ensure!(!self.usb.is_empty(), "Pick at least one USB trigger");
        for device in &self.usb {
            Trigger::parse(&device.id)?;
            ensure!(
                device.serial.as_ref().is_none_or(|s| !s.trim().is_empty()),
                "Empty USB serial"
            );
        }
        ensure!(!self.monitors.is_empty(), "Pick at least one display");
        let mut seen = HashSet::new();
        for m in &self.monitors {
            ensure!(!m.id.trim().is_empty(), "Empty monitor ID");
            ensure!(
                seen.insert(m.id.to_ascii_lowercase()),
                "Duplicate monitor {}",
                m.id
            );
            for input in [Some(&m.on_connect), m.on_disconnect.as_ref()]
                .into_iter()
                .flatten()
            {
                m.profile
                    .value(input)
                    .with_context(|| format!("Invalid input for {}", m.label()))?;
            }
        }
        Ok(())
    }

    pub fn present(&self, devices: &[UsbDevice]) -> bool {
        devices
            .iter()
            .any(|d| self.usb.iter().any(|trigger| trigger.matches(d)))
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).with_context(|| {
            format!(
                "Cannot read {}. Run 'display-switch setup' first.",
                path.display()
            )
        })?;
        let config: Self =
            toml::from_str(&text).with_context(|| format!("Cannot parse {}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let parent = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let mut tmp = NamedTempFile::new_in(parent)?;
        writeln!(
            tmp,
            "# Display Switch • This computer's inputs. Edit and save to reload."
        )?;
        writeln!(
            tmp,
            "# A connection means at least one listed USB device is present."
        )?;
        writeln!(
            tmp,
            "# Optional per monitor: on_disconnect = \"DisplayPort 1\""
        )?;
        write!(tmp, "{}", toml::to_string_pretty(self)?)?;
        tmp.as_file().sync_all()?;
        if path.try_exists()? {
            let backup = path.with_extension("toml.bak");
            ensure!(backup != path, "Choose a .toml filename");
            fs::copy(path, &backup)?;
            println!("Previous configuration saved to {}", backup.display());
        }
        tmp.persist(path)?;
        Ok(())
    }
}

pub fn default_path() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("No configuration directory")?
        .join("DisplaySwitch/config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switch_on_launch_defaults_to_on_but_respects_opt_out() {
        assert!(Config::default().switch_on_start);
        assert!(toml::from_str::<Config>("").unwrap().switch_on_start);
        assert!(
            !toml::from_str::<Config>("switch_on_start = false")
                .unwrap()
                .switch_on_start
        );
    }

    #[test]
    fn full_usb_identity_and_optional_serial() {
        let d = UsbDevice {
            vid: 0x1234,
            pid: 0xabcd,
            name: "Microphone".into(),
            serial: Some("X".into()),
        };
        let mut trigger = Trigger::parse("1234:ABCD").unwrap();
        assert!(trigger.matches(&d));
        trigger.serial = Some("Y".into());
        assert!(!trigger.matches(&d));
        assert!(Trigger::parse("0d8:5").is_err());
        assert!(Trigger::parse("000g:0000").is_err());
        assert!(Trigger::parse("0000+0005").is_err());
    }
    #[test]
    fn round_trip_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut c = Config::default();
        assert!(c.save(&path).is_err());
        c.usb.push(Trigger::parse("1234:abcd").unwrap());
        c.monitors.push(Monitor {
            id: r"\\?\DISPLAY#abc".into(),
            name: "Desk".into(),
            profile: Profile::Lg,
            on_connect: "HDMI 2".into(),
            on_disconnect: None,
        });
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), c);
        c.monitors[0].on_disconnect = Some("DP1".into());
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), c);
        assert!(
            Config::load(&path.with_extension("toml.bak"))
                .unwrap()
                .monitors[0]
                .on_disconnect
                .is_none()
        );
        c.monitors.push(c.monitors[0].clone());
        assert!(c.validate().is_err());
        c.monitors.pop();
        c.poll_ms = 0;
        assert!(c.validate().is_err());
        assert!(toml::from_str::<Config>("typo = true").is_err());
    }
}
