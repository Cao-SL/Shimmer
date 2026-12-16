use crate::{
    Params, PreviewSource, Renderer,
    image::{LinearImage, Rgba8Image, parallel_rows, sanitize, zeros},
    params::Shade,
};
use anyhow::{Context, Result};
use std::sync::Arc;

/// CPU 版：正确性的标准答案。算法与 shader.wgsl 一一对应，两边必须同步修改。
#[derive(Default)]
pub struct CpuRenderer {
    source: Option<Arc<PreviewSource>>,
}

impl Renderer for CpuRenderer {
    fn set_source(&mut self, source: Arc<PreviewSource>) -> Result<()> {
        self.source = Some(source);
        Ok(())
    }

    fn render(&mut self, params: &Params, long_edge: u32) -> Result<Rgba8Image> {
        let source = self.source.as_ref().context("还没有设置预览源")?;
        develop(source.level_for(long_edge), params)
    }

    fn name(&self) -> String {
        "CPU".into()
    }
}

pub(crate) fn develop(src: &LinearImage, p: &Params) -> Result<Rgba8Image> {
    let shade = Shade::new(p);
    let mut data = zeros(src.data.len())?;
    parallel_rows(&mut data, src.width as usize * 4, |first, part| {
        let input = &src.data[first * src.width as usize * 4..];
        for (out, px) in part.as_chunks_mut::<4>().0.iter_mut().zip(input.as_chunks::<4>().0) {
            *out = develop_pixel([px[0], px[1], px[2]], &shade);
        }
    });
    Ok(Rgba8Image { width: src.width, height: src.height, data })
}

fn develop_pixel(px: [f32; 3], s: &Shade) -> [u8; 4] {
    let [r, g, b] = px.map(|v| {
        // 曝光，然后裁到显示范围
        let v = (sanitize(v) * s.gain).clamp(0.0, 1.0);
        encode(v)
    });
    [r, g, b, 255]
}

/// 线性值 → 8 位 sRGB。与 shader.wgsl 的 `srgb_encode` 对应。
fn encode(v: f32) -> u8 {
    let e = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (e * 255.0 + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_image;

    fn source(img: LinearImage) -> Arc<PreviewSource> {
        Arc::new(PreviewSource::from_full(&img).unwrap())
    }

    #[test]
    fn 尺寸正确且可重放() {
        let mut r = CpuRenderer::default();
        r.set_source(source(test_image(3000, 2000, 1).unwrap())).unwrap();
        let p = Params { exposure: 0.5 };
        let a = r.render(&p, 1000).unwrap();
        assert_eq!((a.width, a.height, a.data.len()), (1280, 853, 1280 * 853 * 4));
        assert_eq!(a.data, r.render(&p, 1000).unwrap().data);
        let sharp = r.render(&p, 2560).unwrap();
        assert_eq!((sharp.width, sharp.height), (2560, 1707));
    }

    #[test]
    fn 没有预览源时报错而不是崩溃() {
        assert!(CpuRenderer::default().render(&Params::default(), 100).is_err());
    }

    #[test]
    fn 参数为零时只做色彩编码() {
        let data = vec![0.0, 0.0, 0.0, 1.0, 0.18, 0.18, 0.18, 1.0, 1.0, 1.0, 1.0, 1.0];
        let out = develop(&LinearImage { width: 3, height: 1, data }, &Params::default()).unwrap();
        assert_eq!(out.data, [0, 0, 0, 255, 118, 118, 118, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn 曝光加一档亮度变亮() {
        let data = vec![0.09, 0.09, 0.09, 1.0];
        let img = LinearImage { width: 1, height: 1, data };
        let base = develop(&img, &Params::default()).unwrap().data[0];
        let up = develop(&img, &Params { exposure: 1.0 }).unwrap().data[0];
        let down = develop(&img, &Params { exposure: -1.0 }).unwrap().data[0];
        assert!(down < base && base < up, "{down} {base} {up}");
        // 0.09 加一档是 0.18，即 sRGB 118
        assert_eq!(up, 118);
    }

    #[test]
    fn 坏像素和坏参数不产生异常结果() {
        let data = vec![f32::NAN, f32::INFINITY, -1.0, 1.0, f32::MAX, 0.0, f32::NEG_INFINITY, 1.0];
        let img = LinearImage { width: 2, height: 1, data };
        for v in [0.0, f32::NAN, f32::INFINITY, 1e30, -1e30] {
            let out = develop(&img, &Params { exposure: v }).unwrap();
            assert_eq!(out.data.len(), 8);
        }
    }
}
