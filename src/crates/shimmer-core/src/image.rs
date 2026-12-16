use anyhow::{Context, Result, ensure};

/// 线性光、sRGB 基色的 RGBA f32 图，`data.len() == width * height * 4`。
#[derive(Clone)]
pub struct LinearImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

impl LinearImage {
    /// 检查尺寸与数据长度是否一致。
    pub fn check(&self) -> Result<()> {
        ensure!(self.width > 0 && self.height > 0, "图的宽或高为 0");
        let expected = pixel_count(self.width, self.height)? * 4;
        ensure!(
            self.data.len() == expected,
            "图的数据长度 {} 与尺寸 {}x{} 不符",
            self.data.len(),
            self.width,
            self.height
        );
        Ok(())
    }

    pub fn long_edge(&self) -> u32 {
        self.width.max(self.height)
    }
}

/// 8 位 sRGB 编码的 RGBA 图，可直接交给网页画布。
#[derive(Clone)]
pub struct Rgba8Image {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// 宽乘高，溢出时报错。
pub(crate) fn pixel_count(width: u32, height: u32) -> Result<usize> {
    (width as usize).checked_mul(height as usize).context("图的尺寸过大")
}

/// 按长边缩放后的尺寸，不放大。
pub fn fit_size(width: u32, height: u32, long_edge: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= long_edge || long == 0 {
        return (width, height);
    }
    let f = long_edge as f64 / long as f64;
    (((width as f64 * f).round() as u32).max(1), ((height as f64 * f).round() as u32).max(1))
}

/// 申请大块内存。`vec!` 在内存不足时会直接终止进程，这里改为返回 Err。
pub(crate) fn reserve<T>(len: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).context("内存不足")?;
    Ok(v)
}

pub(crate) fn zeros<T: Clone + Default>(len: usize) -> Result<Vec<T>> {
    let mut v = reserve(len)?;
    v.resize(len, T::default());
    Ok(v)
}

/// 把 `out` 按行分给多个线程，`f` 收到本段的起始行和数据。
pub(crate) fn parallel_rows<T: Send>(out: &mut [T], row_len: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    if out.len() < 1 << 16 || threads == 1 || row_len == 0 {
        return f(0, out);
    }
    let rows = (out.len() / row_len).div_ceil(threads);
    std::thread::scope(|s| {
        for (i, part) in out.chunks_mut(rows * row_len).enumerate() {
            let f = &f;
            s.spawn(move || f(i * rows, part));
        }
    });
}

/// 去掉非有限值和负值，限制上限，后面的步骤就不会产生 NaN。与 shader.wgsl 的 `load` 对应。
pub(crate) fn sanitize(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 65504.0) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 按长边缩放且不放大() {
        assert_eq!(fit_size(6000, 4000, 1500), (1500, 1000));
        assert_eq!(fit_size(4000, 6000, 1500), (1000, 1500));
        assert_eq!(fit_size(100, 50, 1500), (100, 50));
        assert_eq!(fit_size(10000, 1, 100), (100, 1));
        assert_eq!(fit_size(1, 1, 1), (1, 1));
    }

    #[test]
    fn 尺寸与数据不符时报错() {
        let bad = LinearImage { width: 4, height: 4, data: vec![0.0; 10] };
        assert!(bad.check().is_err());
        let empty = LinearImage { width: 0, height: 4, data: vec![] };
        assert!(empty.check().is_err());
    }
}
