// All distances are in scene coordinates. A single fullscreen triangle
// composites the plate, articulated fingers and cuff at display resolution.
struct Frame {
    screen: vec4f, // width, height, scene units per pixel, sRGB output
    plate: vec4f,  // translation, cos, sin
    hand: vec4f,
    grip: vec4f,   // zoom, finger spread, lift, unused
}
@group(0) @binding(0) var<uniform> frame: Frame;

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32(i & 1u) * 4.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

fn local(p: vec2f, pose: vec4f) -> vec2f {
    let d = p - pose.xy;
    return vec2f(dot(d, pose.zw), dot(d, vec2f(-pose.w, pose.z)));
}

fn ink(base: vec3f, color: vec3f, distance: f32, aa: f32) -> vec3f {
    return mix(base, color, 1.0 - smoothstep(-aa, aa, distance));
}

fn capsule(p: vec2f, a: vec2f, b: vec2f, radius: f32) -> f32 {
    let d = b - a;
    let t = clamp(dot(p - a, d) / dot(d, d), 0.0, 1.0);
    return length(p - a - t * d) - radius;
}

fn join(a: f32, b: f32, softness: f32) -> f32 {
    let h = max(softness - abs(a - b), 0.0);
    return min(a, b) - 0.25 * h * h / softness;
}

fn porcelain(point: vec2f, aa: f32) -> vec3f {
    let mint = vec3f(0.76, 0.88, 0.83);
    let cream = vec3f(1.0, 0.98, 0.91);
    let blue = vec3f(0.10, 0.28, 0.55);
    let coral = vec3f(0.95, 0.39, 0.27);
    let p = local(point, frame.plate) / frame.grip.x;
    let z = aa / frame.grip.x;
    let r = length(p);
    var color = ink(mint, vec3f(0.61, 0.77, 0.73),
        length(point - frame.plate.xy - vec2f(6.0,14.0)) - 223.0 * frame.grip.x, aa);
    color = ink(color, cream, r - 224.0, z);
    color = ink(color, blue, abs(r - 209.0) - 4.0, z);
    color = ink(color, vec3f(0.82,0.88,0.86), abs(r - 162.0) - 2.3, z);

    // One painted fish keeps the plate's rotation easy to read.
    let f = local(p, vec4f(-22.0, 0.0, 0.966, -0.259));
    let tail = max( abs(f.y) - (f.x - 62.0) * 0.68, f.x - 142.0);
    color = ink(color, coral, tail, z);
    let body = length(vec2f(f.x, abs(f.y) + 54.0)) - 113.0;
    color = ink(color, blue, body, z);
    color = ink(color, cream, length(f - vec2f(-57.0,-8.0)) - 12.0, z);
    color = ink(color, blue, length(f - vec2f(-60.0,-8.0)) - 6.0, z);
    for (var i = 0; i < 3; i++) {
        let q = f - vec2f(f32(i) * 25.0 - 23.0, 0.0);
        let arc = max(abs(length(q)-21.0) - 2.5, 6.0 - q.x);
        color = ink(color, vec3f(0.42, 0.72, 0.93), arc, z);
    }
    return color;
}

fn outline(p: vec2f, index: vec2f, thumb: vec2f) -> f32 {
    var palm = length((p - vec2f(318.0, 47.0)) * vec2f(0.85, 1.0)) - 109.0;
    palm = join(palm, capsule(p, vec2f(336.0, 66.0),vec2f(820.0, 345.0),84.0),40.0);
    // Curl the remaining three fingers away from the two contact points.
    palm = join(palm, capsule(p, vec2f(231.0,-76.0),vec2f(285.0,-19.0),34.0),9.0);
    palm = join(palm, capsule(p, vec2f(301.0,-63.0),vec2f(336.0,-15.0),32.0),8.0);
    palm = join(palm, capsule(p, vec2f(364.0,-37.0),vec2f(393.0,11.0),29.0),8.0);
    let tip = capsule(p,index,vec2f(192.0,-61.0),25.0);
    let knuckle = capsule(p,vec2f(195.0,-59.0),vec2f(273.0,-7.0),28.0);
    palm = join(palm, join(tip, knuckle, 6.0), 29.0);
    let pad = capsule(p,thumb,vec2f(179.0,91.0),30.0);
    let base = capsule(p,vec2f(186.0,91.0),vec2f(280.0,111.0),38.0);
    return join(palm,join(pad,base,12.0),32.0);
}

fn fingers(background: vec3f, p: vec2f, aa: f32) -> vec3f {
    let index = vec2f(85.0,-80.0 - frame.grip.y);
    let thumb = vec2f(76.0,90.0 + frame.grip.y);
    let skin = vec3f(1.0,0.67,0.46);
    let nail = vec3f(1.0,0.87,0.75);
    let crease = vec3f(0.80,0.37,0.24);
    let wrist = local(p,vec4f(406.0,106.0,0.866,0.5));
    let sleeve = max(-wrist.x, abs(wrist.y) - 111.0);
    let shade = outline(p-vec2f(3.0,frame.grip.z),index,thumb);
    var color = ink(background, background * vec3f(0.88,0.80,0.76),shade,aa);
    let shape = outline(p,index,thumb);
    color = ink(color, skin, shape, aa);
    color = ink(color,nail,capsule(p,index-vec2f(5.0,0.0),index+vec2f(7.0,2.0),13.0),aa);
    color = ink(color,nail,capsule(p,thumb-vec2f(6.0,0.0),thumb+vec2f(7.0,0.0),16.0),aa);
    color = ink(color,crease,capsule(p,vec2f(206.0,-83.0),vec2f(249.0,-55.0),1.8),aa);
    color = ink(color,crease,capsule(p,vec2f(267.0,-72.0),vec2f(298.0,-36.0),1.8),aa);
    color = ink(color,crease,capsule(p,vec2f(333.0,-47.0),vec2f(352.0,-21.0),1.8),aa);
    color = ink(color,vec3f(0.10,0.27,0.51),sleeve,aa);
    let cuff = length(max(abs(wrist - vec2f(25.0,0.0)) - vec2f(34.0,109.0),vec2f(0.0))) - 11.0;
    color = ink(color,vec3f(0.14,0.41,0.69),cuff,aa);
    return ink(color,vec3f(1.0,0.89,0.67),max(abs(wrist.x-8.0)-4.0,cuff),aa);
}

@fragment
fn fragment(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let point = (pixel.xy - frame.screen.xy * 0.5) * frame.screen.z + vec2f(57.0,8.0);
    let aa = frame.screen.z * 0.72;
    let color = fingers(porcelain(point,aa),local(point,frame.hand),aa);
    let linear = pow((color + 0.055) / 1.055,vec3f(2.4));
    return vec4f(mix(color,linear,frame.screen.w),1.0);
}
