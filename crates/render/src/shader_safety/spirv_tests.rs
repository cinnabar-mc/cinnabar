//! Validate the Vulkan programs after translation, including runtime robustness code.

use std::collections::{BTreeMap, BTreeSet};
use std::{path::Path, process::Command};

#[test]
fn terrain_spirv_validates_with_mobile_runtime_checks() {
    let validator = std::env::var_os("SPIRV_VAL").unwrap_or_else(|| "spirv-val".into());
    let available = Command::new(&validator).arg("--version").output().is_ok();
    if !available {
        eprintln!("missing fixture: spirv-val for native Vulkan shader validation");
    }
    let output = tempfile::tempdir().unwrap();
    for (name, source) in [
        ("cube", include_str!("../chunk.wesl")),
        ("model", include_str!("../model.wesl")),
        ("liquid", include_str!("../liquid.wesl")),
    ] {
        for definitions in [
            &[][..],
            &["PACKED_TERRAIN"][..],
            &["TERRAIN_UNITS"][..],
            &["ALPHA_TO_COVERAGE"][..],
        ] {
            let source = crate::shader_source::composed(source, definitions);
            let module = naga::front::wgsl::parse_str(&source).unwrap();
            let info = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap();
            for (version, environment, adreno) in [
                ((1, 0), "vulkan1.0", false),
                ((1, 3), "vulkan1.1", false),
                ((1, 3), "vulkan1.1", true),
                ((1, 5), "vulkan1.2", false),
                ((1, 6), "vulkan1.3", false),
            ] {
                for debug in [false, true] {
                    let mut flags = naga::back::spv::WriterFlags::FORCE_POINT_SIZE;
                    flags.set(naga::back::spv::WriterFlags::LABEL_VARYINGS, !adreno);
                    flags.set(naga::back::spv::WriterFlags::DEBUG, debug);
                    let options = naga::back::spv::Options {
                        lang_version: version,
                        flags,
                        bounds_check_policies: naga::proc::BoundsCheckPolicies {
                            index: naga::proc::BoundsCheckPolicy::Restrict,
                            buffer: naga::proc::BoundsCheckPolicy::Restrict,
                            image_load: naga::proc::BoundsCheckPolicy::Restrict,
                            binding_array: naga::proc::BoundsCheckPolicy::Unchecked,
                        },
                        ..Default::default()
                    };
                    for entry in &module.entry_points {
                        let pipeline = naga::back::spv::PipelineOptions {
                            shader_stage: entry.stage,
                            entry_point: entry.name.clone(),
                        };
                        let words =
                            naga::back::spv::write_vec(&module, &info, &options, Some(&pipeline))
                                .unwrap();
                        assert_logical_allocations(&words);
                        if adreno && entry.stage == naga::ShaderStage::Vertex {
                            assert_direct_biome_access(&words);
                        }
                        if !available {
                            continue;
                        }
                        let label = format!(
                            "{name}-{}-{}-{adreno}-{debug}-{}",
                            definitions.join("_"),
                            environment,
                            entry.name
                        );
                        let path = output.path().join(format!("{label}.spv"));
                        write_words(&path, &words);
                        let result = Command::new(&validator)
                            .args(["--target-env", environment])
                            .arg(&path)
                            .output()
                            .unwrap();
                        assert!(
                            result.status.success(),
                            "{label}: {}",
                            String::from_utf8_lossy(&result.stderr)
                        );
                    }
                }
            }
        }
    }
}

/// Older Mali compilers fault on bool struct members merged across returns, as model quads had.
#[test]
fn terrain_programs_keep_bools_out_of_structs_for_mali() {
    let malioc = std::env::var_os("MALIOC");
    if malioc.is_none() {
        eprintln!("missing fixture: MALIOC for Mali offline shader compilation");
    }
    let output = tempfile::tempdir().unwrap();
    for (name, source) in [
        ("cube", include_str!("../chunk.wesl")),
        ("model", include_str!("../model.wesl")),
        ("liquid", include_str!("../liquid.wesl")),
        ("transparent", include_str!("../transparent_terrain.wesl")),
    ] {
        for definitions in [&[][..], &["PACKED_TERRAIN"][..], &["TERRAIN_UNITS"][..]] {
            let source = crate::shader_source::composed(source, definitions);
            let module = naga::front::wgsl::parse_str(&source).unwrap();
            for (_, ty) in module.types.iter() {
                let naga::TypeInner::Struct { members, .. } = &ty.inner else {
                    continue;
                };
                for member in members {
                    assert!(
                        !holds_bool(&module, member.ty),
                        "{name} {definitions:?}: {:?}.{:?} holds a bool",
                        ty.name,
                        member.name
                    );
                }
            }
            let Some(malioc) = &malioc else {
                continue;
            };
            let info = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap();
            let options = naga::back::spv::Options {
                lang_version: (1, 3),
                flags: naga::back::spv::WriterFlags::LABEL_VARYINGS
                    | naga::back::spv::WriterFlags::FORCE_POINT_SIZE,
                ..Default::default()
            };
            for entry in &module.entry_points {
                let stage = match entry.stage {
                    naga::ShaderStage::Vertex => "vert",
                    naga::ShaderStage::Fragment => "frag",
                    _ => continue,
                };
                let pipeline = naga::back::spv::PipelineOptions {
                    shader_stage: entry.stage,
                    entry_point: entry.name.clone(),
                };
                let words =
                    naga::back::spv::write_vec(&module, &info, &options, Some(&pipeline)).unwrap();
                let path = output
                    .path()
                    .join(format!("{name}-{}.{stage}.spv", entry.name));
                write_words(&path, &words);
                let result = Command::new(malioc)
                    .args(["--vulkan", "-c", "Mali-G57", "-n", &entry.name])
                    .arg(&path)
                    .output()
                    .unwrap();
                assert!(
                    result.status.success(),
                    "{name} {definitions:?} {}: {:?} {}",
                    entry.name,
                    result.status,
                    String::from_utf8_lossy(&result.stdout)
                );
            }
        }
    }
}

