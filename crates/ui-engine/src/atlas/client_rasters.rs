//! Prepared screen artwork shares the bounded atlas without PNG encode/decode work.

use super::*;

/// Surface portraits have lower eviction priority than recently drawn native artwork.
pub const SURFACE_HEADS: &str = "client-raster:surface-head/";

/// Reserved texture for the host local player portrait, including its hat layer; it is its own namespace.
pub const LOCAL_PLAYER_HEAD: &str = "client-raster:local-player-head";

impl ServerAtlas {
    /// Replaces the faces surfaces may draw; a paint makes the ones it draws resident. Images no
    /// page can hold, or a batch past the shared budget, leave no earlier face behind.
    pub fn set_surface_heads(&mut self, images: &BTreeMap<String, UiTexturePage>) {
        let usable = |(key, image): &(&String, &UiTexturePage)| {
            key.starts_with(SURFACE_HEADS) && fits_page(image)
        };
        let filtered;
        let images = if images.iter().all(|entry| usable(&entry)) {
            images
        } else {
            filtered = images
                .iter()
                .filter(usable)
                .map(|(key, image)| (key.clone(), image.clone()))
                .collect();
            &filtered
        };
        if self.admits_client_rasters(
            SURFACE_HEADS,
            images.len(),
            images.values().map(|p| p.pixels().len()).sum(),
        ) {
            self.set_client_rasters(SURFACE_HEADS, images);
        } else {
            self.set_client_rasters(SURFACE_HEADS, &BTreeMap::new());
        }
    }

    /// Updates the single host-owned local head without replacing other painters' rasters.
    pub fn set_local_player_head(&mut self, image: Option<&UiTexturePage>) {
        let previous = self.client_rasters.get(LOCAL_PLAYER_HEAD);
        if previous.map(|p| (p.identity(), p.dimensions()))
            == image.map(|p| (p.identity(), p.dimensions()))
        {
            return;
        }
        let images = image
            .map(|image| BTreeMap::from([(LOCAL_PLAYER_HEAD.to_owned(), image.clone())]))
            .unwrap_or_default();
        self.set_client_rasters(LOCAL_PLAYER_HEAD, &images);
    }

    /// Whether a namespace's images fit the tile and byte budget every painter shares.
    fn admits_client_rasters(&self, namespace: &str, count: usize, bytes: usize) -> bool {
        let (other_count, other_bytes) = self
            .client_rasters
            .iter()
            .filter(|(key, _)| !key.starts_with(namespace))
            .fold((0, 0), |(count, bytes), (_, image)| {
                (count + 1, bytes + image.pixels().len())
            });
        namespace.starts_with("client-raster:")
            && count <= MAX_EXTRA.saturating_sub(other_count)
            && bytes <= MAX_DECODED_BYTES.saturating_sub(other_bytes)
    }

