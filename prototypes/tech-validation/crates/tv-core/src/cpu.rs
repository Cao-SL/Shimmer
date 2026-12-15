use crate::{LinearImage, Params, Renderer, Rgba8Image, fit_size};
use anyhow::{Result, anyhow};

/// CPU 参考实现：正确性的标准答案。
#[derive(Default)]
pub struct CpuRenderer {
    source: Option<LinearImage>,
}

impl Renderer for CpuRenderer {
    fn set_source(&mut self, image: &LinearImage) -> Result<()> {
        self.source = Some(image.clone());
        Ok(())
    }

    fn render(&mut self, p: &Params, long_edge: u32) -> Result<Rgba8Image> {
        let src = self.source.as_ref().ok_or_else(|| anyhow!("还没有设置原图"))?;
        let (w, h) = fit_size(src.width, src.height, long_edge);
        let mut data = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h {
            let sy = (y as u64 * src.height as u64 / h as u64) as usize;
            for x in 0..w {
                let sx = (x as u64 * src.width as u64 / w as u64) as usize;
                let i = (sy * src.width as usize + sx) * 4;
                data.extend_from_slice(&shade([src.data[i], src.data[i + 1], src.data[i + 2]], p));
            }
        }
        Ok(Rgba8Image { width: w, height: h, data })
    }

    fn name(&self) -> String {
        "cpu".into()
    }
}

fn shade(mut c: [f32; 3], p: &Params) -> [u8; 4] {
    let gain = p.exposure.exp2();
    let slope = 1.0 + p.contrast;
    for v in &mut c {
        *v = 0.18 * ((*v * gain).max(0.0) / 0.18).powf(slope);
    }
    let luma = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let mut out = [255u8; 4];
    for (o, v) in out.iter_mut().zip(c) {
        let v = (luma + (v - luma) * (1.0 + p.saturation)).clamp(0.0, 1.0);
        let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        *o = (s * 255.0 + 0.5) as u8;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic_image;

    #[test]
    fn 尺寸正确且可重放() {
        let mut r = CpuRenderer::default();
        r.set_source(&synthetic_image(300, 200, 1)).unwrap();
        let p = Params { exposure: 0.5, contrast: 0.2, saturation: -0.3 };
        let a = r.render(&p, 150).unwrap();
        assert_eq!((a.width, a.height, a.data.len()), (150, 100, 150 * 100 * 4));
        assert_eq!(a.data, r.render(&p, 150).unwrap().data);
    }

    #[test]
    fn 没有原图时报错而不是崩溃() {
        assert!(CpuRenderer::default().render(&Params::default(), 100).is_err());
    }
}
