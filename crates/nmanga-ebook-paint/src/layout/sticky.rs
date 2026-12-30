//! `position: sticky`, which is only known when all of a page is laid out. A page does not scroll, so such a
//! box is where it would be anyway, unless that is too close to an edge.

use super::{Edges, Fragment, Layout, Piece, Rect};
use crate::PaintError;
use crate::style::{Auto, Display, Overflow, Position, Style};

/// Where something can be, from the corner of the page.
#[derive(Clone, Copy)]
struct Room {
    /// The page, or the box around that would scroll.
    view: Rect,
    /// The inside of the box around, which it does not leave.
    around: Rect,
}

/// How far something moves along one side, by the distances that it keeps from both edges of `view`.
fn along(
    (start, end): (Option<f64>, Option<f64>),
    (from, to): (f64, f64),
    view: (f64, f64),
    around: (f64, f64),
) -> f64 {
    let mut by = 0.0;
    if let Some(end) = end {
        by = (view.1 - end - to).min(0.0).max((around.0 - from).min(0.0));
    }
    if let Some(start) = start {
        let (from, to) = (from + by, to + by);
        by += (view.0 + start - from)
            .max(0.0)
            .min((around.1 - to).max(0.0));
    }
    by
}

fn moved(style: &Style, at: Rect, room: Room) -> (f64, f64) {
    let Room { view, around } = room;
    let of = |side: Auto, whole: f64| side.map(|side| side.of(whole));
    let [top, right, bottom, left] = style
        .margin()
        .map(|one| one.map_or(0.0, |one| one.of(around.width)));
    let sides = (of(style.left, view.width), of(style.right, view.width));
    let x = along(
        sides,
        (at.x, at.x + at.width),
        (view.x, view.x + view.width),
        (around.x + left, around.x + around.width - right),
    );
    let sides = (of(style.top, view.height), of(style.bottom, view.height));
    let y = along(
        sides,
        (at.y, at.y + at.height),
        (view.y, view.y + view.height),
        (around.y + top, around.y + around.height - bottom),
    );
    (x, y)
}

impl Layout<'_> {
    /// Moves all boxes with `sticky` of a page that does not flow.
    pub(super) fn stick(&self, page: &mut Fragment) -> Result<(), PaintError> {
        let is_sticky = |style: &Style| style.position == Position::Sticky;
        if self.book.flows || !self.styles.iter().flatten().any(|style| is_sticky(style)) {
            return Ok(());
        }
        let room = Room {
            view: page.rect,
            around: page.rect,
        };
        self.stick_in(page, (0.0, 0.0), room)
    }

    fn stick_in(
        &self,
        fragment: &mut Fragment,
        (x, y): (f64, f64),
        room: Room,
    ) -> Result<(), PaintError> {
        for piece in &mut fragment.pieces {
            let child = match piece {
                Piece::Block(child) | Piece::Atom(child) => child,
                Piece::Turned(_, inside) => {
                    self.has_none(inside)?;
                    continue;
                }
                _ => continue,
            };
            let place = |child: &Fragment| Rect {
                x: x + child.rect.x,
                y: y + child.rect.y,
                ..child.rect
            };
            if child.style.position == Position::Sticky {
                let by = moved(&child.style, place(child), room);
                child.rect.x += by.0;
                child.rect.y += by.1;
            }
            let at = place(child);
            let edges = Edges::of(&child.style, room.around.width);
            let inside = Rect {
                x: at.x + edges.left(),
                y: at.y + edges.top(),
                width: at.width - edges.wide(),
                height: at.height - edges.high(),
            };
            let mut inner = room;
            if !matches!(child.style.overflow, Overflow::Visible | Overflow::Clip) {
                // Browsers leave out its padding too.
                inner.view = inside;
            }
            // A cell stays in its table and not in its row.
            let is_part = matches!(
                child.style.display,
                Display::Row | Display::Rows | Display::Header | Display::Footer
            );
            if !is_part {
                // shortcut: in a `grid` it is the area of the box and not all of it. Do that if a book has one
                // that moves in a grid with more than one row.
                inner.around = inside;
            }
            self.stick_in(child, (at.x, at.y), inner)?;
        }
        Ok(())
    }

    /// Text that goes another way has other sides, so nothing in it can move here.
    fn has_none(&self, fragment: &Fragment) -> Result<(), PaintError> {
        if let Some(node) = fragment.node
            && fragment.style.position == Position::Sticky
        {
            return Err(self.unsupported(node, "`sticky` in text that goes another way"));
        }
        fragment.pieces.iter().try_for_each(|piece| match piece {
            Piece::Block(child) | Piece::Atom(child) | Piece::Turned(_, child) => {
                self.has_none(child)
            }
            _ => Ok(()),
        })
    }
}
