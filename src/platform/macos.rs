//! Apple silicon. Identify the monitor using the EDID from its own DDC
//! service. Never assume that the graphics and IOKit lists share an order.
use crate::{Display, Profile, UsbDevice};
use anyhow::{Context, Result, ensure};
use core_foundation::{
    base::{CFAllocatorRef, CFType, CFTypeRef, TCFType},
    data::{CFData, CFDataRef},
    number::CFNumber,
    string::CFString,
};
use io_kit_sys::{
    IOIteratorIsValid, IOIteratorNext, IOObjectRelease, IORegistryEntryCreateCFProperty,
    IORegistryEntryGetParentEntry, IOServiceGetMatchingServices, IOServiceMatching,
    keys::kIOServicePlane, types::io_object_t,
};
use std::{ffi::CStr, ptr, thread, time::Duration};

// These Apple silicon functions are exported by IOKit without public headers.
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOAVServiceCreateWithService(allocator: CFAllocatorRef, service: io_object_t) -> CFTypeRef;
    fn IOAVServiceCopyEDID(service: CFTypeRef, out: *mut CFDataRef) -> i32;
    fn IOAVServiceWriteI2C(
        service: CFTypeRef,
        chip: u32,
        address: u32,
        data: *const u8,
        len: u32,
    ) -> i32;
    fn IOAVServiceReadI2C(
        service: CFTypeRef,
        chip: u32,
        offset: u32,
        data: *mut u8,
        len: u32,
    ) -> i32;
}

struct Object(io_object_t);
impl Drop for Object {
    fn drop(&mut self) {
        unsafe {
            IOObjectRelease(self.0);
        }
    }
}

