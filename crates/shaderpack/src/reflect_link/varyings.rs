//! Links the GLSL frontend's raster entry points after unused fragment inputs are gone.

use crate::compile::{CompiledStage, PORTABLE_LOCATIONS};
use naga::{
    Arena, Binding, Block, Expression, FunctionArgument, Handle, Module, Scalar, Span, Statement,
    StructMember, Type, TypeInner, UniqueArena, VectorSize,
};
use std::collections::{BTreeMap, HashMap};

type Value = Handle<Expression>;

/// A whole input or one of its components, indexed by the original fragment argument.
#[derive(Clone, Copy)]
struct Lane {
    input: usize,
    component: Option<u32>,
}

struct Slot {
    binding: Binding,
    ty: TypeInner,
    lanes: Vec<Lane>,
}

/// Prunes unused vertex outputs and packs both stages from the same live location map.
pub(crate) fn link_varyings(
    vertex: &mut CompiledStage,
    fragment: &mut CompiledStage,
) -> Result<(), String> {
    let function = &vertex.module.entry_points[0].function;
    let Some(result) = &function.result else {
        return Ok(());
    };
    let TypeInner::Struct { members, .. } = &vertex.module.types[result.ty].inner else {
        return Err("expected a GLSL vertex output structure".into());
    };
    let outputs: BTreeMap<_, _> = members
        .iter()
        .enumerate()
        .filter_map(|(index, m)| location(&m.binding).map(|loc| (loc, index)))
        .collect();
    let arguments = &fragment.module.entry_points[0].function.arguments;
    let inputs: BTreeMap<_, _> = arguments
        .iter()
        .enumerate()
        .filter_map(|(index, arg)| location(&arg.binding).map(|loc| (loc, index)))
        .collect();
    let pack = outputs
        .keys()
        .chain(inputs.keys())
        .any(|&loc| loc >= PORTABLE_LOCATIONS)
        || arguments.len() > PORTABLE_LOCATIONS as usize;
    // The fragment stage selects interpolation and sampling. wgpu requires both stages to agree.
    if !pack
        && outputs
            .values()
            .map(|&i| &members[i].binding)
            .eq(inputs.values().map(|&i| &arguments[i].binding))
    {
        return Ok(());
    }
    let prune = outputs.keys().any(|loc| !inputs.contains_key(loc));
    let slots = layout(&fragment.module, &inputs, pack, prune)?;
    rewrite_vertex(&mut vertex.module, &fragment.module, &outputs, &slots)?;
    revalidate(vertex)?;
    if pack {
        unpack_fragment(&mut fragment.module, &slots)?;
    } else if prune {
        for (loc, &input) in inputs.values().enumerate() {
            fragment.module.entry_points[0].function.arguments[input].binding =
                Some(slots[loc].binding.clone());
        }
    } else {
        return Ok(());
    }
    revalidate(fragment)
}

/// Returns only user locations, leaving position and other built-ins outside the layout.
fn location(binding: &Option<Binding>) -> Option<u32> {
    match binding {
        Some(Binding::Location { location, .. }) => Some(*location),
        _ => None,
    }
}

