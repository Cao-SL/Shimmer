//! 解码子进程与父进程一侧的管理。
//!
//! 命令和应答走标准输入输出，一行一个 JSON；图像数据只走共享内存。
//! 共享内存全部由父进程创建、由父进程决定大小，子进程只能按名字打开，
//! 所以子进程说什么都不会让父进程读到映射之外。

mod decoder;
mod os;
pub mod proto;
mod shm;

pub use decoder::{Config, Decoder, Failure, Image, Stats};
pub use os::{process_alive, quiet_crashes};
pub use shm::Shm;

/// 传图计时用的合成图：第 i 个 16 位值。父子进程各算一遍，用来核对传过来的内容。
pub fn synth_value(i: usize) -> u16 {
    (i as u32).wrapping_mul(40503).rotate_right(7) as u16
}