/// Whether `ty` is or contains a bool scalar, vector or array element.
fn holds_bool(module: &naga::Module, ty: naga::Handle<naga::Type>) -> bool {
    match module.types[ty].inner {
        naga::TypeInner::Scalar(scalar) | naga::TypeInner::Vector { scalar, .. } => {
            scalar.kind == naga::ScalarKind::Bool
        }
        naga::TypeInner::Array { base, .. } => holds_bool(module, base),
        _ => false,
    }
}

/// Skips the five-word SPIR-V header and rejects truncated instructions.
fn instructions(words: &[u32]) -> impl Iterator<Item = &[u32]> {
    let mut rest = &words[5..];
    std::iter::from_fn(move || {
        let count = (*rest.first()? >> 16) as usize;
        assert!(count > 0 && count <= rest.len(), "invalid SPIR-V framing");
        let (instruction, next) = rest.split_at(count);
        rest = next;
        Some(instruction)
    })
}

/// Adreno should see a single access chain from the biome block to each word.
fn assert_direct_biome_access(words: &[u32]) {
    use spirv::{Decoration, Op};
    let mut group_zero = BTreeSet::new();
    let mut binding_seven = BTreeSet::new();
    let mut reads = 0;
    for instruction in instructions(words) {
        match Op::from_u32(instruction[0] & 0xffff) {
            Some(Op::Decorate) => {
                if instruction[2] == Decoration::DescriptorSet as u32 && instruction[3] == 0 {
                    group_zero.insert(instruction[1]);
                }
                if instruction[2] == Decoration::Binding as u32 && instruction[3] == 7 {
                    binding_seven.insert(instruction[1]);
                }
            }
            Some(Op::AccessChain | Op::InBoundsAccessChain)
                if group_zero.contains(&instruction[3])
                    && binding_seven.contains(&instruction[3]) =>
            {
                // Both the block member and the word index belong in this instruction.
                assert_eq!(instruction.len(), 6, "intermediate biome array pointer");
                reads += 1;
            }
            _ => {}
        }
    }
    assert!(reads > 0, "vertex program must exercise biome reads");
}

/// Enforces Vulkan's allocation-layout rule independently of the installed validator version.
fn assert_logical_allocations(words: &[u32]) {
    use spirv::{Decoration, Op, StorageClass};
    if words[1] < 0x0001_0500 {
        return;
    }
    let mut children = BTreeMap::<u32, Vec<u32>>::new();
    let mut pointers = BTreeMap::new();
    let mut decorated = BTreeSet::new();
    let mut variables = Vec::new();
    for instruction in instructions(words) {
        match instruction[0] & 0xffff {
            op if op == Op::TypeArray as u32 => {
                children.insert(instruction[1], vec![instruction[2]]);
            }
            op if op == Op::TypeStruct as u32 => {
                children.insert(instruction[1], instruction[2..].to_vec());
            }
            op if op == Op::TypePointer as u32 => {
                pointers.insert(instruction[1], instruction[3]);
            }
            op if op == Op::Decorate as u32 || op == Op::MemberDecorate as u32 => {
                let decoration = instruction[if op == Op::Decorate as u32 { 2 } else { 3 }];
                if [
                    Decoration::Block,
                    Decoration::BufferBlock,
                    Decoration::Offset,
                    Decoration::ArrayStride,
                    Decoration::MatrixStride,
                ]
                .iter()
                .any(|kind| *kind as u32 == decoration)
                {
                    decorated.insert(instruction[1]);
                }
            }
            op if op == Op::Variable as u32
                && [StorageClass::Function, StorageClass::Private]
                    .iter()
                    .any(|class| *class as u32 == instruction[3]) =>
            {
                variables.push(instruction[1]);
            }
            _ => {}
        }
    }
    for pointer in variables {
        let mut pending = vec![pointers[&pointer]];
        let mut visited = BTreeSet::new();
        while let Some(ty) = pending.pop() {
            if !visited.insert(ty) {
                continue;
            }
            assert!(
                !decorated.contains(&ty),
                "logical allocation inherits a host memory layout"
            );
            if let Some(members) = children.get(&ty) {
                pending.extend(members);
            }
        }
    }
}

/// Stores SPIR-V in its required little-endian wire representation.
fn write_words(path: &Path, words: &[u32]) {
    let bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    std::fs::write(path, bytes).unwrap();
}
