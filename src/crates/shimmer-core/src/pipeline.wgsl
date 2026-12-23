// 三段管线的 GPU 版：一个像素一个线程，从下到上做完所有图层，再做输出段。
// 每个函数与 CPU 版（adjust.rs、blend.rs、mask.rs、source.rs、output.rs、pipeline.rs）逐项对应，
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
    pad1: f32,
    pad2: f32,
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
    pad: u32,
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
@group(0) @binding(6) var<storage, read> table: array<f32>;
@group(0) @binding(7) var<storage, read_write> dst: array<vec4<f32>>;

const LUMA = vec3<f32>(0.2627002, 0.6779981, 0.0593017);
const PIVOT: f32 = 0.45865968;
const GAMMA: f32 = 2.2;
const FLAG_WB: u32 = 1u;
const FLAG_TONE: u32 = 2u;
const FLAG_COLOR: u32 = 4u;
const FLAG_PIXELS: u32 = 8u;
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

fn adjust_pixel(l: Layer, rgb: vec3<f32>) -> vec3<f32> {
    var c = rgb;
    if ((l.flags & FLAG_WB) != 0u) {
        c = vec3<f32>(dot(l.wb0.xyz, c), dot(l.wb1.xyz, c), dot(l.wb2.xyz, c));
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
    if ((l.flags & FLAG_COLOR) != 0u) {
        c = color_pixel(l, c);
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
