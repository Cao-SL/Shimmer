// 曝光与色彩编码。与 cpu.rs 一一对应，两边必须同步修改。

struct Shade {
    gain: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
}

struct Size {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
}

const MAX_LINEAR: f32 = 65504.0;

@group(0) @binding(0) var<storage, read> src: array<vec4f>;
@group(0) @binding(1) var<storage, read_write> packed: array<u32>;
@group(0) @binding(2) var<uniform> size: Size;
@group(0) @binding(3) var<uniform> shade: Shade;

// 着色器里对 NaN 的比较不可靠，所以用整数位判断。与 image.rs 的 sanitize 对应
fn load(i: u32) -> vec3f {
    let v = src[i].rgb;
    let bad = (bitcast<vec3u>(v) & vec3u(0x7f800000u)) == vec3u(0x7f800000u);
    return clamp(select(v, vec3f(0.0), bad), vec3f(0.0), vec3f(MAX_LINEAR));
}

fn srgb_encode(v: vec3f) -> vec3f {
    let hi = 1.055 * pow(max(v, vec3f(0.0031308)), vec3f(1.0 / 2.4)) - 0.055;
    return select(hi, v * 12.92, v <= vec3f(0.0031308));
}

@compute @workgroup_size(8, 8)
fn develop(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= size.width || id.y >= size.height { return; }
    let i = id.y * size.width + id.x;
    // 曝光，然后裁到显示范围
    let v = clamp(load(i) * shade.gain, vec3f(0.0), vec3f(1.0));
    let q = vec3u(srgb_encode(v) * 255.0 + 0.5);
    packed[i] = q.r | (q.g << 8u) | (q.b << 16u) | (255u << 24u);
}
