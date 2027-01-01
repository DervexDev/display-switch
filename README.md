# Display Switch

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshot-dark.png">
    <img src="docs/screenshot-light.png" width="560" alt="Display Switch settings with a USB microphone as the trigger and an LG monitor set to HDMI 2">
  </picture>
</p>

Display Switch makes a directly connected monitor follow a USB KVM. Keep the high-refresh-rate video cable connected to the computer and let the USB button select the monitor input. The app changes the input through DDC/CI and leaves the resolution and refresh rate alone.

A single desktop app contains the device picker, login installer and background watcher. It runs on Apple silicon Macs and x64 Windows PCs. No external switching utilities, USB drivers, setup scripts or configuration files are required to get started.

## Set up each computer

1. Enable DDC/CI in your monitor's menu if it has that option. Start with both computers awake and signed in.
2. Open **Display Switch.app** or **Display Switch.exe**. In **Devices**, choose a USB device that moves with the KVM. A microphone or keyboard receiver usually works. Avoid hubs or emulated keyboards that stay attached to both hosts.
3. Check each monitor you want to control. Choose **Standard DDC/CI** for most displays, or **LG alternate** for a compatible LG. Pick the port on the monitor connected to **this computer**.
4. Choose **Check setup**. This checks device presence and the display control route without sending an input change. **Save only** stores the choices. **Install & start** saves them, starts the watcher and registers it for future logins. If your USB device is already connected, the watcher selects this computer’s inputs by default. You can close the window.
5. On the other computer, choose the same USB device and that computer's own monitor port. Switch the KVM once in each direction.

For example, a laptop connected to HDMI 2 and a desktop connected to DisplayPort 1 each select their own port when the microphone arrives. Leave **Switch to another port on disconnect** off when both machines run the watcher. If only one computer can control the screen, configure both ports on that computer and keep it awake.

## Daily use

- After installation you can delete the downloaded copy. Keep the installed app in your user Applications folder or open it from the Windows Start menu. The window follows your system’s light or dark appearance.
- **Save changes** is available while you have unsaved edits. Saving updates the running watcher. **Restart** starts the watcher again with the saved settings. When you have edits, **Update & restart** saves them first.
- **Devices** shows the USB group and external monitors. Use **Refresh list** after changing video cables. The group is connected while any selected USB device is present. Select a serial number to distinguish identical devices or enter a hexadecimal vendor and product ID if the device is on the other host.
- In **Options**, **Switch on launch** applies when the watcher starts at login, installation or restart. Opening the settings window does not switch inputs. Turn the option off to wait for the next USB connection. An absent trigger at startup never causes a switch.
- **Switch inputs now** sends the selected commands after confirmation. Use **View log** to troubleshoot.

## Update or uninstall

To update, close the installed settings window, open the new download and choose **Restart** or **Update & restart**. This installs the version you opened and restarts the watcher. Existing settings take priority over new defaults, including an explicit `switch_on_start = false`.

Choose **Options → Uninstall** and confirm. This stops the watcher, removes login startup and keeps the settings, backup and logs.

- **macOS** removes the LaunchAgent and the app copy created by the installer. If you placed the app in your user Applications folder yourself, you can delete it after quitting.
- **Windows** removes the Startup and Start menu shortcuts. To remove the installed executable in the same step, close the installed window and uninstall from the downloaded copy. If you uninstall from the installed app, quit and delete the remaining executable at the path listed below.

## Compatibility

| Monitor input | Standard DDC/CI | LG alternate |
| --- | --- | --- |
| HDMI 1 | 0x11 | 0x90 |
| HDMI 2 | 0x12 | 0x91 |
| DisplayPort 1 | 0x0F | 0xD0 |
| DisplayPort 2 | 0x10 | 0xD1 |
| USB-C | 0x1B | 0xD2 |

Standard uses VCP 0x60. LG alternate uses VCP 0xF4 with source address 0x50 included in the checksum. These codes vary by model, especially for USB-C. Choose **Custom code** for another value.

**macOS** uses IOKit and the private Apple silicon IOAVService interface. It reads EDID from each DDC service and matches manufacturer, model and serial. Displays with unreadable EDIDs may be missing. Two identical IDs cannot be targeted independently.

