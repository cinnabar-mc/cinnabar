//! Resolution of characters a face lacks through its chain of attached fallbacks.

use super::*;

impl CompiledFontCatalog {
    /// Preserves the primary face's metrics and resolves missing characters through its
    /// fallback, then that face's fallback, and so on.
    pub fn glyph_source(&self, ch: char) -> Option<(&Self, GlyphMetrics)> {
        let mut face = self;
        loop {
            if let Some(glyph) = face.glyph(ch) {
                return Some((face, *glyph));
            }
            face = face.fallback.as_deref()?;
        }
    }

    /// Whether text in this face shows ink for `ch`, from its own glyph, a fallback's or, when all
    /// lack it, the replacement box. A server glyph's texels live outside the catalog, but a blank
    /// one is drawn at no size.
    pub fn draws(&self, ch: char) -> bool {
        let replacement = || Some((self, *self.glyph(char::REPLACEMENT_CHARACTER)?));
        let Some((face, glyph)) = self.glyph_source(ch).or_else(replacement) else {
            return false;
        };
        face.draw_size_64(glyph.codepoint)
            .map_or_else(|| face.has_ink(glyph), |size| !size.contains(&0))
    }

    /// Whether any texel of `glyph` on this catalog's own pages is visible.
    fn has_ink(&self, glyph: GlyphMetrics) -> bool {
        let [left, top, right, bottom] = glyph.uv.map(usize::from);
        self.pages.get(usize::from(glyph.page)).is_some_and(|page| {
            (top..bottom)
                .flat_map(|y| (left..right).map(move |x| y * page.width as usize + x))
                .filter_map(|index| page.pixels.texel(index))
                .any(|[.., alpha]| alpha > 0)
        })
    }

    /// Whether this face, or with `fallback` its chain, counts `ch` as its own character rather
    /// than only holding a glyph for it.
    pub fn covers(&self, ch: char, fallback: bool) -> bool {
        std::iter::successors(Some(self), |face| {
            face.fallback.as_deref().filter(|_| fallback)
        })
        .any(|face| face.glyph(ch).is_some() && !face.uncounted.contains(&ch))
    }

    /// Draws `characters` as before without counting them as covered: blank sheet cells, or
    /// glyphs another face lends.
    pub fn with_uncounted(mut self, characters: BTreeSet<char>) -> Self {
        let mut hash = Sha256::new();
        hash.update(self.identity.carrier_sha256);
        hash.update(b"uncounted characters");
        for &character in &characters {
            hash.update(u32::from(character).to_le_bytes());
        }
        self.identity.carrier_sha256 = hash.finalize().into();
        self.uncounted = Arc::new(characters);
        self
    }

    /// A face with only the glyphs `keep` selects, on the same pages and drawn the same way,
    /// without named faces, size alternatives, kerning or a fallback.
    pub fn subset(&self, keep: impl Fn(char) -> bool) -> Self {
        let glyphs: Arc<[GlyphMetrics]> = self
            .glyphs
            .iter()
            .filter(|glyph| keep(glyph.codepoint))
            .copied()
            .collect();
        let draw_sizes_64 = self
            .draw_sizes_64
            .iter()
            .filter(|(codepoint, _)| keep(**codepoint))
            .map(|(codepoint, size)| (*codepoint, *size))
            .collect();
        let mut hash = Sha256::new();
        hash.update(self.identity.carrier_sha256);
        hash.update(b"subset");
        for glyph in glyphs.iter() {
            hash.update(u32::from(glyph.codepoint).to_le_bytes());
        }
        Self {
            identity: FontCatalogIdentity {
                carrier_sha256: hash.finalize().into(),
                ..self.identity
            },
            glyphs,
            pages: Arc::clone(&self.pages),
            draw_sizes_64: Arc::new(draw_sizes_64),
            named: Arc::default(),
            sizes: Arc::default(),
            linear_sampling: self.linear_sampling,
            rendering: self.rendering,
            line_metrics: self.line_metrics,
            kerning_64: Arc::default(),
            fallback: None,
            uncounted: Arc::clone(&self.uncounted),
        }
    }

    /// This face, and each size alternative, consulting `first(face)` before its existing
    /// fallback chain; `first` may decline with `None`, and its face's own fallback is replaced.
    /// Inserted glyphs must index pages every served face shares.
    pub fn with_first_fallback(&self, first: &impl Fn(&Self) -> Option<Arc<Self>>) -> Self {
        let mut result = self.clone();
        result.prepend_fallback(first);
        if !result.sizes.is_empty() {
            for alternative in Arc::make_mut(&mut result.sizes).values_mut() {
                alternative.prepend_fallback(first);
            }
        }
        result
    }

    /// Puts `first(self)` ahead of this face's fallback chain and changes its identity with it.
    fn prepend_fallback(&mut self, first: &impl Fn(&Self) -> Option<Arc<Self>>) {
        let Some(face) = first(&*self) else {
            return;
        };
        let mut face = Arc::unwrap_or_clone(face);
        face.fallback = self.fallback.take();
        let mut hash = Sha256::new();
        hash.update(self.identity.carrier_sha256);
        hash.update(b"prepended fallback");
        hash.update(face.identity.carrier_sha256);
        self.identity.carrier_sha256 = hash.finalize().into();
        self.fallback = Some(Arc::new(face));
    }
}
