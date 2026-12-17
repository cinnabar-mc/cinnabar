#[derive(Debug)]
pub struct LiquidShaderContract {
    face_xz: [u32; 2],
    base_uv: [u32; 2],
    flow_angle_direction: f32,
    flow_angle_offset: f32,
    side_height_bias: f32,
    side_height_scale: f32,
    face_inset: f32,
    flow_face: usize,
    side_face_mask: u32,
    flow_direction_operator: f32,
    flow_offset_operator: f32,
    side_scale_operator: f32,
}

impl LiquidShaderContract {
    pub fn parse(shader: &str) -> Self {
        validate_structural_wiring(shader);
        Self {
            face_xz: parse_corner_masks(shader, "LIQUID_FACE_XZ"),
            base_uv: parse_corner_masks(shader, "LIQUID_BASE_UV"),
            flow_angle_direction: parse_f32(shader, "FLOW_ANGLE_DIRECTION"),
            flow_angle_offset: parse_f32(shader, "FLOW_ANGLE_OFFSET"),
            side_height_bias: parse_f32(shader, "SIDE_HEIGHT_BIAS"),
            side_height_scale: parse_f32(shader, "SIDE_HEIGHT_SCALE"),
            face_inset: parse_f32(
                &crate::shader_source::standalone(shader, &[]),
                "LIQUID_FACE_INSET",
            ),
            flow_face: parse_u32(shader, "FLOW_FACE") as usize,
            side_face_mask: parse_u32(shader, "SIDE_FACE_MASK"),
            flow_direction_operator: parse_flow_direction_operator(shader),
            flow_offset_operator: parse_flow_offset_operator(shader),
            side_scale_operator: parse_side_scale_operator(shader),
        }
    }

    pub fn corner(&self, face: usize, corner: usize, origin: [f32; 3], height: u8) -> [f32; 3] {
        self.inset_corner(face, corner, origin, height, false)
    }

    pub fn inset_corner(
        &self,
        face: usize,
        corner: usize,
        origin: [f32; 3],
        height: u8,
        top_inset: bool,
    ) -> [f32; 3] {
        let xz = corner_bits(self.face_xz, face, corner);
        let mut position = [
            origin[0] + xz[0],
            origin[1] + f32::from(height) / 255.0,
            origin[2] + xz[1],
        ];
        match face {
            0 => position[0] += self.face_inset,
            1 => position[0] -= self.face_inset,
            4 => position[2] += self.face_inset,
            5 => position[2] -= self.face_inset,
            _ => {}
        }
        if top_inset && face != 2 && (face == 3 || corner == 1 || corner == 2) {
            position[1] -= self.face_inset;
        }
        position
    }

    pub fn uv(
        &self,
        face: usize,
        corner: usize,
        height: u8,
        flow: [i8; 2],
        _falling: bool,
        _clock: [f32; 2],
    ) -> [f32; 2] {
        let mut uv = corner_bits(self.base_uv, face, corner);
        if self.side_face_mask & (1 << face) != 0 {
            uv[1] = self.side_height_bias
                + self.side_scale_operator * self.side_height_scale * f32::from(height) / 255.0;
        }
        if face == self.flow_face && flow != [0, 0] {
            let radians = self.flow_direction_operator
                * self.flow_angle_direction
                * f32::from(flow[1]).atan2(f32::from(flow[0]))
                + self.flow_offset_operator * self.flow_angle_offset;
            let fit = radians.cos().abs() + radians.sin().abs();
            let centered = [(uv[0] - 0.5) / fit, (uv[1] - 0.5) / fit];
            uv = [
                0.5 + centered[0] * radians.cos() - centered[1] * radians.sin(),
                0.5 + centered[0] * radians.sin() + centered[1] * radians.cos(),
            ];
        }
        uv
    }
}

fn parse_f32(shader: &str, name: &str) -> f32 {
    let prefix = format!("const {name}: f32 = ");
    let start = shader
        .find(&prefix)
        .unwrap_or_else(|| panic!("liquid shader is missing {name}"))
        + prefix.len();
    let end = shader[start..]
        .find(';')
        .map(|offset| start + offset)
        .expect("shader constant must end with a semicolon");
    shader[start..end]
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("{name} must be a literal f32"))
}

fn parse_u32(shader: &str, name: &str) -> u32 {
    let prefix = format!("const {name}: u32 = ");
    let start = shader
        .find(&prefix)
        .unwrap_or_else(|| panic!("liquid shader is missing {name}"))
        + prefix.len();
    let end = shader[start..]
        .find(';')
        .map(|offset| start + offset)
        .expect("shader constant must end with a semicolon");
    shader[start..end]
        .trim()
        .strip_suffix('u')
        .expect("u32 shader constant must have a u suffix")
        .parse()
        .unwrap_or_else(|_| panic!("{name} must be a literal u32"))
}

