// Lens optics adapted from Rune's rune-fx (shaders/distort.wgsl).
// Spectral dispersion and rim lighting follow Glisse (https://github.com/0kzh/glisse).
//
// MIT License
//
// Copyright (c) 2026 Anomaly
// Copyright (c) 2026 Kelvin Zhang
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

// Frost lifts dark surfaces while keeping light surfaces close to their original brightness.
fn frosted(c: vec3f, k: f32) -> vec3f {
    let l = lum(c);
    let sat = max(mix(vec3f(l), c, 1.0 + 0.9 * k), vec3f(0.0));
    let e = to_srgb(sat);
    return to_lin(e * (1.0 - 0.1 * k) + vec3f(0.1 * k));
}

fn lens_sd(c: Ctx, i: Inst, q: vec2f) -> f32 {
    let da = sd_rrect(q, c.half, c.r);
    if (i.p3.z <= 0.0) { return da; }
    let cb = i.p3.xy + i.p3.zw * 0.5 - c.c;
    let db = sd_rrect(q - cb, i.p3.zw * 0.5, i.p2.w);
    return mix(smin(da, db, i.p2.z), db, i.shape.w);
}

const LENS_SOFT: f32 = 0.35;
// Smooth the nearest-edge transitions without flattening the rim of rounded corners.
// A pair of merging lenses already has a smooth union.
fn lens_depth(c: Ctx, i: Inst, q: vec2f) -> f32 {
    let exact = -lens_sd(c, i, q);
    if (i.p3.z > 0.0) { return exact; }
    let k = max(i.p0.x * LENS_SOFT, 0.5);
    let e = vec4f(c.half.x + q.x, c.half.x - q.x, c.half.y + q.y, c.half.y - q.y);
    let m = min(min(e.x, e.y), min(e.z, e.w));
    let w = exp(-(e - vec4f(m)) / k);
    let soft = m - k * log(w.x + w.y + w.z + w.w);
    return min(exact, soft);
}

// Thin-surface optics (psychopomp math/optics.rs): sideways travel per unit depth through a surface
// whose tilt rises from vertical at the rim to flat (superellipse bevel, power 3).
fn bend_at(t: f32) -> f32 {
    let u = clamp(1.0 - t, 0.0, 0.9999);
    let pw = 3.0;
    let slope = pow(u, pw - 1.0) * pow(max(1.0 - pow(u, pw), 1e-6), 1.0 / pw - 1.0);
    let tilt = atan(min(slope, 1e4));
    let bent = asin(sin(tilt) / 1.5);
    return tan(tilt - bent);
}

fn departure(p: vec2f, scale: f32) -> vec4f {
    return bd_lin(textureSampleLevel(source, samp, p * scale / g.viewport, 0.0));
}

// The front separates two scenes. Ahead of it keep the last dancing frame;
// behind the wake leave the live, undistorted workbench untouched.
fn water(i: Inst, c: Ctx) -> vec4f {
    if (c.reduced) { return vec4f(0.0); }
    let t = clamp(c.t, 0.0, 1.0);
    let rel = c.p - i.aux.xy;
    let r = length(rel);
    let normal = rel / max(r, 0.001);
    let travel = mix(-0.36 * i.p0.y, i.p0.x, 1.0 - pow(1.0 - t, 1.32));
    let d = (r - travel) / (i.p0.y * (0.72 + t * 0.53));
    if (d < -4.6) { return vec4f(0.0); }
    if (d > 1.25 || t == 0.0) { return departure(c.p, c.scale); }

    let envelope = smoothstep(0.0, 0.085, t) * (1.0 - smoothstep(0.56, 1.0, t))
        * smoothstep(0.0, i.p0.y * 0.6, r);
    let wake = exp(-max(-d, 0.0) * 0.88 - pow(max(d, 0.0), 2.0) * 4.4)
        * smoothstep(-4.6, -3.35, d) * (1.0 - smoothstep(0.78, 1.25, d));
    let phase = 4.15 * d - 0.28 * d * d;
    let slope = wake * sin(phase) * envelope;
    let p = c.p + normal * i.p0.z * slope;
    let fringe = normal * i.p0.w * slope;
    let outer = departure(p, c.scale);
    let inner = bd(p, c.scale);
    let reveal = 1.0 - smoothstep(-0.52, 0.36, d);
    let scene = mix(outer, vec4f(bd(p + fringe, c.scale).r, inner.g, bd(p - fringe, c.scale).b, inner.a), reveal);
    let light = 0.5 + 0.5 * dot(normal, vec2f(-0.55, -0.835));
    let caustic = pow(max(cos(phase + 0.5), 0.0), 8.0);
    let brightness = dot(scene.rgb, vec3f(0.2126, 0.7152, 0.0722));
    let sheen = mix(0.24, 1.0, smoothstep(0.02, 0.55, brightness));
    let gleam = wake * envelope * sheen * (caustic * (0.11 + 0.28 * light) + 0.028);
    let refracted = scene.rgb * (1.0 - 0.16 * abs(slope) + slope * (light - 0.5) * 0.21);
    return vec4f(mix(refracted, vec3f(0.85, 0.97, 1.0) * scene.a, gleam), scene.a);
}

