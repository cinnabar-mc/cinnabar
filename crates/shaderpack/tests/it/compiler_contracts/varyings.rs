//! Raster linkage after preprocessing and fragment input pruning.

use super::*;
use naga::{Binding, Expression, Handle, Interpolation, Sampling, Scalar, Statement, TypeInner};
use std::collections::BTreeMap;

/// Translates and independently validates both GPU modules of an in-memory final pass.
fn final_pass(vertex: &str, fragment: &str) -> (naga::Module, naga::Module) {
    let translation = ShaderPack::new(PackSource::from_files([
        ("final.vsh", vertex),
        ("final.fsh", fragment),
    ]))
    .translate(&TranslateConfig::default());
    let pass = program(&translation, "final");
    reflection(pass);
    let stage = |index: usize| {
        let compiled = pass.stages[index].result.as_ref().unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&compiled.module)
        .unwrap();
        compiled.module.clone()
    };
    (stage(0), stage(1))
}

/// Checks a single live location so neither pruning nor packing can mask a binding mismatch.
fn check_qualifiers(
    ty: &str,
    output: &str,
    input: &str,
    interpolation: Interpolation,
    sampling: Option<Sampling>,
) {
    let (vertex, fragment) = final_pass(
        &format!(
            "#version 450\n{output} out {ty} uv;
            void main() {{ uv={ty}(1); gl_Position=vec4(1.); }}"
        ),
        &format!(
            "#version 450\n{input} in {ty} uv; out vec4 color;
            void main() {{ color=vec4(vec2(uv),0.,1.); }}"
        ),
    );
    let expected = Binding::Location {
        location: 0,
        interpolation: Some(interpolation),
        sampling,
        blend_src: None,
        per_primitive: false,
    };
    let result = vertex.entry_points[0].function.result.as_ref().unwrap();
    let TypeInner::Struct { members, .. } = &vertex.types[result.ty].inner else {
        panic!()
    };
    assert!(
        members
            .iter()
            .any(|m| m.binding.as_ref() == Some(&expected))
    );
    let [arg] = fragment.entry_points[0].function.arguments.as_slice() else {
        panic!()
    };
    assert_eq!(arg.binding.as_ref(), Some(&expected));
}

#[test]
fn fragment_qualifiers_win_when_only_one_stage_specifies_them() {
    for (qualifier, sampling) in [
        ("centroid", Sampling::Centroid),
        ("sample", Sampling::Sample),
    ] {
        check_qualifiers(
            "vec2",
            "",
            qualifier,
            Interpolation::Perspective,
            Some(sampling),
        );
    }
    check_qualifiers("vec2", "", "flat", Interpolation::Flat, None);
    check_qualifiers(
        "vec2",
        "flat",
        "",
        Interpolation::Perspective,
        Some(Sampling::Center),
    );
}

#[test]
fn flat_varyings_ignore_centroid_and_sample_even_when_flat_is_implicit() {
    for qualifier in ["centroid", "sample"] {
        let flat = format!("flat {qualifier}");
        check_qualifiers("vec2", &flat, &flat, Interpolation::Flat, None);
        check_qualifiers("ivec2", qualifier, qualifier, Interpolation::Flat, None);
    }
}

#[test]
fn final_removes_unread_outputs_and_closes_holes_below_the_last_live_varying() {
    let vertex = "#version 120
        varying vec4 a[24], z;
        varying vec2 unused;
        void main() {
            unused = vec2(0.25);
            a[1] = vec4(unused, 0.0, 1.0);
            gl_TexCoord[0] = a[1];
            gl_TexCoord[7] = vec4(0.5);
            gl_FogFragCoord = 0.75;
            gl_FrontColor = gl_Color;
            z = gl_TexCoord[0];
            gl_Position = vec4(unused, 0.0, 1.0);
        }";
    let fragment = "#version 120
        varying vec4 a[24], z;
        varying vec2 unused;
        #define PICK gl_TexCoord[7]
        void main() {
            // gl_TexCoord[0] and unused are vertex-only reads.
            #if 0
            gl_FragColor = a[0] + vec4(unused, 0.0, 1.0);
            #endif
            gl_FragColor = z + PICK + gl_Color + vec4(gl_FogFragCoord);
        }";
    let (vertex, fragment) = final_pass(vertex, fragment);
    let outputs = interface_locations(&vertex, true);
    assert_eq!(outputs, interface_locations(&fragment, false));
    assert_eq!(
        outputs,
        [
            ("iris_FogFragCoord", 0),
            ("iris_FrontColor", 1),
            ("iris_TexCoord7", 2),
            ("z", 3),
        ]
    );
}

