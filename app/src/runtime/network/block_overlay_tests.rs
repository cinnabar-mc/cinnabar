//! Compiled block overlays read by the icons, session assets, mining and rendering that use them.

use std::{io::Write, sync::Arc};

use assets::{BlockFace, NetworkIdMode, RuntimeAssets, VisualKind, VisualSupport};
use block_overlay::{
    CompiledBlockOverlay,
    test_support::{
        GEOMETRY, block, compile_block_overlay, compiled, generator, materials, png, view,
        view_with_catalog,
    },
};
use protocol::{
    CustomBlockVisuals, CustomBlocks, CustomMaterialInstance, CustomTransformation,
    CustomVisualComponents,
};
use resource_pack::LayeredPackView;

mod block_items;
mod budget;
mod builtins;
mod capacity;
mod flipbooks;
mod legacy;
mod mining;
mod multi_page;
#[cfg(feature = "reports")]
mod pack_report;
mod random_offset;
mod server_surfaces;
mod session;
mod vanilla_fallback;
mod vines;
