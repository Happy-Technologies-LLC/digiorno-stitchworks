// Orthographic macro view of the upper side of a piece of embroidery.
// The canvas texture is gamma encoded, as expected by egui.
const CLOTH_DEPTH = 0.8;
const DEPTH_SCALE = 0.65;

struct View {
    focus: vec2f,
    half_extent: vec2f,
    right: vec2f,
    tilt: vec2f, // sine, cosine
    cloth: vec3f,
    radius: f32,
    light: vec3f,
    solo: u32,
}
@group(0) @binding(0) var<uniform> view: View;

fn perpendicular(v: vec2f) -> vec2f {
    return vec2f(-v.y, v.x);
}

fn project(p: vec3f) -> vec4f {
    let d = p.xy - view.focus;
    let xy = vec2f(dot(d, view.right),
        dot(d, perpendicular(view.right)) * view.tilt.y + p.z * view.tilt.x);
    // Along any ray from above, height orders the fragments exactly. This
    // keeps precision at crossings independent of the zoom and design size.
    return vec4f(xy / view.half_extent, CLOTH_DEPTH - DEPTH_SCALE * p.z, 1.0);
}

fn hash(p: vec2f) -> f32 {
    let q = fract(p.xyx * vec3f(0.1031, 0.1030, 0.0973));
    let h = q + dot(q, q.yzx + 33.33);
    return fract((h.x + h.y) * h.z);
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
    return Cloth(vec4f(corner, CLOTH_DEPTH, 1.0), world, corner);
}

struct Surface {
    @location(0) color: vec4f,
    @location(1) height: f32,
}

@fragment
fn cloth_color(in: Cloth) -> Surface {
    // Alternating warp and weft. Slightly irregular spacing and longitudinal
    // slubs keep the weave anchored to the cloth when the camera moves.
    let p = in.world;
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
    let weave = 0.17 * (profile - 0.65) + 0.08 * (abs(strand.x * strand.y) - 0.4)
        + fiber * 0.22 + noise(cell * 2.0) * 0.08;
    let grain = hash(floor(in.position.xy)) - 0.5;
    let falloff = dot(in.screen, in.screen) * 0.042;
    let gradient = dot(in.screen, vec2f(dot(view.light.xy, view.right),
        dot(view.light.xy, perpendicular(view.right)))) * 0.046;
    let tone = 1.012 - falloff + gradient + 0.056 * noise(p * 0.14)
        + 0.078 * slub + 0.07 * grain + detail * weave;
    let color = mix(view.cloth, vec3f(0.4), 0.065);
    return Surface(vec4f(max(vec3f(0.0), color * tone + 0.095 * (tone - 1.0)), 1.0), 0.0);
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
    let angle = hash(pixel) * 6.283185;
    var ray = vec2f(cos(angle), sin(angle));
    var shadow = 0.0;
    for (var i = 0; i < 10; i++) {
        let r = (f32(i) + 0.5) / 10.0;
        let offset = ray * (0.55 + 2.4 * radius * r);
        let q = clamp(pixel + offset, vec2f(0.0), dimensions - 1.0);
        let h = (textureLoad(heights, vec2i(q), 0).r - height) / view.radius;
        let ambient = 1.0 - r * 0.58;
        let directional = 1.65 * max(dot(ray, key), 0.0);
        shadow += smoothstep(0.02, 0.7 + r, h) * (ambient + directional);
        ray = ray * spin.x + perpendicular(ray) * spin.y;
    }
    let contact = smoothstep(0.0, view.radius, height);
    let opacity = shadow * mix(0.142, 0.083, contact);
    return vec4f(0.018, 0.016, 0.014, min(opacity, 0.65));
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
    // Long, soft highlights orthogonal to the thread axis give satin its sheen.
    let silk = exp(-10.0 * along * along);
    let sheen = (0.085 + 0.38 * silk) * pow(facing, 7.0)
        + 0.11 * silk * pow(facing, 31.0);
    let base = mix(in.color, vec3f(0.23), 0.11);
    let fibers = 0.075 * twist + 0.29 * fiber + 0.17 * filaments + 0.065 * grain;
    let body = base * (0.69 + 0.41 * diffuse + fibers - 0.17 * rim);
    let gloss = mix(vec3f(1.0), base, 0.40) * (sheen + 0.055 * rim + 0.06 * fibers);
    let ao = mix(0.47, 1.0, in.exposure) * (0.74 + 0.26 * max(normal.z, 0.0));
    return Surface(vec4f((body + gloss) * ao, 1.0), (CLOTH_DEPTH - in.position.z) / DEPTH_SCALE);
}
