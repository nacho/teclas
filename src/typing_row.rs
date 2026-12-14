use gtk::gdk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, pango};
use std::cell::{Cell, OnceCell, RefCell};

/// Alpha (out of 65535) of the part of the target text that is not typed yet.
const DIMMED_ALPHA: u16 = 40000;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/nacho/teclas/ui/typing_row.ui")]
    pub struct TypingRow {
        #[template_child]
        pub target_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub repetition_label: TemplateChild<gtk::Label>,
        pub cursor_position: Cell<i32>,
        pub typed_text: RefCell<String>,
        /// The text being composed, e.g. a pending dead key.
        pub preedit: RefCell<String>,
        pub input_context: OnceCell<gtk::IMMulticontext>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TypingRow {
        const NAME: &'static str = "TeclasTypingRow";
        type Type = super::TypingRow;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::AccessibleText,);

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk::BinLayout>();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for TypingRow {
        fn signals() -> &'static [glib::subclass::Signal] {
            use std::sync::OnceLock;
            static SIGNALS: OnceLock<Vec<glib::subclass::Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    glib::subclass::Signal::builder("mistake-made")
                        .param_types([bool::static_type()])
                        .build(),
                    glib::subclass::Signal::builder("step-completed").build(),
                    glib::subclass::Signal::builder("next-char-changed")
                        .param_types([String::static_type()])
                        .build(),
                    glib::subclass::Signal::builder("dead-key-started").build(),
                ]
            })
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.setup_input_handling();
        }

        fn dispose(&self) {
            self.dispose_template();
        }
    }

    impl WidgetImpl for TypingRow {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.parent_snapshot(snapshot);
            self.draw_pending_accent(snapshot);
            self.draw_cursor(snapshot);
        }
    }

    /// Screen readers see the target text, with the caret where typing goes on.
    /// Offsets are in characters.
    impl AccessibleTextImpl for TypingRow {
        fn contents(&self, start: u32, end: u32) -> Option<glib::Bytes> {
            let text = self.target_label.text();
            let contents: String = text
                .chars()
                .skip(start as usize)
                .take(end.saturating_sub(start) as usize)
                .collect();
            Some(super::nul_terminated(contents))
        }

        fn contents_at(
            &self,
            offset: u32,
            granularity: gtk::AccessibleTextGranularity,
        ) -> Option<(u32, u32, glib::Bytes)> {
            let text = self.target_label.text();
            let (start, end) = super::text_unit_at(&text, offset as usize, granularity);
            let contents: String = text.chars().skip(start).take(end - start).collect();
            Some((start as u32, end as u32, super::nul_terminated(contents)))
        }

        fn caret_position(&self) -> u32 {
            self.cursor_position.get() as u32
        }

        fn selection(&self) -> Vec<gtk::AccessibleTextRange> {
            Vec::new()
        }

        fn attributes(
            &self,
            _offset: u32,
        ) -> Vec<(gtk::AccessibleTextRange, glib::GString, glib::GString)> {
            Vec::new()
        }

        /// GTK expects at least one default attribute: with none, gtk-rs hands
        /// it no list at all and it crashes reading it.
        fn default_attributes(&self) -> Vec<(glib::GString, glib::GString)> {
            let font = self.target_label.pango_context().font_description();
            let family = font
                .as_ref()
                .and_then(|font| font.family())
                .unwrap_or_else(|| "monospace".into());
            let size = font.map_or(0, |font| font.size() / pango::SCALE);
            vec![
                ("family-name".into(), family),
                ("size".into(), size.to_string().into()),
            ]
        }

        fn extents(&self, start: u32, end: u32) -> Option<gtk::graphene::Rect> {
            let label = self.target_label.get();
            let text = label.text();
            let layout = label.layout();
            let start_index = Self::char_pos_to_byte_index(&text, start as usize);
            let end_index = Self::char_pos_to_byte_index(&text, end as usize);

            let mut extents: Option<gtk::graphene::Rect> = None;
            for index in text
                .char_indices()
                .map(|(index, _)| index)
                .filter(|index| (start_index..end_index).contains(index))
            {
                let rect = layout.index_to_pos(index as i32);
                let rect = gtk::graphene::Rect::new(
                    (rect.x() / pango::SCALE) as f32,
                    (rect.y() / pango::SCALE) as f32,
                    (rect.width() / pango::SCALE) as f32,
                    (rect.height() / pango::SCALE) as f32,
                );
                extents = Some(extents.map_or(rect, |extents| extents.union(&rect)));
            }

            // In the coordinates of the row
            let origin = label.compute_point(&*self.obj(), &gtk::graphene::Point::zero())?;
            extents.map(|extents| extents.offset_r(origin.x(), origin.y()))
        }

        fn offset(&self, point: &gtk::graphene::Point) -> Option<u32> {
            let label = self.target_label.get();
            let point = self.obj().compute_point(&label, point)?;
            let (inside, index, trailing) = label.layout().xy_to_index(
                point.x() as i32 * pango::SCALE,
                point.y() as i32 * pango::SCALE,
            );
            if !inside {
                return None;
            }
            let text = label.text();
            let offset = text[..index as usize].chars().count() + trailing as usize;
            Some(offset as u32)
        }
    }
}

