//! Settings and installation share one executable with the headless watcher.
mod controls;

use crate::{
    Display, UsbDevice,
    config::{self, Config, Monitor},
    platform, startup, watch,
};
use anyhow::{Context as _, Result, anyhow, ensure};
use controls::*;
use eframe::egui::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub fn run(path: PathBuf) -> Result<()> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))?;
    let viewport = ViewportBuilder::default()
        .with_title("Display Switch")
        .with_inner_size([686.0, 680.0])
        .with_min_inner_size([620.0, 480.0])
        .with_icon(icon.clone());
    eframe::run_native(
        "Display Switch",
        eframe::NativeOptions {
            viewport,
            centered: true,
            ..Default::default()
        },
        Box::new(move |cc| {
            let ctx = &cc.egui_ctx;
            theme(ctx);
            let mut app = App::new(path, icon);
            #[cfg(feature = "capture")]
            if std::env::var_os("DISPLAY_SWITCH_CAPTURE_OPTIONS").is_some() {
                app.page = Page::Options;
            }
            app.refresh();
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow!("Could not open Display Switch: {e}"))
}

// Only explicitly personalized builds contain a preset. Never include machine
// identifiers in the source tree or the ordinary release workflow.
fn initial_config() -> Result<Config> {
    #[cfg(all(feature = "personal", target_os = "macos"))]
    let text = include_str!("../local/macos.toml");
    #[cfg(all(feature = "personal", windows))]
    let text = include_str!("../local/windows.toml");
    #[cfg(feature = "personal")]
    {
        let c: Config = toml::from_str(text)?;
        c.validate()?;
        Ok(c)
    }
    #[cfg(not(feature = "personal"))]
    Ok(Config::default())
}

fn load_settings(path: &std::path::Path) -> Result<Config> {
    if path.try_exists()? {
        Config::load(path)
    } else {
        initial_config()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Devices,
    Options,
}

#[derive(Clone, Copy)]
enum Action {
    Check,
    Save,
    Install,
    Remove,
    Switch,
}

struct App {
    path: PathBuf,
    icon: HeaderIcon,
    config: Config,
    saved: Config,
    devices: Vec<UsbDevice>,
    displays: Vec<Display>,
    page: Page,
    installed: bool,
    login: String,
    message: Option<(String, bool)>,
    pending: Option<Action>,
    last_usb: Instant,
    scan_error: Option<String>,
    manual_id: Option<String>,
}

impl App {
    fn new(path: PathBuf, icon: IconData) -> Self {
        let loaded = load_settings(&path);
        let (config, message) = match loaded {
            Ok(c) => (c, None),
            Err(e) => (
                Config::default(),
                Some((format!("Settings could not be loaded. {e:#}"), true)),
            ),
        };
        // An embedded preset can be saved on first use without editing it first.
        let saved = if path.is_file() {
            config.clone()
        } else {
            Config::default()
        };
        Self {
            path,
            icon: HeaderIcon::new(icon),
            saved,
            config,
            devices: vec![],
            displays: vec![],
            page: Page::Devices,
            installed: false,
            login: String::new(),
            message,
            pending: None,
            last_usb: Instant::now(),
            scan_error: None,
            manual_id: None,
        }
    }

    fn changed(&self) -> bool {
        self.config != self.saved
    }

    fn primary_label(&self) -> &'static str {
        if !self.installed {
            "Install & start"
        } else if self.changed() {
            "Update & restart"
        } else {
            "Restart"
        }
    }

    fn save_if_needed(&mut self) -> Result<()> {
        if !self.changed() && self.path.try_exists()? {
            return Ok(());
        }
        self.config.save(&self.path)?;
        self.saved.clone_from(&self.config);
        Ok(())
    }

    fn usb(&mut self) {
        self.last_usb = Instant::now();
        match platform::usb_devices() {
            Ok(mut devices) => {
                devices.sort_by_key(|d| (d.name.to_lowercase(), d.id(), d.serial.clone()));
                self.devices = devices;
                self.scan_error = None;
            }
            Err(e) => self.scan_error = Some(format!("USB scan failed. {e:#}")),
        }
    }

    fn refresh(&mut self) {
        self.usb();
        let result = (|| -> Result<()> {
            let mut displays = platform::displays()?;
            displays.sort_by_key(|d| (d.name.to_lowercase(), d.id.clone()));
            self.displays = displays;
            self.installed = startup::installed()?;
            self.login = startup::status()?;
            Ok(())
        })();
        if let Err(e) = result {
            self.message = Some((format!("{e:#}"), true));
        }
    }

    fn act(&mut self, action: Action) -> Result<String> {
        if matches!(action, Action::Remove) {
            startup::uninstall()?;
            self.refresh();
            #[cfg(windows)]
            if std::env::current_exe()?.parent() == watch::log_path()?.parent() {
                return Ok(
                    "Startup removed. Close the app to delete its installed copy manually.".into(),
                );
            }
            return Ok("Login startup removed. Your settings are saved.".into());
        }
        self.config.validate()?;
        if matches!(action, Action::Check | Action::Install | Action::Switch) {
            for m in &self.config.monitors {
                platform::check_output(&m.id, m.profile)
                    .with_context(|| format!("Check {} and its connection", m.label()))?;
            }
        }
        match action {
            Action::Check => {
                self.usb();
                if let Some(error) = &self.scan_error {
                    anyhow::bail!("{error}");
                }
                Ok(if self.config.present(&self.devices) {
                    "USB detected and display control available. No inputs changed."
                } else {
                    "Display control available. Waiting for the selected USB device."
                }
                .into())
            }
            Action::Switch => {
                for m in &self.config.monitors {
                    platform::set_input(&m.id, m.profile, m.profile.value(&m.on_connect)?)
                        .with_context(|| format!("Could not switch {}", m.label()))?;
                }
                Ok("Input commands sent. Check the picture on each selected display.".into())
            }
            Action::Save => {
                self.save_if_needed()?;
                Ok(if self.installed {
                    "Changes saved. The watcher will reload them."
                } else {
                    "Settings saved. Choose Install & start to enable automatic switching."
                }
                .into())
            }
            Action::Install => {
                ensure!(
                    config::default_path()? == self.path,
                    "Login startup requires the default settings file."
                );
                let installed = self.installed;
                // Restart the watcher without replacing an unchanged config or its backup.
                // Running an updated app from outside the install folder also upgrades it.
                self.save_if_needed()?;
                startup::install().context("Could not start the installed watcher")?;
                self.refresh();
                Ok(if installed {
                    "Watcher restarted."
                } else {
                    "Installed for this user. You can close the window."
                }
                .into())
            }
            Action::Remove => unreachable!(),
        }
    }

    fn header(&mut self, ctx: &Context) {
        let v = &ctx.style().visuals;
        TopBottomPanel::top("header")
            .default_height(89.0)
            .frame(
                Frame::new()
                    .fill(v.window_fill)
                    .inner_margin(Margin::symmetric(22, 16))
                    .stroke(v.window_stroke),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    self.icon.show(ui);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.;
                        ui.spacing_mut().interact_size.y = 18.;
                        ui.label(emphasis("Display Switch").size(21.).strong());
                        ui.horizontal(|ui| {
                            dot(
                                ui,
                                if self.installed {
                                    success(v)
                                } else {
                                    v.weak_text_color()
                                },
                            );
                            ui.label(subtle(if self.installed {
                                "Installed at login"
                            } else {
                                "Not installed"
                            }))
                            .on_hover_text(&self.login);
                        });
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        Frame::new()
                            .fill(v.extreme_bg_color)
                            .corner_radius(10)
                            .inner_margin(3)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.x = 2.;
                                for (page, name) in
                                    [(Page::Options, "Options"), (Page::Devices, "Devices")]
                                {
                                    let selected = self.page == page;
                                    let button = Button::new(
                                        RichText::new(name)
                                            .color(if selected {
                                                v.hyperlink_color
                                            } else {
                                                v.weak_text_color()
                                            })
                                            .size(14.),
                                    )
                                    .min_size(vec2(86., 30.))
                                    .corner_radius(8)
                                    .fill(if selected {
                                        v.window_fill
                                    } else {
                                        v.extreme_bg_color
                                    })
                                    .stroke(if selected {
                                        v.window_stroke
                                    } else {
                                        Stroke::NONE
                                    });
                                    if ui.add(button).clicked() {
                                        self.page = page;
                                        self.message = None;
                                    }
                                }
                            });
                    });
                });
            });
    }

    fn devices(&mut self, ui: &mut Ui) {
        let connected = self.config.present(&self.devices);
        heading(ui, "USB trigger", |ui| {
            if link(ui, "+ Add device").clicked() {
                self.manual_id = Some(String::new());
            }
        });
        card(ui, |ui| {
            ui.label(subtle(
                "Switch when any selected USB device connects to this computer.",
            ));
            let mut remove = None;
            for (i, t) in self.config.usb.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    if trigger_row(ui, t, &self.devices) {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                self.config.usb.remove(i);
            }
            if self.config.usb.is_empty() || self.manual_id.is_some() {
                let mut id = self.manual_id.take().unwrap_or_default();
                if let Some(t) = add_trigger(ui, &self.devices, &mut id, &self.config.usb) {
                    self.config.usb.push(t);
                } else if !self.config.usb.is_empty() && link(ui, "Cancel").clicked() {
                    self.manual_id = None;
                } else {
                    self.manual_id = Some(id);
                }
            }
            if self.config.usb.len() > 1 {
                ui.label(subtle(if connected {
                    "At least one selected device is connected."
                } else {
                    "Waiting for a USB connection."
                }));
            }
        });
        ui.add_space(6.);
        heading(ui, "Monitor inputs", |ui| {
            if link(ui, "Refresh list").clicked() {
                self.message = None;
                self.refresh();
            }
        });
        card(ui, |ui| {
            let mut all = self.displays.clone();
            for m in &self.config.monitors {
                if !all.iter().any(|d| d.id.eq_ignore_ascii_case(&m.id)) {
                    all.push(Display {
                        id: m.id.clone(),
                        name: m.label().to_string(),
                    });
                }
            }
            if all.is_empty() {
                ui.label("No external displays found. Wake the monitor and refresh the list.");
            }
            for (i, d) in all.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                let count = self
                    .displays
                    .iter()
                    .filter(|a| a.id.eq_ignore_ascii_case(&d.id))
                    .count();
                ui.push_id(i, |ui| {
                    let pos = self
                        .config
                        .monitors
                        .iter()
                        .position(|m| m.id.eq_ignore_ascii_case(&d.id));
                    let mut enabled = pos.is_some();
                    let hint = if count == 0 {
                        "Offline"
                    } else if count > 1 {
                        "Duplicate ID"
                    } else if enabled {
                        "Selected"
                    } else {
                        "Leave unchanged"
                    };
                    ui.horizontal(|ui| {
                        let changed = ui
                            .add_enabled(
                                enabled || count == 1,
                                Checkbox::new(&mut enabled, emphasis(&d.name)),
                            )
                            .on_hover_text(&d.id)
                            .changed();
                        if changed {
                            if let Some(index) = pos {
                                self.config.monitors.remove(index);
                            } else {
                                self.config.monitors.push(Monitor {
                                    id: d.id.clone(),
                                    name: d.name.clone(),
                                    profile: Default::default(),
                                    on_connect: "HDMI 1".into(),
                                    on_disconnect: None,
                                });
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(subtle(hint));
                        });
                    });
                    if let Some(m) = self
                        .config
                        .monitors
                        .iter_mut()
                        .find(|m| m.id.eq_ignore_ascii_case(&d.id))
                    {
                        monitor_row(ui, m);
                        ui.push_id("disconnect", |ui| disconnect_row(ui, m));
                    }
                });
            }
        });
    }

    fn options(&mut self, ui: &mut Ui) {
        heading(ui, "Switching", |_| {});
        card(ui, |ui| {
            ui.checkbox(
                &mut self.config.switch_on_start,
                "Switch on launch if the USB device is already connected",
            );
            ui.label(subtle(
                "Turn this off to wait for the next USB connection after login.",
            ));
        });
        ui.add_space(4.);
        heading(ui, "Timing", |ui| {
            if link(ui, "Use defaults").clicked() {
                let defaults = Config::default();
                self.config.poll_ms = defaults.poll_ms;
                self.config.debounce_ms = defaults.debounce_ms;
                self.config.retries = defaults.retries;
                self.config.retry_ms = defaults.retry_ms;
            }
        });
        card(ui, |ui| timing(ui, &mut self.config));
        ui.add_space(4.);
        heading(ui, "Installation", |ui| {
            ui.label(subtle(concat!("v", env!("CARGO_PKG_VERSION"))));
        });
        card(ui, |ui| {
            ui.label(&self.login);
            ui.horizontal_wrapped(|ui| {
                if link(ui, "View log").clicked() {
                    match watch::log_path().and_then(|path| open_log(&path)) {
                        Ok(()) => self.message = None,
                        Err(e) => self.message = Some((format!("{e:#}"), true)),
                    }
                }
                if link(ui, "Switch inputs now…").clicked() {
                    self.pending = Some(Action::Switch);
                }
                if self.installed && link(ui, "Uninstall…").clicked() {
                    self.pending = Some(Action::Remove);
                }
            });
        });
    }

    fn footer(&mut self, ctx: &Context) -> Option<Action> {
        let v = &ctx.style().visuals;
        let mut take = None;
        TopBottomPanel::bottom("actions")
            .min_height(100.0)
            .default_height(100.0)
            .frame(
                Frame::new()
                    .fill(v.window_fill)
                    .stroke(v.window_stroke)
                    .inner_margin(Margin::symmetric(23, 16)),
            )
            .show(ctx, |ui| {
                if let Some((msg, error)) = &self.message {
                    ui.colored_label(if *error { v.error_fg_color } else { success(v) }, msg);
                } else if let Some(msg) = &self.scan_error {
                    ui.colored_label(v.error_fg_color, msg);
                } else {
                    ui.label(subtle(if self.installed {
                        "The watcher runs in the background when this window is closed."
                    } else {
                        "Install for this user to start automatically at login."
                    }));
                }
                ui.add_space(3.);
                ui.horizontal(|ui| {
                    if ui.add(secondary("Check setup")).clicked() {
                        take = Some(Action::Check);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut start = primary(ui, self.primary_label());
                        if self.installed {
                            start = start.on_hover_text(
                                "Use this version of Display Switch and restart the watcher.",
                            );
                        }
                        if start.clicked() {
                            take = Some(Action::Install);
                        }
                        let save = if self.installed {
                            "Save changes"
                        } else {
                            "Save only"
                        };
                        if ui.add_enabled(self.changed(), secondary(save)).clicked() {
                            take = Some(Action::Save);
                        }
                    });
                });
            });
        take
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        if self.last_usb.elapsed() >= Duration::from_secs(2) {
            self.usb();
        }
        ctx.request_repaint_after(Duration::from_secs(2));
        self.header(ctx);
        let mut action = self.footer(ctx);
        let previous = self.config.clone();
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(ctx.style().visuals.panel_fill)
                    .inner_margin(Margin::symmetric(24, 12)),
            )
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        match self.page {
                            Page::Devices => self.devices(ui),
                            Page::Options => self.options(ui),
                        }
                    });
            });
        if previous != self.config {
            self.message = None;
            // The footer is laid out before the controls it reflects.
            ctx.request_repaint();
        }
        if let Some(what) = self.pending {
            let remove = matches!(what, Action::Remove);
            let (title, description, button) = if remove {
                (
                    "Uninstall Display Switch?",
                    "This stops the watcher and removes login startup. Your settings will be kept.",
                    "Uninstall",
                )
            } else {
                (
                    "Switch monitor inputs now?",
                    "The selected monitors may briefly go blank. This uses the choices shown in Devices.",
                    "Switch now",
                )
            };
            let response = Modal::new(Id::new("confirm")).show(ctx, |ui| {
                ui.set_max_width(365.);
                ui.heading(title);
                ui.label(description);
                ui.horizontal(|ui| {
                    if ui.add(secondary("Cancel")).clicked() {
                        self.pending = None;
                    }
                    if primary(ui, button).clicked() {
                        self.pending = None;
                        action = Some(what);
                    }
                });
            });
            if response.should_close() {
                self.pending = None;
            }
        }
        if let Some(what) = action {
            self.message = Some(match self.act(what) {
                Ok(m) => (m, false),
                Err(e) => (format!("{e:#}"), true),
            });
            ctx.request_repaint();
        }
    }
}

