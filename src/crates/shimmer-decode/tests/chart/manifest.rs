//! 本机色卡目录的清单（`SHIMMER_CHART_DIR/manifest.json`）。清单和它列出的文件都只在本机，不进仓库。
//!
//! ```json
//! {
//!   "reference": { "file": "<标准色值，每行：色块名, L, a, b；标准顺序>", "sha256": "…",
//!                  "white_xyz": [0.9642, 1.0, 0.8249] },
//!   "coordinates": { "format": "nus_mask", "scale": 2.0, "offset": [0.0, 0.0],
//!                    "order": [<数据集第 k 块对应的标准编号 1～24>, …] },
//!   "camera_rgb_black": 128,
//!   "photos": [ { "file": "raw/X.ARW", "sha256": "…", "mask": "…_mask.txt", "mask_sha256": "…",
//!                 "camera_rgb": "…_color.txt", "camera_rgb_sha256": "…" } ]
//! }
//! ```
//!
//! `nus_mask` 格式（NUS 8 相机数据集）：第 1 行是整块色卡在数据集缩小图上的框 x, y, 宽, 高；
//! 之后每两行一个色块：四个角的 x（相对框的左上角）、四个角的 y。换算到解码结果的像素坐标：
//! (框 + 相对坐标) × scale + offset。坐标是按 EXIF 方向转正后的图给的（竖拍的照片已转成竖图；
//! 2026-12-18 用方向值 6 的两张照片核对过），与解码结果的方向一致，不再旋转。`camera_rgb` 是数据集自己量的每块相机原始 RGB（与色块同序，未减黑电平），
//! 只用来核对坐标换算。

use std::path::{Path, PathBuf};

use super::common::sha256_hex;
use super::measure::{PATCHES, Quad, Reference};

pub struct Photo {
    pub id: String,
    pub path: PathBuf,
    pub sha256: String,
    /// 标准顺序的 24 个色块（解码结果的像素坐标）
    pub quads: [Quad; PATCHES],
    /// 整块色卡的框（解码结果的像素坐标）：x, y, 宽, 高
    pub chart: [f64; 4],
    /// 数据集量的相机原始 RGB（已减黑电平，标准顺序）
    pub camera_rgb: [[f64; 3]; PATCHES],
}

pub struct Manifest {
    pub reference: Reference,
    pub reference_sha256: String,
    pub photos: Vec<Photo>,
}

fn rows(text: &str, what: &str) -> Result<Vec<Vec<f64>>, String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .enumerate()
        .map(|(i, l)| {
            l.split(',')
                .map(|v| v.trim().parse::<f64>().map_err(|_| format!("{what} 第 {} 行不是数字", i + 1)))
                .collect()
        })
        .collect()
}

/// 读文件并核对校验值；不符时报错（不能悄悄跳过）
pub fn read_checked(dir: &Path, file: &str, sha256: &str) -> Result<Vec<u8>, String> {
    let path = dir.join(file);
    let data = std::fs::read(&path).map_err(|e| format!("读不了 {file}：{e}"))?;
    let got = sha256_hex(&data);
    if !got.eq_ignore_ascii_case(sha256) {
        return Err(format!("{file} 的校验值不符：清单 {sha256}，实际 {got}"));
    }
    Ok(data)
}

/// 解析 nus_mask：返回整块色卡框和数据集顺序的 24 个四边形（都还在数据集的坐标里）
pub fn parse_nus_mask(text: &str) -> Result<([f64; 4], Vec<Quad>), String> {
    let r = rows(text, "色块坐标")?;
    if r.len() != 1 + 2 * PATCHES || r.iter().any(|row| row.len() != 4) {
        return Err(format!("色块坐标应有 {} 行、每行 4 个数", 1 + 2 * PATCHES));
    }
    let bb = [r[0][0], r[0][1], r[0][2], r[0][3]];
    let quads = (0..PATCHES)
        .map(|p| {
            let (xs, ys) = (&r[1 + 2 * p], &r[2 + 2 * p]);
            [0, 1, 2, 3].map(|k| [bb[0] + xs[k], bb[1] + ys[k]])
        })
        .collect();
    Ok((bb, quads))
}

