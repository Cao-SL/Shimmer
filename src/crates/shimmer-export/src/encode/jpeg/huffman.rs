//! 按这张图的统计生成霍夫曼表，和按位写出（ITU-T T.81 附录 C、F.1.2）。
use std::io::{self, Write};

/// 码长的上限（标准规定）
const MAX_LEN: usize = 16;

/// 一张表：写进文件的形式（各长度的个数、按码排好的符号），和编码时查的形式。
pub struct Table {
    pub counts: [u8; MAX_LEN],
    pub symbols: Vec<u8>,
    /// 按符号查：码和长度；没有出现过的符号长度是 0
    codes: [(u16, u8); 256],
}

/// 限长 16 的最优码长（package-merge 算法）。`items` 是（次数, 符号），返回顺序与它相同。
fn lengths(items: &[(u64, u16)]) -> Vec<u8> {
    // 每个节点带着"里面各有哪几项"；最多 257 项、16 层，直接存列表就够快
    type Node = (u64, Vec<u16>);
    let leaves: Vec<Node> = items.iter().enumerate().map(|(i, (n, _))| (*n, vec![i as u16])).collect();
    let mut row: Vec<Node> = Vec::new();
    for _ in 0..MAX_LEN {
        let packages = row.as_chunks::<2>().0.iter().map(|[a, b]| (a.0 + b.0, [&a.1[..], &b.1[..]].concat()));
        row = leaves.iter().cloned().chain(packages).collect();
        // 稳定排序：次数相同时先后固定，两个平台的表就一样
        row.sort_by_key(|n| n.0);
    }
    let mut len = vec![0u8; items.len()];
    for i in row.iter().take(2 * items.len() - 2).flat_map(|n| &n.1) {
        len[usize::from(*i)] += 1;
    }
    len
}

impl Table {
    /// `count[s]` 是符号 `s` 出现的次数，至少有一个不是 0。
    pub fn new(count: &[u64; 256]) -> Self {
        // 标准不许用全是 1 的码：加一个次数为 0 的占位项，它一定拿到最长的码，排在最后，正好就是全 1
        const DUMMY: u16 = 256;
        let mut items = vec![(0, DUMMY)];
        items.extend((0..256u16).map(|s| (count[usize::from(s)], s)).filter(|i| i.0 > 0));
        items.sort_by_key(|i| i.0);
        let mut coded: Vec<(u8, u16)> = lengths(&items).into_iter().zip(items.iter().map(|i| i.1)).collect();
        coded.sort_unstable();
        let mut t = Self { counts: [0; MAX_LEN], symbols: Vec::with_capacity(coded.len()), codes: [(0, 0); 256] };
        let (mut code, mut last) = (0u32, 0u8);
        for (len, symbol) in coded {
            code <<= len - last;
            last = len;
            if symbol != DUMMY {
                t.codes[usize::from(symbol)] = (code as u16, len);
                t.counts[usize::from(len) - 1] += 1;
                t.symbols.push(symbol as u8);
            }
            code += 1;
        }
        t
    }

    pub fn code(&self, symbol: u8) -> (u16, u8) {
        self.codes[usize::from(symbol)]
    }
}

/// 高位在前的按位写；数据里出现 FF 时后面补一个 00。
#[derive(Default)]
pub struct Bits {
    acc: u64,
    n: u32,
    buf: Vec<u8>,
}

impl Bits {
    /// 写 `value` 的低 `len` 位，`len` ≤ 32
    pub fn put(&mut self, value: u32, len: u32) {
        self.acc = self.acc << len | u64::from(value);
        self.n += len;
        while self.n >= 8 {
            self.n -= 8;
            let b = (self.acc >> self.n) as u8;
            self.buf.push(b);
            if b == 0xFF {
                self.buf.push(0);
            }
        }
    }

    /// 攒够 1 MB 就写出去
    pub fn spill(&mut self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        if self.buf.len() >= 1 << 20 { self.write(out) } else { Ok(()) }
    }

    fn write(&mut self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.buf)?;
        self.buf.clear();
        Ok(())
    }

    /// 最后一个字节用 1 补满
    pub fn finish(&mut self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let pad = (8 - self.n % 8) % 8;
        self.put((1 << pad) - 1, pad);
        self.write(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(counts: &[(u8, u64)]) -> Table {
        let mut c = [0; 256];
        counts.iter().for_each(|&(s, n)| c[usize::from(s)] = n);
        Table::new(&c)
    }

    /// 码互不为前缀，没有全 1 的码，次数多的不比次数少的长
    fn check(counts: &[(u8, u64)]) -> Table {
        let t = table(counts);
        let codes: Vec<_> = counts.iter().map(|c| t.code(c.0)).collect();
        for (i, &(a, la)) in codes.iter().enumerate() {
            assert!((1..=16).contains(&la));
            assert_ne!(u32::from(a), (1u32 << la) - 1, "全 1 的码");
            for (j, &(b, lb)) in codes.iter().enumerate() {
                assert!(i == j || lb < la || b >> (lb - la) != a, "前缀冲突");
                assert!(counts[i].1 <= counts[j].1 || la <= lb);
            }
        }
        assert_eq!(t.counts.iter().map(|&n| usize::from(n)).sum::<usize>(), t.symbols.len());
        t
    }

    #[test]
    fn 码合规_含只有一个符号_和要限长的极端分布() {
        assert_eq!(check(&[(7, 1)]).code(7), (0, 1));
        check(&[(0, 5), (1, 5), (2, 5), (3, 5)]);
        // 斐波那契分布：不限长的话最长会到 40 位
        let (mut a, mut b) = (1u64, 1u64);
        let fib: Vec<_> = (0..40u8)
            .map(|s| {
                let n = a;
                (a, b) = (b, a + b);
                (s, n)
            })
            .collect();
        assert_eq!(check(&fib).code(0).1, 16);
        check(&(0..=255).map(|s| (s, 1 + u64::from(s) * 1000)).collect::<Vec<_>>());
    }

    #[test]
    fn 总长是最优的() {
        // 穷举所有合法的码长来核对
        let n = [1u64, 1, 2, 4, 9];
        let t = table(&n.iter().enumerate().map(|(s, &c)| (s as u8, c)).collect::<Vec<_>>());
        let got: u64 = n.iter().enumerate().map(|(s, &c)| c * u64::from(t.code(s as u8).1)).sum();
        let mut best = u64::MAX;
        for mut i in 0..8u32.pow(5) {
            let mut l = [0u32; 5];
            for v in &mut l {
                *v = i % 8 + 1;
                i /= 8;
            }
            // 全 1 的码要空出来，所以是严格小于
            if l.iter().map(|l| 1u32 << (16 - l)).sum::<u32>() < 1 << 16 {
                best = best.min(n.iter().zip(l).map(|(&c, l)| c * u64::from(l)).sum());
            }
        }
        assert_eq!(got, best);
    }

    #[test]
    fn 按位写_补零和补一() {
        let (mut b, mut out) = (Bits::default(), Vec::new());
        b.put(0b1_1111_1111, 9);
        b.put(0, 2);
        b.finish(&mut out).unwrap();
        assert_eq!(out, [0xFF, 0x00, 0b1001_1111]);
    }
}
