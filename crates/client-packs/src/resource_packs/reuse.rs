//! Retains equivalent server stacks under the same process tables for joins and reloads.
//! Active sessions reuse unchanged outputs; the menu retains only archives and admission metadata.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
};

use client_ui::ui_runtime::presentation::ServerUiPack;
use resource_pack::{PackAdmission, ValidatedPackStack};

use super::{PackApplication, compile_application};
use pack_runtime::PackInputs;
use pack_runtime::entity_pack::CompileContext;
use pack_runtime::reload_diff::Changes;

/// A lobby and the game it transfers to.
const KEPT_STACKS: usize = 2;

/// Compressed archives retained for a rejoin; decoded outputs never use this allowance.
const REJOIN_KEPT_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;

/// Process tables a compile reads besides the stack and StartGame facts.
#[derive(Clone, Debug, PartialEq)]
pub struct CompileEnvironment {
    /// Language and glyph subscribers read the selected UI language's files.
    language: String,
    /// Device capacity affects which block texture routes can be retained.
    max_layers: u32,
    /// Graphics mode selects the entity material list.
    fancy_graphics: bool,
    /// Material keys, terrain aliases, item routes and actor artwork: each is installed once at
    /// startup and never changes afterwards.
    carrier_tables: [bool; 5],
    /// Startup carriers entity compiles resolve against.
    entity_context: CompileContext,
}

impl CompileEnvironment {
    /// The tables a compile starting now over `entity_context` reads.
    pub fn current(entity_context: &CompileContext) -> Self {
        use crate::{entity_texture_reload, item_icons};
        Self {
            language: pack_runtime::pack_language::active_language_code(),
            max_layers: super::overlay_texture_layer_limit(),
            fancy_graphics: pack_runtime::graphics::fancy_graphics(),
            carrier_tables: [
                super::BASE_MATERIAL_KEYS.get().is_some(),
                crate::block_entity_art::base().is_some(),
                pack_runtime::pack_textures::base_terrain_catalog_installed(),
                item_icons::vanilla_item_paths_installed(),
                entity_texture_reload::base_actor_artwork_installed(),
            ],
            entity_context: entity_context.clone(),
        }
    }
}

struct Kept {
    stack: Arc<ValidatedPackStack>,
    /// Computed on the preparation worker, so leaving does not walk the pack stack.
    archive_bytes: usize,
    /// Present only while a session can reuse its compiled outputs.
    compiled: Option<Compiled>,
}

struct Compiled {
    environment: CompileEnvironment,
    /// Admits `stack`; `server_ui` is the source the worker catalog prepares, not its result.
    application: PackApplication,
    /// Keeps the worker catalog cache's prepared UI alive for the next join over the same carrier.
    _prepared_ui: Option<Arc<ServerUiPack>>,
}

/// The most recently joined stacks, newest first.
pub struct CompiledStacks(Mutex<VecDeque<Kept>>);

impl std::fmt::Debug for CompiledStacks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CompiledStacks")
            .field("kept", &self.lock().len())
            .finish()
    }
}

/// Joins and the post-join reload share these; leaving for the menu keeps only the newest.
pub(crate) static LATEST: CompiledStacks = CompiledStacks::new();

impl Default for CompiledStacks {
    fn default() -> Self {
        Self::new()
    }
}

impl CompiledStacks {
    /// Creates an empty bounded cache of compiled server stacks.
    pub const fn new() -> Self {
        Self(Mutex::new(VecDeque::new()))
    }

    /// Borrows the retained stacks, recovering their ownership after a poisoned lock.
    fn lock(&self) -> MutexGuard<'_, VecDeque<Kept>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The kept stacks, newest first, for work that must not hold the lock.
    pub fn stacks(&self) -> Vec<Arc<ValidatedPackStack>> {
        self.lock()
            .iter()
            .map(|kept| Arc::clone(&kept.stack))
            .collect()
    }