const DECLARATIONS: &str = "out float f0,f1,f2,f3,f4,f5,f6,f7;
out vec2 t0,t1,t2,t3,t4,t5,t6,t7;
out vec3 v0,v1,v2,v3,v4,v5,v6,v7;
flat out int i0,i1,i2,i3;
flat out uint u0,u1,u2,u3;
flat out float flag0,flag1;
noperspective out vec2 line0,line1;
centroid out vec2 edge0,edge1;
sample out vec2 pixel0,pixel1;
out vec4 tint;";

const WRITES: &str = "f0=1.; f1=2.; f2=3.; f3=4.; f4=5.; f5=6.; f6=7.; f7=8.;
t0=vec2(1.); t1=vec2(2.); t2=vec2(3.); t3=vec2(4.);
t4=vec2(5.); t5=vec2(6.); t6=vec2(7.); t7=vec2(8.);
v0=vec3(1.); v1=vec3(2.); v2=vec3(3.); v3=vec3(4.);
v4=vec3(5.); v5=vec3(6.); v6=vec3(7.); v7=vec3(8.);
i0=-1; i1=-2; i2=-3; i3=-4; u0=1u; u1=2u; u2=3u; u3=4u;
flag0=0.; flag1=1.; line0=t0; line1=t1; edge0=t2; edge1=t3; pixel0=t4; pixel1=t5;
tint=vec4(0.5);";

const READS: &str = "float f=f0+f1+f2+f3+f4+f5+f6+f7+flag0+flag1;
vec2 t=t0+t1+t2+t3+t4+t5+t6+t7+line0+line1+edge0+edge1+pixel0+pixel1;
vec3 v=v0+v1+v2+v3+v4+v5+v6+v7;
color=tint+vec4(v,f)+vec4(t,float(i0+i1+i2+i3),float(u0+u1+u2+u3));";

#[test]
fn final_packs_live_components_by_numeric_type_interpolation_and_sampling() {
    let vertex = format!(
        "#version 450 compatibility\n{DECLARATIONS}
        out vec4 unused;
        void main() {{ {WRITES} unused=tint; gl_TexCoord[0]=unused; gl_TexCoord[7]=tint; gl_Position=vec4(1.); }}"
    );
    let inputs = DECLARATIONS
        .lines()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
        .replace("out ", "in ");
    let fragment = format!(
        "#version 450 compatibility\n{inputs}
        out vec4 color;
        void main() {{ {READS} color+=gl_TexCoord[7]; color.x+=gl_FragCoord.x; }}"
    );
    let (vertex, fragment) = final_pass(&vertex, &fragment);
    for (module, output) in [(&vertex, true), (&fragment, false)] {
        let mut locations: Vec<_> = interface_locations(module, output)
            .into_iter()
            .map(|(_, location)| location)
            .collect();
        locations.sort_unstable();
        assert_eq!(locations, (0..20).collect::<Vec<_>>());
    }
    check_values(&vertex, &fragment);
}

/// Identity of one component crossing the raster interface.
#[derive(Clone, Debug, PartialEq)]
struct Channel {
    name: String,
    component: u32,
    scalar: Scalar,
    binding: Binding,
}

