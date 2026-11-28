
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
uniform sampler2D u_trail;
uniform sampler2D u_bands;
uniform vec2 u_size;
uniform int u_n;
uniform vec4 u_src[32];
uniform vec3 u_low, u_mid, u_high;
uniform float u_t, u_exposure, u_gamma, u_spread, u_core;
uniform float u_x[8];

const float TAU = 6.2831853;
// ln(1000 / 20) / ln(20000 / 20): where 1 kHz sits along the 20 Hz..20 kHz log-spaced bands texture
const float SPLIT = 0.5663233;
// 12 non-commensurate integer ripple counts per turn spanning 1..20 kHz (higher frequency -> finer ripples)
const float HI_K[12] = float[12](5.0, 7.0, 9.0, 12.0, 15.0, 19.0, 23.0, 27.0, 32.0, 37.0, 42.0, 48.0);

// the palette, snapped: blends between stops are kept short so places read as one of the 2-3 colours
vec3 pal(float t) {
    t = clamp(t, 0.0, 1.0);
    return t < 0.5 ? mix(u_low, u_mid, smoothstep(0.25, 0.75, t * 2.0))
                   : mix(u_mid, u_high, smoothstep(0.25, 0.75, t * 2.0 - 1.0));
}

// one band from u_bands: instant raw attack (.g) with a short tail from smoothed (.r) so fast hats read cleanly
float band(float x, float row, float tail) {
    vec2 v = texture(u_bands, vec2(clamp(x, 0.0, 1.0), row)).rg;
    return max(v.g, v.r * tail);
}

