use crate::{
    Display, Profile, UsbDevice,
    config::{self, Config, Monitor, Trigger},
    platform, startup,
};
use anyhow::{Context, Result, ensure};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Default, clap::Args)]
pub struct Preset {
    /// Review and install a prepared TOML configuration.
    #[arg(long="from", value_name="FILE", conflicts_with_all=["usb","monitor","profile","input"])]
    file: Option<PathBuf>,
    /// Preselect a USB vendor:product ID. Can be repeated.
    #[arg(long)]
    usb: Vec<String>,
    /// Preselect an exact monitor ID from 'list'.
    #[arg(long)]
    monitor: Option<String>,
    /// Preselect an input protocol.
    #[arg(long, value_enum)]
    profile: Option<Profile>,
    /// Preselect this computer's port, e.g. HDMI2, DP1, or 0x11.
    #[arg(long)]
    input: Option<String>,
}

fn prompt(label: &str) -> Result<String> {
    print!("{label} ");
    io::stdout().flush()?;
    let mut line = String::new();
    ensure!(io::stdin().read_line(&mut line)? > 0, "Setup cancelled");
    Ok(line.trim().to_owned())
}

fn choose(label: &str, count: usize) -> Result<usize> {
    ensure!(count > 0, "No devices to choose from");
    loop {
        if let Ok(n) = prompt(label)?.parse::<usize>()
            && (1..=count).contains(&n)
        {
            return Ok(n - 1);
        }
        println!("Enter a number from 1 to {count}.");
    }
}

fn yes(label: &str) -> Result<bool> {
    loop {
        match prompt(&format!("{label} [y/N]"))?
            .to_ascii_lowercase()
            .as_str()
        {
            "y" | "yes" => return Ok(true),
            "n" | "no" | "" => return Ok(false),
            _ => println!("Enter y or n."),
        }
    }
}

fn usb_list() -> Result<Vec<UsbDevice>> {
    let mut devices = platform::usb_devices()?;
    devices.sort_by_key(|d| (d.name.to_ascii_lowercase(), d.id(), d.serial.clone()));
    println!("\nUSB devices");
    for (i, d) in devices.iter().enumerate() {
        let serial = d
            .serial
            .as_ref()
            .map(|s| format!("  ·  {s}"))
            .unwrap_or_default();
        println!("  {:>2}   {:<27} {}{serial}", i + 1, d.name, d.id());
    }
    if devices.is_empty() {
        println!("  No USB devices detected.");
    }
    Ok(devices)
}

fn display_list(probe: bool) -> Result<Vec<Display>> {
    let mut displays = platform::displays()?;
    displays.sort_by_key(|d| (d.name.to_ascii_lowercase(), d.id.clone()));
    println!("\nExternal monitors");
    for (i, d) in displays.iter().enumerate() {
        println!("  {:>2}   {}\n       {}", i + 1, d.name, d.id);
        if probe {
            match platform::read_input(&d.id) {
                Ok(value) => println!("       VCP 0x60 returned 0x{value:02X}"),
                Err(err) => println!("       Input read unavailable ({err:#})"),
            }
        }
    }
    if displays.is_empty() {
        println!("  No external monitors found. Check the cable and wake the display.");
    }
    if probe {
        println!("\nReadback can differ from the physical port, especially on LG monitors.");
    }
    Ok(displays)
}

pub fn list(probe: bool) -> Result<()> {
    usb_list()?;
    display_list(probe)?;
    Ok(())
}

fn triggers(preset: &[String]) -> Result<Vec<Trigger>> {
    let mut selected = Vec::new();
    if !preset.is_empty() {
        let devices = platform::usb_devices()?;
        for id in preset {
            let t = Trigger::parse(id)?;
            let name = devices
                .iter()
                .find(|d| t.matches(d))
                .map_or("currently disconnected", |d| d.name.as_str());
            println!("USB trigger    {id}  ({name})");
            selected.push(t);
        }
        return Ok(selected);
    }
    let devices = usb_list()?;
    println!("Pick a device that moves with the KVM. You can also type a VID:PID.");
    loop {
        let answer = prompt("USB device number or ID")?;
        let t = if let Ok(index) = answer.parse::<usize>()
            && (1..=devices.len()).contains(&index)
        {
            let device = &devices[index - 1];
            let mut t = Trigger::parse(&device.id())?;
            if let Some(serial) = &device.serial
                && yes("Match only this serial number?")?
            {
                t.serial = Some(serial.clone());
            }
            t
        } else if let Ok(t) = Trigger::parse(&answer) {
            t
        } else {
            println!("Choose a listed number or an ID like 1234:abcd.");
            continue;
        };
        if !selected.contains(&t) {
            selected.push(t);
        }
        if !yes("Add another trigger to this group?")? {
            return Ok(selected);
        }
    }
}

