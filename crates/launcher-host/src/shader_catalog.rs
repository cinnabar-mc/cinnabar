use std::{path::Path, time::Duration};

use launcher::menu::shader_catalog::PackId;
use sha2::{Digest, Sha512};

use crate::remote_images::{self, Surface};

/// Stages an exact creator-hosted release under its published filename.
pub fn download_pack(id: PackId, staging: &Path, import_limit: usize) -> anyhow::Result<()> {
    let pack = id.pack();
    let release = pack
        .release
        .ok_or_else(|| anyhow::anyhow!("No direct download"))?;
    anyhow::ensure!(
        release.size <= import_limit,
        "Archive exceeds the import limit"
    );
    let surface = Surface {
        max_bytes: release.size,
        max_files: 0,
        max_dir_bytes: 0,
        max_url_bytes: 0,
        max_redirects: 0,
        timeout: Duration::from_secs(30),
        user_agent: Some(launcher::PRODUCT_USER_AGENT),
        extension: None,
        https_only: true,
        public_hosts: true,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let bytes = runtime.block_on(async {
        let client = remote_images::client(&surface)
            .ok_or_else(|| anyhow::anyhow!("Could not start the download"))?;
        remote_images::download(&client, &surface, &pack.archive_url(release), true)
            .await
            .map_err(anyhow::Error::from)
    })?;
    anyhow::ensure!(
        bytes.len() == release.size && format!("{:x}", Sha512::digest(&bytes)) == release.sha512,
        "Archive did not match the published release"
    );
    Ok(std::fs::write(staging.join(release.filename), bytes)?)
}
