//! Undo and redo.

use std::mem;

use eframe::egui::{Button, Id, Key, KeyboardShortcut, Modifiers, Ui};

const UNDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
const REDO: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);

/// What can be undone.
pub trait Version: Clone + Default {
    /// Two versions with the same one are the same.
    type Key: PartialEq + Default;

    fn key(&self) -> Self::Key;
}

/// The versions of something, to go back to.
#[derive(Default)]
pub struct History<T: Version> {
    undo: Vec<T>,
    redo: Vec<T>,
    now: T,
    /// Of `now`.
    pub key: T::Key,
    /// The field that made the last change. What is typed into one is a single step.
    field: Option<Id>,
}

/// More steps back than this are forgotten.
const STEPS: usize = 200;

impl<T: Version> History<T> {
    pub fn new(now: &T) -> Self {
        Self {
            now: now.clone(),
            key: now.key(),
            ..Self::default()
        }
    }

    /// Takes over what has changed. `field` has the focus.
    pub fn follow(&mut self, now: &T, field: Option<Id>) {
        let key = now.key();
        if key == self.key {
            return;
        }
        self.key = key;
        let before = mem::replace(&mut self.now, now.clone());
        self.redo.clear();
        if field.is_none() || field != self.field {
            self.undo.push(before);
            if self.undo.len() > STEPS {
                self.undo.remove(0);
            }
        }
        self.field = field;
    }

    /// Changes every version, which is no step of its own.
    pub fn change_all(&mut self, change: impl Fn(&mut T)) {
        self.undo.iter_mut().for_each(&change);
        self.redo.iter_mut().for_each(&change);
        change(&mut self.now);
        self.key = self.now.key();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn undo(&mut self) -> Option<T> {
        let before = self.undo.pop()?;
        self.redo.push(mem::replace(&mut self.now, before));
        Some(self.moved())
    }

    fn redo(&mut self) -> Option<T> {
        let after = self.redo.pop()?;
        self.undo.push(mem::replace(&mut self.now, after));
        Some(self.moved())
    }

    /// The buttons for both. Returns what to go back to.
    pub fn buttons(&mut self, ui: &mut Ui) -> Option<T> {
        let undo = ui.add_enabled(self.can_undo(), Button::new("Undo"));
        let redo = ui.add_enabled(self.can_redo(), Button::new("Redo"));
        if undo.clicked() {
            return self.undo();
        }
        redo.clicked().then(|| self.redo())?
    }

    /// The same for the keys. A field has its own, and takes them itself.
    pub fn keys(&mut self, ui: &Ui) -> Option<T> {
        if ui.ctx().text_edit_focused() {
            return None;
        }
        let pressed = |shortcut| ui.input_mut(|input| input.consume_shortcut(shortcut));
        // The one with more keys first, as the other one would take it too.
        if pressed(&REDO) {
            return self.redo();
        }
        pressed(&UNDO).then(|| self.undo())?
    }

    fn moved(&mut self) -> T {
        self.key = self.now.key();
        self.field = None;
        self.now.clone()
    }
}

/// The field that is typed into.
pub fn typed_into(ui: &Ui) -> Option<Id> {
    // A click changes something else, but a field that it removes still has the focus now.
    if ui.input(|input| input.pointer.any_released()) {
        return None;
    }
    let field = ui.memory(|memory| memory.focused());
    field.filter(|_| ui.ctx().text_edit_focused())
}
