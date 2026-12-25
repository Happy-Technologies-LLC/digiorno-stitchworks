// Orthographic macro view of the upper side of a piece of embroidery.
// Lighting runs in linear RGB with ACES filmic tone mapping; output is gamma-encoded sRGB for egui.

struct View {
    focus: vec2f,
    half_extent: vec2f,
    right: vec2f,
    tilt: vec2f, // sine, cosine
    cloth: vec3f,
    radius: f32,
    light: vec3f,
    solo: u32,
    fabric: u32, // 0=Linen, 1=Denim, 2=Terry, 3=Velvet, 4=Canvas
    finish: u32, // 0=Rayon, 1=Polyester, 2=Cotton, 3=Metallic
    _pad0: u32,
    _pad1: u32,
}
@group(0) @binding(0) var<uniform> view: View;

fn perpendicular(v: vec2f) -> vec2f {
    return vec2f(-v.y, v.x);
}

fn srgb_to_linear(c: vec3f) -> vec3f {
    let lo = c / 12.92;
    let hi = pow(max((c + 0.055) / 1.055, vec3f(0.0)), vec3f(2.4));
    return select(hi, lo, c <= vec3f(0.04045));
}

fn linear_to_srgb(c: vec3f) -> vec3f {
    let x = clamp(c, vec3f(0.0), vec3f(1.0));
    let lo = x * 12.92;
    let hi = 1.055 * pow(max(x, vec3f(0.00001)), vec3f(1.0 / 2.4)) - 0.055;
    return select(hi, lo, x <= vec3f(0.0031308));
}

fn aces_tonemap(x: vec3f) -> vec3f {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3f(0.0), vec3f(1.0));
}

fn project(p: vec3f) -> vec4f {
    let d = p.xy - view.focus;
    let xy = vec2f(dot(d, view.right),
        dot(d, perpendicular(view.right)) * view.tilt.y + p.z * view.tilt.x);
    // Along each orthographic ray, height increases toward the camera
    // (cos(tilt) > 0). Greater depth wins, with the cloth at zero. Using
    // millimetres also clips buried ends and preserves contact-shadow height.
    return vec4f(xy / view.half_extent, p.z, 1.0);
}

fn hash(p: vec2f) -> f32 {
    let q = fract(p.xyx * vec3f(0.1031, 0.1030, 0.0973));
    let h = q + dot(q, q.yzx + 33.33);
    return fract((h.x + h.y) * h.z);
}

fn ign(pixel: vec2f) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2f(0.06711056, 0.00583715))));
}

fn noise(p: vec2f) -> f32 {
    let a = floor(p);
    let f = smoothstep(vec2f(0.0), vec2f(1.0), fract(p));
    return mix(mix(hash(a), hash(a + vec2f(1, 0)), f.x),
               mix(hash(a + vec2f(0, 1)), hash(a + vec2f(1)), f.x), f.y) - 0.5;
}

struct Cloth {
    @builtin(position) position: vec4f,
    @location(0) world: vec2f,
    @location(1) screen: vec2f,
}

@vertex
fn cloth_vertex(@builtin(vertex_index) index: u32) -> Cloth {
    let corner = array(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3))[index];
    let d = corner * view.half_extent;
    let world = view.focus + d.x * view.right + d.y * perpendicular(view.right) / view.tilt.y;
    return Cloth(vec4f(corner, 0.0, 1.0), world, corner);
}

struct Surface {
    @location(0) color: vec4f,
    @location(1) height: f32,
}

