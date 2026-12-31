//! Where each stage sits on a frame's critical path, and mean times summed without overlap.

use super::stage::RuntimeStage;
use std::time::Duration;

/// The part of a frame a stage's time belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameLane {
    /// The main update.
    Main,
    /// Main-thread time between updates: the render handoff and pacing.
    FrameOverhead,
    /// Render-world CPU work, beside the next main update.
    Render,
    Gpu,
    /// Waits, workers and latencies that overlap other lanes, so they are never summed.
    Diagnostic,
}

impl FrameLane {
    pub const ALL: [Self; 5] = [
        Self::Main,
        Self::FrameOverhead,
        Self::Render,
        Self::Gpu,
        Self::Diagnostic,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Main => "Main",
            Self::FrameOverhead => "Between updates",
            Self::Render => "Render",
            Self::Gpu => "GPU",
            Self::Diagnostic => "Overlapping",
        }
    }

    /// The stage timing the whole lane; `None` where no single span does. `RenderTail` follows
    /// the render lane's, so [`StageMeans::lane_total`] adds it.
    #[must_use]
    pub const fn total_stage(self) -> Option<RuntimeStage> {
        let mut index = 0;
        while index < RuntimeStage::COUNT {
            let stage = RuntimeStage::ALL[index];
            if matches!(stage.scope(), StageScope::LaneTotal) && stage.lane() as u8 == self as u8 {
                return Some(stage);
            }
            index += 1;
        }
        None
    }
}

/// How a stage's time adds up within its lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageScope {
    /// The whole lane.
    LaneTotal,
    /// A direct part of the lane's sum.
    TopLevel,
    /// Inside another stage, which already counts it.
    NestedUnder(RuntimeStage),
    /// A share of the parent's time outside its `NestedUnder` stages.
    RemainderOf(RuntimeStage),
}

impl RuntimeStage {
    #[must_use]
    pub const fn lane(self) -> FrameLane {
        self.budget().0
    }

    #[must_use]
    pub const fn scope(self) -> StageScope {
        self.budget().1
    }

    /// The stage whose time includes this one's.
    #[must_use]
    pub const fn parent(self) -> Option<Self> {
        match self.scope() {
            StageScope::NestedUnder(parent) | StageScope::RemainderOf(parent) => Some(parent),
            StageScope::LaneTotal | StageScope::TopLevel => None,
        }
    }

    /// Whether a stage names CPU work that can explain a slow frame, unlike whole frames,
    /// schedule phases, waits and workers.
    #[must_use]
    pub const fn is_frame_work(self) -> bool {
        match self.lane() {
            FrameLane::Main | FrameLane::FrameOverhead => {
                self.parent().is_some() && !matches!(self, Self::RenderHandoffWait)
            }
            FrameLane::Render => !matches!(self.scope(), StageScope::LaneTotal),
            FrameLane::Gpu | FrameLane::Diagnostic => false,
        }
    }

    /// Whether a stage times GPU passes, unlike whole frames, idle gaps and completion latency.
    #[must_use]
    pub const fn is_gpu_pass(self) -> bool {
        matches!(self.lane(), FrameLane::Gpu) && !matches!(self.scope(), StageScope::LaneTotal)
    }

    /// Whether a stage is a part of the render schedule outside every named stage.
    pub(crate) const fn is_render_section(self) -> bool {
        matches!(
            self,
            Self::RenderSetup | Self::RenderPrepare | Self::RenderFinish
        )
    }

