//! 测试共用的小工具。

#![allow(dead_code)]

use shimmer_contract::{Command, CommandError, Engine, ErrorCode, Outcome, Registry};
use std::path::PathBuf;
use std::sync::Arc;

/// 仓库根。
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// 读契约示例（相对示例目录），统一换行。
pub fn example(rel: &str) -> String {
    let path = repo_root().join("docs/03-规范/契约/示例").join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读不了 {}：{e}", path.display())).replace('\r', "")
}

pub fn engine() -> Engine {
    Engine::new(Arc::new(Registry::builtin()))
}

/// 从 JSON 文本得到命令。
pub fn cmd(json: &str) -> Command {
    serde_json::from_str(json).unwrap_or_else(|e| panic!("测试里的命令写错了：{e}\n{json}"))
}

/// 执行一条 JSON 命令。
pub fn run(engine: &mut Engine, json: &str) -> Result<Outcome, CommandError> {
    engine.execute(&cmd(json))
}

/// 执行，要求成功。
pub fn ok(engine: &mut Engine, json: &str) -> Outcome {
    run(engine, json).unwrap_or_else(|e| panic!("命令应成功：{json}\n得到：{e}"))
}

/// 执行，要求失败且错误码为 `code`，并且文档不变。返回错误。
pub fn fails(engine: &mut Engine, json: &str, code: ErrorCode) -> CommandError {
    let before = engine.document().clone();
    let revision = engine.revision();
    let err = match run(engine, json) {
        Ok(o) => panic!("命令应失败（{code:?}）：{json}\n却成功了：{o:?}"),
        Err(e) => e,
    };
    assert_eq!(err.code, code, "{json}\n得到的错误：{err}");
    assert_eq!(engine.document(), &before, "失败的命令改了文档：{json}");
    assert_eq!(engine.revision(), revision, "失败的命令改了修订号：{json}");
    err
}

/// 文档按固定格式写出。
pub fn doc_json(engine: &Engine) -> String {
    shimmer_contract::json::to_canonical_json(engine.document())
}

/// 可复现的伪随机数（xorshift64*），测试里不用外部的随机数库。
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// [0, 1)
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }

    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
}
