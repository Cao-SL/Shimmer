//! 系统、处理器和显卡信息。只取型号和版本，不取电脑名、用户名、序列号。

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug)]
pub struct SystemInfo {
    pub os: String,
    pub cpu: String,
    pub logical_cpus: usize,
    pub gpus: Vec<Gpu>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Gpu {
    pub name: String,
    pub driver: String,
    pub vram_mb: u64,
    /// 软件渲染器（Windows 的 Microsoft Basic Render Driver）
    pub software: bool,
}

pub fn collect() -> SystemInfo {
    SystemInfo {
        os: os::version(),
        cpu: os::cpu(),
        logical_cpus: std::thread::available_parallelism().map_or(0, |n| n.get()),
        gpus: os::gpus(),
    }
}

#[cfg(windows)]
mod os {
    use super::Gpu;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIDevice, IDXGIFactory1};
    use windows::core::Interface;
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn reg_string(key: &str, value: &str) -> Option<String> {
        let mut buf = [0u16; 256];
        let mut size = size_of_val(&buf) as u32;
        let code = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                wide(key).as_ptr(),
                wide(value).as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        (code == 0).then(|| String::from_utf16_lossy(&buf[..size as usize / 2]).trim_end_matches('\0').trim().to_string())
    }

    fn reg_u32(key: &str, value: &str) -> Option<u32> {
        let mut data = 0u32;
        let mut size = 4u32;
        let code = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                wide(key).as_ptr(),
                wide(value).as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&raw mut data).cast(),
                &mut size,
            )
        };
        (code == 0).then_some(data)
    }

    pub fn version() -> String {
        const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let get = |v| reg_string(KEY, v).unwrap_or_default();
        format!("Windows {} {}.{}", get("DisplayVersion"), get("CurrentBuild"), reg_u32(KEY, "UBR").unwrap_or(0))
    }

    pub fn cpu() -> String {
        reg_string(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").unwrap_or_default()
    }

    pub fn gpus() -> Vec<Gpu> {
        let mut list = Vec::new();
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return list };
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(list.len() as u32) } {
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { break };
            let name = String::from_utf16_lossy(&desc.Description);
            let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.map_or(String::new(), |v| {
                let v = v as u64;
                format!("{}.{}.{}.{}", v >> 48, v >> 32 & 0xFFFF, v >> 16 & 0xFFFF, v & 0xFFFF)
            });
            list.push(Gpu {
                name: name.trim_end_matches('\0').trim().to_string(),
                driver,
                vram_mb: desc.DedicatedVideoMemory as u64 / 1024 / 1024,
                // 0x1414/0x8C 是微软的软件渲染器，有些系统上不带软件标志
                software: desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
                    || (desc.VendorId == 0x1414 && desc.DeviceId == 0x8C),
            });
        }
        list
    }
}

#[cfg(not(windows))]
mod os {
    use super::Gpu;
    use std::process::Command;

    fn output(cmd: &str, args: &[&str]) -> String {
        Command::new(cmd)
            .args(args)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    }

    pub fn version() -> String {
        format!("macOS {} {}", output("sw_vers", &["-productVersion"]), output("sw_vers", &["-buildVersion"]))
    }

    pub fn cpu() -> String {
        output("sysctl", &["-n", "machdep.cpu.brand_string"])
    }

    pub fn gpus() -> Vec<Gpu> {
        // 只取型号，不取显示器信息
        let text = output("system_profiler", &["SPDisplaysDataType", "-json"]);
        let json: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let items = json["SPDisplaysDataType"].as_array().cloned().unwrap_or_default();
        items
            .iter()
            .map(|g| Gpu {
                name: g["sppci_model"].as_str().unwrap_or("未知").to_string(),
                driver: "随 macOS".into(),
                vram_mb: 0,
                software: false,
            })
            .collect()
    }
}
