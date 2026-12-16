//! LibRaw 的薄 C 接口。
//!
//! LibRaw 遇到坏文件可能直接崩溃，所以只应在解码子进程里使用。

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
    nef_compression: u32,
    is_xtrans: u32,
    data_errors: u32,
}

type ProgressFn = extern "C" fn(*mut c_void, *const c_char, c_int, c_int) -> c_int;

unsafe extern "C" {
    fn tv_raw_quiet_abort();
    fn tv_raw_new(progress: ProgressFn, user: *mut c_void, max_raw_memory_mb: u32) -> *mut c_void;
    fn tv_raw_free(raw: *mut c_void);
    fn tv_raw_open(raw: *mut c_void, data: *const u8, len: usize) -> c_int;
    fn tv_raw_info(raw: *mut c_void, out: *mut RawInfo);
    fn tv_raw_unpack(raw: *mut c_void) -> c_int;
    fn tv_raw_process(raw: *mut c_void, quality: c_int) -> c_int;
    fn tv_raw_image_size(raw: *mut c_void, width: *mut u32, height: *mut u32) -> c_int;
    fn tv_raw_copy_rgb16(raw: *mut c_void, dst: *mut u16, bytes: usize) -> c_int;
    fn tv_raw_jpeg_preview(
        raw: *mut c_void,
        data: *mut *const u8,
        len: *mut usize,
        width: *mut u32,
        height: *mut u32,
    ) -> c_int;
    fn tv_raw_strerror(code: c_int) -> *const c_char;
    fn tv_raw_version() -> *const c_char;
    fn tv_raw_capabilities() -> u32;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub code: i32,
    pub message: String,
}

fn check(code: c_int) -> Result<(), Error> {
    if code == 0 {
        return Ok(());
    }
    // open_datastream 在个别情况下返回正的 errno，同样按失败处理
    let message = text(unsafe { tv_raw_strerror(code) });
    Err(Error { code, message })
}

fn text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

#[derive(Debug, Clone)]
pub struct Info {
    pub make: String,
    pub model: String,
    /// LibRaw 选用的解码函数名
    pub decoder: String,
    pub raw_width: u32,
    pub raw_height: u32,
    pub width: u32,
    pub height: u32,
    /// 尼康 makernotes 里的 NEFCompression：13 是高效率 HE，14 是 HE*
    pub nef_compression: u32,
    pub is_xtrans: bool,
    /// 解包时遇到的数据错误个数
    pub data_errors: u32,
}

/// 进度回调：阶段名、当前步、总步数。返回 false 表示取消。
pub type Progress<'a> = Box<dyn FnMut(&str, i32, i32) -> bool + 'a>;

/// 一张 RAW 照片的解码过程。生命周期跟着输入数据，LibRaw 不复制输入。
pub struct Raw<'a> {
    raw: *mut c_void,
    _progress: Box<Progress<'a>>,
    _input: PhantomData<&'a [u8]>,
}

extern "C" fn progress_hook(user: *mut c_void, stage: *const c_char, i: c_int, n: c_int) -> c_int {
    let f = unsafe { &mut *user.cast::<Progress<'_>>() };
    let go_on = f(&text(stage), i, n);
    c_int::from(!go_on)
}

impl<'a> Raw<'a> {
    pub fn open(
        data: &'a [u8],
        max_raw_memory_mb: u32,
        progress: Progress<'a>,
    ) -> Result<Self, Error> {
        let mut progress = Box::new(progress);
        let user: *mut Progress<'a> = &mut *progress;
        let raw = unsafe { tv_raw_new(progress_hook, user.cast(), max_raw_memory_mb) };
        if raw.is_null() {
            return Err(Error {
                code: -100007,
                message: "LibRaw init failed".into(),
            });
        }
        let this = Self {
            raw,
            _progress: progress,
            _input: PhantomData,
        };
        check(unsafe { tv_raw_open(this.raw, data.as_ptr(), data.len()) })?;
        Ok(this)
    }

    pub fn info(&self) -> Info {
        let mut i = std::mem::MaybeUninit::<RawInfo>::uninit();
        let i = unsafe {
            tv_raw_info(self.raw, i.as_mut_ptr());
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
            nef_compression: i.nef_compression,
            is_xtrans: i.is_xtrans != 0,
            data_errors: i.data_errors,
        }
    }

    pub fn unpack(&mut self) -> Result<(), Error> {
        check(unsafe { tv_raw_unpack(self.raw) })
    }

    /// quality 对应 LibRaw 的 user_qual：2 是 PPG（X-Trans 为单次），3 是 AHD（X-Trans 为三次）
    pub fn process(&mut self, quality: i32) -> Result<(), Error> {
        check(unsafe { tv_raw_process(self.raw, quality) })
    }

    /// 处理后的尺寸，已计入旋转
    pub fn image_size(&self) -> Result<(u32, u32), Error> {
        let (mut w, mut h) = (0, 0);
        check(unsafe { tv_raw_image_size(self.raw, &mut w, &mut h) })?;
        Ok((w, h))
    }

    /// 把 16 位 RGB 直接写进调用方的缓冲区，长度必须等于 宽×高×3
    pub fn copy_rgb16(&mut self, dst: &mut [u16]) -> Result<(), Error> {
        let bytes = std::mem::size_of_val(dst);
        check(unsafe { tv_raw_copy_rgb16(self.raw, dst.as_mut_ptr(), bytes) })
    }

    /// 内嵌 JPEG 预览：数据、宽、高
    pub fn jpeg_preview(&mut self) -> Result<(&[u8], u32, u32), Error> {
        let (mut data, mut len, mut w, mut h) = (std::ptr::null(), 0, 0, 0);
        check(unsafe { tv_raw_jpeg_preview(self.raw, &mut data, &mut len, &mut w, &mut h) })?;
        Ok((unsafe { std::slice::from_raw_parts(data, len) }, w, h))
    }
}

impl Drop for Raw<'_> {
    fn drop(&mut self) {
        unsafe { tv_raw_free(self.raw) };
    }
}

pub fn version() -> String {
    text(unsafe { tv_raw_version() })
}

/// LibRaw 的 LIBRAW_CAPS_* 位：编译进了哪些可选能力
pub fn capabilities() -> u32 {
    unsafe { tv_raw_capabilities() }
}

/// 让 C++ 一侧的 abort 和断言直接结束进程，不弹窗、不生成错误报告
pub fn quiet_abort() {
    unsafe { tv_raw_quiet_abort() };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_the_pinned_snapshot() {
        assert!(version().starts_with("0.23.0"), "{}", version());
    }

    #[test]
    fn garbage_is_rejected_not_crashed() {
        for data in [
            &b"hello, this is not a photo"[..],
            &[0u8; 4096][..],
            &[0xffu8; 1][..],
        ] {
            let r = Raw::open(data, 1024, Box::new(|_, _, _| true));
            assert!(r.is_err());
        }
    }
}
