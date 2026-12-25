//! 远程调试通道（`ARCH-20261216-02`）：协议、配对和加密、服务端和客户端库。
//!
//! **只在测试版里用**：应用外壳把本包当成可选依赖，打开编译开关 `remote-debug` 才带上；发布版的程序文件里
//! 搜不到 [`proto::MAGIC`]（`tools/dev/check-release-clean.mjs` 检查）。
//!
//! - [`proto`]：协议 1.0 的全部类型和命令表，本仓库里唯一的一份。契约见 `docs/03-规范/契约/远程调试协议.md`。
//! - [`crypto`]：配对（OPAQUE）、连接密钥（X25519 + HKDF-SHA256）、报文加密（ChaCha20-Poly1305）。
//!   算法全部来自现成的库，这里只有封装。
//! - [`wire`]：报文的收发和各种上限。
//! - [`server`]：监听、配对码、会话、白名单、审计。
//! - [`client`]：开发机一侧。
//! - [`scrub`]：日志传出去之前的过滤。
//! - [`store`]、[`audit`]：设备上的两个本地文件；[`secret`]：存盘时保护长期密钥。
//!
//! 设计和威胁分析见 `docs/02-设计/ARCH-远程调试通道.md`。
pub mod audit;
pub mod client;
pub mod crypto;
pub mod net;
pub mod proto;
pub mod scrub;
pub mod secret;
pub mod server;
pub mod store;
pub mod wire;

pub use proto::{ErrorCode, RemoteError};
