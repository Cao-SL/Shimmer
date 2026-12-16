//! V1、V2：生成文件与代码一致；示例和随机文档读入再写出不变。

use crate::common::{Rng, engine, ok, repo_root, run};
use shimmer_contract::generate;
use shimmer_contract::load_edit_document;

#[test]
fn 生成文件和示例与代码一致() {
    // 包含：四份 schema、登记表导出文件、示例命令序列的回复和结果文档、TypeScript 类型，
    // 以及所有手写示例按固定格式重写后与文件逐字节相同。
    let stale = generate::check(&repo_root()).expect("能生成");
    assert!(
        stale.is_empty(),
        "以下文件与代码不一致，运行 `cargo run -p shimmer-contract --bin contract-gen -- --write`：{stale:#?}"
    );
}

#[test]
fn 生成结果是确定的() {
    let a = generate::generated_files(&repo_root()).unwrap();
    let b = generate::generated_files(&repo_root()).unwrap();
    assert_eq!(a, b);
    assert!(a.iter().any(|f| f.path.ends_with("edit-document.v1.0.schema.json")));
    assert!(a.iter().any(|f| f.path.ends_with("shimmer-contract.ts")));
}

#[test]
fn 示例读入写出不变() {
    let examples = generate::canonical_examples(&repo_root()).unwrap();
    assert!(examples.len() >= 8, "示例太少：{}", examples.len());
    for f in examples {
        let on_disk = std::fs::read_to_string(repo_root().join(&f.path)).unwrap().replace('\r', "");
        assert_eq!(on_disk, f.contents, "{}", f.path);
    }
}

/// 用随机命令生成一份文档（只用合法命令，失败的命令跳过）。
fn random_document(rng: &mut Rng) -> shimmer_contract::Engine {
    let mut e = engine();
    let adjust_ops = ["adjust.whiteBalance", "adjust.tone", "adjust.color", "adjust.detail", "adjust.skinSmooth"];
    let steps = 5 + rng.below(40);
    for _ in 0..steps {
        let layers: Vec<String> = e.document().layers.iter().map(|l| l.id.clone()).collect();
        let layer = &layers[rng.below(layers.len())];
        let cmd = match rng.below(9) {
            0 => r#"{"cmd":"addLayer","layer":{"kind":"adjustment"}}"#.to_owned(),
            1 => format!(
                r#"{{"cmd":"setOperation","layerId":"{layer}","type":"{}","params":{{}}}}"#,
                adjust_ops[rng.below(adjust_ops.len())]
            ),
            2 => format!(
                r#"{{"cmd":"setOperation","layerId":"{layer}","type":"adjust.tone","params":{{"exposure":{},"contrast":{}}}}}"#,
                rng.range(-10.0, 10.0),
                rng.range(-100.0, 100.0)
            ),
            3 => format!(
                r#"{{"cmd":"setLayer","layerId":"{layer}","opacity":{},"blendMode":"{}"}}"#,
                rng.unit(),
                ["normal", "multiply", "screen", "softLight"][rng.below(4)]
            ),
            4 => format!(
                r#"{{"cmd":"setMask","layerId":"{layer}","mask":{{"parts":[{{"feather":{},"shape":{{"kind":"radialGradient","center":[{},{}],"radiusX":{},"radiusY":{}}}}}]}}}}"#,
                rng.range(0.0, 0.5),
                rng.unit(),
                rng.unit(),
                rng.range(0.01, 1.0),
                rng.range(0.01, 1.0)
            ),
            5 => format!(r#"{{"cmd":"moveLayer","layerId":"{layer}","index":{}}}"#, 1 + rng.below(layers.len())),
            6 => format!(r#"{{"cmd":"removeLayer","layerId":"{layer}"}}"#),
            7 => r#"{"cmd":"undo"}"#.to_owned(),
            _ => format!(
                r#"{{"cmd":"setOperation","layerId":"{layer}","type":"adjust.curve","params":{{"rgb":[[0,0],[{},{}],[1,1]]}}}}"#,
                rng.range(0.1, 0.9),
                rng.unit()
            ),
        };
        let _ = run(&mut e, &cmd);
    }
    e
}

#[test]
fn 随机文档读入写出不变() {
    let mut rng = Rng::new(20261216);
    for i in 0..200 {
        let e = random_document(&mut rng);
        let text = e.save_json().unwrap();
        let loaded = load_edit_document(&text).unwrap_or_else(|err| panic!("第 {i} 份读不回来：{err}\n{text}"));
        assert_eq!(&loaded.value, e.document(), "第 {i} 份读回来后不相等");
        let again = shimmer_contract::save_edit_document(&loaded.value).unwrap();
        assert_eq!(again, text, "第 {i} 份第二次写出不同");
    }
}

#[test]
fn 小数原样往返() {
    // 任意小数写出后读回来必须是同一个数（不因格式化丢精度）。
    let mut rng = Rng::new(7);
    let mut e = engine();
    for _ in 0..500 {
        let v = rng.range(-10.0, 10.0);
        ok(
            &mut e,
            &format!(r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{v:e}}}}}"#),
        );
        let text = e.save_json().unwrap();
        let back = load_edit_document(&text).unwrap().value;
        let got = back.layers[0].operations()[0].params["exposure"].as_f64().unwrap();
        assert_eq!(got.to_bits(), v.to_bits(), "{v:e}");
    }
}