@fragment
fn cloth_color(in: Cloth) -> Surface {
    let p = in.world;
    let eye = vec3f(-perpendicular(view.right) * view.tilt.x, view.tilt.y);
    let light = view.light;
    let half_v = normalize(eye + light);
    var base_lin = srgb_to_linear(mix(view.cloth, vec3f(0.42), 0.05));

    var bump = vec2f(0.0);
    var relief = 0.0;
    var spec_amt = 0.025;
    var spec_pow = 14.0;
    var tint_var = 0.0;

    if view.fabric == 1u {
        // Denim 2x2 diagonal twill with lighter weft peeks.
        let pitch = vec2f(0.28, 0.28);
        let cell = p / pitch + 0.14 * vec2f(noise(p * 1.1), noise(p * 1.2 + 9.3));
        let footprint = max(fwidth(cell.x), fwidth(cell.y));
        let detail = 1.0 - smoothstep(0.24, 0.72, footprint);
        let diag = cell.x + cell.y * 0.85;
        let ridge = sin(6.283185 * diag * 0.5);
        let weft_peek = smoothstep(0.45, 0.92, -ridge) * detail;
        let slub = noise(p * vec2f(4.6, 0.35)) * 0.18 + noise(p * vec2f(0.32, 3.9)) * 0.10;
        bump = vec2f(cos(6.283185 * diag * 0.5), cos(6.283185 * diag * 0.5) * 0.85) * 0.32 * detail;
        relief = (0.16 * ridge + slub) * detail;
        let weft_col = mix(base_lin, vec3f(0.62, 0.65, 0.70), 0.42);
        base_lin = mix(base_lin, weft_col, weft_peek * 0.34);
        spec_amt = 0.03;
    } else if view.fabric == 2u {
        // Terry towel plush looped pile.
        let pitch = vec2f(0.58, 0.62);
        let cell = p / pitch + 0.35 * vec2f(noise(p * 1.8), noise(p * 1.9 + 5.1));
        let footprint = max(fwidth(cell.x), fwidth(cell.y));
        let detail = 1.0 - smoothstep(0.25, 0.80, footprint);
        let f = fract(cell) - 0.5;
        let loop_r = length(f);
        let ring = exp(-16.0 * (loop_r - 0.26) * (loop_r - 0.26));
        let micro = noise(p * 16.0) * 0.22;
        bump = f * (1.15 * ring) * detail;
        relief = (0.34 * (ring - 0.38) + micro) * detail;
        spec_amt = 0.015;
    } else if view.fabric == 3u {
        // Velvet / Felt: soft fine micro-nap with gentle grazing sheen.
        let nap_a = noise(p * 7.5);
        let nap_b = noise(p * 19.0 + 7.3);
        let footprint = max(fwidth(p.x * 7.5), fwidth(p.y * 7.5));
        let detail = 1.0 - smoothstep(0.25, 0.85, footprint);
        bump = vec2f(noise(p * 9.0 + 3.1), noise(p * 9.0 + 17.4)) * 0.24 * detail;
        relief = (0.12 * nap_a + 0.16 * nap_b) * detail;
        let graze = pow(1.0 - clamp(eye.z, 0.0, 1.0), 1.8);
        tint_var = 0.14 * graze;
        spec_amt = 0.012;
    } else if view.fabric == 4u {
        // Heavy basket-weave canvas.
        let pitch = vec2f(0.54, 0.54);
        let wobble = vec2f(noise(p * 0.6), noise(p * 0.65 + 11.2));
        let cell = p / pitch + 0.16 * wobble;
        let footprint = max(fwidth(cell.x), fwidth(cell.y));
        let detail = 1.0 - smoothstep(0.22, 0.72, footprint);
        let strand = cos(3.141593 * cell);
        let warp = smoothstep(-0.22, 0.22, strand.x * strand.y);
        let twin = cos(6.283185 * mix(cell.y, cell.x, warp));
        let profile = mix(abs(strand.y), abs(strand.x), warp);
        let fiber = noise(p * 12.0) * 0.16;
        bump = vec2f(-sin(3.141593 * cell.x), -sin(3.141593 * cell.y)) * 0.34 * detail;
        relief = (0.24 * (profile - 0.58) + 0.09 * twin + fiber) * detail;
        spec_amt = 0.022;
    } else {
        // 0: Fine natural Linen weave with organic slubs and normal-lit warp/weft.
        let pitch = vec2f(0.32, 0.35);
        let wobble = vec2f(noise(p * 0.74), noise(p * 0.81 + 14.7));
        let cell = p / pitch + 0.28 * wobble + 0.085 * vec2f(noise(p * 4.1), noise(p * 4.7));
        let footprint = max(fwidth(cell.x), fwidth(cell.y));
        let detail = 1.0 - smoothstep(0.22, 0.70, footprint);
        let strand = cos(3.141593 * cell);
        let warp = smoothstep(-0.30, 0.30, strand.x * strand.y);
        let across = mix(cell.y, cell.x, warp);
        let along = mix(cell.x, cell.y, warp);
        let fiber = noise(vec2f(across * 14.0 + along * 1.7, along * 0.7));
        let slub = noise(p * vec2f(3.1, 0.29)) + noise(p * vec2f(0.21, 3.8));
        let profile = mix(abs(strand.y), abs(strand.x), warp);
        bump = vec2f(-sin(3.141593 * cell.x) * (1.0 - warp), -sin(3.141593 * cell.y) * warp)
            * 0.28 * detail;
        relief = detail * (0.17 * (profile - 0.65) + 0.08 * (abs(strand.x * strand.y) - 0.4)
            + fiber * 0.22 + noise(cell * 2.0) * 0.08) + 0.078 * slub;
        spec_amt = 0.028;
    }

    let n = normalize(vec3f(bump, 1.0));
    let ndotl = max(0.0, dot(n, light));
    let spec = spec_amt * pow(max(0.0, dot(n, half_v)), spec_pow);
    let grain = (hash(floor(in.position.xy)) - 0.5) * 0.04;
    let falloff = dot(in.screen, in.screen) * 0.045;
    let gradient = dot(in.screen, vec2f(dot(light.xy, view.right),
        dot(light.xy, perpendicular(view.right)))) * 0.048;
    let shade = 0.62 + 0.56 * ndotl + gradient - falloff + 0.055 * noise(p * 0.14) + relief + grain;
    let lit = max(vec3f(0.0), base_lin * shade + vec3f(spec + tint_var * 0.16));
    let mapped = linear_to_srgb(aces_tonemap(lit * 1.06));
    return Surface(vec4f(mapped, 1.0), 0.0);
}