    /// The kept stack and application compiled from contents every read of `stack` matches,
    /// under `environment`.
    fn matching(
        &self,
        stack: &ValidatedPackStack,
        environment: &CompileEnvironment,
    ) -> Option<(Arc<ValidatedPackStack>, Option<PackApplication>)> {
        self.matching_by(stack, environment, ValidatedPackStack::same_contents)
    }

    /// [`Self::matching`] with `same` deciding whether two stacks read alike. Archives compare
    /// outside the lock, so a release from the frame never waits behind a comparison.
    fn matching_by(
        &self,
        stack: &ValidatedPackStack,
        environment: &CompileEnvironment,
        same: impl Fn(&ValidatedPackStack, &ValidatedPackStack) -> bool,
    ) -> Option<(Arc<ValidatedPackStack>, Option<PackApplication>)> {
        let candidates: Vec<_> = self
            .lock()
            .iter()
            .filter(|kept| {
                kept.compiled
                    .as_ref()
                    .is_none_or(|compiled| compiled.environment == *environment)
            })
            .map(|kept| {
                (
                    Arc::clone(&kept.stack),
                    kept.compiled
                        .as_ref()
                        .map(|compiled| compiled.application.clone()),
                )
            })
            .collect();
        candidates.into_iter().find(|(kept, _)| same(kept, stack))
    }

    /// Retains an active join, newest first. `cancelled` must not access this cache.
    /// `source_ui` is the server UI before the worker catalog prepared `application`'s.
    pub fn remember(
        &self,
        environment: CompileEnvironment,
        application: &PackApplication,
        source_ui: Option<Arc<ServerUiPack>>,
        cancelled: &dyn Fn() -> bool,
    ) {
        self.remember_by(
            environment,
            application,
            source_ui,
            ValidatedPackStack::same_contents,
            cancelled,
        );
    }

    /// [`Self::remember`] with `same` deciding whether two stacks read alike. Archives compare,
    /// and replaced entries drop, outside the lock.
    fn remember_by(
        &self,
        environment: CompileEnvironment,
        application: &PackApplication,
        source_ui: Option<Arc<ServerUiPack>>,
        same: impl Fn(&ValidatedPackStack, &ValidatedPackStack) -> bool,
        cancelled: &dyn Fn() -> bool,
    ) {
        let PackAdmission::Validated(stack) = &application.admission else {
            return;
        };
        let replaced: Vec<_> = self
            .stacks()
            .into_iter()
            .filter(|kept| same(kept, stack))
            .collect();
        let entry = Kept {
            stack: Arc::clone(stack),
            archive_bytes: stack
                .packs()
                .iter()
                .map(|pack| pack.archive_bytes().len())
                .sum(),
            compiled: Some(Compiled {
                environment,
                _prepared_ui: application.server_ui.clone(),
                application: PackApplication {
                    server_ui: source_ui,
                    ..application.clone()
                },
            }),
        };
        let evicted = {
            let mut kept = self.lock();
            if cancelled() {
                return;
            }
            let (mut evicted, retained): (Vec<Kept>, Vec<Kept>) = kept
                .drain(..)
                .partition(|kept| replaced.iter().any(|stack| Arc::ptr_eq(stack, &kept.stack)));
            *kept = retained.into();
            kept.push_front(entry);
            if kept.len() > KEPT_STACKS {
                evicted.extend(kept.split_off(KEPT_STACKS));
            }
            evicted
        };
        drop(evicted);
    }

    /// Keeps a finished join compiled under `compiled_under` unless it was cancelled, having left
    /// the server, or the tables are `now` different, so the compile may have read either value.
    pub(crate) fn keep_join(
        &self,
        compiled_under: CompileEnvironment,
        now: &CompileEnvironment,
        application: &PackApplication,
        source_ui: Option<Arc<ServerUiPack>>,
        cancelled: &dyn Fn() -> bool,
    ) {
        if !cancelled() && compiled_under == *now {
            self.remember(compiled_under, application, source_ui, cancelled);
        }
    }