/// GTK passes accessible text contents on as C strings, so they must end in a NUL.
fn nul_terminated(text: String) -> glib::Bytes {
    let mut bytes = text.into_bytes();
    bytes.push(0);
    glib::Bytes::from_owned(bytes)
}

/// The range, in characters, of the unit of `text` at `offset`. The text is
/// one line, so lines, sentences and paragraphs are the whole text.
fn text_unit_at(
    text: &str,
    offset: usize,
    granularity: gtk::AccessibleTextGranularity,
) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let offset = offset.min(chars.len());
    match granularity {
        gtk::AccessibleTextGranularity::Character => (offset, (offset + 1).min(chars.len())),
        gtk::AccessibleTextGranularity::Word => {
            // A word and the spaces after it. Spaces belong to the word before them.
            let mut start = offset;
            if chars.get(offset).is_none_or(|ch| ch.is_whitespace()) {
                while start > 0 && chars[start - 1].is_whitespace() {
                    start -= 1;
                }
            }
            while start > 0 && !chars[start - 1].is_whitespace() {
                start -= 1;
            }
            let mut end = start;
            while end < chars.len() && !chars[end].is_whitespace() {
                end += 1;
            }
            while end < chars.len() && chars[end].is_whitespace() {
                end += 1;
            }
            (start, end)
        }
        _ => (0, chars.len()),
    }
}

