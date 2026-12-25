//! Measures borrowed artwork before either complete plan constructs its selected models.
use super::*;

/// The exact upload and source capacity under which an artwork source was refused.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Capacity {
    upload: render_model::dropped_item::ItemModelBudget,
    layers: usize,
    pixels: usize,
}

/// A refused capacity and the last later upload decision for animation warming.
pub(super) struct RejectionBudget {
    capacity: Capacity,
    warm_upload: Option<(render_model::dropped_item::ItemModelBudget, bool)>,
}

impl ModelCache {
    /// Keeps speculative animation warming from rebuilding artwork still refused by current demand.
    pub(super) fn can_warm(&mut self, key: &ModelKey) -> bool {
        let Some(rejection) =
            self.budget_rejections
                .get_mut(&(key.clone(), false, self.sprite_only))
        else {
            return true;
        };
        if rejection.capacity.upload == self.budget {
            return false;
        }
        if let Some((budget, admitted)) = rejection.warm_upload
            && budget == self.budget
        {
            return admitted;
        }
        let cost = self
            .costs
            .get(key)
            .expect("budget rejection has measured costs");
        #[cfg(test)]
        {
            *self.admission_checks.entry(key.clone()).or_default() += 1;
        }
        let mut upload = self.budget;
        let admitted = upload
            .admit_dimensions(cost.side, cost.layers, cost.vertices)
            .is_some();
        rejection.warm_upload = Some((self.budget, admitted));
        admitted
    }

    /// Resolves source metadata once per artwork generation, without building a model.
    pub(super) fn measure_cost(
        &mut self,
        key: &ModelKey,
        measure: impl FnOnce() -> Option<ItemModelCost>,
    ) -> Option<ItemModelCost> {
        if self.invalid_meshes.contains(key)
            || self
                .rejected
                .get(key)
                .is_some_and(|entry| entry.unavailable)
        {
            return None;
        }
        if let Some(cost) = self.costs.get(key) {
            return Some(*cost);
        }
        #[cfg(test)]
        {
            *self.mesh_validations.entry(key.clone()).or_default() += 1;
        }
        let Some(cost) = measure() else {
            self.reject_unavailable(key);
            if !matches!(
                key,
                ModelKey::Block { .. }
                    | ModelKey::PottedBlock { .. }
                    | ModelKey::PreparedBlock { .. }
            ) {
                self.invalid_meshes.insert(key.clone());
            }
            return None;
        };
        self.costs.insert(key.clone(), cost);
        Some(cost)
    }

    /// Continues a drawing pass as the cube plan from its charges so far, and withdraws the spawn
    /// poses it captured because the prepared plan may omit those items.
    fn continue_as_plan(&mut self) {
        self.settling = false;
        self.planning = true;
        for entry in self.residents.iter().flatten() {
            if entry.admitted == self.frame {
                self.planned_pixels += self.costs[&entry.key].pixels;
                self.planned.insert(entry.key.clone());
            }
        }
        for lifetime in self.captured_poses.drain(..) {
            self.spawn_poses.remove(&lifetime);
        }
    }

    /// Charges cached costs atomically and remembers refusals until their capacity changes.
    pub(super) fn charge_cost(
        &mut self,
        key: &ModelKey,
        cost: ItemModelCost,
        layers: usize,
        pixels: usize,
    ) -> bool {
        let context = Capacity {
            upload: self.budget,
            layers,
            pixels,
        };
        let mut rejection_key = (key.clone(), self.planning, self.sprite_only);
        if self
            .budget_rejections
            .get(&rejection_key)
            .is_some_and(|cached| cached.capacity == context)
        {
            self.budget_refusals = self.budget_refusals.saturating_add(1);
            if self.settling {
                self.continue_as_plan();
            }
            return false;
        }
        #[cfg(test)]
        {
            *self.admission_checks.entry(key.clone()).or_default() += 1;
        }
        let mut budget = self.budget;
        if cost.layers > layers
            || cost.pixels > pixels
            || budget
                .admit_dimensions(cost.side, cost.layers, cost.vertices)
                .is_none()
        {
            self.budget_refusals = self.budget_refusals.saturating_add(1);
            if self.settling {
                self.continue_as_plan();
                rejection_key.1 = true;
            }
            self.budget_rejections.insert(
                rejection_key,
                RejectionBudget {
                    capacity: context,
                    warm_upload: None,
                },
            );
            self.remember_rejection(key.clone(), false);
            return false;
        }
        self.budget = budget;
        self.budget_rejections.remove(&rejection_key);
        true
    }

    /// Reserves distinct sources once without copying pixels or evicting resident models.
    pub(super) fn plan_cost(&mut self, key: &ModelKey, cost: ItemModelCost) -> Option<u32> {
        if self.planned.contains(key) {
            return Some(u32::MAX);
        }
        if !self.charge_cost(
            key,
            cost,
            MAX_ITEM_LAYERS - 1,
            assets::texture::policy::MAX_SUBSCRIBER_BYTES.saturating_sub(self.planned_pixels),
        ) {
            return None;
        }
        self.planned_pixels += cost.pixels;
        self.planned.insert(key.clone());
        Some(u32::MAX)
    }

    /// Resolves and admits source costs while complete plans compare their item counts.
    pub(super) fn plan_model(
        &mut self,
        key: ModelKey,
        measure: impl FnOnce() -> Option<ItemModelCost>,
    ) -> Option<u32> {
        self.request(&key);
        let cost = self.measure_cost(&key, measure)?;
        if self.settling {
            self.continue_as_plan();
        }
        self.plan_cost(&key, cost)
    }
}