**Windows** uses Configuration Manager for USB and DXVA2 for standard controls. LG alternate needs a direct connection to an NVIDIA GPU and its driver. The app resolves the active Windows monitor path to a specific GPU output using [NVAPI](https://docs.nvidia.com/nvapi/group__i2capi.html). Use extended desktop for independent displays. Moving to a different connector may change the Windows device path.

**If the monitor stays on the wrong input**, check whether it remains visible from the other computer and whether the USB device actually moves. A successful send means the driver accepted a command. Some monitors report a misleading current input or block DDC from inactive ports. Docks and adapters can also block DDC. Try a direct cable, check for competing switchers and use the monitor buttons to recover. Try the single-computer setup above if necessary.

## Tested with

> [!WARNING]
> I made this project for my own setup, so the configuration below is the only one that has been tested. It may not work with other monitors, graphics cards or connections.

| Computer | Monitor | Input | Protocol | Status |
| --- | --- | --- | --- | --- |
| MacBook with Apple silicon | LG UltraGear+ 3440 × 1440, 240 Hz | HDMI 2 | LG alternate | Works |
| Windows PC with NVIDIA RTX 4090 | LG UltraGear+ 3440 × 1440, 240 Hz | DisplayPort 1 | LG alternate | Works |

**Standard DDC/CI** follows the published standard but has not been confirmed on a real monitor yet. The other LG alternate codes are also unconfirmed. If you try either, please open an issue with your monitor model, connection, protocol and whether it switched.

## Where settings live

| Item | macOS | Windows |
| --- | --- | --- |
| Installed app | `~/Applications/Display Switch.app` | `%LOCALAPPDATA%\DisplaySwitch\display-switch.exe` |
| Settings | `~/Library/Application Support/DisplaySwitch/config.toml` | `%APPDATA%\DisplaySwitch\config.toml` |
| Log directory | `~/Library/Application Support/DisplaySwitch` | `%LOCALAPPDATA%\DisplaySwitch` |
| Login registration | User LaunchAgent `dev.dervex.display-switch` | User Startup shortcut and Start menu shortcut |

The app creates its own per-user files and needs no administrator privileges. The watcher log rotates at about 1 MB. The settings file is optional to edit manually. See [example.toml](example.toml) for two monitors. Use the GUI to populate exact device IDs. The previous file is backed up as `config.toml.bak`. Invalid edits pause switching until fixed. A reload takes a new baseline.

The defaults are 300 ms between USB scans, 500 ms of stable presence, and 5 extra attempts spaced at least 1000 ms apart for missing monitors or driver errors. Only failed monitors are retried. A USB reversal suspends stale attempts immediately.

## Command line

The same executable has a command line for diagnostics. Run `./display-switch --help` from the build directory or `./Display\ Switch.app/Contents/MacOS/display-switch --help` from the folder containing the Mac app. Use `& '.\Display Switch.exe' --help` in PowerShell.

| Command | Behavior |
| --- | --- |
| `list` or `list --probe` | List USB and display IDs. Optionally read the standard current input. |
| `status` | Report login registration, settings, log path and device availability. |
| `setup` | Run an interactive terminal wizard. |
| `switch --dry-run` | Check the selected display routes without sending commands. |
| `watch --dry-run` | Observe actual USB changes without switching inputs. |
| `switch` or `switch --disconnect` | Send the configured commands immediately. |
| `watch` | Run a foreground watcher until interrupted. |
| `install` or `uninstall` | Manage login startup for this user. |

Use `--config ./desk.toml` for a separate file. Login startup always uses the default location.

## Development

Use a current stable Rust toolchain, Apple command line tools on macOS, or MSVC with the Windows SDK on Windows. The desktop interface uses egui and Glow. The background mode has no window or graphics event loop.

- Run `cargo run --locked` to open the settings window. Run `cargo test --locked`, `cargo fmt --check` and `cargo clippy --locked --all-targets -- -D warnings` for local checks.
- **macOS** — run `make macos` on Apple silicon. The ad hoc signed bundle is in `target/release/Display Switch.app`.
- **Windows** — run `cargo build --locked --release` on x64 Windows. The standalone executable is in `target/release/display-switch.exe`. The project embeds icon and version resources and does not sign Windows builds.
- **Optional local presets** — place a validated TOML file in `local/macos.toml` or `local/windows.toml` and build with `make macos FEATURES="--features personal"` or `cargo build --locked --release --features personal`. The preset applies only when there are no saved settings. The local directory is ignored by Git. Keep personalized binaries private, since they contain device identifiers. Default builds and GitHub releases do not include presets.
- **CI** — every push to `main` and every pull request is checked for formatting, lint and tests on both platforms.
- **Releases** — raise the version in `Cargo.toml`, `Cargo.lock` and `assets/Info.plist`, then push to `main`. The release workflow builds both apps and publishes them with a matching `v` tag. It runs only when files that go into the app change and skips versions that are already released.

## Background and license

An independent Rust implementation inspired by [haimgel/display-switch](https://github.com/haimgel/display-switch), with hardware insights from [ddc-macos-rs](https://github.com/haimgel/ddc-macos-rs), [m1ddc](https://github.com/waydabber/m1ddc), and the [DervexDev checksum fix](https://github.com/DervexDev/m1ddc/commit/5f15c8e4fa4d3c119aacd52a3fc9cec84b037fbe). It does not import the old INI file or execute external commands from the configuration. See the [MIT license](LICENSE).
