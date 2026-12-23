//! 文件名：模板展开、去掉系统不允许的写法、同名时的序号。
use shimmer_io::{DirItem, ExportDir, ExportPath};
use std::collections::HashSet;

/// 默认模板：就用原文件名。
pub const DEFAULT_TEMPLATE: &str = "{name}";
/// 文件名主干的上限（UTF-8 字节）。各系统单段上限是 255（Windows 按 UTF-16 数、macOS 按 UTF-8 数），
/// 留出序号和扩展名的位置
const MAX_STEM_BYTES: usize = 230;
/// 序号最多加到这么大
const MAX_SUFFIX: u32 = 1_000_000;

/// 模板里能用的东西。
#[derive(Clone, Copy, Debug)]
pub struct NameParts<'a> {
    /// 原文件名，不含扩展名
    pub original: &'a str,
    /// 在这一批里是第几张，从 1 开始
    pub index: u32,
    /// 日期，`YYYYMMDD`
    pub date: &'a str,
}

/// 展开模板：`{name}` 原名、`{seq}` 序号（至少三位）、`{date}` 日期。不认识的花括号原样留下。
/// 结果一定是能用的文件名主干。
pub fn expand(template: &str, parts: NameParts<'_>) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let known = [
            ("{name}", parts.original.to_owned()),
            ("{seq}", format!("{:03}", parts.index)),
            ("{date}", parts.date.to_owned()),
        ];
        match known.into_iter().find(|(k, _)| rest.starts_with(k)) {
            Some((k, v)) => {
                out.push_str(&v);
                rest = &rest[k.len()..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    sanitize(&out)
}

/// 去掉 Windows 或 macOS 不允许的写法。两个平台用同一套规则，导出到共享目录时别的系统也打得开。
pub fn sanitize(stem: &str) -> String {
    let mut s: String =
        stem.chars()
            .map(|c| {
                if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                    '_'
                } else {
                    c
                }
            })
            .collect();
    let mut end = s.len().min(MAX_STEM_BYTES);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    // Windows 会悄悄去掉末尾的点和空格；开头的空格容易看漏
    let mut s = s.trim_start().trim_end_matches(['.', ' ']).to_owned();
    if s.is_empty() {
        s = "_".into();
    }
    // Windows 的保留设备名，带扩展名也不行
    let head = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered = |p: &str| {
        head.strip_prefix(p)
            .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
    };
    if matches!(head.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        s.insert(0, '_');
    }
    s
}

/// 依次给出候选的正式名字：原名、原名-1、原名-2……
pub struct Candidates {
    dir: ExportDir,
    stem: String,
    ext: &'static str,
    /// 文件夹里已有的名字（小写），第一次撞名之后才去列
    taken: Option<HashSet<String>>,
    next: u32,
}

impl Candidates {
    pub fn new(dir: &ExportDir, stem: &str, ext: &'static str) -> Self {
        Self { dir: dir.clone(), stem: stem.to_owned(), ext, taken: None, next: 0 }
    }

    fn file_name(&self, n: u32) -> String {
        if n == 0 { format!("{}.{}", self.stem, self.ext) } else { format!("{}-{n}.{}", self.stem, self.ext) }
    }

    /// 下一个候选。`list` 列出文件夹里现有的东西，只在第一次撞名后调用一次：序号已经排到几千时，
    /// 不用一个一个去碰。列不出来就一个一个试；列出来的只用来跳过，最终仍以"不存在才成功"为准。
    pub fn next(&mut self, list: impl FnOnce() -> Option<Vec<DirItem>>) -> Option<ExportPath> {
        if self.next == 1 && self.taken.is_none() {
            let items = list().unwrap_or_default();
            self.taken = Some(items.iter().map(|e| e.name.to_string_lossy().to_lowercase()).collect());
        }
        while self.next <= MAX_SUFFIX {
            let name = self.file_name(self.next);
            self.next += 1;
            if self.taken.as_ref().is_some_and(|t| t.contains(&name.to_lowercase())) {
                continue;
            }
            return self.dir.file(name).ok();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(t: &str) -> String {
        expand(t, NameParts { original: "IMG_0001", index: 7, date: "20261216" })
    }

    #[test]
    fn 模板展开() {
        assert_eq!(ex("{name}"), "IMG_0001");
        assert_eq!(ex("{name}-成片"), "IMG_0001-成片");
        assert_eq!(ex("{date}_{seq}"), "20261216_007");
        assert_eq!(ex("{name}{name"), "IMG_0001{name");
        assert_eq!(ex("{什么}{seq}"), "{什么}007");
        assert_eq!(ex(""), "_");
        let big = expand("{seq}", NameParts { original: "", index: 12_345, date: "" });
        assert_eq!(big, "12345");
        // 原名里带花括号时不会再被展开一次
        assert_eq!(expand("{name}", NameParts { original: "{seq}", index: 1, date: "" }), "{seq}");
    }

    #[test]
    fn 不允许的写法都换掉() {
        assert_eq!(sanitize(r#"a<b>c:d"e/f\g|h?i*j"#), "a_b_c_d_e_f_g_h_i_j");
        assert_eq!(sanitize("a\u{0}\n\u{7f}"), "a___");
        assert_eq!(sanitize("  a. . "), "a");
        assert_eq!(sanitize("..."), "_");
        assert_eq!(sanitize("../../x"), ".._.._x");
        for (a, b) in
            [("con", "_con"), ("COM1.x", "_COM1.x"), ("LPT9", "_LPT9"), ("COM10", "COM10"), ("console", "console")]
        {
            assert_eq!(sanitize(a), b);
        }
        let long = sanitize(&"照".repeat(500));
        assert!(long.len() <= MAX_STEM_BYTES && long.chars().all(|c| c == '照'));
    }

    #[test]
    fn 序号跳过已有的() {
        let dir = ExportDir::new("out");
        let item = |n: &str| DirItem {
            name: n.into(),
            kind: shimmer_io::FileKind::File,
            size: None,
            modified: None,
            os_meta: None,
        };
        let name = |p: Option<ExportPath>| p.unwrap().as_path().file_name().unwrap().to_string_lossy().into_owned();
        let mut c = Candidates::new(&dir, "a", "png");
        assert_eq!(name(c.next(|| panic!("第一次不列目录"))), "a.png");
        // 大小写不同也算占用
        let listed = || Some(vec![item("a.png"), item("A-1.PNG"), item("a-2.png"), item("a-4.png")]);
        assert_eq!(name(c.next(listed)), "a-3.png");
        assert_eq!(name(c.next(|| panic!("只列一次"))), "a-5.png");
        // 几万个已有文件时一步到位
        let mut c = Candidates::new(&dir, "a", "png");
        c.next(|| None);
        let many: Vec<_> = (1..=50_000).map(|n| item(&format!("a-{n}.png"))).collect();
        assert_eq!(name(c.next(|| Some(many))), "a-50001.png");
        // 列不出来就一个一个试
        let mut c = Candidates::new(&dir, "a", "png");
        c.next(|| None);
        assert_eq!(name(c.next(|| None)), "a-1.png");
        assert_eq!(name(c.next(|| None)), "a-2.png");
    }
}
