//! 用代码直接写出一个测试用的 ONNX 网络：U-Net 式卷积网络，权重随机、种子固定。
//! 规模参考常见的人像分割网络（输入 1x3x512x512，约 145 亿次乘加）。不含任何第三方模型。

pub const SIZE: usize = 512;
pub const INPUT_LEN: usize = 3 * SIZE * SIZE;
pub const OUTPUT_LEN: usize = SIZE * SIZE;
const CHANNELS: [usize; 5] = [16, 32, 64, 128, 256];
const SEED: u64 = 20261216;

/// splitmix64，结果只由种子决定，各平台一致。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// 均匀分布在 [-limit, limit)
    fn uniform(&mut self, limit: f32) -> f32 {
        ((self.next() >> 40) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * limit
    }
}

/// 测试输入：平滑渐变加少量噪声，数值在 0～1。
pub fn test_input() -> Vec<f32> {
    let mut rng = Rng(SEED ^ 0xABCD);
    let mut data = Vec::with_capacity(INPUT_LEN);
    for c in 0..3 {
        for y in 0..SIZE {
            for x in 0..SIZE {
                let (u, v) = (x as f32 / SIZE as f32, y as f32 / SIZE as f32);
                let base = 0.5 + 0.35 * ((u * 9.0 + c as f32).sin() * (v * 7.0 - c as f32).cos());
                data.push((base + rng.uniform(0.05)).clamp(0.0, 1.0));
            }
        }
    }
    data
}

// ---- protobuf 编码：只有 ONNX 用到的几种写法 ----

#[derive(Default)]
struct Pb(Vec<u8>);

impl Pb {
    fn varint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.0.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.0.push(v as u8);
    }
    fn int(&mut self, field: u32, v: i64) -> &mut Self {
        self.varint(u64::from(field << 3));
        self.varint(v as u64);
        self
    }
    fn bytes(&mut self, field: u32, v: &[u8]) -> &mut Self {
        self.varint(u64::from(field << 3 | 2));
        self.varint(v.len() as u64);
        self.0.extend_from_slice(v);
        self
    }
    fn str(&mut self, field: u32, v: &str) -> &mut Self {
        self.bytes(field, v.as_bytes())
    }
    fn msg(&mut self, field: u32, v: &Pb) -> &mut Self {
        self.bytes(field, &v.0)
    }
}

