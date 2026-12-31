//! Windows maps a monitor's persistent device path to a temporary GDI name.
//! Re-resolve on every operation; KVM changes can renumber the desktop.
mod nvidia;
mod usb;
pub use usb::usb_devices;

use crate::{Display, Profile};
use anyhow::{Context, Result, bail, ensure};
use std::io;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Devices::Display::*,
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE, LPARAM, RECT},
    Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW},
};

fn wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn paths() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>> {
    // The topology may change between sizing and filling the buffers.
    for _ in 0..3 {
        let (mut n_paths, mut n_modes) = (0, 0);
        let rc = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n_paths, &mut n_modes)
        };
        ensure!(
            rc == ERROR_SUCCESS,
            "GetDisplayConfigBufferSizes failed ({rc})"
        );
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n_paths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); n_modes as usize];
        let rc = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut n_paths,
                paths.as_mut_ptr(),
                &mut n_modes,
                modes.as_mut_ptr(),
                null_mut(),
            )
        };
        if rc == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        ensure!(rc == ERROR_SUCCESS, "QueryDisplayConfig failed ({rc})");
        paths.truncate(n_paths as usize);
        return Ok(paths);
    }
    bail!("Windows display topology is changing; retry when the displays settle")
}

fn target_info(path: &DISPLAYCONFIG_PATH_INFO) -> Result<Option<Display>> {
    let target = &path.targetInfo;
    if matches!(
        target.outputTechnology,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST
    ) {
        return Ok(None);
    }
    let mut info = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: target.adapterId,
            id: target.id,
        },
        ..Default::default()
    };
    let rc = unsafe { DisplayConfigGetDeviceInfo((&raw mut info).cast()) };
    ensure!(rc == 0, "Windows cannot identify display target ({rc})");
    let id = wide(&info.monitorDevicePath);
    if id.is_empty() {
        return Ok(None);
    }
    let mut name = wide(&info.monitorFriendlyDeviceName);
    if name.is_empty() {
        name = "External monitor".to_string();
    }
    Ok(Some(Display { id, name }))
}

pub fn displays() -> Result<Vec<Display>> {
    paths()?
        .iter()
        .filter_map(|p| target_info(p).transpose())
        .collect()
}

fn same_source(a: &DISPLAYCONFIG_PATH_SOURCE_INFO, b: &DISPLAYCONFIG_PATH_SOURCE_INFO) -> bool {
    a.id == b.id
        && a.adapterId.HighPart == b.adapterId.HighPart
        && a.adapterId.LowPart == b.adapterId.LowPart
}

fn source_for(id: &str) -> Result<String> {
    let paths = paths()?;
    let mut found = None;
    for path in &paths {
        if target_info(path)?.is_some_and(|d| d.id.eq_ignore_ascii_case(id)) {
            ensure!(found.is_none(), "Ambiguous Windows monitor ID {id}");
            found = Some(&path.sourceInfo);
        }
    }
    let source = found.with_context(|| format!("Monitor {id} is not active"))?;
    ensure!(
        paths
            .iter()
            .filter(|p| same_source(&p.sourceInfo, source))
            .count()
            == 1,
        "Mirrored displays share an output. Use Extend to target this monitor separately."
    );

    let mut info = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
            adapterId: source.adapterId,
            id: source.id,
        },
        ..Default::default()
    };
    let rc = unsafe { DisplayConfigGetDeviceInfo((&raw mut info).cast()) };
    let name = wide(&info.viewGdiDeviceName);
    ensure!(
        rc == 0 && !name.is_empty(),
        "No GDI display name for {id} ({rc})"
    );
    Ok(name)
}

fn check_win32(ok: i32, action: &str) -> Result<()> {
    if ok == 0 {
        return Err(io::Error::last_os_error()).context(action.to_owned());
    }
    Ok(())
}

struct Physical(HANDLE);

impl Drop for Physical {
    fn drop(&mut self) {
        unsafe { DestroyPhysicalMonitor(self.0) };
    }
}

fn physical(id: &str) -> Result<Physical> {
    unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        // EnumDisplayMonitors runs synchronously with a pointer to our local Vec.
        unsafe { &mut *(data as *mut Vec<HMONITOR>) }.push(h);
        1
    }
    let source = source_for(id)?;
    let mut handles: Vec<HMONITOR> = Vec::new();
    let data = (&mut handles as *mut Vec<HMONITOR>) as LPARAM;
    check_win32(
        unsafe { EnumDisplayMonitors(null_mut(), null(), Some(collect), data) },
        "Cannot enumerate Windows monitors",
    )?;
    let mut found = None;
    for h in handles {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        check_win32(
            unsafe { GetMonitorInfoW(h, (&raw mut info).cast()) },
            "Cannot get monitor information",
        )?;
        if wide(&info.szDevice).eq_ignore_ascii_case(&source) {
            ensure!(found.is_none(), "Multiple logical monitors for {source}");
            found = Some(h);
        }
    }
    let h = found.context("Selected display disappeared")?;
    let mut count = 0;
    check_win32(
        unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(h, &mut count) },
        "Cannot enumerate physical monitors",
    )?;
    ensure!(
        count == 1,
        "Expected one physical monitor on {source}, found {count}"
    );
    let mut monitor = PHYSICAL_MONITOR::default();
    check_win32(
        unsafe { GetPhysicalMonitorsFromHMONITOR(h, 1, &mut monitor) },
        "Cannot open DDC/CI monitor",
    )?;
    let monitor = Physical(monitor.hPhysicalMonitor);
    ensure!(
        source_for(id)? == source,
        "Windows display mapping changed during selection"
    );
    Ok(monitor)
}

pub fn read_input(id: &str) -> Result<u16> {
    let monitor = physical(id)?;
    let mut value = 0;
    check_win32(
        unsafe {
            GetVCPFeatureAndVCPFeatureReply(
                monitor.0,
                Profile::Standard.vcp(),
                null_mut(),
                &mut value,
                null_mut(),
            )
        },
        "DDC/CI input read failed",
    )?;
    u16::try_from(value).context("Monitor reported an invalid input value")
}

pub fn check_output(id: &str, profile: Profile) -> Result<()> {
    match profile {
        Profile::Lg => nvidia::route(id, None),
        Profile::Standard => physical(id).map(drop),
    }
}

pub fn set_input(id: &str, profile: Profile, value: u16) -> Result<()> {
    match profile {
        Profile::Lg => nvidia::route(id, Some(profile.packet(value))),
        Profile::Standard => {
            let monitor = physical(id)?;
            check_win32(
                unsafe { SetVCPFeature(monitor.0, profile.vcp(), value.into()) },
                "DDC/CI input write failed",
            )
        }
    }
}