/// Follows value-preserving copies and constructors down to a vertex global or fragment input.
fn channels(
    module: &naga::Module,
    value: Handle<Expression>,
    binding: Option<&Binding>,
    outputs: &BTreeMap<u32, Vec<Channel>>,
) -> Vec<Channel> {
    let function = &module.entry_points[0].function;
    match &function.expressions[value] {
        Expression::Load { pointer } => {
            let Expression::GlobalVariable(global) = function.expressions[*pointer] else {
                panic!("expected a vertex output load");
            };
            let global = &module.global_variables[global];
            let (size, scalar) = module.types[global.ty]
                .inner
                .vector_size_and_scalar()
                .unwrap();
            (0..size.map_or(1, u32::from))
                .map(|component| Channel {
                    name: global.name.clone().unwrap(),
                    component,
                    scalar,
                    binding: binding.unwrap().clone(),
                })
                .collect()
        }
        Expression::FunctionArgument(index) => {
            let arg = &function.arguments[*index as usize];
            let Some(Binding::Location { location, .. }) = arg.binding else {
                return Vec::new();
            };
            let data = outputs[&location].clone();
            let (size, scalar) = module.types[arg.ty].inner.vector_size_and_scalar().unwrap();
            assert_eq!(data.len(), size.map_or(1, |n| n as usize));
            for c in &data {
                assert_eq!(c.scalar, scalar);
                assert_eq!(Some(&c.binding), arg.binding.as_ref());
            }
            data
        }
        Expression::AccessIndex { base, index } => {
            vec![channels(module, *base, binding, outputs)[*index as usize].clone()]
        }
        Expression::Compose { components, .. } => components
            .iter()
            .flat_map(|&part| channels(module, part, binding, outputs))
            .collect(),
        other => panic!("unexpected varying conversion {other:?}"),
    }
}

/// Checks every fragment copy against its vertex source, including split vectors and qualifiers.
fn check_values(vertex: &naga::Module, fragment: &naga::Module) {
    let function = &vertex.entry_points[0].function;
    let Some(Statement::Return {
        value: Some(result),
    }) = function.body.last()
    else {
        panic!()
    };
    let Expression::Compose { ty, components } = &function.expressions[*result] else {
        panic!()
    };
    let TypeInner::Struct { members, .. } = &vertex.types[*ty].inner else {
        panic!()
    };
    let mut outputs = BTreeMap::new();
    for (member, &value) in members.iter().zip(components) {
        if let Some(Binding::Location { location, .. }) = member.binding {
            let data = channels(vertex, value, member.binding.as_ref(), &outputs);
            outputs.insert(location, data);
        }
    }
    let function = &fragment.entry_points[0].function;
    let mut checked = 0;
    for statement in function.body.iter() {
        let Statement::Store { pointer, value } = *statement else {
            continue;
        };
        let Expression::GlobalVariable(global) = function.expressions[pointer] else {
            continue;
        };
        let global = &fragment.global_variables[global];
        let name = global.name.as_deref().unwrap();
        if name == "gl_FragCoord" {
            continue;
        }
        let data = channels(fragment, value, None, &outputs);
        let (size, scalar) = fragment.types[global.ty]
            .inner
            .vector_size_and_scalar()
            .unwrap();
        assert_eq!(data.len(), size.map_or(1, |n| n as usize));
        let policy = if name.starts_with("flag") || scalar != Scalar::F32 {
            (Interpolation::Flat, None)
        } else if name.starts_with("line") {
            (Interpolation::Linear, None)
        } else if name.starts_with("edge") {
            (Interpolation::Perspective, Some(Sampling::Centroid))
        } else if name.starts_with("pixel") {
            (Interpolation::Perspective, Some(Sampling::Sample))
        } else {
            (Interpolation::Perspective, Some(Sampling::Center))
        };
        for (index, c) in data.iter().enumerate() {
            assert_eq!(c.name, name);
            assert_eq!(c.component, index as u32, "{name}");
            assert_eq!(c.scalar, scalar, "{name}");
            let Binding::Location {
                interpolation,
                sampling,
                ..
            } = c.binding
            else {
                panic!()
            };
            assert_eq!((interpolation.unwrap(), sampling), policy, "{name}");
        }
        checked += 1;
    }
    assert_eq!(checked, 42);
}

