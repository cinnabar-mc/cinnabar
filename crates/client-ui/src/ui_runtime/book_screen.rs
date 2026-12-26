//! The writable-book, written-book and lectern reading screens.

use protocol::{BookEdit, MAX_BOOK_PAGES, Packet};
use semantic_input::KeyboardKey;

use super::UiRuntime;
use super::screen_state::{FieldKind, FieldLimit};
/// Regular screen packets held for the network flush, excluding one reserved lectern exit.
pub(super) const MAX_QUEUED_CLIENT_PACKETS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BookSource {
    /// A book in this player inventory slot.
    Held(u8),
    /// The book on the lectern at this position.
    Lectern([i32; 3]),
}

#[derive(Debug, Clone)]
pub struct BookState {
    pub source: BookSource,
    pub pages: Vec<String>,
    baseline: Vec<String>,
    /// Reuse parsed pages while the block actor is unchanged.
    pub(super) lectern_nbt: Option<std::sync::Arc<world::NbtCompound>>,
    pub(super) lectern_open_sequence: Option<u64>,
    pub(super) lectern_tick: Option<u64>,
    /// A lectern's left page may be beyond the last page of the book.
    pub page: usize,
    pub editable: bool,
    /// The title prompt shown before a book is signed.
    pub signing: bool,
    pub title: String,
    pub author: String,
    /// The page whose edit controls the vanilla book screen shows.
    pub editing: Option<usize>,
}

impl BookState {
    pub fn new(
        source: BookSource,
        mut pages: Vec<String>,
        editable: bool,
        title: String,
        author: String,
    ) -> Self {
        if pages.is_empty() && (editable || matches!(source, BookSource::Held(_))) {
            pages.push(String::new());
        }
        Self {
            source,
            baseline: pages.clone(),
            lectern_nbt: None,
            lectern_open_sequence: None,
            lectern_tick: None,
            pages,
            page: 0,
            editable,
            signing: false,
            title,
            author,
            editing: None,
        }
    }

    /// Appends typed text to the current page, or the title while signing, within its limits.
    pub fn type_text(&mut self, text: &str) {
        if !self.editable {
            return;
        }
        let (field, limit, _) = self.focused_field_mut();
        let admitted = limit.admit(field.chars().count(), field.len(), text);
        field.push_str(&admitted);
    }

    /// The text typing reaches: the title while signing, else the current page.
    pub(super) fn focused_field(&self) -> (&str, FieldLimit, FieldKind) {
        if self.signing {
            (&self.title, FieldLimit::BOOK_TITLE, FieldKind::BookTitle)
        } else {
            (
                &self.pages[self.page],
                FieldLimit::BOOK_PAGE,
                FieldKind::BookPage(self.page),
            )
        }
    }

    /// [`Self::focused_field`], to edit.
    pub(super) fn focused_field_mut(&mut self) -> (&mut String, FieldLimit, FieldKind) {
        if self.signing {
            (
                &mut self.title,
                FieldLimit::BOOK_TITLE,
                FieldKind::BookTitle,
            )
        } else {
            (
                &mut self.pages[self.page],
                FieldLimit::BOOK_PAGE,
                FieldKind::BookPage(self.page),
            )
        }
    }

    /// Moves one spread on a lectern or `delta` pages in a held book.
    pub fn turn(&mut self, delta: isize) -> bool {
        if matches!(self.source, BookSource::Lectern(_)) {
            return if delta > 0 {
                self.next_spread()
            } else {
                delta < 0 && self.prev_spread()
            };
        }
        let target = self
            .page
            .saturating_add_signed(delta)
            .min(self.pages.len() - 1);
        let changed = target != self.page;
        self.page = target;
        changed
    }

    /// Appends a blank page and shows it, when the book is writable and has room.
    pub fn add_page(&mut self) -> bool {
        if !self.editable || self.signing || self.pages.len() >= MAX_BOOK_PAGES {
            return false;
        }
        self.pages.push(String::new());
        self.page = self.pages.len() - 1;
        true
    }

    /// The first page of the two-page spread showing the current page.
    pub fn spread(&self) -> usize {
        // The renderer needs an exclusive end even for i32::MAX on 32-bit clients.
        let page = self.page.min(usize::MAX - 2);
        page - page % 2
    }