enum Attr<'a> {
    Int(i64),
    Ints(&'a [i64]),
    Str(&'a str),
}

struct Graph {
    pb: Pb,
    rng: Rng,
    next_id: usize,
    nodes: usize,
}

impl Graph {
    fn name(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}{}", self.next_id)
    }

    fn tensor(&mut self, name: &str, dims: &[usize], data: &[f32]) {
        assert_eq!(dims.iter().product::<usize>(), data.len());
        let mut t = Pb::default();
        for &d in dims {
            t.int(1, d as i64);
        }
        t.int(2, 1).str(8, name); // 1 = FLOAT
        t.bytes(9, &data.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        self.pb.msg(5, &t);
    }

    fn node(&mut self, op: &str, inputs: &[&str], output: &str, attrs: &[(&str, Attr)]) {
        let mut n = Pb::default();
        for i in inputs {
            n.str(1, i);
        }
        n.str(2, output).str(3, &format!("{op}_{output}")).str(4, op);
        for (name, value) in attrs {
            let mut a = Pb::default();
            a.str(1, name);
            match value {
                Attr::Int(v) => a.int(3, *v).int(20, 2),
                Attr::Str(v) => a.str(4, v).int(20, 3),
                Attr::Ints(v) => {
                    for x in *v {
                        a.int(8, *x);
                    }
                    a.int(20, 7)
                }
            };
            n.msg(5, &a);
        }
        self.pb.msg(1, &n);
        self.nodes += 1;
    }

    /// 卷积，可选接 Relu。权重按输入通道数缩放，数值逐层不会爆掉或归零。
    fn conv(&mut self, input: &str, from: usize, to: usize, kernel: usize, stride: usize, relu: bool) -> String {
        let (w, b, out) = (self.name("w"), self.name("b"), self.name("conv"));
        let fan_in = (from * kernel * kernel) as f32;
        let limit = (6.0 / fan_in).sqrt();
        let weights: Vec<f32> = (0..to * from * kernel * kernel).map(|_| self.rng.uniform(limit)).collect();
        let bias: Vec<f32> = (0..to).map(|_| self.rng.uniform(0.05)).collect();
        self.tensor(&w, &[to, from, kernel, kernel], &weights);
        self.tensor(&b, &[to], &bias);
        let (k, s, p) = ([kernel as i64; 2], [stride as i64; 2], [(kernel / 2) as i64; 4]);
        self.node(
            "Conv",
            &[input, &w, &b],
            &out,
            &[
                ("kernel_shape", Attr::Ints(&k)),
                ("strides", Attr::Ints(&s)),
                ("pads", Attr::Ints(&p)),
                ("dilations", Attr::Ints(&[1, 1])),
                ("group", Attr::Int(1)),
            ],
        );
        if !relu {
            return out;
        }
        let r = self.name("relu");
        self.node("Relu", &[&out], &r, &[]);
        r
    }
}

fn value_info(name: &str, dims: &[usize]) -> Pb {
    let mut shape = Pb::default();
    for &d in dims {
        let mut dim = Pb::default();
        dim.int(1, d as i64);
        shape.msg(1, &dim);
    }
    let mut tensor = Pb::default();
    tensor.int(1, 1).msg(2, &shape);
    let mut ty = Pb::default();
    ty.msg(1, &tensor);
    let mut v = Pb::default();
    v.str(1, name).msg(2, &ty);
    v
}

/// 返回 (ONNX 文件内容, 节点数)。
pub fn build() -> (Vec<u8>, usize) {
    let mut g = Graph { pb: Pb::default(), rng: Rng(SEED), next_id: 0, nodes: 0 };
    g.pb.str(2, "tv-test-unet");
    g.tensor("scales", &[4], &[1.0, 1.0, 2.0, 2.0]);

    // 编码：每级两次卷积，用步长 2 缩小
    let mut skips = Vec::new();
    let mut x = "image".to_string();
    let mut from = 3;
    for (level, &ch) in CHANNELS.iter().enumerate() {
        let down = g.conv(&x, from, ch, 3, if level == 0 { 1 } else { 2 }, true);
        x = g.conv(&down, ch, ch, 3, 1, true);
        skips.push((x.clone(), ch));
        from = ch;
    }
    skips.pop();
    // 解码：双线性放大，与同级编码结果拼接，再两次卷积
    while let Some((skip, ch)) = skips.pop() {
        let up = g.name("up");
        g.node(
            "Resize",
            &[&x, "", "scales"],
            &up,
            &[("mode", Attr::Str("linear")), ("coordinate_transformation_mode", Attr::Str("half_pixel"))],
        );
        let cat = g.name("cat");
        g.node("Concat", &[&up, &skip], &cat, &[("axis", Attr::Int(1))]);
        let a = g.conv(&cat, from + ch, ch, 3, 1, true);
        x = g.conv(&a, ch, ch, 3, 1, true);
        from = ch;
    }
    let logits = g.conv(&x, from, 1, 1, 1, false);
    g.node("Sigmoid", &[&logits], "mask", &[]);

    let input = value_info("image", &[1, 3, SIZE, SIZE]);
    let output = value_info("mask", &[1, 1, SIZE, SIZE]);
    g.pb.msg(11, &input).msg(12, &output);

    let mut opset = Pb::default();
    opset.str(1, "").int(2, 17);
    let mut model = Pb::default();
    model.int(1, 8).str(2, "tv-infer").msg(7, &g.pb).msg(8, &opset);
    (model.0, g.nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 生成结果每次一样() {
        let (a, nodes) = build();
        let (b, _) = build();
        assert!(a == b);
        // 18 个带 Relu 的卷积、4 次放大、4 次拼接、1 个输出卷积、1 个 Sigmoid
        assert_eq!(nodes, 18 * 2 + 4 + 4 + 1 + 1);
        assert!(a.len() > 4_000_000, "权重没有写进去");
    }

    #[test]
    fn 输入在范围内() {
        let input = test_input();
        assert_eq!(input.len(), INPUT_LEN);
        assert!(input.iter().all(|v| (0.0..=1.0).contains(v)));
    }
}
