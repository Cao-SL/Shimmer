//! 父子进程之间的消息。

use serde::{Deserialize, Serialize};

pub const PROTOCOL: u32 = 1;

/// 一行最长多少字节。超过就当作垃圾输出，避免子进程用没有换行的输出撑爆父进程内存。
pub const MAX_LINE: usize = 64 * 1024;

/// 父 → 子
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Decode {
        id: u64,
        want: Want,
        input: String,
        input_bytes: u64,
        quality: i32,
        max_raw_memory_mb: u32,
        /// 结果超过这么大就由子进程报错。父进程收到 `Need` 时还会再核对一次。
        max_output_bytes: u64,
        fault: Option<Fault>,
    },
    /// 对 `Need` 的答复：结果写到这块共享内存
    Output {
        id: u64,
        name: String,
        bytes: u64,
    },
    /// 传图计时用：先在子进程自己的内存里备好一张合成图，收到 `SynthGo` 再送出。
    /// `early` 表示和正式解码一样提前要共享内存，否则到送的时候才要。
    Synth {
        id: u64,
        width: u32,
        height: u32,
        early: bool,
    },
    SynthGo {
        id: u64,
    },
}

/// 子 → 父
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Hello {
        protocol: u32,
        libraw: String,
        capabilities: u32,
    },
    /// 心跳，由 LibRaw 的进度回调触发
    Progress {
        id: u64,
        stage: String,
        step: i32,
        total: i32,
    },
    /// 要一块这么大的共享内存。解包成功后就按预计尺寸提前要，
    /// 处理完发现尺寸不同再要一次，以最后一次为准。
    Need {
        id: u64,
        bytes: u64,
    },
    /// 结果已经写满共享内存
    Done {
        id: u64,
        width: u32,
        height: u32,
        photo: Photo,
    },
    Failed {
        id: u64,
        stage: String,
        code: i32,
        message: String,
    },
    SynthReady {
        id: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Want {
    /// 16 位 RGB，每像素 6 字节
    Rgb16,
    /// 内嵌 JPEG 预览原样取出
    JpegPreview,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Photo {
    pub make: String,
    pub model: String,
    pub decoder: String,
    pub raw_width: u32,
    pub raw_height: u32,
    pub nef_compression: u32,
    pub is_xtrans: bool,
    pub data_errors: u32,
    pub open_ms: f64,
    pub unpack_ms: f64,
    pub process_ms: f64,
    /// 把结果写进共享内存
    pub write_ms: f64,
}

/// 故障注入。子进程只有带 `--test-hooks` 启动时才会执行。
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
    /// 不停地要共享内存，也不读父进程的答复
    NeedFlood,
    /// 没要共享内存就说完成了
    EarlyDone,
    /// 声明的宽高比共享内存装得下的大
    WrongSize,
}
