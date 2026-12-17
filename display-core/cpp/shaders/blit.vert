#version 450
// One triangle covering the target. Vulkan's clip space has y pointing down, so position (0,0)
// is the top-left corner and samples the first row of the source: no flip, unlike the GL blit.
layout(location = 0) out vec2 v_uv;
void main() {
    vec2 pos = vec2(float((gl_VertexIndex << 1) & 2), float(gl_VertexIndex & 2));
    v_uv = pos;
    gl_Position = vec4(pos * 2.0 - 1.0, 0.0, 1.0);
}
