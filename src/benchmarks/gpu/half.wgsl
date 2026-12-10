enable f16;

@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read_write> destination: array<u32>;

@compute @workgroup_size(64)
fn fp16(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x * 4u;
    let seed = vec4<u32>(source[i], source[i + 1u], source[i + 2u], source[i + 3u]);
    let bias = vec4<f16>((seed & vec4<u32>(63u)) + vec4<u32>(1u)) * 0.00390625h;
    let multiplier = vec4<f16>(0.9921875h, 0.98828125h, 0.984375h, 0.98046875h);
    var value = bias;
    for (var step = 0u; step < 256u; step++) {
        value = fma(value, multiplier, bias);
    }
    let words = bitcast<vec4<u32>>(vec4<f32>(value));
    destination[i] = words.x;
    destination[i + 1u] = words.y;
    destination[i + 2u] = words.z;
    destination[i + 3u] = words.w;
}
