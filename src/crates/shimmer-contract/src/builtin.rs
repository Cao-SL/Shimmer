//! 首批登记的操作（计划 2.4 第 11 条）：0.1、0.2 要用的调整，以及修复画笔、液化、像素图层的名称和参数。
//!
//! 参数名和范围是第一版，算法实现时（N06、N11、0.3）可能按草案期规则用变更单调整。
//! 每个参数的默认值都等于"不改变画面"。

use crate::document::{LayerKind, MaskShapeKind};
use crate::registry::{ChoiceOption, LayerKindSpec, OperationSpec, ParamKind, ParamSpec, TargetRule, Text, Unit};

fn t(zh: &str, en: &str) -> Text {
    Text::new(zh, en)
}

#[allow(clippy::too_many_arguments)]
fn number(
    name: &str,
    label: (&str, &str),
    desc: (&str, &str),
    unit: Unit,
    hard: (f64, f64),
    soft: (f64, f64),
    default: f64,
    step: f64,
) -> ParamSpec {
    ParamSpec {
        name: name.to_owned(),
        label: t(label.0, label.1),
        description: t(desc.0, desc.1),
        value: ParamKind::Number { unit, min: hard.0, max: hard.1, soft_min: soft.0, soft_max: soft.1, default, step },
    }
}

/// −100～100、默认 0 的强度滑块。
fn slider(name: &str, label: (&str, &str), desc: (&str, &str)) -> ParamSpec {
    number(name, label, desc, Unit::None, (-100.0, 100.0), (-100.0, 100.0), 0.0, 1.0)
}

/// 0～`max`、默认 0 的强度滑块。
fn amount(name: &str, label: (&str, &str), desc: (&str, &str), max: f64) -> ParamSpec {
    number(name, label, desc, Unit::None, (0.0, max), (0.0, max), 0.0, 1.0)
}

