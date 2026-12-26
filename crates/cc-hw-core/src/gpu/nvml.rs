//! NVIDIA cards, through the NVML library of the driver. It is loaded at run time, so cc-hw
//! needs no NVIDIA files to build or to run on other computers.

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::{c_uint, c_ulonglong};

type Device = *mut c_void;
type Status = c_uint;
const SUCCESS: Status = 0;
const INSUFFICIENT_SIZE: Status = 7;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Memory {
    total: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Utilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessInfo {
    pid: c_uint,
    used_gpu_memory: c_ulonglong,
    gpu_instance_id: c_uint,
    compute_instance_id: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessSample {
    pid: c_uint,
    time_stamp: c_ulonglong,
    sm_util: c_uint,
    mem_util: c_uint,
    enc_util: c_uint,
    dec_util: c_uint,
}

type ProcessList = unsafe extern "C" fn(Device, *mut c_uint, *mut ProcessInfo) -> Status;

pub struct Nvml {
    // Keeps the functions below loaded.
    _lib: libloading::Library,
    device: Device,
    shutdown: unsafe extern "C" fn() -> Status,
    memory: unsafe extern "C" fn(Device, *mut Memory) -> Status,
    rates: unsafe extern "C" fn(Device, *mut Utilization) -> Status,
    graphics: Option<ProcessList>,
    compute: Option<ProcessList>,
    samples: Option<unsafe extern "C" fn(Device, *mut ProcessSample, *mut c_uint, c_ulonglong) -> Status>,
}

/// "Memory is not available" as NVML says it for a process.
const NOT_AVAILABLE: c_ulonglong = c_ulonglong::MAX;

impl Nvml {
    /// Loads the library and takes the card with the most memory. None without an NVIDIA driver.
    pub fn open() -> Option<Nvml> {
        let name = std::env::var("CC_HW_NVML").ok().filter(|n| !n.is_empty()).unwrap_or_else(|| "libnvidia-ml.so.1".into());
        // SAFETY: the library is the driver's own; loading it runs its initialisers. The symbols
        // are declared as the NVML header declares them.
        unsafe {
            let lib = libloading::Library::new(&name).ok()?;
            let init: unsafe extern "C" fn() -> Status = *lib.get(b"nvmlInit_v2\0").ok()?;
            let shutdown: unsafe extern "C" fn() -> Status = *lib.get(b"nvmlShutdown\0").ok()?;
            let count: unsafe extern "C" fn(*mut c_uint) -> Status = *lib.get(b"nvmlDeviceGetCount_v2\0").ok()?;
            let handle: unsafe extern "C" fn(c_uint, *mut Device) -> Status = *lib.get(b"nvmlDeviceGetHandleByIndex_v2\0").ok()?;
            let memory: unsafe extern "C" fn(Device, *mut Memory) -> Status = *lib.get(b"nvmlDeviceGetMemoryInfo\0").ok()?;
            let rates: unsafe extern "C" fn(Device, *mut Utilization) -> Status = *lib.get(b"nvmlDeviceGetUtilizationRates\0").ok()?;
            let graphics = lib.get::<ProcessList>(b"nvmlDeviceGetGraphicsRunningProcesses_v3\0").ok().map(|s| *s);
            let compute = lib.get::<ProcessList>(b"nvmlDeviceGetComputeRunningProcesses_v3\0").ok().map(|s| *s);
            let samples = lib.get(b"nvmlDeviceGetProcessUtilization\0").ok().map(|s| *s);
            if init() != SUCCESS {
                return None;
            }
            let mut devices = 0;
            let mut best: Option<(u64, Device)> = None;
            if count(&mut devices) == SUCCESS {
                for index in 0..devices {
                    let mut device: Device = std::ptr::null_mut();
                    let mut info = Memory::default();
                    if handle(index, &mut device) == SUCCESS && memory(device, &mut info) == SUCCESS && best.is_none_or(|(most, _)| info.total > most) {
                        best = Some((info.total, device));
                    }
                }
            }
            let Some((_, device)) = best else {
                shutdown();
                return None;
            };
            Some(Nvml { _lib: lib, device, shutdown, memory, rates, graphics, compute, samples })
        }
    }

    /// (total, used) bytes of the card's memory.
    pub fn memory(&self) -> Option<(u64, u64)> {
        let mut info = Memory::default();
        // SAFETY: `info` has the layout NVML writes, the device came from NVML.
        (unsafe { (self.memory)(self.device, &mut info) } == SUCCESS).then_some((info.total, info.used))
    }

    /// Percent of the time the card was busy lately.
    pub fn busy(&self) -> Option<f64> {
        let mut info = Utilization::default();
        // SAFETY: as above.
        (unsafe { (self.rates)(self.device, &mut info) } == SUCCESS).then_some(info.gpu as f64)
    }

    /// Bytes of the card's memory each process holds.
    pub fn processes(&self) -> HashMap<i32, u64> {
        let mut out: HashMap<i32, u64> = HashMap::new();
        for list in [self.graphics, self.compute].into_iter().flatten() {
            let mut infos = vec![ProcessInfo::default(); 64];
            for _ in 0..3 {
                let mut count = infos.len() as c_uint;
                // SAFETY: `count` says how many entries the buffer holds; NVML writes at most that many.
                let status = unsafe { list(self.device, &mut count, infos.as_mut_ptr()) };
                if status == INSUFFICIENT_SIZE {
                    infos.resize(count as usize + 16, ProcessInfo::default());
                    continue;
                }
                if status == SUCCESS {
                    for info in &infos[..(count as usize).min(infos.len())] {
                        let bytes = if info.used_gpu_memory == NOT_AVAILABLE { 0 } else { info.used_gpu_memory };
                        // A process that draws and computes is in both lists with the same memory.
                        let held = out.entry(info.pid as i32).or_insert(0);
                        *held = (*held).max(bytes);
                    }
                }
                break;
            }
        }
        out
    }

    /// Percent of the card each process used since `since` (microseconds since 1970).
    pub fn utilization(&self, since: u64) -> HashMap<i32, f64> {
        let mut out = HashMap::new();
        let Some(samples) = self.samples else { return out };
        let mut buffer = vec![ProcessSample::default(); 128];
        for _ in 0..3 {
            let mut count = buffer.len() as c_uint;
            // SAFETY: as in `processes`.
            let status = unsafe { samples(self.device, buffer.as_mut_ptr(), &mut count, since) };
            if status == INSUFFICIENT_SIZE {
                buffer.resize(count as usize + 32, ProcessSample::default());
                continue;
            }
            if status == SUCCESS {
                for sample in &buffer[..(count as usize).min(buffer.len())] {
                    out.insert(sample.pid as i32, sample.sm_util as f64);
                }
            }
            break;
        }
        out
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: the counterpart of the nvmlInit_v2 in `open`.
        unsafe {
            (self.shutdown)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// A library with the functions cc-hw uses and made-up answers: two cards, the second one
    /// bigger; two processes, one of them in both lists.
    const STAND_IN: &str = r#"
        typedef struct { unsigned long long total, free, used; } memory_t;
        typedef struct { unsigned int gpu, memory; } rates_t;
        typedef struct { unsigned int pid; unsigned long long mem; unsigned int gi, ci; } process_t;
        typedef struct { unsigned int pid; unsigned long long stamp; unsigned int sm, mem, enc, dec; } sample_t;
        static int cards[2];
        int nvmlInit_v2(void) { return 0; }
        int nvmlShutdown(void) { return 0; }
        int nvmlDeviceGetCount_v2(unsigned int *n) { *n = 2; return 0; }
        int nvmlDeviceGetHandleByIndex_v2(unsigned int i, void **d) { *d = &cards[i]; return 0; }
        int nvmlDeviceGetMemoryInfo(void *d, memory_t *m) {
            int big = d == &cards[1];
            m->total = (big ? 24ull : 8ull) << 30; m->used = big ? 3ull << 30 : 0; m->free = m->total - m->used; return 0; }
        int nvmlDeviceGetUtilizationRates(void *d, rates_t *r) { r->gpu = d == &cards[1] ? 42 : 1; r->memory = 0; return 0; }
        int nvmlDeviceGetGraphicsRunningProcesses_v3(void *d, unsigned int *n, process_t *p) {
            if (*n < 2) { *n = 2; return 7; }
            p[0].pid = 100; p[0].mem = 1ull << 30; p[1].pid = 200; p[1].mem = 0xFFFFFFFFFFFFFFFFull; *n = 2; return 0; }
        int nvmlDeviceGetComputeRunningProcesses_v3(void *d, unsigned int *n, process_t *p) {
            if (*n < 1) { *n = 1; return 7; }
            p[0].pid = 100; p[0].mem = 1ull << 30; *n = 1; return 0; }
        int nvmlDeviceGetProcessUtilization(void *d, sample_t *s, unsigned int *n, unsigned long long since) {
            if (*n < 1) { *n = 1; return 7; }
            s[0].pid = 100; s[0].stamp = since + 1; s[0].sm = since ? 30 : 60; *n = 1; return 0; }
    "#;

    #[test]
    fn reads_a_card_through_a_stand_in_library() {
        let dir = std::env::temp_dir().join(format!("cc-hw-test-nvml-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (source, lib) = (dir.join("nvml.c"), dir.join("libnvml-stand-in.so"));
        std::fs::write(&source, STAND_IN).unwrap();
        let built = Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(&lib).arg(&source).status();
        if !built.is_ok_and(|s| s.success()) {
            eprintln!("no C compiler, the NVML stand-in is not tested");
            return;
        }
        // SAFETY: tests that read this variable do not run at the same time (only this one does).
        unsafe { std::env::set_var("CC_HW_NVML", &lib) };
        let nvml = Nvml::open().expect("the stand-in loads");
        unsafe { std::env::remove_var("CC_HW_NVML") };
        assert_eq!(nvml.memory(), Some((24 << 30, 3 << 30)), "the card with more memory is taken");
        assert_eq!(nvml.busy(), Some(42.0));
        assert_eq!(nvml.processes(), HashMap::from([(100, 1 << 30), (200, 0)]));
        assert_eq!(nvml.utilization(5), HashMap::from([(100, 30.0)]));
        drop(nvml);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
