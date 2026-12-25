//! Soft masks: forms whose brightness or opacity is the opacity of what is drawn while they
//! are in force.

use serde::Serialize;

use crate::graphics::{Affine, Canvas, Matrix, user_to_device};
use crate::object::Object;
use crate::state::Objects;
use crate::{Page, Sp};

/// Index into [`Page::masks`], offset by one; 0 is no mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct MaskIndex(pub u32);

impl MaskIndex {
    pub const NONE: MaskIndex = MaskIndex(0);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Mask {
    page: Page,
    of_brightness: bool,
    /// From the mask's units to those of the page or group that uses it.
    matrix: Matrix,
}

/// The mask of what a group draws.
#[derive(Clone, Copy, Debug)]
pub struct DrawnMask<'p> {
    pub page: &'p Page,
    /// Whether the opacity is the brightness of what `page` draws on black, and not its opacity.
    pub of_brightness: bool,
    /// From `page` to where it is drawn.
    pub matrix: Affine,
}

/// Reads the entry `/SMask`, for a mask that `matrix` maps to the page or group that uses it,
/// or says what is not drawn.
pub(crate) fn read(entry: &Object, matrix: Matrix, objects: &mut Objects) -> Result<Mask, &'static str> {
    let Some(&Object::Reference(number)) = entry.get(b"G") else { return Err("soft mask without its form") };
    let form = objects.form(number).ok_or("soft mask without its form")?;
    let of_brightness = match entry.get(b"S") {
        Some(Object::Name(kind)) if kind == b"Luminosity" => true,
        Some(Object::Name(kind)) if kind == b"Alpha" => false,
        _ => return Err("soft mask of an unknown kind"),
    };
    let is_black = |color: &Object| color.numbers().is_some_and(|c| c.len() < 4 && c.iter().all(|&c| c == 0.0));
    if entry.get(b"BC").is_some_and(|color| of_brightness && !is_black(color)) {
        return Err("soft mask with a backdrop");
    }
    let is_identity = |function: &Object| matches!(function, Object::Name(name) if name == b"Identity");
    if entry.get(b"TR").is_some_and(|function| !is_identity(function)) {
        return Err("soft mask with a transfer function");
    }
    let mut page = Page::new(form.width, form.height);
    let mut canvas = Canvas::new(page.height, user_to_device());
    canvas.clip_to(&mut page, 0, 0, form.width, form.height);
    let group = page.import_group(&form);
    canvas.group(&mut page, group, 0, 0);
    objects.within(number, |objects| page.resolve(objects));
    Ok(Mask { page, of_brightness, matrix })
}

impl Page {
    pub(crate) fn mask(&self, index: MaskIndex) -> Option<&Mask> {
        self.masks.get(index.0.checked_sub(1)? as usize)
    }
}

impl Mask {
    pub(crate) fn not_drawn(&self) -> impl Iterator<Item = &str> {
        self.page.not_drawn()
    }

    /// The mask on a page or group of this `height` that `outer` maps to where it is drawn.
    pub(crate) fn drawn(&self, outer: &Affine, height: Sp) -> DrawnMask<'_> {
        let matrix = self.page.placed(&self.matrix, outer, height);
        DrawnMask { page: &self.page, of_brightness: self.of_brightness, matrix }
    }
}
