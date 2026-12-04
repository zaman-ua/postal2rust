pub const VS: &str = r#"#version 300 es
precision highp float;
layout(location=0) in vec3 aPos;
layout(location=1) in vec2 aUv;
layout(location=2) in vec2 aUv2;
layout(location=3) in vec4 aCol;
uniform mat4 uVP;
uniform vec3 uCam;
out vec2 vUv;
out vec2 vUv2;
out vec3 vCol;
out float vDist;
invariant gl_Position;
void main() {
    gl_Position = uVP * vec4(aPos, 1.0);
    vUv = aUv;
    vUv2 = aUv2;
    vCol = aCol.rgb;
    vDist = length(aPos - uCam);
}
"#;

/// Everything is computed in gamma (sRGB-encoded) space like UE2's 8-bit framebuffer; this equals
/// the Bevy port's linear maths (diffuse * pow(light, 2.2)) up to the sRGB/2.2 approximation.
pub const FS: &str = r#"#version 300 es
precision mediump float;
uniform sampler2D uTex;
uniform sampler2D uLm;
uniform sampler2D uAlphaMap;
uniform int uMode;        // 0 constant light, 1 lightmap, 2 vertex light, 3 unlit, 4 unlit x2 (modulate)
uniform vec3 uConst;
uniform bool uAlphaTest;
uniform bool uForceOpaque;
uniform bool uUseAlphaMap;
uniform vec2 uFog;        // start, end
uniform vec3 uFogColor;
in vec2 vUv;
in vec2 vUv2;
in vec3 vCol;
in float vDist;
out vec4 oColor;
// Fog mixes in linear light, as Bevy and the game do; gamma 2.0 stands in for 2.2 (cheap on Mali).
// Mixed in display space, distant dark surfaces turned black (the menu's gut-textured walls).
vec3 fogged(vec3 c, vec3 fog, float f) {
    return f > 0.0 ? sqrt(mix(c * c, fog * fog, f)) : c;
}
void main() {
    vec4 t = texture(uTex, vUv);
    if (uForceOpaque) t.a = 1.0;
#ifdef ALPHA_TEST
    // Only the masked program has discard: on Mali a discard anywhere in a program disables
    // early depth test / Forward Pixel Kill for every draw that uses it.
#ifdef A2C
    // With MSAA, alpha to coverage: the cut-out edge, sharpened to about one pixel, becomes
    // partial sample coverage, so leaves and fences are antialiased like geometry.
    float cover = 1.0;
    if (uAlphaTest) {
        cover = clamp((t.a - 0.5) / max(fwidth(t.a), 1e-4) + 0.5, 0.0, 1.0);
        if (cover <= 0.0) discard;
    }
#else
    if (uAlphaTest && t.a < 0.5) discard;
#endif
#endif
    vec3 light;
    if (uMode == 1) light = texture(uLm, vUv2).rgb * 2.0;
    else if (uMode == 2) light = vCol * 2.0;
    else if (uMode == 3) light = vec3(1.0);
    else if (uMode == 4) light = vec3(2.0);
    else light = uConst;
    float a = t.a;
    if (uUseAlphaMap) a *= texture(uAlphaMap, vUv2).r;
    vec3 c = min(t.rgb * light, vec3(1.0));
    float f = clamp((vDist - uFog.x) / max(uFog.y - uFog.x, 1.0), 0.0, 1.0);
    c = fogged(c, uFogColor, f);
#if defined(ALPHA_TEST) && defined(A2C)
    a = cover;
#endif
    oColor = vec4(c, a);
}
"#;

