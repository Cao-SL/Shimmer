//! 把内核画面送到屏幕的接口。内核和界面只认这个接口，不关心画面怎么过去。
//!
//! 现在有两种实现（`ARCH-20261216-04` N01 的试跑数据，不是正式结论）：
//! - [`PreviewKind::SharedBuffer`]：Windows，WebView2 共享内存。像素直接写进网页能读的内存，只发一条小消息。
//! - [`PreviewKind::Channel`]：所有平台都能用的通用通道（Tauri 二进制通道），macOS 先用它。已知更慢。
//!
//! 以后若改为"内核直接画到原生窗口"，新增一种 [`PreviewKind`] 和一个实现即可，
//! 渲染线程（应用外壳的 engine）和界面的画面区都不用改。
//!
//! 流控：同时在路上的帧最多 [`SLOTS`] 个。调用方给每帧分配一个槽号，网页画完后用槽号确认，
//! 确认之前这个槽不会再被写。
use anyhow::Result;
use serde::Serialize;
use tauri::{
    AppHandle, Runtime,
    ipc::{Channel, InvokeResponseBody},
};

pub const SLOTS: usize = 2;
/// 一帧最多多少字节：能放下长边 2560 的任意比例 RGBA 图
pub const MAX_FRAME_BYTES: usize = 2560 * 2560 * 4;
/// 通用通道里每帧像素前面的固定长度帧头，布局见 [`FrameInfo::header`]
pub const HEADER_LEN: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreviewKind {
    SharedBuffer,
    Channel,
}

/// 随图送出的一帧信息。网页按同样的字段读取（ui/src/preview/）。
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameInfo {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub slot: u32,
    /// 从收到请求到开始渲染
    pub queue_ms: f32,
    pub render_ms: f32,
}

impl FrameInfo {
    /// 小端：seq、width、height、slot 各 4 字节，queue_ms、render_ms 各 4 字节 f32，其余补 0。
    pub fn header(&self) -> [u8; HEADER_LEN] {
        let mut h = [0u8; HEADER_LEN];
        let fields = [self.seq, self.width, self.height, self.slot, self.queue_ms.to_bits(), self.render_ms.to_bits()];
        for (chunk, v) in h.chunks_exact_mut(4).zip(fields) {
            chunk.copy_from_slice(&v.to_le_bytes());
        }
        h
    }
}

pub trait PreviewPresenter<R: Runtime>: Send + Sync {
    fn kind(&self) -> PreviewKind;
    /// 网页（重新）加载后调用，交来接收消息的通道。必须在主线程调用（WebView2 的要求）。
    fn attach(&self, app: &AppHandle<R>, channel: Channel<InvokeResponseBody>) -> Result<()>;
    /// 送出一帧（渲染线程调用）。`pixels` 是 RGBA8，长度为 `width * height * 4`，不超过 [`MAX_FRAME_BYTES`]。
    fn present(&self, info: FrameInfo, pixels: &[u8]) -> Result<()>;
}

/// 按平台选择实现。
pub fn create<R: Runtime>(app: &AppHandle<R>) -> Box<dyn PreviewPresenter<R>> {
    #[cfg(windows)]
    {
        Box::new(shared::SharedBuffer::new(app.clone()))
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        Box::new(ChannelPresenter::default())
    }
}

/// 通用通道：帧头加像素，一次发给网页。
pub struct ChannelPresenter {
    channel: std::sync::Mutex<Option<Channel<InvokeResponseBody>>>,
}

impl Default for ChannelPresenter {
    fn default() -> Self {
        Self { channel: std::sync::Mutex::new(None) }
    }
}

impl<R: Runtime> PreviewPresenter<R> for ChannelPresenter {
    fn kind(&self) -> PreviewKind {
        PreviewKind::Channel
    }

    fn attach(&self, _app: &AppHandle<R>, channel: Channel<InvokeResponseBody>) -> Result<()> {
        *self.channel.lock().unwrap_or_else(|e| e.into_inner()) = Some(channel);
        Ok(())
    }

    fn present(&self, info: FrameInfo, pixels: &[u8]) -> Result<()> {
        check(&info, pixels)?;
        let channel = self.channel.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let channel = channel.ok_or_else(|| anyhow::anyhow!("网页还没有连上预览通道"))?;
        let mut body = Vec::with_capacity(HEADER_LEN + pixels.len());
        body.extend_from_slice(&info.header());
        body.extend_from_slice(pixels);
        channel.send(InvokeResponseBody::Raw(body))?;
        Ok(())
    }
}