/// Streams compatible lanes into consecutive vectors, allowing a vec3 to straddle slots.
fn layout(
    fragment: &Module,
    inputs: &BTreeMap<u32, usize>,
    pack: bool,
    prune: bool,
) -> Result<Vec<Slot>, String> {
    let mut slots: Vec<Slot> = Vec::new();
    let mut open = HashMap::new();
    for (&loc, &input) in inputs {
        let arg = &fragment.entry_points[0].function.arguments[input];
        let ty = &fragment.types[arg.ty].inner;
        let (size, scalar) = ty
            .vector_size_and_scalar()
            .ok_or("unsupported varying type")?;
        let mut binding = arg.binding.clone().unwrap();
        let Binding::Location { location, .. } = &mut binding else {
            unreachable!()
        };
        if !pack
            || size == Some(VectorSize::Quad)
            || !matches!(scalar, Scalar::F32 | Scalar::I32 | Scalar::U32)
        {
            *location = if pack || prune {
                slots.len() as u32
            } else {
                loc
            };
            slots.push(Slot {
                binding,
                ty: ty.clone(),
                lanes: vec![Lane {
                    input,
                    component: None,
                }],
            });
            continue;
        }
        *location = 0;
        let key = (scalar, binding);
        for component in 0..size.map_or(1, u32::from) {
            let index = *open.entry(key.clone()).or_insert_with(|| {
                let index = slots.len();
                let mut binding = key.1.clone();
                if let Binding::Location { location, .. } = &mut binding {
                    *location = index as u32;
                }
                slots.push(Slot {
                    binding,
                    ty: TypeInner::Scalar(scalar),
                    lanes: Vec::new(),
                });
                index
            });
            let slot = &mut slots[index];
            slot.lanes.push(Lane {
                input,
                component: size.map(|_| component),
            });
            slot.ty = match slot.lanes.len() {
                1 => TypeInner::Scalar(scalar),
                2 => scalar.to_inner_vector(VectorSize::Bi),
                3 => scalar.to_inner_vector(VectorSize::Tri),
                _ => {
                    open.remove(&key);
                    scalar.to_inner_vector(VectorSize::Quad)
                }
            };
        }
    }
    Ok(slots)
}

/// Rebuilds the single return generated by naga, retaining all user control flow in main.
fn rewrite_vertex(
    module: &mut Module,
    fragment: &Module,
    outputs: &BTreeMap<u32, usize>,
    slots: &[Slot],
) -> Result<(), String> {
    let function = &mut module.entry_points[0].function;
    let Some(Statement::Return { value: Some(value) }) = function.body.last() else {
        return Err("expected a GLSL vertex return".into());
    };
    let Expression::Compose { ty, components } = &function.expressions[*value] else {
        return Err("expected a GLSL vertex output constructor".into());
    };
    let TypeInner::Struct { members, .. } = &module.types[*ty].inner else {
        unreachable!()
    };
    let mut fields = Vec::new();
    let mut values = Vec::new();
    for (member, &value) in members.iter().zip(components) {
        if location(&member.binding).is_none() {
            fields.push(member.clone());
            values.push(value);
        }
    }
    let args = &fragment.entry_points[0].function.arguments;
    let mut sources = Vec::with_capacity(args.len());
    let mut names = Vec::with_capacity(args.len());
    for arg in args {
        let Some(loc) = location(&arg.binding) else {
            sources.push(None);
            names.push(None);
            continue;
        };
        let ty = &fragment.types[arg.ty].inner;
        if let Some(&i) = outputs.get(&loc) {
            if module.types[members[i].ty].inner != *ty {
                return Err(format!(
                    "vertex output and fragment input at location {loc} have different types"
                ));
            }
            sources.push(Some(components[i]));
            names.push(members[i].name.clone());
        } else {
            sources.push(None);
            names.push(arg.name.clone());
        }
    }
    // Missing producers retain their typed zero, including when sharing a packed slot.
    for (source, arg) in sources.iter_mut().zip(args) {
        if source.is_none() && location(&arg.binding).is_some() {
            let ty = interface_type(&mut module.types, fragment.types[arg.ty].inner.clone());
            *source = Some(
                function
                    .expressions
                    .append(Expression::ZeroValue(ty), Span::UNDEFINED),
            );
        }
    }
    let start = function.expressions.len();
    for slot in slots {
        let ty = interface_type(&mut module.types, slot.ty.clone());
        let parts = slot
            .lanes
            .iter()
            .map(|lane| {
                component(
                    &mut function.expressions,
                    sources[lane.input].unwrap(),
                    lane.component,
                )
            })
            .collect();
        values.push(compose(&mut function.expressions, ty, parts));
        fields.push(StructMember {
            name: names[slot.lanes[0].input].clone(),
            ty,
            binding: Some(slot.binding.clone()),
            offset: 0,
        });
    }
    let mut span = 0;
    for field in &mut fields {
        field.offset = span;
        span += module.types[field.ty].inner.size(module.to_ctx());
    }
    let ty = interface_type(
        &mut module.types,
        TypeInner::Struct {
            members: fields,
            span,
        },
    );
    let function = &mut module.entry_points[0].function;
    function.result.as_mut().unwrap().ty = ty;
    let value = function.expressions.append(
        Expression::Compose {
            ty,
            components: values,
        },
        Span::UNDEFINED,
    );
    function.body.cull(function.body.len() - 1..);
    function.body.push(
        Statement::Emit(function.expressions.range_from(start)),
        Span::UNDEFINED,
    );
    function
        .body
        .push(Statement::Return { value: Some(value) }, Span::UNDEFINED);
    Ok(())
}