/// Generic mesh pass (entities from the game's ECS: characters, pickups, doors, effects, sky).
pub const DYN_VS: &str = r#"#version 300 es
precision highp float;
layout(location=0) in vec3 aPos;
layout(location=1) in vec3 aNrm;
layout(location=2) in vec2 aUv;
layout(location=3) in vec2 aUv2;
layout(location=4) in vec4 aCol;
layout(location=5) in vec4 aW;
layout(location=6) in uvec4 aJ;
layout(location=7) in vec4 aM0;
layout(location=8) in vec4 aM1;
layout(location=9) in vec4 aM2;
layout(location=10) in vec4 aM3;
uniform bool uInst;
uniform mat4 uVP;
uniform mat4 uModel;
uniform bool uSkin;
uniform vec3 uCam;
uniform mat3 uUvM;
#ifdef JOINT_TEXTURE
uniform highp sampler2D uJointTexture;
// Row where this draw's pose starts (the frame's poses are stored one after another).
uniform int uJointRow;
mat4 joint(uint index) {
    // 64 matrices per row, with one RGBA texel per column of the matrix.
    ivec2 p = ivec2(int(index % 64u) * 4, int(index / 64u) + uJointRow);
    return mat4(texelFetch(uJointTexture, p, 0), texelFetch(uJointTexture, p + ivec2(1, 0), 0),
                texelFetch(uJointTexture, p + ivec2(2, 0), 0), texelFetch(uJointTexture, p + ivec2(3, 0), 0));
}
#else
uniform mat4 uJoints[64];
mat4 joint(uint index) {
    return uJoints[index];
}
#endif
out vec2 vUv;
out vec2 vUv2;
out vec4 vCol;
out vec3 vNrm;
out float vDist;
invariant gl_Position;
void main() {
    vec4 p = vec4(aPos, 1.0);
    vec3 n = aNrm;
    if (uSkin) {
        mat4 m = aW.x * joint(aJ.x) + aW.y * joint(aJ.y) + aW.z * joint(aJ.z) + aW.w * joint(aJ.w);
        p = m * p;
        n = mat3(m) * n;
    } else {
        mat4 mm = uInst ? mat4(aM0, aM1, aM2, aM3) : uModel;
        p = mm * p;
        n = mat3(mm) * n;
    }
    gl_Position = uVP * p;
    vUv = (uUvM * vec3(aUv, 1.0)).xy;
    vUv2 = aUv2;
    vCol = aCol;
    vNrm = n;
    vDist = length(p.xyz - uCam);
}
"#;

pub const DYN_FS: &str = r#"#version 300 es
precision mediump float;
uniform sampler2D uTex;
uniform sampler2D uLm;
uniform int uMode;        // 0 dynamic light, 1 lightmap, 2 vertex light, 3 unlit, 4 unlit x2 (modulate)
uniform vec4 uColor;      // material base colour (gamma space)
uniform float uCutoff;
uniform vec3 uAmb;
uniform vec3 uSunDir;     // direction the light travels
uniform vec3 uSunCol;
uniform vec2 uFog;
uniform vec3 uFogColor;
uniform float uFogMix;    // 0: fog off (additive / modulate keep their colour), 1 on
in vec2 vUv;
in vec2 vUv2;
in vec4 vCol;
in vec3 vNrm;
in float vDist;
out vec4 oColor;
// Fog mixes in linear light, as Bevy and the game do; gamma 2.0 stands in for 2.2 (cheap on Mali).
// Mixed in display space, distant dark surfaces turned black (the menu's gut-textured walls).
vec3 fogged(vec3 c, vec3 fog, float f) {
    return f > 0.0 ? sqrt(mix(c * c, fog * fog, f)) : c;
}
void main() {
    vec4 t = texture(uTex, vUv) * uColor;
#ifdef ALPHA_TEST
#ifdef A2C
    float cover = clamp((t.a - uCutoff) / max(fwidth(t.a), 1e-4) + 0.5, 0.0, 1.0);
    if (cover <= 0.0) discard;
#else
    if (t.a < uCutoff) discard;
#endif
#endif
    vec3 light;
    if (uMode == 1) light = texture(uLm, vUv2).rgb * 2.0;
    else if (uMode == 2) light = pow(max(vCol.rgb, vec3(0.0)), vec3(1.0 / 2.2));
    else if (uMode == 3) light = vec3(1.0);
    else if (uMode == 4) light = vec3(2.0);
    else {
        vec3 n = normalize(vNrm);
        // uAmb / uSunCol are linear light; the frame is in display (gamma) space.
        light = pow(uAmb + uSunCol * max(dot(n, -uSunDir), 0.0), vec3(1.0 / 2.2));
    }
    vec3 c = min(t.rgb * light, vec3(1.0));
    float f = clamp((vDist - uFog.x) / max(uFog.y - uFog.x, 1.0), 0.0, 1.0) * uFogMix;
    c = fogged(c, uFogColor, f);
#if defined(ALPHA_TEST) && defined(A2C)
    oColor = vec4(c, cover);
#else
    oColor = vec4(c, t.a);
#endif
}
"#;

/// HUD / menus (p2canvas): port of canvas.wgsl. Maths in linear space like the Bevy version; the
/// texels are sRGB bytes and the framebuffer is not, so decode on input and encode on output.
pub const CANVAS_VS: &str = r#"#version 300 es
precision highp float;
layout(location=0) in vec3 aPos;
layout(location=2) in vec2 aUv;
layout(location=4) in vec4 aCol;
uniform mat4 uVP;
out vec2 vUv;
out vec4 vCol;
void main() {
    gl_Position = uVP * vec4(aPos, 1.0);
    vUv = aUv;
    vCol = aCol;
}
"#;

