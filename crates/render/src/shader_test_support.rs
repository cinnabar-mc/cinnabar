//! Naga checks that tie bind group layouts to what shader stages actually read.

/// Whether the shader's fragment entry point reads the global at `group`/`binding`.
pub(crate) fn fragment_reads_binding(source: &str, group: u32, binding: u32) -> bool {
    let module = naga::front::wgsl::parse_str(source).expect("shader parses");
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("shader validates");
    let (index, _) = module
        .entry_points
        .iter()
        .enumerate()
        .find(|(_, entry)| entry.stage == naga::ShaderStage::Fragment)
        .expect("fragment entry point");
    let entry = info.get_entry_point(index);
    module.global_variables.iter().any(|(handle, global)| {
        global
            .binding
            .as_ref()
            .is_some_and(|slot| slot.group == group && slot.binding == binding)
            && !entry[handle].is_empty()
    })
}

/// Checks each used binding is available to the shader stage that actually accesses it.
pub(crate) fn assert_binding_visibility(
    source: &str,
    group: u32,
    layout: &bevy::render::render_resource::BindGroupLayoutDescriptor,
) {
    use bevy::render::render_resource::ShaderStages;
    let module = naga::front::wgsl::parse_str(source).expect("shader parses");
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("shader validates");
    for (index, entry) in module.entry_points.iter().enumerate() {
        let stage = match entry.stage {
            naga::ShaderStage::Vertex => ShaderStages::VERTEX,
            naga::ShaderStage::Fragment => ShaderStages::FRAGMENT,
            naga::ShaderStage::Compute => ShaderStages::COMPUTE,
            _ => continue,
        };
        for (handle, global) in module.global_variables.iter() {
            let Some(binding) = &global.binding else {
                continue;
            };
            if binding.group != group || info.get_entry_point(index)[handle].is_empty() {
                continue;
            }
            let declared = layout
                .entries
                .iter()
                .find(|slot| slot.binding == binding.binding)
                .expect("every used shader resource has a layout entry");
            assert!(
                declared.visibility.contains(stage),
                "group {group} binding {} is unavailable to {:?}",
                binding.binding,
                entry.stage
            );
        }
    }
}

/// The uniform struct bound at `group`/`binding`, with its members and byte span.
fn uniform_struct(
    module: &naga::Module,
    group: u32,
    binding: u32,
) -> (
    naga::Handle<naga::GlobalVariable>,
    &[naga::StructMember],
    u32,
) {
    let slot = naga::ResourceBinding { group, binding };
    let (handle, variable) = module
        .global_variables
        .iter()
        .find(|(_, variable)| variable.binding == Some(slot))
        .expect("shader binds the uniform");
    let naga::TypeInner::Struct { members, span } = &module.types[variable.ty].inner else {
        panic!("group {group} binding {binding} is not a struct");
    };
    (handle, members, *span)
}

/// The byte size the shader declares for the uniform struct at `group`/`binding`.
pub(crate) fn uniform_span(module: &naga::Module, group: u32, binding: u32) -> u64 {
    u64::from(uniform_struct(module, group, binding).2)
}

/// Whether any function loads colour from `field` of the uniform struct at `group`/`binding`.
/// A swizzle, a colour channel or a copy of the struct counts; reading only `.w` does not.
pub(crate) fn loads_uniform_field(
    module: &naga::Module,
    group: u32,
    binding: u32,
    field: &str,
) -> bool {
    let (uniform, members, _) = uniform_struct(module, group, binding);
    let field = members
        .iter()
        .position(|member| member.name.as_deref() == Some(field))
        .expect("uniform field") as u32;
    module
        .functions
        .iter()
        .map(|(_, function)| function)
        .chain(module.entry_points.iter().map(|entry| &entry.function))
        .any(|function| {
            let is_field = |pointer: naga::Handle<naga::Expression>| {
                let naga::Expression::AccessIndex { base, index } = function.expressions[pointer]
                else {
                    return false;
                };
                index == field
                    && matches!(
                        function.expressions[base],
                        naga::Expression::GlobalVariable(global) if global == uniform
                    )
            };
            function.expressions.iter().any(|(_, expression)| {
                let naga::Expression::Load { pointer } = *expression else {
                    return false;
                };
                is_field(pointer)
                    || match function.expressions[pointer] {
                        naga::Expression::AccessIndex { base, index } => {
                            index != 3 && is_field(base)
                        }
                        naga::Expression::Access { base, .. } => is_field(base),
                        naga::Expression::GlobalVariable(global) => global == uniform,
                        _ => false,
                    }
            })
        })
}

/// Reading colour one channel at a time must not hide it from the fog checks.
#[test]
fn uniform_colour_loads_are_found_by_channel() {
    for (body, loads_colour) in [
        ("return atmosphere.fog_color_start.rgb.r;", true),
        ("return atmosphere.fog_color_start.r;", true),
        ("return atmosphere.fog_color_start.g;", true),
        ("return atmosphere.fog_color_start.b;", true),
        ("return atmosphere.fog_color_start[channel];", true),
        (
            "let copied = atmosphere; return copied.fog_color_start.r;",
            true,
        ),
        ("return atmosphere.fog_color_start.w;", false),
        ("return atmosphere.fog_gamma.r;", false),
    ] {
        let source = format!(
            "struct Atmosphere {{ fog_color_start: vec4<f32>, fog_gamma: vec4<f32> }}
            @group(1) @binding(1) var<uniform> atmosphere: Atmosphere;
            fn read(channel: u32) -> f32 {{ {body} }}"
        );
        let module = naga::front::wgsl::parse_str(&source).expect("shader parses");
        assert_eq!(
            loads_uniform_field(&module, 1, 1, "fog_color_start"),
            loads_colour,
            "{body}"
        );
    }
}
