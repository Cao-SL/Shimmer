//! 预览通路：全尺寸测试图（约 3300 万像素）→ 缩小图 → 曝光 → 8 位预览。
use shimmer_core::{AutoRenderer, PREVIEW_LEVELS, Params, PreviewSource, Renderer, TEST_IMAGE_SIZE, test_image};
use std::sync::Arc;

fn mean(data: &[u8]) -> f64 {
    data.as_chunks::<4>().0.iter().map(|p| p[1] as f64).sum::<f64>() / (data.len() / 4) as f64
}

#[test]
fn 全尺寸测试图到预览() {
    let (w, h) = TEST_IMAGE_SIZE;
    let full = test_image(w, h, 20261216).unwrap();
    let source = Arc::new(PreviewSource::from_full(&full).unwrap());
    drop(full);
    assert_eq!(source.full_size, (w, h));
    let edges: Vec<u32> = source.levels().iter().map(|l| l.long_edge()).collect();
    assert_eq!(edges, PREVIEW_LEVELS);

    let mut r = AutoRenderer::new(None);
    r.set_source(source).unwrap();
    let drag = r.render(&Params::default(), 1280).unwrap();
    assert_eq!(drag.width.max(drag.height), 1280);
    let sharp = r.render(&Params::default(), 2560).unwrap();
    assert_eq!(sharp.width.max(sharp.height), 2560);

    // 曝光越高画面越亮
    let levels: Vec<f64> = [-2.0, -1.0, 0.0, 1.0, 2.0]
        .iter()
        .map(|&ev| mean(&r.render(&Params { exposure: ev }, 1280).unwrap().data))
        .collect();
    assert!(levels.windows(2).all(|w| w[0] < w[1]), "{levels:?}");
}
