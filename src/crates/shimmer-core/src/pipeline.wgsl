// 三段管线的 GPU 版：一个像素一个线程，从下到上做完所有图层，再做输出段。
// 每个函数与 CPU 版（adjust.rs、tools.rs、blend.rs、mask.rs、source.rs、output.rs、pipeline.rs）逐项对应，
// 改了一边必须改另一边，并提高 RENDER_VERSION。

struct View {
    width: u32,
    height: u32,
    layer_count: u32,
    raw_look: u32,
    // 这块像素在整张图上的归一化位置 x、y、w、h
    region: vec4<f32>,
    // 输出：0 矩阵 + 一维表，1 三维表
    out_kind: u32,
    curve_size: u32,
    cube_size: u32,
    look_gain: f32,
    out_m0: vec4<f32>,
    out_m1: vec4<f32>,
    out_m2: vec4<f32>,
    // 中性显示曲线（output.rs 的 NeutralLook）
    look_a: f32,
    look_ad: f32,
    look_k: f32,
    look_neg_inv_d: f32,
    look_knee: f32,
    pad0: f32,
    // 原图的宽高
    size: vec2<f32>,
}

struct Layer {
    wb0: vec4<f32>,
    wb1: vec4<f32>,
    wb2: vec4<f32>,
    gain: f32,
    contrast: f32,
    highlights: f32,
    shadows: f32,
    whites: f32,
    blacks: f32,
    saturation: f32,
    vibrance: f32,
    skin: vec2<f32>,
    flags: u32,
    blend: u32,
    opacity: f32,
    mask: u32,
    pixels: u32,
    // 第二批工具的系数在 table 里的起点
    tools: u32,
    place0: vec4<f32>,
    place1: vec4<f32>,
}

@group(0) @binding(0) var<storage, read> src: array<vec4<f32>>;
@group(0) @binding(1) var<uniform> view: View;
@group(0) @binding(2) var<storage, read> layers: array<Layer>;
// 所有蒙版首尾相接
@group(0) @binding(3) var<storage, read> masks: array<f32>;
// 所有像素图层首尾相接
@group(0) @binding(4) var<storage, read> pixels: array<vec4<f32>>;
// 蒙版和像素图层的位置：前 mask_count 项是蒙版，后面是像素图层；每项（起点、宽、高、0）
@group(0) @binding(5) var<storage, read> info: array<vec4<u32>>;
// 输出表，后面接各层第二批工具的系数（布局见 T_*）
@group(0) @binding(6) var<storage, read> table: array<f32>;
@group(0) @binding(7) var<storage, read_write> dst: array<vec4<f32>>;

const LUMA = vec3<f32>(0.2627002, 0.6779981, 0.0593017);
const PIVOT: f32 = 0.45865968;
const GAMMA: f32 = 2.2;
const FLAG_WB: u32 = 1u;
const FLAG_TONE: u32 = 2u;
const FLAG_COLOR: u32 = 4u;
const FLAG_PIXELS: u32 = 8u;
const FLAG_TINT: u32 = 16u;
const FLAG_CURVE: u32 = 32u;
const FLAG_HSL: u32 = 64u;
const FLAG_BW: u32 = 128u;
const FLAG_GRADING: u32 = 256u;
const FLAG_GRAIN: u32 = 512u;
const FLAG_LAB: u32 = 448u;
const NO_MASK: u32 = 0xffffffffu;

fn powf(x: f32, y: f32) -> f32 {
    if (x <= 0.0) {
        return 0.0;
    }
    return exp2(y * log2(x));
}

fn srgb_encode(v: f32) -> f32 {
    if (v <= 0.0031308) {
        return v * 12.92;
    }
    return 1.055 * powf(v, 1.0 / 2.4) - 0.055;
}

fn srgb_decode(e: f32) -> f32 {
    if (e <= 0.04045) {
        return e / 12.92;
    }
    return powf((e + 0.055) / 1.055, 2.4);
}

fn lum(c: vec3<f32>) -> f32 {
    return dot(c, LUMA);
}

