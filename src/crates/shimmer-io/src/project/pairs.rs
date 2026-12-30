//! 同时拍出的 RAW 和 JPEG 配成一对（`IO-20261216-01` 第五段）。
//!
//! 两张照片各有自己的编号、指纹和修改，互相记下对方的路径（项目描述里的 `companion`）；界面把一对显示成一格。
//! 星级和旗标两张共用（[`Project::set_rating`](super::Project::set_rating) 同时写两张）。
//!
//! 配对规则：在同一个文件夹里，文件名（不含扩展名）**完全相同**（分大小写），而且这个名字的照片**恰好两张**：
//! 一张 RAW、一张 JPEG。三张以上同名、大小写不同、另一张是 PNG 或 TIFF 的都不配。
//! 这次列目录没列到的不算：RAW 被移走后，剩下的 JPEG 单独显示。
use super::{Shared, State, path_key};
use crate::scan::{EntryKind, classify_name};
use serde::Serialize;
use shimmer_contract::project::{PhotoFlag, ProjectFile};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

/// 一张照片的配对变了（配上、或拆开），连同共用的标记。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairChange {
    pub photo_id: String,
    /// 拆开了为 null
    pub companion_id: Option<String>,
    pub rating: u8,
    pub flag: PhotoFlag,
}

#[derive(Clone, Copy, PartialEq)]
enum Half {
    Raw,
    Jpeg,
    /// 别的照片格式：不配对，但占着这个名字
    Other,
}

fn half_of(path: &Path) -> Option<Half> {
    let name = path.file_name()?.to_string_lossy();
    match classify_name(&name, false)? {
        EntryKind::Photo { raw: true } => Some(Half::Raw),
        EntryKind::Photo { raw: false } => {
            let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
            Some(if matches!(ext.as_str(), "jpg" | "jpeg") { Half::Jpeg } else { Half::Other })
        }
        _ => None,
    }
}

/// 一次扫描里列到的照片，按文件夹和名字（不含扩展名）归成的组。
#[derive(Default)]
pub(super) struct Groups(HashMap<String, Vec<(Half, String)>>);

impl Groups {
    /// 记下列到的一张，返回它在哪一组。
    pub(super) fn add(&mut self, path: &Path, id: &str) -> Option<String> {
        let half = half_of(path)?;
        // 文件夹按平台的规则比，名字分大小写
        let stem =
            format!("{}/{}", path.parent().map(path_key).unwrap_or_default(), path.file_stem()?.to_string_lossy());
        let group = self.0.entry(stem.clone()).or_default();
        if !group.iter().any(|(_, x)| x == id) {
            group.push((half, id.to_owned()));
        }
        Some(stem)
    }

    /// 列了一批之后：这批碰到的名字里，凑成一对的配上，第三张出现的拆开。只有一张的先不动（另一张可能在下一批）。
    pub(super) fn settle(&self, sh: &Shared, st: &mut State, stems: &HashSet<String>) -> Vec<PairChange> {
        let mut out = Vec::new();
        for stem in stems {
            let Some(group) = self.0.get(stem) else { continue };
            match pair_in(group) {
                Some((raw, jpeg)) => join(sh, st, raw, jpeg, &mut out),
                None if group.len() > 1 => {
                    for (_, id) in group {
                        split(sh, st, id, &mut out);
                    }
                }
                None => {}
            }
        }
        out
    }

    /// 列完之后：只列到一张的，原来的配对拆开（另一张不在了）。
    pub(super) fn finish(&self, sh: &Shared, st: &mut State) -> Vec<PairChange> {
        let mut out = Vec::new();
        for group in self.0.values() {
            if let [(_, id)] = group.as_slice() {
                split(sh, st, id, &mut out);
            }
        }
        out
    }
}

fn pair_in(group: &[(Half, String)]) -> Option<(&str, &str)> {
    match group {
        [(Half::Raw, r), (Half::Jpeg, j)] | [(Half::Jpeg, j), (Half::Raw, r)] => Some((r, j)),
        _ => None,
    }
}