pub const CANVAS_FS: &str = r#"#version 300 es
precision highp float;
uniform sampler2D uTex0;
uniform sampler2D uTex1;
uniform sampler2D uTex2;
uniform vec4 uTint;
uniform vec4 uSlotColor[3];
uniform vec4 uXu[3];
uniform vec4 uXv[3];
uniform ivec3 uKinds;
uniform ivec4 uOps;       // color_op, alpha_op, invert_mask, mode (0 plain, 1 combiner, 2 shader opacity)
uniform vec4 uParams;     // modulate, alpha test (negative = off)
in vec2 vUv;
in vec4 vCol;
out vec4 oColor;
vec2 xf(int i) {
    return vec2(uXu[i].x * vUv.x + uXu[i].y * vUv.y + uXu[i].z, uXv[i].x * vUv.x + uXv[i].y * vUv.y + uXv[i].z);
}
vec4 lin(vec4 c) { return vec4(pow(c.rgb, vec3(2.2)), c.a); }
vec4 pick(int kind, vec4 s, vec4 color) {
    if (kind == 1) return s * color;
    if (kind == 2) return color;
    return vec4(1.0);
}
void main() {
    vec4 s0 = lin(texture(uTex0, xf(0)));
    vec4 s1 = lin(texture(uTex1, xf(1)));
    vec4 s2 = lin(texture(uTex2, xf(2)));
    vec4 c1 = pick(uKinds.x, s0, uSlotColor[0]);
    vec4 c2 = pick(uKinds.y, s1, uSlotColor[1]);
    vec4 mk = pick(uKinds.z, s2, uSlotColor[2]);
    vec4 o = c1;
    if (uOps.w == 1) {
        float ma = mk.a;
        if (uOps.z == 1) ma = 1.0 - ma;
        vec3 rgb = c1.rgb;
        if (uOps.x == 1) rgb = c2.rgb;
        else if (uOps.x == 2) rgb = c1.rgb * c2.rgb;
        else if (uOps.x == 3) rgb = c1.rgb + c2.rgb;
        else if (uOps.x == 4) rgb = c1.rgb - c2.rgb;
        else if (uOps.x == 5) rgb = mix(c2.rgb, c1.rgb, ma);
        else if (uOps.x == 6) rgb = c1.rgb + c2.rgb * ma;
        else if (uOps.x == 7) rgb = mk.rgb;
        float a = ma;
        if (uOps.y == 1) a = c1.a * c2.a;
        else if (uOps.y == 2) a = c1.a + c2.a;
        else if (uOps.y == 3) a = c1.a;
        else if (uOps.y == 4) a = c2.a;
        o = vec4(clamp(rgb * uParams.x, 0.0, 1.0), clamp(a, 0.0, 1.0));
    } else if (uOps.w == 2) {
        o = vec4(c1.rgb, mk.a);
    }
    vec4 color = o * uTint * vCol;
    if (uParams.y >= 0.0 && color.a < uParams.y) discard;
    oColor = vec4(pow(max(color.rgb, vec3(0.0)), vec3(1.0 / 2.2)), color.a);
}
"#;

/// p2fx particles/decals (UE2 draw styles), computed in gamma space like the original.
/// Vertex layout is the generic one: uv0, uv1, colour, and the sub-image blend factor in aW.x.
pub const PART_FS: &str = r#"#version 300 es
precision mediump float;
uniform sampler2D uTex;
uniform vec4 uParams;     // x alpha ref, y alpha test on, z style, w has texture
uniform vec2 uFog;
uniform vec3 uFogColor;
in vec2 vUv;
in vec2 vUv2;
in vec4 vCol;
in float vDist;
in float vBlend;
out vec4 oColor;
void main() {
    vec4 t = vec4(1.0);
    if (uParams.w > 0.5) {
        t = texture(uTex, vUv);
        if (vBlend > 0.0) t = mix(t, texture(uTex, vUv2), vBlend);
    }
    int style = int(uParams.z + 0.5);
    vec4 g;
    if (style == 2) g = vec4(mix(vCol.rgb, t.rgb, vCol.a), t.a * vCol.a);
    else g = t * vCol;
    if (uParams.y > 0.5 && g.a <= uParams.x) discard;
    vec3 c = g.rgb;
    float f = clamp((vDist - uFog.x) / max(uFog.y - uFog.x, 1.0), 0.0, 1.0);
    if (style == 0 || style == 1) c = mix(c, uFogColor, f);
    else c *= 1.0 - f; // additive-like styles fade out in fog instead of tinting
    oColor = vec4(c, g.a);
}
"#;

pub const PART_VS: &str = r#"#version 300 es
precision highp float;
layout(location=0) in vec3 aPos;
layout(location=2) in vec2 aUv;
layout(location=3) in vec2 aUv2;
layout(location=4) in vec4 aCol;
layout(location=5) in vec4 aW;
uniform mat4 uVP;
uniform vec3 uCam;
out vec2 vUv;
out vec2 vUv2;
out vec4 vCol;
out float vDist;
out float vBlend;
void main() {
    gl_Position = uVP * vec4(aPos, 1.0);
    vUv = aUv;
    vUv2 = aUv2;
    vCol = aCol;
    vBlend = aW.x;
    vDist = length(aPos - uCam);
}
"#;

