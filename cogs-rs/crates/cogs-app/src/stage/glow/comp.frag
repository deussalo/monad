// Final glow, composite (full screen resolution). Three layers, one palette:
//   lava   the merged blobs: a dim body and a neon rim along the potential's contour (threshold u_x[4])
//   ripple the wave rings: crests and focusing lines of the height
//   trace  each part's EQ as a crisp closed waveform round its rim (drawn here, fresh and sharp): 20 Hz..1 kHz
//          mapped smoothly once round 360 deg as the base contour, with 1..20 kHz folded onto it as finer ripples
// Colour is only u_low / u_mid / u_high (snapped toward the nearest stop, so a theme stays 2-3 colours), plus
// white for hot peaks. Tone-mapped by peak, so overlaps keep their colour instead of blowing out.
//
// Knobs: u_x[4] blob threshold, u_x[5] ripple light, u_x[6] trace strength, u_x[7] rim strength; u_spread how far
// a full band throws the trace past the rim (radii), u_core the blob body's fill, u_exposure overall.
in vec2 v_uv;
out vec4 o;
// the blurred light: named apart from the sources' u_src[] (an unset sampler reads texture unit 0, which is it)
uniform sampler2D u_light;
// per-source 1D angular EQ trace precomputed on CPU (512 x 32 RGBA16F): (rNorm, drNorm_dth, energy, absDet)
uniform sampler2D u_trace;
uniform vec2 u_size;
uniform int u_n;
uniform vec4 u_src[32];
// per-source constants precomputed on CPU: (rMin2, rMax2, spT, 0.0)
uniform vec4 u_cinfo[32];
uniform vec3 u_low, u_mid, u_high;
uniform float u_exposure, u_spread, u_core;
uniform float u_x[8];

const float TAU = 6.2831853;

// the palette, snapped: blends between stops are kept short so places read as one of the 2-3 colours
vec3 pal(float t) {
    t = clamp(t, 0.0, 1.0);
    return t < 0.5 ? mix(u_low, u_mid, smoothstep(0.25, 0.75, t * 2.0))
                   : mix(u_mid, u_high, smoothstep(0.25, 0.75, t * 2.0 - 1.0));
}

void main() {
    vec2 tx = 1.0 / u_size;
    vec2 px = v_uv * u_size;
    // one screen pixel in buffer coordinates (u_size is the downscaled screen buffer, comp runs at full screen res)
    float scr = max(max(fwidth(px.x), fwidth(px.y)), 0.125);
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

    // --- trace: per part, a closed continuous EQ waveform round the full 360 deg (not mirrored),
    // evaluated from the CPU-precomputed 1D angular lookup texture u_trace.
    if (u_x[6] > 1e-3) {
        for (int i = 0; i < 32; i++) {
            if (i >= u_n) break;
            vec4 s = u_src[i];
            if (s.w < 0.01) continue;
            vec2 d = px - s.xy;
            float d2 = dot(d, d);
            vec4 ci = u_cinfo[i];
            if (d2 < ci.x || d2 > ci.y) continue;
            float dist = sqrt(d2);

            float row = (float(i) + 0.5) / 32.0;
            // angle once round 0..TAU (0 at the top, clockwise), u in 0..1
            float theta = atan(d.x, -d.y);
            if (theta < 0.0) theta += TAU;
            float u = theta / TAU;

            vec4 tr = texture(u_trace, vec2(u, row));
            float rt = s.z * (1.03 + u_spread * tr.x);
            float dr_dth = s.z * u_spread * tr.y;

            // perpendicular distance keeps the core line uniform on steep ripples; cap the slope factor on the outer
            // halo so steep flanks do not throw radial streaks away from the curve
            float slope = dr_dth / max(rt, 1.0);
            float hyp = sqrt(1.0 + slope * slope);
            float lw = max(1.4 * scr, s.z * 0.0085);
            float xc = (dist - rt) / (hyp * lw);
            float xh = (dist - rt) / (min(hyp, 1.45) * lw);
            float line = exp(-xc * xc) + 0.24 * exp(-xh * xh * 0.11);

            float energy = tr.z;
            float vis = smoothstep(0.015, 0.12, max(s.w, energy));
            float amp = vis * (0.36 + 0.96 * energy) * u_x[6];
            // faint skirt between the rim and the curve so the silhouette reads cleanly
            float skirt = smoothstep(s.z * 0.98, s.z * 1.03, dist) * (1.0 - smoothstep(rt - lw, rt + lw, dist))
                        * (0.04 + 0.09 * energy) * vis * u_x[6];
            // colour each part by its own low / mid / high balance (matching emit's palette weighting), so a loud
            // neighbour never washes its trace out; peaks and fine detail heat subtly toward white
            vec3 tcol = pal(ci.z);
            tcol = mix(tcol, vec3(1.0), clamp(energy * energy * 0.28 + tr.w * 0.48, 0.0, 0.50));
            c += tcol * (line * amp + skirt);
        }
    }

    // hot peaks toward white, then tone-map by the peak channel (colour kept, never blown out to white)
    c *= u_exposure;
    float pk = max(max(c.r, c.g), c.b);
    c = mix(c, vec3(pk), smoothstep(1.2, 3.0, pk) * 0.5);
    c *= (1.0 - exp(-pk)) / max(pk, 1e-4);
    o = vec4(c, 1.0);
}