    /// Every stage's place, without a wildcard so a new stage must be classified to compile.
    const fn budget(self) -> (FrameLane, StageScope) {
        use FrameLane::{Diagnostic, FrameOverhead, Gpu, Main, Render};
        use StageScope::{LaneTotal, NestedUnder, RemainderOf, TopLevel};
        match self {
            Self::MainFrame => (Main, LaneTotal),
            Self::MainFirst
            | Self::MainPreUpdate
            | Self::MainFixedUpdate
            | Self::MainUpdate
            | Self::MainPostUpdate
            | Self::MainLast => (Main, TopLevel),
            Self::WorldServiceReclaim => (Main, NestedUnder(Self::MainFirst)),
            Self::NetworkIngestion
            | Self::PackReload
            | Self::WorldPoll
            | Self::WorldStream
            | Self::CaveVisibility
            | Self::RenderQueueApplication
            | Self::AcceptanceTelemetry
            | Self::ActorPublication
            | Self::ActorPreparation
            | Self::UiPublication
            | Self::UiPreparation
            | Self::ModFrame
            | Self::Particles
            | Self::Audio
            | Self::BlockEntities
            | Self::FarTerrain => (Main, NestedUnder(Self::MainUpdate)),
            Self::UpdateInput
            | Self::UpdateGameplay
            | Self::UpdateWorld
            | Self::UpdateActors
            | Self::UpdateUi
            | Self::UpdateMaintenance => (Main, RemainderOf(Self::MainUpdate)),
            Self::ActorSessionSetup
            | Self::ActorAnimation
            | Self::ActorRigBuild
            | Self::ActorInputs
            | Self::ActorHandReadiness => (Main, NestedUnder(Self::ActorPublication)),
            Self::ActorBodySampling
            | Self::ActorBodyPlacement
            | Self::ActorEquipment
            | Self::ActorLayers
            | Self::ActorEffects => (Main, NestedUnder(Self::ActorPreparation)),
            Self::ActorAttachments => (Main, NestedUnder(Self::ActorEffects)),
            Self::ActorPoseSampling => (Main, NestedUnder(Self::ActorBodySampling)),
            Self::UiFrameBuild | Self::UiNametags => (Main, NestedUnder(Self::UiPublication)),
            Self::ActorGeometrySetup | Self::ActorArtworkSetup | Self::ActorEquipmentSetup => {
                (Main, NestedUnder(Self::ActorSessionSetup))
            }

            Self::RenderHandoff | Self::InputPacingWait => (FrameOverhead, TopLevel),
            Self::RenderHandoffWait | Self::RenderExtract | Self::ChunkExtraction => {
                (FrameOverhead, NestedUnder(Self::RenderHandoff))
            }

            Self::RenderFrame => (Render, LaneTotal),
            Self::RenderExtractCommands | Self::RenderPrepareAssets | Self::RenderPrepareViews => {
                (Render, NestedUnder(Self::RenderSetup))
            }
            Self::RenderCreateSurfaces => (Render, NestedUnder(Self::RenderPrepareViews)),
            Self::RenderSubmit | Self::RenderPresent | Self::RenderDevicePoll => {
                (Render, NestedUnder(Self::RenderTail))
            }
            Self::RenderSubmission
            | Self::RenderTail
            | Self::RenderSetup
            | Self::RenderPrepare
            | Self::RenderFinish
            | Self::GpuPreparation
            | Self::IndirectPreparation
            | Self::TransparentPreparation
            | Self::OpaqueQueue
            | Self::TransparentQueue
            | Self::ShaderpackGeometry
            | Self::ShaderpackUniforms => (Render, TopLevel),
            Self::OpaqueDiagnostics | Self::OpaqueBatchPlanning => {
                (Render, NestedUnder(Self::OpaqueQueue))
            }
            Self::ShaderpackRecord => (Render, NestedUnder(Self::RenderSubmission)),

            Self::GpuFrame => (Gpu, LaneTotal),
            Self::GpuShadows
            | Self::GpuOpaque
            | Self::GpuTransparent
            | Self::GpuUi
            | Self::GpuHand
            | Self::GpuPost
            | Self::GpuTonemapping
            | Self::GpuFxaa
            | Self::GpuBlit
            | Self::GpuCullEarly
            | Self::GpuCullHiz
            | Self::GpuCullRaster
            | Self::GpuCullLate
            | Self::GpuTerrainLate
            | Self::GpuSky
            | Self::GpuPanorama
            | Self::GpuModPass0
            | Self::GpuModPass1
            | Self::GpuModPass2
            | Self::GpuModPass3
            | Self::GpuModPass4
            | Self::GpuModPass5
            | Self::GpuModPass6
            | Self::GpuModPass7
            | Self::GpuFarTerrain
            | Self::GpuShaderpackExpansion
            | Self::GpuShaderpackShadow
            | Self::GpuShaderpackOpaque
            | Self::GpuShaderpackDeferred
            | Self::GpuShaderpackTranslucent
            | Self::GpuShaderpackComposite => (Gpu, TopLevel),
            Self::GpuUiRaster
            | Self::GpuUiModel
            | Self::GpuUiComposite
            | Self::GpuUiInvert
            | Self::GpuUiBackdrop => (Gpu, NestedUnder(Self::GpuUi)),
            Self::GpuTerrainOpaque
            | Self::GpuTerrainSolid
            | Self::GpuTerrainCutout
            | Self::GpuTerrainModel
            | Self::GpuTerrainDepthLiquid
            | Self::GpuOpaqueOther
            | Self::GpuActors => (Gpu, NestedUnder(Self::GpuOpaque)),
            Self::GpuTerrainTransparent | Self::GpuParticles | Self::GpuModPrimitives => {
                (Gpu, NestedUnder(Self::GpuTransparent))
            }

            Self::SurfacePreparation
            | Self::WorldService
            | Self::MeshDependencyWait
            | Self::MeshReadyQueueWait
            | Self::MeshDispatchWait
            | Self::TransparentWorker
            | Self::InputAge
            | Self::FramePacingLateness
            | Self::GpuIdle
            | Self::GpuFrameCompletionLatency => (Diagnostic, TopLevel),
        }
    }
}