/// Restores the original values at naga's argument-to-private-global stores.
fn unpack_fragment(module: &mut Module, slots: &[Slot]) -> Result<(), String> {
    let function = &mut module.entry_points[0].function;
    let old = std::mem::take(&mut function.arguments);
    let mut stores = Vec::new();
    for statement in function.body.iter_mut() {
        if let Statement::Store { value, .. } = statement
            && let Expression::FunctionArgument(index) = function.expressions[*value]
        {
            stores.push((index as usize, value));
        }
    }
    let mut remap = vec![0; old.len()];
    for (index, arg) in old.iter().enumerate() {
        if location(&arg.binding).is_none() {
            remap[index] = function.arguments.len() as u32;
            function.arguments.push(arg.clone());
        }
    }
    let first = function.arguments.len() as u32;
    for slot in slots {
        let index = function.arguments.len() as u32;
        for lane in &slot.lanes {
            remap[lane.input] = index;
        }
        let ty = interface_type(&mut module.types, slot.ty.clone());
        function.arguments.push(FunctionArgument {
            name: old[slot.lanes[0].input].name.clone(),
            ty,
            binding: Some(slot.binding.clone()),
        });
    }
    for (_, expr) in function.expressions.iter_mut() {
        if let Expression::FunctionArgument(index) = expr {
            *index = remap[*index as usize];
        }
    }
    let reads: Vec<_> = (first..function.arguments.len() as u32)
        .map(|index| {
            function
                .expressions
                .append(Expression::FunctionArgument(index), Span::UNDEFINED)
        })
        .collect();
    let start = function.expressions.len();
    let mut parts = vec![Vec::new(); old.len()];
    for (slot, read) in slots.iter().zip(reads) {
        for (index, lane) in slot.lanes.iter().enumerate() {
            let element = (slot.lanes.len() > 1).then_some(index as u32);
            parts[lane.input].push(component(&mut function.expressions, read, element));
        }
    }
    for (index, value) in stores {
        if !parts[index].is_empty() {
            *value = compose(
                &mut function.expressions,
                old[index].ty,
                std::mem::take(&mut parts[index]),
            );
        }
    }
    if parts.iter().any(|values| !values.is_empty()) {
        return Err("missing GLSL fragment input store".into());
    }
    if start != function.expressions.len() {
        let range = function.expressions.range_from(start);
        function
            .body
            .splice(0..0, Block::from_vec(vec![Statement::Emit(range)]));
    }
    Ok(())
}

/// Interns an anonymous interface type in this stage's own arena.
fn interface_type(types: &mut UniqueArena<Type>, inner: TypeInner) -> Handle<Type> {
    types.insert(Type { name: None, inner }, Span::UNDEFINED)
}

/// Selects one vector lane or passes a whole value through.
fn component(expressions: &mut Arena<Expression>, base: Value, index: Option<u32>) -> Value {
    match index {
        Some(index) => expressions.append(Expression::AccessIndex { base, index }, Span::UNDEFINED),
        None => base,
    }
}

/// Joins adjacent lanes without converting their numeric representation.
fn compose(expressions: &mut Arena<Expression>, ty: Handle<Type>, components: Vec<Value>) -> Value {
    if components.len() == 1 {
        components[0]
    } else {
        expressions.append(Expression::Compose { ty, components }, Span::UNDEFINED)
    }
}

/// Drops the superseded entry-point expressions and refreshes reflection data.
fn revalidate(stage: &mut CompiledStage) -> Result<(), String> {
    naga::compact::compact(&mut stage.module, naga::compact::KeepUnused::No);
    stage.info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&stage.module)
    .map_err(|error| format!("cannot link raster varyings: {error}"))?;
    Ok(())
}
