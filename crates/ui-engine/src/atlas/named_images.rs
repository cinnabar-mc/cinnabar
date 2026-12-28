//! Artwork selected by pack ID rather than by resource-stack precedence.

use super::{IMAGE_EXTENSIONS, PackTextures, ServerAtlas, ServerTexture};

impl ServerAtlas {
    /// Requests relative files from specific admitted packs, keeping results in control order.
    /// Missing files and pending decodes leave their own positions empty.
    pub fn require_pack_images<'a>(
        &mut self,
        images: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Vec<Option<ServerTexture>> {
        let keys: Vec<_> = images
            .map(|(id, path)| self.pack.as_mut()?.named_image(id, path))
            .collect();
        if !keys.is_empty() {
            self.require_current(keys.iter().filter_map(Option::as_deref));
        }
        keys.iter()
            .map(|key| self.pack_image_placement(key.as_deref()?))
            .collect()
    }

    /// Large images that fit a single native tile use its original pixels. Multi-tile
    /// images use the same fitted fallback as other single-sprite consumers.
    fn pack_image_placement(&self, key: &str) -> Option<ServerTexture> {
        if let Some((offset, rect)) = self.native_sprite(key) {
            let first = render_model::UI_NATIVE_SHEET_PAGE_OFFSET - crate::pages::SERVER_UI_PAGE;
            return Some(ServerTexture {
                page: u16::try_from(first + offset).ok()?,
                rect: rect.map(|value| value as u16),
            });
        }
        self.placement(key)
    }
}

impl PackTextures {
    /// Index only a requested file that exists. A NUL cannot occur in an archive path, so
    /// the same name in two layers has distinct residency and worker results.
    fn named_image(&mut self, id: &str, path: &str) -> Option<String> {
        let stem = IMAGE_EXTENSIONS
            .iter()
            .find_map(|ext| path.strip_suffix(ext))?;
        if !self
            .images
            .contains_key(super::gui_sheet::canonical_key(stem))
        {
            return None;
        }
        let (layer, _) = self
            .view
            .stack()
            .packs()
            .iter()
            .enumerate()
            .rev()
            .find(|(_, pack)| {
                pack.pack_id()
                    .as_hyphenated()
                    .encode_lower(&mut [0; 36])
                    .eq_ignore_ascii_case(id)
                    && pack.contains(path)
            })?;
        let key = format!("\0{layer}/{path}");
        self.images
            .entry(key.clone())
            .or_insert_with(|| path.to_owned());
        Some(key)
    }
}