impl imp::TypingRow {
    /// Typing goes through an input method context instead of an entry, so
    /// that the row itself shows the text and can be focused.
    fn setup_input_handling(&self) {
        let obj = self.obj();
        let input_context = gtk::IMMulticontext::new();
        input_context.set_client_widget(Some(&*obj));
        input_context.set_input_hints(gtk::InputHints::NO_SPELLCHECK);

        input_context.connect_commit(glib::clone!(
            #[weak(rename_to = typing_row)]
            obj,
            move |_, text| {
                let imp = typing_row.imp();
                imp.typed_text.borrow_mut().push_str(text);
                imp.typed_text_changed();
            }
        ));

        input_context.connect_preedit_changed(glib::clone!(
            #[weak(rename_to = typing_row)]
            obj,
            move |context| {
                let (preedit, _, _) = context.preedit_string();
                let imp = typing_row.imp();
                let started = imp.preedit.borrow().is_empty() && !preedit.is_empty();
                imp.preedit.replace(preedit.to_string());
                imp.update_label();
                typing_row.queue_draw();

                // Composing started, e.g. a dead key was pressed
                if started {
                    typing_row.emit_by_name::<()>("dead-key-started", &[]);
                }
            }
        ));

        input_context.connect_retrieve_surrounding(glib::clone!(
            #[weak(rename_to = typing_row)]
            obj,
            #[upgrade_or_default]
            move |context| {
                let typed_text = typing_row.imp().typed_text.borrow();
                let length = typed_text.len() as i32;
                context.set_surrounding_with_selection(&typed_text, length, length);
                true
            }
        ));

        input_context.connect_delete_surrounding(glib::clone!(
            #[weak(rename_to = typing_row)]
            obj,
            #[upgrade_or_default]
            move |_, offset, _| {
                let imp = typing_row.imp();
                for _ in 0..offset.unsigned_abs() {
                    imp.typed_text.borrow_mut().pop();
                }
                imp.typed_text_changed();
                true
            }
        ));

        obj.connect_has_focus_notify(glib::clone!(
            #[weak]
            input_context,
            move |typing_row| {
                if typing_row.has_focus() {
                    input_context.focus_in();
                } else {
                    input_context.focus_out();
                }
            }
        ));

        let key_controller = gtk::EventControllerKey::new();
        key_controller.set_im_context(Some(&input_context));
        key_controller.connect_key_pressed(glib::clone!(
            #[weak(rename_to = typing_row)]
            obj,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifier| {
                let imp = typing_row.imp();
                if key != gdk::Key::BackSpace || imp.typed_text.borrow().is_empty() {
                    return glib::Propagation::Proceed;
                }

                {
                    let mut typed_text = imp.typed_text.borrow_mut();
                    if modifier.contains(gdk::ModifierType::CONTROL_MASK) {
                        // Delete the last word
                        let end = typed_text.trim_end().len();
                        let start = typed_text[..end].rfind(' ').map_or(0, |pos| pos + 1);
                        typed_text.truncate(start);
                    } else {
                        typed_text.pop();
                    }
                }
                imp.typed_text_changed();
                glib::Propagation::Stop
            }
        ));
        obj.add_controller(key_controller);

        self.input_context
            .set(input_context)
            .expect("input context is only set once");
    }

    /// Compare what was typed with the target text and tell the lesson about it.
    fn typed_text_changed(&self) {
        let typing_row = self.obj();
        let target_text = self.target_label.text();
        let target_normalized =
            glib::normalize(target_text.as_str(), glib::NormalizeMode::DefaultCompose);
        let target_str = target_normalized.as_str();

        let typed_text = self.typed_text.borrow().clone();
        let mut typed_str =
            glib::normalize(typed_text.as_str(), glib::NormalizeMode::DefaultCompose).to_string();

        // Check if the new text would match target text
        if !target_str.starts_with(&typed_str) && !typed_str.is_empty() {
            typing_row.show_error();

            let mut chars: Vec<char> = typed_str.chars().collect();
            chars.pop();
            let text_without_last = chars.iter().collect::<String>();

            // Find the last space position in the corrected text, or go to beginning
            let last_space_pos = text_without_last.rfind(' ').map(|pos| pos + 1).unwrap_or(0);

            // Emit mistake signal (true if at beginning)
            typing_row.emit_by_name::<()>("mistake-made", &[&(last_space_pos == 0)]);

            // Reset to last space position
            typed_str = text_without_last[..last_space_pos].to_string();
            self.typed_text.replace(typed_str.clone());
        }

        let cursor_pos = typed_str.chars().count() as i32;
        self.cursor_position.set(cursor_pos);
        typing_row.update_caret_position();
        self.update_label();
        typing_row.queue_draw();

        // Check if step is completed
        if typed_str == target_str && !target_str.is_empty() {
            glib::idle_add_local_once(glib::clone!(
                #[strong]
                typing_row,
                move || {
                    typing_row.emit_by_name::<()>("step-completed", &[]);
                }
            ));
            return;
        }

        let next_char = target_str.chars().nth(cursor_pos as usize);
        if let Some(ch) = next_char {
            typing_row.emit_by_name::<()>("next-char-changed", &[&ch.to_string()]);
        }
    }

