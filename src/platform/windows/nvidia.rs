//! DXVA2 fixes the DDC source byte at 0x51. Some LG monitors require 0x50.
//! NVAPI lets us write the entire packet to a specific GPU output.
//! ABI and entry points: https://github.com/NVIDIA/nvapi (nvapi.h, nvapi_interface.h).
use anyhow::{Context, Result, ensure};
use std::ffi::{CString, c_char, c_void};
use std::mem::{size_of, transmute};
use std::ptr::null_mut;
use windows_sys::{
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::{s, w},
};

// NV_I2C_INFO_V3 uses the default Windows C layout (8-byte packing).
#[repr(C)]
struct I2cInfo {
    version: u32,
    display_mask: u32,
    is_ddc_port: u8,
    device_address: u8,
    register: *mut u8,
    register_size: u32,
    data: *mut u8,
    data_size: u32,
    deprecated_speed: u32,
    speed_khz: u32,
    port_id: u8,
    is_port_id_set: u32,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<I2cInfo>() == 64);

type Gpu = *mut c_void;
type Query = unsafe extern "C" fn(u32) -> *const c_void;
type Lifecycle = unsafe extern "C" fn() -> i32;
type DisplayId = unsafe extern "C" fn(*const c_char, *mut u32) -> i32;
type GpuOutput = unsafe extern "C" fn(u32, *mut Gpu, *mut u32) -> i32;
type Write = unsafe extern "C" fn(Gpu, *mut I2cInfo) -> i32;

struct Library {
    handle: HMODULE,
    unload: Option<Lifecycle>,
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            if let Some(unload) = self.unload {
                unload();
            }
            FreeLibrary(self.handle);
        }
    }
}

fn check(status: i32, action: &str) -> Result<()> {
    ensure!(
        status == 0,
        "NVIDIA {action} failed (NVAPI status {status})"
    );
    Ok(())
}

// None resolves the same GPU/output as a real command and stops before I2C.
pub(super) fn route(id: &str, packet: Option<[u8; 7]>) -> Result<()> {
    let source = super::source_for(id)?;
    let name = CString::new(source.as_str())?;
    #[cfg(target_pointer_width = "64")]
    let dll = w!("nvapi64.dll");
    #[cfg(target_pointer_width = "32")]
    let dll = w!("nvapi.dll");
    // Never load a lookalike DLL from the work or download directory.
    let handle = unsafe { LoadLibraryExW(dll, null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    ensure!(
        !handle.is_null(),
        "LG alternate input on Windows requires the NVIDIA display driver"
    );
    let mut lib = Library {
        handle,
        unload: None,
    };
    let symbol = unsafe { GetProcAddress(lib.handle, s!("nvapi_QueryInterface")) }
        .context("NVIDIA driver lacks nvapi_QueryInterface")?;
    // Function types match the NVIDIA interface table. The library stays
    // loaded until all calls, including the matching Unload, are finished.
    let query = unsafe { transmute::<unsafe extern "system" fn() -> isize, Query>(symbol) };
    let entry = |key| -> Result<*const c_void> {
        let p = unsafe { query(key) };
        ensure!(!p.is_null(), "NVIDIA driver lacks NVAPI entry {key:#x}");
        Ok(p)
    };
    let init = unsafe { transmute::<*const c_void, Lifecycle>(entry(0x0150e828)?) };
    let unload = unsafe { transmute::<*const c_void, Lifecycle>(entry(0xd22bdd7e)?) };
    check(unsafe { init() }, "initialization")?;
    lib.unload = Some(unload);

    let display_id = unsafe { transmute::<*const c_void, DisplayId>(entry(0xae457190)?) };
    let gpu_output = unsafe { transmute::<*const c_void, GpuOutput>(entry(0x112ba1a5)?) };
    let write = unsafe { transmute::<*const c_void, Write>(entry(0xe812eb07)?) };
    let (mut display, mut gpu, mut mask) = (0, null_mut(), 0);
    check(
        unsafe { display_id(name.as_ptr(), &mut display) },
        "display lookup (check that the monitor is connected directly to the NVIDIA GPU)",
    )?;
    check(
        unsafe { gpu_output(display, &mut gpu, &mut mask) },
        "output lookup",
    )?;
    // Never broadcast or guess the first connected output.
    ensure!(
        !gpu.is_null() && mask.is_power_of_two(),
        "No unique NVIDIA output for {source}"
    );

    let Some(mut packet) = packet else {
        return Ok(());
    };
    let mut info = I2cInfo {
        version: (3 << 16) | size_of::<I2cInfo>() as u32,
        display_mask: mask,
        is_ddc_port: 1,
        device_address: 0x37 << 1,
        register: null_mut(),
        register_size: 0,
        data: packet.as_mut_ptr(),
        data_size: packet.len() as u32,
        deprecated_speed: 0xffff,
        speed_khz: 0, // NVAPI_I2C_SPEED_DEFAULT
        port_id: 0,
        is_port_id_set: 0,
    };
    ensure!(
        super::source_for(id)? == source,
        "Windows display mapping changed during selection"
    );
    check(unsafe { write(gpu, &mut info) }, "DDC/CI input write")
}