fn smoothstep_(e0: f32, e1: f32, x: f32) -> f32 {
    let t = clamp((x - e0) / (e1 - e0), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

// ---------- 调整（adjust.rs） ----------

fn tone_curve(l: Layer, g0: f32) -> f32 {
    let a = l.contrast;
    var g: f32;
    if (g0 <= 0.0) {
        g = g0 * (1.0 - a * PIVOT);
    } else if (g0 >= 1.0) {
        g = 1.0 + (g0 - 1.0) * (1.0 - a * (1.0 - PIVOT));
    } else {
        g = g0 + a * (g0 - PIVOT) * g0 * (1.0 - g0);
    }
    let e = l.highlights * smoothstep_(0.45, 1.0, g) + l.shadows * (1.0 - smoothstep_(0.0, 0.55, g));
    g = g * exp2(e / GAMMA);
    let w = l.whites;
    if (g <= 1.0) {
        g = g + w * 0.25 * g * g;
    } else {
        g = 1.0 + 0.25 * w + (g - 1.0) * (1.0 + 0.5 * w);
    }
    let b = l.blacks;
    if (g < 1.0) {
        let d = 1.0 - g;
        g = g + b * 0.15 * d * d;
    }
    return g;
}

fn opponent(n: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(n.x - n.y, 0.5 * (n.x + n.y) - n.z);
}

fn color_pixel(l: Layer, c: vec3<f32>) -> vec3<f32> {
    let y = lum(c);
    let mx = max(c.x, max(c.y, c.z));
    let mn = min(c.x, min(c.y, c.z));
    var k = l.saturation;
    if (l.vibrance != 0.0 && mx > 1e-6) {
        let chroma = 1.0 - powf(max(mn, 0.0) / mx, 1.0 / GAMMA);
        var w = (1.0 - chroma) * (1.0 - chroma);
        let o = opponent(c / mx);
        let len = sqrt(o.x * o.x + o.y * o.y);
        if (len > 1e-4) {
            let cs = (o.x * l.skin.x + o.y * l.skin.y) / len;
            w = w * (1.0 - 0.7 * smoothstep_(0.85, 0.97, cs));
        }
        k = (1.0 + k) * (1.0 + l.vibrance * w) - 1.0;
    }
    let f = max(1.0 + k, 0.0);
    return vec3<f32>(y) + (c - vec3<f32>(y)) * f;
}

// ---------- 第二批工具（tools.rs） ----------

// 一层的系数在 table 里的布局（Tools::gpu_block），都从 l.tools 算起
const T_TINT: u32 = 0u;
const T_BW: u32 = 1u;
const T_RANGE: u32 = 2u;
const T_SPLIT: u32 = 14u;
const T_GRAIN_CELL: u32 = 18u;
const T_GRAIN_WEIGHT: u32 = 20u;
const T_HUE: u32 = 24u;
const HUE_STEPS: u32 = 1024u;
const T_CURVE: u32 = 4124u;
const T_CURVE_LEN: u32 = 1028u;
const CURVE_STEPS: u32 = 1024u;

const TINT_GREEN: f32 = 0.12;
const TINT_RED_BLUE: f32 = 0.2526686;
const TINT_RANGE: f32 = 0.5;
const TINT_END: f32 = 0.2177;
const VIVID: f32 = 0.1;
const GRADE_BLACK: f32 = 0.25;

const LMS0 = vec3<f32>(0.6167558, 0.3601984, 0.02304581);
const LMS1 = vec3<f32>(0.26513306, 0.6358394, 0.09902757);
const LMS2 = vec3<f32>(0.10010263, 0.20390652, 0.69599085);
const RGB0 = vec3<f32>(2.1399067, -1.2463895, 0.10648278);
const RGB1 = vec3<f32>(-0.88473583, 2.163231, -0.2784951);
const RGB2 = vec3<f32>(-0.04857375, -0.45450314, 1.5030769);
const LAB0 = vec3<f32>(0.21045426, 0.7936178, -0.004072047);
const LAB1 = vec3<f32>(1.9779985, -2.4285922, 0.4505937);
const LAB2 = vec3<f32>(0.025904025, 0.78277175, -0.8086758);

fn ramp(x: f32, start: f32, inv: f32) -> f32 {
    let t = clamp((x - start) * inv, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn shadow_tint(t: u32, c: vec3<f32>) -> vec3<f32> {
    let y = lum(c);
    if (y >= TINT_END) {
        return c;
    }
    let g = powf(max(y, 0.0), 1.0 / GAMMA);
    let w = 1.0 - ramp(g, 0.0, 1.0 / TINT_RANGE);
    if (w <= 0.0) {
        return c;
    }
    let k = table[t + T_TINT] * w;
    return c * vec3<f32>(1.0 + k * TINT_RED_BLUE, 1.0 - k * TINT_GREEN, 1.0 + k * TINT_RED_BLUE);
}

// CurveTable::apply：前三个数是（有没有、c = 1 处的输出、斜率），后面是表
fn curve_channel(t: u32, c: f32) -> f32 {
    if (table[t] == 0.0) {
        return c;
    }
    let v = t + 3u;
    if (c <= 0.0) {
        return table[v] * table[v] + c;
    }
    if (c >= 1.0) {
        return max(table[t + 1u] + (c - 1.0) * table[t + 2u], 0.0);
    }
    let u = sqrt(c) * f32(CURVE_STEPS);
    let i = min(u32(u), CURVE_STEPS - 1u);
    let a = table[v + i];
    let b = table[v + i + 1u];
    let r = a + (b - a) * (u - f32(i));
    return r * r;
}

fn curve(t: u32, c: vec3<f32>) -> vec3<f32> {
    let k = t + T_CURVE;
    return vec3<f32>(
        curve_channel(k, c.x),
        curve_channel(k + T_CURVE_LEN, c.y),
        curve_channel(k + 2u * T_CURVE_LEN, c.z),
    );
}

fn cbrt(x: f32) -> f32 {
    let a = abs(x);
    if (!(a > 1e-30)) {
        return 0.0;
    }
    var y = bitcast<f32>(bitcast<u32>(a) / 3u + 0x2a5137a0u);
    for (var i = 0; i < 2; i = i + 1) {
        let y3 = y * y * y;
        y = y * ((y3 + 2.0 * a) / (2.0 * y3 + a));
    }
    if (x < 0.0) {
        return -y;
    }
    return y;
}

fn to_lab(c: vec3<f32>) -> vec3<f32> {
    let m = vec3<f32>(cbrt(dot(LMS0, c)), cbrt(dot(LMS1, c)), cbrt(dot(LMS2, c)));
    return vec3<f32>(dot(LAB0, m), dot(LAB1, m), dot(LAB2, m));
}

fn from_lab(p: vec3<f32>) -> vec3<f32> {
    if (p.y == 0.0 && p.z == 0.0) {
        return vec3<f32>(p.x * p.x * p.x);
    }
    let m = vec3<f32>(
        p.x + 0.3963378 * p.y + 0.21580376 * p.z,
        p.x - 0.10556134 * p.y - 0.06385417 * p.z,
        p.x - 0.089484185 * p.y - 1.2914855 * p.z,
    );
    let v = m * m * m;
    return vec3<f32>(dot(RGB0, v), dot(RGB1, v), dot(RGB2, v));
}

fn diamond(a: f32, b: f32) -> f32 {
    let s = abs(a) + abs(b);
    if (!(s > 1e-12)) {
        return 0.0;
    }
    let r = b / s;
    if (a < 0.0) {
        return 2.0 - r;
    }
    if (b >= 0.0) {
        return r;
    }
    return 4.0 + r;
}

fn hue_entry(t: u32, i: u32) -> vec4<f32> {
    let k = t + T_HUE + i * 4u;
    return vec4<f32>(table[k], table[k + 1u], table[k + 2u], table[k + 3u]);
}

fn hue_at(t: u32, a: f32, b: f32) -> vec4<f32> {
    let p = diamond(a, b) * (f32(HUE_STEPS) / 4.0);
    let i = min(u32(p), HUE_STEPS - 1u);
    let u = hue_entry(t, i);
    return u + (hue_entry(t, i + 1u) - u) * (p - f32(i));
}

fn vivid(p: vec3<f32>) -> f32 {
    return ramp(sqrt(p.y * p.y + p.z * p.z) / max(p.x, 0.2), 0.0, 1.0 / VIVID);
}

fn grade_range(t: u32, i: u32) -> vec3<f32> {
    let k = t + T_RANGE + i * 3u;
    return vec3<f32>(table[k], table[k + 1u], table[k + 2u]);
}

// Tools::lab：HSL → 黑白 → 颜色分级
fn lab_tools(flags: u32, t: u32, c: vec3<f32>) -> vec3<f32> {
    var p = to_lab(c);
    var touched = false;
    if ((flags & FLAG_HSL) != 0u) {
        let h = hue_at(t, p.y, p.z);
        if (h.x != 1.0 || h.y != 0.0 || h.z != 0.0) {
            let k = 1.0 + h.z * vivid(p);
            p = vec3<f32>(p.x, p.y * h.x - p.z * h.y, p.y * h.y + p.z * h.x) * k;
            touched = true;
        }
    }
    if ((flags & FLAG_BW) != 0u) {
        let amount = table[t + T_BW];
        let k = 1.0 + hue_at(t, p.y, p.z).w * vivid(p) * amount;
        let keep = 1.0 - amount;
        p = vec3<f32>(p.x * k, p.y * k * keep, p.z * k * keep);
        touched = true;
    }
    if ((flags & FLAG_GRADING) != 0u) {
        let x = clamp(p.x, 0.0, 1.0);
        let s = t + T_SPLIT;
        let low = ramp(x, table[s], table[s + 1u]);
        let high = ramp(x, table[s + 2u], table[s + 3u]);
        let sum = (1.0 - low) * grade_range(t, 0u) + (low - high) * grade_range(t, 1u) + high * grade_range(t, 2u)
            + grade_range(t, 3u);
        if (sum.z != 0.0) {
            p = p * exp2(sum.z);
        }
        let fade = ramp(p.x, 0.0, 1.0 / GRADE_BLACK);
        p = vec3<f32>(p.x, p.y + fade * sum.x, p.z + fade * sum.y);
        touched = true;
    }
    if (touched) {
        return from_lab(p);
    }
    return c;
}

fn grain_hash(x: i32, y: i32, seed: u32) -> f32 {
    var h = (bitcast<u32>(x) * 0x9e3779b1u + bitcast<u32>(y) * 0x85ebca77u) ^ seed;
    h = (h ^ (h >> 16u)) * 0x85ebca6bu;
    h = (h ^ (h >> 13u)) * 0xc2b2ae35u;
    h = h ^ (h >> 16u);
    return (f32(h >> 8u) * (2.0 / 16777216.0) - 1.0) * 1.7320508;
}

fn spline(t: f32) -> vec3<f32> {
    return vec3<f32>(0.5 * (1.0 - t) * (1.0 - t), 0.75 - (t - 0.5) * (t - 0.5), 0.5 * t * t);
}

fn grain_field(x: f32, y: f32, inv: f32, turn: vec2<f32>, seed: u32) -> f32 {
    let u = (x * turn.x + y * turn.y) * inv;
    let v = (y * turn.x - x * turn.y) * inv;
    let fu = floor(u);
    let fv = floor(v);
    let wu = spline(u - fu);
    let wv = spline(v - fv);
    let iu = i32(fu);
    let iv = i32(fv);
    var sum = 0.0;
    for (var j = 0; j < 3; j = j + 1) {
        let row = vec3<f32>(
            grain_hash(iu - 1, iv + j - 1, seed),
            grain_hash(iu, iv + j - 1, seed),
            grain_hash(iu + 1, iv + j - 1, seed),
        );
        sum = sum + wv[j] * dot(wu, row);
    }
    return sum / sqrt(dot(wu, wu) * dot(wv, wv));
}

// GrainView::apply
fn grain(t: u32, c: vec3<f32>, u: f32, v: f32) -> vec3<f32> {
    let y = lum(c);
    if (!(y > 0.0 && y < 1.0)) {
        return c;
    }
    let px = floor(u * view.size.x + 0.01);
    let py = floor(v * view.size.y + 0.01);
    let w = t + T_GRAIN_WEIGHT;
    var n = table[w] * grain_field(px, py, table[t + T_GRAIN_CELL], vec2<f32>(0.8910065, 0.4539905), 0x5a170b2du);
    if (table[w + 1u] != 0.0) {
        n = n + table[w + 1u] * grain_hash(i32(px), i32(py), 0x1c4e93f7u);
    }
    if (table[w + 2u] != 0.0) {
        n = n + table[w + 2u] * grain_field(px, py, table[t + T_GRAIN_CELL + 1u], vec2<f32>(0.70710677, -0.70710677), 0x7d316ac5u);
    }
    let g = powf(y, 1.0 / GAMMA);
    return c * (powf(max(g + n * 4.0 * g * (1.0 - g), 0.0), GAMMA) / y);
}

fn adjust_pixel(l: Layer, rgb: vec3<f32>) -> vec3<f32> {
    var c = rgb;
    if ((l.flags & FLAG_WB) != 0u) {
        c = vec3<f32>(dot(l.wb0.xyz, c), dot(l.wb1.xyz, c), dot(l.wb2.xyz, c));
    }
    if ((l.flags & FLAG_TINT) != 0u) {
        c = shadow_tint(l.tools, c);
    }
    if ((l.flags & FLAG_TONE) != 0u) {
        c = c * l.gain;
        let y = lum(c);
        let g = powf(max(y, 0.0), 1.0 / GAMMA);
        let y2 = powf(max(tone_curve(l, g), 0.0), GAMMA);
        if (y > 1e-6) {
            c = c * (y2 / y);
        } else {
            c = c + vec3<f32>(y2 - y);
        }
    }
    if ((l.flags & FLAG_CURVE) != 0u) {
        c = curve(l.tools, c);
    }
    if ((l.flags & FLAG_COLOR) != 0u) {
        c = color_pixel(l, c);
    }
    if ((l.flags & FLAG_LAB) != 0u) {
        c = lab_tools(l.flags, l.tools, c);
    }
    return c;
}

// ---------- 混合（blend.rs） ----------

fn enc(v: f32) -> f32 {
    return srgb_encode(max(v, 0.0));
}

fn set_lum(c0: vec3<f32>, l0: f32) -> vec3<f32> {
    let c = c0 + vec3<f32>(l0 - lum(c0));
    let l = lum(c);
    let n = min(c.x, min(c.y, c.z));
    if (n < 0.0 && l - n > 1e-9) {
        let k = l / (l - n);
        return vec3<f32>(l) + (c - vec3<f32>(l)) * k;
    }
    return c;
}

fn soft_light(b: f32, s: f32) -> f32 {
    if (s <= 0.5) {
        return b - (1.0 - 2.0 * s) * b * (1.0 - b);
    }
    var d: f32;
    if (b <= 0.25) {
        d = ((16.0 * b - 12.0) * b + 4.0) * b;
    } else {
        d = sqrt(b);
    }
    return b + (2.0 * s - 1.0) * (d - b);
}

fn blend_encoded(mode: u32, b: f32, s: f32) -> f32 {
    var eb = enc(b);
    var es = enc(s);
    if (mode == 1u) {
        return srgb_decode(eb * es);
    }
    eb = min(eb, 1.0);
    es = min(es, 1.0);
    var r: f32;
    if (mode == 2u) {
        r = eb + es - eb * es;
    } else if (mode == 3u) {
        if (eb <= 0.5) {
            r = 2.0 * eb * es;
        } else {
            r = 1.0 - 2.0 * (1.0 - eb) * (1.0 - es);
        }
    } else {
        r = soft_light(eb, es);
    }
    return srgb_decode(r);
}

fn blend(mode: u32, b: vec3<f32>, s: vec3<f32>) -> vec3<f32> {
    switch mode {
        case 1u, 2u, 3u, 4u: {
            return vec3<f32>(blend_encoded(mode, b.x, s.x), blend_encoded(mode, b.y, s.y), blend_encoded(mode, b.z, s.z));
        }
        case 5u: { return min(b, s); }
        case 6u: { return max(b, s); }
        case 7u: { return set_lum(s, lum(b)); }
        case 8u: { return set_lum(b, lum(s)); }
        default: { return s; }
    }
}

// ---------- 取样（mask.rs、source.rs） ----------

fn sample_mask(i: u32, u: f32, v: f32) -> f32 {
    let m = info[i];
    let w = i32(m.y);
    let h = i32(m.z);
    let x = u * f32(w) - 0.5;
    let y = v * f32(h) - 0.5;
    let fx = floor(x);
    let fy = floor(y);
    let tx = x - fx;
    let ty = y - fy;
    let x0 = i32(fx);
    let y0 = i32(fy);
    let xa = u32(clamp(x0, 0, w - 1));
    let xb = u32(clamp(x0 + 1, 0, w - 1));
    let ya = u32(clamp(y0, 0, h - 1));
    let yb = u32(clamp(y0 + 1, 0, h - 1));
    let a = masks[m.x + ya * u32(w) + xa];
    let b = masks[m.x + ya * u32(w) + xb];
    let c = masks[m.x + yb * u32(w) + xa];
    let d = masks[m.x + yb * u32(w) + xb];
    let top = a + (b - a) * tx;
    let bottom = c + (d - c) * tx;
    return top + (bottom - top) * ty;
}

fn sample_pixels(i: u32, u: f32, v: f32) -> vec4<f32> {
    let m = info[i];
    let w = i32(m.y);
    let h = i32(m.z);
    let x = u * f32(w) - 0.5;
    let y = v * f32(h) - 0.5;
    let fx = floor(x);
    let fy = floor(y);
    let tx = x - fx;
    let ty = y - fy;
    let x0 = i32(fx);
    let y0 = i32(fy);
    let xa = u32(clamp(x0, 0, w - 1));
    let xb = u32(clamp(x0 + 1, 0, w - 1));
    let ya = u32(clamp(y0, 0, h - 1));
    let yb = u32(clamp(y0 + 1, 0, h - 1));
    let a = pixels[m.x + ya * u32(w) + xa];
    let b = pixels[m.x + ya * u32(w) + xb];
    let c = pixels[m.x + yb * u32(w) + xa];
    let d = pixels[m.x + yb * u32(w) + xb];
    let top = a + (b - a) * tx;
    let bottom = c + (d - c) * tx;
    return top + (bottom - top) * ty;
}

// ---------- 输出（output.rs） ----------

// x^y（x > 0），与 output.rs 的 pow_ 相同
fn pow_pos(x: f32, y: f32) -> f32 {
    return exp2(y * log2(x));
}

// 中性显示曲线的亮度曲线 f（NeutralLook::tone）
fn tone(x: f32) -> f32 {
    if (!(x > 0.0)) {
        return 0.0;
    }
    if (x <= 1.0) {
        return pow_pos(x, view.look_a) * pow_pos(pow_pos(x, view.look_ad) + view.look_k, view.look_neg_inv_d);
    }
    return pow_pos(1.0 + view.look_k * pow_pos(x, -view.look_ad), view.look_neg_inv_d);
}

// NeutralLook::apply：rgb 是工作空间的线性值，out_lin 是它在输出空间的线性 RGB
fn neutral_look(rgb: vec3<f32>, out_lin: vec3<f32>) -> vec3<f32> {
    let y = lum(rgb);
    if (!(y > 0.0)) {
        return vec3<f32>(0.0);
    }
    let f = tone(y * view.look_gain);
    var t = out_lin * (f / y);
    let m = max(t.x, max(t.y, t.z));
    let room = max(1.0 - f, 1e-6);
    if (m - f > view.look_knee * room) {
        // 与 NeutralLook::apply 同一个合并式：r = soften(e) / e，只做一次除法
        let d = m - f;
        let kk = view.look_knee;
        let r = room * (d - kk * kk * room) / (d * ((1.0 - 2.0 * kk) * room + d));
        t = vec3<f32>(f) + (t - vec3<f32>(f)) * r;
    }
    return t;
}

fn lookup(c: u32, x: f32) -> f32 {
    let n = view.curve_size;
    let u = sqrt(clamp(x, 0.0, 1.0)) * f32(n - 1u);
    let i = min(u32(u), n - 2u);
    let t = u - f32(i);
    let a = table[c * n + i];
    let b = table[c * n + i + 1u];
    return a + (b - a) * t;
}

fn cube_at(r: u32, g: u32, b: u32) -> vec3<f32> {
    let n = view.cube_size;
    let k = ((b * n + g) * n + r) * 4u;
    return vec3<f32>(table[k], table[k + 1u], table[k + 2u]);
}

// OutputTransform::encode_look：raw_look 时先截断再加中性显示曲线
fn encode(rgb_in: vec3<f32>, raw_look: bool) -> vec3<f32> {
    var rgb = rgb_in;
    if (raw_look) {
        rgb = clamp(rgb, vec3<f32>(-1e30), vec3<f32>(1e30));
    }
    var l = vec3<f32>(dot(view.out_m0.xyz, rgb), dot(view.out_m1.xyz, rgb), dot(view.out_m2.xyz, rgb));
    if (raw_look) {
        l = neutral_look(rgb, l);
    }
    if (view.out_kind == 0u) {
        return vec3<f32>(lookup(0u, l.x), lookup(1u, l.y), lookup(2u, l.z));
    }
    let n = view.cube_size;
    let p = sqrt(clamp(l, vec3<f32>(0.0), vec3<f32>(1.0))) * f32(n - 1u);
    let i = min(vec3<u32>(p), vec3<u32>(n - 2u));
    let t = p - vec3<f32>(i);
    let c00 = mix(cube_at(i.x, i.y, i.z), cube_at(i.x + 1u, i.y, i.z), t.x);
    let c10 = mix(cube_at(i.x, i.y + 1u, i.z), cube_at(i.x + 1u, i.y + 1u, i.z), t.x);
    let c01 = mix(cube_at(i.x, i.y, i.z + 1u), cube_at(i.x + 1u, i.y, i.z + 1u), t.x);
    let c11 = mix(cube_at(i.x, i.y + 1u, i.z + 1u), cube_at(i.x + 1u, i.y + 1u, i.z + 1u), t.x);
    return mix(mix(c00, c10, t.y), mix(c01, c11, t.y), t.z);
}

// ---------- 主程序（pipeline.rs） ----------

fn layer_pixel(l: Layer, below: vec3<f32>, u: f32, v: f32) -> vec3<f32> {
    var amount = l.opacity;
    if (l.mask != NO_MASK) {
        amount = amount * sample_mask(l.mask, u, v);
    }
    if (amount <= 0.0) {
        return below;
    }
    var top: vec3<f32>;
    if ((l.flags & FLAG_PIXELS) != 0u) {
        let lu = dot(l.place0.xyz, vec3<f32>(u, v, 1.0));
        let lv = dot(l.place1.xyz, vec3<f32>(u, v, 1.0));
        if (lu < 0.0 || lu > 1.0 || lv < 0.0 || lv > 1.0) {
            return below;
        }
        let p = sample_pixels(l.pixels, lu, lv);
        amount = amount * clamp(p.w, 0.0, 1.0);
        top = p.xyz;
    } else {
        top = adjust_pixel(l, below);
        if ((l.flags & FLAG_GRAIN) != 0u) {
            top = grain(l.tools, top, u, v);
        }
    }
    if (amount <= 0.0) {
        return below;
    }
    let r = blend(l.blend, below, top);
    return below + (r - below) * min(amount, 1.0);
}

@compute @workgroup_size(8, 8)
fn render(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= view.width || id.y >= view.height) {
        return;
    }
    let i = id.y * view.width + id.x;
    let p = src[i];
    let u = view.region.x + (f32(id.x) + 0.5) / f32(view.width) * view.region.z;
    let v = view.region.y + f32(id.y) / f32(view.height) * view.region.w + 0.5 / f32(view.height) * view.region.w;
    var c = p.xyz;
    for (var k = 0u; k < view.layer_count; k = k + 1u) {
        c = layer_pixel(layers[k], c, u, v);
    }
    dst[i] = vec4<f32>(encode(c, view.raw_look != 0u), clamp(p.w, 0.0, 1.0));
}
