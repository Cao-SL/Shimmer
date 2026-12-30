//! 大图导出计时：程序生成一张大图，按几种格式各导出一次，走的是和正式导出完全相同的代码。
//! 文件写在调用方给的目录（程序自己的数据目录里），量完由调用方删掉。
//!
//! 导出现在全部在 CPU 上算（`shimmer-export` 没有 GPU 的路），所以这里量的是处理器和硬盘，不是显卡。
use crate::Finished;
use anyhow::{Context, Result};
use shimmer_contract::{EditDocument, load_edit_document};
use shimmer_core::{
    doc::{
        Assets,
        build::{adjustment_layer, operation},
    },
    pipeline::{Prepared, prepare},
    source::{Pyramid, SourceColor, SourceImage, SourceLayout},
};
use shimmer_export::{
    ExportSettings,
    exif::Exif,
    job::{Env, Photo, export},
    settings::Format,
};
use shimmer_io::{CancelToken, ExportDir};
use shimmer_remote::proto::{Detail, ExportTiming, RunState};
use std::{sync::Arc, time::Instant};

/// 3:2 的大图：平滑的渐变加细碎的纹理，压缩起来和照片差不多费劲（纯色图会快得不真实）
fn big_image(megapixels: u32) -> Result<SourceImage> {
    let h = (f64::from(megapixels) * 1e6 / 1.5).sqrt().round() as u32;
    let w = h * 3 / 2;
    let mut data: Vec<u16> = Vec::with_capacity(w as usize * h as usize * 3);
    let mut seed = 0x9e37_79b9u32;
    for y in 0..h {
        for x in 0..w {
            // xorshift：只要看上去杂乱，每次都一样
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let grain = seed % 1500;
            let wave = ((x / 7) ^ (y / 5)) % 64 * 120;
            let (u, v) = (x * 24000 / w, y * 24000 / h);
            data.extend([u + wave + grain, v + wave + grain, (48000 - u - v) / 2 + grain].map(|c| c as u16));
        }
    }
    SourceImage::new(w, h, SourceLayout::Rgb16, SourceColor::Rendered, Arc::new(data))
}

fn edited(p: &Pyramid) -> Result<Prepared> {
    let mut d = EditDocument::new();
    let tone = operation("tone", "adjust.tone", &[("exposure", 0.3), ("contrast", 15.0), ("shadows", 25.0)]);
    let color = operation("color", "adjust.color", &[("saturation", 10.0), ("vibrance", 10.0)]);
    d.layers[0] = adjustment_layer("base", vec![tone, color]);
    // 过一遍存取，确认用的是契约认得的文档
    let text = shimmer_contract::save_edit_document(&d).map_err(|e| anyhow::anyhow!(e.message))?;
    let d = load_edit_document(&text).map_err(|e| anyhow::anyhow!(e.message))?.value;
    prepare(&d, &p.source, &Assets::new(), None)
}

/// `dir` 必须是程序自己的目录。`progress(做完几项, 一共几项)` 返回 false 时停下。
pub fn run(
    env: &Env,
    dir: &ExportDir,
    megapixels: u32,
    cancel: &CancelToken,
    progress: &(dyn Fn(u32, u32) -> bool + Sync),
) -> Finished {
    let started = Instant::now();
    let total = Format::ALL.len() as u32 + 1;
    progress(0, total);
    let setup = || -> Result<(Pyramid, Prepared)> {
        let p = Pyramid::build(Arc::new(big_image(megapixels)?)).context("建缩小图")?;
        let prep = edited(&p)?;
        Ok((p, prep))
    };
    let (pyramid, prep) = match setup() {
        Ok(x) => x,
        Err(e) => return Finished::failed("export", started, format!("生成测试图失败：{e:#}")),
    };
    let prepare_ms = started.elapsed().as_secs_f64() * 1e3;
    let (width, height) = (pyramid.source.width, pyramid.source.height);
    let mut formats = Vec::new();
    let mut cancelled = false;
    for (i, format) in Format::ALL.into_iter().enumerate() {
        if !progress(i as u32 + 1, total) || cancel.is_cancelled() {
            cancelled = true;
            break;
        }
        let depth = if matches!(format, Format::Png | Format::Tiff) { 16 } else { 8 };
        let settings = ExportSettings { format, bit_depth: depth, ..Default::default() };
        let t = Instant::now();
        let photo = Photo { pyramid: &pyramid, prep: &prep, exif: &Exif::default() };
        let r = export(env, &photo, &settings, dir, &format!("timing-{i}"), cancel, &|_| {
            // 取消时让导出自己停下
            if !progress(i as u32 + 1, total) {
                cancel.cancel();
            }
        });
        let name = format!("{} {depth}", format.extension());
        let ms = t.elapsed().as_secs_f64() * 1e3;
        formats.push(match r {
            Ok(f) => ExportTiming { format: name, ms, bytes: f.bytes, error: None },
            Err(e) => {
                ExportTiming { format: name, ms, bytes: 0, error: Some(format!("{:?}：{}", e.reason, e.detail)) }
            }
        });
    }
    cancelled |= cancel.is_cancelled();
    progress(total, total);
    let failed = formats.iter().filter(|f| f.error.is_some()).count();
    let (state, reason) = match (cancelled, failed) {
        (true, _) => (RunState::Cancelled, None),
        (_, 0) => (RunState::Passed, None),
        (_, n) => (RunState::Failed, Some(format!("{n} 种格式没有导出成功"))),
    };
    Finished::new("export", started, state, reason, None, Detail::Export { width, height, prepare_ms, formats })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shimmer_io::{ExportHooks, Fs, FsConfig};

    #[test]
    fn 四种格式都有时间和大小() {
        let d = std::env::temp_dir().join(format!("shimmer-selftest-{}", shimmer_io::random_id()));
        let env = Env { fs: Fs::new(FsConfig::default()), hooks: ExportHooks::default() };
        let f = run(&env, &ExportDir::new(&d), 1, &CancelToken::new(), &|_, _| true);
        assert_eq!(f.report.state, RunState::Passed, "{:?}", f.report);
        let Detail::Export { width, height, formats, .. } = f.report.detail else { panic!() };
        assert!((950_000..1_050_000).contains(&(width * height)));
        assert_eq!(formats.len(), 4);
        assert!(formats.iter().all(|f| f.ms > 0.0 && f.bytes > 50_000), "{formats:?}");

        let c = CancelToken::new();
        c.cancel();
        let f = run(&env, &ExportDir::new(&d), 1, &c, &|_, _| true);
        assert_eq!(f.report.state, RunState::Cancelled);
        std::fs::remove_dir_all(d).unwrap();
    }
}
