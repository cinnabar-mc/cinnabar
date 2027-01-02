//! A player mod package: a directory with `mod.toml`, the component, its JSON-UI templates and
//! textures. Every file is read bounded and checked against the manifest's SHA-256 before
//! anything compiles. A single-file mod embeds the same files in its component instead of keeping
//! them beside it, and they pass the same checks.

use crate::{MAX_COMPONENT_BYTES, component_assets::ComponentAssets, local_files::Directory};
use anyhow::{Context, Result, ensure};
use experience_sdk::mod_manifest::{COMPONENT, ModManifest};
use server_experience::{
    policy::{MAX_TEMPLATE_BYTES, MAX_TEMPLATES, MAX_TEXTURE_BYTES, MAX_TEXTURES},
    screen,
};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use wasm_encoder::Encode;

mod observation;
pub use observation::Observation;

/// The manifest file at a package's root.
pub const MANIFEST: &str = "mod.toml";
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
/// Total source bytes retained while admitting one local package.
pub const MAX_PACKAGE_BYTES: usize = 16 * 1024 * 1024;

/// A verified package, ready to instantiate.
#[derive(Clone)]
pub struct Package {
    pub manifest: ModManifest,
    pub component: Vec<u8>,
    /// The templates and textures, as a client part's modal holds them.
    pub files: Arc<screen::Files>,
    /// The SHA-256 of the manifest and every file, which reload compares.
    pub digest: [u8; 32],
}

impl Package {
    /// Reads and verifies the package at `dir`.
    pub fn read(dir: &Path) -> Result<Self> {
        let root = Directory::open(dir).context("open mod package directory")?;
        Self::read_files(|path, limit| root.read(path, limit))
    }

