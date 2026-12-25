//! Immutable public views of decoded crafting recipes.

use super::catalog::RecipeCatalog;
use super::model::{Ingredient, RecipeHandle};
use sha2::{Digest, Sha256};
use std::sync::{Arc, LazyLock};

/// The output a recipe declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeOutput {
    pub network_id: i32,
    pub aux: u16,
    pub count: u8,
    pub block_runtime_id: u32,
    /// The result's complete item data, kept byte for byte.
    pub user_data: RecipeOutputData,
}

impl RecipeOutput {
    /// The stack the recipe declares, carrying its item data and that data's digest.
    #[must_use]
    pub fn stack(&self) -> crate::NetworkItemStack {
        let (extra_data, nbt_digest) = self.user_data.bytes_and_digest();
        crate::NetworkItemStack {
            network_id: self.network_id,
            metadata: u32::from(self.aux),
            count: u16::from(self.count),
            block_runtime_id: i32::from_ne_bytes(self.block_runtime_id.to_ne_bytes()),
            nbt_digest,
            extra_data,
            ..crate::NetworkItemStack::empty()
        }
    }

    /// The result's item and the identity of any item data that makes it a distinct item, such as
    /// a custom name or lore; recipe books list results apart only when these differ. The order
    /// of the data's tags does not count. Plain and shield envelopes carry no such data, so a
    /// shield's blocking tick does not count either.
    #[must_use]
    pub fn book_key(&self) -> (i32, u16, u32, Option<[u8; 32]>) {
        let data = match &self.user_data {
            RecipeOutputData::Tagged(data) => Some(data.1),
            RecipeOutputData::Absent
            | RecipeOutputData::Empty
            | RecipeOutputData::Shield { .. } => None,
        };
        (self.network_id, self.aux, self.block_runtime_id, data)
    }
}

/// User data on a recipe result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecipeOutputData {
    /// No user-data buffer was supplied.
    Absent,
    /// An empty compound header and two empty restriction lists.
    Empty,
    /// The empty envelope followed by a shield's blocking timestamp.
    Shield { blocking_tick: i64 },
    /// Any other complete item data, such as a server's custom name, lore or enchantments,
    /// with its SHA-256 digest and its identity whatever order its tags are in. Kept behind a
    /// pointer so plain results stay small.
    Tagged(Arc<(DigestedData, [u8; 32])>),
}

/// Item data and its SHA-256 digest.
type DigestedData = (Arc<[u8]>, [u8; 32]);

impl RecipeOutputData {
    /// Whether a result's item data is one complete, well-formed envelope, without copying it.
    pub(super) fn admits(extra: &[u8]) -> bool {
        Self::uncopied(extra).is_some() || crate::item::item_user_data_complete(extra)
    }

    /// Bytes [`Self::decode`] allocates for admitted item data; plain and shield data take none.
    pub(super) fn copied_bytes(extra: &[u8]) -> usize {
        const REFERENCE_COUNTS: usize = 2 * size_of::<usize>();
        if Self::uncopied(extra).is_some() {
            return 0;
        }
        REFERENCE_COUNTS + size_of::<(DigestedData, [u8; 32])>() + REFERENCE_COUNTS + extra.len()
    }

    /// Copies a result's admitted item data, keeping plain and shield envelopes compact.
    pub(super) fn decode(extra: &[u8]) -> Option<Self> {
        Self::uncopied(extra).or_else(|| {
            let identity = crate::item::item_user_data_identity(extra)?;
            let data = (Arc::from(extra), Sha256::digest(extra).into());
            Some(Self::Tagged(Arc::new((data, identity))))
        })
    }

    /// The item data of a plain or shield envelope, which needs no copy.
    fn uncopied(extra: &[u8]) -> Option<Self> {
        if super::canonical_empty_extra(extra) {
            return Some(if extra.is_empty() {
                Self::Absent
            } else {
                Self::Empty
            });
        }
        let (envelope, tick) = extra.split_at_checked(super::EMPTY_ITEM_DATA_LEN)?;
        if !super::canonical_empty_extra(envelope) {
            return None;
        }
        Some(Self::Shield {
            blocking_tick: i64::from_le_bytes(tick.try_into().ok()?),
        })
    }

    /// Recreates exactly the item data advertised by the recipe, sharing plain envelopes.
    pub fn bytes(&self) -> Arc<[u8]> {
        self.bytes_and_digest().0
    }

    /// The advertised item data and its SHA-256 digest; only a shield result builds either anew.
    fn bytes_and_digest(&self) -> DigestedData {
        static PLAIN: LazyLock<DigestedData> = LazyLock::new(|| {
            let bytes: Arc<[u8]> = Arc::from([0; super::EMPTY_ITEM_DATA_LEN]);
            let digest = Sha256::digest(&bytes).into();
            (bytes, digest)
        });
        match self {
            Self::Absent => {
                let empty = crate::NetworkItemStack::empty();
                (empty.extra_data, empty.nbt_digest)
            }
            Self::Empty => PLAIN.clone(),
            Self::Shield { blocking_tick } => {
                let mut bytes = [0; super::EMPTY_ITEM_DATA_LEN + 8];
                bytes[super::EMPTY_ITEM_DATA_LEN..].copy_from_slice(&blocking_tick.to_le_bytes());
                (Arc::from(bytes), Sha256::digest(bytes).into())
            }
            Self::Tagged(data) => data.0.clone(),
        }
    }
}

/// One ingredient of a crafting recipe as callers may read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeIngredientView {
    pub name: std::sync::Arc<str>,
    pub tag: bool,
    pub aux: u16,
    pub count: u8,
}

impl RecipeCatalog {
    /// Every retained crafting-table recipe, any shape.
    #[must_use]
    pub fn crafting_handles(&self) -> Vec<RecipeHandle> {
        self.crafting_recipes().cloned().collect()
    }
}

impl RecipeHandle {
    /// The recipe's ingredients: shaped recipes in row-major order with `None`
    /// for empty cells, shapeless ones without gaps.
    #[must_use]
    pub fn ingredient_views(&self) -> Vec<Option<RecipeIngredientView>> {
        let recipe = self.recipe();
        let view = |ingredient: &Ingredient| RecipeIngredientView {
            name: std::sync::Arc::from(ingredient.name.as_str()),
            tag: ingredient.tag,
            aux: ingredient.aux,
            count: ingredient.count,
        };
        if recipe.shapeless {
            recipe
                .ingredients
                .iter()
                .flatten()
                .map(|i| Some(view(i)))
                .collect()
        } else {
            let cells = usize::from(recipe.width) * usize::from(recipe.height);
            recipe
                .ingredients
                .iter()
                .take(cells)
                .map(|slot| slot.as_ref().map(view))
                .collect()
        }
    }

    /// Whether the recipe is a shapeless one.
    #[must_use]
    pub fn is_shapeless(&self) -> bool {
        self.recipe().shapeless
    }

    #[must_use]
    pub fn output(&self) -> RecipeOutput {
        self.recipe().output()
    }

    /// Results after [`Self::output`], such as the buckets a cake returns, in wire order.
    pub fn extra_outputs(&self) -> impl ExactSizeIterator<Item = RecipeOutput> + '_ {
        self.recipe().extra_outputs()
    }

    /// Per-craft ingredient counts in recipe order, empty shape cells skipped.
    pub fn ingredient_counts(&self) -> impl Iterator<Item = u8> + '_ {
        self.recipe()
            .ingredients
            .iter()
            .flatten()
            .map(|ingredient| ingredient.count)
    }
}
