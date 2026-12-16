use crate::{LinearImage, Params, Renderer, Rgba8Image, fit_size, params::Shade};
use anyhow::{Context, Result, ensure};
use std::{ops::Range, sync::Arc};

/// CPU 参考实现：正确性的标准答案。算法与 shader.wgsl 一一对应，两边必须同步修改。
#[derive(Default)]
pub struct CpuRenderer {
    source: Option<Arc<LinearImage>>,
    /// 最近用过的缩小版本，拖动和松手的两种尺寸轮流用，所以留两份
    resized: Vec<LinearImage>,
}

impl CpuRenderer {
    /// 与 `set_source` 相同，但不复制原图。
    pub fn set_source_shared(&mut self, image: Arc<LinearImage>) -> Result<()> {
        check(&image)?;
        self.resized.clear();
        self.source = Some(image);
        Ok(())
    }
}

impl Renderer for CpuRenderer {
    fn set_source(&mut self, image: &LinearImage) -> Result<()> {
        check(image)?;
        self.set_source_shared(Arc::new(copy(image)?))
    }

    fn render(&mut self, p: &Params, long_edge: u32) -> Result<Rgba8Image> {
        let src = self.source.as_ref().context("还没有设置原图")?;
        let (w, h) = fit_size(src.width, src.height, long_edge.max(1));
        if (w, h) == (src.width, src.height) {
            return develop(src, p);
        }
        match self
            .resized
            .iter()
            .position(|r| (r.width, r.height) == (w, h))
        {
            Some(i) => self.resized.swap(0, i),
            None => {
                self.resized.truncate(1);
                self.resized.insert(0, resize(src, w, h)?);
            }
        }
        develop(&self.resized[0], p)
    }

    fn name(&self) -> String {
        "cpu".into()
    }
}

pub(crate) fn check(image: &LinearImage) -> Result<()> {
    ensure!(image.width > 0 && image.height > 0, "图的宽或高为 0");
    let expected = image.width as usize * image.height as usize * 4;
    ensure!(
        image.data.len() == expected,
        "图的数据长度 {} 与尺寸 {}x{} 不符",
        image.data.len(),
        image.width,
        image.height
    );
    Ok(())
}

/// 申请大块内存。`vec!` 在内存不足时会直接终止进程，这里改为返回 Err。
pub(crate) fn reserve<T>(len: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).context("内存不足")?;
    Ok(v)
}

fn zeros<T: Clone + Default>(len: usize) -> Result<Vec<T>> {
    let mut v = reserve(len)?;
    v.resize(len, T::default());
    Ok(v)
}

pub(crate) fn copy(image: &LinearImage) -> Result<LinearImage> {
    let mut data = reserve(image.data.len())?;
    data.extend_from_slice(&image.data);
    Ok(LinearImage { data, ..*image })
}

/// 把 `out` 按行分给多个线程，`f` 收到本段的起始行和数据。
fn parallel_rows<T: Send>(out: &mut [T], row_len: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let rows = (out.len() / row_len).div_ceil(threads);
    if out.len() < 1 << 16 {
        return f(0, out);
    }
    std::thread::scope(|s| {
        for (i, part) in out.chunks_mut(rows * row_len).enumerate() {
            let f = &f;
            s.spawn(move || f(i * rows, part));
        }
    });
}

/// 去掉非有限值和负值，限制上限，后面的步骤就不会产生 NaN。
fn load(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 65504.0)
    } else {
        0.0
    }
}

/// 目标像素 `d` 覆盖的源像素和各自的权重。坐标都乘了 `dst`，用整数算，没有舍入。
fn span(d: usize, src: usize, dst: usize) -> (Range<usize>, impl Fn(usize) -> f32) {
    let (begin, end) = (d * src, (d + 1) * src);
    let weight =
        move |i: usize| (((i + 1) * dst).min(end) - (i * dst).max(begin)) as f32 / src as f32;
    (begin / dst..end.div_ceil(dst), weight)
}

/// 盒式滤波缩小：每个目标像素是它覆盖的源像素按面积的加权平均。先横后竖。
fn resize(src: &LinearImage, w: u32, h: u32) -> Result<LinearImage> {
    let (sw, sh, w, h) = (
        src.width as usize,
        src.height as usize,
        w as usize,
        h as usize,
    );
    let columns: Vec<(usize, Vec<f32>)> = (0..w)
        .map(|x| {
            let (range, weight) = span(x, sw, w);
            (range.start, range.map(weight).collect())
        })
        .collect();
    let shrink_row = |y: usize, out: &mut [f32]| {
        let row = &src.data[y * sw * 4..(y + 1) * sw * 4];
        for (out, (first, weights)) in out.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let mut sum = [0.0f32; 3];
            for (px, k) in row[first * 4..].as_chunks::<4>().0.iter().zip(weights) {
                for (s, v) in sum.iter_mut().zip(px) {
                    *s += load(*v) * k;
                }
            }
            out[..3].copy_from_slice(&sum);
        }
    };
    let mut data = zeros(w * h * 4)?;
    parallel_rows(&mut data, w * 4, |first, part| {
        // 相邻两个输出行可能共用一个源行，记住上次算过的那行
        let (mut row, mut cached) = (vec![0.0f32; w * 4], usize::MAX);
        for (y, out) in part.chunks_exact_mut(w * 4).enumerate() {
            let (range, weight) = span(first + y, sh, h);
            for i in range {
                if cached != i {
                    shrink_row(i, &mut row);
                    cached = i;
                }
                let k = weight(i);
                for (o, v) in out.iter_mut().zip(&row) {
                    *o += v * k;
                }
            }
        }
    });
    Ok(LinearImage {
        width: w as u32,
        height: h as u32,
        data,
    })
}

