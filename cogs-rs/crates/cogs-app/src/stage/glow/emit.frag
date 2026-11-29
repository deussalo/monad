// Final glow, trail pass. The trail holds four fields (RGBA16F; needs half floats, the height is signed):
//   r = wave height h, g = wave velocity v      (ripple: hits launch rings across the ground)
//   b = metaball potential F                    (lava: each part's soft blob, merging with its neighbours)
//   a = spectral position t, 0 low .. 1 high    (which of the 2-3 palette colours this place is lit with)
// The phosphor analyser trace is drawn fresh in comp at full resolution; it is not in the trail.
//
// Knobs: u_x[0] wave speed (world units/s), u_x[1] wave damping (1/s), u_x[2] hit strength, u_x[3] held-tone
// strength; u_expand blob size (part radii at full level), u_gain blob strength, half_life the blob's memory.
in vec2 v_uv;
out vec4 o;
uniform sampler2D u_prev;
uniform vec2 u_size;
uniform int u_n;
uniform vec4 u_src[32];
// per-source spectral constants precomputed on CPU: (ts, ol, om, oh)
uniform vec4 u_spec[32];
uniform float u_t, u_dt, u_fade, u_diffuse, u_gain, u_expand, u_scale;
uniform float u_x[8];
void main() {
    vec2 tx = 1.0 / u_size;
    vec2 px = v_uv * u_size;
    float dt = min(u_dt, 0.05);
    vec4 P = texture(u_prev, v_uv);
    vec4 n1 = (texture(u_prev, v_uv + vec2(tx.x, 0.0)) + texture(u_prev, v_uv - vec2(tx.x, 0.0))
             + texture(u_prev, v_uv + vec2(0.0, tx.y)) + texture(u_prev, v_uv - vec2(0.0, tx.y))) * 0.25;
    // the wave: a 2 px laplacian stencil (twice the stable speed of a 1 px one at one step per frame), a little
    // viscosity at 1 px to tie the two sub-grids together
    vec2 st = 2.0 * tx;
    float hs = texture(u_prev, v_uv + vec2(st.x, 0.0)).r + texture(u_prev, v_uv - vec2(st.x, 0.0)).r
             + texture(u_prev, v_uv + vec2(0.0, st.y)).r + texture(u_prev, v_uv - vec2(0.0, st.y)).r;
    float h = mix(P.r, n1.r, 0.025), v = mix(P.g, n1.g, 0.05);
    float lap = (hs - 4.0 * P.r) * 0.25;
    // speed follows the machine (world units/s -> buffer px/s), held under the explicit step's limit c*dt/2 <= 0.68
    float c = min(u_x[0] * u_scale, 1.36 / max(dt, 1e-4));
    v += dt * c * c * lap;
    v *= exp(-u_x[1] * dt);
    float F = max(mix(P.b, n1.b, u_diffuse) * u_fade - 0.4 / 255.0, 0.0);
    float t = mix(P.a, n1.a, 0.5);

    float calm = 0.0, kick = 0.0, drive = 0.0, emitF = 0.0, tw = 0.0, tsum = 0.0;
    float minR = 8.0;                                  // far out: rings and blobs stay big enough to resolve and see
    for (int i = 0; i < 32; i++) {
        if (i >= u_n) break;
        vec4 s = u_src[i];
        if (s.w < 0.003) continue;
        vec2 d = px - s.xy;
        float d2 = dot(d, d);
        float R = max(s.z, minR);
        float farR = R * 10.0;
        if (d2 > farR * farR) continue;
        float dist = sqrt(d2);
        vec4 sp = u_spec[i];
        float ts = sp.x;
        float w = (s.w + 0.02) * exp(-dist / (R * 2.0));
        tsum += w * ts; tw += w;
        float reach = max(R, 13.0) * 3.5;
        if (dist > reach) continue;
        float q = dist / R;
        // --- lava: a soft blob by level, wobbling slowly; merges with neighbours by plain addition
        float lvl = pow(clamp(s.w, 0.0, 1.5), 0.8);
        float ang = atan(d.y, d.x);
        float wob = 1.0 + 0.07 * sin(ang * 2.0 + u_t * 1.2 + float(i) * 1.7) + 0.05 * cos(ang * 3.0 - u_t * 0.9 + float(i) * 2.3);
        // far out a blob keeps a floor size (a beacon you can spot), near it follows the part
        float Rb = max(s.z, 13.0) * (0.55 + u_expand * lvl) * wob;
        float u = d2 / max(Rb * Rb, 1.0);
        emitF += (1.0 / (1.0 + u * 2.8)) * smoothstep(3.5, 0.2, u) * (0.25 + 1.05 * lvl) * u_gain * step(0.005, s.w);
        // --- ripple: every push is a zero-mean ring at the rim (equal positive and negative area in 2D)
        float ol = sp.y, om = sp.z, oh = sp.w;
        float rr = dist - R * 0.95;
        float al = rr / (R * 0.22), am = rr / (R * 0.11), ah = rr / max(R * 0.05, 1.2);
        float wide = exp(-al * al) - 0.5 * exp(-al * al * 0.25);
        float mid  = exp(-am * am) - 0.5 * exp(-am * am * 0.25);
        float thin = exp(-ah * ah) - 0.5 * exp(-ah * ah * 0.25);
        kick += ol * 1.6 * wide + om * 1.0 * mid + oh * 1.4 * thin;      // low: wide swell, high: thin flick
        float hz = 1.5 + 4.0 * ts;                                        // held tone: pitched by its spectrum
        drive += sin(6.2831853 * hz * u_t + float(i) * 1.7) * s.w * s.w * mid;
        calm = max(calm, 1.0 - smoothstep(0.55, 0.85, q));
    }
    v += drive * u_x[3] * dt;
    h += dt * v + kick * u_x[2];
    // the inside of each part absorbs (no focusing hot spot on the disc), and so do the screen's edges (no echoes)
    vec2 e = min(px, u_size - px);
    float absorb = 0.4 + 6.0 * calm + 4.0 * (1.0 - smoothstep(0.0, 16.0, min(e.x, e.y)));
    h *= exp(-absorb * dt);
    v *= exp(-absorb * dt);
    F += emitF * dt * 60.0 * 0.14;
    float target = tw > 1e-4 ? tsum / tw : t;
    t = mix(t, target, clamp(dt * 6.0, 0.0, 1.0));
    o = vec4(h, v, F, t);
}