fn compact(shader: &str) -> String {
    shader.split_whitespace().collect()
}

fn validate_structural_wiring(shader: &str) {
    let shader = compact(shader);
    let requirements = [
        (
            "liquid_corner_bits(LIQUID_FACE_XZ,face,corner)",
            "face/corner geometry addressing",
            1,
        ),
        (
            "liquid_corner_bits(LIQUID_BASE_UV,face,corner)",
            "face/corner UV addressing",
            1,
        ),
        ("((SIDE_FACE_MASK>>face)&1u)!=0u", "side-face mask test", 1),
        (
            "(uv-vec2(0.5))/(abs(cosine)+abs(sine))",
            "rotated flow fit",
            1,
        ),
        ("face==FLOW_FACE", "flow-face test", 1),
        (
            "local_position.y-f32(block_coordinate.y)",
            "side UV uses already-inset upper heights",
            1,
        ),
        (
            "f32((height_word>>(corner*8u))&255u)/255.0",
            "packed u8 height decode",
            1,
        ),
        (
            "signed_i8(geometry,16u),signed_i8(geometry,24u)",
            "signed X/Z flow call wiring",
            1,
        ),
        (
            "bitcast<i32>((word>>shift)<<24u)>>24u",
            "signed i8 sign extension",
            1,
        ),
    ];
    for (expression, label, expected_count) in requirements {
        assert_eq!(
            shader.matches(expression).count(),
            expected_count,
            "liquid shader changed required {label}: expected {expected_count} occurrence(s) of {expression}",
        );
    }
}

fn parse_flow_direction_operator(shader: &str) -> f32 {
    let shader = compact(shader);
    let positive = "letradians=FLOW_ANGLE_DIRECTION*atan2(f32(flow_z),f32(flow_x))";
    let negative = "letradians=-FLOW_ANGLE_DIRECTION*atan2(f32(flow_z),f32(flow_x))";
    if shader.contains(positive) {
        1.0
    } else if shader.contains(negative) {
        -1.0
    } else {
        panic!("unsupported liquid flow-angle direction expression")
    }
}

fn parse_flow_offset_operator(shader: &str) -> f32 {
    let shader = compact(shader);
    let positive = "atan2(f32(flow_z),f32(flow_x))+FLOW_ANGLE_OFFSET";
    let negative = "atan2(f32(flow_z),f32(flow_x))-FLOW_ANGLE_OFFSET";
    if shader.contains(positive) {
        1.0
    } else if shader.contains(negative) {
        -1.0
    } else {
        panic!("unsupported liquid flow-angle offset expression")
    }
}

fn parse_side_scale_operator(shader: &str) -> f32 {
    let shader = compact(shader);
    if shader.contains("uv.y=SIDE_HEIGHT_BIAS+SIDE_HEIGHT_SCALE*height") {
        1.0
    } else if shader.contains("uv.y=SIDE_HEIGHT_BIAS-SIDE_HEIGHT_SCALE*height") {
        -1.0
    } else {
        panic!("unsupported liquid side-height expression")
    }
}

/// Reads the coordinate masks and checks the shader's decode against the CPU for every corner.
fn parse_corner_masks(shader: &str, name: &str) -> [u32; 2] {
    let prefix = format!("const {name}: vec2<u32> = vec2(");
    let (_, declaration) = shader
        .split_once(&prefix)
        .unwrap_or_else(|| panic!("liquid shader is missing {name}"));
    let (values, _) = declaration
        .split_once(");")
        .expect("mask vector must close");
    let (first, second) = values.split_once(',').expect("mask vector must be a pair");
    let masks = [first, second].map(|value| {
        let digits = value
            .trim()
            .strip_prefix("0x")
            .and_then(|value| value.strip_suffix('u'))
            .expect("mask must be a hexadecimal u32 literal");
        u32::from_str_radix(digits, 16).expect("invalid coordinate mask")
    });
    let decode = shader
        .split_once(
            "fn liquid_corner_bits(coordinates: vec2<u32>, face: u32, corner: u32) -> vec2<f32> {",
        )
        .and_then(|(_, body)| body.split_once('}'))
        .and_then(|(body, _)| body.trim().strip_prefix("return "))
        .and_then(|expression| expression.strip_suffix(';'))
        .expect("expected a single coordinate expression for (coordinates, face, corner)");
    for face in meshing::Face::ALL.map(|face| face as usize) {
        for corner in 0..4 {
            let [x, y] = corner_bits(masks, face, corner);
            let check = format!(
                "const coordinates = vec2({values});
                 const face = {face}u;
                 const corner = {corner}u;
                 const actual = {decode};
                 const_assert actual.x == {x:?} && actual.y == {y:?};"
            );
            naga::front::wgsl::parse_str(&check).unwrap_or_else(|error| {
                panic!(
                    "{name} face {face} corner {corner}: {}",
                    error.emit_to_string(&check)
                )
            });
        }
    }
    masks
}