    /// Takes every kept stack; dropping the result releases their archives and compiled outputs.
    #[cfg(test)]
    pub(crate) fn take(&self) -> impl Send + 'static {
        std::mem::take(&mut *self.lock())
    }

    /// Releases every kept stack, freeing them off the calling frame.
    #[cfg(test)]
    pub(crate) fn release(&self) {
        let released = self.take();
        #[cfg(not(target_arch = "wasm32"))]
        rayon::spawn(move || drop(released));
        #[cfg(target_arch = "wasm32")]
        client_runtime::session::release_off_frame(released);
    }

    /// Keeps only the newest stack's archives within the cap, releasing all compiled outputs
    /// and cached reads off the calling frame. A rejoin rebuilds its presentation.
    pub fn keep_for_rejoin(&self) {
        self.keep_newest_within(REJOIN_KEPT_ARCHIVE_BYTES);
    }

    /// [`Self::keep_for_rejoin`] under an explicit byte budget.
    fn keep_newest_within(&self, budget: usize) {
        let (released, compiled, reads) = {
            let mut kept = self.lock();
            let keep = kept
                .front()
                .is_some_and(|newest| newest.archive_bytes <= budget);
            let released: Vec<_> = kept.drain(usize::from(keep)..).collect();
            let compiled = kept.front_mut().and_then(|newest| newest.compiled.take());
            let reads = kept.front().map(|newest| newest.stack.take_cached_reads());
            (released, compiled, reads)
        };
        crate::host_memory::release_off_frame_trimmed(
            (released, compiled, reads),
            "session_packs_retired",
        );
    }

    /// How many stacks are kept.
    #[cfg(any(test, feature = "test-support"))]
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether no stack is kept.
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl From<Arc<ValidatedPackStack>> for CompiledStacks {
    /// Builds an isolated fixture with one admitted stack and no compiled presentation.
    fn from(stack: Arc<ValidatedPackStack>) -> Self {
        let kept = Self::new();
        kept.remember(
            CompileEnvironment::current(&CompileContext::default()),
            &PackApplication {
                admission: PackAdmission::Validated(stack),
                ..Default::default()
            },
            None,
            &|| false,
        );
        kept
    }
}

/// Frees the inflated and decrypted reads a finished join or reload left in `stacks`, off the
/// calling thread. Composed and cloned stacks share them; later reads inflate again.
pub fn release_reads<'a>(stacks: impl IntoIterator<Item = &'a ValidatedPackStack>) {
    let reads: Vec<_> = stacks
        .into_iter()
        .map(ValidatedPackStack::take_cached_reads)
        .collect();
    crate::host_memory::release_off_frame_trimmed(reads, "pack_reads_retired");
}

/// Compiles from an equivalent retained stack, rebuilding only changed StartGame subscribers.
/// Keeps one archive copy and returns None after cancellation.
pub fn compile_reusing(
    kept: &CompiledStacks,
    stack: Arc<ValidatedPackStack>,
    inputs: Arc<PackInputs>,
    environment: &CompileEnvironment,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<PackApplication> {
    match kept.matching(&stack, environment) {
        Some((compiled, Some(previous))) => {
            let changes = Changes::for_inputs(&previous.inputs, &inputs);
            bevy::log::info!(
                packs = compiled.packs().len(),
                recompile_blocks = changes.blocks,
                recompile_icons = changes.icons,
                icon_pairs_changed = previous.inputs.icons != inputs.icons,
                block_item_pairs_changed = previous.inputs.block_items != inputs.block_items,
                "reusing a recent compile of the same server packs"
            );
            compile_application(
                compiled,
                inputs,
                &environment.entity_context,
                Some(&previous),
                changes,
                cancelled,
            )
        }
        matched => {
            let stack = matched.map_or(stack, |(archives, _)| archives);
            compile_application(
                stack,
                inputs,
                &environment.entity_context,
                None,
                Changes::all(),
                cancelled,
            )
        }
    }
}

#[cfg(test)]
#[path = "reuse_tests.rs"]
mod tests;
