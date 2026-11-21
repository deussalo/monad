
// Final glow, composite (full screen resolution). Three layers, one palette:
//   lava   the merged blobs: a dim body and a neon rim along the potential's contour (threshold u_x[4])
//   ripple the wave rings: crests and focusing lines of the height
//   trace  each part's spectrum as a crisp radial line round its rim (drawn here, fresh and sharp), in the part's colour
// Colour is only u_low / u_mid / u_high (snapped toward the nearest stop, so a theme stays 2-3 colours), plus
// white for hot peaks. Tone-mapped by peak, so overlaps keep their colour instead of blowing out.
//
// Knobs: u_x[4] blob threshold, u_x[5] ripple light, u_x[6] trace strength, u_x[7] rim strength; u_spread how far
// a full band throws the trace past the rim (radii), u_core the blob body's fill, u_exposure overall.
in vec2 v_uv;
out vec4 o;
// the blurred light: named apart from the sources' u_src[] (an unset sampler reads texture unit 0, which is it)
uniform sampler2D u_light;
uniform sampler2D u_trail;
uniform sampler2D u_bands;
uniform vec2 u_size;
uniform int u_n;
uniform vec4 u_src[32];
uniform vec3 u_low, u_mid, u_high;
uniform float u_exposure, u_gamma, u_spread, u_core;
uniform float u_x[8];
// the palette, snapped: blends between stops are kept short so places read as one of the 2-3 colours
vec3 pal(float t) {
    t = clamp(t, 0.0, 1.0);
    return t < 0.5 ? mix(u_low, u_mid, smoothstep(0.25, 0.75, t * 2.0))
                   : mix(u_mid, u_high, smoothstep(0.25, 0.75, t * 2.0 - 1.0));
}
void main() {
    vec2 tx = 1.0 / u_size;
    vec2 px = v_uv * u_size;
    vec4 B = texture(u_light, v_uv);
    float hr = texture(u_light, v_uv + vec2(tx.x, 0.0)).r, hl = texture(u_light, v_uv - vec2(tx.x, 0.0)).r;
    float hu = texture(u_light, v_uv + vec2(0.0, tx.y)).r, hd = texture(u_light, v_uv - vec2(0.0, tx.y)).r;
    vec3 col = pal(B.a);

    // --- lava
    float F = B.b, th = u_x[4], soft = 0.22;
    float body = smoothstep(th - soft, th + soft, F);
    float rim = smoothstep(th - soft * 1.35, th, F) * (1.0 - smoothstep(th, th + soft * 1.85, F));
    float aura = smoothstep(0.03, th, F) * 0.12;
    vec3 c = col * (aura + body * u_core) + col * rim * u_x[7];

    // --- ripple
    float lap = hr + hl + hu + hd - 4.0 * B.r;
    float relief = max(dot(vec2(hr - hl, hu - hd) * 0.5, vec2(-0.7071, 0.7071)), 0.0) * 2.0;
    float wave = max(B.r, 0.0) * 5.0 + max(-lap, 0.0) * 25.0 + relief;
    c += col * wave * u_x[5];

    // --- trace: per part, the angle picks the band (low at the top, high at the bottom, mirrored), its level
    // pushes the line out from the rim; colour by band through the same palette
    for (int i = 0; i < 32; i++) {
        if (i >= u_n) break;
        vec4 s = u_src[i];
        if (s.w < 0.01) continue;
        vec2 d = px - s.xy;
        float dist = length(d);
        if (dist < s.z * 0.9 || dist > s.z * (1.1 + u_spread) + 3.0) continue;
        float f = abs(atan(d.x, -d.y)) / 3.1415927;
        float b = texture(u_bands, vec2(f, (float(i) + 0.5) / 32.0)).r;
        float m = pow(b, u_gamma);
        float rt = s.z * (1.02 + u_spread * m);
        float x = (dist - rt) / max(s.z * 0.012, 0.3);          // ~1.5 screen px core at 1/4 res
        float line = exp(-x * x) + 0.25 * exp(-x * x * 0.08);   // core + a narrow glow
        float amp = smoothstep(0.02, 0.2, b) * (0.25 + m) * u_x[6];
        // the skirt: faint fill between the rim and the line, so the shape reads as a filled spectrum
        float skirt = smoothstep(s.z * 0.97, s.z * 1.03, dist) * (1.0 - smoothstep(rt - 0.5, rt + 0.5, dist)) * m * 0.12;
        // one colour per part (the place's palette stop); the band shows as the line's reach and brightness,
        // the loudest bands heating toward white
        c += mix(col, vec3(1.0), m * m * 0.35) * (line * amp + skirt * u_x[6]);
    }

    // hot peaks toward white, then tone-map by the peak channel (colour kept, never blown out to white)
    c *= u_exposure;
    float pk = max(max(c.r, c.g), c.b);
    c = mix(c, vec3(pk), smoothstep(1.2, 3.0, pk) * 0.5);
    c *= (1.0 - exp(-pk)) / max(pk, 1e-4);
    o = vec4(c, 1.0);
}