/// Proves at compile time that the tables agree and every parent chain ends in its own lane.
const _: () = {
    let mut index = 0;
    while index < RuntimeStage::COUNT {
        let stage = RuntimeStage::ALL[index];
        assert!(
            stage as usize == index,
            "RuntimeStage::ALL is out of declaration order"
        );
        let mut current = stage;
        let mut depth = 0;
        while let Some(parent) = current.parent() {
            assert!(
                parent.lane() as u8 == stage.lane() as u8,
                "a stage's parent is in another lane"
            );
            assert!(
                !matches!(parent.scope(), StageScope::LaneTotal),
                "a part of a whole lane is TopLevel"
            );
            depth += 1;
            assert!(depth < RuntimeStage::COUNT, "a stage is its own ancestor");
            current = parent;
        }
        index += 1;
    }
};

/// Stages whose time the `MainUpdate` sections leave out.
pub(crate) const NAMED_IN_UPDATE: [bool; RuntimeStage::COUNT] = {
    let mut named = [false; RuntimeStage::COUNT];
    let mut index = 0;
    while index < RuntimeStage::COUNT {
        named[index] = matches!(
            RuntimeStage::ALL[index].scope(),
            StageScope::NestedUnder(RuntimeStage::MainUpdate)
        );
        index += 1;
    }
    named
};

/// Stages whose time the render sections leave out: the lane's other parts, and the surface wait
/// `RenderFrame` excludes. `RenderTail` runs outside every section.
pub(crate) const NAMED_IN_RENDER: [bool; RuntimeStage::COUNT] = {
    let mut named = [false; RuntimeStage::COUNT];
    let mut index = 0;
    while index < RuntimeStage::COUNT {
        let stage = RuntimeStage::ALL[index];
        named[index] = match stage {
            RuntimeStage::SurfacePreparation => true,
            RuntimeStage::RenderTail => false,
            _ => {
                matches!(stage.lane(), FrameLane::Render)
                    && matches!(stage.scope(), StageScope::TopLevel)
                    && !stage.is_render_section()
            }
        };
        index += 1;
    }
    named
};

/// One line of a lane's breakdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageRow {
    pub name: &'static str,
    /// Zero for the lane's direct parts.
    pub depth: usize,
    pub mean: Duration,
}

/// Mean time per frame of every stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageMeans {
    means: [Duration; RuntimeStage::COUNT],
    between_updates: Duration,
}

impl StageMeans {
    /// `between_updates` is the mean frame interval less its main update.
    #[must_use]
    pub const fn new(means: [Duration; RuntimeStage::COUNT], between_updates: Duration) -> Self {
        Self {
            means,
            between_updates,
        }
    }

    #[must_use]
    pub const fn get(&self, stage: RuntimeStage) -> Duration {
        self.means[stage as usize]
    }

