//! LibRaw 的薄 C 接口（`csrc/shimmer_raw.cpp`）。
//!
//! LibRaw 遇到坏文件可能直接崩溃，所以只应在解码子进程里使用，主程序不链接本包。
//! LibRaw 按 CDDL-1.0 条款使用（ADR-0007 第 4、8 条）。
//!
//! 构建时没有 LibRaw 源码的话，[`available`] 返回 false，所有操作返回错误（见 build.rs）。

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub code: i32,
    pub message: String,
}

/// LibRaw 自己的错误码：不支持的文件格式
pub const LIBRAW_FILE_UNSUPPORTED: i32 = -2;
/// 本包的错误码：构建时没有编进 LibRaw
pub const E_NOT_BUILT: i32 = -200100;

#[derive(Debug, Clone, Default)]
pub struct Info {
    pub make: String,
    pub model: String,
    /// LibRaw 选用的解码函数名
    pub decoder: String,
    pub raw_width: u32,
    pub raw_height: u32,
    pub width: u32,
    pub height: u32,
    /// LibRaw 的 flip：0 不转，3 转 180°，5 逆时针 90°，6 顺时针 90°
    pub flip: i32,
    /// 传感器颜色数：1 单色，3 普通，4 少数四色传感器
    pub colors: u32,
    pub is_xtrans: bool,
    /// 解包时遇到的数据错误个数
    pub data_errors: u32,
    /// LibRaw 的 LIBRAW_WARN_* 位
    pub process_warnings: u32,
    /// 处理时实际用的白平衡系数：R、G、B、G2
    pub pre_mul: [f32; 4],
    /// 文件里记录的拍摄白平衡系数，没有时为 0
    pub cam_mul: [f32; 4],
    /// 相机 RGB → 线性 sRGB（D65）
    pub rgb_cam: [[f32; 4]; 3],
    /// XYZ（D65）→ 相机 RGB；全 0 表示没有这台相机的色彩矩阵
    pub cam_xyz: [[f32; 3]; 4],
}

/// LibRaw 的 LIBRAW_WARN_BAD_CAMERA_WB：文件里的拍摄白平衡不可用，改用了自动白平衡
pub const WARN_BAD_CAMERA_WB: u32 = 1 << 2;

/// 进度回调：阶段名、当前步、总步数。返回 false 表示取消。
pub type Progress<'a> = Box<dyn FnMut(&str, i32, i32) -> bool + 'a>;

#[cfg(shimmer_libraw)]
mod imp {
    use super::*;
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::marker::PhantomData;

    #[repr(C)]
    struct RawInfo {
        make: [c_char; 64],
        model: [c_char; 64],
        decoder: [c_char; 64],
        raw_width: u32,
        raw_height: u32,
        width: u32,
        height: u32,
        flip: i32,
        colors: u32,
        is_xtrans: u32,
        data_errors: u32,
        process_warnings: u32,
        pre_mul: [f32; 4],
        cam_mul: [f32; 4],
        rgb_cam: [[f32; 4]; 3],
        cam_xyz: [[f32; 3]; 4],
    }

    type ProgressFn = extern "C" fn(*mut c_void, *const c_char, c_int, c_int) -> c_int;

    unsafe extern "C" {
        fn sr_raw_quiet_abort();
        fn sr_raw_new(progress: ProgressFn, user: *mut c_void, max_raw_memory_mb: u32) -> *mut c_void;
        fn sr_raw_free(raw: *mut c_void);
        fn sr_raw_open(raw: *mut c_void, data: *const u8, len: usize) -> c_int;
        fn sr_raw_info(raw: *mut c_void, out: *mut RawInfo);
        fn sr_raw_unpack(raw: *mut c_void) -> c_int;
        fn sr_raw_process(raw: *mut c_void, quality: c_int) -> c_int;
        fn sr_raw_image_size(raw: *mut c_void, width: *mut u32, height: *mut u32) -> c_int;
        fn sr_raw_copy_rgb16(raw: *mut c_void, dst: *mut u16, bytes: usize) -> c_int;
        fn sr_raw_jpeg_preview(
            raw: *mut c_void,
            data: *mut *const u8,
            len: *mut usize,
            width: *mut u32,
            height: *mut u32,
        ) -> c_int;
        fn sr_raw_strerror(code: c_int) -> *const c_char;
        fn sr_raw_version() -> *const c_char;
        fn sr_raw_capabilities() -> u32;
    }