fn str_field<'a>(v: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    v[key].as_str().ok_or_else(|| format!("清单缺少字段 {key}"))
}

fn num_array<const N: usize>(v: &serde_json::Value, key: &str) -> Result<[f64; N], String> {
    let a = v[key].as_array().filter(|a| a.len() == N).ok_or_else(|| format!("清单字段 {key} 应是 {N} 个数"))?;
    let mut out = [0.0; N];
    for (o, x) in out.iter_mut().zip(a) {
        *o = x.as_f64().ok_or_else(|| format!("清单字段 {key} 不是数字"))?;
    }
    Ok(out)
}

pub fn load(dir: &Path) -> Result<Manifest, String> {
    let text = std::fs::read(dir.join("manifest.json")).map_err(|e| format!("读不了色卡清单：{e}"))?;
    let json: serde_json::Value = serde_json::from_slice(&text).map_err(|e| format!("色卡清单不是 JSON：{e}"))?;
    let r = &json["reference"];
    let reference_sha256 = str_field(r, "sha256")?.to_string();
    let data = read_checked(dir, str_field(r, "file")?, &reference_sha256)?;
    let reference = Reference::parse(&String::from_utf8_lossy(&data), num_array::<3>(r, "white_xyz")?)?;

    let c = &json["coordinates"];
    if str_field(c, "format")? != "nus_mask" {
        return Err("只认得 nus_mask 格式的色块坐标".into());
    }
    let scale = c["scale"].as_f64().ok_or("清单缺少 coordinates.scale")?;
    let offset = num_array::<2>(c, "offset")?;
    let order: Vec<usize> = c["order"]
        .as_array()
        .ok_or("清单缺少 coordinates.order")?
        .iter()
        .map(|v| v.as_u64().map(|n| n as usize).filter(|n| (1..=PATCHES).contains(n)).ok_or("order 应是 1～24"))
        .collect::<Result<_, _>>()?;
    let mut seen = order.clone();
    seen.sort_unstable();
    if seen != (1..=PATCHES).collect::<Vec<_>>() {
        return Err("order 应是 1～24 的一个排列".into());
    }
    let black = json["camera_rgb_black"].as_f64().ok_or("清单缺少 camera_rgb_black")?;
    let map = |p: [f64; 2]| [p[0] * scale + offset[0], p[1] * scale + offset[1]];

    let mut photos = Vec::new();
    for p in json["photos"].as_array().ok_or("清单缺少 photos")? {
        let file = str_field(p, "file")?;
        let id = Path::new(file).file_stem().and_then(|s| s.to_str()).unwrap_or(file).to_string();
        let mask = read_checked(dir, str_field(p, "mask")?, str_field(p, "mask_sha256")?)?;
        let (bb, dataset_quads) = parse_nus_mask(&String::from_utf8_lossy(&mask))?;
        let rgb = read_checked(dir, str_field(p, "camera_rgb")?, str_field(p, "camera_rgb_sha256")?)?;
        let rgb = rows(&String::from_utf8_lossy(&rgb), "相机 RGB")?;
        if rgb.len() != PATCHES || rgb.iter().any(|r| r.len() != 3) {
            return Err(format!("{id} 的相机 RGB 应是 24 行、每行 3 个数"));
        }
        let mut quads = [[[0.0; 2]; 4]; PATCHES];
        let mut camera_rgb = [[0.0; 3]; PATCHES];
        for (k, &std_no) in order.iter().enumerate() {
            quads[std_no - 1] = dataset_quads[k].map(map);
            camera_rgb[std_no - 1] = [rgb[k][0] - black, rgb[k][1] - black, rgb[k][2] - black];
        }
        let o = map([bb[0], bb[1]]);
        photos.push(Photo {
            id,
            path: dir.join(file),
            sha256: str_field(p, "sha256")?.to_string(),
            quads,
            chart: [o[0], o[1], bb[2] * scale, bb[3] * scale],
            camera_rgb,
        });
    }
    Ok(Manifest { reference, reference_sha256, photos })
}
