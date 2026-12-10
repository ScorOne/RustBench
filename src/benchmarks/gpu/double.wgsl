@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read_write> destination: array<vec4<f64>>;

@compute @workgroup_size(64)
fn fp64(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x * 4u;
    let seed = vec4<u32>(source[i], source[i + 1u], source[i + 2u], source[i + 3u]);
    let bias = vec4<f64>((seed & vec4<u32>(65535u)) + vec4<u32>(1u)) / 262144.0lf;
    let scale = vec4<f64>(0.9921875lf, 0.98828125lf, 0.984375lf, 0.98046875lf);
    var value = bias;
    for (var step = 0u; step < 256u; step++) {
        value = value * scale + bias;
    }
    destination[id.x] = value;
}
