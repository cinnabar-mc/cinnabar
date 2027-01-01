use crate::shader_safety;
use crate::shader_source;
// Every shader validates, not just parses: naga's parser accepts colliding varying locations
// and reserved identifiers that fail pipeline creation at runtime and silently skip the pass.

use crate::motion_blur_shader;
use crate::nametag_shader;
use crate::tint_bake_plan;
use crate::ui_shader;

/// Resolve the vanilla shader for standalone validation.
fn standalone(source: &str) -> String {
    standalone_with(source, &[])
}

/// Resolves the vanilla shader with pipeline `definitions` enabled.
fn standalone_with(source: &str, definitions: &[&str]) -> String {
    let shader = shader_safety::from_actor_wesl(
        source,
        "standalone.wesl",
        render_model::ACTOR_GPU_INSTANCE_WORDS,
        render_model::ACTOR_RIG_VERTEX_WORDS,
    );
    let bevy::shader::Source::Wesl(source) = shader.source else {
        panic!("checked constructor must produce WESL");
    };
    shader_source::standalone(&source, definitions)
}

/// Checks emitted sampling and gradient order for divergent fragments.
fn assert_explicit_fragment_samples(source: &str, entry_name: &str) {
    let module = naga::front::wgsl::parse_str(source).expect("fragment shader parses");
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("fragment shader validates");
    let function = module
        .entry_points
        .iter()
        .find(|entry| entry.name == entry_name)
        .map(|entry| &entry.function)
        .or_else(|| {
            module
                .functions
                .iter()
                .find(|(_, function)| function.name.as_deref() == Some(entry_name))
                .map(|(_, function)| function)
        })
        .expect("fragment sampling function exists");
    let mut samples = 0;
    for (_, expression) in function.expressions.iter() {
        if let naga::Expression::ImageSample { level, .. } = expression {
            assert!(
                matches!(level, naga::SampleLevel::Gradient { .. }),
                "{entry_name} must supply the original sample footprint explicitly"
            );
            samples += 1;
        }
    }
    assert!(samples > 0, "the fragment's sampling contract is exercised");
    let mut branched = false;
    let mut derivatives = 0;
    for statement in function.body.iter() {
        match statement {
            naga::Statement::Emit(range) => {
                for handle in range.clone() {
                    if matches!(
                        function.expressions[handle],
                        naga::Expression::Derivative { .. }
                    ) {
                        assert!(
                            !branched,
                            "{entry_name} computes gradients before rejection"
                        );
                        derivatives += 1;
                    }
                }
            }
            naga::Statement::If { .. }
            | naga::Statement::Switch { .. }
            | naga::Statement::Kill
            | naga::Statement::Return { .. } => branched = true,
            _ => {}
        }
    }
    assert!(
        derivatives >= 2,
        "the fragment computes both screen-space gradients"
    );
}

#[test]
fn divergent_fragments_keep_explicit_gradients_before_rejection() {
    let actor = include_str!("../../src/actor.wesl");
    for (raw, entry_name, definitions) in [
        (actor, "actor_colour", &[][..]),
        (actor, "actor_colour", &["ALPHA_TO_COVERAGE"][..]),
        (
            include_str!("../../src/hand_rig.wesl"),
            "hand_fragment",
            &[][..],
        ),
    ] {
        assert_explicit_fragment_samples(&standalone_with(raw, definitions), entry_name);
    }
    let shader = shader_safety::from_block_entity_wesl(
        include_str!("../../src/block_entity/block_entity.wesl"),
        "block entity gradients",
        render_model::BLOCK_ENTITY_VERTEX_WORDS,
        render_model::BLOCK_SELECTION_VERTICES_PER_EDGE,
    );
    let bevy::shader::Source::Wesl(source) = shader.source else {
        panic!("block entity constructor produces WESL");
    };
    let source = shader_source::standalone(&source, &[]);
    for entry in [
        "block_entity_overlay",
        "block_entity_crack",
        "portal_fragment",
    ] {
        assert_explicit_fragment_samples(&source, entry);
    }
}

type Callee = naga::Handle<naga::Function>;

