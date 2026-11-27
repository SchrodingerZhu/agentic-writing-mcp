//! Device memory reporting.
//!
//! - ROCm and Vulkan on AMD GPUs: the amdgpu counters in sysfs,
//!   `/sys/class/drm/card*/device/mem_info_{vram,gtt}_{used,total}`.
//! - CUDA: NVML, loaded at run time from `libnvidia-ml.so.1`.
//! - Otherwise, or where the device reports nothing (as on unified-memory
//!   systems whose NVML says "not supported"): the resident memory of this
//!   process and its children, against the host memory.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::fs;
use std::path::{Path, PathBuf};

use awm_core::config::GpuBackend;
use tracing::debug;

/// Device memory, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemorySample {
    pub used: u64,
    /// Memory that models may use: the device memory, or host memory that is
    /// available for them.
    pub total: u64,
}

/// Reads the device memory of one backend kind.
pub enum MemoryProbe {
    Amdgpu(Vec<PathBuf>),
    Nvml(Nvml),
    Host,
}

impl MemoryProbe {
    /// The best source for `backend` on this machine.
    pub fn detect(backend: GpuBackend) -> Self {
        match backend {
            GpuBackend::Rocm | GpuBackend::Vulkan => {
                let devices = amdgpu_devices(Path::new("/sys/class/drm"));
                if !devices.is_empty() {
                    return Self::Amdgpu(devices);
                }
            }
            GpuBackend::Cuda => match Nvml::load() {
                // Unified-memory devices report no memory through NVML.
                Ok(nvml) if nvml.sample().is_some() => return Self::Nvml(nvml),
                Ok(_) => debug!("NVML reports no device memory; using host memory"),
                Err(error) => debug!(%error, "NVML is not available; using host memory"),
            },
        }
        Self::Host
    }

    /// Memory in use and available now; `children` are processes started by
    /// this worker, such as `llama-server`, counted where only process
    /// memory can be measured.
    pub fn sample(&self, children: &[u32]) -> Option<MemorySample> {
        match self {
            Self::Amdgpu(devices) => {
                let mut sample = MemorySample { used: 0, total: 0 };
                for device in devices {
                    let part = read_amdgpu(device)?;
                    sample.used += part.used;
                    sample.total += part.total;
                }
                Some(sample)
            }
            Self::Nvml(nvml) => nvml.sample(),
            Self::Host => host_sample(children),
        }
    }
}

/// The `device` directories of amdgpu cards under `drm`.
fn amdgpu_devices(drm: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(drm) else {
        return Vec::new();
    };
    let mut devices: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // `card0`, not connectors such as `card0-DP-1`.
            name.strip_prefix("card")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|entry| entry.path().join("device"))
        .filter(|device| device.join("mem_info_vram_total").exists())
        .collect();
    devices.sort();
    devices
}

/// VRAM plus GTT: on APUs most of the memory the GPU maps is GTT.
fn read_amdgpu(device: &Path) -> Option<MemorySample> {
    let read = |name: &str| -> Option<u64> {
        fs::read_to_string(device.join(name))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    Some(MemorySample {
        used: read("mem_info_vram_used")? + read("mem_info_gtt_used").unwrap_or(0),
        total: read("mem_info_vram_total")? + read("mem_info_gtt_total").unwrap_or(0),
    })
}

fn host_sample(children: &[u32]) -> Option<MemorySample> {
    let own = process_rss(Path::new("/proc/self/status")).unwrap_or(0);
    let children: u64 = children
        .iter()
        .filter_map(|pid| process_rss(&Path::new("/proc").join(pid.to_string()).join("status")))
        .sum();
    let used = own + children;
    let available = meminfo_field(&fs::read_to_string("/proc/meminfo").ok()?, "MemAvailable")?;
    Some(MemorySample {
        used,
        total: used + available,
    })
}

fn process_rss(status: &Path) -> Option<u64> {
    meminfo_field(&fs::read_to_string(status).ok()?, "VmRSS")
}

/// A `Name:   1234 kB` field of `/proc/meminfo` or `/proc/<pid>/status`, in
/// bytes.
fn meminfo_field(text: &str, field: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let value = line.strip_prefix(field)?.strip_prefix(':')?.trim();
        let kib: u64 = value.strip_suffix("kB")?.trim().parse().ok()?;
        Some(kib * 1024)
    })
}

// ---------------------------------------------------------------------------
// NVML

type NvmlReturn = c_uint;
type NvmlDevice = *mut c_void;

const NVML_SUCCESS: NvmlReturn = 0;
const RTLD_NOW: c_int = 2;

#[repr(C)]
#[derive(Default)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *mut c_char;
}

