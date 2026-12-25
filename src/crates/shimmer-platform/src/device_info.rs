//! 这台电脑的处理器、内存、显卡（ARCH-20261216-02）。只在打开 `device-info` 功能时编译，发布版不带。
//!
//! 只读系统接口，不读注册表里别的内容，也不取计算机名、序列号之类能认出这台电脑的东西。

/// 显卡在系统里登记的信息。名字用来和内核列出的渲染设备对上。
#[derive(Clone, Debug, PartialEq)]
pub struct Gpu {
    pub name: String,
    pub driver: Option<String>,
    pub dedicated_memory_bytes: Option<u64>,
}

/// 处理器型号
pub fn cpu_name() -> Option<String> {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::__cpuid;
        if __cpuid(0x8000_0000).eax < 0x8000_0004 {
            return None;
        }
        let mut b = Vec::with_capacity(48);
        for leaf in 0x8000_0002u32..=0x8000_0004 {
            let r = __cpuid(leaf);
            for v in [r.eax, r.ebx, r.ecx, r.edx] {
                b.extend(v.to_le_bytes());
            }
        }
        let s = String::from_utf8_lossy(&b).replace('\0', "").trim().to_owned();
        (!s.is_empty()).then_some(s)
    }
    #[cfg(all(not(target_arch = "x86_64"), target_os = "macos"))]
    {
        mac::text(c"machdep.cpu.brand_string")
    }
    #[cfg(all(not(target_arch = "x86_64"), not(target_os = "macos")))]
    {
        None
    }
}

/// 物理内存
#[cfg(windows)]
pub fn memory_bytes() -> Option<u64> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: 结构体按要求填了自己的大小，系统只往里写
    unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
    Some(m.ullTotalPhys)
}

#[cfg(target_os = "macos")]
pub fn memory_bytes() -> Option<u64> {
    mac::number(c"hw.memsize")
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn memory_bytes() -> Option<u64> {
    None
}

/// 系统登记的显卡和驱动版本。查不到时是空的（macOS 的显卡驱动随系统，不单独有版本）
#[cfg(windows)]
pub fn gpus() -> Vec<Gpu> {
    use windows::{
        Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1},
        core::Interface,
    };
    let mut out = Vec::new();
    // SAFETY: 都是系统的只读查询，COM 对象由 windows 库管生命周期
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        for i in 0..16 {
            let Ok(adapter) = factory.EnumAdapters1(i) else { break };
            let Ok(d) = adapter.GetDesc1() else { continue };
            let end = d.Description.iter().position(|c| *c == 0).unwrap_or(d.Description.len());
            let driver = adapter.CheckInterfaceSupport(&IDXGIDevice::IID).ok().map(|v| {
                let v = v as u64;
                format!("{}.{}.{}.{}", v >> 48, v >> 32 & 0xffff, v >> 16 & 0xffff, v & 0xffff)
            });
            out.push(Gpu {
                name: String::from_utf16_lossy(&d.Description[..end]),
                driver,
                dedicated_memory_bytes: Some(d.DedicatedVideoMemory as u64),
            });
        }
    }
    out
}

#[cfg(not(windows))]
pub fn gpus() -> Vec<Gpu> {
    Vec::new()
}

/// 系统版本，比 [`crate::os_version`] 多一个 macOS 的版本号
pub fn os() -> String {
    #[cfg(target_os = "macos")]
    if let Some(v) = mac::text(c"kern.osproductversion") {
        return format!("macOS {v}");
    }
    crate::os_version()
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::CStr;

    fn read(name: &CStr, buf: &mut [u8]) -> Option<usize> {
        let mut len = buf.len();
        // SAFETY: 名字是以 0 结尾的字符串；系统最多写 len 字节，并把实际长度写回 len
        let r =
            unsafe { libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
        (r == 0).then_some(len.min(buf.len()))
    }

    pub fn text(name: &CStr) -> Option<String> {
        let mut b = [0u8; 256];
        let n = read(name, &mut b)?;
        let s = String::from_utf8_lossy(&b[..n]).trim_end_matches('\0').trim().to_owned();
        (!s.is_empty()).then_some(s)
    }

    pub fn number(name: &CStr) -> Option<u64> {
        let mut b = [0u8; 8];
        (read(name, &mut b)? == 8).then(|| u64::from_ne_bytes(b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 本机查得到() {
        eprintln!("{} / {:?} / {:?} / {:?}", os(), cpu_name(), memory_bytes(), gpus());
        assert!(!os().is_empty());
        if cfg!(any(windows, target_os = "macos")) {
            assert!(memory_bytes().unwrap() > 1 << 30);
        }
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert!(cpu_name().is_some());
        }
    }
}
