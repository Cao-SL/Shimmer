//! 8×8 的正向离散余弦变换和量化（ITU-T T.81 附录 A.3.3、A.3.4）。
//!
//! 用 Arai–Agui–Nakajima 的分解，缩放系数并进量化。只有 `f32` 的加减乘和取整，不用三角函数和
//! 乘加合并的指令，所以两个平台逐位相同。

/// 按"横向频率在前"排的 8×8（变换两遍、中间转置一次，出来就是这个顺序，省掉再转回去）
pub type Block = [[f32; 8]; 8];

/// √2·cos(kπ/16)，k=0 时是 1
const SCALE: [f64; 8] = [
    1.0,
    1.387_039_845_322_147_5,
    1.306_562_964_876_376_4,
    1.175_875_602_419_359,
    1.0,
    0.785_694_958_387_102_2,
    0.541_196_100_146_196_9,
    0.275_899_379_282_943_1,
];

type V = [f32; 8];

#[inline(always)]
fn add(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] + b[i])
}
#[inline(always)]
fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
#[inline(always)]
fn mul(a: V, k: f32) -> V {
    a.map(|v| v * k)
}

/// 八路同时做一维变换
#[inline(always)]
fn pass(x: &Block) -> Block {
    const C4: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const C6: f32 = 0.382_683_43;
    let [s0, s1, s2, s3] = [0, 1, 2, 3].map(|i| add(x[i], x[7 - i]));
    let [d0, d1, d2, d3] = [0, 1, 2, 3].map(|i| sub(x[i], x[7 - i]));
    // 偶数项
    let (a, b, c, d) = (add(s0, s3), add(s1, s2), sub(s0, s3), sub(s1, s2));
    let z = mul(add(c, d), C4);
    // 奇数项
    let (e, f, g) = (add(d3, d2), add(d2, d1), add(d1, d0));
    let r = mul(sub(e, g), C6);
    let p = add(mul(e, 0.541_196_1), r);
    let q = add(mul(g, 1.306_563), r);
    let m = mul(f, C4);
    let (h, l) = (add(d0, m), sub(d0, m));
    [add(a, b), add(h, q), add(c, z), sub(l, p), sub(a, b), add(l, p), sub(c, z), sub(h, q)]
}

/// 变换，结果还没有除以缩放系数（由 [`Quant`] 一起做）。`x` 按行放，已减去中点。
#[inline(always)]
pub fn forward(x: &Block) -> Block {
    let t = pass(x);
    pass(&std::array::from_fn(|i| std::array::from_fn(|j| t[j][i])))
}

/// 由低频到高频的次序，值是"行×8 + 列"
pub const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
    28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
    47, 55, 62, 63,
];

/// 一张量化表的倒数，缩放系数已并进来，次序同 [`Block`]
pub struct Quant([[f32; 8]; 8]);

impl Quant {
    /// `table` 按行放
    pub fn new(table: &[u8; 64]) -> Self {
        Self(std::array::from_fn(|u| {
            std::array::from_fn(|v| (1.0 / (8.0 * SCALE[u] * SCALE[v] * f64::from(table[v * 8 + u]))) as f32)
        }))
    }

    /// 量化到最近的整数（正好一半时远离 0），按低频到高频放进 `out`。
    #[inline(always)]
    pub fn apply(&self, b: &Block, out: &mut [i16; 64]) {
        let mut q = [0i16; 64];
        for ((q, b), k) in q.as_chunks_mut::<8>().0.iter_mut().zip(b).zip(&self.0) {
            for i in 0..8 {
                let v = b[i] * k[i];
                // 直流最大 ±1024，交流最大 ±1023（标准里幅度最多 10 位；算出来本就不超过 1020，防舍入）
                q[i] = ((v + 0.5f32.copysign(v)) as i32).clamp(-1024, 1023) as i16;
            }
        }
        for (o, &z) in out.iter_mut().zip(&ZIGZAG) {
            *o = q[usize::from(z % 8 * 8 + z / 8)];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    /// 标准里的定义式
    fn definition(x: &Block, u: usize, v: usize) -> f64 {
        let c = |k: usize| if k == 0 { 0.5f64.sqrt() } else { 1.0 };
        let cos = |i: usize, k: usize| ((2 * i + 1) as f64 * k as f64 * PI / 16.0).cos();
        let mut s = 0.0;
        for (y, row) in x.iter().enumerate() {
            for (x, &p) in row.iter().enumerate() {
                s += f64::from(p) * cos(x, u) * cos(y, v);
            }
        }
        s * c(u) * c(v) / 4.0
    }

    #[test]
    fn 变换与定义式一致() {
        let mut seed = 7u32;
        for round in 0..20 {
            let x: Block = std::array::from_fn(|y| {
                std::array::from_fn(|x| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    match round {
                        0 => 127.0,
                        1 => -128.0,
                        2 => [127.0, -128.0][(x + y) % 2],
                        _ => (seed >> 24) as f32 - 128.0,
                    }
                })
            });
            let got = forward(&x);
            for u in 0..8 {
                for v in 0..8 {
                    let f = f64::from(got[u][v]) / (8.0 * SCALE[u] * SCALE[v]);
                    assert!((f - definition(&x, u, v)).abs() < 1e-3, "{round} {u} {v}：{f}");
                }
            }
        }
        for (k, s) in SCALE.iter().enumerate().skip(1) {
            assert!((s - 2f64.sqrt() * (k as f64 * PI / 16.0).cos()).abs() < 1e-14);
        }
    }

    #[test]
    fn 次序和取整() {
        let mut seen = ZIGZAG;
        seen.sort_unstable();
        assert!(seen.iter().enumerate().all(|(i, &z)| i == usize::from(z)));
        // 只有横向变化：系数只落在第一行，即次序里的 1、5、6、14……
        let x: Block = [std::array::from_fn(|x| x as f32 * 20.0 - 70.0); 8];
        let mut out = [0; 64];
        Quant::new(&[1; 64]).apply(&forward(&x), &mut out);
        for (k, &v) in out.iter().enumerate() {
            let expect = definition(&x, usize::from(ZIGZAG[k] % 8), usize::from(ZIGZAG[k] / 8));
            assert!((f64::from(v) - expect).abs() <= 0.501, "{k}");
            assert!(v == 0 || ZIGZAG[k] < 8);
        }
        assert!(out[1] < -100);
    }
}