fn open_log(path: &std::path::Path) -> Result<()> {
    ensure!(
        path.is_file(),
        "No log yet. It is created when the watcher starts."
    );
    #[cfg(windows)]
    let mut command = {
        let root = PathBuf::from(std::env::var_os("SystemRoot").context("Missing Windows folder")?);
        std::process::Command::new(root.join("System32/notepad.exe"))
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut cmd = std::process::Command::new("/usr/bin/open");
        cmd.arg("-t");
        cmd
    };
    command.arg(path).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_launch_never_installs_or_creates_settings() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("config.toml");
        let draft = load_settings(&path)?;
        assert!(draft.switch_on_start);
        assert!(!path.exists());
        #[cfg(not(feature = "personal"))]
        assert_eq!(draft, Config::default());
        #[cfg(feature = "personal")]
        draft.validate()?;
        Ok(())
    }

    #[test]
    fn existing_settings_take_priority_and_bad_edits_are_preserved() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("settings.toml");
        let mut settings: Config = toml::from_str(include_str!("../example.toml"))?;
        settings.switch_on_start = false;
        settings.poll_ms = 700;
        settings.save(&path)?;
        assert_eq!(load_settings(&path)?, settings);
        std::fs::write(&path, "unfinished =")?;
        assert!(load_settings(&path).is_err());
        assert_eq!(std::fs::read_to_string(path)?, "unfinished =");
        Ok(())
    }

    #[test]
    fn footer_tracks_changes_reverts_and_successful_saves() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("config.toml");
        let initial: Config = toml::from_str(include_str!("../example.toml"))?;
        initial.save(&path)?;
        let mut app = App::new(path.clone(), IconData::default());
        assert_eq!(app.primary_label(), "Install & start");
        app.installed = true;
        assert!(!app.changed());
        assert_eq!(app.primary_label(), "Restart");

        app.config.switch_on_start = !initial.switch_on_start;
        assert!(app.changed());
        assert_eq!(app.primary_label(), "Update & restart");
        app.config.switch_on_start = initial.switch_on_start;
        assert!(!app.changed());
        assert_eq!(app.primary_label(), "Restart");
        app.save_if_needed()?;
        let backup = path.with_extension("toml.bak");
        assert!(!backup.exists());

        app.config.monitors[0].on_connect = "invalid".into();
        assert!(app.act(Action::Save).is_err());
        assert!(app.changed());
        app.config.monitors[0].on_connect = "DisplayPort 1".into();
        app.act(Action::Save)?;
        assert!(!app.changed());
        assert_eq!(app.primary_label(), "Restart");
        assert_eq!(Config::load(&path)?, app.config);
        app.save_if_needed()?;
        assert_eq!(Config::load(&backup)?, initial);
        Ok(())
    }

    #[test]
    fn follows_os_theme_changes_while_open() {
        let ctx = Context::default();
        theme(&ctx);
        for system in [Theme::Light, Theme::Dark, Theme::Light] {
            let input = RawInput {
                system_theme: Some(system),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                assert_eq!(ctx.theme(), system);
                let v = &ctx.style().visuals;
                assert_eq!(v.dark_mode, system == Theme::Dark);
                assert_eq!(v.window_fill.r() < v.text_color().r(), v.dark_mode);
                assert_eq!(v.panel_fill.r() < v.weak_text_color().r(), v.dark_mode);
            });
        }
    }
}
