pub(in crate::chunk) mod batches;
pub(in crate::chunk) mod commands;
pub(crate) mod layouts;
pub(in crate::chunk) mod liquid;
pub(in crate::chunk) mod model;
pub(crate) mod opaque;
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
pub(crate) mod replay;
pub(in crate::chunk) mod solid;
pub(in crate::chunk) mod units;

use crate::chunk::*;

pub(in crate::chunk) fn install_chunk_commands(render_app: &mut SubApp) {
    opaque::install_opaque_commands(render_app);
    model::install_model_commands(render_app);
    liquid::install_liquid_commands(render_app);
    crate::chunk::gpu_cull::install_commands(render_app);
    units::install(render_app);
}
