use crate::{
    config::{Config, Monitor},
    platform,
};
use anyhow::{Context, Result, ensure};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub fn log_path() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("Cannot locate application data folder")?
        .join("DisplaySwitch/watcher.log"))
}

struct Log(Option<PathBuf>);

impl Log {
    fn line(&self, message: impl std::fmt::Display) {
        let Some(path) = &self.0 else {
            println!("{message}");
            return;
        };
        let stamp = OffsetDateTime::now_utc()
            .replace_nanosecond(0)
            .unwrap()
            .format(&Rfc3339)
            .unwrap_or_default();
        if path.metadata().is_ok_and(|m| m.len() >= 1_000_000) {
            let _ = fs::rename(path, path.with_extension("log.1"));
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{stamp}  {message}");
        }
    }
}

fn lock(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))?;
    // launchctl can finish a bootout while the previous watcher is still
    // closing its handles. Allow a short handoff, never two active writers.
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e).context("Cannot lock this configuration. Is another watcher running? Use 'watch --dry-run' to observe it."),
        }
    }
}

fn apply(m: &Monitor, present: bool, dry_run: bool) -> Result<String> {
    let Some(input) = m.target(present) else {
        return Ok("No action".into());
    };
    let value = m.profile.value(input)?;
    let description = format!(
        "{} → {} [{}, VCP 0x{:02X}]",
        m.label(),
        m.profile.describe(value),
        m.profile,
        m.profile.vcp()
    );
    if dry_run {
        platform::check_output(&m.id, m.profile)
            .context("Check the cable and saved monitor ID with 'list'")?;
        Ok(format!("Would send    {description}"))
    } else {
        platform::set_input(&m.id, m.profile, value)?;
        Ok(format!("Sent    {description}"))
    }
}

pub fn switch(config: &Config, present: bool, dry_run: bool) -> Result<()> {
    let mut failures = 0;
    let mut actions = 0;
    for m in &config.monitors {
        if m.target(present).is_none() {
            continue;
        }
        actions += 1;
        match apply(m, present, dry_run) {
            Ok(msg) => println!("{msg}"),
            Err(e) => {
                failures += 1;
                eprintln!("{}    {e:#}", m.label());
            }
        }
    }
    if actions == 0 {
        println!("No switch configured for that event.");
    }
    ensure!(failures == 0, "{failures} monitor(s) unavailable");
    Ok(())
}

#[derive(Default)]
struct State {
    // Only successful USB snapshots reach observe(). A failed enumeration
    // must not be interpreted as disconnecting the KVM.
    switch_on_start: bool,
    stable: Option<bool>,
    candidate: Option<(bool, Instant)>,
    pending: Vec<usize>,
    next_retry: Option<Instant>,
    retries_left: u8,
}

impl State {
    fn observe(&mut self, config: &Config, present: bool, now: Instant) -> bool {
        if self.candidate.is_none_or(|(value, _)| value != present) {
            self.candidate = Some((present, now));
        }
        let since = self.candidate.unwrap().1;
        if self.stable.is_none() && !(self.switch_on_start && present) {
            self.stable = Some(present);
        }
        if now.duration_since(since) < Duration::from_millis(config.debounce_ms) {
            return false;
        }
        if self.stable == Some(present) {
            return false;
        }
        self.stable = Some(present);
        self.retries_left = config.retries;
        self.pending = config
            .monitors
            .iter()
            .enumerate()
            .filter_map(|(i, m)| m.target(present).map(|_| i))
            .collect();
        self.next_retry = Some(now);
        true
    }

    fn attempt(
        &mut self,
        config: &Config,
        now: Instant,
        mut send: impl FnMut(&Monitor, bool) -> bool,
    ) {
        let Some((present, since)) = self.candidate else {
            return;
        };
        // Suspend retries as soon as the USB device moves, even during debounce.
        if self.stable != Some(present)
            || now.duration_since(since) < Duration::from_millis(config.debounce_ms)
            || self.pending.is_empty()
            || self.next_retry.is_none_or(|due| now < due)
        {
            return;
        }
        self.pending
            .retain(|&i| !send(&config.monitors[i], present));
        if self.retries_left == 0 {
            self.next_retry = None;
        } else {
            self.retries_left -= 1;
            self.next_retry = Some(now + Duration::from_millis(config.retry_ms));
        }
    }
}

pub fn run(path: &Path, background: bool, dry_run: bool) -> Result<()> {
    let log = if background {
        let log = log_path()?;
        fs::create_dir_all(log.parent().unwrap())?;
        Log(Some(log))
    } else {
        Log(None)
    };
    let result = watch(path, dry_run, &log);
    if let Err(e) = &result {
        log.line(format!("Watcher stopped    {e:#}"));
    }
    result
}

