
// all four fields blurred together (height for smooth lighting, the potential for the blob's contour)
in vec2 v_uv;
out vec4 o;
uniform sampler2D u_src;
uniform vec2 u_step;
void main() {
    vec4 c = texture(u_src, v_uv) * 0.227027;
    c += (texture(u_src, v_uv + u_step * 1.384615) + texture(u_src, v_uv - u_step * 1.384615)) * 0.316216;
    c += (texture(u_src, v_uv + u_step * 3.230769) + texture(u_src, v_uv - u_step * 3.230769)) * 0.070270;
    o = c;
}
