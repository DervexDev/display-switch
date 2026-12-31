use super::wide;
use crate::UsbDevice;
use anyhow::{Result, bail, ensure};
use std::cell::RefCell;
use std::mem::size_of_val;
use windows_sys::{
    Win32::{
        Devices::{DeviceAndDriverInstallation::*, Properties::*},
        Foundation::DEVPROPKEY,
    },
    core::w,
};

// A single lightweight Configuration Manager snapshot per poll. No device is
// opened or claimed, so microphones and keyboards keep their normal drivers.
fn present_ids() -> Result<Vec<u16>> {
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    for _ in 0..3 {
        let mut size = 0;
        let rc = unsafe { CM_Get_Device_ID_List_SizeW(&mut size, w!("USB"), flags) };
        ensure!(rc == CR_SUCCESS, "Cannot size USB device list (CM {rc})");
        let mut ids = vec![0; size as usize];
        let rc = unsafe { CM_Get_Device_ID_ListW(w!("USB"), ids.as_mut_ptr(), size, flags) };
        if rc == CR_BUFFER_SMALL {
            continue;
        }
        ensure!(rc == CR_SUCCESS, "Cannot enumerate USB devices (CM {rc})");
        return Ok(ids);
    }
    bail!("USB device list changed during enumeration")
}

// A composite microphone can expose audio and HID functions. Use the physical
// USB device once, ignoring its &MI_00, &MI_01, ... interface children.
fn parse_id(id: &str) -> Option<(u16, u16, &str)> {
    let mut parts = id.split('\\');
    if !parts.next()?.eq_ignore_ascii_case("USB") {
        return None;
    }
    let hardware = parts.next()?.to_ascii_uppercase();
    let (vid, pid) = hardware.strip_prefix("VID_")?.split_once("&PID_")?;
    let instance = parts.next()?;
    if vid.len() != 4 || pid.len() != 4 || instance.is_empty() || parts.next().is_some() {
        return None;
    }
    Some((
        u16::from_str_radix(vid, 16).ok()?,
        u16::from_str_radix(pid, 16).ok()?,
        instance,
    ))
}

fn name(node: u32) -> String {
    for key in [
        DEVPKEY_Device_BusReportedDeviceDesc,
        DEVPKEY_Device_FriendlyName,
        DEVPKEY_Device_DeviceDesc,
    ] {
        let mut buf = [0u16; 512];
        if property(node, &key, &mut buf) == Some(DEVPROP_TYPE_STRING) {
            let name = wide(&buf).trim().to_owned();
            if !name.is_empty() {
                return name;
            }
        }
    }
    "USB device".to_owned()
}

fn property(node: u32, key: &DEVPROPKEY, buf: &mut [u16]) -> Option<u32> {
    let mut size = size_of_val(buf) as u32;
    let mut kind = 0;
    let rc = unsafe {
        CM_Get_DevNode_PropertyW(node, key, &mut kind, buf.as_mut_ptr().cast(), &mut size, 0)
    };
    (rc == CR_SUCCESS).then_some(kind)
}

fn describe(ids: &[u16]) -> Result<Vec<UsbDevice>> {
    let mut devices = Vec::new();
    for raw in ids.split_inclusive(|c| *c == 0) {
        ensure!(raw.last() == Some(&0), "Malformed Windows USB ID");
        if raw.len() == 1 {
            break;
        }
        let id = wide(raw);
        let Some((vid, pid, instance)) = parse_id(&id) else {
            continue;
        };
        let mut node = 0;
        let rc = unsafe { CM_Locate_DevNodeW(&mut node, raw.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
        ensure!(
            rc == CR_SUCCESS,
            "USB device changed during enumeration (CM {rc})"
        );

        // Windows generates a location-based instance suffix when there is
        // no USB serial. Only offer the ID if the bus says it is unique.
        let mut caps = [0u16; 2];
        let unique = matches!(
            property(node, &DEVPKEY_Device_Capabilities, &mut caps),
            Some(DEVPROP_TYPE_INT32 | DEVPROP_TYPE_UINT32)
        ) && u32::from(caps[0]) & CM_DEVCAP_UNIQUEID != 0;
        let serial = unique.then(|| instance.to_owned());
        devices.push(UsbDevice {
            vid,
            pid,
            name: name(node),
            serial,
        });
    }
    Ok(devices)
}

pub fn usb_devices() -> Result<Vec<UsbDevice>> {
    thread_local! {
        static CACHE: RefCell<(Vec<u16>, Vec<UsbDevice>)> = const {
            RefCell::new((Vec::new(), Vec::new()))
        };
    }
    let ids = present_ids()?;
    CACHE.with_borrow_mut(|cache| {
        if ids != cache.0 {
            let devices = describe(&ids)?;
            *cache = (ids, devices);
        }
        Ok(cache.1.clone())
    })
}

#[test]
fn parses_physical_device_ids_only() {
    assert_eq!(
        parse_id(r"USB\Vid_012a&Pid_1234\Aa123"),
        Some((0x12a, 0x1234, "Aa123"))
    );
    assert!(parse_id(r"USB\VID_012A&PID_1234&MI_01\X").is_none());
    assert!(parse_id(r"USB\ROOT_HUB30\4&01234&0&0").is_none());
    assert!(parse_id(r"USB\VID_123Z&PID_1234\X").is_none());
}
