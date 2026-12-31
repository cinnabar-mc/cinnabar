//! Which carriers a prepare run rebuilds. A carrier's fingerprint hashes the compiler source, the
//! tracked inputs it declares in the carrier table and the fingerprints of carriers it reads; the
//! stamp beside the carriers records what each was built from.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    error::Error,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use assets::{
    VanillaSource,
    carriers::{
        self, CARRIERS, Carrier, FONT_MANIFEST, Input, Recipe, STAMP_FILE, Sources,
        VANILLA_MANIFEST,
    },
    java_font,
    vanilla_pack::PackPaths,
};
use pack_font_compiler::JavaFont;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const SCHEMA: u32 = 2;

/// Where one run reads its inputs and writes its carriers.
pub(super) struct Context {
    pub sources: Sources,
    pub workspace: PathBuf,
    pub pack: PackPaths,
    pub out: PathBuf,
    pub clouds_override: Option<PathBuf>,
    pub music_pack: Option<PathBuf>,
}

impl Context {
    pub(super) fn new(
        sources: Sources,
        workspace: PathBuf,
        out: PathBuf,
        clouds_override: Option<PathBuf>,
        music_pack: Option<PathBuf>,
    ) -> Result<Self, Box<dyn Error>> {
        let source = VanillaSource::read(&sources.resolve(VANILLA_MANIFEST))?;
        let pack = source.local_paths(&workspace)?;
        // Local music is optional: an unreadable pack falls back to the sample pack alone.
        let music_pack =
            music_pack.filter(|music_pack| assets::vanilla_music::is_readable_pack(music_pack));
        Ok(Self {
            sources,
            workspace,
            pack,
            out,
            clouds_override,
            music_pack,
        })
    }

    pub(super) fn resource_pack(&self) -> PathBuf {
        self.pack.cache.join("resource_pack")
    }

    /// Includes either item or entity definitions so equipment pins the same entity carrier.
    pub(super) fn behavior_pack(&self) -> Option<PathBuf> {
        let dir = self.pack.cache.join("behavior_pack");
        (dir.join("items").is_dir() || dir.join("entities").is_dir()).then_some(dir)
    }

    /// Includes behavior entity definitions independently from equipment item definitions.
    pub(super) fn seat_behavior_pack(&self) -> Option<PathBuf> {
        let directory = self.pack.cache.join("behavior_pack");
        directory.join("entities").is_dir().then_some(directory)
    }