fn develop(src: &LinearImage, p: &Params) -> Result<Rgba8Image> {
    let shade = Shade::new(p);
    let mut data = zeros(src.data.len())?;
    parallel_rows(&mut data, src.width as usize * 4, |first, part| {
        let input = &src.data[first * src.width as usize * 4..];
        for (out, px) in part
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(input.as_chunks::<4>().0)
        {
            out.copy_from_slice(&develop_pixel([px[0], px[1], px[2]], &shade));
        }
    });
    Ok(Rgba8Image {
        width: src.width,
        height: src.height,
        data,
    })
}

fn develop_pixel(px: [f32; 3], s: &Shade) -> [u8; 4] {
    let c = px.map(|v| {
        // 曝光。下限让纯黑在任何对比度下都有确定结果：pow(0, 0) 在 GPU 上没有定义
        let x = (load(v) * s.gain).max(1e-12);
        // 曲线。上限 8 倍白：不设上限时，下一步是两个上万的数相减，32 位浮点的误差会超过 1 级
        (0.18 * (x / 0.18).powf(s.slope)).min(8.0)
    });
    // 饱和度
    let luma = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let [r, g, b] = c.map(|v| {
        let v = (luma + (v - luma) * s.sat).clamp(0.0, 1.0);
        let e = if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (e * 255.0 + 0.5) as u8
    });
    [r, g, b, 255]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic_image;

    #[test]
    fn 尺寸正确且可重放() {
        let mut r = CpuRenderer::default();
        r.set_source(&synthetic_image(300, 200, 1)).unwrap();
        let p = Params {
            exposure: 0.5,
            contrast: 0.2,
            saturation: -0.3,
        };
        let a = r.render(&p, 150).unwrap();
        assert_eq!((a.width, a.height, a.data.len()), (150, 100, 150 * 100 * 4));
        assert_eq!(a.data, r.render(&p, 150).unwrap().data);
    }

    #[test]
    fn 没有原图时报错而不是崩溃() {
        assert!(
            CpuRenderer::default()
                .render(&Params::default(), 100)
                .is_err()
        );
    }

    #[test]
    fn 尺寸与数据不符时报错() {
        let bad = LinearImage {
            width: 4,
            height: 4,
            data: vec![0.0; 10],
        };
        assert!(CpuRenderer::default().set_source(&bad).is_err());
        let empty = LinearImage {
            width: 0,
            height: 4,
            data: vec![],
        };
        assert!(CpuRenderer::default().set_source(&empty).is_err());
    }

    /// 缩小是面积平均：每个目标像素的权重和为 1，纯色不变，整体平均值不变。
    #[test]
    fn 缩小保持亮度() {
        for (src, dst) in [(6000, 1280), (7, 3), (3, 2), (9504, 2560), (5, 1)] {
            for d in 0..dst {
                let (range, weight) = span(d, src, dst);
                let sum: f64 = range.map(|i| weight(i) as f64).sum::<f64>();
                assert!(
                    (sum * src as f64 / src as f64 - 1.0).abs() < 1e-5,
                    "{src}->{dst} 第 {d} 个权重和 {sum}"
                );
            }
        }
        let src = synthetic_image(601, 403, 3);
        let small = resize(&src, 100, 67).unwrap();
        let mean = |i: &LinearImage| {
            i.data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[1] as f64)
                .sum::<f64>()
                / (i.data.len() / 4) as f64
        };
        assert!((mean(&src) - mean(&small)).abs() < 1e-4);
    }

    /// 黑白棋盘格缩小一半应得到均匀灰；最近邻抽点会得到全黑或全白。
    #[test]
    fn 缩小不是抽点() {
        let data = (0..64 * 64)
            .flat_map(|i| [((i % 64 + i / 64) % 2) as f32; 4])
            .collect();
        let small = resize(
            &LinearImage {
                width: 64,
                height: 64,
                data,
            },
            32,
            32,
        )
        .unwrap();
        assert!(
            small
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[..3] == [0.5; 3])
        );
    }

    #[test]
    fn 参数为零时只做色彩编码() {
        let src = LinearImage {
            width: 3,
            height: 1,
            data: vec![
                0.0, 0.0, 0.0, 1.0, 0.18, 0.18, 0.18, 1.0, 1.0, 1.0, 1.0, 1.0,
            ],
        };
        let mut r = CpuRenderer::default();
        r.set_source(&src).unwrap();
        let out = r.render(&Params::default(), 3).unwrap();
        assert_eq!(
            out.data,
            [0, 0, 0, 255, 118, 118, 118, 255, 255, 255, 255, 255]
        );
    }

    #[test]
    fn 坏像素和坏参数不产生异常结果() {
        let data = vec![
            f32::NAN,
            f32::INFINITY,
            -1.0,
            1.0,
            f32::MAX,
            0.0,
            f32::NEG_INFINITY,
            1.0,
        ];
        let mut r = CpuRenderer::default();
        r.set_source(&LinearImage {
            width: 2,
            height: 1,
            data,
        })
        .unwrap();
        for v in [0.0, f32::NAN, f32::INFINITY, 1e30, -1e30] {
            let out = r
                .render(
                    &Params {
                        exposure: v,
                        contrast: v,
                        saturation: v,
                    },
                    2,
                )
                .unwrap();
            assert_eq!(out.data.len(), 8);
        }
    }
}