type InitFn = unsafe extern "C" fn() -> NvmlReturn;
type DeviceCountFn = unsafe extern "C" fn(*mut c_uint) -> NvmlReturn;
type DeviceByIndexFn = unsafe extern "C" fn(c_uint, *mut NvmlDevice) -> NvmlReturn;
type MemoryInfoFn = unsafe extern "C" fn(NvmlDevice, *mut NvmlMemory) -> NvmlReturn;

/// The NVML functions used here. The library stays loaded for the life of
/// the process.
pub struct Nvml {
    device_count: DeviceCountFn,
    device_by_index: DeviceByIndexFn,
    memory_info: MemoryInfoFn,
}

// SAFETY: NVML is thread-safe after initialization, and `Nvml` holds only
// function pointers into it.
unsafe impl Send for Nvml {}
unsafe impl Sync for Nvml {}

impl Nvml {
    pub fn load() -> Result<Self, String> {
        // SAFETY: dlopen and dlsym take NUL-terminated strings; each symbol
        // is cast to the signature that nvml.h declares for it.
        unsafe {
            let handle = dlopen(c"libnvidia-ml.so.1".as_ptr(), RTLD_NOW);
            if handle.is_null() {
                return Err(last_dl_error());
            }
            let symbol = |name: &CStr| {
                let pointer = dlsym(handle, name.as_ptr());
                if pointer.is_null() {
                    Err(format!("NVML lacks {}", name.to_string_lossy()))
                } else {
                    Ok(pointer)
                }
            };
            let init = std::mem::transmute::<*mut c_void, InitFn>(symbol(c"nvmlInit_v2")?);
            let nvml = Self {
                device_count: std::mem::transmute::<*mut c_void, DeviceCountFn>(symbol(
                    c"nvmlDeviceGetCount_v2",
                )?),
                device_by_index: std::mem::transmute::<*mut c_void, DeviceByIndexFn>(symbol(
                    c"nvmlDeviceGetHandleByIndex_v2",
                )?),
                memory_info: std::mem::transmute::<*mut c_void, MemoryInfoFn>(symbol(
                    c"nvmlDeviceGetMemoryInfo",
                )?),
            };
            match init() {
                NVML_SUCCESS => Ok(nvml),
                code => Err(format!("nvmlInit failed with code {code}")),
            }
        }
    }

    /// The memory of all devices, or `None` when a device reports none.
    fn sample(&self) -> Option<MemorySample> {
        let mut count: c_uint = 0;
        // SAFETY: the out-pointers are valid for the duration of each call.
        unsafe {
            if (self.device_count)(&mut count) != NVML_SUCCESS || count == 0 {
                return None;
            }
            let mut sample = MemorySample { used: 0, total: 0 };
            for index in 0..count {
                let mut device: NvmlDevice = std::ptr::null_mut();
                if (self.device_by_index)(index, &mut device) != NVML_SUCCESS {
                    return None;
                }
                let mut memory = NvmlMemory::default();
                if (self.memory_info)(device, &mut memory) != NVML_SUCCESS || memory.total == 0 {
                    return None;
                }
                sample.used += memory.used;
                sample.total += memory.total;
            }
            Some(sample)
        }
    }
}

fn last_dl_error() -> String {
    // SAFETY: dlerror returns NULL or a NUL-terminated string that stays
    // valid until the next dl call on this thread.
    unsafe {
        let message = dlerror();
        if message.is_null() {
            "cannot load libnvidia-ml.so.1".to_owned()
        } else {
            CStr::from_ptr(message).to_string_lossy().into_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_amdgpu_counters() {
        let drm = tempfile::tempdir().unwrap();
        let device = drm.path().join("card1/device");
        fs::create_dir_all(&device).unwrap();
        fs::create_dir_all(drm.path().join("card1-DP-1")).unwrap();
        for (name, value) in [
            ("mem_info_vram_used", 100),
            ("mem_info_vram_total", 1000),
            ("mem_info_gtt_used", 20),
            ("mem_info_gtt_total", 5000),
        ] {
            fs::write(device.join(name), format!("{value}\n")).unwrap();
        }
        let devices = amdgpu_devices(drm.path());
        assert_eq!(devices, std::slice::from_ref(&device));
        assert_eq!(
            MemoryProbe::Amdgpu(devices).sample(&[]),
            Some(MemorySample {
                used: 120,
                total: 6000
            })
        );
    }

    #[test]
    fn parses_meminfo_fields() {
        let text = "MemTotal:       131072 kB\nMemAvailable:    65536 kB\n";
        assert_eq!(meminfo_field(text, "MemAvailable"), Some(65536 * 1024));
        assert_eq!(meminfo_field(text, "Mem"), None);
        let sample = host_sample(&[]).unwrap();
        assert!(sample.used > 0 && sample.total > sample.used);
    }
}