/// Visits calls in nested control flow without following calls into other functions.
fn visit_calls(
    block: &naga::Block,
    visit: &mut impl FnMut(Callee, &[naga::Handle<naga::Expression>]),
) {
    for statement in block.iter() {
        match statement {
            naga::Statement::Call {
                function,
                arguments,
                ..
            } => visit(*function, arguments),
            naga::Statement::Block(inner) => visit_calls(inner, visit),
            naga::Statement::If { accept, reject, .. } => {
                visit_calls(accept, visit);
                visit_calls(reject, visit);
            }
            naga::Statement::Switch { cases, .. } => {
                for case in cases {
                    visit_calls(&case.body, visit);
                }
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => {
                visit_calls(body, visit);
                visit_calls(continuing, visit);
            }
            _ => {}
        }
    }
}

/// Every function of `module`, entry points included.
fn all_functions(module: &naga::Module) -> impl Iterator<Item = &naga::Function> {
    let entries = module.entry_points.iter().map(|entry| &entry.function);
    module
        .functions
        .iter()
        .map(|(_, function)| function)
        .chain(entries)
}

/// Lists calls that pass a function's own matrix parameter on to another function.
///
/// Built-in shaders avoid this valid pattern for Adreno compiler compatibility.
fn forwarded_matrix_arguments(module: &naga::Module) -> Vec<String> {
    let mut found = Vec::new();
    for function in all_functions(module) {
        visit_calls(&function.body, &mut |callee, arguments| {
            for argument in arguments {
                let naga::Expression::FunctionArgument(index) = function.expressions[*argument]
                else {
                    continue;
                };
                let parameter = &function.arguments[index as usize];
                if matches!(
                    module.types[parameter.ty].inner,
                    naga::TypeInner::Matrix { .. }
                ) {
                    found.push(format!(
                        "{} forwards {} to {}",
                        function.name.as_deref().unwrap_or("?"),
                        parameter.name.as_deref().unwrap_or("?"),
                        module.functions[callee].name.as_deref().unwrap_or("?"),
                    ));
                }
            }
        });
    }
    found
}

/// Lists functions that divide a product by a constant its own constant factor is no multiple
/// of, such as `index * 3u / 2u`, following a dividend passed as an argument to its callers.
///
/// Terrain shaders avoid this valid pattern: an Adreno 825 appears to fold the two constants.
fn divided_products(module: &naga::Module) -> Vec<String> {
    use naga::{BinaryOperator, Expression, Literal};
    /// The value of an unsigned literal.
    fn literal(function: &naga::Function, handle: naga::Handle<Expression>) -> Option<u32> {
        match function.expressions[handle] {
            Expression::Literal(Literal::U32(value)) => Some(value),
            _ => None,
        }
    }
    /// Whether `dividend` is a product, here or in a caller, that `divisor` does not divide.
    fn uneven(
        module: &naga::Module,
        function: &naga::Function,
        dividend: naga::Handle<Expression>,
        divisor: u32,
    ) -> bool {
        match function.expressions[dividend] {
            Expression::Binary {
                op: BinaryOperator::Multiply,
                left,
                right,
            } => literal(function, left)
                .or_else(|| literal(function, right))
                .is_some_and(|factor| !factor.is_multiple_of(divisor)),
            Expression::FunctionArgument(index) => {
                let mut found = false;
                for caller in all_functions(module) {
                    visit_calls(&caller.body, &mut |callee, arguments| {
                        found |= std::ptr::eq(&module.functions[callee], function)
                            && uneven(module, caller, arguments[index as usize], divisor);
                    });
                }
                found
            }
            _ => false,
        }
    }
    let mut found = Vec::new();
    for function in all_functions(module) {
        for (_, expression) in function.expressions.iter() {
            let Expression::Binary { op, left, right } = *expression else {
                continue;
            };
            let divisor = match (op, literal(function, right)) {
                (BinaryOperator::Divide, Some(divisor)) => divisor,
                (BinaryOperator::ShiftRight, Some(shift)) => 1 << shift,
                _ => continue,
            };
            if uneven(module, function, left, divisor) {
                found.push(function.name.clone().unwrap_or_default());
            }
        }
    }
    found
}

#[test]
fn terrain_shaders_never_divide_an_uneven_index_product() {
    let witness = "fn half(index: u32) -> u32 { return index / 2u; }
        fn even(index: u32) -> u32 { return half(index * 2u); }";
    let parse = |source: &str| naga::front::wgsl::parse_str(source).expect("shader parses");
    assert_eq!(divided_products(&parse(witness)), Vec::<String>::new());
    let uneven = format!("{witness} fn uneven(index: u32) -> u32 {{ return half(index * 3u); }}");
    assert_eq!(divided_products(&parse(&uneven)), ["half"]);
    for (name, source) in [
        ("chunk.wesl", include_str!("../../src/chunk.wesl")),
        ("model.wesl", include_str!("../../src/model.wesl")),
        ("liquid.wesl", include_str!("../../src/liquid.wesl")),
    ] {
        for definitions in [&[][..], &["PACKED_TERRAIN"][..], &["TERRAIN_UNITS"][..]] {
            let module = parse(&shader_source::standalone(source, definitions));
            let found = divided_products(&module);
            assert_eq!(found, Vec::<String>::new(), "{name} {definitions:?}");
        }
    }
}

#[test]
fn block_entity_stages_never_forward_matrix_parameters() {
    let shader = shader_safety::from_block_entity_wesl(
        include_str!("../../src/block_entity/block_entity.wesl"),
        "block entity driver calls",
        render_model::BLOCK_ENTITY_VERTEX_WORDS,
        render_model::BLOCK_SELECTION_VERTICES_PER_EDGE,
    );
    let bevy::shader::Source::Wesl(source) = shader.source else {
        panic!("block entity constructor produces WESL");
    };
    let module = naga::front::wgsl::parse_str(&shader_source::standalone(&source, &[]))
        .expect("block entity shader parses");
    for entry in ["portal_vertex", "selection_line_vertex"] {
        assert!(
            module.entry_points.iter().any(|point| point.name == entry),
            "{entry} remains in the checked module"
        );
    }
    assert_eq!(forwarded_matrix_arguments(&module), Vec::<String>::new());
}

#[test]
fn dragon_dissolve_passes_preserve_identical_vertex_depths() {
    let module = naga::front::wgsl::parse_str(&standalone(include_str!("../../src/actor.wesl")))
        .expect("production actor shader parses");
    let vertex = module
        .entry_points
        .iter()
        .find(|entry| entry.stage == naga::ShaderStage::Vertex)
        .expect("actor vertex entry point");
    let result = vertex.function.result.as_ref().expect("vertex output");
    let naga::TypeInner::Struct { members, .. } = &module.types[result.ty].inner else {
        panic!("actor vertex output is a struct");
    };
    let position = members.iter().find_map(|member| match member.binding {
        Some(naga::Binding::BuiltIn(naga::BuiltIn::Position { invariant })) => Some(invariant),
        _ => None,
    });
    assert_eq!(
        position,
        Some(true),
        "the Equal-depth dissolve color pass requires invariant vertex positions"
    );
}

#[test]
fn exact_position_world_shaders_preserve_invariant_clip_positions() {
    let nametag = nametag_shader::from_wesl(include_str!("../../src/nametag.wesl"), "nametag.wesl");
    let bevy::shader::Source::Wesl(nametag_source) = nametag.source else {
        panic!("nametag shader constructor must produce WESL");
    };
    let shaders = [
        (
            "actor.wesl",
            standalone(include_str!("../../src/actor.wesl")),
        ),
        (
            "dropped_item.wesl",
            standalone(include_str!("../../src/dropped_item.wesl")),
        ),
        (
            "nametag.wesl",
            shader_source::standalone(&nametag_source, &["NAMETAG_ALPHA_TEST"]),
        ),
        (
            "particles.wesl",
            standalone(include_str!("../../src/particles.wesl")),
        ),
    ];
    for (name, source) in shaders {
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|error| panic!("{name} parses: {error}"));
        let vertex = module
            .entry_points
            .iter()
            .find(|entry| entry.stage == naga::ShaderStage::Vertex)
            .unwrap_or_else(|| panic!("{name} has a vertex entry point"));
        let result = vertex.function.result.as_ref().expect("vertex output");
        let naga::TypeInner::Struct { members, .. } = &module.types[result.ty].inner else {
            panic!("{name} vertex output is a struct");
        };
        let invariant = members.iter().find_map(|member| match member.binding {
            Some(naga::Binding::BuiltIn(naga::BuiltIn::Position { invariant })) => Some(invariant),
            _ => None,
        });
        assert_eq!(
            invariant,
            Some(true),
            "{name} must mark @builtin(position) @invariant so Metal fast-math cannot reassociate camera-relative remainders"
        );
    }
}

