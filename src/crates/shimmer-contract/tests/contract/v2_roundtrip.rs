//! V1、V2：生成文件与代码一致；示例和随机文档读入再写出不变。

use crate::common::{Rng, engine, ok, repo_root, run};
use shimmer_contract::document::{BlendMode, MaskShapeKind};
use shimmer_contract::{Access, Engine, ErrorCode, LayerKind, Registry, generate, load_edit_document};
use std::collections::BTreeMap;
use std::sync::Arc;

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

/// 各种命令成功、因规则被拒的次数。
type Tally = BTreeMap<&'static str, (usize, usize)>;

const PNG: &str = r#"{"hash":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08","mediaType":"image/png","width":10,"height":8}"#;
const STROKES: &str = r#"{"hash":"sha256:1f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08","mediaType":"application/json"}"#;

/// 随机的点，允许落在原图外（扩图时会用到）。
fn random_point(rng: &mut Rng) -> String {
    format!("[{},{}]", rng.range(-0.2, 1.2), rng.range(-0.2, 1.2))
}

/// 随机蒙版：1～3 部分，六种形状都可能出现。
fn random_mask(rng: &mut Rng) -> String {
    let parts: Vec<String> = (0..1 + rng.below(3))
        .map(|_| {
            let (a, b) = (random_point(rng), random_point(rng));
            let (u, v) = (rng.unit(), rng.unit());
            let shape = match rng.below(6) {
                0 => format!(
                    r#"{{"kind":"brush","strokes":[{{"points":[{a},{b}],"radius":{},"hardness":{u},"flow":{v},"erase":{}}}]}}"#,
                    rng.range(0.001, 0.2),
                    rng.chance(0.3)
                ),
                1 => format!(r#"{{"kind":"linearGradient","start":{a},"end":{b}}}"#),
                2 => format!(
                    r#"{{"kind":"radialGradient","center":{a},"radiusX":{},"radiusY":{},"angle":{}}}"#,
                    rng.range(0.01, 1.0),
                    rng.range(0.01, 1.0),
                    rng.range(-180.0, 180.0)
                ),
                3 => format!(
                    r#"{{"kind":"luminanceRange","low":{},"high":{},"softness":{}}}"#,
                    u.min(v),
                    u.max(v),
                    rng.unit()
                ),
                4 => format!(
                    r#"{{"kind":"colorRange","hue":{},"hueWidth":{},"minSaturation":{u},"softness":{v}}}"#,
                    rng.range(0.0, 360.0),
                    rng.range(0.0, 180.0)
                ),
                _ => format!(r#"{{"kind":"bitmap","asset":{PNG}}}"#),
            };
            format!(
                r#"{{"mode":"{}","feather":{},"invert":{},"shape":{shape}}}"#,
                ["add", "subtract"][rng.below(2)],
                rng.range(0.0, 0.5),
                rng.chance(0.3)
            )
        })
        .collect();
    format!(r#"{{"parts":[{}]}}"#, parts.join(","))
}

/// 随机的修复图层操作，带目标（几何快照，有时带语义引用）。
fn random_retouch(rng: &mut Rng, layer: &str) -> String {
    let semantic = if rng.chance(0.5) { r#","semantic":{"entity":"F1","part":"cheekLeft"}"# } else { "" };
    let (a, b, c) = (random_point(rng), random_point(rng), random_point(rng));
    let (op, params, snapshot) = match rng.below(4) {
        0 => (
            "retouch.heal",
            format!(r#"{{"mode":"{}"}}"#, ["heal", "clone"][rng.below(2)]),
            format!(
                r#"{{"analysis":"v1","points":[{{"id":"S1","center":{a},"radius":{}}},{{"center":{b},"radius":{},"enabled":false,"sample":{c}}}]}}"#,
                rng.range(0.0, 0.1),
                rng.range(0.0, 0.1)
            ),
        ),
        1 => (
            "warp.face",
            format!(r#"{{"jawLeft":{},"chin":{}}}"#, rng.range(-100.0, 100.0), rng.range(-100.0, 100.0)),
            format!(r#"{{"controlPoints":{{"chin":{a},"jawLeft":{b}}}}}"#),
        ),
        2 => (
            "warp.body",
            format!(r#"{{"waist":{},"protectBackground":{}}}"#, rng.range(-100.0, 100.0), rng.chance(0.5)),
            format!(r#"{{"contours":[{{"id":"C1","points":[{a},{b},{c}],"closed":{}}}]}}"#, rng.chance(0.5)),
        ),
        _ => ("warp.brush", format!(r#"{{"strokes":{STROKES}}}"#), format!(r#"{{"asset":{STROKES}}}"#)),
    };
    format!(
        r#"{{"cmd":"setOperation","layerId":"{layer}","type":"{op}","params":{params},"target":{{"snapshot":{snapshot}{semantic}}},"source":{{"by":"ai","ref":"i1"}}}}"#
    )
}

fn random_develop(rng: &mut Rng) -> String {
    let wb = match rng.below(3) {
        0 => r#"{"mode":"asShot"}"#.to_owned(),
        1 => r#"{"mode":"auto"}"#.to_owned(),
        _ => format!(
            r#"{{"mode":"custom","temperature":{},"tint":{}}}"#,
            rng.range(2000.0, 50000.0),
            rng.range(-150.0, 150.0)
        ),
    };
    format!(
        r#"{{"cmd":"setDevelop","develop":{{"decode":{{"highlights":"{}"}},"color":{{"profile":"p{}","whiteBalance":{wb}}},"lens":{{"enabled":{},"profile":"lens-a","distortion":{},"vignetting":{},"chromaticAberration":{}}}}}}}"#,
        ["clip", "blend", "reconstruct"][rng.below(3)],
        rng.below(5),
        rng.chance(0.5),
        rng.chance(0.5),
        rng.chance(0.5),
        rng.chance(0.5)
    )
}

fn random_geometry(rng: &mut Rng) -> String {
    let crop = if rng.chance(0.7) {
        format!(
            r#""crop":{{"center":{},"width":{},"height":{},"angle":{}}},"#,
            random_point(rng),
            rng.range(0.01, 1.2),
            rng.range(0.01, 1.2),
            rng.range(-45.0, 45.0)
        )
    } else {
        String::new()
    };
    format!(
        r#"{{"cmd":"setGeometry","geometry":{{{crop}"quarterTurns":{},"flipHorizontal":{},"flipVertical":{}}}}}"#,
        rng.below(4),
        rng.chance(0.5),
        rng.chance(0.5)
    )
}

/// 随机命令生成一份文档。命令本身都写得对，只可能因为图层规则被拒（例如选中了基础调整图层）；
/// 别的错误说明这里的命令写错了，直接失败，不悄悄跳过。
fn random_document(rng: &mut Rng, tally: &mut Tally) -> shimmer_contract::Engine {
    let mut e = engine();
    let adjust_ops = ["adjust.whiteBalance", "adjust.tone", "adjust.color", "adjust.detail", "adjust.skinSmooth"];
    let steps = 10 + rng.below(50);
    for _ in 0..steps {
        let doc = e.document();
        let any = doc.layers[rng.below(doc.layers.len())].id.clone();
        // 修复操作优先放进修复图层，没有时放进随便一个图层（被拒绝）。
        let retouch: Vec<&str> =
            doc.layers.iter().filter(|l| l.kind() == LayerKind::Retouch).map(|l| l.id.as_str()).collect();
        let retouch = if retouch.is_empty() { any.clone() } else { retouch[rng.below(retouch.len())].to_owned() };
        let count = doc.layers.len();
        let (name, cmd) = match rng.below(16) {
            0 => ("addLayer adjustment", r#"{"cmd":"addLayer","layer":{"kind":"adjustment"}}"#.to_owned()),
            1 => ("addLayer retouch", r#"{"cmd":"addLayer","layer":{"kind":"retouch","name":"修复"}}"#.to_owned()),
            2 => (
                "addLayer pixel",
                format!(
                    r#"{{"cmd":"addLayer","layer":{{"kind":"pixel","opacity":{},"pixel":{{"asset":{PNG},"center":{},"scale":{},"rotation":{}}}}}}}"#,
                    rng.unit(),
                    random_point(rng),
                    rng.range(0.01, 100.0),
                    rng.range(-180.0, 180.0)
                ),
            ),
            3 => (
                "setOperation 默认值",
                format!(
                    r#"{{"cmd":"setOperation","layerId":"{any}","type":"{}","params":{{}}}}"#,
                    adjust_ops[rng.below(adjust_ops.len())]
                ),
            ),
            4 | 5 => (
                "setOperation 数字",
                format!(
                    r#"{{"cmd":"setOperation","layerId":"{any}","type":"adjust.tone","params":{{"exposure":{},"contrast":{}}}}}"#,
                    rng.range(-10.0, 10.0),
                    rng.range(-100.0, 100.0)
                ),
            ),
            6 => (
                "setOperation 点列表",
                format!(
                    r#"{{"cmd":"setOperation","layerId":"{any}","type":"adjust.curve","params":{{"rgb":[[0,0],[{},{}],[1,1]]}}}}"#,
                    rng.range(0.1, 0.9),
                    rng.unit()
                ),
            ),
            7 | 8 => ("setOperation 带目标", random_retouch(rng, &retouch)),
            9 => (
                "setLayer",
                format!(
                    r#"{{"cmd":"setLayer","layerId":"{any}","opacity":{},"blendMode":"{}"}}"#,
                    rng.unit(),
                    BlendMode::KNOWN[rng.below(BlendMode::KNOWN.len())]
                ),
            ),
            10 | 11 => ("setMask", format!(r#"{{"cmd":"setMask","layerId":"{any}","mask":{}}}"#, random_mask(rng))),
            12 => (
                "moveLayer",
                format!(r#"{{"cmd":"moveLayer","layerId":"{any}","index":{}}}"#, 1 + rng.below((count - 1).max(1))),
            ),
            13 => ("setDevelop", random_develop(rng)),
            14 => ("setGeometry", random_geometry(rng)),
            _ if rng.chance(0.5) => ("removeLayer", format!(r#"{{"cmd":"removeLayer","layerId":"{any}"}}"#)),
            _ => ("undo", r#"{"cmd":"undo"}"#.to_owned()),
        };
        let entry = tally.entry(name).or_default();
        match run(&mut e, &cmd) {
            Ok(_) => entry.0 += 1,
            Err(err)
                if matches!(
                    err.code,
                    ErrorCode::BaseLayerLocked
                        | ErrorCode::LayerKindMismatch
                        | ErrorCode::OperationNotAllowed
                        | ErrorCode::InvalidIndex
                        | ErrorCode::NothingToUndo
                ) =>
            {
                entry.1 += 1;
            }
            Err(err) => panic!("随机命令写错了：{cmd}\n{err}"),
        }
    }
    // 最后总有一步真正的修改，保证文档不是空的。
    ok(
        &mut e,
        &format!(
            r#"{{"cmd":"setOperation","layerId":"base","type":"adjust.tone","params":{{"exposure":{}}}}}"#,
            rng.range(0.1, 10.0)
        ),
    );
    e
}

#[test]
fn 随机文档读入写出不变() {
    let mut rng = Rng::new(20261216);
    let mut tally = Tally::new();
    let mut texts = String::new();
    let (mut layers, mut operations) = (0, 0);
    for i in 0..200 {
        let e = random_document(&mut rng, &mut tally);
        assert_eq!(e.access(), &Access::Editable, "第 {i} 份不合规：{:?}", e.report());
        layers += e.document().layers.len();
        operations += e.document().layers.iter().map(|l| l.operations().len()).sum::<usize>();
        assert!(!e.document().layers[0].operations().is_empty(), "第 {i} 份是空文档");
        let text = e.save_json().unwrap();
        let loaded = load_edit_document(&text).unwrap_or_else(|err| panic!("第 {i} 份读不回来：{err}\n{text}"));
        assert_eq!(loaded.access, Access::Editable);
        assert_eq!(&loaded.value, e.document(), "第 {i} 份读回来后不相等");
        let again = shimmer_contract::save_edit_document(&loaded.value).unwrap();
        assert_eq!(again, text, "第 {i} 份第二次写出不同");
        // 重新打开后校验结果也一样：命令能做出来的文档，读回来不会变成只读。
        let reopened = Engine::open_json(Arc::new(Registry::builtin()), &text).unwrap();
        assert_eq!(reopened.access(), &Access::Editable, "第 {i} 份重新打开后只读：{:?}", reopened.report());
        texts.push_str(&text);
    }

    // 随机命令真的执行了，而且各种内容都出现过，否则"往返不变"说明不了什么。
    println!("{tally:#?}\n图层 {layers}，操作 {operations}");
    assert_eq!(tally.len(), 14, "{tally:#?}");
    for (name, (done, rejected)) in &tally {
        assert!(*done >= 50, "{name} 只成功了 {done} 次（被拒 {rejected} 次）");
    }
    let (done, rejected) = tally.values().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    assert!(done > rejected * 2, "成功 {done}，被拒 {rejected}");
    assert!(layers >= 600 && operations >= 600, "文档太小：图层 {layers}，操作 {operations}");
    for shape in MaskShapeKind::KNOWN {
        assert!(texts.contains(&format!(r#""kind": "{shape}""#)), "没有出现过蒙版形状 {shape}");
    }
    for (field, what) in [
        ("\"mode\": \"subtract\"", "蒙版相减"),
        ("\"invert\": true", "蒙版反相"),
        ("\"erase\": true", "擦除笔画"),
        ("\"kind\": \"pixel\"", "像素图层"),
        ("\"semantic\"", "语义引用"),
        ("\"sample\"", "取样点"),
        ("\"contours\"", "轮廓"),
        ("\"controlPoints\"", "控制点"),
        ("\"mode\": \"custom\"", "自定义白平衡"),
        ("\"highlights\": \"reconstruct\"", "高光重建"),
        ("\"crop\"", "裁剪"),
        ("\"flipVertical\": true", "翻转"),
    ] {
        assert!(texts.contains(field), "随机文档里没有出现过{what}");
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