    /// The wire carries the low bytes of the spread index and the individual page count.
    fn lectern_packet(&self, position: [i32; 3]) -> Packet {
        protocol::lectern_update_packet((self.page / 2) as u8, self.pages.len() as u8, position)
    }

    /// Shows the next spread, starting a page there in a writable book; whether it moved.
    pub fn next_spread(&mut self) -> bool {
        let target = self.spread() + 2;
        if target < self.pages.len() {
            self.page = target;
            return true;
        }
        self.add_page() && {
            self.page = target.min(self.pages.len() - 1);
            true
        }
    }

    /// Shows the previous spread; whether it moved.
    pub fn prev_spread(&mut self) -> bool {
        let spread = self.page / 2;
        self.page = spread.saturating_sub(1) * 2;
        spread > 0
    }

    /// Inserts a blank page after `at` and types into it.
    pub fn insert_page(&mut self, at: usize) {
        if !self.editable || self.pages.len() >= MAX_BOOK_PAGES || at >= self.pages.len() {
            return;
        }
        self.pages.insert(at + 1, String::new());
        self.page = at + 1;
    }

    /// Removes page `at`; the last page left only clears.
    pub fn delete_page(&mut self, at: usize) {
        if !self.editable || at >= self.pages.len() {
            return;
        }
        if self.pages.len() == 1 {
            self.pages[0].clear();
            return;
        }
        self.pages.remove(at);
        self.page = self.page.min(self.pages.len() - 1);
    }

    /// Swaps page `at` with page `with`, both inside the book.
    pub fn swap_pages(&mut self, at: usize, with: usize) {
        if self.editable && at < self.pages.len() && with < self.pages.len() {
            self.pages.swap(at, with);
        }
    }

    /// The page edits that bring the server's copy in line, oldest page first.
    pub fn edits(&self) -> Vec<BookEdit> {
        self.pages
            .iter()
            .enumerate()
            .filter_map(|(index, text)| {
                let page = i32::try_from(index).ok()?;
                match self.baseline.get(index) {
                    Some(old) if old == text => None,
                    Some(_) => Some(BookEdit::ReplacePage {
                        page,
                        text: text.clone(),
                    }),
                    None => Some(BookEdit::AddPage {
                        page,
                        text: text.clone(),
                    }),
                }
            })
            // Pages deleted past the new end go last page first.
            .chain(
                (self.pages.len()..self.baseline.len())
                    .rev()
                    .filter_map(|page| {
                        Some(BookEdit::DeletePage {
                            page: i32::try_from(page).ok()?,
                        })
                    }),
            )
            .collect()
    }
}

impl UiRuntime {
    /// Queues a client packet for the next flush; returns false when the queue is full.
    pub fn queue_client_packet(&mut self, packet: Packet) -> bool {
        if self.session.client_packets.len() >= MAX_QUEUED_CLIENT_PACKETS {
            return false;
        }
        self.session.client_packets.push_back(packet);
        true
    }

    pub fn take_client_packet(&mut self) -> Option<Packet> {
        self.session
            .client_packets
            .pop_front()
            .or_else(|| self.session.book_packets.pop_front())
            .or_else(|| self.session.data_driven.take_packet())
    }

    /// Whether [`Self::take_client_packet`] would return a packet.
    pub fn has_client_packet(&self) -> bool {
        !self.session.client_packets.is_empty()
            || !self.session.book_packets.is_empty()
            || self.session.data_driven.has_packet()
    }

    pub fn requeue_client_packet(&mut self, packet: Packet) {
        self.session.client_packets.push_front(packet);
    }

    /// Shows a book screen over the world.
    pub fn open_book(&mut self, state: BookState) {
        self.session.screen.container_close_armed = false;
        self.session.screen.reset_field_keyboard();
        // A new book never inherits the caret of the last one, even with identical text.
        self.session.screen.release_field_editor();
        self.session.screen.book = Some(state);
        self.session.inventory_open = true;
        self.session.chat_focused = false;
    }

