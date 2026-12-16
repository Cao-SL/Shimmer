// 与 cpu.rs 一一对应，两边必须同步修改。

struct Resize {
    src_len: u32,
    dst_len: u32,
    // 本次输入、输出在整图中的起始行（只有竖向用到）
    src_first: u32,
    dst_first: u32,
    src_rows: u32,
    rows: u32,
    width: u32,
    _pad: u32,
}

struct Shade {
    gain: f32,
    slope: f32,
    sat: f32,
    _pad: f32,
}

struct Size {
    width: u32,
    rows: u32,
    _pad0: u32,
    _pad1: u32,
}

const MID_GREY: f32 = 0.18;
const MAX_LINEAR: f32 = 65504.0;
// 这两个上下限的作用见 cpu.rs 的 develop_pixel
const BLACK_FLOOR: f32 = 1e-12;
const CURVE_MAX: f32 = 8.0;

@group(0) @binding(0) var<uniform> resize: Resize;
@group(0) @binding(1) var<storage, read> src: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> dst: array<vec4f>;

@group(0) @binding(3) var<storage, read_write> packed: array<u32>;
@group(0) @binding(4) var<uniform> size: Size;
@group(0) @binding(5) var<uniform> shade: Shade;

// 着色器里对 NaN 的比较不可靠，所以用整数位判断
fn load(i: u32) -> vec3f {
    let v = src[i].rgb;
    let bad = (bitcast<vec3u>(v) & vec3u(0x7f800000u)) == vec3u(0x7f800000u);
    return clamp(select(v, vec3f(0.0), bad), vec3f(0.0), vec3f(MAX_LINEAR));
}

// 目标像素 d 覆盖源像素 i 的比例。坐标都乘了 dst_len，用整数算，没有舍入
fn weight(i: u32, d: u32) -> f32 {
    let lo = max(i * resize.dst_len, d * resize.src_len);
    let hi = min((i + 1u) * resize.dst_len, (d + 1u) * resize.src_len);
    return f32(hi - lo) / f32(resize.src_len);
}

@compute @workgroup_size(8, 8)
fn resize_h(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= resize.dst_len || id.y >= resize.rows { return; }
    var sum = vec3f(0.0);
    let row = id.y * resize.src_len;
    let end = (id.x + 1u) * resize.src_len;
    for (var i = id.x * resize.src_len / resize.dst_len; i * resize.dst_len < end; i++) {
        sum += load(row + i) * weight(i, id.x);
    }
    dst[id.y * resize.dst_len + id.x] = vec4f(sum, 1.0);
}

// 输入分段时，同一个输出会分几次累加
@compute @workgroup_size(8, 8)
fn resize_v(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= resize.width || id.y >= resize.rows { return; }
    let d = resize.dst_first + id.y;
    let o = id.y * resize.width + id.x;
    var sum = dst[o].rgb;
    let end = (d + 1u) * resize.src_len;
    let last = resize.src_first + resize.src_rows;
    for (var i = max(d * resize.src_len / resize.dst_len, resize.src_first); i < last && i * resize.dst_len < end; i++) {
        sum += src[(i - resize.src_first) * resize.width + id.x].rgb * weight(i, d);
    }
    dst[o] = vec4f(sum, 1.0);
}

fn srgb_encode(v: vec3f) -> vec3f {
    let hi = 1.055 * pow(max(v, vec3f(0.0031308)), vec3f(1.0 / 2.4)) - 0.055;
    return select(hi, v * 12.92, v <= vec3f(0.0031308));
}

@compute @workgroup_size(8, 8)
fn develop(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= size.width || id.y >= size.rows { return; }
    let i = id.y * size.width + id.x;
    // 曝光
    let x = max(load(i) * shade.gain, vec3f(BLACK_FLOOR));
    // 曲线
    let c = min(MID_GREY * pow(x / MID_GREY, vec3f(shade.slope)), vec3f(CURVE_MAX));
    // 饱和度
    let luma = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let s = clamp(luma + (c - luma) * shade.sat, vec3f(0.0), vec3f(1.0));
    let q = vec3u(srgb_encode(s) * 255.0 + 0.5);
    packed[i] = q.r | (q.g << 8u) | (q.b << 16u) | (255u << 24u);
}