struct Stitch {
    @location(0) ends: vec4f,
    @location(1) lift: vec3f,
    @location(2) color: vec4f,
    @location(3) source_thread: u32,
}

fn visible(s: Stitch) -> bool {
    return view.solo == 0xffffffffu || view.solo == s.source_thread;
}

// Use the height of the *visible* surface for ambient occlusion. Sampling
// it after drawing the stitches avoids piling up individual black shadows
// under dense fills and also shades the thread underneath a crossing.
@group(0) @binding(1) var heights: texture_2d<f32>;

@fragment
fn contact_shadows(in: Cloth) -> @location(0) vec4f {
    let dimensions = vec2f(textureDimensions(heights));
    let pixel = in.position.xy;
    let height = textureLoad(heights, vec2i(pixel), 0).r;
    let radius = max(0.65, view.radius * dimensions.x * 0.5 / view.half_extent.x);
    let key = vec2f(dot(view.light.xy, view.right),
        -dot(view.light.xy, perpendicular(view.right)) * view.tilt.y - view.light.z * view.tilt.x);
    let spin = vec2f(-0.737369, 0.675490);
    let angle = ign(pixel) * 6.283185;
    var ray = vec2f(cos(angle), sin(angle));
    var shadow = 0.0;
    for (var i = 0; i < 12; i++) {
        let r = (f32(i) + 0.5) / 12.0;
        let offset = ray * (0.52 + 2.5 * radius * r);
        let q = clamp(pixel + offset, vec2f(0.0), dimensions - 1.0);
        let h = (textureLoad(heights, vec2i(q), 0).r - height) / view.radius;
        let ambient = 1.0 - r * 0.56;
        let directional = 1.72 * max(dot(ray, key), 0.0);
        shadow += smoothstep(0.02, 0.7 + r, h) * (ambient + directional);
        ray = ray * spin.x + perpendicular(ray) * spin.y;
    }
    let contact = smoothstep(0.0, view.radius, height);
    let opacity = shadow * mix(0.128, 0.075, contact);
    return vec4f(0.015, 0.014, 0.012, min(opacity, 0.66));
}