    fn check(code: c_int) -> Result<(), Error> {
        if code == 0 {
            return Ok(());
        }
        // open_datastream 在个别情况下返回正的 errno，同样按失败处理
        // SAFETY: sr_raw_strerror 对任何整数都返回静态字符串
        let message = text(unsafe { sr_raw_strerror(code) });
        Err(Error { code, message })
    }

    fn text(p: *const c_char) -> String {
        if p.is_null() {
            return String::new();
        }
        // SAFETY: 包装层保证字符串以 0 结尾
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }

    /// 一张 RAW 照片的解码过程。生命周期跟着输入数据，LibRaw 不复制输入。
    pub struct Raw<'a> {
        raw: *mut c_void,
        _progress: Box<Progress<'a>>,
        _input: PhantomData<&'a [u8]>,
    }

    extern "C" fn progress_hook(user: *mut c_void, stage: *const c_char, i: c_int, n: c_int) -> c_int {
        // SAFETY: user 是 Raw::open 里装箱的回调，Raw 存活期间一直有效
        let f = unsafe { &mut *user.cast::<Progress<'_>>() };
        let go_on = f(&text(stage), i, n);
        c_int::from(!go_on)
    }

    impl<'a> Raw<'a> {
        pub fn open(data: &'a [u8], max_raw_memory_mb: u32, progress: Progress<'a>) -> Result<Self, Error> {
            let mut progress = Box::new(progress);
            let user: *mut Progress<'a> = &mut *progress;
            // SAFETY: 回调和 user 在 Raw 存活期间有效
            let raw = unsafe { sr_raw_new(progress_hook, user.cast(), max_raw_memory_mb) };
            if raw.is_null() {
                return Err(Error { code: -100007, message: "LibRaw init failed".into() });
            }
            let this = Self { raw, _progress: progress, _input: PhantomData };
            // SAFETY: data 的生命周期与 Raw 绑定
            check(unsafe { sr_raw_open(this.raw, data.as_ptr(), data.len()) })?;
            Ok(this)
        }

        pub fn info(&self) -> Info {
            let mut i = std::mem::MaybeUninit::<RawInfo>::uninit();
            // SAFETY: sr_raw_info 先清零再填写整个结构
            let i = unsafe {
                sr_raw_info(self.raw, i.as_mut_ptr());
                i.assume_init()
            };
            Info {
                make: text(i.make.as_ptr()),
                model: text(i.model.as_ptr()),
                decoder: text(i.decoder.as_ptr()),
                raw_width: i.raw_width,
                raw_height: i.raw_height,
                width: i.width,
                height: i.height,
                flip: i.flip,
                colors: i.colors,
                is_xtrans: i.is_xtrans != 0,
                data_errors: i.data_errors,
                process_warnings: i.process_warnings,
                pre_mul: i.pre_mul,
                cam_mul: i.cam_mul,
                rgb_cam: i.rgb_cam,
                cam_xyz: i.cam_xyz,
            }
        }

        pub fn unpack(&mut self) -> Result<(), Error> {
            // SAFETY: raw 有效
            check(unsafe { sr_raw_unpack(self.raw) })
        }

        /// quality 对应 LibRaw 的 user_qual：2 是 PPG（X-Trans 为单次），3 是 AHD（X-Trans 为三次）
        pub fn process(&mut self, quality: i32) -> Result<(), Error> {
            // SAFETY: raw 有效
            check(unsafe { sr_raw_process(self.raw, quality) })
        }

        /// 处理后的尺寸，已计入旋转
        pub fn image_size(&self) -> Result<(u32, u32), Error> {
            let (mut w, mut h) = (0, 0);
            // SAFETY: raw 有效，输出指针指向本地变量
            check(unsafe { sr_raw_image_size(self.raw, &mut w, &mut h) })?;
            Ok((w, h))
        }

        /// 把 16 位 RGB 直接写进调用方的缓冲区，长度必须等于 宽×高×3
        pub fn copy_rgb16(&mut self, dst: &mut [u16]) -> Result<(), Error> {
            let bytes = std::mem::size_of_val(dst);
            // SAFETY: 包装层核对 bytes 与图像尺寸一致后才写
            check(unsafe { sr_raw_copy_rgb16(self.raw, dst.as_mut_ptr(), bytes) })
        }

        /// 内嵌 JPEG 预览：数据、宽、高。数据在下一次调用之前有效
        pub fn jpeg_preview(&mut self) -> Result<(&[u8], u32, u32), Error> {
            let (mut data, mut len, mut w, mut h) = (std::ptr::null(), 0, 0, 0);
            // SAFETY: 输出指针指向本地变量
            check(unsafe { sr_raw_jpeg_preview(self.raw, &mut data, &mut len, &mut w, &mut h) })?;
            if data.is_null() {
                return Err(Error { code: -200004, message: "preview is empty".into() });
            }
            // SAFETY: LibRaw 保证 data 指向 len 字节，直到下一次调用
            Ok((unsafe { std::slice::from_raw_parts(data, len) }, w, h))
        }
    }

    impl Drop for Raw<'_> {
        fn drop(&mut self) {
            // SAFETY: raw 由 sr_raw_new 创建，只释放一次
            unsafe { sr_raw_free(self.raw) };
        }
    }

    pub fn available() -> bool {
        true
    }

    pub fn version() -> String {
        // SAFETY: 返回静态字符串
        text(unsafe { sr_raw_version() })
    }

    pub fn capabilities() -> u32 {
        // SAFETY: 无参数
        unsafe { sr_raw_capabilities() }
    }

    pub fn quiet_abort() {
        // SAFETY: 只设置 CRT 行为
        unsafe { sr_raw_quiet_abort() };
    }
}

