//! Pack-owned uniform readers and std140 destinations shared by every view.

use super::{
    DrawUniforms, FrameUniforms, HostValue, UniformBlock, UniformValue, ValueType, write_value,
};
use crate::shaderpack::{draws::GeometryDraw, loader::GpuProgram};
use shaderpack::CustomUniforms;
use std::collections::BTreeSet;

type FrameReader = fn(&FrameUniforms) -> HostValue;

struct Input {
    read: FrameReader,
    element: Option<(usize, usize)>,
}

impl Input {
    /// Custom expressions can also read a single matrix element by column and row.
    fn resolve(name: &str) -> Option<Self> {
        if let Some(read) = FrameUniforms::reader(name) {
            return Some(Self {
                read,
                element: None,
            });
        }
        let (name, rest) = name.split_once('.')?;
        let (column, row) = rest.split_once('.')?;
        Some(Self {
            read: FrameUniforms::reader(name)?,
            element: Some((column.parse().ok()?, row.parse().ok()?)),
        })
    }

    /// Converts a standard value or one matrix component to an expression input.
    fn value(&self, frame: &FrameUniforms) -> Option<UniformValue> {
        let value = (self.read)(frame);
        match self.element {
            None => value.to_custom(),
            Some((column, row)) => match value {
                HostValue::Mat4(m) if column < 4 && row < 4 => {
                    Some(UniformValue::Float(m.col(column)[row]))
                }
                HostValue::Mat3(m) if column < 3 && row < 3 => {
                    Some(UniformValue::Float(m.col(column)[row]))
                }
                _ => None,
            },
        }
    }
}

enum Source {
    Frame(FrameReader),
    Draw(fn(&DrawUniforms) -> HostValue),
    Custom(usize),
}

struct Write {
    offset: usize,
    ty: ValueType,
    source: Source,
}

#[derive(Default)]
pub(in crate::shaderpack) struct BlockPlan {
    size: usize,
    writes: Vec<Write>,
    patches: Vec<(usize, usize, ValueType)>,
}

impl BlockPlan {
    /// Resolves indexed names before array defaults and draw overrides before pack values.
    pub(super) fn compile(
        block: &UniformBlock,
        custom: &[&str],
        lightmap: Option<bool>,
        unknown: &mut BTreeSet<String>,
    ) -> Self {
        let resolve = |name: &str| {
            lightmap
                .and_then(|enabled| DrawUniforms::reader(name, enabled))
                .map(Source::Draw)
                .or_else(|| custom.iter().position(|&n| n == name).map(Source::Custom))
                .or_else(|| FrameUniforms::reader(name).map(Source::Frame))
        };
        let mut writes = Vec::with_capacity(block.members.len());
        for member in &block.members {
            let (count, stride) = member.array.unwrap_or((1, 0));
            for element in 0..count {
                let source = member
                    .array
                    .and_then(|_| resolve(&format!("{}[{element}]", member.name)))
                    .or_else(|| resolve(&member.name));
                let Some(source) = source else {
                    unknown.insert(member.name.clone());
                    break;
                };
                writes.push(Write {
                    offset: member.offset as usize + (element * stride) as usize,
                    ty: member.ty,
                    source,
                });
            }
        }
        let patches = if lightmap.is_some() {
            crate::shaderpack::actors::DrawValues::NONE
                .uniforms()
                .iter()
                .enumerate()
                .filter_map(|(index, (name, _))| {
                    let (offset, ty) = super::patch_slot(block, name)?;
                    Some((index, offset, ty))
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            size: block.size as usize,
            writes,
            patches,
        }
    }

    /// Applies actor overrides in the same order used to resolve their destinations.
    pub(in crate::shaderpack) fn patch(&self, values: &[(&str, HostValue)], out: &mut [u8]) {
        for &(index, offset, ty) in &self.patches {
            write_value(out, offset, ty, &values[index].1);
        }
    }

    /// Zeros padding and unresolved members before filling the current values.
    pub(in crate::shaderpack) fn pack(
        &self,
        frame: &FrameUniforms,
        draw: Option<&DrawUniforms>,
        custom: &[(String, UniformValue)],
        out: &mut Vec<u8>,
    ) {
        out.clear();
        out.resize(self.size, 0);
        for write in &self.writes {
            let value = match write.source {
                Source::Frame(read) => read(frame),
                Source::Draw(read) => read(draw.expect("draw plan requires draw values")),
                Source::Custom(index) => HostValue::from_custom(custom[index].1),
            };
            write_value(out, write.offset, write.ty, &value);
        }
    }
}

pub(in crate::shaderpack) struct UniformPlans {
    pub custom: CustomUniforms,
    inputs: Vec<Option<Input>>,
    pub programs: Vec<BlockPlan>,
    pub draws: Vec<BlockPlan>,
}

impl UniformPlans {
    /// Compiles the program and draw slots in binding order, once per loaded pack.
    pub(in crate::shaderpack) fn new(
        name: &str,
        programs: &[GpuProgram],
        draws: &[GeometryDraw],
        custom: CustomUniforms,
    ) -> Self {
        let mut unknown = BTreeSet::new();
        let results: Vec<_> = custom.result_names().collect();
        let mut plan = |block: Option<&UniformBlock>, lightmap| {
            block
                .map(|block| BlockPlan::compile(block, &results, lightmap, &mut unknown))
                .unwrap_or_default()
        };
        let inputs = custom.inputs().map(Input::resolve).collect();
        let draw_plans = draws
            .iter()
            .map(|draw| {
                plan(
                    programs[draw.program].reflection.uniforms.as_ref(),
                    Some(draw.kind.lightmap_matrix()),
                )
            })
            .collect();
        let programs = programs
            .iter()
            .map(|program| plan(program.fullscreen_uniforms(), None))
            .collect();
        if !unknown.is_empty() {
            bevy::log::debug!(
                target: "cinnabar::shaderpack", pack = %name, count = unknown.len(),
                "uniforms without a host value are zero: {:?}", unknown
            );
        }
        Self {
            custom,
            inputs,
            programs,
            draws: draw_plans,
        }
    }

    /// Supplies the built-in at the custom expression's input slot.
    pub(in crate::shaderpack) fn input(
        &self,
        frame: &FrameUniforms,
        index: usize,
    ) -> Option<UniformValue> {
        self.inputs[index].as_ref()?.value(frame)
    }
}
