//! WebP（libwebp）：编码器要整张图，用 32 位一像素的缓冲（3300 万像素约 130 MB），逐行填进去。
//! 文件外壳（RIFF、色彩配置、拍摄信息）自己写，压缩好的数据边出边写盘。
use super::{Head, Output, io_error};
use crate::{
    error::{ExportError, Reason, Result},
    render::{Rows, Tick},
};
use libwebp_sys as sys;
use std::{
    ffi::{c_int, c_void},
    io::{self, SeekFrom},
};

/// 释放 libwebp 的图
struct Picture(sys::WebPPicture);

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: 由 WebPPicture::new 初始化过；没分配过内存时它什么也不做
        unsafe { sys::WebPPictureFree(&mut self.0) }
    }
}

/// 两个回调共用的状态。libwebp 在调用 `WebPEncode` 的线程上回调。
struct Job<'a> {
    out: &'a mut dyn Output,
    /// 前 12 字节是 libwebp 自己的 RIFF 头，换成我们写的，跳过
    skip: usize,
    written: u64,
    error: Option<io::Error>,
    tick: &'a Tick<'a>,
    stopped: bool,
}

unsafe extern "C" fn write(data: *const u8, len: usize, pic: *const sys::WebPPicture) -> c_int {
    // SAFETY: custom_ptr 是下面 encode 里的 Job，整个 WebPEncode 期间有效且只有这里在用
    let job = unsafe { &mut *(*pic).custom_ptr.cast::<Job<'_>>() };
    if len == 0 {
        return 1;
    }
    // SAFETY: libwebp 保证 data 有 len 字节
    let data = unsafe { std::slice::from_raw_parts(data, len) };
    let n = job.skip.min(len);
    job.skip -= n;
    match job.out.write_all(&data[n..]) {
        Ok(()) => {
            job.written += (len - n) as u64;
            1
        }
        Err(e) => {
            job.error = Some(e);
            0
        }
    }
}

unsafe extern "C" fn progress(percent: c_int, pic: *const sys::WebPPicture) -> c_int {
    // SAFETY: user_data 与 custom_ptr 是同一个 Job，同一线程上先后使用
    let job = unsafe { &mut *(*pic).user_data.cast::<Job<'_>>() };
    if (job.tick)(percent as f32 / 100.0) {
        1
    } else {
        job.stopped = true;
        0
    }
}

fn chunk(out: &mut dyn Output, id: &[u8; 4], data: &[u8]) -> io::Result<()> {
    out.write_all(id)?;
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)?;
    if data.len() % 2 == 1 { out.write_all(&[0]) } else { Ok(()) }
}

/// `quality` 为 None 时无损
pub fn encode(
    quality: Option<u8>,
    head: &Head<'_>,
    rows: &mut dyn Rows,
    out: &mut dyn Output,
    tick: &Tick<'_>,
) -> Result<()> {
    let other = |s: &str| ExportError::new(Reason::Other, s);
    let mut config = sys::WebPConfig::new().map_err(|()| other("libwebp 版本不符"))?;
    match quality {
        Some(q) => {
            config.quality = f32::from(q);
            config.method = 4;
            // 试过 use_sharp_yuv（色度减半时照顾边缘）：三张测试图的误差都没有变小，色卡反而更大，不开
        }
        None => {
            // SAFETY: config 已初始化
            unsafe { sys::WebPConfigLosslessPreset(&mut config, 4) };
        }
    }
    config.thread_level = 1;
    // SAFETY: 只读 config
    if unsafe { sys::WebPValidateConfig(&config) } == 0 {
        return Err(other("libwebp 不接受这组设置"));
    }
    let mut pic = Picture(sys::WebPPicture::new().map_err(|()| other("libwebp 版本不符"))?);
    pic.0.use_argb = 1;
    pic.0.width = head.width as c_int;
    pic.0.height = head.height as c_int;
    // SAFETY: 尺寸已设好（上限由 ExportSettings::target_size 核对过）
    if unsafe { sys::WebPPictureAlloc(&mut pic.0) } == 0 {
        return Err(ExportError::new(Reason::OutOfMemory, "放不下整张图"));
    }
    let width = head.width as usize;
    let mut line = vec![0u8; width * 3];
    for y in 0..head.height as usize {
        rows.read_u8(1, &mut line)?;
        // SAFETY: WebPPictureAlloc 按 高×argb_stride 个像素分配，argb_stride ≥ 宽；第 y 行在范围内
        let dst = unsafe { std::slice::from_raw_parts_mut(pic.0.argb.add(y * pic.0.argb_stride as usize), width) };
        for (d, p) in dst.iter_mut().zip(line.as_chunks::<3>().0) {
            *d = u32::from_be_bytes([0xff, p[0], p[1], p[2]]);
        }
    }

    // RIFF 头，长度最后回来补；VP8X：0x20 有色彩配置，0x08 有拍摄信息
    let mut ext = [0u8; 10];
    ext[0] = 0x20 | 0x08;
    ext[4..7].copy_from_slice(&(head.width - 1).to_le_bytes()[..3]);
    ext[7..10].copy_from_slice(&(head.height - 1).to_le_bytes()[..3]);
    let start = |out: &mut dyn Output| {
        out.write_all(b"RIFF\0\0\0\0WEBP")?;
        chunk(out, b"VP8X", &ext)?;
        chunk(out, b"ICCP", head.icc)
    };
    start(out).map_err(io_error)?;

    let mut job = Job { out, skip: 12, written: 0, error: None, tick, stopped: false };
    let p: *mut Job<'_> = &mut job;
    pic.0.writer = Some(write);
    pic.0.custom_ptr = p.cast::<c_void>();
    pic.0.progress_hook = Some(progress);
    pic.0.user_data = p.cast::<c_void>();
    // SAFETY: config、pic 都已初始化；两个回调用的 Job 活到调用结束之后
    let ok = unsafe { sys::WebPEncode(&config, &mut pic.0) } != 0;
    if job.stopped {
        return Err(ExportError::cancelled());
    }
    if let Some(e) = job.error.take() {
        return Err(io_error(e));
    }
    if !ok {
        use sys::WebPEncodingError as E;
        let reason = match pic.0.error_code {
            E::VP8_ENC_ERROR_OUT_OF_MEMORY | E::VP8_ENC_ERROR_BITSTREAM_OUT_OF_MEMORY => Reason::OutOfMemory,
            E::VP8_ENC_ERROR_BAD_DIMENSION => Reason::TooLarge,
            // 有损编码的第一个分区放不下（512 KB），只在超大又极复杂的图上出现
            E::VP8_ENC_ERROR_PARTITION0_OVERFLOW | E::VP8_ENC_ERROR_PARTITION_OVERFLOW => Reason::TooLarge,
            _ => Reason::Other,
        };
        return Err(ExportError::new(reason, format!("libwebp 错误 {:?}", pic.0.error_code)));
    }
    if job.written == 0 || !job.written.is_multiple_of(2) {
        return Err(other("libwebp 给出的数据长度不对"));
    }
    let finish = |out: &mut dyn Output| {
        chunk(out, b"EXIF", &head.exif.to_block())?;
        let len = out.stream_position()?;
        let size = u32::try_from(len - 8).map_err(|_| io::Error::from(io::ErrorKind::FileTooLarge))?;
        out.seek(SeekFrom::Start(4))?;
        out.write_all(&size.to_le_bytes())?;
        out.seek(SeekFrom::Start(len)).map(drop)
    };
    finish(job.out).map_err(io_error)
}