/// Display grade (brightness/contrast/gamma) over the finished frame; the frame is already in
/// display (gamma) space here.
pub const GRADE_VS: &str = r#"#version 300 es
precision highp float;
out vec2 vUv;
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    vUv = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

pub const GRADE_FS: &str = r#"#version 300 es
precision mediump float;
uniform sampler2D uTex;
uniform vec3 uGrade; // offset, slope, inverse gamma
in vec2 vUv;
out vec4 oColor;
void main() {
    vec3 s = texture(uTex, vUv).rgb;
    s = (s - 0.5) * uGrade.y + vec3(0.5 + uGrade.x);
    oColor = vec4(pow(clamp(s, 0.0, 1.0), vec3(uGrade.z)), 1.0);
}
"#;

/// Terrain base layer with its `n` blended layers in one pass (`P2GLES_TERRAIN_ONEPASS`).
///
/// Each layer was a draw of its own over the base, blended in the framebuffer. Here every layer is
/// mixed in the shader exactly as the blend did it: `c = mix(c, layer, weight * texture alpha)`,
/// each layer lit and fogged on its own. The weights of four layers share one RGBA texture.
/// A layer's coordinates are an affine function of the position, evaluated per vertex: computed
/// per fragment from the interpolated position they were short of precision on the Mali (several
/// hundred metres in floats, the mip level came out too fine: streaky ground). Layers without
/// weight in the draw's 48 m cell are skipped (`uMask`, uniform for the draw, so the implicit
/// gradients and anisotropic filtering hold; a branch on the per-pixel weight broke them).
pub fn terrain_sources(n: usize) -> (String, String) {
    let mut vs = String::from(
        "#version 300 es
precision highp float;
layout(location=0) in vec3 aPos;
layout(location=1) in vec2 aUv;
layout(location=2) in vec2 aUv2;
layout(location=3) in vec4 aCol;
uniform mat4 uVP;
uniform vec3 uCam;
",
    );
    vs += &format!("uniform vec4 uLU[{n}];\nuniform vec4 uLV[{n}];\nout vec2 vL[{n}];\n");
    vs += "out vec2 vUv;
out vec2 vUv2;
out vec3 vCol;
out float vDist;
invariant gl_Position;
void main() {
    vec4 p = vec4(aPos, 1.0);
    gl_Position = uVP * p;
    vUv = aUv;
    vUv2 = aUv2;
    vCol = aCol.rgb;
    vDist = length(aPos - uCam);
";
    for k in 0..n {
        vs += &format!("    vL[{k}] = vec2(dot(uLU[{k}], p), dot(uLV[{k}], p));\n");
    }
    vs += "}\n";

    let packs = n.div_ceil(4);
    let mut fs = String::from(
        "#version 300 es
precision mediump float;
uniform sampler2D uTex;
uniform int uMode;
uniform vec3 uConst;
uniform vec2 uFog;
uniform vec3 uFogColor;
uniform vec2 uAOff;
// Which layers have weight anywhere in the draw (bit k: layer k).
uniform int uMask;
in vec2 vUv;
in vec2 vUv2;
in vec3 vCol;
in float vDist;
out vec4 oColor;
",
    );
    fs += &format!("in highp vec2 vL[{n}];\n");
    for k in 0..n {
        fs += &format!("uniform sampler2D uT{k};\n");
    }
    for p in 0..packs {
        fs += &format!("uniform sampler2D uA{p};\n");
    }
    fs += "vec3 fogged(vec3 c, vec3 fog, float f) {
    return f > 0.0 ? sqrt(mix(c * c, fog * fog, f)) : c;
}
void main() {
    vec3 light = uMode == 2 ? vCol * 2.0 : uConst;
    float f = clamp((vDist - uFog.x) / max(uFog.y - uFog.x, 1.0), 0.0, 1.0);
    vec3 c = fogged(min(texture(uTex, vUv).rgb * light, vec3(1.0)), uFogColor, f);
";
    for p in 0..packs {
        fs += &format!("    vec4 a{p} = texture(uA{p}, vUv2 + uAOff);\n");
    }
    for k in 0..n {
        let ch = ["r", "g", "b", "a"][k % 4];
        let p = k / 4;
        fs += &format!(
            "    if ((uMask & {bit}) != 0) {{
        vec4 t = texture(uT{k}, vL[{k}]);
        c = mix(c, fogged(min(t.rgb * light, vec3(1.0)), uFogColor, f), a{p}.{ch} * t.a);
    }}
",
            bit = 1u32 << k
        );
    }
    fs += "    oColor = vec4(c, 1.0);\n}\n";
    (vs, fs)
}