#[test]
fn static_struct_array_and_matrix_reads_keep_only_their_live_leaves() {
    let (vertex, fragment) = final_pass(
        "#version 450
        struct SampleData { vec4 light; vec3 normal; };
        out SampleData samples[20]; out mat3 frame;
        void main() { samples[17].light=vec4(0.5); frame=mat3(1.); gl_Position=vec4(1.); }",
        "#version 450
        struct SampleData { vec4 light; vec3 normal; };
        in SampleData samples[20]; in mat3 frame; out vec4 color;
        vec4 readLight() { return samples[17].light; }
        void main() { color=readLight()+vec4(frame[2],1.); }",
    );
    for (module, output) in [(&vertex, true), (&fragment, false)] {
        let locations = interface_locations(module, output);
        assert_eq!(locations, [("iris_v_frame_2", 0), ("iris_v_samples_34", 1)]);
    }
}

#[test]
fn a_dynamic_array_index_keeps_every_possible_element() {
    let (vertex, fragment) = final_pass(
        "#version 450
        out vec2 samples[32];
        void main() { for (int i=0;i<32;i++) samples[i]=vec2(float(i)); gl_Position=vec4(1.); }",
        "#version 450
        in vec2 samples[32]; out vec4 color;
        void main() { color=vec4(samples[int(gl_FragCoord.x) % 32],0.,1.); }",
    );
    for (module, output) in [(&vertex, true), (&fragment, false)] {
        assert_eq!(interface_locations(module, output).len(), 16);
    }
}

#[test]
fn small_programs_drop_unused_legacy_outputs_without_packing_live_vectors() {
    let (vertex, fragment) = final_pass(
        "#version 120
        varying vec2 uv;
        void main() {
            gl_FrontColor=vec4(0.5); gl_FrontSecondaryColor=gl_FrontColor;
            uv=vec2(0.25); gl_Position=vec4(1.);
        }",
        "#version 120
        varying vec2 uv;
        void main() { gl_FragColor=gl_SecondaryColor+vec4(uv,0.,1.); }",
    );
    for (module, output) in [(&vertex, true), (&fragment, false)] {
        assert_eq!(
            interface_locations(module, output),
            [("iris_FrontSecondaryColor", 0), ("uv", 1)]
        );
    }
}

#[test]
fn packing_does_not_hide_a_mismatched_source_type_at_a_sparse_location() {
    let translated = translate(
        "#version 450
        layout(location=30) out vec2 a;
        void main() { a=vec2(0.25); gl_Position=vec4(1.); }",
        "#version 450
        layout(location=30) in vec3 b; out vec4 color;
        void main() { color=vec4(b,1.); }",
    );
    let pass = program(&translated, "composite");
    assert!(!pass.is_ok());
    assert!(
        pass.diagnostics
            .iter()
            .any(|error| error.phase == Phase::Link)
    );
}

#[test]
fn sparse_renamed_input_and_missing_producer_share_a_slot_without_losing_the_zero() {
    let (vertex, fragment) = final_pass(
        "#version 450
        layout(location=28) out vec3 source;
        void main() { source=vec3(1.,2.,3.); gl_Position=vec4(1.); }",
        "#version 450
        layout(location=29) in float missing;
        layout(location=28) in vec3 renamed; out vec4 color;
        void main() { color=vec4(renamed,missing); }",
    );
    assert_eq!(interface_locations(&vertex, true), [("source", 0)]);
    assert_eq!(interface_locations(&fragment, false), [("renamed", 0)]);
    let function = &vertex.entry_points[0].function;
    let Some(Statement::Return {
        value: Some(result),
    }) = function.body.last()
    else {
        panic!()
    };
    let Expression::Compose { components, .. } = &function.expressions[*result] else {
        panic!()
    };
    let Expression::Compose {
        components: lanes, ..
    } = &function.expressions[*components.last().unwrap()]
    else {
        panic!()
    };
    assert_eq!(lanes.len(), 4);
    assert!(matches!(
        function.expressions[lanes[3]],
        Expression::ZeroValue(_)
    ));
}