    /// Verifies the package a [`mod_api::PACKAGE_SECTION`] embeds. `component` is the file
    /// without its asset sections: the exact `mod.wasm` the manifest hashes.
    pub(crate) fn read_embedded(section: &[u8], component: &[u8]) -> Result<Self> {
        let files = embedded_files(section)?;
        let package = Self::read_files(|path, limit| {
            let bytes = match path.to_str() {
                Some(COMPONENT) => component,
                Some(path) => files.get(path).copied().ok_or(io::ErrorKind::NotFound)?,
                None => return Err(io::ErrorKind::InvalidInput.into()),
            };
            if bytes.len() > limit {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(bytes.to_vec())
        })?;
        for path in files.keys().filter(|path| **path != MANIFEST) {
            ensure!(
                *path != COMPONENT && package.manifest.hash(path).is_some(),
                "embedded {path} is not a file {MANIFEST} declares"
            );
        }
        Ok(package)
    }

    /// Verifies the package at `dir` and returns it as one component file, which loads and
    /// imports like any other component.
    pub fn to_single_file(dir: &Path) -> Result<Vec<u8>> {
        let package = Self::read(dir)?;
        ensure!(
            package.component.starts_with(b"\0asm"),
            "{COMPONENT} is not a binary component"
        );
        let manifest = Directory::open(dir)
            .context("open mod package directory")?
            .read(Path::new(MANIFEST), MAX_MANIFEST_BYTES)?;
        // A manifest may list a texture twice; the section holds each file once.
        let templates = package.files.templates.iter();
        let textures = package.files.textures.iter();
        let files: BTreeMap<_, _> = templates
            .chain(textures.map(|(path, bytes)| (path, bytes)))
            .collect();
        let mut data = Vec::new();
        MANIFEST.encode(&mut data);
        manifest.as_slice().encode(&mut data);
        for (path, bytes) in files {
            path.as_str().encode(&mut data);
            bytes.as_slice().encode(&mut data);
        }
        let mut component = package.component;
        component.push(0);
        wasm_encoder::CustomSection {
            name: Cow::Borrowed(mod_api::PACKAGE_SECTION),
            data: Cow::Owned(data),
        }
        .encode(&mut component);
        ComponentAssets::read(&component).context("the packed component does not load")?;
        Ok(component)
    }

    /// Verifies one package from bounded reads of one directory or embedded section.
    fn read_files(mut read_file: impl FnMut(&Path, usize) -> io::Result<Vec<u8>>) -> Result<Self> {
        let text = read_file(Path::new(MANIFEST), MAX_MANIFEST_BYTES)?;
        let manifest = parse_manifest(&text)?;
        ensure!(
            manifest.templates.len() <= MAX_TEMPLATES,
            "too many templates"
        );
        ensure!(manifest.textures.len() <= MAX_TEXTURES, "too many textures");
        let mut digest = Sha256::new();
        digest.update(&text);
        let mut remaining = MAX_PACKAGE_BYTES - text.len();
        let mut read = |path: &str, limit: usize| -> Result<Vec<u8>> {
            let bytes = read_file(Path::new(path), limit.min(remaining))
                .with_context(|| format!("read {path} within package byte limit"))?;
            remaining -= bytes.len();
            let hash = Sha256::digest(&bytes);
            ensure!(
                manifest.hash(path) == Some(hex(&hash).as_str()),
                "{path} does not match its hash in {MANIFEST}"
            );
            digest.update(hash);
            Ok(bytes)
        };
        let component = read(COMPONENT, MAX_COMPONENT_BYTES)?;
        ComponentAssets::read_package(&component)?;
        let namespace = manifest.namespace();
        let mut files = screen::Files {
            namespace: namespace.clone(),
            ..screen::Files::default()
        };
        for path in &manifest.templates {
            let bytes = read(path, MAX_TEMPLATE_BYTES)?;
            screen::validate_template(&bytes, &namespace).with_context(|| path.clone())?;
            files.templates.insert(path.clone(), bytes);
        }
        for path in &manifest.textures {
            files
                .textures
                .push((path.clone(), read(path, MAX_TEXTURE_BYTES)?));
        }
        Ok(Self {
            manifest,
            component,
            files: Arc::new(files),
            digest: digest.finalize().into(),
        })
    }
}

fn parse_manifest(text: &[u8]) -> Result<ModManifest> {
    let text = std::str::from_utf8(text).context("mod.toml is not UTF-8")?;
    ModManifest::parse(text).map_err(|error| anyhow::anyhow!("{MANIFEST}: {error}"))
}

/// The manifest a [`mod_api::PACKAGE_SECTION`] embeds, without checking the files it declares.
pub(crate) fn embedded_manifest(section: &[u8]) -> Result<ModManifest> {
    let files = embedded_files(section)?;
    let text = files
        .get(MANIFEST)
        .with_context(|| format!("embedded package has no {MANIFEST}"))?;
    ensure!(
        text.len() <= MAX_MANIFEST_BYTES,
        "{MANIFEST} exceeds byte limit"
    );
    parse_manifest(text)
}

/// Splits a [`mod_api::PACKAGE_SECTION`] into its files by path.
fn embedded_files(section: &[u8]) -> Result<BTreeMap<&str, &[u8]>> {
    let mut reader = wasmparser::BinaryReader::new(section, 0);
    let mut files = BTreeMap::new();
    while !reader.eof() {
        ensure!(
            files.len() <= MAX_TEMPLATES + MAX_TEXTURES,
            "too many embedded package files"
        );
        let path = reader.read_string()?;
        let size = reader.read_var_u32()?;
        let bytes = reader.read_bytes(size as usize)?;
        ensure!(
            files.insert(path, bytes).is_none(),
            "embedded {path} is repeated"
        );
    }
    Ok(files)
}

/// A manifest path under the package directory; the manifest already refused `..` and
/// absolute paths.
#[cfg(test)]
fn package_path(dir: &Path, path: &str) -> PathBuf {
    path.split('/')
        .fold(dir.to_owned(), |out, part| out.join(part))
}

/// The path whose extension becomes `settings.json` for the package at `dir`, so its settings
/// live beside the directory as `<directory name>.settings.json`.
pub(crate) fn settings_anchor(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_owned();
    name.push(".package");
    dir.with_file_name(name)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests;