/// Decodes the coordinates for one packed face and corner.
fn corner_bits(masks: [u32; 2], face: usize, corner: usize) -> [f32; 2] {
    masks.map(|mask| ((mask >> (face * 4 + corner)) & 1) as f32)
}

#[cfg(test)]
mod tests {
    use super::LiquidShaderContract;

    const SHADER: &str = include_str!("../../../src/liquid.wesl");

    fn assert_rejects_mutation(from: &str, to: &str) {
        // `include_str!` preserves checkout line endings. Normalize the source
        // before applying multi-line semantic mutations so this contract tests
        // identical shader text on Windows and Unix worktrees.
        let shader = SHADER.replace("\r\n", "\n");
        let mutated = shader.replacen(from, to, 1);
        assert_ne!(mutated, shader, "mutation source must exist: {from}");
        assert!(
            std::panic::catch_unwind(|| LiquidShaderContract::parse(&mutated)).is_err(),
            "contract accepted structural shader mutation: {from} -> {to}",
        );
    }

    #[test]
    fn decoder_observes_shader_operator_mutations_behaviorally() {
        let baseline = LiquidShaderContract::parse(SHADER);

        let angle_mutation = SHADER.replacen(
            "FLOW_ANGLE_DIRECTION * atan2(f32(flow_z), f32(flow_x))",
            "-FLOW_ANGLE_DIRECTION * atan2(f32(flow_z), f32(flow_x))",
            1,
        );
        let changed_angle = LiquidShaderContract::parse(&angle_mutation);
        assert_ne!(
            baseline.uv(3, 0, 255, [0, 1], false, [0.0, 0.0]),
            changed_angle.uv(3, 0, 255, [0, 1], false, [0.0, 0.0]),
        );

        let side_mutation = SHADER.replacen(
            "SIDE_HEIGHT_BIAS + SIDE_HEIGHT_SCALE * height",
            "SIDE_HEIGHT_BIAS - SIDE_HEIGHT_SCALE * height",
            1,
        );
        let changed_side = LiquidShaderContract::parse(&side_mutation);
        assert_ne!(
            baseline.uv(0, 1, 128, [0, 0], false, [0.0, 0.0]),
            changed_side.uv(0, 1, 128, [0, 0], false, [0.0, 0.0]),
        );
    }

    #[test]
    fn decoder_rejects_shader_address_mask_height_and_flow_wiring_mutations() {
        assert_rejects_mutation("face: u32, corner: u32", "corner: u32, face: u32");
        assert_rejects_mutation("face * 4u + corner", "corner * 4u + face");
        assert_rejects_mutation("face * 4u + corner", "face * 3u + corner");
        assert_rejects_mutation("& vec2(1u)", "& vec2(3u)");
        assert_rejects_mutation(
            "liquid_corner_bits(LIQUID_FACE_XZ, face, corner)",
            "liquid_corner_bits(LIQUID_FACE_XZ, corner, face)",
        );
        assert_rejects_mutation(
            "liquid_corner_bits(LIQUID_BASE_UV, face, corner)",
            "liquid_corner_bits(LIQUID_BASE_UV, corner, face)",
        );
        assert_rejects_mutation("SIDE_FACE_MASK >> face", "SIDE_FACE_MASK >> corner");
        assert_rejects_mutation("face == FLOW_FACE", "face != FLOW_FACE");
        assert_rejects_mutation(
            "(uv - vec2(0.5)) / (abs(cosine) + abs(sine))",
            "(uv - vec2(0.5)) * (abs(cosine) + abs(sine))",
        );
        assert_rejects_mutation(
            "f32((height_word >> (corner * 8u)) & 255u) / 255.0",
            "f32((height_word >> (corner * 8u)) & 255u) / 256.0",
        );
        assert_rejects_mutation(
            "signed_i8(geometry, 16u),\n        signed_i8(geometry, 24u),",
            "signed_i8(geometry, 24u),\n        signed_i8(geometry, 16u),",
        );
        assert_rejects_mutation(
            "bitcast<i32>((word >> shift) << 24u) >> 24u",
            "bitcast<i32>((word >> shift) << 24u) >> 23u",
        );
    }
}
