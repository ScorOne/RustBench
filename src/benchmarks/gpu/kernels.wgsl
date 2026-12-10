@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read_write> destination: array<u32>;
override memory_rows: u32 = 64u;

@compute @workgroup_size(64)
fn integer(@builtin(global_invocation_id) id: vec3<u32>) {
    integer_lane(id.x);
}

@compute @workgroup_size(32)
fn integer_wg32(@builtin(global_invocation_id) id: vec3<u32>) {
    integer_lane(id.x);
}

@compute @workgroup_size(128)
fn integer_wg128(@builtin(global_invocation_id) id: vec3<u32>) {
    integer_lane(id.x);
}

fn integer_lane(i: u32) {
    var value = source[i];
    for (var step = 0u; step < 256u; step++) {
        value = (value ^ 0x9e3779b9u) * 1664525u;
    }
    destination[i] = value;
}

@compute @workgroup_size(64)
fn fp32(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x * 4u;
    let seed = vec4<u32>(source[i], source[i + 1u], source[i + 2u], source[i + 3u]);
    let bias = vec4<f32>((seed & vec4<u32>(65535u)) + vec4<u32>(1u)) / 262144.0;
    var value = bias;
    let multiplier = vec4<f32>(0.9921875, 0.98828125, 0.984375, 0.98046875);
    for (var step = 0u; step < 256u; step++) {
        value = fma(value, multiplier, bias);
    }
    let words = bitcast<vec4<u32>>(value);
    destination[i] = words.x;
    destination[i + 1u] = words.y;
    destination[i + 2u] = words.z;
    destination[i + 3u] = words.w;
}

@compute @workgroup_size(64)
fn memory_read(@builtin(global_invocation_id) id: vec3<u32>) {
    var sum = 0u;
    for (var row = 0u; row < memory_rows; row++) {
        sum += source[id.x + row * 131072u];
    }
    destination[id.x] = sum;
}

@compute @workgroup_size(64)
fn memory_write(@builtin(global_invocation_id) id: vec3<u32>) {
    // Two-dimensional dispatch keeps each dimension below the portable device limit.
    let i = id.x + id.y * 4096u;
    destination[i] = (i * 1664525u) ^ 0x79b9f4a7u;
}

@compute @workgroup_size(64)
fn matrix(@builtin(global_invocation_id) id: vec3<u32>) {
    let row = id.x / 256u;
    let col = id.x % 256u;
    var sum = 0.0;
    for (var k = 0u; k < 256u; k++) {
        let a = bitcast<f32>(source[row * 256u + k]);
        let b = bitcast<f32>(source[65536u + k * 256u + col]);
        sum = fma(a, b, sum);
    }
    destination[id.x] = bitcast<u32>(sum);
}

@compute @workgroup_size(64)
fn render_sphere(@builtin(global_invocation_id) id: vec3<u32>) {
    let x = (f32(id.x % 512u) - 255.5) / 256.0;
    let y = (f32(id.x / 512u) - 255.5) / 256.0;
    let r2 = x * x + y * y;
    var red = 14u;
    var green = 24u;
    var blue = 32u;
    if r2 < 0.64 {
        let z = sqrt(0.64 - r2);
        let light = clamp((-0.4*x + 0.2*y + 0.9*z) / 0.8, 0.0, 1.0);
        red = u32(15.0 + 60.0 * light);
        green = u32(30.0 + 180.0 * light);
        blue = u32(45.0 + 180.0 * light);
    }
    destination[id.x] = red | (green << 8u) | (blue << 16u) | 0xff000000u;
}