    /// The source manifest `carrier` declares.
    pub(super) fn manifest(&self, carrier: &Carrier) -> PathBuf {
        let path = carrier
            .inputs
            .iter()
            .find_map(|input| match input {
                Input::Manifest(path) => Some(*path),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{} declares no source manifest", carrier.name));
        self.sources.resolve(path)
    }

    /// The other tracked files `carrier` declares, in table order.
    pub(super) fn files(&self, carrier: &Carrier) -> Vec<PathBuf> {
        carrier
            .inputs
            .iter()
            .filter_map(|input| match input {
                Input::File(path) => Some(self.sources.resolve(path)),
                _ => None,
            })
            .collect()
    }

    /// The font file a font manifest names.
    pub(super) fn font_file(&self, manifest: &str) -> Result<PathBuf, Box<dyn Error>> {
        Ok(self.sources.resolve(&font_input(&self.sources, manifest)?))
    }
}

/// The checkout-relative font file a font manifest names.
fn font_input(sources: &Sources, manifest: &str) -> Result<String, Box<dyn Error>> {
    let path = sources.resolve(manifest);
    let value: serde_json::Value = serde_json::from_slice(&read(&path)?)?;
    let name = value["font_file"]
        .as_str()
        .ok_or_else(|| format!("{} names no font_file", path.display()))?;
    Ok(format!("assets/fonts/{name}"))
}

/// Every checkout-relative file a kit-mode run reads, sorted; installers ship exactly these,
/// at the same paths below the kit.
pub(crate) fn kit_files(sources: &Sources) -> Result<Vec<String>, Box<dyn Error>> {
    // Every run pins the pack through the vanilla manifest; the setup window reads the UI font's.
    let mut files = BTreeSet::from([VANILLA_MANIFEST.to_owned(), FONT_MANIFEST.to_owned()]);
    for carrier in CARRIERS {
        for input in carrier.inputs {
            match input {
                Input::Manifest(path) | Input::File(path) => {
                    files.insert((*path).to_owned());
                }
                Input::FontFile(manifest) => {
                    files.insert(font_input(sources, manifest)?);
                }
                Input::JavaFont => {
                    files.insert(java_font::MANIFEST.to_owned());
                }
                Input::Pack | Input::BehaviorPack | Input::MusicPack => {}
            }
            // OreUI artwork resolves beside its manifest.
            if let (Recipe::OreUiIcons, Input::Manifest(path)) = (carrier.recipe, input) {
                let dir = path.rsplit_once('/').map_or(0, |(dir, _)| dir.len() + 1);
                for frame in pack_compiler::oreui_icon_sources(&sources.resolve(path))? {
                    files.insert(format!("{}{frame}", &path[..dir]));
                }
            }
        }
    }
    Ok(files.into_iter().collect())
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(super) struct Stamp {
    schema: u32,
    pub carriers: BTreeMap<String, Entry>,
    /// Input digests keyed by kit- or checkout-relative path, reused while a file's size and
    /// mtime are unchanged.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, FileDigest>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct FileDigest {
    size: u64,
    modified_ns: u64,
    sha256: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct Entry {
    pub fingerprint: String,
    /// An optional carrier whose build failed; retried once its fingerprint changes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    /// A usable outline carrier that can be upgraded when the verified cache appears.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub java_font_missing: bool,
}

/// The stamp in `dir`; empty when absent, unreadable or from another schema.
pub(super) fn read_stamp(dir: &Path) -> Stamp {
    fs::read(dir.join(STAMP_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Stamp>(&bytes).ok())
        .filter(|stamp| stamp.schema == SCHEMA)
        .unwrap_or_default()
}

pub(super) fn write_stamp(dir: &Path, stamp: &Stamp) -> Result<(), Box<dyn Error>> {
    let stamp = Stamp {
        schema: SCHEMA,
        carriers: stamp.carriers.clone(),
        inputs: stamp.inputs.clone(),
    };
    assets::write_blob_atomic(&dir.join(STAMP_FILE), &serde_json::to_vec_pretty(&stamp)?)?;
    Ok(())
}

pub(super) struct Plan {
    /// Absent when no selected face needs the cache, including a current overlaid Sans.
    pub java_font: Option<Result<JavaFont, String>>,
    /// Every carrier this run covers, in table order.
    pub selected: Vec<&'static Carrier>,
    pub stale: Vec<&'static Carrier>,
    pub fingerprints: HashMap<&'static str, String>,
    /// Digests of every input this plan read, for the next run's stamp.
    pub inputs: BTreeMap<String, FileDigest>,
}

impl Plan {
    /// The carriers to rebuild, by name.
    pub(super) fn stale_names(&self) -> Vec<String> {
        self.stale
            .iter()
            .map(|carrier| carrier.name.to_owned())
            .collect()
    }

    pub(super) fn needs_java_font(&self) -> bool {
        self.java_font.as_ref().is_some_and(Result::is_err)
    }

    pub(super) fn needs_pack(&self) -> bool {
        self.stale
            .iter()
            .any(|carrier| carrier.inputs.contains(&Input::Pack))
    }
}

/// Plans the carriers `only` names; empty means every carrier.
pub(super) fn plan(
    context: &Context,
    compiler: &str,
    only: &[String],
    stamp: &Stamp,
) -> Result<Plan, Box<dyn Error>> {
    plan_with_cache(context, compiler, only, stamp, || {
        Ok(java_font::Source::read(&context.sources, &context.workspace)?.cached()?)
    })
}

/// Reads the transient cache only for a rebuild or a possible upgrade of an OFL carrier.
pub(super) fn plan_with_cache(
    context: &Context,
    compiler: &str,
    only: &[String],
    stamp: &Stamp,
    cache: impl Fn() -> Result<java_font::Files, Box<dyn Error>>,
) -> Result<Plan, Box<dyn Error>> {
    let selected = select(only)?;
    let mut fingerprints = HashMap::new();
    let (Sources::Checkout(root) | Sources::Kit(root)) = &context.sources;
    let digests = Digests {
        root,
        previous: &stamp.inputs,
        current: RefCell::default(),
    };
    for carrier in &selected {
        let print = fingerprint(carrier, context, compiler, &digests, &fingerprints)?;
        fingerprints.insert(carrier.name, print);
    }
    let mut java_font = None;
    let mut stale = Vec::new();
    for &carrier in &selected {
        let entry = stamp.carriers.get(carrier.name);
        let rebuild = entry.is_none_or(|entry| {
            entry.fingerprint != fingerprints[carrier.name]
                || ((carrier.required || !entry.failed)
                    && !carrier.outputs(&context.out).all(|path| path.exists()))
        });
        if carrier.inputs.contains(&Input::JavaFont)
            && (rebuild || entry.is_some_and(|entry| entry.java_font_missing))
        {
            let face = carrier.font_face.expect("Java input needs a font face");
            let overlay = cache()
                .map_err(|error| error.to_string())
                .and_then(|files| JavaFont::parse(files, face).map_err(|error| error.to_string()));
            if rebuild || overlay.is_ok() {
                stale.push(carrier);
            }
            java_font = Some(overlay);
        } else if rebuild {
            stale.push(carrier);
        }
    }
    Ok(Plan {
        java_font,
        selected,
        stale,
        fingerprints,
        inputs: digests.current.into_inner(),
    })
}

/// The named carriers plus everything they read, in table order; no names selects them all.
fn select(only: &[String]) -> Result<Vec<&'static Carrier>, Box<dyn Error>> {
    let mut wanted: Vec<&'static str> = Vec::new();
    if only.is_empty() {
        wanted.extend(CARRIERS.iter().map(|carrier| carrier.name));
    }
    for name in only {
        let carrier = carriers::by_name(name).ok_or_else(|| {
            let names: Vec<_> = CARRIERS.iter().map(|carrier| carrier.name).collect();
            format!(
                "unknown carrier '{name}'; expected one of {}",
                names.join(", ")
            )
        })?;
        wanted.push(carrier.name);
    }
    // Reads point at earlier entries, so one reverse pass closes over them.
    for carrier in CARRIERS.iter().rev() {
        if wanted.contains(&carrier.name) {
            wanted.extend(carrier.reads);
        }
    }
    Ok(CARRIERS
        .iter()
        .filter(|carrier| wanted.contains(&carrier.name))
        .collect())
}

fn fingerprint(
    carrier: &Carrier,
    context: &Context,
    compiler: &str,
    digests: &Digests,
    earlier: &HashMap<&'static str, String>,
) -> Result<String, Box<dyn Error>> {
    let mut hasher = Sha256::new();
    let mut field = |bytes: &[u8]| {
        hasher.update(bytes);
        hasher.update([0]);
    };
    field(compiler.as_bytes());
    field(carrier.name.as_bytes());
    for name in carrier.outputs(Path::new("")) {
        field(name.to_string_lossy().as_bytes());
    }
    for input in carrier.inputs {
        match input {
            // The pin identifies both packs; the extracted cache is transient and may be gone.
            Input::Pack | Input::BehaviorPack => {
                let manifest = read(&context.sources.resolve(VANILLA_MANIFEST))?;
                field(if *input == Input::Pack {
                    b"resource-pack"
                } else {
                    b"behavior-pack"
                });
                field(&assets::canonical_source_manifest_sha256(&manifest));
            }
            Input::MusicPack => {
                field(b"music-pack");
                match &context.music_pack {
                    Some(pack) => match assets::vanilla_music::sound_files(pack) {
                        Ok(files) => {
                            field(files.len().to_string().as_bytes());
                            for file in files {
                                field(file.stem.as_bytes());
                                match digests.sha256(&file.path) {
                                    Ok(hash) => field(hash.as_bytes()),
                                    Err(_) => field(b"unreadable"),
                                }
                            }
                        }
                        Err(_) => field(b"unreadable"),
                    },
                    None => field(b"none"),
                }
            }
            Input::Manifest(path) | Input::File(path) => {
                field(path.as_bytes());
                field(digests.sha256(&context.sources.resolve(path))?.as_bytes());
            }
            Input::JavaFont => {
                // The transient inputs may disappear after a successful compilation.
                field(java_font::MANIFEST.as_bytes());
                field(&Sha256::digest(
                    fs::read(context.sources.resolve(java_font::MANIFEST)).unwrap_or_default(),
                ));
            }
            Input::FontFile(manifest) => {
                field(digests.sha256(&context.font_file(manifest)?)?.as_bytes());
            }
        }
    }
    if carrier.recipe == Recipe::Atmosphere
        && let Some(clouds) = &context.clouds_override
    {
        field(b"clouds-override");
        field(digests.sha256(clouds)?.as_bytes());
    }
    for read in carrier.reads {
        let dependency = earlier
            .get(read)
            .ok_or_else(|| format!("{} reads a carrier outside this run", carrier.name))?;
        field(dependency.as_bytes());
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// File digests that skip rehashing a file whose size and mtime match the stamp.
struct Digests<'a> {
    /// Keys are relative to it, so a kit that moves after a run keeps its digests.
    root: &'a Path,
    previous: &'a BTreeMap<String, FileDigest>,
    current: RefCell<BTreeMap<String, FileDigest>>,
}

impl Digests<'_> {
    fn sha256(&self, path: &Path) -> Result<String, Box<dyn Error>> {
        let key = path
            .strip_prefix(self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned();
        if let Some(known) = self.current.borrow().get(&key) {
            return Ok(known.sha256.clone());
        }
        let metadata =
            fs::metadata(path).map_err(|error| format!("read {}: {error}", path.display()))?;
        let modified_ns = metadata
            .modified()
            .ok()
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| u64::try_from(since.as_nanos()).unwrap_or(0));
        let sha256 = match self.previous.get(&key).filter(|previous| {
            modified_ns != 0
                && (previous.size, previous.modified_ns) == (metadata.len(), modified_ns)
        }) {
            Some(previous) => previous.sha256.clone(),
            None => format!("{:x}", Sha256::digest(read(path)?)),
        };
        self.current.borrow_mut().insert(
            key,
            FileDigest {
                size: metadata.len(),
                modified_ns,
                sha256: sha256.clone(),
            },
        );
        Ok(sha256)
    }
}

fn read(path: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    fs::read(path).map_err(|error| format!("read {}: {error}", path.display()).into())
}