#[cfg(not(shimmer_libraw))]
mod imp {
    use super::*;

    fn missing() -> Error {
        Error { code: E_NOT_BUILT, message: "LibRaw is not built into this binary".into() }
    }

    /// 没有 LibRaw 时的空实现：一律返回"未编进来"。
    pub struct Raw<'a>(std::marker::PhantomData<&'a [u8]>);

    impl<'a> Raw<'a> {
        pub fn open(_data: &'a [u8], _max_raw_memory_mb: u32, _progress: Progress<'a>) -> Result<Self, Error> {
            Err(missing())
        }
        pub fn info(&self) -> Info {
            Info::default()
        }
        pub fn unpack(&mut self) -> Result<(), Error> {
            Err(missing())
        }
        pub fn process(&mut self, _quality: i32) -> Result<(), Error> {
            Err(missing())
        }
        pub fn image_size(&self) -> Result<(u32, u32), Error> {
            Err(missing())
        }
        pub fn copy_rgb16(&mut self, _dst: &mut [u16]) -> Result<(), Error> {
            Err(missing())
        }
        pub fn jpeg_preview(&mut self) -> Result<(&[u8], u32, u32), Error> {
            Err(missing())
        }
    }

    pub fn available() -> bool {
        false
    }
    pub fn version() -> String {
        String::new()
    }
    pub fn capabilities() -> u32 {
        0
    }
    pub fn quiet_abort() {}
}

/// 一张 RAW 照片的解码过程。
pub use imp::Raw;
/// 构建时是否编进了 LibRaw。
pub use imp::available;
/// LibRaw 的 LIBRAW_CAPS_* 位：编译进了哪些可选能力。
pub use imp::capabilities;
/// 让 C++ 一侧的 abort 和断言直接结束进程，不弹窗、不生成错误报告。
pub use imp::quiet_abort;
/// LibRaw 版本字符串，如 "0.23.0-Snapshot202611"。
pub use imp::version;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 版本是固定的快照() {
        if !available() {
            eprintln!("跳过：本次构建没有 LibRaw");
            return;
        }
        assert!(version().starts_with("0.23.0"), "{}", version());
    }

    #[test]
    fn 垃圾数据报错而不是崩溃() {
        for data in [&b"hello, this is not a photo"[..], &[0u8; 4096][..], &[0xffu8; 1][..]] {
            assert!(Raw::open(data, 1024, Box::new(|_, _, _| true)).is_err());
        }
    }
}