    /// Replaces one namespace of client rasters while preserving other painters' artwork. Keys use the reserved `client-raster:` prefix;
    /// images must fit an atlas page and the shared decoded-image budget. Unchanged
    /// content does no work; changed residents keep their slot when dimensions match.
    /// Returns whether the batch was admitted; a rejected batch leaves the namespace as it was.
    pub fn set_client_rasters(
        &mut self,
        namespace: &str,
        images: &BTreeMap<String, UiTexturePage>,
    ) -> bool {
        if images.keys().any(|key| !key.starts_with(namespace))
            || !self.admits_client_rasters(
                namespace,
                images.len(),
                images.values().map(|p| p.pixels().len()).sum(),
            )
            || images
                .iter()
                .any(|(key, image)| !key.starts_with("client-raster:") || !fits_page(image))
        {
            return false;
        }
        let same = |a: &UiTexturePage, b: &UiTexturePage| {
            a.identity() == b.identity() && a.dimensions() == b.dimensions()
        };
        if self
            .client_rasters
            .keys()
            .filter(|key| key.starts_with(namespace))
            .count()
            == images.len()
            && images.iter().all(|(key, image)| {
                self.client_rasters
                    .get(key)
                    .is_some_and(|old| same(old, image))
            })
        {
            return true;
        }
        self.revision.bump();
        self.client_rasters_revision = self.client_rasters_revision.wrapping_add(1);
        // A binding names each surface portrait only while it is installed, so one arriving or
        // leaving lays out again just the controls that draw it.
        let arrivals_change_layout = namespace != SURFACE_HEADS;
        let metadata_changed = arrivals_change_layout
            && self
                .client_rasters
                .iter()
                .filter(|(key, _)| key.starts_with(namespace))
                .count()
                != images.len()
            || images.iter().any(|(key, image)| {
                self.client_rasters
                    .get(key)
                    .map_or(arrivals_change_layout, |old| {
                        old.dimensions() != image.dimensions()
                    })
            });
        let mut changed = Vec::new();
        for (key, old) in self
            .client_rasters
            .iter()
            .filter(|(key, _)| key.starts_with(namespace))
        {
            if images.get(key).is_some_and(|image| same(old, image)) {
                continue;
            }
            let Some(slot) = self.residency.resident.get(key).copied() else {
                continue;
            };
            if let Some(image) = images
                .get(key)
                .filter(|image| image.dimensions() == old.dimensions())
            {
                let page = &mut self.residency.pages[usize::from(slot.page)];
                let [x, y, width, height] = slot.rect.map(u32::from);
                page.canvas.blit([x, y], [width, height], image.pixels());
                changed.push(usize::from(slot.page));
            } else {
                self.residency.resident.remove(key);
                if let Some(page) = self.residency.pages.get_mut(usize::from(slot.page))
                    && page.heads
                {
                    page.release(key, slot.rect);
                    changed.push(usize::from(slot.page));
                }
            }
        }
        changed.sort_unstable();
        changed.dedup();
        for index in changed {
            let page = &mut self.residency.pages[index];
            page.image = page.canvas.publish();
            self.residency.images[index] = page.image.clone();
            self.dirty = true;
        }
        self.client_rasters
            .retain(|key, _| !key.starts_with(namespace));
        self.client_rasters.extend(
            images
                .iter()
                .map(|(key, image)| (key.clone(), image.clone())),
        );
        if metadata_changed {
            self.metadata.revision = self.metadata.revision.wrapping_add(1);
            self.metadata.dirty = true;
        }
        true
    }
}

