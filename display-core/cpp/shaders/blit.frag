#version 450
// Opaque blit, the same function as the GL presenter's: optional B<->R swizzle for sources that
// were uploaded as if they were RGBA, alpha forced to one.
layout(set = 0, binding = 0) uniform sampler2D u_tex;
layout(push_constant) uniform Push { float bgr; } pc;
layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 o_color;
void main() {
    vec3 c = texture(u_tex, v_uv).rgb;
    o_color = vec4(mix(c, c.bgr, pc.bgr), 1.0);
}