fn watch(path: &Path, dry_run: bool, log: &Log) -> Result<()> {
    let mut config = Config::load(path)?;
    let _guard = if dry_run { None } else { Some(lock(path)?) };
    #[cfg(windows)]
    if log.0.is_some() {
        crate::startup::background_init()?;
    }
    log.line(format!(
        "Watching {}{}",
        path.display(),
        if dry_run {
            " (dry run, no input changes)"
        } else {
            ""
        }
    ));
    let mut state = State {
        switch_on_start: config.switch_on_start,
        ..Default::default()
    };
    let mut next_reload = Instant::now() + Duration::from_secs(2);
    let mut last_error = String::new();
    let mut invalid_config = false;
    loop {
        if Instant::now() >= next_reload {
            match Config::load(path) {
                Ok(new) => {
                    if invalid_config || new != config {
                        log.line("Settings reloaded. Waiting for the next USB change.");
                        config = new;
                        state = State::default();
                        invalid_config = false;
                        last_error.clear();
                    }
                }
                Err(e) => {
                    let msg = format!("Paused until settings are valid    {e:#}");
                    if last_error != msg {
                        log.line(&msg);
                        last_error = msg;
                    }
                    invalid_config = true;
                }
            }
            next_reload = Instant::now() + Duration::from_secs(2);
        }
        if !invalid_config {
            match platform::usb_devices() {
                Ok(devices) => {
                    if !last_error.is_empty() {
                        log.line("USB enumeration recovered.");
                        last_error.clear();
                    }
                    let now = Instant::now();
                    let present = config.present(&devices);
                    let initial = state.candidate.is_none();
                    let changed = state.observe(&config, present, now);
                    if changed || initial {
                        let event = if present { "connected" } else { "disconnected" };
                        log.line(format!(
                            "USB {event}{}",
                            if initial && !changed {
                                " (initial state)"
                            } else {
                                ""
                            }
                        ));
                    }
                    let last = state.retries_left == 0;
                    state.attempt(&config, now, |monitor, present| {
                        match apply(monitor, present, dry_run) {
                            Ok(msg) => {
                                log.line(msg);
                                true
                            }
                            Err(e) => {
                                let next = if last {
                                    "Giving up until next USB change."
                                } else {
                                    "Will retry."
                                };
                                log.line(format!("{}    {e:#}. {next}", monitor.label()));
                                false
                            }
                        }
                    });
                }
                Err(e) => {
                    let msg = format!("USB scan failed    {e:#}");
                    if last_error != msg {
                        log.line(&msg);
                        last_error = msg;
                    }
                }
            }
        }
        #[cfg(windows)]
        if log.0.is_some() {
            if crate::startup::wait_for_stop(config.poll_ms)? {
                return Ok(());
            }
            continue;
        }
        thread::sleep(Duration::from_millis(config.poll_ms));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Profile;

    fn two_displays() -> Config {
        let lg = Monitor {
            id: "lg".into(),
            name: "Main".into(),
            profile: Profile::Lg,
            on_connect: "HDMI 2".into(),
            on_disconnect: None,
        };
        let other = Monitor {
            id: "other".into(),
            name: "Second".into(),
            profile: Profile::Standard,
            on_connect: "DP1".into(),
            on_disconnect: Some("HDMI1".into()),
        };
        Config {
            monitors: vec![lg, other],
            retries: 1,
            ..Default::default()
        }
    }

    #[test]
    fn waits_for_reconnect_and_ignores_chatter() {
        let c = two_displays();
        let mut s = State::default();
        let t = Instant::now();
        let mut observe = |p, ms| s.observe(&c, p, t + Duration::from_millis(ms));
        assert!(!observe(true, 0));
        assert!(!observe(true, 600));
        assert!(!observe(false, 700));
        assert!(!observe(true, 800));
        assert!(!observe(true, 1500));
        assert!(!observe(false, 2000));
        assert!(observe(false, 2600));
        assert!(!observe(true, 3000));
        assert!(observe(true, 3500));
        assert!(!observe(true, 4500));
    }

    #[test]
    fn only_retries_failed_display_and_stops_at_limit() {
        let c = two_displays();
        let mut s = State {
            switch_on_start: c.switch_on_start,
            ..Default::default()
        };
        let t = Instant::now();
        let mut calls = vec![];
        for ms in [0, 500, 700, 1100, 1500, 2500, 3500] {
            let time = t + Duration::from_millis(ms);
            s.observe(&c, true, time);
            s.attempt(&c, time, |m, p| {
                calls.push((ms, m.target(p).unwrap().to_string()));
                m.id == "other"
            });
        }
        assert_eq!(
            calls,
            [
                (500, "HDMI 2".into()),
                (500, "DP1".into()),
                (1500, "HDMI 2".into())
            ]
        );
    }

    #[test]
    fn unplug_cancels_pending_connect_even_before_debounce() {
        let c = two_displays();
        let mut s = State::default();
        let t = Instant::now();
        let mut calls = vec![];
        for (ms, present) in [
            (0, false),
            (100, true),
            (600, true),
            (1600, false),
            (2200, false),
            (3300, false),
        ] {
            let time = t + Duration::from_millis(ms);
            s.observe(&c, present, time);
            s.attempt(&c, time, |m, p| {
                calls.push((ms, m.id.clone(), p));
                !p
            });
        }
        assert_eq!(
            calls,
            [
                (600, "lg".into(), true),
                (600, "other".into(), true),
                (2200, "other".into(), false)
            ]
        );
    }

    #[test]
    fn never_switches_away_on_launch_with_absent_trigger() {
        let c = two_displays();
        for start in [false, true] {
            let mut s = State {
                switch_on_start: start,
                ..Default::default()
            };
            let t = Instant::now();
            s.observe(&c, false, t);
            let later = t + Duration::from_secs(3);
            s.observe(&c, false, later);
            s.attempt(&c, later, |_, _| panic!("unexpected command"));
        }
    }

    #[test]
    fn one_writer_per_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let first = lock(&path).unwrap();
        assert!(lock(&path).is_err());
        drop(first);
        assert!(lock(&path).is_ok());
    }
}