    fn char_pos_to_byte_index(text: &str, char_pos: usize) -> usize {
        for (char_count, (byte_idx, _)) in text.char_indices().enumerate() {
            if char_count >= char_pos {
                return byte_idx;
            }
        }
        text.len()
    }

    /// Show the target text with the typed part normally and the rest dimmed.
    fn update_label(&self) {
        let target_text = self.target_label.text();
        let typed_end =
            Self::char_pos_to_byte_index(&target_text, self.cursor_position.get() as usize);

        let attributes = pango::AttrList::new();
        let mut remaining = pango::AttrInt::new_foreground_alpha(DIMMED_ALPHA);
        remaining.set_start_index(typed_end as u32);
        attributes.insert(remaining);
        self.target_label.set_attributes(Some(&attributes));
    }

    /// While a dead key is pending, show the accent of the next character as
    /// typed and its base letter still dimmed, e.g. for "ó" after pressing "´".
    /// Pango gives a whole character one color, so the character is drawn again
    /// in the normal color, clipped to where its accent is outside the base letter.
    fn draw_pending_accent(&self, snapshot: &gtk::Snapshot) {
        if self.preedit.borrow().is_empty() {
            return;
        }

        let target_text = self.target_label.text();
        let cursor_pos = self.cursor_position.get() as usize;
        let Some(next_char) = target_text.chars().nth(cursor_pos) else {
            return;
        };
        let Some((_, base)) = crate::utils::decompose_with_spacing_accent(next_char) else {
            return;
        };

        let label = self.target_label.get();
        let index = Self::char_pos_to_byte_index(&target_text, cursor_pos);
        let char_rect = label.layout().index_to_pos(index as i32);
        let Some(origin) = label.compute_point(
            &*self.obj(),
            &gtk::graphene::Point::new(
                (char_rect.x() / pango::SCALE) as f32,
                (char_rect.y() / pango::SCALE) as f32,
            ),
        ) else {
            return;
        };

        let character = label.create_pango_layout(Some(&next_char.to_string()));
        let (character_ink, _) = character.pixel_extents();
        // The accent of "í" takes the place of the dot of the "i", so measure
        // the dotless letter
        let base = match base {
            'i' => 'ı',
            'j' => 'ȷ',
            base => base,
        };
        let (base_ink, _) = label
            .create_pango_layout(Some(&base.to_string()))
            .pixel_extents();

        let left = character_ink.x() as f32;
        let width = character_ink.width() as f32;
        let character_top = character_ink.y() as f32;
        let character_bottom = (character_ink.y() + character_ink.height()) as f32;
        let base_top = base_ink.y() as f32;
        let base_bottom = (base_ink.y() + base_ink.height()) as f32;

        snapshot.save();
        snapshot.translate(&origin);
        let color = label.color();
        // Accents above the base letter (´ ` ^ ~ ¨) and below it (¸)
        for (top, bottom) in [(character_top, base_top), (base_bottom, character_bottom)] {
            if bottom > top {
                snapshot.push_clip(&gtk::graphene::Rect::new(left, top, width, bottom - top));
                snapshot.append_layout(&character, &color);
                snapshot.pop();
            }
        }
        snapshot.restore();
    }

    fn draw_cursor(&self, snapshot: &gtk::Snapshot) {
        let cursor_pos = self.cursor_position.get();
        let label = self.target_label.get();

        let text = label.text();
        if text.is_empty() {
            return;
        }

        let layout = label.layout();

        let index = Self::char_pos_to_byte_index(&text, cursor_pos as usize);
        let (rect, _) = layout.cursor_pos(index as i32);

        // Get the label's position relative to the TypingRow widget
        let typing_row = self.obj();
        let point = label
            .compute_point(
                typing_row.upcast_ref::<gtk::Widget>(),
                &gtk::graphene::Point::new(0.0, 0.0),
            )
            .unwrap_or_else(|| gtk::graphene::Point::new(0.0, 0.0));

        // Centre the caret on the boundary between the typed and the next character
        let x = point.x() + (rect.x() / pango::SCALE) as f32 - 1.0;
        let y = point.y() + (rect.y() / pango::SCALE) as f32;
        let height = (rect.height() / pango::SCALE) as f32;

        let color = label.color();

        let cursor_rect = gtk::graphene::Rect::new(x, y, 2.0, height);
        snapshot.append_color(&color, &cursor_rect);
    }
}

