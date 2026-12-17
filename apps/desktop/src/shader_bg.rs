//! GPU WGSL fragment-shader grounds (`El::shader`): domain-warped fluid noise, layered waves,
//! and a scrolling neon cyber grid. `u_rune.time` advances on the GPU (`with_clock`), while
//! speed, intensity and the two theme colours arrive as packed uniforms.

use opencode_ui::palette::Pal;
use rune::El;

use crate::settings::{Background, Prefs, parse_hex};

const FLUID_WGSL: &str = r#"
fn hash21(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 = p3 + dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}
fn noise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash21(i), hash21(i + vec2<f32>(1.0, 0.0)), u.x),
        mix(hash21(i + vec2<f32>(0.0, 1.0)), hash21(i + vec2<f32>(1.0, 1.0)), u.x),
        u.y,
    );
}
fn fbm(p: vec2<f32>) -> f32 {
    var v = 0.0;
    var a = 0.5;
    var q = p;
    for (var i = 0; i < 5; i = i + 1) {
        v = v + a * noise2(q);
        q = q * 2.03 + vec2<f32>(11.7, 7.3);
        a = a * 0.5;
    }
    return v;
}
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let size = max(u_rune.layer_size, vec2<f32>(1.0));
    let uv = in.uv * size / min(size.x, size.y);
    let t = u_rune.time * u_rune.params[0].x * 0.22;
    let intensity = u_rune.params[0].y;
    let scale = u_rune.params[0].z;
    let p = uv * scale;
    let warp = vec2<f32>(fbm(p + vec2<f32>(t, -t * 0.6)), fbm(p + vec2<f32>(-t * 0.7, t)));
    let n = fbm(p + 2.2 * warp + vec2<f32>(t * 0.4, -t * 0.3));
    let ca = u_rune.params[1];
    let cb = u_rune.params[2];
    let ground = u_rune.params[3];
    let blend = smoothstep(0.25, 0.8, n) * clamp(intensity, 0.0, 1.5);
    let col = mix(ground.rgb, mix(ca.rgb, cb.rgb, smoothstep(0.3, 0.75, warp.x)), blend * 0.85);
    return vec4<f32>(col, 1.0);
}
"#;

const WAVES_WGSL: &str = r#"
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let aspect = u_rune.layer_size.x / max(u_rune.layer_size.y, 1.0);
    let t = u_rune.time * u_rune.params[0].x;
    let intensity = clamp(u_rune.params[0].y, 0.0, 1.5);
    let ca = u_rune.params[1];
    let cb = u_rune.params[2];
    let ground = u_rune.params[3];
    var col = ground.rgb;
    for (var i = 0; i < 4; i = i + 1) {
        let fi = f32(i);
        let freq = 2.2 + fi * 1.35;
        let phase = uv.x * freq * 6.2831 * aspect + t * (0.7 + fi * 0.28) + fi * 1.7;
        let y = 0.22 + fi * 0.18 + sin(phase) * (0.05 + 0.02 * fi);
        let d = abs(uv.y - y);
        let band = smoothstep(0.028 + fi * 0.006, 0.0, d) * (0.28 + 0.16 * fi);
        let tint = mix(ca.rgb, cb.rgb, fi / 3.0);
        col = mix(col, tint, clamp(band * intensity, 0.0, 1.0));
    }
    return vec4<f32>(col, 1.0);
}
"#;

const CYBER_GRID_WGSL: &str = r#"
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let uv = vec2<f32>(in.uv.x * 2.0 - 1.0, in.uv.y);
    let t = u_rune.time * u_rune.params[0].x * 0.6;
    let intensity = clamp(u_rune.params[0].y, 0.0, 1.5);
    let ca = u_rune.params[1];
    let cb = u_rune.params[2];
    let ground = u_rune.params[3];
    // Horizon sits at y = 0.38; below it a perspective grid scrolls toward the viewer.
    if (uv.y < 0.38) {
        let glow = smoothstep(0.12, 0.0, abs(uv.y - 0.38)) * intensity;
        return vec4<f32>(mix(ground.rgb, cb.rgb, glow * 0.6), 1.0);
    }
    let depth = 1.0 / max(uv.y - 0.38, 0.012);
    let gx = abs(fract(uv.x * depth * 1.4 + 0.5) - 0.5);
    let gy = abs(fract(depth * 0.55 - t) - 0.5);
    let line_x = smoothstep(0.055, 0.0, gx / max(depth * 0.25, 0.2));
    let line_y = smoothstep(0.06, 0.0, gy);
    let grid = max(line_x, line_y) * smoothstep(0.0, 0.25, uv.y - 0.38);
    let col = mix(ground.rgb, mix(cb.rgb, ca.rgb, clamp(uv.y, 0.0, 1.0)), clamp(grid * intensity, 0.0, 1.0));
    return vec4<f32>(col, 1.0);
}
"#;

pub fn source(mode: Background) -> &'static str {
    match mode {
        Background::Waves => WAVES_WGSL,
        Background::CyberGrid => CYBER_GRID_WGSL,
        _ => FLUID_WGSL,
    }
}

pub fn layer(mode: Background, prefs: &Prefs, p: &Pal) -> El {
    let scale = if mode == Background::Fluid { 2.4 } else { 1.0 };
    layer_custom(mode.id(), source(mode), scale, prefs, p)
}

/// A plugin-supplied shader ground (`contributes.backgrounds`), sharing the built-in uniforms.
pub fn shader_ground(prefs: &Prefs, theme_base: rune::Color) -> rune::Color {
    if prefs.background_ground_follow_theme {
        return theme_base;
    }
    parse_hex(&prefs.background_ground_hex).unwrap_or(theme_base)
}

pub fn layer_custom(key: &str, wgsl: &str, scale: f32, prefs: &Prefs, p: &Pal) -> El {
    let base = shader_ground(prefs, if p.dark { p.bg_base } else { p.bg_deep });
    let ca = parse_hex(&prefs.background_hex).unwrap_or(p.accent);
    let cb = parse_hex(&prefs.background_to_hex).unwrap_or(p.accent);
    rune::el()
        .key(format!("shader-ground-{}", key.replace([':', '/', '.'], "-")))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .shader(
            rune::ElementShader::new(wgsl)
                .uniform_vec4([prefs.effect_speed.clamp(0.0, 3.0), prefs.effect_intensity.clamp(0.1, 1.5), scale, 0.0])
                .uniform_color(ca)
                .uniform_color(cb)
                .uniform_color(base)
                .with_clock(),
        )
}


#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::settings::Background;

    #[test]
    fn shader_ground_follows_the_theme_until_a_custom_colour_is_picked() {
        let theme = rune::Color::srgb_u8(12, 14, 16);
        let default = Prefs { background: Background::Fluid, ..Prefs::default() };
        assert_eq!(shader_ground(&default, theme), theme);

        let custom = Prefs {
            background: Background::Fluid,
            background_ground_follow_theme: false,
            background_ground_hex: "#301a40".to_owned(),
            ..Prefs::default()
        };
        assert_eq!(shader_ground(&custom, theme), parse_hex("#301a40").unwrap());
        assert!(Background::Fluid.is_shader());
        assert!(!Background::Gradient.is_shader());
    }
}