/// Whether `image` is RGBA texels that one atlas page can hold.
fn fits_page(image: &UiTexturePage) -> bool {
    let [width, height] = image.dimensions();
    (1..=PAGE_SIDE).contains(&width)
        && (1..=PAGE_SIDE).contains(&height)
        && image.pixels().len() == width as usize * height as usize * 4
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes one prepared portrait under a reserved key.
    fn images(color: u8) -> BTreeMap<String, UiTexturePage> {
        BTreeMap::from([(
            "client-raster:test".into(),
            UiTexturePage::owned([8; 2], vec![color; 8 * 8 * 4].into()).unwrap(),
        )])
    }

    /// Installs `heads` and requires them as the surface drawing them does.
    fn paint(atlas: &mut ServerAtlas, heads: &BTreeMap<String, UiTexturePage>) {
        atlas.set_surface_heads(heads);
        atlas.require(heads.keys().map(String::as_str));
    }

    /// One-colour surface portraits of `side` texels, named by their index.
    fn faces(indexes: std::ops::Range<usize>, side: u32) -> BTreeMap<String, UiTexturePage> {
        let pixels = vec![200; (side * side * 4) as usize];
        let face = UiTexturePage::owned([side; 2], pixels.into()).unwrap();
        indexes
            .map(|index| (format!("{SURFACE_HEADS}{index}"), face.clone()))
            .collect()
    }

    #[test]
    fn surface_heads_share_no_page_with_other_images_and_leave_no_texels() {
        let mut atlas = ServerAtlas::new(&[], None, 4);
        atlas.set_local_player_head(images(50).values().next());
        atlas.set_client_rasters("client-raster:test", &images(20));
        atlas.require([LOCAL_PLAYER_HEAD]);
        paint(&mut atlas, &faces(0..1, 8));
        atlas.require(["client-raster:test"]);
        let head = atlas.placement(&format!("{SURFACE_HEADS}0")).unwrap();
        for other in [LOCAL_PLAYER_HEAD, "client-raster:test"] {
            assert_ne!(atlas.placement(other).unwrap().page, head.page);
        }
        atlas.take_dirty();
        atlas.set_surface_heads(&BTreeMap::new());
        assert!(atlas.take_dirty());
        assert!(atlas.images()[usize::from(head.page)].is_blank());
        // Departed players' places are used again, so a changing roster needs no more pages.
        for index in 0..64 {
            paint(&mut atlas, &faces(index..index + 1, 200));
            let key = format!("{SURFACE_HEADS}{index}");
            assert!(atlas.placement(&key).is_some());
        }
        assert!(atlas.images().len() <= 3);
    }

    #[test]
    fn surface_heads_give_up_their_pages_when_other_images_need_them() {
        let mut atlas = ServerAtlas::new(&[], None, 2);
        let heads = faces(0..2, 200);
        let roster: BTreeMap<_, _> = faces(0..2, 200)
            .into_values()
            .enumerate()
            .map(|(index, image)| (format!("client-raster:roster/{index}"), image))
            .collect();
        let placed = |atlas: &ServerAtlas, images: &BTreeMap<String, UiTexturePage>| {
            let resident = |key: &&String| atlas.placement(key).is_some();
            images.keys().filter(resident).count()
        };
        let frame = |atlas: &mut ServerAtlas, roster: &BTreeMap<String, UiTexturePage>| {
            atlas.begin_frame();
            paint(atlas, &heads);
            atlas.set_client_rasters("client-raster:roster/", roster);
            atlas.require(roster.keys().map(String::as_str));
            (
                placed(atlas, &heads),
                placed(atlas, roster),
                atlas.completions_waiting(),
            )
        };
        assert_eq!(frame(&mut atlas, &BTreeMap::new()), (2, 0, false));
        assert_eq!(frame(&mut atlas, &roster), (2, 0, true));
        assert_eq!(frame(&mut atlas, &roster), (0, 2, false));
        assert_eq!(frame(&mut atlas, &roster), (0, 2, false));
        assert_eq!(frame(&mut atlas, &BTreeMap::new()), (0, 0, true));
        assert_eq!(frame(&mut atlas, &BTreeMap::new()), (2, 0, false));
    }

    #[test]
    fn yielding_two_portrait_pages_clears_the_page_no_native_image_reuses() {
        let mut atlas = ServerAtlas::new(&[], None, 2);
        atlas.begin_frame();
        paint(&mut atlas, &faces(0..2, PAGE_SIDE));
        assert_eq!(atlas.images().len(), 2);
        atlas.set_local_player_head(images(50).values().next());
        atlas.require([LOCAL_PLAYER_HEAD]);
        assert!(atlas.placement(LOCAL_PLAYER_HEAD).is_none());
        atlas.take_dirty();
        atlas.begin_frame();
        assert!(atlas.take_dirty());
        assert!(atlas.images().iter().all(UiTexturePage::is_blank));
        atlas.require([LOCAL_PLAYER_HEAD]);
        let used = usize::from(atlas.placement(LOCAL_PLAYER_HEAD).unwrap().page);
        atlas.set_surface_heads(&BTreeMap::new());
        assert!(!atlas.images()[used].is_blank());
        assert!(atlas.images()[1 - used].is_blank());
    }

    #[test]
    fn an_unusable_replacement_removes_only_that_surface_head() {
        let mut atlas = ServerAtlas::new(&[], None, 2);
        let mut heads = faces(0..2, 8);
        paint(&mut atlas, &heads);
        let replaced = format!("{SURFACE_HEADS}0");
        heads.extend(faces(0..1, PAGE_SIDE + 1));
        paint(&mut atlas, &heads);
        assert!(atlas.placement(&replaced).is_none());
        assert!(atlas.placement(&format!("{SURFACE_HEADS}1")).is_some());
        heads.extend(faces(0..1, 8));
        paint(&mut atlas, &heads);
        assert!(atlas.placement(&replaced).is_some());
    }

    #[test]
    fn surface_heads_arriving_or_leaving_keep_the_metadata_other_layouts_read() {
        let mut atlas = ServerAtlas::new(&[], None, 2);
        paint(&mut atlas, &faces(0..1, 8));
        let revision = atlas.metadata_revision();
        for indexes in [0..2, 1..2, 0..0] {
            paint(&mut atlas, &faces(indexes, 8));
            assert_eq!(atlas.metadata_revision(), revision);
        }
    }

    #[test]
    fn player_heads_wait_for_an_idle_page_before_replacing_native_art() {
        let mut atlas = ServerAtlas::new(&[], None, 1);
        let full = UiTexturePage::owned(
            [PAGE_SIDE; 2],
            vec![255; (PAGE_SIDE * PAGE_SIDE * 4) as usize].into(),
        )
        .unwrap();
        atlas.begin_frame();
        atlas.set_local_player_head(Some(&full));
        atlas.require([LOCAL_PLAYER_HEAD]);
        let heads = BTreeMap::from([(format!("{SURFACE_HEADS}1"), full)]);
        atlas.begin_frame();
        paint(&mut atlas, &heads);
        assert!(atlas.placement(LOCAL_PLAYER_HEAD).is_some());
        assert!(atlas.placement(&format!("{SURFACE_HEADS}1")).is_none());
        atlas.begin_frame();
        paint(&mut atlas, &heads);
        assert!(atlas.placement(&format!("{SURFACE_HEADS}1")).is_some());
        atlas.take_dirty();
        atlas.begin_frame();
        paint(&mut atlas, &heads);
        assert!(!atlas.take_dirty());
        atlas.set_surface_heads(&BTreeMap::new());
        assert!(atlas.placement(&format!("{SURFACE_HEADS}1")).is_none());
    }

    #[test]
    fn local_player_head_survives_roster_replacement_and_clears_independently() {
        let roster_namespace = "client-raster:test";
        let mut atlas = ServerAtlas::new(&[], None, 1);
        let portrait = images(50).remove("client-raster:test").unwrap();
        atlas.set_local_player_head(Some(&portrait));
        atlas.set_client_rasters(roster_namespace, &images(20));
        atlas.require([LOCAL_PLAYER_HEAD, "client-raster:test"]);
        assert_eq!(
            atlas.client_rasters[LOCAL_PLAYER_HEAD].identity(),
            portrait.identity()
        );
        assert!(atlas.placement(LOCAL_PLAYER_HEAD).is_some());
        assert!(atlas.placement("client-raster:test").is_some());
        let roster = images(20);
        atlas.take_dirty();
        let (_, allocation) = test_alloc::measure(|| {
            atlas.set_local_player_head(Some(&portrait));
            atlas.set_client_rasters(roster_namespace, &roster);
        });
        assert_eq!(allocation.calls, 0);
        assert!(!atlas.take_dirty());
        atlas.set_client_rasters(roster_namespace, &BTreeMap::new());
        assert!(atlas.placement(LOCAL_PLAYER_HEAD).is_some());
        assert!(atlas.placement("client-raster:test").is_none());
        atlas.set_local_player_head(None);
        assert!(atlas.placement(LOCAL_PLAYER_HEAD).is_none());
    }

    #[test]
    fn replacement_updates_pixels_in_place_and_unchanged_content_does_no_upload() {
        let key = "client-raster:test";
        let mut atlas = ServerAtlas::new(&[], None, 1);
        atlas.set_client_rasters("client-raster:", &images(20));
        atlas.require([key]);
        let slot = atlas.placement(key).unwrap();
        atlas.take_dirty();
        let before = atlas.images()[0].identity();
        atlas.set_client_rasters("client-raster:", &images(20));
        assert!(!atlas.take_dirty());
        atlas.set_client_rasters("client-raster:", &images(90));
        assert!(atlas.take_dirty());
        assert_eq!(atlas.placement(key).unwrap().rect, slot.rect);
        assert_ne!(before, atlas.images()[0].identity());
        let offset = (slot.rect[1] as usize * PAGE_SIDE as usize + slot.rect[0] as usize) * 4;
        assert_eq!(&atlas.images()[0].pixels()[offset..offset + 4], &[90; 4]);
        atlas.set_client_rasters("client-raster:", &BTreeMap::new());
        assert!(atlas.placement(key).is_none());
    }

    #[test]
    fn evicting_an_old_slot_preserves_a_resized_raster_on_another_page() {
        let a = "client-raster:a";
        let b = "client-raster:b";
        let raster = |side| {
            UiTexturePage::owned([side; 2], vec![255; (side * side * 4) as usize].into()).unwrap()
        };
        let mut atlas = ServerAtlas::new(&[], None, 2);
        atlas.set_client_rasters("client-raster:", &BTreeMap::from([(a.into(), raster(128))]));
        atlas.require([a]);
        atlas.set_client_rasters("client-raster:", &BTreeMap::from([(a.into(), raster(200))]));
        atlas.require([a]);
        let moved = atlas.placement(a).unwrap();
        atlas.set_client_rasters(
            "client-raster:",
            &BTreeMap::from([(a.into(), raster(200)), (b.into(), raster(200))]),
        );
        atlas.require([a, b]);
        assert_eq!(atlas.placement(a).unwrap().page, moved.page);
        assert_ne!(atlas.placement(b).unwrap().page, moved.page);
    }
    #[test]
    fn namespaces_share_the_existing_raster_admission_budget() {
        let mut atlas = ServerAtlas::new(&[], None, 1);
        let image = UiTexturePage::owned([1; 2], vec![255; 4].into()).unwrap();
        let first: BTreeMap<_, _> = (0..MAX_EXTRA)
            .map(|index| (format!("client-raster:first/{index}"), image.clone()))
            .collect();
        atlas.set_client_rasters("client-raster:first/", &first);
        atlas.set_client_rasters(
            "client-raster:second/",
            &BTreeMap::from([("client-raster:second/one".into(), image)]),
        );
        assert_eq!(atlas.client_rasters.len(), MAX_EXTRA);
        assert!(
            !atlas
                .client_rasters
                .contains_key("client-raster:second/one")
        );
    }

    #[test]
    fn replacing_one_namespace_preserves_other_painters_and_content_updates_keep_metadata() {
        let mut atlas = ServerAtlas::new(&[], None, 1);
        let raster = |key: &str, color| {
            BTreeMap::from([(
                key.to_owned(),
                UiTexturePage::owned([8; 2], vec![color; 8 * 8 * 4].into()).unwrap(),
            )])
        };
        let portrait = "client-raster:portraits/head";
        let mask = "client-raster:masks/row";
        atlas.set_client_rasters("client-raster:portraits/", &raster(portrait, 20));
        atlas.set_client_rasters("client-raster:masks/", &raster(mask, 90));
        atlas.require([portrait, mask]);
        let revision = atlas.metadata_revision();
        atlas.set_client_rasters("client-raster:masks/", &raster(mask, 120));
        assert_eq!(atlas.metadata_revision(), revision);
        assert!(atlas.placement(portrait).is_some());
        atlas.set_client_rasters("client-raster:masks/", &BTreeMap::new());
        assert!(atlas.placement(mask).is_none());
        assert!(atlas.placement(portrait).is_some());
    }
}
