//! 内核内部的编辑文档：图层、调整、蒙版。
//!
//! 这是第一段（契约类型到位之前）的临时结构，字段按 `CORE-20261216-01` 2.4 第 5～7 条：
//! 图层有编号、是否启用、不透明度、混合模式、可选蒙版和内容；最底层是基础调整。
//! 第二段改为直接读契约的编辑文档，这里只留"契约文档 → 内核"的转换。

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::adjust::{Adjustments, ColorAdjust, Tone, WhiteBalance};
use crate::blend::BlendMode;
use crate::mask::{Mask, MaskShape};
use crate::source::Plane;

#[derive(Clone, Debug, PartialEq)]
pub enum LayerContent {
    /// 调整图层
    Adjust(Adjustments),
    /// 像素图层：一张工作空间的 RGBA 图，铺满整张照片（按归一化坐标取样）；透明度通道参与合成
    Pixels(Arc<Plane>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub id: u64,
    pub enabled: bool,
    /// 0～1
    pub opacity: f32,
    pub blend: BlendMode,
    pub mask: Option<Arc<Mask>>,
    pub content: LayerContent,
}

impl Layer {
    pub fn adjust(id: u64, adjustments: Adjustments) -> Self {
        Self {
            id,
            enabled: true,
            opacity: 1.0,
            blend: BlendMode::Normal,
            mask: None,
            content: LayerContent::Adjust(adjustments),
        }
    }
}

/// 编辑文档：图层从下到上。`layers[0]` 是基础调整（RAW 上白平衡为绝对色温）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditDoc {
    pub layers: Vec<Layer>,
}

impl EditDoc {
    /// 只有一个基础调整图层的文档
    pub fn with_base(adjustments: Adjustments) -> Self {
        Self { layers: vec![Layer::adjust(0, adjustments)] }
    }
}

fn f(h: &mut impl Hasher, v: f32) {
    v.to_bits().hash(h);
}

fn hash_adjust(a: &Adjustments, h: &mut impl Hasher) {
    if let Some(Tone { exposure, contrast, highlights, shadows, whites, blacks }) = a.tone {
        1u8.hash(h);
        for v in [exposure, contrast, highlights, shadows, whites, blacks] {
            f(h, v);
        }
    }
    if let Some(WhiteBalance { temperature, tint }) = a.white_balance {
        2u8.hash(h);
        f(h, temperature);
        f(h, tint);
    }
    if let Some(ColorAdjust { saturation, vibrance }) = a.color {
        3u8.hash(h);
        f(h, saturation);
        f(h, vibrance);
    }
}

/// 图层内容的指纹，图层结果缓存用。大数据（位图、像素）按对象身份算，不读内容：
/// 同一个 `Arc` 视为同一份数据（资产不可变，换内容一定换对象）。
pub(crate) fn hash_layer(l: &Layer, h: &mut impl Hasher) {
    l.id.hash(h);
    l.enabled.hash(h);
    f(h, l.opacity);
    l.blend.hash(h);
    match &l.mask {
        None => 0u8.hash(h),
        Some(m) => {
            1u8.hash(h);
            m.invert.hash(h);
            for p in &m.parts {
                let MaskShape::Bitmap(b) = &p.shape;
                (Arc::as_ptr(b) as usize).hash(h);
                (p.op as u8).hash(h);
                p.invert.hash(h);
                f(h, p.feather);
            }
        }
    }
    match &l.content {
        LayerContent::Adjust(a) => {
            0u8.hash(h);
            hash_adjust(a, h);
        }
        LayerContent::Pixels(p) => {
            1u8.hash(h);
            (Arc::as_ptr(p) as usize).hash(h);
        }
    }
}
