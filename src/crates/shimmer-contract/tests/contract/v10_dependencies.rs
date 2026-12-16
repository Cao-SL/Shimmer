//! V10：shimmer-contract 不依赖网络、大模型或平台相关的库（读 Cargo.lock 自动检查）。

use std::collections::{BTreeMap, BTreeSet};

/// 允许出现在 shimmer-contract 依赖树里的包。新增依赖要在这里登记，并按 ADR-0005 核查许可证。
const ALLOWED: &[&str] = &[
    "shimmer-contract",
    // serde 与 JSON
    "serde",
    "serde_core",
    "serde_derive",
    "serde_json",
    "itoa",
    "memchr",
    "ryu",
    "zmij",
    // 由类型生成 JSON Schema
    "schemars",
    "schemars_derive",
    "serde_derive_internals",
    "dyn-clone",
    "ref-cast",
    "ref-cast-impl",
    // 过程宏的公共依赖（只在编译时运行）
    "proc-macro2",
    "quote",
    "syn",
    "unicode-ident",
];

/// 名字里含这些片段的包一律不允许（网络、加密传输、异步运行时、大模型、平台接口）。
const BANNED: &[&str] = &[
    "http",
    "hyper",
    "reqwest",
    "ureq",
    "curl",
    "socket",
    "tokio",
    "async",
    "rustls",
    "openssl",
    "tls",
    "openai",
    "anthropic",
    "llm",
    "ollama",
    "windows",
    "winapi",
    "objc",
    "cocoa",
    "tauri",
    "wgpu",
];

/// Cargo.lock 里的包：(名字, 版本) → 依赖（写成"名字"或"名字 版本"）。
fn lock() -> BTreeMap<(String, String), Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读不了 {}：{e}", path.display()));
    let mut packages = BTreeMap::new();
    for block in text.split("[[package]]").skip(1) {
        let (mut name, mut version) = (None, None);
        let mut deps = Vec::new();
        let mut in_deps = false;
        for line in block.lines() {
            let line = line.trim();
            if let Some(v) = line.strip_prefix("name = ") {
                name = Some(v.trim_matches('"').to_owned());
            } else if let Some(v) = line.strip_prefix("version = ") {
                version = Some(v.trim_matches('"').to_owned());
            } else if line.starts_with("dependencies = [") {
                in_deps = true;
            } else if in_deps && line.starts_with(']') {
                in_deps = false;
            } else if in_deps {
                // 形如 "serde"，同名多版本时为 "syn 2.0.1"，来自别处时还带 " (registry+…)"。
                let dep = line.trim_matches(|c| c == '"' || c == ',');
                let mut parts = dep.split(' ');
                let n = parts.next().unwrap_or_default();
                deps.push(match parts.next() {
                    Some(v) => format!("{n} {v}"),
                    None => n.to_owned(),
                });
            }
        }
        if let (Some(n), Some(v)) = (name, version) {
            packages.insert((n, v), deps);
        }
    }
    packages
}

/// 依赖写法 → 具体的包。
fn resolve(packages: &BTreeMap<(String, String), Vec<String>>, dep: &str) -> (String, String) {
    let (name, version) = dep.split_once(' ').map_or((dep, None), |(n, v)| (n, Some(v)));
    let found: Vec<_> =
        packages.keys().filter(|(n, v)| n == name && version.is_none_or(|want| v == want)).cloned().collect();
    assert_eq!(found.len(), 1, "Cargo.lock 里 {dep} 对应 {found:?}");
    found.into_iter().next().unwrap()
}

fn contract_tree() -> BTreeSet<String> {
    let packages = lock();
    let mut seen = BTreeSet::new();
    let mut todo = vec![resolve(&packages, "shimmer-contract")];
    while let Some(p) = todo.pop() {
        if !seen.insert(p.clone()) {
            continue;
        }
        for d in &packages[&p] {
            todo.push(resolve(&packages, d));
        }
    }
    seen.into_iter().map(|(n, _)| n).collect()
}
#[test]
fn 依赖树只含允许的包() {
    let seen = contract_tree();
    for p in &seen {
        assert!(ALLOWED.contains(&p.as_str()), "shimmer-contract 依赖了未登记的包 {p}（依赖树：{seen:?}）");
        for b in BANNED {
            assert!(!p.contains(b), "shimmer-contract 依赖了禁止的包 {p}");
        }
    }
    assert!(seen.contains("serde_json") && seen.contains("schemars"));
}

#[test]
fn 不依赖其他_shimmer_包() {
    let seen = contract_tree();
    let others: Vec<_> = seen.iter().filter(|p| p.starts_with("shimmer") && *p != "shimmer-contract").collect();
    assert!(others.is_empty(), "{others:?}");
}
