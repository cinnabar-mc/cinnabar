//! Armor for a dancing body: models cut at its joints, with each piece riding the bent limb.
use super::*;
use actor_animation::custom_emotes::worn;
use bevy::math::{Affine3A, Quat, Vec3};

/// How an armor model's bones follow one body.
pub(super) struct ArmorBones {
    /// Body bone index per authored armor bone; `None` where the body lacks it.
    pub body: Box<[Option<usize>]>,
    /// One entry per generated piece, drawn after the authored bones.
    pub folds: Box<[Fold]>,
}

impl ArmorBones {
    /// A model drawn as authored, following `body`.
    pub fn authored(body: impl Into<Box<[Option<usize>]>>) -> Self {
        Self {
            body: body.into(),
            folds: Box::default(),
        }
    }
}

/// One generated piece's place on the body.
pub(super) struct Fold {
    source: usize,
    /// The limb's own body bone and the joint that bends this piece.
    limb: Option<[usize; 2]>,
    /// From the limb's pivot to the joint.
    joint: Vec3,
    /// From the authored bone's pivot to the piece's.
    pivot: Vec3,
}

impl Fold {
    /// The piece's pose: the authored bone's, turned about the joint with the rest of the limb.
    pub fn pose(
        &self,
        body: &[RenderBoneTransform],
        armor: &[RenderBoneTransform],
    ) -> RenderBoneTransform {
        self.turned(body, armor).unwrap_or_else(hidden_bone)
    }

    fn turned(
        &self,
        body: &[RenderBoneTransform],
        armor: &[RenderBoneTransform],
    ) -> Option<RenderBoneTransform> {
        let mut pose = matrix(armor.get(self.source)?)?;
        if let Some([limb, joint]) = self.limb {
            pose = matrix(body.get(joint)?)?
                * Affine3A::from_translation(-self.joint)
                * matrix(body.get(limb)?)?.inverse()
                * pose;
        }
        pose *= Affine3A::from_translation(self.pivot);
        let (scale, rotation, translation) = pose.to_scale_rotation_translation();
        let pose = RenderBoneTransform {
            rotation: rotation.normalize().to_array(),
            translation_scale: translation.extend(1.0).to_array(),
            axis_scale: scale.extend(1.0).to_array(),
        };
        pose.is_finite().then_some(pose)
    }
}

/// A drawn bone's matrix; `None` for one scaled away.
fn matrix(bone: &RenderBoneTransform) -> Option<Affine3A> {
    let [x, y, z, scale] = bone.translation_scale;
    let [sx, sy, sz, _] = bone.axis_scale;
    let scale = Vec3::new(sx, sy, sz) * scale;
    (bone.is_finite() && scale.abs().min_element() > 0.0).then(|| {
        Affine3A::from_scale_rotation_translation(
            scale,
            Quat::from_array(bone.rotation).normalize(),
            Vec3::new(x, y, z),
        )
    })
}

impl ArmorGeometry {
    /// Describes catalog geometry `index`, drawn under `rig`.
    pub(super) fn from_catalog(
        assets: &RuntimeEntityAssets,
        index: u32,
        rig: EntityRigId,
    ) -> Option<Arc<Self>> {
        let bones = render_model::resolve_geometry_bones(assets, index as usize).ok()?;
        Some(Arc::new(Self::from_bones(&bones, index, rig, Vec::new())))
    }

    fn from_bones(
        bones: &[assets::EntityGeometryBone],
        index: u32,
        rig: EntityRigId,
        folded: Vec<worn::FoldedBone>,
    ) -> Self {
        Self {
            rig,
            index,
            names: bones.iter().map(|bone| bone.name.clone()).collect(),
            pivots: bones.iter().map(render_model::bone_bind_pivot).collect(),
            binding_expressions: bones.iter().map(|bone| bone.binding.is_some()).collect(),
            folded,
        }
    }

    /// Finds the body bones this model follows.
    pub(super) fn on_body(&self, names: &[Box<str>]) -> ArmorBones {
        let find = |wanted: &str| {
            names
                .iter()
                .position(|name| name.eq_ignore_ascii_case(wanted))
        };
        let authored = self.names.len() - self.folded.len();
        ArmorBones {
            body: bone_map(&self.names[..authored], names).into(),
            folds: self
                .folded
                .iter()
                .zip(&self.pivots[authored..])
                .map(|(fold, pivot)| {
                    let (joint, offset) = fold.bend(|bone| find(bone).is_some());
                    Fold {
                        source: fold.source,
                        limb: find(fold.limb)
                            .zip(find(joint))
                            .map(|(limb, joint)| [limb, joint]),
                        joint: Vec3::Y * offset,
                        pivot: Vec3::from_array(*pivot)
                            - Vec3::from_array(self.pivots[fold.source]),
                    }
                })
                .collect(),
        }
    }
}

