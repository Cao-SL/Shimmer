//! 照片解码：主进程一侧的 [`Decoder`]（启动、复用、超时、取消、重启子进程）和子进程
//! `shimmer-decode-worker`（LibRaw 的 RAW；JPEG、PNG、TIFF；照片自带的色彩配置文件）。
//!
//! 解码库遇到坏文件可能崩溃或卡死，所以只在子进程里解析照片和照片里的色彩配置文件；
//! 子进程的任何输出都当作不可信数据。像素经共享内存传回，主进程直接读映射，不复制。
//!
//! 原图只读（铁律 1）：这个包不打开照片。照片由调用方经文件访问层（`shimmer-io`）只读地读进 [`Input`]，
//! 有超时、能取消、能注入故障；子进程不打开任何文件。解码缓存自己的文件见 `files.rs`。

pub mod cache; // 解码缓存
mod decoder;
mod files;
mod os;
pub mod proto;
mod shm;
mod thumbnail;

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use shimmer_core::source::{PixelBytes, RawColor as CoreRawColor, SourceColor, SourceImage, SourceLayout};

pub use cache::DecodeCache;
pub use decoder::{CancelToken, Config, Decoded, Decoder, Failure, Input, Stats, reason};
pub use os::{own_peak_memory, process_alive, quiet_crashes};
pub use proto::{Format, Layout, Meta, Want};
pub use shm::{Shm, unique_name};
pub use thumbnail::{MAX_THUMBNAIL_EDGE, Thumbnail, orient_rgba8};

/// 解码子进程的文件名（不含扩展名）。主程序和它放在同一目录。
pub const WORKER_NAME: &str = "shimmer-decode-worker";

/// 解码子进程转换颜色、旋转方向的算法版本。结果会变的改动都要加一（解码缓存按它失效）。
/// 升级 LibRaw、zune-jpeg、png、tiff、Little CMS 等会让解码结果变化时，也要加一
/// （解码缓存另外按应用版本号失效，见 `cache.rs`）。
pub const DECODE_VERSION: u32 = 1;

impl PixelBytes for Shm {
    fn bytes(&self) -> &[u8] {
        Shm::bytes(self)
    }
}

/// 一般会认作照片的扩展名（小写，不含点）。只是给文件对话框和批量导入用的提示，解码以内容为准。
pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "tif", "tiff", "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf",
    "rw2", "pef", "srw", "x3f", "3fr", "fff", "iiq", "mos", "mef", "mrw", "erf", "kdc", "dcr", "rwl", "raw",
];

impl Decoded {
    /// 转成内核的照片源。像素留在共享内存里，不复制。
    pub fn to_source(&self) -> Result<SourceImage> {
        let layout = match self.layout {
            proto::Layout::Rgb16 => SourceLayout::Rgb16,
            proto::Layout::RgbaF32 => SourceLayout::RgbaF32,
            proto::Layout::Jpeg => bail!("这是内嵌预览，不是解码后的图"),
        };
        let data: Arc<dyn PixelBytes> = self.data.clone();
        SourceImage::new(self.width, self.height, layout, source_color(&self.meta), data)
            .context("解码结果不能用作照片源")
    }
}

/// 解码说明里的色彩信息 → 内核的照片源色彩。解码和读缓存共用，两条路得到的完全相同。
pub(crate) fn source_color(meta: &proto::Meta) -> SourceColor {
    match &meta.raw {
        Some(r) => SourceColor::Raw(CoreRawColor {
            as_shot_mul: r.as_shot_mul,
            cam_to_working: r.cam_to_working,
            xyz_to_cam: r.xyz_to_cam,
            monochrome: r.monochrome,
        }),
        None => SourceColor::Rendered,
    }
}