    /// Opens the selected backing book after its item-use transaction is admitted.
    /// A rejected send leaves the book closed and its inventory stack unchanged.
    pub fn open_held_book(
        &mut self,
        player_runtime: &mut player_state::PlayerState,
        position: Option<[f32; 3]>,
        send: impl FnOnce(Packet) -> bool,
    ) -> bool {
        let Some(slot) = player_runtime.selected_hotbar_slot() else {
            return false;
        };
        let Some(stack) = player_runtime.selected_backing_stack() else {
            return false;
        };
        let Some(entry) = player_runtime
            .inventory
            .ledger()
            .negotiated_item_entry(stack.network_id)
        else {
            return false;
        };
        let Some(editable) = assets::facts::ItemFacts::builtin()
            .ok()
            .and_then(|facts| facts.book_editable(&entry.identifier))
        else {
            return false;
        };
        let book = protocol::item_book(&stack.extra_data);
        let state = BookState::new(
            BookSource::Held(slot),
            book.pages.iter().map(ToString::to_string).collect(),
            editable,
            book.title.as_deref().unwrap_or_default().to_owned(),
            book.author.as_deref().unwrap_or_default().to_owned(),
        );
        if player_runtime
            .inventory
            .pending_hotbar_selection()
            .is_some()
        {
            return true;
        }
        let Some(position) = position else {
            return true;
        };
        let Ok(from) = protocol::VerifiedNetworkItemStack::try_new(stack.clone(), stack.nbt_digest)
        else {
            return true;
        };
        let initialization = if editable && protocol::book_needs_init(&stack.extra_data) {
            let Some(revision) = player_runtime
                .inventory
                .ledger()
                .authoritative_slot_revision(slot)
            else {
                return true;
            };
            let Some(change) = protocol::next_legacy_request_id()
                .and_then(|id| protocol::writable_book_init_change(&from, id))
            else {
                return true;
            };
            Some((revision, change))
        } else {
            None
        };
        let Ok(packet) = protocol::click_air_packet(
            protocol::HeldItemRequest {
                hand: protocol::ItemUseHand::Mainhand,
                selected_slot: slot,
                selected_item: from,
                player_position: position,
            },
            initialization.as_ref().map(|(_, change)| change.clone()),
        ) else {
            return true;
        };
        if !send(packet) {
            return true;
        }
        if let Some((revision, change)) = initialization
            && !player_runtime
                .inventory
                .ledger_mut()
                .settle_use_slot_change(slot, revision, &change)
        {
            return true;
        }
        self.open_book(state);
        true
    }

    /// Retains a complete book commit before closing; false preserves the editor on refusal.
    pub fn commit_book(&mut self, sign: bool) -> bool {
        let Some(book) = self.session.screen.book.as_ref() else {
            return true;
        };
        let slot = match book.source {
            BookSource::Held(slot) => slot,
            BookSource::Lectern(position) => {
                // Reserve one exit behind queued turns so a reopened reader cannot overtake it.
                if self.session.client_packets.len() > MAX_QUEUED_CLIENT_PACKETS {
                    return false;
                }
                self.session
                    .client_packets
                    .push_back(book.lectern_packet(position));
                self.session.screen.book = None;
                return true;
            }
        };
        if !book.editable {
            self.session.screen.book = None;
            return true;
        }
        if !self.session.book_packets.is_empty()
            || book.pages.len() > MAX_BOOK_PAGES
            || book.baseline.len() > MAX_BOOK_PAGES
        {
            return false;
        }
        let Some(mut packets) = book
            .edits()
            .iter()
            .map(|edit| protocol::book_edit_packet(slot, edit))
            .collect::<Option<std::collections::VecDeque<_>>>()
        else {
            tracing::warn!("Book edit exceeds protocol limits; keeping the editor open");
            return false;
        };
        if sign {
            let Some(packet) = protocol::book_edit_packet(
                slot,
                &BookEdit::Finalize {
                    title: book.title.clone(),
                    author: book.author.clone(),
                    xuid: String::new(),
                },
            ) else {
                tracing::warn!("Book signature exceeds protocol limits; keeping the editor open");
                return false;
            };
            packets.push_back(packet);
        }
        self.session.book_packets = packets;
        self.session.screen.book = None;
        true
    }

    /// Closes the book after all its edits have been retained for transport.
    pub fn finish_book(&mut self, player_runtime: &mut player_state::PlayerState, sign: bool) {
        if self.commit_book(sign) {
            self.close_inventory(player_runtime);
        }
    }