impl Object {
    fn property(&self, key: &'static str) -> Option<CFType> {
        let key = CFString::from_static_string(key);
        let value = unsafe {
            IORegistryEntryCreateCFProperty(self.0, key.as_concrete_TypeRef(), ptr::null(), 0)
        };
        (!value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
    }

    fn string(&self, key: &'static str) -> Option<String> {
        self.property(key)?
            .downcast_into::<CFString>()
            .map(|s| s.to_string())
    }

    fn number(&self, key: &'static str) -> Option<u16> {
        let n = self.property(key)?.downcast_into::<CFNumber>()?.to_i32()?;
        u16::try_from(n).ok()
    }

    fn parent(&self) -> Option<Self> {
        let mut parent = 0;
        let rc = unsafe { IORegistryEntryGetParentEntry(self.0, kIOServicePlane, &mut parent) };
        (rc == 0).then(|| Object(parent))
    }
}

fn services(class: &CStr) -> Result<Vec<Object>> {
    let matching = unsafe { IOServiceMatching(class.as_ptr()) };
    ensure!(!matching.is_null(), "No matching dictionary for {class:?}");
    let mut raw = 0;
    // The matching dictionary is consumed by IOKit, including on failure.
    let rc = unsafe { IOServiceGetMatchingServices(0, matching, &mut raw) };
    ensure!(rc == 0, "Cannot list {class:?} (IOKit 0x{rc:x})");
    let iter = Object(raw);
    let mut entries = Vec::new();
    loop {
        let service = unsafe { IOIteratorNext(iter.0) };
        if service == 0 {
            break;
        }
        entries.push(Object(service));
    }
    ensure!(
        unsafe { IOIteratorIsValid(iter.0) } != 0,
        "Device list changed during scan"
    );
    Ok(entries)
}

pub fn usb_devices() -> Result<Vec<UsbDevice>> {
    Ok(services(c"IOUSBHostDevice")?
        .into_iter()
        .filter_map(|s| {
            Some(UsbDevice {
                vid: s.number("idVendor")?,
                pid: s.number("idProduct")?,
                name: s
                    .string("USB Product Name")
                    .or_else(|| s.string("USB Vendor Name"))
                    .unwrap_or_else(|| "USB device".into()),
                serial: s
                    .string("USB Serial Number")
                    .filter(|s| !s.trim().is_empty()),
            })
        })
        .collect())
}

fn display_from_edid(bytes: &[u8]) -> Option<Display> {
    let block = bytes.get(..128)?;
    if !block.starts_with(&[0, 255, 255, 255, 255, 255, 255, 0])
        || block.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0
    {
        return None;
    }
    let vendor = u16::from_be_bytes([block[8], block[9]]);
    let manufacturer: String = [10, 5, 0]
        .into_iter()
        .map(|shift| (b'@' + ((vendor >> shift) & 31) as u8) as char)
        .collect();
    let model = u16::from_le_bytes([block[10], block[11]]);
    let serial = u32::from_le_bytes(block[12..16].try_into().ok()?);
    let descriptor = |tag| {
        block[54..126]
            .as_chunks::<18>()
            .0
            .iter()
            .find(|d| d.starts_with(&[0, 0, 0, tag, 0]))
            .map(|d| {
                d[5..]
                    .iter()
                    .take_while(|&&b| (32..=126).contains(&b))
                    .map(|&b| b as char)
                    .collect::<String>()
                    .trim()
                    .to_owned()
            })
            .filter(|s| !s.is_empty())
    };
    let model_id = format!("{manufacturer}{model:04X}");
    let serial = descriptor(0xff).unwrap_or_else(|| format!("{serial:08X}"));
    Some(Display {
        id: format!("{model_id}-{serial}"),
        name: descriptor(0xfc).unwrap_or(model_id),
    })
}

struct Monitor {
    info: Display,
    service: CFType,
    chip: u32,
}

fn monitors() -> Result<Vec<Monitor>> {
    let mut result = Vec::new();
    for proxy in services(c"DCPAVServiceProxy")? {
        if proxy.string("Location").as_deref() != Some("External") {
            continue;
        }
        let raw = unsafe { IOAVServiceCreateWithService(ptr::null(), proxy.0) };
        if raw.is_null() {
            continue;
        }
        let service = unsafe { CFType::wrap_under_create_rule(raw) };
        let mut data = ptr::null();
        let rc = unsafe { IOAVServiceCopyEDID(raw, &mut data) };
        if data.is_null() {
            continue;
        }
        let edid = unsafe { CFData::wrap_under_create_rule(data) };
        if rc != 0 {
            continue;
        }
        let Some(info) = display_from_edid(edid.bytes()) else {
            continue;
        };
        let provider = proxy.parent().and_then(|p| p.string("EPICProviderClass"));
        // Apple's MCDP29xx HDMI bridge routes this address differently.
        let chip = if provider.as_deref() == Some("AppleDCPMCDP29XX") {
            0xb7
        } else {
            0x37
        };
        result.push(Monitor {
            info,
            service,
            chip,
        });
    }
    Ok(result)
}

pub fn displays() -> Result<Vec<Display>> {
    Ok(monitors()?.into_iter().map(|m| m.info).collect())
}

fn find(id: &str) -> Result<Monitor> {
    let mut matches = monitors()?
        .into_iter()
        .filter(|m| m.info.id.eq_ignore_ascii_case(id));
    let monitor = matches
        .next()
        .with_context(|| format!("No DDC service for {id}"))?;
    ensure!(matches.next().is_none(), "Ambiguous EDID for {id}");
    Ok(monitor)
}

impl Monitor {
    fn send(&self, packet: &[u8]) -> Result<()> {
        let rc = unsafe {
            IOAVServiceWriteI2C(
                self.service.as_CFTypeRef(),
                self.chip,
                packet[0] as u32,
                packet[1..].as_ptr(),
                (packet.len() - 1) as u32,
            )
        };
        ensure!(
            rc == 0,
            "DDC request failed (IOKit 0x{rc:x}). Check DDC/CI, cable and adapter."
        );
        Ok(())
    }
}

pub fn read_input(id: &str) -> Result<u16> {
    let monitor = find(id)?;
    // Some HDMI bridges need a second request or a longer response delay.
    read_once(&monitor, 60).or_else(|_| {
        thread::sleep(Duration::from_millis(100));
        read_once(&monitor, 100)
    })
}

fn read_once(monitor: &Monitor, delay_ms: u64) -> Result<u16> {
    // Get VCP 0x60. Some LG screens only implement writes.
    monitor.send(&[0x51, 0x82, 0x01, 0x60, 0x6e ^ 0x51 ^ 0x82 ^ 0x01 ^ 0x60])?;
    thread::sleep(Duration::from_millis(delay_ms));
    let mut data = [0; 11];
    let rc = unsafe {
        IOAVServiceReadI2C(
            monitor.service.as_CFTypeRef(),
            monitor.chip,
            0,
            data.as_mut_ptr(),
            data.len() as u32,
        )
    };
    ensure!(rc == 0, "DDC read failed (IOKit 0x{rc:x})");
    decode_input(&data)
}

fn decode_input(data: &[u8; 11]) -> Result<u16> {
    ensure!(
        data.starts_with(&[0x6e, 0x88, 0x02]) && data.iter().fold(0x50, |a, b| a ^ b) == 0,
        "No valid DDC/CI reply"
    );
    ensure!(
        data[3] == 0 && data[4] == 0x60,
        "This monitor does not report VCP 0x60"
    );
    Ok(u16::from_be_bytes([data[8], data[9]]))
}

pub fn check_output(id: &str, _: Profile) -> Result<()> {
    find(id).map(drop)
}

pub fn set_input(id: &str, profile: Profile, value: u16) -> Result<()> {
    find(id)?.send(&profile.packet(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_bad_ddc_responses() {
        let mut reply = [0x6e, 0x88, 2, 0, 0x60, 0, 0, 0, 0, 18, 0];
        reply[10] = reply.iter().fold(0x50, |a, b| a ^ b);
        assert_eq!(decode_input(&reply).unwrap(), 18);
        reply[9] = 15;
        assert!(decode_input(&reply).is_err());
        assert!(decode_input(&[0; 11]).is_err());
    }
    #[test]
    fn stable_identity_includes_serial_and_checks_edid() {
        let mut bytes = [0u8; 128];
        bytes[1..7].fill(255);
        bytes[8..16].copy_from_slice(&[0x04, 0x43, 0x34, 0x12, 42, 0, 0, 0]);
        bytes[54..62].copy_from_slice(&[0, 0, 0, 0xfc, 0, b'L', b'G', 10]);
        bytes[127] = bytes.iter().fold(0u8, |a, b| a.wrapping_sub(*b));
        let display = display_from_edid(&bytes).unwrap();
        assert_eq!(display.name, "LG");
        assert_eq!(display.id, "ABC1234-0000002A");
        bytes[15] = 1;
        assert!(display_from_edid(&bytes).is_none());
        assert!(display_from_edid(&[]).is_none());
    }
}