fn shade(i: Inst, px: vec2f) -> vec4f {
    let c = ctx(i, px);
    if (c.variant == 1) { return water(i, c); }
    let s = c.scale;

    let d = lens_sd(c, i, c.q);
    let presence = i.p1.x;
    let e = 0.5;
    let coverage = clamp(0.5 - d * s, 0.0, 1.0);
    // Drop shadow + contact (outside), scaled by presence: glass materialises by lensing.
    let sd = lens_sd(c, i, c.q - vec2f(0.0, 5.0 * presence));
    let fall = exp(-pow(max(sd + 2.0, 0.0), 2.0) / (2.0 * 9.0 * 9.0));
    let contact = exp(-pow(max(d, 0.0), 2.0) / 6.0);
    let dark = min(i.p1.z * presence * (0.55 * fall + 0.45 * contact), 1.0) * (1.0 - coverage);
    if (coverage <= 0.0) {
        return vec4f(0.0, 0.0, 0.0, dark);
    }
    let depth = -d;
    let bevel = max(i.p0.x, 0.5);
    // Refraction follows the smooth depth; its slope fades to nothing where opposite edges
    // balance, so the bend does too instead of flipping across the middle.
    let soft = lens_depth(c, i, c.q);
    let slope = vec2f(
        lens_depth(c, i, c.q + vec2f(e, 0.0)) - lens_depth(c, i, c.q - vec2f(e, 0.0)),
        lens_depth(c, i, c.q + vec2f(0.0, e)) - lens_depth(c, i, c.q - vec2f(0.0, e)),
    ) / (2.0 * e);
    let tt = clamp(soft / bevel, 0.0, 1.0);
    let bend = i.p0.y * bend_at(tt) * presence * min(length(slope), 1.0);
    let mag = mix(1.0, i.p0.w, presence);
    let ctr = c.c;
    let inward = slope / max(length(slope), 1e-5);
    // The light reads the same smooth surface, or the creased normal lights a fold anyway.
    let nrm = -inward;
    let dsp = i.p0.z;
    let local = c.p - ctr;
    let srcg = ctr + (local + inward * bend) / mag;
    let srcr = ctr + (local + inward * bend * (1.0 - dsp)) / mag;
    let srcb = ctr + (local + inward * bend * (1.0 + dsp)) / mag;
    // Seven weighted samples blend wide spectral splits. Subpixel shifts need one sample.
    let spread = inward * bend * dsp / mag;
    let frost = i.p1.y;
    let blurred = frost > 0.0 && i.xf.x > 0.5;
    // Ordinary frosted panes have no dispersion and use the pyramid exclusively.
    let full_blur = blurred && i.xf.y == 1.0 && dsp == 0.0;
    var col: vec3f;
    if (full_blur) {
        col = bdb(srcg, s).rgb;
    } else if (dot(spread, spread) * s * s < 0.04) {
        col = bd(srcg, s).rgb;
    } else {
        let a = bd(srcg - spread, s).rgb;
        let b = bd(srcg - spread * 0.6667, s).rgb;
        let cc = bd(srcg - spread * 0.3333, s).rgb;
        let g = bd(srcg, s).rgb;
        let e2 = bd(srcg + spread * 0.3333, s).rgb;
        let f = bd(srcg + spread * 0.6667, s).rgb;
        let h = bd(srcg + spread, s).rgb;
        col = vec3f(
            (a.r + b.r * 0.6667 + cc.r * 0.3333) * 0.5,
            (b.g * 0.3333 + cc.g * 0.6667 + g.g + e2.g * 0.6667 + f.g * 0.3333) / 3.0,
            (e2.b * 0.3333 + f.b * 0.6667 + h.b) * 0.5,
        );
    }
    if (blurred) {
        // Frosted: the dual-filter pyramid, refracted like the clear image (so the rim still
        // bends and splits), then the material transfer and a static grain against banding.
        if (!full_blur) {
            let blr = vec3f(bdb(srcr, s).r, bdb(srcg, s).g, bdb(srcb, s).b);
            col = mix(col, blr, i.xf.y);
        }
        let k = presence * smoothstep(0.0, 0.6, frost);
        col = frosted(col, k);
        let ip = vec2u(px);
        let n = u01(ip.x + pcg(ip.y + 7u)) - u01(ip.x * 7919u + pcg(ip.y + 31u));
        col = to_lin(max(to_srgb(col) + vec3f(n * 1.6 / 255.0 * k), vec3f(0.0)));
    } else {
        // Rim softening where the page is squeezed into a thin band (+ a small fallback frost
        // when no pyramid was built).
        let rim = bend / max(1.118 * i.p0.y, 1e-3);
        let soften = min(pow(rim, 1.5) * 0.55, 1.0);
        if (soften > 1e-3 || frost > 0.0) {
            let rad = mix(1.2, 10.0, frost);
            let j = ign(px) * TAU;
            var acc = vec3f(0.0);
            for (var k = 0; k < 8; k++) {
                let a = j + f32(k) * 2.39996;
                let rr = rad * sqrt((f32(k) + 0.5) / 8.0);
                acc += bd(srcg + vec2f(cos(a), sin(a)) * rr, s).rgb;
            }
            acc /= 8.0;
            col = mix(col, acc, clamp(max(soften, frost), 0.0, 1.0));
        }
    }
    col = mix(col, col * i.c0.rgb, i.p2.y * presence);
    if (i.c0.a > 0.0) {
        col = mix(col, i.c0.rgb, i.c0.a * presence);
    }
    // Light: sky sheen, crisp specular where the rim faces the light, a fainter counter-line, hairline.
    let la = i.p2.x;
    let L = vec2f(cos(la), sin(la));
    let facing = max(dot(nrm, L), 0.0);
    let away = max(-dot(nrm, L), 0.0);
    let sky = clamp(0.5 - 0.5 * c.q.y / c.half.y, 0.0, 1.0);
    let rimk = i.p1.w;
    let fres = pow(1.0 - tt, 3.0) * 0.05 * (0.25 + 0.75 * sky);
    // Peak just inside the silhouette and let the rim fade over the next point.
    let line = gauss(depth - 0.1, 0.6);
    let glow = gauss(depth - 1.4, 2.4);
    let spec = line * (0.9 * pow(facing, 2.5) + 0.5 * pow(away, 2.5)) + glow * 0.1 * pow(facing, 4.0);
    // On a panel this band is as wide as a hand: keep it to small pieces, where it is a glint.
    let inner = gauss(tt - 0.32, 0.18) * away * away * 0.06 * min(24.0 / bevel, 1.0);
    // Vary the hairline with the light direction.
    let edge = gauss(depth - 0.3, 0.45) * 0.12 * (pow(facing, 2.0) + 0.3 * pow(away, 2.0));
    let light = (0.004 + fres + spec + inner + edge) * presence * rimk;
    col = col * (1.0 - 0.04 * presence) + vec3f(light);
    if (coverage == 1.0 && i.xf.z <= 0.5) {
        return vec4f(col, 1.0);
    }
    let bg = bd(c.p, s);
    let base = bg.rgb * (1.0 - dark);
    let lens = vec4f(mix(base, col, coverage), 1.0);
    if (i.xf.z > 0.5) {
        let veil = i.c0.a * presence * coverage;
        let native = vec4f(i.c0.rgb * veil, veil + dark * (1.0 - veil));
        // Over translucent content, draw only the veil and shadow to avoid applying alpha twice.
        return mix(native, lens, smoothstep(0.95, 1.0, clamp(bg.a, 0.0, 1.0)));
    }
    return lens;
}
