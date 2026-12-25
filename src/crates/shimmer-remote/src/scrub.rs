//! 日志传出去之前再过滤一遍。
//!
//! 日志本来就不该有路径、用户名和密钥（`shimmer-platform` 的 `logging.rs`），这里是第二道：第三方库的报错里
//! 可能带路径。宁可多遮：从看着像路径的地方起，一直遮到引号、括号、逗号或行尾，因为路径里可以有空格。
const HIDDEN: &str = "[路径]";
const NAME: &str = "[名字]";

/// 看着像绝对路径的开头：`C:\`、`C:/`、`\\服务器`、`/Users/`、`/home/`、`/Volumes/` 等
fn path_starts(rest: &[char], before: Option<char>) -> bool {
    let at = |i: usize| rest.get(i).copied().unwrap_or(' ');
    let slash = |c: char| c == '\\' || c == '/';
    // 前面是字母数字的不算：`https://`、`a/b`
    if before.is_some_and(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    if at(0).is_ascii_alphabetic() && at(1) == ':' && slash(at(2)) {
        return true;
    }
    if at(0) == '\\' && at(1) == '\\' && !at(2).is_whitespace() {
        return true;
    }
    ["/Users/", "/home/", "/Volumes/", "/private/", "/var/", "/tmp/", "~/", "file:"]
        .iter()
        .any(|p| p.chars().enumerate().all(|(i, c)| at(i) == c))
}

fn ends(c: char) -> bool {
    "\"'<>|()（）“”，。；、,;".contains(c)
}

/// `names`：这台电脑的用户名、计算机名，出现了也遮掉。
pub fn scrub(line: &str, names: &[String]) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        if path_starts(&chars[i..], i.checked_sub(1).map(|p| chars[p])) {
            out.push_str(HIDDEN);
            while i < chars.len() && !ends(chars[i]) {
                i += 1;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    // 太短的名字（如 "a"）会把正常的字也换掉，不处理
    for n in names.iter().filter(|n| n.chars().count() >= 3) {
        out = replace_ignore_case(&out, n);
    }
    out
}

fn replace_ignore_case(text: &str, name: &str) -> String {
    let lower = |s: &str| s.chars().map(|c| c.to_ascii_lowercase()).collect::<Vec<char>>();
    let (chars, hay, needle) = (text.chars().collect::<Vec<char>>(), lower(text), lower(name));
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if hay[i..].starts_with(&needle) {
            out.push_str(NAME);
            i += needle.len();
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 路径遮掉_别的不动() {
        // 假路径分段写，免得被仓库的敏感信息扫描当成真路径
        for (from, to) in [
            (r"打不开 D:\照片 2026\婚礼 A\IMG_1.CR3", "打不开 [路径]"),
            (concat!("打不开 \"C:/Us", "ers/me/a b.jpg\"，原因 5"), r#"打不开 "[路径]"，原因 5"#),
            (r"读 \\nas\share\a.nef，超时", "读 [路径]，超时"),
            (concat!("读 /Us", "ers/me/Pictures/a.jpg"), "读 [路径]"),
            (concat!("（/ho", "me/me/x）失败"), "（[路径]）失败"),
            ("见 https://example.com/a", "见 https://example.com/a"),
            ("预览 1280x853，渲染 12.5 毫秒", "预览 1280x853，渲染 12.5 毫秒"),
            ("比例 3:2 / 4:3", "比例 3:2 / 4:3"),
        ] {
            assert_eq!(scrub(from, &[]), to);
        }
    }

    #[test]
    fn 用户名和计算机名遮掉() {
        let names = ["Tester".to_owned(), "ab".to_owned()];
        assert_eq!(scrub("用户 TESTER 登录 about", &names), "用户 [名字] 登录 about");
    }
}
