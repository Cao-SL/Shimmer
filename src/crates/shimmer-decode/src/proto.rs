//! 主进程与解码子进程之间的消息。每条消息一行 JSON；像素走共享内存。
//!
//! 协议只在同一版本的主程序和子进程之间使用（两者随安装包一起发布），版本不符时子进程不被采用。

use serde::{Deserialize, Serialize};

/// 协议版本。消息的字段或含义变化时加一。
pub const PROTOCOL: u32 = 1;

/// 一行最长多少字节。超过就当作垃圾输出，避免子进程用没有换行的输出撑爆主进程内存。
pub const MAX_LINE: usize = 64 * 1024;

/// `Reply::Failed` 的错误码。子进程自己的码取不会和 LibRaw 重叠的范围；LibRaw 的码原样转发
/// （主进程据此给界面一个原因代码，见 `Failure::reason`）。
pub mod code {
    /// 不支持的格式（如 CMYK 的 JPEG、某些 TIFF 色彩类型）
    pub const UNSUPPORTED: i32 = -300001;
    /// 文件损坏
    pub const CORRUPT: i32 = -300002;
    /// 图像太大（像素数或结果大小超过上限）
    pub const TOO_LARGE: i32 = -300003;
    /// 色彩信息不能用
    pub const COLOR: i32 = -300004;

    /// LibRaw：不支持的文件格式（libraw_const.h 的 LIBRAW_FILE_UNSUPPORTED）
    pub const LIBRAW_FILE_UNSUPPORTED: i32 = -2;
    /// LibRaw：没有实现（如某些压缩方式）
    pub const LIBRAW_NOT_IMPLEMENTED: i32 = -8;
    /// LibRaw：内存不足
    pub const LIBRAW_UNSUFFICIENT_MEMORY: i32 = -100007;
    /// LibRaw：数据错误
    pub const LIBRAW_DATA_ERROR: i32 = -100008;
    /// LibRaw：读数据出错（从内存读，实际是数据不完整）
    pub const LIBRAW_IO_ERROR: i32 = -100009;
    /// LibRaw：图像太大
    pub const LIBRAW_TOO_BIG: i32 = -100012;
    /// LibRaw：内部内存池用完
    pub const LIBRAW_MEMPOOL_OVERFLOW: i32 = -100013;
    /// `shimmer-raw-sys`：LibRaw 漏出来的异常
    pub const RAW_SYS_EXCEPTION: i32 = -200001;
    /// `shimmer-raw-sys`：处理结果不是 1 或 3 个通道
    pub const RAW_SYS_COLORS: i32 = -200002;
    /// `shimmer-raw-sys`：构建时没有编进 LibRaw
    pub const RAW_SYS_NOT_BUILT: i32 = -200100;
}

/// 主 → 子
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Decode {
        id: u64,
        want: Want,
        /// 照片字节所在的共享内存名。子进程不打开任何文件。
        input: String,
        input_bytes: u64,
        /// 小写的扩展名（不含点），只用来决定先试哪种格式；最终以文件内容为准
        hint: String,
        options: Options,
        /// 故障注入，子进程只有带 `--test-hooks` 启动时才执行
        fault: Option<Fault>,
    },
    /// 对 `Need` 的答复：结果写到这块共享内存
    Output { id: u64, name: String, bytes: u64 },
}

/// 子 → 主
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Hello {
        protocol: u32,
        /// LibRaw 版本；构建时没编进 LibRaw 时为空，此时 RAW 一律报"不支持"
        libraw: String,
    },
    /// 心跳。解码各阶段和 LibRaw 的进度回调都会发。
    Progress {
        id: u64,
        stage: String,
    },
    /// 要一块这么大的共享内存。可以要两次（预计尺寸、实际尺寸），以最后一次为准。
    Need {
        id: u64,
        bytes: u64,
    },
    /// 结果已经写满共享内存
    Done {
        id: u64,
        width: u32,
        height: u32,
        layout: Layout,
        meta: Box<Meta>,
    },
    Failed {
        id: u64,
        stage: String,
        code: i32,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Want {
    /// 整张图，转换到工作空间（线性 Rec.2020，D65）
    Image,
    /// RAW 内嵌的 JPEG 预览原样取出；不是 RAW 时报错
    JpegPreview,
}

/// 共享内存里像素的排列
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    /// 16 位 RGB，每像素 6 字节；0～65535 对应线性 0～1。RAW 用这种，省一半以上内存。
    Rgb16,
    /// 32 位浮点 RGBA，每像素 16 字节；可以超过 1。JPEG、PNG、TIFF 用这种。
    RgbaF32,
    /// 原样的 JPEG 字节（`Want::JpegPreview`）
    Jpeg,
}

