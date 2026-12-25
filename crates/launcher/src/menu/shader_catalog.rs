macro_rules! catalog_choices {
    ($(#[$enum_meta:meta])* $name:ident { $($(#[$variant_meta:meta])* $variant:ident),+ $(,)? }) => {
        $(#[$enum_meta])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $name {
            $($(#[$variant_meta])* $variant),+
        }

        impl $name {
            pub const ALL: [Self; [$(stringify!($variant)),+].len()] = [$(Self::$variant),+];
        }
    };
}

catalog_choices! {
    #[derive(Default)]
    Category {
        #[default]
        All,
        Mobile,
        Lightweight,
        Cinematic,
        Realistic,
        Pvp,
    }
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Mobile => "Phone-focused",
            Self::Lightweight => "Low-end",
            Self::Cinematic => "Cinematic",
            Self::Realistic => "Realistic",
            Self::Pvp => "PvP",
        }
    }
}

catalog_choices! {
    PackId {
        Makeup,
        Mobileshader,
        Unbound,
        B3Pvp,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Release {
    pub version: &'static str,
    pub license: &'static str,
    pub version_id: &'static str,
    /// The creator's file name, which may leave out the release version.
    pub published_filename: &'static str,
    /// The versioned name this exact release takes in the pack library.
    pub filename: &'static str,
    pub size: usize,
    pub sha512: &'static str,
}

pub struct Pack {
    pub name: &'static str,
    pub creator: &'static str,
    pub summary: &'static str,
    pub categories: &'static [Category],
    pub project: &'static str,
    pub project_id: &'static str,
    pub release: Option<Release>,
}

impl Pack {
    /// Opens the creator's own project listing or its gallery.
    pub fn page(&self, gallery: bool) -> String {
        let suffix = if gallery { "/gallery" } else { "" };
        format!("https://modrinth.com/shader/{}{suffix}", self.project)
    }

    /// Destination for the catalog's pinned, creator-hosted archive.
    pub fn archive_url(&self, release: Release) -> String {
        format!(
            "https://cdn.modrinth.com/data/{}/versions/{}/{}",
            self.project_id, release.version_id, release.published_filename
        )
    }
}

impl PackId {
    pub fn pack(self) -> Pack {
        match self {
            Self::Makeup => Pack {
                name: "MakeUp – Ultra Fast",
                creator: "XavierFST",
                summary: "Optional shadows, clouds and water reflections. Includes presets for slower PCs.",
                categories: &[Category::Lightweight],
                project: "makeup-ultra-fast-shaders",
                project_id: "izsIPI7a",
                release: Some(Release {
                    version: "9.6b",
                    license: "LGPL-3.0-or-later",
                    version_id: "lmC9ppNR",
                    published_filename: "MakeUp-UltraFast-9.6b.zip",
                    filename: "MakeUp-UltraFast-9.6b.zip",
                    size: 406_863,
                    sha512: "a44b5d1fc74d62aae61b91c76ee84d2213547586b79119ab84926b78e30cafd01ed7ded3451f478fd1634f2e7026e839b828a4eb197ccf4408f599d23dc2dce4",
                }),
            },
            Self::Mobileshader => Pack {
                name: "Mobileshader",
                creator: "Arikko",
                summary: "Familiar lighting and adjustable water reflections. Designed for phones by its creator.",
                categories: &[Category::Mobile, Category::Lightweight],
                project: "mobileshader",
                project_id: "sCiq6Zj1",
                release: Some(Release {
                    version: "1.0.31",
                    license: "MIT",
                    version_id: "Acd6f517",
                    published_filename: "LuminaMobile_v1.0.31.zip",
                    filename: "Mobileshader-1.0.31.zip",
                    size: 94_916,
                    sha512: "f02a6048e99d5a224aaa20abc784439860c4c0fb17fee5e1f23afc569e16d82fba9bc22e35cfafeb7efd9c5e9fc15a0ca601434b59b97980d7659f5531472c4d",
                }),
            },
            Self::Unbound => Pack {
                name: "Complementary Unbound",
                creator: "EminGT",
                summary: "Realistic water, clouds and atmospheric lighting for scenic builds.",
                categories: &[Category::Cinematic, Category::Realistic],
                project: "complementary-unbound",
                project_id: "R6NEzAwj",
                release: None,
            },
            Self::B3Pvp => Pack {
                name: "B3-PvP",
                creator: "Lalaggi",
                summary: "A simple shader designed for PvP.",
                categories: &[Category::Lightweight, Category::Pvp],
                project: "b3-pvp",
                project_id: "O5m5hPLR",
                release: Some(Release {
                    version: "1.1.0",
                    license: "GPL-3.0-or-later",
                    version_id: "kzIhDPGE",
                    published_filename: "B3-PvP.zip",
                    filename: "B3-PvP-1.1.0.zip",
                    size: 94_270,
                    sha512: "97b7ddbe4701ba8b104ac75c528af40e9a131e7e56877e9cd7260799ef3f56764178644337c5e9ec29952e533197b56b7488da48cc0b79f01ed12d02525a0b55",
                }),
            },
        }
    }

    pub fn matches(self, category: Category) -> bool {
        category == Category::All || self.pack().categories.contains(&category)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Device {
    #[default]
    Unknown,
    MeetsMinimum,
    Blocked,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Page {
    #[default]
    Library,
    Discover(Category),
    Detail(Category, PackId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Library,
    Discover(Category),
    Detail(Category, PackId),
    Creator(PackId, bool),
    Install(PackId),
    Compare(u16, u64),
    ShowShader(bool),
    EndCompare,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PreviewLoad {
    #[default]
    Loading,
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Preview {
    pub index: u16,
    pub revision: u64,
    pub after: bool,
    pub load: PreviewLoad,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct View {
    pub page: Page,
    pub device: Device,
    pub installing: Option<PackId>,
    /// For each [`PackId`], the library entry whose bytes are its release; a file that only
    /// shares the name is not one.
    pub installed: [Option<u16>; PackId::ALL.len()],
    pub preview: Option<Preview>,
}