    /// The lane's whole time, or `None` for a lane that has no sum.
    #[must_use]
    pub fn lane_total(&self, lane: FrameLane) -> Option<Duration> {
        match lane {
            FrameLane::FrameOverhead => Some(self.between_updates),
            // The tail starts after the render frame ends, so the two never overlap.
            FrameLane::Render => {
                Some(self.get(RuntimeStage::RenderFrame) + self.get(RuntimeStage::RenderTail))
            }
            FrameLane::Main | FrameLane::Gpu | FrameLane::Diagnostic => {
                lane.total_stage().map(|stage| self.get(stage))
            }
        }
    }

    /// The lane's time outside its top-level stages; nested stages are never subtracted twice.
    #[must_use]
    pub fn unattributed(&self, lane: FrameLane) -> Option<Duration> {
        let named: Duration = parts(lane, None).map(|stage| self.get(stage)).sum();
        self.lane_total(lane)
            .map(|total| total.saturating_sub(named))
    }

    /// The lane's measured stages, slowest first, each followed by the stages nested in it.
    #[must_use]
    pub fn rows(&self, lane: FrameLane) -> Vec<StageRow> {
        let mut rows = Vec::new();
        self.push_rows(lane, None, 0, &mut rows);
        rows
    }

    fn push_rows(
        &self,
        lane: FrameLane,
        parent: Option<RuntimeStage>,
        depth: usize,
        rows: &mut Vec<StageRow>,
    ) {
        let mut stages: Vec<_> = parts(lane, parent)
            .filter(|stage| !self.get(*stage).is_zero())
            .collect();
        stages.sort_by_key(|stage| std::cmp::Reverse(self.get(*stage)));
        for stage in stages {
            rows.push(StageRow {
                name: stage.name(),
                depth,
                mean: self.get(stage),
            });
            self.push_rows(lane, Some(stage), depth + 1, rows);
        }
    }
}