impl Layout {
    pub fn bytes_per_pixel(self) -> u64 {
        match self {
            Self::Rgb16 => 6,
            Self::RgbaF32 => 16,
            Self::Jpeg => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Options {
    /// LibRaw 的去马赛克档位：2 快（PPG），3 慢（AHD）
    pub quality: i32,
    /// LibRaw 自己的单次分配上限
    pub max_raw_memory_mb: u32,
    /// 结果最多多少字节；子进程超过就报错，主进程收到 `Need` 时再核对一次
    pub max_output_bytes: u64,
    /// 最多多少像素（宽×高）；超过就报错，不尝试解码
    pub max_pixels: u64,
    /// RAW：是否比较内嵌预览与解码结果（见 [`Meta::preview_similarity`]）
    pub check_preview: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            quality: 3,
            max_raw_memory_mb: 2048,
            max_output_bytes: 3 << 30,
            max_pixels: 200_000_000,
            check_preview: true,
        }
    }
}

/// 照片的格式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[default]
    Raw,
    Jpeg,
    Png,
    Tiff,
}

/// 解码结果的说明。全部由子进程填写，主进程使用前要核对范围（见 `decoder.rs`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Meta {
    pub format: Format,
    /// RAW：相机厂商、型号、LibRaw 的解码函数
    pub make: String,
    pub model: String,
    pub decoder: String,
    /// RAW 的色彩信息；其他格式为 None
    pub raw: Option<RawColor>,
    /// 非 RAW：输入色彩空间从哪来（"icc"、"srgb_chunk"、"gama_chrm"、"assumed_srgb"、"assumed_linear_srgb"）
    pub profile_source: String,
    /// 非 RAW：ICC 配置文件里的描述（只截前 100 个字符）
    pub profile_description: String,
    /// 原文件的位深和通道数，如 "8 位 RGB"
    pub source_format: String,
    /// 已按 EXIF 方向转正：原始方向值（1～8；没有为 1）
    pub orientation: u16,
    /// 解包时 LibRaw 遇到的数据错误个数
    pub data_errors: u32,
    /// RAW：内嵌预览与解码结果的相似度（-1～1；对数亮度缩略图的相关系数）。
    /// 低于 [`SUSPICIOUS_SIMILARITY`] 时，文件可能损坏后被解成了别的画面。没有预览时为 None。
    pub preview_similarity: Option<f32>,
    /// 给用户看的提示，例如"拍摄白平衡不可用，已改用自动白平衡"
    pub warnings: Vec<String>,
    pub timings: Timings,
}

/// 内嵌预览与解码结果的相似度低于这个值，就提示"文件可能已损坏"
pub const SUSPICIOUS_SIMILARITY: f32 = 0.8;

/// RAW 的色彩信息，主进程据此做白平衡（`shimmer_core::RawColor`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RawColor {
    /// 解码时用的白平衡系数（R、G、B，G=1）
    pub as_shot_mul: [f32; 3],
    /// 白平衡后的相机 RGB → 工作空间（线性 Rec.2020），按行
    pub cam_to_working: [[f32; 3]; 3],
    /// XYZ（D65）→ 相机 RGB；没有这台相机的矩阵、或四色传感器时为 None
    pub xyz_to_cam: Option<[[f32; 3]; 3]>,
    pub monochrome: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Timings {
    pub open_ms: f64,
    pub unpack_ms: f64,
    pub process_ms: f64,
    pub convert_ms: f64,
    pub write_ms: f64,
}

/// 故障注入，只用于测试。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    /// 真的写非法内存
    Segfault,
    Abort,
    /// 安静地退出，退出码 0
    Exit,
    /// 解码线程卡死
    Hang,
    /// 整个进程卡死，连标准输入关闭也不理会
    HangIgnoringEof,
    /// 输出不是 JSON 的字节
    Garbage,
    /// 不停输出没有换行的字节
    Flood,
    /// 不停输出格式正确的心跳
    Chatter,
    /// 要的共享内存大得离谱
    HugeSize,
    /// 不停地要共享内存，也不读主进程的答复
    NeedFlood,
    /// 没要共享内存就说完成了
    EarlyDone,
    /// 声明的宽高比共享内存装得下的大
    WrongSize,
    /// 声明的色彩矩阵里有 NaN
    BadMeta,
}

impl Fault {
    pub const ALL: [Fault; 13] = [
        Fault::Segfault,
        Fault::Abort,
        Fault::Exit,
        Fault::Hang,
        Fault::HangIgnoringEof,
        Fault::Garbage,
        Fault::Flood,
        Fault::Chatter,
        Fault::HugeSize,
        Fault::NeedFlood,
        Fault::EarlyDone,
        Fault::WrongSize,
        Fault::BadMeta,
    ];
}