impl EquipmentRuntime {
    /// The version of an armor model cut at the dance joints, queued for drawing when first worn
    /// in a dance. `None` when the model has nothing to bend.
    pub(super) fn folded_armor(&mut self, armor: &ArmorGeometry) -> Option<Arc<ArmorGeometry>> {
        if let Some(entry) = self.worn.folded_armor.get(&armor.rig) {
            return entry.clone();
        }
        let entry = self.fold_armor(armor).map(|(folded, mesh)| {
            self.pending.push(mesh);
            Arc::new(folded)
        });
        self.worn.folded_armor.insert(armor.rig, entry.clone());
        entry
    }

    fn fold_armor(&self, armor: &ArmorGeometry) -> Option<(ArmorGeometry, ActorRigGeometry)> {
        let assets = if render_model::is_pack_equipment_rig_id(armor.rig) {
            &self.pack.as_ref()?.assets
        } else {
            &self.assets
        };
        let geometry = assets.geometries().get(armor.index as usize)?;
        let bones = render_model::resolve_geometry_bones(assets, armor.index as usize).ok()?;
        let model = worn::fold(&bones)?;
        let rig = render_model::folded_equipment_rig_id(armor.rig);
        let texture = (geometry.texture_width, geometry.texture_height);
        let mesh = render_model::geometry_from_bones(&model.bones, texture, rig).ok()?;
        let folded = ArmorGeometry::from_bones(&model.bones, armor.index, rig, model.folded);
        Some((folded, mesh))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mirrored_piece_draws_and_a_flattened_one_hides() {
        let bone = |x: f32| RenderBoneTransform {
            axis_scale: [x, 1.0, 1.0, 1.0],
            translation_scale: [0.0, 0.0, 0.0, 1.0],
            ..hidden_bone()
        };
        let fold = Fold {
            source: 0,
            limb: Some([0, 1]),
            joint: Vec3::new(0.0, -0.5, 0.0),
            pivot: Vec3::new(0.25, -0.5, 0.0),
        };
        let body = [bone(1.0); 2];
        let place = |x: f32, point: Vec3| {
            matrix(&fold.pose(&body, &[bone(x)])).map(|pose| pose.transform_point3(point))
        };
        let mirrored = place(-1.0, Vec3::X).unwrap();
        assert!(
            mirrored.distance(Vec3::new(-1.25, 0.0, 0.0)) < 1e-5,
            "{mirrored}"
        );
        assert!(place(0.0, Vec3::X).is_none());
    }

    /// The body copies its sleeve's pose onto the armor bone of that name, whose own angle then
    /// never draws. A body without sleeves draws that angle, so the plate hangs by the elbow.
    #[test]
    fn a_plate_follows_the_joint_it_draws_beside_on_each_body() {
        let json = r#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{
            "identifier":"geometry.plate","texture_width":64,"texture_height":64},"bones":[
            {"name":"rightArm","pivot":[-5,22,0]},
            {"name":"rightSleeve","parent":"rightArm","pivot":[-8,14,0],"rotation":[0,0,90],
             "cubes":[{"origin":[-9,14,-1],"size":[2,8,2],"uv":[0,0]}]}]}]}"#;
        let patch = r#"{"geometry":{"default":"geometry.plate"}}"#;
        let source = assets::parse_skin_geometry(patch, json).unwrap().unwrap();
        let model = worn::fold(&source.bones).unwrap();
        let armor = ArmorGeometry::from_bones(&model.bones, 0, EntityRigId(0), model.folded);
        let names = ["rightarm", "rightarm.cinnabar_elbow", "rightsleeve"].map(Box::<str>::from);
        let limb = |names: &[Box<str>]| armor.on_body(names).folds[0].limb;
        assert_eq!(limb(&names), Some([0, 0]), "it stays on the upper arm");
        assert_eq!(limb(&names[..2]), Some([0, 1]));
    }
}
