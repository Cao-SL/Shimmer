//! 平台相关的进程管理：Windows 的 Job Object、关闭错误弹窗、查询进程是否存在。

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode};
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

    /// 子进程所在的 Job。句柄关闭时（包括父进程异常退出）系统结束其中所有进程。
    pub struct Job(HANDLE);

    unsafe impl Send for Job {}

    impl Job {
        pub fn attach(child: &std::process::Child, memory_limit: u64) -> io::Result<Self> {
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Self(handle);
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_PROCESS_MEMORY
                    | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                    | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
                limits.BasicLimitInformation.ActiveProcessLimit = 1;
                limits.ProcessMemoryLimit = memory_limit as usize;
                let ok = SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                ) != 0
                    && AssignProcessToJobObject(handle, child.as_raw_handle()) != 0;
                if ok { Ok(job) } else { Err(io::Error::last_os_error()) }
            }
        }

        /// 子进程私有内存用量的峰值，不含共享内存
        pub fn peak_memory(&self) -> Option<u64> {
            unsafe {
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                let ok = QueryInformationJobObject(
                    self.0,
                    JobObjectExtendedLimitInformation,
                    (&raw mut limits).cast(),
                    size_of_val(&limits) as u32,
                    std::ptr::null_mut(),
                );
                (ok != 0).then_some(limits.PeakProcessMemoryUsed as u64)
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    /// 崩溃时直接退出，不弹窗、不等错误报告
    pub fn quiet_crashes() {
        unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    }

    /// 本进程的内存峰值：(工作集峰值, 私有提交峰值)，字节。工作集含映射进来的共享内存页。
    pub fn own_peak_memory() -> Option<(u64, u64)> {
        use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        unsafe {
            let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            let ok = GetProcessMemoryInfo(GetCurrentProcess(), &raw mut c, c.cb) != 0;
            ok.then_some((c.PeakWorkingSetSize as u64, c.PeakPagefileUsage as u64))
        }
    }

    pub fn process_alive(pid: u32) -> bool {
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if handle.is_null() {
                return false;
            }
            let alive = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
            CloseHandle(handle);
            alive
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::io;

    /// Unix 没有 Job Object：父进程退出时，子进程读到标准输入关闭后自己退出。
    /// 内存上限在 macOS 上没有等价手段，只有 LibRaw 自己的上限。
    pub struct Job;

    impl Job {
        pub fn attach(_child: &std::process::Child, _memory_limit: u64) -> io::Result<Self> {
            Ok(Self)
        }

        pub fn peak_memory(&self) -> Option<u64> {
            None
        }
    }

    pub fn quiet_crashes() {}

    /// macOS 未实现（待第二段按需要补）
    pub fn own_peak_memory() -> Option<(u64, u64)> {
        None
    }

    pub fn process_alive(pid: u32) -> bool {
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
}

pub use imp::*;
