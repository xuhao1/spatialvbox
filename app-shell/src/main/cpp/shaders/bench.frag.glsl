#version 450
layout(location = 0) in vec2 uv;
layout(location = 0) out vec4 color;
layout(push_constant) uniform Params {
    int iterations; // 0 = constant colour used by the readback check
    float time;
} pc;

void main() {
    if (pc.iterations == 0) {
        color = vec4(0.25, 0.5, 0.75, 1.0);
        return;
    }
    // Per-pixel ALU load: an escape-time style loop whose cost scales with `iterations`.
    vec2 c = uv * 3.0 - vec2(2.0, 1.5);
    vec2 z = c;
    float acc = 0.0;
    for (int i = 0; i < pc.iterations; i++) {
        z = vec2(z.x * z.x - z.y * z.y, 2.0 * z.x * z.y) + c + 0.01 * sin(pc.time + float(i));
        acc += exp(-dot(z, z));
        z = clamp(z, -4.0, 4.0);
    }
    color = vec4(fract(acc * 0.1), fract(acc * 0.37), fract(acc * 0.73), 1.0);
}