fn select_input(profile: Profile) -> Result<String> {
    let inputs = profile.inputs();
    println!("\nPort on the monitor for this computer");
    for (i, (name, value)) in inputs.iter().enumerate() {
        println!("  {:>2}   {name:<16} 0x{value:02X}", i + 1);
    }
    println!("  {:>2}   Custom code", inputs.len() + 1);
    let index = choose("Port number from the list", inputs.len() + 1)?;
    if index < inputs.len() {
        return Ok(inputs[index].0.into());
    }
    loop {
        let code = prompt("Numeric input code (e.g. 0xD1)")?;
        match profile.value(&code) {
            Ok(_) => return Ok(code),
            Err(err) => println!("{err}"),
        }
    }
}

fn monitors(preset: &Preset) -> Result<Vec<Monitor>> {
    let mut available = display_list(false)?;
    let mut selected = vec![];
    loop {
        let i = if let Some(id) = &preset.monitor {
            available
                .iter()
                .position(|m| m.id.eq_ignore_ascii_case(id))
                .context("Saved monitor ID is missing. Run setup again without --monitor.")?
        } else {
            choose("Monitor number", available.len())?
        };
        let d = available.remove(i);
        ensure!(
            !available.iter().any(|other| other.id == d.id),
            "Two displays have the same identifier. Cannot safely distinguish them."
        );
        let profile = if let Some(p) = preset.profile {
            p
        } else {
            println!(
                "\n  1   Standard DDC/CI\n  2   LG alternate input (Apple silicon or Windows with NVIDIA)"
            );
            if choose("Input protocol", 2)? == 0 {
                Profile::Standard
            } else {
                Profile::Lg
            }
        };
        let input = match &preset.input {
            Some(port) => port.clone(),
            None => select_input(profile)?,
        };
        profile.value(&input)?;
        selected.push(Monitor {
            id: d.id,
            name: d.name,
            profile,
            on_connect: input,
            on_disconnect: None,
        });
        if available.is_empty()
            || preset.monitor.is_some()
            || preset.input.is_some()
            || !yes("Switch another monitor too?")?
        {
            return Ok(selected);
        }
        println!("\nRemaining monitors");
        for (i, d) in available.iter().enumerate() {
            println!("  {}   {}  {}", i + 1, d.name, d.id);
        }
    }
}

pub fn summary(c: &Config) -> Result<()> {
    for usb in &c.usb {
        println!(
            "  USB    {}{}",
            usb.id,
            usb.serial
                .as_ref()
                .map(|s| format!("  serial {s}"))
                .unwrap_or_default()
        );
    }
    for m in &c.monitors {
        let connect = m.profile.describe(m.profile.value(&m.on_connect)?);
        println!(
            "  When connected      {} → {connect}  [{}]",
            m.label(),
            m.profile
        );
        if let Some(input) = &m.on_disconnect {
            println!(
                "  When disconnected   {} → {}",
                m.label(),
                m.profile.describe(m.profile.value(input)?)
            );
        }
    }
    if c.monitors.iter().all(|m| m.on_disconnect.is_none()) {
        println!("  When disconnected   Leave inputs alone");
    }
    Ok(())
}

pub fn run(path: &Path, preset: Preset) -> Result<()> {
    println!("Display Switch   /   Set up this computer\n");
    let config = if let Some(file) = &preset.file {
        let c = Config::load(file)?;
        // A saved path may change after re-cabling. Never substitute by index.
        let connected = platform::displays()?;
        for m in &c.monitors {
            ensure!(
                connected
                    .iter()
                    .filter(|d| d.id.eq_ignore_ascii_case(&m.id))
                    .count()
                    == 1,
                "Cannot uniquely match {}. Wake it or open the app to select the monitor again.",
                m.label()
            );
        }
        let usb = platform::usb_devices()?;
        if !c.present(&usb) {
            println!(
                "The saved USB trigger is absent. This is normal if the KVM is on the other computer."
            );
        }
        c
    } else {
        Config {
            usb: triggers(&preset.usb)?,
            monitors: monitors(&preset)?,
            ..Default::default()
        }
    };
    config.validate()?;
    println!("\nReview your settings");
    summary(&config)?;
    for m in &config.monitors {
        if let Err(e) = platform::check_output(&m.id, m.profile) {
            println!(
                "  Warning   {} control unavailable ({e:#}). You can still save the settings.",
                m.label()
            );
        }
    }
    println!("\n  File   {}", path.display());
    if path.try_exists()? {
        println!("  This replaces the existing settings. A .bak copy will be saved.");
    }
    if path == config::default_path()? {
        let behavior = if config.switch_on_start {
            "switch now if USB is connected"
        } else {
            "wait for the next USB connection"
        };
        println!(
            "\n  1   Save and start at login ({behavior})\n  2   Save settings only\n  3   Cancel"
        );
        let choice = choose("Choose an action", 3)?;
        if choice == 2 {
            return Ok(());
        }
        config.save(path)?;
        if choice == 0 {
            startup::install()?;
            println!("Watcher started. It will also run at login.");
        }
    } else if yes("Save settings to this file?")? {
        config.save(path)?;
    } else {
        return Ok(());
    }
    println!("Settings saved to {}", path.display());
    Ok(())
}
