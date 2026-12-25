//! 真实样张上的调色工具金样（CORE-20261225-02 的 V2）：四张 CC0 样张，各用一种常见的调法。
//! 样张不入库，跑法同 `samples.rs`：设 `SHIMMER_SAMPLES_DIR`，
//! `cargo test -p shimmer-decode --release --test samples_tools -- --ignored --test-threads 1`。
//! 用例在 `testdata/golden/samples_tools/`，设 `SHIMMER_GOLDEN_REPORT` 时另写出调整前的图。

mod common;
#[path = "../../shimmer-core/tests/support/golden.rs"]
mod golden;

use std::sync::Arc;

use common::{samples, sha256_hex};
use shimmer_contract::{EditDocument, Operation, save_edit_document};
use shimmer_core::doc::Assets;
use shimmer_core::doc::build::{adjustment_layer, operation, with_points};
use shimmer_core::output::{OutputSpace, OutputTransform};
use shimmer_core::pipeline::{CpuPipeline, View, prepare};
use shimmer_core::source::Pyramid;
use shimmer_decode::{CancelToken, Config, Decoder, Want};

struct Case {
    name: &'static str,
    sample: &'static str,
    description: &'static str,
    operations: Vec<Operation>,
}

fn cases() -> Vec<Case> {
    let film = vec![
        operation("calibration", "adjust.calibration", &[("redHue", 20.0), ("blueSaturation", 25.0)]),
        with_points(
            operation("curve", "adjust.curve", &[]),
            &[("rgb", &[[0.0, 0.05], [0.25, 0.22], [0.75, 0.8], [1.0, 0.97]]), ("blue", &[[0.0, 0.05], [1.0, 0.95]])],
        ),
        operation("hsl", "adjust.hsl", &[("hueGreen", -25.0), ("saturationGreen", -30.0), ("luminanceOrange", 15.0)]),
        operation(
            "grading",
            "adjust.colorGrading",
            &[
                ("shadowsHue", 205.0),
                ("shadowsSaturation", 25.0),
                ("highlightsHue", 42.0),
                ("highlightsSaturation", 25.0),
            ],
        ),
        operation("grain", "adjust.grain", &[("amount", 35.0), ("size", 40.0), ("roughness", 50.0)]),
    ];
    let toned = vec![
        operation("bw", "adjust.blackWhite", &[("amount", 100.0), ("blue", -40.0), ("orange", 20.0)]),
        operation(
            "grading",
            "adjust.colorGrading",
            &[
                ("shadowsHue", 230.0),
                ("shadowsSaturation", 20.0),
                ("highlightsHue", 40.0),
                ("highlightsSaturation", 30.0),
            ],
        ),
        operation("grain", "adjust.grain", &[("amount", 40.0), ("size", 30.0)]),
    ];
    let sky = vec![operation(
        "hsl",
        "adjust.hsl",
        &[("luminanceBlue", -50.0), ("saturationBlue", 20.0), ("hueGreen", -60.0), ("hueYellow", -30.0)],
    )];
    let contrast = vec![with_points(
        operation("curve", "adjust.curve", &[]),
        &[("rgb", &[[0.0, 0.0], [0.25, 0.18], [0.75, 0.84], [1.0, 1.0]])],
    )];
    vec![
        Case {
            name: "film_look",
            sample: "panasonic-s5m2",
            description: "胶片感：校准、曲线抬黑场、绿色收敛、冷暗部暖亮部、颗粒",
            operations: film,
        },
        Case {
            name: "toned_black_white",
            sample: "sony-a7m5",
            description: "黑白之后染色（冷暗部、暖亮部）加颗粒",
            operations: toned,
        },
        Case {
            name: "darker_sky_warmer_green",
            sample: "leica-m240-dng",
            description: "HSL 压暗并加浓蓝天，绿色和黄色偏暖",
            operations: sky,
        },
        Case {
            name: "s_curve", sample: "canon-r6m3-raw", description: "整体 S 形曲线，加反差", operations: contrast
        },
    ]
}

#[test]
#[ignore = "要样张"]
fn 样张上的调色工具() {
    let list = samples().expect("没有设置 SHIMMER_SAMPLES_DIR");
    let mut c = Config::new(std::path::PathBuf::from(env!("CARGO_BIN_EXE_shimmer-decode-worker")));
    c.test_hooks = false;
    let mut decoder = Decoder::new(c);
    let srgb = OutputTransform::builtin(OutputSpace::Srgb);
    let mut outcomes = Vec::new();
    for case in cases() {
        let s = list.iter().find(|s| s.id == case.sample).unwrap();
        assert_eq!(sha256_hex(&std::fs::read(&s.path).unwrap()), s.sha256, "{} 校验和不符", s.file);
        let img = decoder
            .decode_file(&s.path, Want::Image, &CancelToken::new())
            .unwrap_or_else(|e| panic!("{} 解码失败：{e}", s.id));
        let source = Arc::new(img.to_source().unwrap());
        drop(img);
        let pyramid = Pyramid::build(Arc::clone(&source)).unwrap();
        let view = View::fit(source.width, source.height, 1024);
        let render = |doc: &EditDocument| {
            let prep = prepare(doc, &source, &Assets::new(), None).unwrap();
            assert!(prep.skipped.is_empty(), "{:?}", prep.skipped);
            let px = CpuPipeline::default().render(&pyramid, &prep, view, &srgb).unwrap();
            // 真实样张先量化成 8 位再和 8 位参考图比，同 samples.rs
            golden::quantize8(view.width, view.height, &px)
        };
        let mut doc = EditDocument::new();
        doc.layers[0] = adjustment_layer("base", case.operations);
        outcomes.extend(golden::check_document("samples_tools", case.name, &save_edit_document(&doc).unwrap()));
        outcomes.push(golden::check(
            "samples_tools",
            case.name,
            &format!("{}，{}，长边 1024", s.id, case.description),
            view.width,
            view.height,
            &render(&doc),
            golden::Tolerance::SAMPLE,
            golden::Depth::Eight,
        ));
        if let Some(report) = golden::report_dir() {
            let before = report.join("samples_tools").join(case.name).join("before.png");
            golden::write_png(&before, view.width, view.height, &render(&EditDocument::new()), golden::Depth::Eight);
        }
    }
    golden::assert_all(&outcomes);
}