    /// Book navigation keys: arrows and page keys turn pages; Enter starts a
    /// new line, or signs the book from the title prompt. Whether the key was used.
    pub fn book_key(
        &mut self,
        player_runtime: &mut player_state::PlayerState,
        key: KeyboardKey,
    ) -> bool {
        let Some(book) = self.session.screen.book.as_mut() else {
            return false;
        };
        match key {
            KeyboardKey::Enter | KeyboardKey::NumpadEnter if book.editable => {
                if book.signing {
                    self.finish_book(player_runtime, true);
                } else {
                    self.session.screen.type_text("\n");
                }
                true
            }
            KeyboardKey::ArrowLeft
            | KeyboardKey::PageUp
            | KeyboardKey::ArrowRight
            | KeyboardKey::PageDown => {
                let forward = matches!(key, KeyboardKey::ArrowRight | KeyboardKey::PageDown);
                if book.turn(if forward { 1 } else { -1 }) {
                    self.report_lectern_page();
                }
                true
            }
            _ => false,
        }
    }

    /// Reports a lectern page turn to the server.
    pub fn report_lectern_page(&mut self) {
        let Some(book) = self.session.screen.book.as_ref() else {
            return;
        };
        let BookSource::Lectern(position) = book.source else {
            return;
        };
        self.queue_client_packet(book.lectern_packet(position));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(editable: bool) -> BookState {
        BookState::new(
            BookSource::Held(0),
            vec!["one".to_owned()],
            editable,
            String::new(),
            String::new(),
        )
    }

    // Spreads turn two pages; deleting past the old end reports the deletions.
    #[test]
    fn spreads_turn_by_two_and_deletions_reach_the_edits() {
        let mut state = BookState::new(
            BookSource::Held(0),
            ["a", "b", "c"].map(str::to_owned).to_vec(),
            true,
            String::new(),
            String::new(),
        );
        assert!(state.next_spread());
        assert_eq!((state.page, state.spread()), (2, 2));
        // At the end a writable book starts a page, here the spread's right one.
        assert!(state.next_spread());
        assert_eq!((state.pages.len(), state.page), (4, 3));
        assert!(state.prev_spread());
        assert_eq!(state.spread(), 0);
        state.delete_page(3);
        state.delete_page(0);
        state.swap_pages(0, 1);
        assert_eq!(state.pages, ["c", "b"]);
        let edits = state.edits();
        assert!(
            edits.contains(&BookEdit::DeletePage { page: 2 }),
            "{edits:?}"
        );
    }

    #[test]
    fn editing_tracks_replaced_and_added_pages() {
        let mut state = book(true);
        state.type_text("!");
        assert!(state.add_page());
        state.type_text("two");
        let edits = state.edits();
        assert_eq!(
            edits,
            vec![
                BookEdit::ReplacePage {
                    page: 0,
                    text: "one!".into()
                },
                BookEdit::AddPage {
                    page: 1,
                    text: "two".into()
                },
            ]
        );
    }

    #[test]
    fn read_only_books_ignore_typing_and_new_pages() {
        let mut state = book(false);
        state.type_text("x");
        assert!(!state.add_page());
        assert!(state.edits().is_empty());
        assert!(!state.turn(1));
    }

    #[test]
    fn page_text_is_bounded() {
        let mut state = book(true);
        state.type_text(&"a".repeat(400));
        assert_eq!(state.pages[0].chars().count(), FieldLimit::BOOK_PAGE.chars);
        state.signing = true;
        state.type_text(&"t".repeat(40));
        assert_eq!(state.title.chars().count(), FieldLimit::BOOK_TITLE.chars);
    }

    #[test]
    fn unicode_page_typing_obeys_both_character_and_wire_byte_limits() {
        use protocol::MAX_BOOK_PAGE_BYTES;
        let max_page_chars = FieldLimit::BOOK_PAGE.chars;
        for character in ['a', 'é', '€', '🦀'] {
            let mut state = book(true);
            state.pages[0].clear();
            state.type_text(&character.to_string().repeat(max_page_chars + 1));
            assert_eq!(
                state.pages[0].chars().count(),
                max_page_chars.min(MAX_BOOK_PAGE_BYTES / character.len_utf8())
            );
            assert!(protocol::book_edit_packet(0, &state.edits()[0]).is_some());
            state.pages[0].pop();
            state.type_text("a");
            assert!(state.pages[0].len() <= MAX_BOOK_PAGE_BYTES);
        }
    }
}

#[cfg(test)]
#[path = "book_screen_tests.rs"]
mod regression_tests;
