//! 测试用的最小基线 JPEG 编码器：不做色度抽样，量化表全是 2（几乎无损），
//! 哈夫曼表用等长码（合法但不追求压缩率）。只为生成带 ICC、EXIF、CMYK 的测试文件，
//! 免得为测试引入许可证不在允许清单里的编码库。

/// 一个 APPn 段：(n, 内容)
pub type App = (u8, Vec<u8>);

const Q: f32 = 2.0;

/// `pixels` 按通道交错，通道数 1（灰）、3（RGB，编码时转 YCbCr）或 4（CMYK，带 Adobe 段、不转换）
pub fn encode(width: u32, height: u32, channels: usize, pixels: &[u8], apps: &[App]) -> Vec<u8> {
    assert!(matches!(channels, 1 | 3 | 4) && pixels.len() == (width * height) as usize * channels);
    let mut out = vec![0xff, 0xd8];
    if channels != 4 {
        segment(&mut out, 0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
    } else {
        segment(&mut out, 0xee, b"Adobe\0\x64\0\0\0\0\0");
    }
    for (n, data) in apps {
        segment(&mut out, 0xe0 + n, data);
    }
    let mut dqt = vec![0u8];
    dqt.extend([Q as u8; 64]);
    segment(&mut out, 0xdb, &dqt);
    let mut sof = vec![8];
    sof.extend((height as u16).to_be_bytes());
    sof.extend((width as u16).to_be_bytes());
    sof.push(channels as u8);
    for c in 0..channels {
        sof.extend([c as u8 + 1, 0x11, 0]);
    }
    segment(&mut out, 0xc0, &sof);
    // 直流：12 个符号都用 4 位码；交流：162 个符号都用 8 位码
    let mut dht = vec![0x00];
    dht.extend(bits_for(4, 12));
    dht.extend(0..12u8);
    dht.push(0x10);
    dht.extend(bits_for(8, AC_SYMBOLS.len()));
    dht.extend(AC_SYMBOLS.iter().copied());
    segment(&mut out, 0xc4, &dht);
    let mut sos = vec![channels as u8];
    for c in 0..channels {
        sos.extend([c as u8 + 1, 0x00]);
    }
    sos.extend([0, 63, 0]);
    segment(&mut out, 0xda, &sos);

    let planes = to_planes(width as usize, height as usize, channels, pixels);
    let mut bits = BitWriter::default();
    let mut previous_dc = vec![0i32; channels];
    let zigzag = zigzag();
    for by in (0..height as usize).step_by(8) {
        for bx in (0..width as usize).step_by(8) {
            for (c, plane) in planes.iter().enumerate() {
                let mut block = [0.0f32; 64];
                for y in 0..8 {
                    for x in 0..8 {
                        let sx = (bx + x).min(width as usize - 1);
                        let sy = (by + y).min(height as usize - 1);
                        block[y * 8 + x] = plane[sy * width as usize + sx] - 128.0;
                    }
                }
                let coefficients = fdct(&block);
                // 基线 JPEG 的交流系数最多 10 位；极端的块（如像素级棋盘）会被截断，测试图不用这种内容
                let q: Vec<i32> = zigzag
                    .iter()
                    .enumerate()
                    .map(|(k, &i)| {
                        let v = (coefficients[i] / Q).round() as i32;
                        if k == 0 { v } else { v.clamp(-1023, 1023) }
                    })
                    .collect();
                let diff = q[0] - previous_dc[c];
                previous_dc[c] = q[0];
                let size = category(diff);
                bits.put(size, 4);
                bits.put_value(diff, size);
                let mut run = 0;
                for &v in &q[1..] {
                    if v == 0 {
                        run += 1;
                        continue;
                    }
                    while run > 15 {
                        bits.put(ac_code(0xf0), 8);
                        run -= 16;
                    }
                    let size = category(v);
                    bits.put(ac_code((run << 4) as u8 | size as u8), 8);
                    bits.put_value(v, size);
                    run = 0;
                }
                if run > 0 {
                    bits.put(ac_code(0x00), 8);
                }
            }
        }
    }
    out.extend(bits.finish());
    out.extend([0xff, 0xd9]);
    out
}

/// EXIF 段的内容（"Exif\0\0" + TIFF 结构）
pub fn exif_app(tiff: &[u8]) -> App {
    let mut v = b"Exif\0\0".to_vec();
    v.extend_from_slice(tiff);
    (1, v)
}

/// ICC 段（只支持一段装得下的配置文件）
pub fn icc_app(icc: &[u8]) -> App {
    assert!(icc.len() < 65000);
    let mut v = b"ICC_PROFILE\0\x01\x01".to_vec();
    v.extend_from_slice(icc);
    (2, v)
}

fn segment(out: &mut Vec<u8>, marker: u8, data: &[u8]) {
    out.extend([0xff, marker]);
    out.extend(((data.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(data);
}

fn bits_for(length: usize, count: usize) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[length - 1] = count as u8;
    b
}

/// 交流符号：EOB、ZRL，以及游程 0～15 × 位数 1～10
static AC_SYMBOLS: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
    let mut v = vec![0x00, 0xf0];
    for run in 0..16u8 {
        for size in 1..=10u8 {
            v.push(run << 4 | size);
        }
    }
    v
});

fn ac_code(symbol: u8) -> u32 {
    AC_SYMBOLS.iter().position(|&s| s == symbol).expect("交流符号") as u32
}

fn category(v: i32) -> u32 {
    32 - v.unsigned_abs().leading_zeros()
}

fn to_planes(w: usize, h: usize, channels: usize, pixels: &[u8]) -> Vec<Vec<f32>> {
    let mut planes = vec![vec![0.0f32; w * h]; channels];
    for i in 0..w * h {
        let p = &pixels[i * channels..(i + 1) * channels];
        if channels == 3 {
            let (r, g, b) = (f32::from(p[0]), f32::from(p[1]), f32::from(p[2]));
            planes[0][i] = 0.299 * r + 0.587 * g + 0.114 * b;
            planes[1][i] = -0.168_736 * r - 0.331_264 * g + 0.5 * b + 128.0;
            planes[2][i] = 0.5 * r - 0.418_688 * g - 0.081_312 * b + 128.0;
        } else {
            for c in 0..channels {
                planes[c][i] = f32::from(p[c]);
            }
        }
    }
    planes
}

fn fdct(block: &[f32; 64]) -> [f32; 64] {
    let mut out = [0.0f32; 64];
    let c = |u: usize| if u == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
    for v in 0..8 {
        for u in 0..8 {
            let mut sum = 0.0;
            for y in 0..8 {
                for x in 0..8 {
                    let cx = (((2 * x + 1) * u) as f32 * std::f32::consts::PI / 16.0).cos();
                    let cy = (((2 * y + 1) * v) as f32 * std::f32::consts::PI / 16.0).cos();
                    sum += block[y * 8 + x] * cx * cy;
                }
            }
            out[v * 8 + u] = 0.25 * c(u) * c(v) * sum;
        }
    }
    out
}

/// 之字形顺序第 k 个系数在 8×8 块里的下标
fn zigzag() -> [usize; 64] {
    let mut order = [0usize; 64];
    let mut k = 0;
    for s in 0..15usize {
        let rows: Vec<usize> = (s.saturating_sub(7)..=s.min(7)).collect();
        let rows: Vec<usize> = if s % 2 == 1 { rows } else { rows.into_iter().rev().collect() };
        for r in rows {
            order[k] = r * 8 + (s - r);
            k += 1;
        }
    }
    order
}

#[derive(Default)]
struct BitWriter {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl BitWriter {
    fn put(&mut self, code: u32, len: u32) {
        for i in (0..len).rev() {
            self.acc = self.acc << 1 | (code >> i & 1);
            self.n += 1;
            if self.n == 8 {
                self.flush_byte();
            }
        }
    }

    /// 系数值按 JPEG 的规则写低 size 位：负数写 v-1 的低位
    fn put_value(&mut self, v: i32, size: u32) {
        if size == 0 {
            return;
        }
        let bits = if v < 0 { (v - 1) as u32 } else { v as u32 };
        self.put(bits & ((1 << size) - 1), size);
    }

    fn flush_byte(&mut self) {
        let byte = self.acc as u8;
        self.out.push(byte);
        if byte == 0xff {
            self.out.push(0);
        }
        self.acc = 0;
        self.n = 0;
    }

    fn finish(mut self) -> Vec<u8> {
        while self.n != 0 {
            self.put(1, 1);
        }
        self.out
    }
}