/// The stages directly inside `parent`, or the lane's top-level stages without one.
fn parts(lane: FrameLane, parent: Option<RuntimeStage>) -> impl Iterator<Item = RuntimeStage> {
    RuntimeStage::ALL.into_iter().filter(move |stage| {
        stage.lane() == lane && stage.parent() == parent && stage.scope() != StageScope::LaneTotal
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn means(stages: &[(RuntimeStage, u64)], between_updates: u64) -> StageMeans {
        let mut means = [Duration::ZERO; RuntimeStage::COUNT];
        for (stage, millis) in stages {
            means[*stage as usize] = Duration::from_millis(*millis);
        }
        StageMeans::new(means, Duration::from_millis(between_updates))
    }

    #[test]
    fn every_stage_has_one_name_and_an_acyclic_parent_in_its_lane() {
        assert_eq!(RuntimeStage::COUNT, RuntimeStage::ALL.len());
        let names: HashSet<_> = RuntimeStage::ALL.map(RuntimeStage::name).into();
        assert_eq!(names.len(), RuntimeStage::COUNT, "stage names are unique");
        assert!(!names.contains(""));
        for stage in RuntimeStage::ALL {
            let mut seen = vec![stage];
            while let Some(parent) = seen.last().and_then(|stage| stage.parent()) {
                assert_eq!(parent.lane(), stage.lane(), "{}", stage.name());
                assert!(!seen.contains(&parent), "{} is cyclic", stage.name());
                seen.push(parent);
            }
        }
    }

    #[test]
    fn each_measured_lane_has_one_total() {
        for lane in FrameLane::ALL {
            let totals = RuntimeStage::ALL
                .into_iter()
                .filter(|stage| stage.lane() == lane && stage.scope() == StageScope::LaneTotal)
                .collect::<Vec<_>>();
            assert_eq!(totals, Vec::from_iter(lane.total_stage()), "{lane:?}");
        }
        assert_eq!(FrameLane::Main.total_stage(), Some(RuntimeStage::MainFrame));
        assert_eq!(FrameLane::FrameOverhead.total_stage(), None);
    }

    /// A nested stage's time is already in its parent, so it must not hide unnamed work.
    #[test]
    fn unattributed_time_counts_each_nested_stage_once() {
        let means = means(
            &[
                (RuntimeStage::MainFrame, 10),
                (RuntimeStage::MainPreUpdate, 1),
                (RuntimeStage::MainUpdate, 6),
                (RuntimeStage::ActorPublication, 4),
                (RuntimeStage::ActorAnimation, 3),
                (RuntimeStage::UpdateGameplay, 2),
                (RuntimeStage::RenderHandoff, 2),
                (RuntimeStage::RenderHandoffWait, 1),
                (RuntimeStage::RenderExtract, 1),
                (RuntimeStage::ChunkExtraction, 1),
                (RuntimeStage::InputPacingWait, 1),
                (RuntimeStage::SurfacePreparation, 50),
            ],
            4,
        );
        let unattributed = |lane| means.unattributed(lane);
        assert_eq!(
            unattributed(FrameLane::Main),
            Some(Duration::from_millis(3))
        );
        assert_eq!(
            unattributed(FrameLane::FrameOverhead),
            Some(Duration::from_millis(1))
        );
        assert_eq!(unattributed(FrameLane::Diagnostic), None);
    }

    /// Far terrain's CPU time is a named part of the update, apart from its GPU pass.
    #[test]
    fn far_terrain_is_attributed_within_the_main_update() {
        let means = means(
            &[
                (RuntimeStage::MainFrame, 9),
                (RuntimeStage::MainUpdate, 8),
                (RuntimeStage::FarTerrain, 5),
                (RuntimeStage::UpdateWorld, 3),
                (RuntimeStage::GpuFarTerrain, 4),
            ],
            0,
        );
        assert!(NAMED_IN_UPDATE[RuntimeStage::FarTerrain as usize]);
        assert!(RuntimeStage::FarTerrain.is_frame_work());
        assert_eq!(
            means
                .rows(FrameLane::Main)
                .iter()
                .map(|row| (row.name, row.depth))
                .collect::<Vec<_>>(),
            [("main_update", 0), ("far_terrain", 1), ("update_world", 1)]
        );
        assert_eq!(
            means.unattributed(FrameLane::Main),
            Some(Duration::from_millis(1))
        );
    }

    /// The tail runs after the render frame, so it must not use up the frame's unnamed time.
    #[test]
    fn the_render_tail_extends_its_lane() {
        let means = means(
            &[
                (RuntimeStage::RenderFrame, 5),
                (RuntimeStage::RenderSubmission, 3),
                (RuntimeStage::RenderTail, 4),
                (RuntimeStage::RenderSubmit, 2),
                (RuntimeStage::RenderPresent, 1),
                (RuntimeStage::RenderDevicePoll, 1),
            ],
            0,
        );
        assert_eq!(
            means.lane_total(FrameLane::Render),
            Some(Duration::from_millis(9))
        );
        assert_eq!(
            means.unattributed(FrameLane::Render),
            Some(Duration::from_millis(2))
        );
        assert_eq!(
            means
                .rows(FrameLane::Render)
                .iter()
                .map(|row| (row.name, row.depth))
                .collect::<Vec<_>>(),
            [
                ("render_tail", 0),
                ("render_submit", 1),
                ("render_present", 1),
                ("render_device_poll", 1),
                ("render_submission", 0),
            ]
        );
    }

    /// Stages sampled across different frame windows can exceed the lane by a little.
    #[test]
    fn unattributed_time_never_underflows() {
        let means = means(
            &[(RuntimeStage::MainFrame, 2), (RuntimeStage::MainUpdate, 3)],
            0,
        );
        assert_eq!(means.unattributed(FrameLane::Main), Some(Duration::ZERO));
    }

    #[test]
    fn rows_list_each_stage_under_its_parent_slowest_first() {
        let means = means(
            &[
                (RuntimeStage::MainFrame, 10),
                (RuntimeStage::MainPreUpdate, 1),
                (RuntimeStage::MainUpdate, 8),
                (RuntimeStage::UpdateInput, 2),
                (RuntimeStage::ActorPublication, 5),
                (RuntimeStage::ActorAnimation, 3),
            ],
            0,
        );
        let rows = means.rows(FrameLane::Main);
        assert_eq!(
            rows.iter()
                .map(|row| (row.name, row.depth))
                .collect::<Vec<_>>(),
            [
                ("main_update", 0),
                ("actor_publication", 1),
                ("actor_animation", 2),
                ("update_input", 1),
                ("main_pre_update", 0),
            ]
        );
    }
}