struct Thread {
    @builtin(position) position: vec4f,
    @location(0) normal: vec3f,
    @location(1) tangent: vec3f,
    @location(2) color: vec3f,
    @location(3) uv: vec2f,
    @location(4) exposure: f32,
}

@vertex
fn thread_vertex(s: Stitch, @builtin(vertex_index) index: u32,
                 @builtin(instance_index) instance: u32) -> Thread {
    // Reject off-screen stitches before evaluating the tube. The extra
    // millimetre covers the width, bend and pile height at any tilt.
    let center = (s.ends.xy + s.ends.zw) * 0.5 - view.focus;
    let delta = s.ends.zw - s.ends.xy;
    let reach = 0.5 * (abs(delta.x) + abs(delta.y)) + 1.0;
    let projected = vec2f(dot(center, view.right),
        dot(center, perpendicular(view.right)) * view.tilt.y);
    if !visible(s) || any(abs(projected) > view.half_extent + reach) {
        var clipped: Thread;
        clipped.position = vec4f(2,2,2,1);
        return clipped;
    }
    let len = length(delta);
    let axis = delta / len;
    let side = perpendicular(axis);
    let angle = f32(index % 12u) * 0.5235988;
    let ring = index / 12u;
    let seed = hash(vec2f(f32(instance), 4.7));
    let radius = view.radius * (0.95 + 0.10 * seed);
    // Closely spaced rings at the ends model a thread turning into the cloth.
    let knee = min(0.23, (1.98 * radius + 0.44 * max(s.lift.x, s.lift.z)) / len);
    let t = array(0.0, knee * 0.21, knee * 0.52, knee, 0.31, 0.5, 0.69,
                  1.0 - knee, 1.0 - knee * 0.52, 1.0 - knee * 0.21, 1.0)[ring];
    let rise = min(1.0, min(t, 1.0 - t) / knee);
    let crown = 4.0 * t * (1.0 - t);
    let lift = mix(mix(s.lift.x, s.lift.y, smoothstep(0.08, 0.5, t)),
                   s.lift.z, smoothstep(0.5, 0.92, t));
    let high = radius * (0.33 + 0.38 * crown) + 0.88 * lift;
    let bend = 1.0 - rise;
    let z = high - (high + 0.32 * radius) * bend * bend;
    let slope = (1.0 - 2.0 * t) * (1.5 * radius / len
        + 2.0 * bend * (high + 0.32 * radius) / (knee * len));
    let tangent = normalize(vec3f(axis, slope));
    let across = vec3f(side, 0.0);
    let top = cross(tangent, across);
    let width = radius * mix(0.47, 1.0, 1.0 - bend * bend);
    let offset = width * (across * sin(angle) + top * (0.55 * cos(angle)));
    let normal = normalize(across * (0.55 * sin(angle)) + top * cos(angle));
    let drift = side * radius * (seed - 0.5) * 0.42 * crown;
    let world = vec3f(s.ends.xy + delta * t + drift, z) + offset;
    let pos = project(world);
    let uv = vec2f(len * t + 7.0 * seed, sin(angle));
    return Thread(pos, normal, tangent, s.color.rgb * (0.94 + 0.12 * seed), uv, rise);
}