#[test]
fn every_shader_parses_and_validates() {
    let mut failures = Vec::new();
    let mut validated = 0;
    for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !(name.ends_with(".wgsl") || name.ends_with(".wesl"))
            || name == "lighting.wesl"
            || name == "biome_tint.wesl"
            || name == "material.wesl"
            || name == "chunk_bindings.wesl"
            // Spliced into `ui.wgsl`, which validates it through the production constructor.
            || name == "ui_texture_vertex.wgsl"
        {
            continue;
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        let source = if name == "ui.wgsl" {
            // Exercise the exact production constructor, including its renderer-owned style
            // constant injection, without publishing a test-only runtime API.
            let shader = ui_shader::from_wgsl(&raw, path.to_string_lossy());
            let bevy::shader::Source::Wgsl(source) = shader.source else {
                panic!("UI shader constructor must produce WGSL");
            };
            standalone(&source)
        } else if name == "motion_blur.wgsl" {
            // The production constructor injects the shared motion tile size.
            standalone(&motion_blur_shader::source(&raw, false))
        } else if name == "terrain_tint_bake.wesl" {
            // The production constructor substitutes the bake workgroup size.
            shader_source::composed_prepared_with(
                &tint_bake_plan::shader_source(&raw),
                &[],
                Vec::new(),
            )
        } else if name == "transparent_terrain.wesl" {
            // Composes the liquid and model modules, whose shared names only the composer resolves.
            shader_source::composed(&raw, &[])
        } else if name == "nametag.wesl" {
            let shader = nametag_shader::from_wesl(&raw, path.to_string_lossy());
            let bevy::shader::Source::Wesl(source) = shader.source else {
                panic!("nametag shader constructor must produce WESL");
            };
            // Validate the tested-glyph specialization; Bevy preprocesses this define at runtime.
            shader_source::standalone(&source, &["NAMETAG_ALPHA_TEST"])
        } else if matches!(name.as_str(), "actor.wesl" | "hand_rig.wesl") {
            let shader = shader_safety::from_actor_wesl(
                &raw,
                path.to_string_lossy(),
                render_model::ACTOR_GPU_INSTANCE_WORDS,
                render_model::ACTOR_RIG_VERTEX_WORDS,
            );
            let bevy::shader::Source::Wesl(source) = shader.source else {
                panic!("packed actor constructor must produce WESL");
            };
            standalone(&source)
        } else if name == "actor_solid.wesl" {
            // Shares the actor module's interface under the flag its pipeline always sets.
            shader_source::actor_solid()
        } else {
            standalone(&raw)
        };
        match naga::front::wgsl::parse_str(&source) {
            Err(error) => failures.push(format!("{name}: {error}")),
            Ok(module) => {
                if name == "ui.wgsl" {
                    let viewport_bytes = module.types.iter().find_map(|(_, ty)| {
                        if ty.name.as_deref() == Some("UiViewport")
                            && let naga::TypeInner::Struct { span, .. } = ty.inner
                        {
                            Some(span as usize)
                        } else {
                            None
                        }
                    });
                    assert_eq!(
                        viewport_bytes,
                        Some(std::mem::size_of::<ui_shader::UiViewportUniform>())
                    );
                }
                if let Err(error) = naga::valid::Validator::new(
                    naga::valid::ValidationFlags::all(),
                    naga::valid::Capabilities::all(),
                )
                .validate(&module)
                {
                    failures.push(format!("{name}: {error:?}"));
                }
                for call in forwarded_matrix_arguments(&module) {
                    failures.push(format!("{name}: {call}"));
                }
            }
        }
        validated += 1;
    }
    assert!(validated >= 10, "shader sources were not found");
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn render_fragment_interfaces_fit_fifteen_slots_including_builtins() {
    // Raspberry Pi V3DV exposes fifteen inter-stage variables, and wgpu counts
    // front-facing, sample-index and sample-mask inputs against that budget.
    fn slots(
        module: &naga::Module,
        ty: naga::Handle<naga::Type>,
        binding: Option<&naga::Binding>,
    ) -> u32 {
        match binding {
            Some(naga::Binding::Location { location, .. }) => {
                assert!(
                    *location < 14,
                    "location {location} leaves no fifteenth slot for front-facing"
                );
                1
            }
            Some(naga::Binding::BuiltIn(
                naga::BuiltIn::FrontFacing | naga::BuiltIn::SampleIndex | naga::BuiltIn::SampleMask,
            )) => 1,
            Some(_) => 0,
            None => {
                let naga::TypeInner::Struct { members, .. } = &module.types[ty].inner else {
                    panic!("fragment inputs must carry a binding or be a struct");
                };
                members
                    .iter()
                    .map(|member| slots(module, member.ty, member.binding.as_ref()))
                    .sum()
            }
        }
    }

    fn assert_fragments_fit(label: &str, source: &str, definitions: &[&str]) {
        let module = naga::front::wgsl::parse_str(source).expect("shader parses");
        for entry in module
            .entry_points
            .iter()
            .filter(|entry| entry.stage == naga::ShaderStage::Fragment)
        {
            let count: u32 = entry
                .function
                .arguments
                .iter()
                .map(|argument| slots(&module, argument.ty, argument.binding.as_ref()))
                .sum();
            assert!(
                count <= 15,
                "{label} {} with {definitions:?} needs {count} varying slots including builtins",
                entry.name,
            );
        }
    }

    for definitions in [
        &[][..],
        &["ALPHA_TO_COVERAGE"][..],
        &["PACKED_TERRAIN"][..],
        &["PACKED_TERRAIN", "ALPHA_TO_COVERAGE"][..],
    ] {
        for (name, source) in [
            ("cube", include_str!("../../src/chunk.wesl")),
            ("model", include_str!("../../src/model.wesl")),
            ("liquid", include_str!("../../src/liquid.wesl")),
            (
                "transparent",
                include_str!("../../src/transparent_terrain.wesl"),
            ),
        ] {
            let source = shader_source::composed(source, definitions);
            assert_fragments_fit(name, &source, definitions);
        }
    }

    let shader = shader_safety::from_actor_wesl(
        include_str!("../../src/actor.wesl"),
        "actor.wesl",
        render_model::ACTOR_GPU_INSTANCE_WORDS,
        render_model::ACTOR_RIG_VERTEX_WORDS,
    );
    let bevy::shader::Source::Wesl(source) = shader.source else {
        panic!("actor constructor must produce WESL");
    };
    for definitions in [
        &[][..],
        &["ALPHA_TO_COVERAGE"][..],
        &["COMPACT_BONES"][..],
        &["ACTOR_MOTION"][..],
        &["ACTOR_MOTION", "ALPHA_TO_COVERAGE"][..],
        &["ACTOR_MASK"][..],
        &["MASK_DISSOLVE"][..],
        &["MASK_DISSOLVE", "MASK_DISSOLVE_MSAA"][..],
    ] {
        let source = shader_source::composed(&source, definitions);
        assert_fragments_fit("actor", &source, definitions);
    }
}

#[test]
fn review_render_world_actor_fragments_read_shared_fog() {
    for raw in [
        include_str!("../../src/actor.wesl"),
        include_str!("../../src/dropped_item.wesl"),
    ] {
        let module = naga::front::wgsl::parse_str(&standalone(raw)).unwrap();
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
        let fog = module
            .global_variables
            .iter()
            .find(|(_, global)| global.name.as_deref() == Some("world_atmosphere"))
            .expect("world fragments need the shared atmosphere uniform")
            .0;
        let fragment = module
            .entry_points
            .iter()
            .position(|entry| entry.stage == naga::ShaderStage::Fragment)
            .unwrap();
        assert!(!info.get_entry_point(fragment)[fog].is_empty());
    }
}

/// Counts discards and checks their next instruction, including fallthrough out of an if arm.
fn returning_discards(
    block: &naga::Block,
    kinds: &naga::proc::ExpressionKindTracker,
    mut returns_next: bool,
) -> usize {
    use naga::Statement;

    let mut count = 0;
    for statement in block.iter().rev() {
        match statement {
            Statement::Kill => {
                assert!(returns_next, "Metal continues shading after discard");
                count += 1;
            }
            Statement::If { accept, reject, .. } => {
                count += returning_discards(accept, kinds, returns_next);
                count += returning_discards(reject, kinds, returns_next);
            }
            Statement::Block(inner) => count += returning_discards(inner, kinds, returns_next),
            // Naga may emit the return value's vector constructor separately.
            Statement::Emit(range) if range.clone().all(|expr| kinds.is_const(expr)) => continue,
            _ => {}
        }
        returns_next =
            matches!(statement, Statement::Return { value: Some(value) } if kinds.is_const(*value));
    }
    count
}

#[test]
fn model_discards_return_before_shading() {
    let raw = include_str!("../../src/model.wesl");
    let guards = 5;
    // Alpha-to-coverage replaces only the threshold discard.
    for (definitions, expected) in [(&[][..], guards), (&["ALPHA_TO_COVERAGE"][..], guards - 1)] {
        let source = shader_source::composed(raw, definitions);
        let module = naga::front::wgsl::parse_str(&source).unwrap();
        let discards = module
            .entry_points
            .iter()
            .map(|entry| &entry.function)
            .chain(module.functions.iter().map(|(_, function)| function))
            .map(|function| {
                let kinds = naga::proc::ExpressionKindTracker::from_arena(&function.expressions);
                returning_discards(&function.body, &kinds, false)
            })
            .sum::<usize>();
        assert_eq!(discards, expected, "{definitions:?}");
    }
}

/// Validates every batched entry point, including those not covered by the cube pixel fixture.
#[test]
fn direct_terrain_unit_shaders_validate_with_and_without_msaa_cutout() {
    for raw in [
        include_str!("../../src/chunk.wesl"),
        include_str!("../../src/model.wesl"),
        include_str!("../../src/liquid.wesl"),
    ] {
        for definitions in [
            &["TERRAIN_UNITS"][..],
            &["TERRAIN_UNITS", "ALPHA_TO_COVERAGE"][..],
        ] {
            let source = shader_source::standalone(raw, definitions);
            let module = naga::front::wgsl::parse_str(&source).expect("unit shader parses");
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .expect("unit shader validates");
            assert!(
                module
                    .entry_points
                    .iter()
                    .any(|entry| entry.name == "vertex_unit")
            );
        }
    }
}

/// Terrain drawn by indirect commands takes its vertex index and first instance from vertex
/// buffer 0 in every variant; DX12 leaves both out of the builtins of indirect draws.
#[test]
fn indirect_terrain_vertices_fetch_their_draw_offsets_in_every_variant() {
    for (name, raw, entry_name) in [
        ("cube", include_str!("../../src/chunk.wesl"), "vertex"),
        ("model", include_str!("../../src/model.wesl"), "vertex"),
        (
            "liquid",
            include_str!("../../src/liquid.wesl"),
            "vertex_depth",
        ),
    ] {
        for definitions in [
            &[][..],
            &["ALPHA_TO_COVERAGE"][..],
            &["TERRAIN_TINT_CACHE"][..],
            &["PACKED_TERRAIN"][..],
            &["PACKED_TERRAIN", "ALPHA_TO_COVERAGE"][..],
        ] {
            let source = shader_source::composed(raw, definitions);
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|error| panic!("{name} {definitions:?}: {error}"));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|error| panic!("{name} {definitions:?}: {error:?}"));
            let entry = module
                .entry_points
                .iter()
                .find(|entry| entry.name == entry_name)
                .unwrap_or_else(|| panic!("{name} {definitions:?} lacks {entry_name}"));
            let bindings = entry
                .function
                .arguments
                .iter()
                .map(|argument| argument.binding.clone().expect("bound vertex input"))
                .collect::<Vec<_>>();
            assert!(
                matches!(
                    bindings[..],
                    [
                        naga::Binding::Location { location: 0, .. },
                        naga::Binding::BuiltIn(naga::BuiltIn::InstanceIndex),
                    ]
                ),
                "{name} {definitions:?}: {bindings:?}"
            );
        }
    }
}