glib::wrapper! {
    pub struct TypingRow(ObjectSubclass<imp::TypingRow>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::AccessibleText, gtk::Buildable, gtk::ConstraintTarget;
}

impl TypingRow {
    pub fn new() -> Self {
        glib::Object::new()
    }

    pub fn set_target_text(&self, text: &str) {
        let imp = self.imp();
        let old_length = imp.target_label.text().chars().count() as u32;
        imp.target_label.set_text(text);
        imp.cursor_position.set(0);
        self.update_contents(gtk::AccessibleTextContentChange::Remove, 0, old_length);
        self.update_contents(
            gtk::AccessibleTextContentChange::Insert,
            0,
            text.chars().count() as u32,
        );
        self.update_caret_position();
        imp.update_label();
        self.queue_draw();
    }

    pub fn clear(&self) {
        let imp = self.imp();
        if !imp.typed_text.borrow().is_empty() {
            imp.typed_text.borrow_mut().clear();
            imp.typed_text_changed();
        }
    }

    pub fn set_repetition_text(&self, text: &str) {
        self.imp().repetition_label.set_text(text);
    }

    fn show_error(&self) {
        self.add_css_class("typing-error");

        glib::timeout_add_local_once(std::time::Duration::from_millis(400), {
            let typing_row = self.clone();
            move || {
                typing_row.remove_css_class("typing-error");
            }
        });
    }
}

impl Default for TypingRow {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_nul_terminated() {
        assert_eq!(&*nul_terminated("añ".into()), b"a\xc3\xb1\0");
        assert_eq!(&*nul_terminated(String::new()), b"\0");
    }

    #[test]
    fn test_text_unit_at_character() {
        let unit = |offset| text_unit_at("añ b", offset, gtk::AccessibleTextGranularity::Character);
        assert_eq!(unit(1), (1, 2));
        assert_eq!(unit(4), (4, 4)); // At the end
    }

    #[test]
    fn test_text_unit_at_word() {
        let unit =
            |offset| text_unit_at("hola  ñu x", offset, gtk::AccessibleTextGranularity::Word);
        assert_eq!(unit(0), (0, 6)); // "hola  "
        assert_eq!(unit(3), (0, 6));
        assert_eq!(unit(5), (0, 6)); // A space after "hola"
        assert_eq!(unit(6), (6, 9)); // "ñu "
        assert_eq!(unit(9), (9, 10)); // "x"
    }

    #[test]
    fn test_text_unit_at_line() {
        let unit = text_unit_at("hola ñu", 2, gtk::AccessibleTextGranularity::Line);
        assert_eq!(unit, (0, 7));
    }

    #[test]
    fn test_char_pos_to_byte_index_ascii() {
        let text = "hello";
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 0), 0);
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 2), 2);
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 5), 5);
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 10), 5); // Beyond end
    }

    #[test]
    fn test_char_pos_to_byte_index_multibyte() {
        let text = "añ";
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 0), 0); // 'a' at byte 0
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 1), 1); // 'ñ' at byte 1
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 2), 3); // End (ñ is 2 bytes)
    }

    #[test]
    fn test_char_pos_to_byte_index_mixed() {
        let text = "hola ñ mundo";
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 0), 0); // 'h'
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 5), 5); // 'ñ'
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 6), 7); // ' ' after ñ
    }

    #[test]
    fn test_char_pos_to_byte_index_empty() {
        let text = "";
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 0), 0);
        assert_eq!(imp::TypingRow::char_pos_to_byte_index(text, 5), 0);
    }
}