@fragment
fn thread_color(in: Thread) -> Surface {
    let eye = vec3f(-perpendicular(view.right) * view.tilt.x, view.tilt.y);
    let light = view.light;
    let half_vector = normalize(eye + light);
    let t = normalize(in.tangent);
    let across = normalize(cross(vec3f(0,0,1), t));

    // Fine helically twisted filaments, fading before they alias at a distance.
    let phase = in.uv.x * 1.28 + in.uv.y * 1.12;
    let detail = 1.0 - smoothstep(0.13, 0.56, fwidth(phase));
    let twist = sin(6.283185 * phase) * detail;
    let coord = in.uv.y + twist * 0.047 + in.uv.x * 0.43;
    let fiber = noise(vec2f(in.uv.x * 2.3, coord * 15.0)) * detail;
    let filaments = noise(vec2f(in.uv.x * 4.2, coord * 36.0)) * detail;
    let grain = hash(floor(in.position.xy)) - 0.5;
    let normal = normalize(in.normal + across * (0.09 * twist + 0.24 * fiber)
        + t * (0.13 * filaments + 0.049 * grain));
    let diffuse = max(0.0, dot(normal, light));
    let rim = pow(1.0 - clamp(dot(normal, eye), 0.0, 1.0), 2.0);
    let facing = max(0.0, dot(normal, half_vector));
    let along = dot(t, half_vector);

    // Finish-dependent anisotropic sheen parameters (all evaluated in linear RGB).
    var base = srgb_to_linear(in.color);
    // Keep pure black legible under studio lighting without lifting midtones.
    base = max(base, vec3f(0.008));

    var silk_k = 10.0;
    var broad_s = 0.42;
    var broad_pow = 6.5;
    var tight_s = 0.14;
    var tight_pow = 28.0;
    var gloss_tint = mix(vec3f(1.0), base, 0.35);
    var fiber_amp = 1.0;

    if view.finish == 1u {
        // Polyester: crisper, slightly tighter specular highlight.
        silk_k = 14.0;
        broad_s = 0.34;
        broad_pow = 9.0;
        tight_s = 0.24;
        tight_pow = 42.0;
        gloss_tint = mix(vec3f(1.0), base, 0.22);
    } else if view.finish == 2u {
        // Matte Cotton: muted gloss, softer diffuse, stronger spun fiber texture.
        silk_k = 5.0;
        broad_s = 0.09;
        broad_pow = 4.5;
        tight_s = 0.02;
        tight_pow = 14.0;
        gloss_tint = mix(vec3f(1.0), base, 0.65);
        fiber_amp = 1.35;
    } else if view.finish == 3u {
        // Metallic: high-contrast tinted specular + glinting micro-facets.
        silk_k = 16.0;
        broad_s = 0.65;
        broad_pow = 10.0;
        let sparkle = pow(max(0.0, 0.5 + 0.5 * sin(phase * 19.0 + fiber * 8.0)), 6.0) * detail;
        tight_s = 0.45 + 0.55 * sparkle;
        tight_pow = 48.0;
        gloss_tint = mix(base * 1.45, vec3f(1.0), 0.30);
    }

    let silk = exp(-silk_k * along * along);
    let sheen = (0.06 + broad_s * silk) * pow(facing, broad_pow)
        + tight_s * silk * pow(facing, tight_pow);
    let fibers = (0.075 * twist + 0.28 * fiber + 0.16 * filaments + 0.055 * grain) * fiber_amp;
    let body = base * (0.48 + 0.74 * diffuse + fibers * 0.72 - 0.14 * rim);
    let gloss = gloss_tint * (sheen + 0.045 * rim + max(0.0, fibers) * 0.05);
    let ao = mix(0.42, 1.0, in.exposure) * (0.72 + 0.28 * max(normal.z, 0.0));
    let mapped = linear_to_srgb(aces_tonemap((body + gloss) * ao * 1.12));
    return Surface(vec4f(mapped, 1.0), in.position.z);
}
