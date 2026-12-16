// Example plugin background shader (pi-rune layer uniforms: params[0]=speed,intensity,scale; params[1..3]=colors).
@fragment
fn fs_main(in: RuneShaderIn) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let t = u_rune.time * u_rune.params[0].x * 0.4;
    let ca = u_rune.params[1];
    let cb = u_rune.params[2];
    let ground = u_rune.params[3];
    let grid = smoothstep(0.06, 0.0, abs(fract(uv.x * 24.0 + t) - 0.5)) + smoothstep(0.06, 0.0, abs(fract(uv.y * 14.0 - t) - 0.5));
    let glow = clamp(grid, 0.0, 1.0) * clamp(u_rune.params[0].y, 0.0, 1.5) * 0.35;
    return vec4<f32>(mix(ground.rgb, mix(ca.rgb, cb.rgb, uv.y), glow), 1.0);
}