fn check(info: &FrameInfo, pixels: &[u8]) -> Result<()> {
    anyhow::ensure!(
        pixels.len() == info.width as usize * info.height as usize * 4 && pixels.len() <= MAX_FRAME_BYTES,
        "帧尺寸 {}x{} 与数据长度 {} 不符或超过上限",
        info.width,
        info.height,
        pixels.len()
    );
    anyhow::ensure!((info.slot as usize) < SLOTS, "槽号 {} 超出范围", info.slot);
    Ok(())
}

/// Windows：WebView2 共享内存。像素写进 [`SLOTS`] 块共享内存，再发一条 JSON 小消息通知网页。
#[cfg(windows)]
mod shared {
    use super::*;
    use crate::webview2;
    use std::sync::atomic::{AtomicPtr, Ordering};
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY;
    use windows::core::HSTRING;

    pub struct SharedBuffer<R: Runtime> {
        app: AppHandle<R>,
        /// 共享内存的地址，渲染线程直接写入。缓冲区随程序存活，不释放
        slots: [AtomicPtr<u8>; SLOTS],
    }

    impl<R: Runtime> SharedBuffer<R> {
        pub fn new(app: AppHandle<R>) -> Self {
            Self { app, slots: [const { AtomicPtr::new(std::ptr::null_mut()) }; SLOTS] }
        }
    }

    impl<R: Runtime> PreviewPresenter<R> for SharedBuffer<R> {
        fn kind(&self) -> PreviewKind {
            PreviewKind::SharedBuffer
        }

        /// 把共享缓冲区交给网页。页面每次加载后调用一次。
        fn attach(&self, _app: &AppHandle<R>, _channel: Channel<InvokeResponseBody>) -> Result<()> {
            webview2::with(|w| {
                // SAFETY: 在主线程调用 COM 接口；缓冲区由 w 持有，地址在程序存活期间有效
                unsafe {
                    if w.buffers.is_empty() {
                        for slot in &self.slots {
                            let buffer = w.environment.CreateSharedBuffer(MAX_FRAME_BYTES as u64)?;
                            let mut ptr = std::ptr::null_mut();
                            buffer.Buffer(&mut ptr)?;
                            slot.store(ptr, Ordering::Release);
                            w.buffers.push(buffer);
                        }
                    }
                    for (i, buffer) in w.buffers.iter().enumerate() {
                        let data = HSTRING::from(format!("{{\"slot\":{i}}}"));
                        w.webview.PostSharedBufferToScript(
                            buffer,
                            COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY,
                            &data,
                        )?;
                    }
                }
                Ok(())
            })
        }

        fn present(&self, info: FrameInfo, pixels: &[u8]) -> Result<()> {
            check(&info, pixels)?;
            let ptr = self.slots[info.slot as usize].load(Ordering::Acquire);
            anyhow::ensure!(!ptr.is_null(), "共享内存还没有交给网页");
            // SAFETY: 槽由调用方分配，网页确认画完之前不会再写；长度已检查不超过缓冲区大小
            unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), ptr, pixels.len()) };
            let json = HSTRING::from(serde_json::to_string(&info)?);
            webview2::on_main(&self.app, move |w| {
                // SAFETY: 在主线程调用
                unsafe { w.webview.PostWebMessageAsJson(&json)? };
                Ok(())
            });
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 帧头布局() {
        let info = FrameInfo { seq: 7, width: 1280, height: 853, slot: 1, queue_ms: 1.5, render_ms: 20.0 };
        let h = info.header();
        assert_eq!(&h[0..4], &7u32.to_le_bytes());
        assert_eq!(&h[4..8], &1280u32.to_le_bytes());
        assert_eq!(&h[8..12], &853u32.to_le_bytes());
        assert_eq!(&h[12..16], &1u32.to_le_bytes());
        assert_eq!(&h[16..20], &1.5f32.to_le_bytes());
        assert_eq!(&h[20..24], &20.0f32.to_le_bytes());
        assert!(h[24..].iter().all(|b| *b == 0));
    }

    #[test]
    fn 尺寸不符或槽号越界时报错() {
        let info = FrameInfo { seq: 1, width: 2, height: 2, slot: 0, queue_ms: 0.0, render_ms: 0.0 };
        assert!(check(&info, &[0; 16]).is_ok());
        assert!(check(&info, &[0; 15]).is_err());
        assert!(check(&FrameInfo { slot: SLOTS as u32, ..info }, &[0; 16]).is_err());
    }
}