// 20 Hz..1 kHz mapped once round 0..1 with a smooth overlap at the wrap so 1 kHz meets 20 Hz without a seam
float lowRaw(float u, float row) {
    u = fract(u);
    const float W = 0.14;
    float a = band(u * (1.0 - W) * SPLIT, row, 0.85);
    if (u < W) {
        float b = band((1.0 - W + u) * SPLIT, row, 0.85);
        return mix(b, a, smoothstep(0.0, W, u));
    }
    return a;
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

    // --- trace: per part, a closed continuous EQ waveform round the full 360 deg (not mirrored).
    // base(theta) is the smooth periodic 20 Hz..1 kHz contour; detail(theta) folds 1..20 kHz onto it as finer
    // ripples whose angular frequency rises with band frequency, so low-only sound stays smooth and highs add detail.
    if (u_x[6] > 1e-3) {
        for (int i = 0; i < 32; i++) {
            if (i >= u_n) break;
            vec4 s = u_src[i];
            if (s.w < 0.01) continue;
            vec2 d = px - s.xy;
            float dist = length(d);
            if (dist < s.z * 0.85 || dist > s.z * (1.20 + u_spread * 1.95) + 4.0) continue;

            float row = (float(i) + 0.5) / 32.0;
            // angle once round 0..TAU (0 at the top, clockwise), u in 0..1
            float theta = atan(d.x, -d.y);
            if (theta < 0.0) theta += TAU;
            float u = theta / TAU;

            // smooth 5-tap periodic Gaussian on the 20 Hz..1 kHz base, plus its angular slope from the same taps
            float l0  = lowRaw(u, row);
            float lm1 = lowRaw(u - 0.032, row);
            float lp1 = lowRaw(u + 0.032, row);
            float lm2 = lowRaw(u - 0.068, row);
            float lp2 = lowRaw(u + 0.068, row);
            float baseB = 0.30 * l0 + 0.22 * (lm1 + lp1) + 0.13 * (lm2 + lp2);
            float dBaseB_du = 4.3 * (lp1 - lm1) + 5.4 * (lp2 - lm2);
            float baseM = pow(max(baseB, 0.0), u_gamma);
            float dBaseM_dth = (u_gamma * pow(max(baseB, 1e-4), u_gamma - 1.0) * dBaseB_du) / TAU;
            // four low-end quarters give a subtle uniform breath and the part's low vs mid balance
            float q0 = lowRaw(0.15, row), q1 = lowRaw(0.40, row), q2 = lowRaw(0.65, row), q3 = lowRaw(0.88, row);
            float loAvg = 0.25 * (q0 + q1 + q2 + q3);
            float loPow = pow(loAvg, u_gamma);
            float baseShape = 0.80 * baseM + 0.20 * loPow;
            float dBase_dth = 0.80 * dBaseM_dth;

            // 1..20 kHz folded onto the base as periodic integer-cycle ripples; fade ripples smaller than ~4 screen px
            float rtScr = (s.z * (1.03 + u_spread * baseShape)) / scr;
            float det = 0.0;
            float dDet_dth = 0.0;
            float hiSq = 0.0;
            float hiPeak = 0.0;
            for (int j = 0; j < 12; j++) {
                float fj = float(j) / 11.0;
                float bx = mix(SPLIT + 0.015, 0.99, (float(j) + 0.5) / 12.0);
                float h = band(bx, row, 0.80);
                // gate out noise-floor leakage below ~-54 dB so filtered/bass-only parts stay completely smooth
                float hg = smoothstep(0.16, 0.30, h) * h;
                float a = pow(hg, u_gamma * 0.78);
                hiSq += a * a;
                hiPeak = max(hiPeak, a);
                float k = HI_K[j];
                float nyq = smoothstep(2.5, 6.0, TAU * rtScr / k);
                float ampJ = a * 0.20 * mix(1.0, 0.48, fj) * nyq;
                float dir = (j - (j / 2) * 2) == 0 ? 1.0 : -1.0;
                float ph = float(j) * 2.39996 + float(i) * 1.73 + dir * u_t * (0.45 + 0.08 * float(j));
                float ang = k * theta + ph;
                det += ampJ * cos(ang);
                dDet_dth -= ampJ * k * sin(ang);
            }
            float hiRms = sqrt(hiSq / 12.0);
            // soft-bound detail excursion so loud noise stays clean and cohesive, preserving its derivative
            const float DET_LIM = 0.52;
            float thDet = tanh(det / DET_LIM);
            float detC = DET_LIM * thDet;
            float dDetC_dth = dDet_dth * (1.0 - thDet * thDet);

            // lift pure high-frequency sounds slightly off the rim so downward ripples stay outside the disc
            float rNorm = baseShape + 0.46 * hiRms + detC;
            float rt = s.z * (1.03 + u_spread * max(rNorm, -0.02));
            float dr_dth = s.z * u_spread * (dBase_dth + dDetC_dth);

            // perpendicular distance keeps the core line uniform on steep ripples; cap the slope factor on the outer
            // halo so steep flanks do not throw radial streaks away from the curve
            float slope = dr_dth / max(rt, 1.0);
            float hyp = sqrt(1.0 + slope * slope);
            float lw = max(1.4 * scr, s.z * 0.0085);
            float xc = (dist - rt) / (hyp * lw);
            float xh = (dist - rt) / (min(hyp, 1.45) * lw);
            float line = exp(-xc * xc) + 0.24 * exp(-xh * xh * 0.11);

            float energy = max(baseShape, hiPeak * 0.95);
            float vis = smoothstep(0.015, 0.12, max(s.w, energy));
            float amp = vis * (0.36 + 0.96 * energy) * u_x[6];
            // faint skirt between the rim and the curve so the silhouette reads cleanly
            float skirt = smoothstep(s.z * 0.98, s.z * 1.03, dist) * (1.0 - smoothstep(rt - lw, rt + lw, dist))
                        * (0.04 + 0.09 * energy) * vis * u_x[6];
            // colour each part by its own low / mid / high balance (matching emit's palette weighting), so a loud
            // neighbour never washes its trace out; peaks and fine detail heat subtly toward white
            float wl = pow(0.5 * (q0 + q1), u_gamma);
            float wm = pow(0.5 * (q2 + q3), u_gamma) * 1.5;
            float wh = (hiRms * 1.3 + hiPeak * 0.45) * 2.2;
            wl *= wl; wm *= wm; wh *= wh;
            float spT = (0.5 * wm + wh) / (wl + wm + wh + 1e-4);
            vec3 tcol = pal(spT);
            tcol = mix(tcol, vec3(1.0), clamp(energy * energy * 0.28 + abs(detC) * 0.48, 0.0, 0.50));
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