impl State {
    /// 和它配对的另一张的编号。两张都在项目里、互相记着对方才算。
    pub(crate) fn companion_id(&self, id: &str) -> Option<&str> {
        let me = self.photo(id)?;
        let other = self.photo(self.paths.get(&path_key(Path::new(me.companion.as_deref()?)))?)?;
        let back = other.companion.as_deref()?;
        (other.id != id && path_key(Path::new(back)) == path_key(Path::new(&me.path))).then_some(&*other.id)
    }

    /// 这张照片，和它配对的另一张（有的话）：星级、旗标两张一起写。
    pub(super) fn both(&self, id: &str) -> impl Iterator<Item = String> + use<> {
        [Some(id.to_owned()), self.companion_id(id).map(str::to_owned)].into_iter().flatten()
    }

    fn change(&self, id: &str) -> Option<PairChange> {
        let p = self.photo(id)?;
        Some(PairChange {
            photo_id: id.to_owned(),
            companion_id: self.companion_id(id).map(str::to_owned),
            rating: p.rating,
            flag: p.flag.clone(),
        })
    }
}

/// 界面上显示成几张：一对算一张。
pub fn shown_count(file: &ProjectFile) -> usize {
    file.photos.len() - file.photos.iter().filter(|p| p.companion.is_some()).count() / 2
}

fn join(sh: &Shared, st: &mut State, raw: &str, jpeg: &str, out: &mut Vec<PairChange>) {
    if st.companion_id(raw) == Some(jpeg) {
        return;
    }
    let (Some(r), Some(j)) = (st.photo(raw).cloned(), st.photo(jpeg).cloned()) else { return };
    // 以前是两张各标各的：星级取高的，旗标以 RAW 为准，RAW 没标过时用 JPEG 的
    let rating = r.rating.max(j.rating);
    let flag = if r.flag == PhotoFlag::None { j.flag } else { r.flag };
    for (id, other) in [(raw, j.path), (jpeg, r.path)] {
        if let Some(p) = st.photo_mut(id) {
            p.companion = Some(other);
            p.rating = rating;
            p.flag = flag.clone();
        }
    }
    sh.mark_project(st);
    out.extend([raw, jpeg].iter().filter_map(|id| st.change(id)));
}

fn split(sh: &Shared, st: &mut State, id: &str, out: &mut Vec<PairChange>) {
    let other = st.companion_id(id).map(str::to_owned);
    for id in [Some(id.to_owned()), other].into_iter().flatten() {
        let Some(p) = st.photo_mut(&id).filter(|p| p.companion.is_some()) else { continue };
        p.companion = None;
        sh.mark_project(st);
        out.extend(st.change(&id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 哪些配成一对() {
        let pair = |names: &[&str]| {
            let mut g = Groups::default();
            for (i, n) in names.iter().enumerate() {
                g.add(&Path::new("照片").join(n), &i.to_string());
            }
            let mut found: Vec<(String, String)> =
                g.0.values().filter_map(|v| pair_in(v)).map(|(r, j)| (r.to_owned(), j.to_owned())).collect();
            found.sort();
            found
        };
        let one = |r: &str, j: &str| vec![(r.to_owned(), j.to_owned())];
        assert_eq!(pair(&["IMG_1.ARW", "IMG_1.JPG"]), one("0", "1"));
        assert_eq!(pair(&["IMG_1.jpeg", "IMG_1.CR3"]), one("1", "0"));
        assert!(pair(&["IMG_1.ARW", "img_1.jpg"]).is_empty(), "大小写不同");
        assert!(pair(&["IMG_1.ARW", "img_1.arw"]).is_empty());
        assert!(pair(&["IMG_1.ARW"]).is_empty() && pair(&["IMG_1.JPG"]).is_empty());
        assert!(pair(&["IMG_1.ARW", "IMG_1.JPG", "IMG_1.DNG"]).is_empty(), "三张同名");
        assert!(pair(&["IMG_1.ARW", "IMG_1.JPG", "IMG_1.png"]).is_empty(), "三张同名");
        assert!(pair(&["IMG_1.ARW", "IMG_1.png"]).is_empty(), "PNG 不是相机同时拍的");
        assert_eq!(pair(&["IMG_1.ARW", "IMG_1.JPG", "IMG_1.MP4"]), one("0", "1"), "视频不算");
        assert!(pair(&["IMG_1.ARW", "IMG_1 (1).JPG"]).is_empty());
    }
}