/// 液化类：−100～100，超过 ±50 提示（ARCH-20261216-01 第 9 节第 4 项：超过上限提示并允许继续）。
fn warp(name: &str, label: (&str, &str), desc: (&str, &str)) -> ParamSpec {
    number(name, label, desc, Unit::None, (-100.0, 100.0), (-50.0, 50.0), 0.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn op(
    op_type: &str,
    layer: LayerKind,
    order: u32,
    localizable: bool,
    target: TargetRule,
    name: (&str, &str),
    desc: (&str, &str),
    params: Vec<ParamSpec>,
) -> OperationSpec {
    OperationSpec {
        op_type: op_type.to_owned(),
        op_version: 1,
        layer_kinds: vec![layer],
        order,
        localizable,
        target,
        name: t(name.0, name.1),
        description: t(desc.0, desc.1),
        params,
        implemented: false,
    }
}

pub(crate) fn operations() -> Vec<OperationSpec> {
    use LayerKind::{Adjustment, Retouch};
    use TargetRule::{None as NoTarget, Optional, Required};

    let curve = |name: &str, label: (&str, &str), desc: (&str, &str)| ParamSpec {
        name: name.to_owned(),
        label: t(label.0, label.1),
        description: t(desc.0, desc.1),
        value: ParamKind::Curve { default: vec![[0.0, 0.0], [1.0, 1.0]], max_points: 16 },
    };

    // HSL 和黑白混合器共用的八种颜色
    let color_bands = [
        ("red", "红色", "red"),
        ("orange", "橙色", "orange"),
        ("yellow", "黄色", "yellow"),
        ("green", "绿色", "green"),
        ("aqua", "浅绿色", "aqua"),
        ("blue", "蓝色", "blue"),
        ("purple", "紫色", "purple"),
        ("magenta", "洋红", "magenta"),
    ];
    let mut hsl = Vec::new();
    for (prop, prop_zh, prop_en) in
        [("hue", "色相", "hue"), ("saturation", "饱和度", "saturation"), ("luminance", "明亮度", "luminance")]
    {
        for (color, zh, en) in color_bands {
            let cap = format!("{}{}", color[..1].to_uppercase(), &color[1..]);
            hsl.push(slider(
                &format!("{prop}{cap}"),
                (&format!("{zh}{prop_zh}"), &format!("{cap} {prop_en}")),
                (
                    &format!("只改变画面中{zh}一带颜色的{prop_zh}，0 不变"),
                    &format!("Shifts the {prop_en} of {en} tones only; 0 leaves them unchanged"),
                ),
            ));
        }
    }

    let mut black_white = vec![amount(
        "amount",
        ("强度", "Amount"),
        ("0 是原来的彩色，100 是完全黑白，中间是半彩色", "0 keeps the original colours, 100 is fully black and white"),
        100.0,
    )];
    for (color, zh, en) in color_bands {
        black_white.push(slider(
            color,
            (zh, &capitalize(en)),
            (
                &format!("转成黑白时{zh}一带的明暗，负值变暗，正值变亮；强度为 0 时不起作用"),
                &format!("How bright {en} tones become in black and white; has no effect while the amount is 0"),
            ),
        ));
    }

    let mut calibration = vec![slider(
        "shadowTint",
        ("阴影色调", "Shadow tint"),
        (
            "只调最暗处的偏色，负值偏绿，正值偏品红",
            "Tints the darkest areas only; negative is greener, positive more magenta",
        ),
    )];
    for (color, zh, en, zh_down, zh_up, en_down, en_up) in [
        ("red", "红", "red", "洋红", "黄", "magenta", "yellow"),
        ("green", "绿", "green", "黄", "青", "yellow", "cyan"),
        ("blue", "蓝", "blue", "青", "洋红", "cyan", "magenta"),
    ] {
        calibration.push(slider(
            &format!("{color}Hue"),
            (&format!("{zh}原色色相"), &format!("{} hue", capitalize(en))),
            (
                &format!("整张图里{zh}色成分的色相，负值偏{zh_down}，正值偏{zh_up}；灰色不变"),
                &format!("Hue of the {en} component everywhere; negative towards {en_down}, positive towards {en_up}; greys stay neutral"),
            ),
        ));
        calibration.push(slider(
            &format!("{color}Saturation"),
            (&format!("{zh}原色饱和度"), &format!("{} saturation", capitalize(en))),
            (
                &format!("整张图里{zh}色成分的浓淡；灰色不变"),
                &format!("Strength of the {en} component everywhere; greys stay neutral"),
            ),
        ));
    }

    let mut grading = Vec::new();
    for (range, zh, en) in [
        ("shadows", "阴影", "shadows"),
        ("midtones", "中间调", "midtones"),
        ("highlights", "高光", "highlights"),
        ("global", "全局", "global"),
    ] {
        grading.push(number(
            &format!("{range}Hue"),
            (&format!("{zh}色相"), &format!("{} hue", capitalize(en))),
            (&format!("给{zh}染上的颜色（色相角）"), &format!("Hue of the tint applied to the {en}")),
            Unit::Degrees,
            (0.0, 360.0),
            (0.0, 360.0),
            0.0,
            1.0,
        ));
        grading.push(amount(
            &format!("{range}Saturation"),
            (&format!("{zh}饱和度"), &format!("{} saturation", capitalize(en))),
            (&format!("给{zh}染色的浓度，0 不染色"), &format!("Strength of the {en} tint; 0 applies none")),
            100.0,
        ));
        grading.push(slider(
            &format!("{range}Luminance"),
            (&format!("{zh}明亮度"), &format!("{} luminance", capitalize(en))),
            (&format!("调亮或调暗{zh}，0 不变"), &format!("Brightens or darkens the {en}; 0 leaves them unchanged")),
        ));
    }
    grading.push(number(
        "blending",
        ("混合", "Blending"),
        ("阴影、中间调、高光三段颜色之间的过渡宽度", "How much the shadow, midtone and highlight tints overlap"),
        Unit::None,
        (0.0, 100.0),
        (0.0, 100.0),
        50.0,
        1.0,
    ));
    grading.push(slider(
        "balance",
        ("平衡", "Balance"),
        ("把阴影和高光的分界往暗或往亮移", "Moves the split between shadow and highlight tints"),
    ));

    vec![
        op(
            "adjust.whiteBalance",
            Adjustment,
            10,
            true,
            NoTarget,
            ("白平衡", "White balance"),
            (
                "相对于当前颜色调冷暖和绿品，0 不变。RAW 的绝对色温在冲洗设置里",
                "Warms/cools and shifts green-magenta relative to the current colours; 0 leaves them unchanged. RAW absolute temperature lives in the develop settings",
            ),
            vec![
                slider(
                    "temperature",
                    ("色温", "Temperature"),
                    ("负值偏冷（蓝），正值偏暖（黄）", "Negative is cooler (blue), positive warmer (yellow)"),
                ),
                number(
                    "tint",
                    ("色调", "Tint"),
                    ("负值偏绿，正值偏品红", "Negative is greener, positive more magenta"),
                    Unit::None,
                    (-150.0, 150.0),
                    (-150.0, 150.0),
                    0.0,
                    1.0,
                ),
            ],
        ),
        op(
            "adjust.calibration",
            Adjustment,
            15,
            true,
            NoTarget,
            ("原色校准", "Calibration"),
            (
                "调整红、绿、蓝三原色的位置，修正相机的整体偏色或做整体风格；灰色不变",
                "Shifts the red, green and blue primaries to correct a camera's colour or set an overall look; greys stay neutral",
            ),
            calibration,
        ),
        op(
            "adjust.tone",
            Adjustment,
            20,
            true,
            NoTarget,
            ("影调", "Tone"),
            ("整体亮度和明暗分布", "Overall brightness and tonal distribution"),
            vec![
                number(
                    "exposure",
                    ("曝光", "Exposure"),
                    (
                        "整体变亮或变暗，单位为档，+1 档亮一倍",
                        "Brightens or darkens the whole image in stops; +1 doubles the light",
                    ),
                    Unit::Ev,
                    (-10.0, 10.0),
                    (-5.0, 5.0),
                    0.0,
                    0.01,
                ),
                slider(
                    "contrast",
                    ("对比度", "Contrast"),
                    ("拉开或压缩明暗差别", "Increases or reduces the difference between light and dark"),
                ),
                slider(
                    "highlights",
                    ("高光", "Highlights"),
                    ("只调亮部，负值找回过亮的细节", "Adjusts bright areas only; negative recovers blown detail"),
                ),
                slider(
                    "shadows",
                    ("阴影", "Shadows"),
                    ("只调暗部，正值提亮暗处细节", "Adjusts dark areas only; positive opens up shadow detail"),
                ),
                slider("whites", ("白色色阶", "Whites"), ("调整最亮处的位置", "Sets the brightest point")),
                slider("blacks", ("黑色色阶", "Blacks"), ("调整最暗处的位置", "Sets the darkest point")),
            ],
        ),
        op(
            "adjust.curve",
            Adjustment,
            30,
            true,
            NoTarget,
            ("曲线", "Curves"),
            (
                "用控制点精细调整明暗和各通道，直线不变",
                "Fine tonal and per-channel control with points; a straight line leaves the image unchanged",
            ),
            vec![
                curve("rgb", ("RGB 曲线", "RGB curve"), ("同时作用于三个通道", "Applies to all three channels")),
                curve("red", ("红色通道", "Red channel"), ("只作用于红色通道", "Applies to the red channel only")),
                curve(
                    "green",
                    ("绿色通道", "Green channel"),
                    ("只作用于绿色通道", "Applies to the green channel only"),
                ),
                curve("blue", ("蓝色通道", "Blue channel"), ("只作用于蓝色通道", "Applies to the blue channel only")),
            ],
        ),
        op(
            "adjust.color",
            Adjustment,
            40,
            true,
            NoTarget,
            ("色彩", "Color"),
            ("整体颜色的浓淡", "Overall colour intensity"),
            vec![
                slider(
                    "vibrance",
                    ("自然饱和度", "Vibrance"),
                    (
                        "主要加强不鲜艳的颜色，对已经鲜艳的颜色和肤色影响小",
                        "Boosts muted colours most, leaving saturated colours and skin tones largely alone",
                    ),
                ),
                slider(
                    "saturation",
                    ("饱和度", "Saturation"),
                    (
                        "所有颜色一起变浓或变淡，−100 为黑白",
                        "Makes all colours stronger or weaker; −100 is black and white",
                    ),
                ),
            ],
        ),
        op(
            "adjust.hsl",
            Adjustment,
            50,
            true,
            NoTarget,
            ("HSL 颜色", "HSL color"),
            ("按颜色分别调整色相、饱和度和明亮度", "Adjusts hue, saturation and luminance per colour range"),
            hsl,
        ),
        op(
            "adjust.blackWhite",
            Adjustment,
            55,
            true,
            NoTarget,
            ("黑白", "Black & white"),
            (
                "转成黑白，并按原来的颜色分别调明暗；之后的颜色分级仍可以给黑白照片染色",
                "Converts to black and white with per-colour brightness; color grading afterwards can still tone the result",
            ),
            black_white,
        ),
        op(
            "adjust.colorGrading",
            Adjustment,
            60,
            true,
            NoTarget,
            ("颜色分级", "Color grading"),
            ("给阴影、中间调、高光分别染色", "Tints shadows, midtones and highlights separately"),
            grading,
        ),
        op(
            "adjust.detail",
            Adjustment,
            70,
            true,
            NoTarget,
            ("细节", "Detail"),
            ("锐化和降噪", "Sharpening and noise reduction"),
            vec![
                amount(
                    "sharpenAmount",
                    ("锐化数量", "Sharpening amount"),
                    ("锐化的强度，0 不锐化", "Strength of sharpening; 0 applies none"),
                    150.0,
                ),
                number(
                    "sharpenRadius",
                    ("锐化半径", "Sharpening radius"),
                    ("锐化作用的细节大小（原图像素）", "Size of the details being sharpened, in source pixels"),
                    Unit::Pixels,
                    (0.5, 3.0),
                    (0.5, 3.0),
                    1.0,
                    0.1,
                ),
                number(
                    "sharpenDetail",
                    ("锐化细节", "Sharpening detail"),
                    ("越高越强调细小纹理", "Higher values emphasise finer texture"),
                    Unit::None,
                    (0.0, 100.0),
                    (0.0, 100.0),
                    25.0,
                    1.0,
                ),
                amount(
                    "sharpenMasking",
                    ("锐化蒙版", "Sharpening masking"),
                    ("越高越只锐化边缘、不锐化平坦区域", "Higher values restrict sharpening to edges"),
                    100.0,
                ),
                amount(
                    "noiseReduction",
                    ("明亮度降噪", "Luminance noise reduction"),
                    ("去掉明暗颗粒，0 不降噪", "Removes luminance grain; 0 applies none"),
                    100.0,
                ),
                amount(
                    "colorNoiseReduction",
                    ("颜色降噪", "Color noise reduction"),
                    ("去掉彩色斑点，0 不降噪", "Removes colour speckles; 0 applies none"),
                    100.0,
                ),
            ],
        ),
        op(
            "adjust.skinSmooth",
            Adjustment,
            80,
            true,
            NoTarget,
            ("磨皮", "Skin smoothing"),
            (
                "让皮肤更平滑，同时保留纹理；一般放在只选中皮肤的蒙版图层里",
                "Smooths skin while keeping texture; usually placed in a layer masked to skin",
            ),
            vec![
                number(
                    "amount",
                    ("磨皮强度", "Amount"),
                    (
                        "平滑的程度，0 不处理；超过 70 容易显得假",
                        "How much to smooth; 0 applies none; above 70 tends to look artificial",
                    ),
                    Unit::None,
                    (0.0, 100.0),
                    (0.0, 70.0),
                    0.0,
                    1.0,
                ),
                number(
                    "texture",
                    ("保留纹理", "Texture"),
                    ("越高越多地保留毛孔等细节", "Higher values keep more pores and fine texture"),
                    Unit::None,
                    (0.0, 100.0),
                    (0.0, 100.0),
                    50.0,
                    1.0,
                ),
            ],
        ),
        op(
            "adjust.grain",
            Adjustment,
            90,
            true,
            NoTarget,
            ("颗粒", "Grain"),
            (
                "加胶片一样的颗粒。同一张照片、同样的参数，每次出来的颗粒都一样",
                "Adds film-like grain; the same photo and settings always give the same grain",
            ),
            vec![
                amount(
                    "amount",
                    ("数量", "Amount"),
                    ("颗粒的明显程度，0 没有颗粒", "How visible the grain is; 0 adds none"),
                    100.0,
                ),
                number(
                    "size",
                    ("大小", "Size"),
                    ("颗粒的粗细，按原图像素计", "Size of the grain, measured in source pixels"),
                    Unit::None,
                    (0.0, 100.0),
                    (0.0, 100.0),
                    25.0,
                    1.0,
                ),
                number(
                    "roughness",
                    ("粗糙度", "Roughness"),
                    ("越高颗粒越不均匀", "Higher values make the grain more irregular"),
                    Unit::None,
                    (0.0, 100.0),
                    (0.0, 100.0),
                    50.0,
                    1.0,
                ),
            ],
        ),
        op(
            "retouch.heal",
            Retouch,
            10,
            false,
            Required,
            ("修复画笔", "Healing brush"),
            (
                "去掉斑点、杂点：目标里的每个点各修一处，点可以单独开关。没有点时不改变画面",
                "Removes blemishes and specks: each point in the target is healed; points can be toggled individually. No points means no change",
            ),
            vec![ParamSpec {
                name: "mode".to_owned(),
                label: t("方式", "Mode"),
                description: t(
                    "heal 修复（融合周围的颜色），clone 仿制（照搬取样处）",
                    "heal blends with the surroundings; clone copies the sampled area",
                ),
                value: ParamKind::Choice {
                    options: vec![
                        ChoiceOption::new("heal", "修复", "Heal"),
                        ChoiceOption::new("clone", "仿制", "Clone"),
                    ],
                    default: "heal".to_owned(),
                },
            }],
        ),
        op(
            "warp.face",
            Retouch,
            20,
            false,
            Required,
            ("瘦脸", "Face reshaping"),
            (
                "按脸部关键点参数化液化；负值收窄，正值放宽，0 不变。左右指画面的左右。超过 ±50 会提示",
                "Parametric liquify driven by face landmarks; negative narrows, positive widens, 0 leaves unchanged. Left/right are as seen in the image. Values beyond ±50 raise a warning",
            ),
            vec![
                warp(
                    "jawLeft",
                    ("下颌（画面左）", "Jaw (image left)"),
                    ("收窄或放宽画面左侧的下颌", "Narrows or widens the jaw on the image's left"),
                ),
                warp(
                    "jawRight",
                    ("下颌（画面右）", "Jaw (image right)"),
                    ("收窄或放宽画面右侧的下颌", "Narrows or widens the jaw on the image's right"),
                ),
                warp(
                    "cheekLeft",
                    ("脸颊（画面左）", "Cheek (image left)"),
                    ("收窄或放宽画面左侧的脸颊", "Narrows or widens the cheek on the image's left"),
                ),
                warp(
                    "cheekRight",
                    ("脸颊（画面右）", "Cheek (image right)"),
                    ("收窄或放宽画面右侧的脸颊", "Narrows or widens the cheek on the image's right"),
                ),
                warp("chin", ("下巴", "Chin"), ("缩短或拉长下巴", "Shortens or lengthens the chin")),
                warp("overall", ("整体", "Overall"), ("整张脸一起收窄或放宽", "Narrows or widens the whole face")),
            ],
        ),
        op(
            "warp.body",
            Retouch,
            30,
            false,
            Required,
            ("瘦身", "Body reshaping"),
            (
                "按人体轮廓参数化液化，只在轮廓附近变形；负值收窄，0 不变。超过 ±50 会提示",
                "Parametric liquify along the body outline, deforming only near it; negative slims, 0 leaves unchanged. Values beyond ±50 raise a warning",
            ),
            vec![
                warp("waist", ("腰部", "Waist"), ("收窄或放宽腰部", "Slims or widens the waist")),
                warp("arms", ("手臂", "Arms"), ("收窄或放宽手臂", "Slims or widens the arms")),
                warp("legs", ("腿部", "Legs"), ("收窄或放宽腿部", "Slims or widens the legs")),
                warp("overall", ("整体", "Overall"), ("整个身形一起收窄或放宽", "Slims or widens the whole figure")),
                ParamSpec {
                    name: "protectBackground".to_owned(),
                    label: t("保护背景直线", "Protect background lines"),
                    description: t(
                        "限制人物边缘附近背景里直线和规则纹理的弯曲",
                        "Limits bending of straight lines and regular patterns in the background near the figure",
                    ),
                    value: ParamKind::Bool { default: true },
                },
            ],
        ),
        op(
            "warp.brush",
            Retouch,
            40,
            false,
            Optional,
            ("手动液化", "Manual liquify"),
            (
                "用画笔推拉画面，笔画存成资产；没有笔画时不改变画面",
                "Push and pull the image with a brush; strokes are stored as an asset. No strokes means no change",
            ),
            vec![ParamSpec {
                name: "strokes".to_owned(),
                label: t("笔画", "Strokes"),
                description: t(
                    "液化笔画数据（JSON 资产），未设置表示没有笔画",
                    "Liquify stroke data (JSON asset); unset means no strokes",
                ),
                value: ParamKind::Asset { media_types: vec!["application/json".to_owned()] },
            }],
        ),
    ]
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

pub(crate) fn layer_kinds() -> Vec<LayerKindSpec> {
    vec![
        LayerKindSpec {
            kind: LayerKind::Adjustment,
            name: t("调整图层", "Adjustment layer"),
            description: t(
                "一组调整，可加蒙版只作用于局部。最底下的基础调整图层不能删除和移动",
                "A set of adjustments, optionally masked to a local area. The bottom base adjustment layer cannot be removed or moved",
            ),
            properties: Vec::new(),
        },
        LayerKindSpec {
            kind: LayerKind::Retouch,
            name: t("修复图层", "Retouch layer"),
            description: t("修复画笔和液化", "Healing and liquify"),
            properties: Vec::new(),
        },
        LayerKindSpec {
            kind: LayerKind::Pixel,
            name: t("像素图层", "Pixel layer"),
            description: t(
                "引用一份图像资产（生成的内容或导入的图片），带位置、缩放、旋转",
                "References an image asset (generated content or an imported picture) with position, scale and rotation",
            ),
            properties: vec![
                ParamSpec {
                    name: "center".to_owned(),
                    label: t("位置", "Position"),
                    description: t("图像中心在原图坐标里的位置", "Centre of the image in source coordinates"),
                    value: ParamKind::Point { default: [0.5, 0.5] },
                },
                number(
                    "scale",
                    ("缩放", "Scale"),
                    ("1 表示图像的长边等于原图的长边", "1 means the image's long edge equals the source's long edge"),
                    Unit::None,
                    (0.01, 100.0),
                    (0.01, 100.0),
                    1.0,
                    0.01,
                ),
                number(
                    "rotation",
                    ("旋转", "Rotation"),
                    ("顺时针为正", "Clockwise is positive"),
                    Unit::Degrees,
                    (-180.0, 180.0),
                    (-180.0, 180.0),
                    0.0,
                    0.1,
                ),
            ],
        },
    ]
}

pub(crate) fn layer_properties() -> Vec<ParamSpec> {
    vec![
        number(
            "opacity",
            ("不透明度", "Opacity"),
            ("图层效果的强度，0 等于没有这一层", "Strength of the layer; 0 is the same as no layer"),
            Unit::None,
            (0.0, 1.0),
            (0.0, 1.0),
            1.0,
            0.01,
        ),
        ParamSpec {
            name: "blendMode".to_owned(),
            label: t("混合模式", "Blend mode"),
            description: t("图层结果与下方结果的合成方式", "How the layer's result combines with the result below it"),
            value: ParamKind::Choice {
                options: vec![
                    ChoiceOption::new("normal", "正常", "Normal"),
                    ChoiceOption::new("multiply", "正片叠底", "Multiply"),
                    ChoiceOption::new("screen", "滤色", "Screen"),
                    ChoiceOption::new("overlay", "叠加", "Overlay"),
                    ChoiceOption::new("softLight", "柔光", "Soft light"),
                    ChoiceOption::new("darken", "变暗", "Darken"),
                    ChoiceOption::new("lighten", "变亮", "Lighten"),
                    ChoiceOption::new("color", "颜色", "Color"),
                    ChoiceOption::new("luminosity", "明度", "Luminosity"),
                ],
                default: "normal".to_owned(),
            },
        },
    ]
}

pub(crate) fn mask_shapes() -> Vec<ChoiceOption> {
    let labels = [
        ("画笔", "Brush"),
        ("线性渐变", "Linear gradient"),
        ("径向渐变", "Radial gradient"),
        ("亮度范围", "Luminance range"),
        ("颜色范围", "Color range"),
        ("位图", "Bitmap"),
    ];
    MaskShapeKind::KNOWN.iter().zip(labels).map(|(kind, (zh, en))| ChoiceOption::new(kind, zh, en)).collect()
}
