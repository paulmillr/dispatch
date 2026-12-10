//! States as a target shows them (`render`'s `Target`): colors, renditions, links, modes, meta, characters and images
//! it lacks become what it has. Only what changes is copied: a state degraded before, or one with nothing the target
//! lacks, is borrowed as it is.

use crate::cell::{CLUSTER, Cell, Color, Line, Prompt, Semantic, Style, Wide, flag, rest, words};
use crate::graphics::{At, Placement};
use crate::input::{Modes, MouseEvents, MouseFormat};
use crate::render::{MODE_ALT_ESC, MODE_BACKARROW, MODE_CURSOR_KEYS, MODE_FOCUS, MODE_KEYPAD, MODE_KITTY, MODE_MOUSE, MODE_OTHER_KEYS, MODE_PASTE, MODE_NUMLOCK, MODE_PASTE_EVENTS, MODE_REVERSE, MODE_SCROLL, MODE_SHIFT, MODE_SYNC, MODE_VISIBLE, Target};
use crate::sync::{Click, Display, Frame, Meta, Pointer, Row, Shape, Snapshot};
use std::borrow::Cow;

/// The nearest of the 256 palette's cube and grays (xterm's levels) to a direct color.
fn nearest256(r: u8, g: u8, b: u8) -> u8 {
    let levels = [0u8, 95, 135, 175, 215, 255];
    let step = |v: u8| levels.iter().enumerate().min_by_key(|(_, level)| (i32::from(**level) - i32::from(v)).abs()).unwrap().0;
    let distance = |(x, y, z): (u8, u8, u8)| [(x, r), (y, g), (z, b)].iter().map(|(a, b)| (i32::from(*a) - i32::from(*b)).pow(2)).sum::<i32>();
    let cube = (step(r), step(g), step(b));
    let gray = ((i32::from(r) + i32::from(g) + i32::from(b)) / 3 - 8).clamp(0, 230) as u8 / 10;
    let (c, k) = ((levels[cube.0], levels[cube.1], levels[cube.2]), gray * 10 + 8);
    if distance((k, k, k)) < distance(c) { 232 + gray } else { 16 + (cube.0 * 36 + cube.1 * 6 + cube.2) as u8 }
}

/// A color as the target can show it (`palette`: the receiver's colors, for the nearest named one).
fn color(value: Color, target: &Target, palette: &[(u8, u8, u8); 256]) -> Color {
    match (value, target.colors) {
        (Color::Rgb(r, g, b), 1) => Color::Index(nearest256(r, g, b)),
        (Color::Rgb(r, g, b), 0) => color(Color::Index(nearest256(r, g, b)), target, palette),
        (Color::Index(index @ 16..), 0) => {
            let (r, g, b) = palette[usize::from(index)];
            let distance = |(x, y, z): (u8, u8, u8)| [(x, r), (y, g), (z, b)].iter().map(|(a, b)| (i32::from(*a) - i32::from(*b)).pow(2)).sum::<i32>();
            Color::Index((0..16).min_by_key(|named| distance(palette[*named as usize])).unwrap())
        }
        _ => value,
    }
}

/// `snapshot` as the target can show it: colors, styles, links, modes, meta it lacks become what it has; without an
/// alternate screen, the shown buffer is the only one; with graphics, the placements whose images' bytes it has (the
/// others cannot show yet), without, none: an image's area shows a label where it is empty (`label`).
pub fn degrade(snapshot: &Snapshot, target: &Target, palette: &[(u8, u8, u8); 256]) -> Snapshot {
    let shown = degraded(snapshot, target, palette);
    let images = if target.graphics { snapshot.images.clone() } else { Default::default() };
    Snapshot { frame: shown.frame, buffers: shown.buffers.map(Cow::into_owned), meta: shown.meta, placements: shown.placements.map(Cow::into_owned), images }
}

/// A snapshot as the target shows it, its rows borrowed when the target shows them as they are (a state degraded
/// before, or one with nothing the target lacks).
pub(crate) struct Shown<'a> {
    pub frame: Frame,
    pub buffers: [Cow<'a, Vec<Row>>; 2],
    pub meta: Meta,
    pub placements: [Cow<'a, Vec<Placement>>; 2],
}

/// What a target without graphics shows in an image's area, on its first row on the screen where those cells are all
/// empty (programs print the like for terminals without images): `[image WxH]`, `[image]` where that does not fit, a
/// shade where neither does. Unicode placeholder cells (which show a virtual placement) are erased.
fn label(snapshot: &Snapshot, buffer: usize, rows: &mut Cow<Vec<Row>>) {
    let display = &snapshot.frame.display;
    let placements = &snapshot.placements[buffer];
    for placement in placements.iter().filter(|placement| placement.at != At::Virtual) {
        let (Some((x, y)), (cols, height)) = (snapshot.at(placement), placement.cells(display.cell)) else { continue };
        let (top, width) = (y.max(0) as usize, (i64::from(cols)).min(i64::from(display.cols) - i64::from(x)));
        if x < 0 || width <= 0 || top >= rows.len() || i64::from(y) + i64::from(height) <= 0 {
            continue;
        }
        let image = &placement.image;
        let text = [format!("[image {}x{}]", image.width, image.height), "[image]".into(), "\u{2592}".repeat(width as usize)]
            .into_iter().find(|text| text.chars().count() as i64 <= width).unwrap();
        let span = x as usize..x as usize + text.chars().count();
        if rows[top].line.cells[span.clone()].iter().all(|cell| cell.text == 0 && cell.wide == Wide::Narrow) {
            let line = &mut rows.to_mut()[top].line;
            for (at, char) in span.zip(text.chars()) {
                line.cells[at].text = u32::from(char);
            }
        }
    }
    if placements.iter().any(|placement| placement.at == At::Virtual) {
        for y in 0..rows.len() {
            let line = &rows[y].line;
            let placeholders: Vec<usize> = (0..line.cells.len()).filter(|x| line.cells[*x].text != 0 && line.text(line.cells[*x]).starts_with('\u{10EEEE}')).collect();
            if !placeholders.is_empty() {
                let line = &mut rows.to_mut()[y].line;
                for x in placeholders {
                    let bg = line.attr(line.cells[x]).style.bg;
                    line.erase(x..x + 1, bg);
                }
                line.compact();
            }
        }
    }
}

pub(crate) fn degraded<'a>(snapshot: &'a Snapshot, target: &Target, palette: &[(u8, u8, u8); 256]) -> Shown<'a> {
    let mut buffers = [Cow::Borrowed(&snapshot.buffers[0]), Cow::Borrowed(&snapshot.buffers[1])];
    let mut placements = [Cow::Borrowed(&snapshot.placements[0]), Cow::Borrowed(&snapshot.placements[1])];
    for (buffer, kept) in placements.iter_mut().enumerate() {
        if !target.graphics {
            if !kept.is_empty() {
                label(snapshot, buffer, &mut buffers[buffer]);
                *kept = Cow::Owned(Vec::new());
            }
        } else if kept.iter().any(|placement| !snapshot.images.contains_key(&placement.image.hash)) {
            kept.to_mut().retain(|placement| snapshot.images.contains_key(&placement.image.hash));
        }
    }
    for (buffer, rows) in snapshot.buffers.iter().enumerate() {
        for y in 0..rows.len() {
            if let Some(line) = degrade_line(&buffers[buffer][y].line, target, palette) {
                buffers[buffer].to_mut()[y].line = line;
            }
        }
    }
    let mut frame = snapshot.frame.clone();
    let cols = usize::from(snapshot.frame.display.cols);
    // A row as `Line::new` makes it, without an identity.
    let blank = |row: &Row| {
        let line = &row.line;
        (row.id, row.version) == (0, 0) && !line.wrapped && line.attrs.is_empty() && line.clusters.is_empty() && line.cells.len() == cols && line.used() == 0
    };
    if !target.alternate && (frame.display.alt || !buffers[1].iter().all(blank)) {
        if frame.display.alt {
            buffers.swap(0, 1);
            placements.swap(0, 1);
        }
        let rows = buffers[1].len();
        buffers[1] = Cow::Owned((0..rows).map(|_| Row { id: 0, version: 0, line: Line::new(cols, Color::Default) }).collect());
        placements[1] = Cow::Owned(Vec::new());
        frame.display.alt = false;
    }
    frame.display = degrade_display(&frame.display, target);
    Shown { frame, buffers, meta: degrade_meta(&snapshot.meta, target), placements }
}

/// A style as the target shows it.
fn degrade_style(style: &Style, target: &Target, palette: &[(u8, u8, u8); 256]) -> Style {
    let kind = style.flags >> 8 & 7;
    let semantic = if target.prompts { flag::SEMANTIC } else { 0 };
    let mut flags = style.flags & (target.flags & !flag::SEMANTIC | semantic) & !flag::UNDERLINE;
    if target.flags & flag::UNDERLINE != 0 && kind != 0 {
        flags |= if target.underlines { kind } else { 1 } << 8;
    }
    Style {
        fg: color(style.fg, target, palette),
        bg: color(style.bg, target, palette),
        underline_color: if target.underline_color { color(style.underline_color, target, palette) } else { Color::Default },
        flags,
    }
}

/// A line as the target shows it; None when it shows it as it is.
fn degrade_line(line: &Line, target: &Target, palette: &[(u8, u8, u8); 256]) -> Option<Line> {
    let attrs = line.attrs.iter().any(|attr| degrade_style(&attr.style, target, palette) != attr.style || attr.link.is_some() && !target.links);
    // Cells that may need a look: clusters, code points past Latin-1, wide characters (for a target that does not
    // cluster), spacers (for one without them); the rest show as they are.
    let text = if target.clusters { 0 } else { CLUSTER | !0xFF };
    let wide = if target.clusters { 0 } else { rest(0, Wide::Tail) | rest(0, Wide::Spacer) } | if target.spacer { 0 } else { rest(0, Wide::Spacer) };
    let look = |word: &[u32; 2]| word[0] & text != 0 || word[1] & wide != 0;
    let cells = crate::vector::any(words(&line.cells), [text, wide])
        && words(&line.cells).iter().enumerate().any(|(x, word)| look(word) && (!target.spacer && line.cells[x].wide == Wide::Spacer || cell(line, x, target).is_some()));
    let mark = !target.prompts && line.prompt != Prompt::None;
    if !attrs && !cells && !mark {
        return None;
    }
    let mut line = line.clone();
    if !target.prompts {
        line.prompt = Prompt::None;
    }
    for attr in &mut line.attrs {
        attr.style = degrade_style(&attr.style, target, palette);
        if !target.links {
            attr.link = None;
        }
    }
    if !target.clusters {
        for x in 0..line.cells.len() {
            match cell(&line, x, target) {
                Some(Fix::Split(parts)) => {
                    // Two narrow ones in a wide cell (a flag, for a target whose regional indicators are narrow).
                    let cell = line.cells[x];
                    for (at, part) in parts.iter().enumerate() {
                        line.cells[x + at] = Cell { text: part[0], wide: Wide::Narrow, ..cell };
                        part[1..].iter().for_each(|point| line.join(x + at, *point));
                    }
                }
                Some(Fix::Text(text)) => line.cells[x].text = text,
                None => {}
            }
        }
    }
    if !target.spacer {
        for x in 0..line.cells.len() {
            if line.cells[x].wide == Wide::Spacer {
                let bg = line.attr(line.cells[x]).style.bg;
                line.erase(x..x + 1, bg);
            }
        }
    }
    line.compact();
    Some(line)
}

/// What a target that does not cluster shows of cell `x` when not its text: its two narrow parts, or another code point.
enum Fix {
    Split(Vec<Vec<u32>>),
    Text(u32),
}

fn cell(line: &Line, x: usize, target: &Target) -> Option<Fix> {
    let (cell, wcwidth) = (line.cells[x], target.wcwidth);
    let wide = usize::from(cell.wide == Wide::Wide) + 1;
    if cell.text == 0 || cell.wide == Wide::Tail || cell.text & CLUSTER == 0 && crate::unicode::width(cell.text, wcwidth) == wide {
        return None;
    }
    // The cells the target makes of the text: each code point with a width starts one, zero-width ones join.
    let mut parts: Vec<Vec<u32>> = Vec::new();
    for point in line.text(cell).chars().map(u32::from) {
        match parts.last_mut() {
            Some(part) if crate::unicode::width(point, wcwidth) == 0 => part.push(point),
            _ => parts.push(vec![point]),
        }
    }
    let widths: Vec<usize> = parts.iter().map(|part| crate::unicode::width(part[0], wcwidth)).collect();
    if widths == [wide] {
        return None;
    }
    if widths == [1, 1] && wide == 2 && x + 1 < line.cells.len() {
        return Some(Fix::Split(parts));
    }
    // The first code point when it has the cell's width and is not half of a flag, else a replacement character of
    // that width.
    let first = parts[0][0];
    let fits = crate::unicode::width(first, wcwidth) == wide && !crate::unicode::REGIONAL.contains(&first);
    Some(Fix::Text(if fits { first } else if wide == 2 { 0xFF1F } else { 0xFFFD }))
}

/// The display as the target shows it: modes it does not keep at their defaults, its cursor shape.
fn degrade_display(display: &Display, target: &Target) -> Display {
    let (mut display, defaults) = (display.clone(), Modes { alt_esc: true, ..Modes::default() });
    let keep = |bit: u32| target.modes & bit != 0;
    let m = &mut display.modes;
    for (bit, field, default) in [
        (MODE_CURSOR_KEYS, &mut m.cursor_keys, defaults.cursor_keys), (MODE_KEYPAD, &mut m.keypad, defaults.keypad),
        (MODE_BACKARROW, &mut m.backarrow, defaults.backarrow), (MODE_ALT_ESC, &mut m.alt_esc, defaults.alt_esc),
        (MODE_PASTE, &mut m.bracketed_paste, defaults.bracketed_paste), (MODE_FOCUS, &mut m.focus, defaults.focus),
        (MODE_OTHER_KEYS, &mut m.modify_other_keys, defaults.modify_other_keys), (MODE_REVERSE, &mut m.reverse, defaults.reverse),
        (MODE_SYNC, &mut m.sync, defaults.sync), (MODE_SCROLL, &mut m.alternate_scroll, true), (MODE_SHIFT, &mut m.shift, false),
        (MODE_PASTE_EVENTS, &mut m.paste_events, false), (MODE_NUMLOCK, &mut m.numlock, true),
    ] {
        if !keep(bit) {
            *field = default;
        }
    }
    if !keep(MODE_MOUSE) {
        (m.mouse, m.mouse_format) = (MouseEvents::None, MouseFormat::X10);
    }
    if !target.pixels && m.mouse_format == MouseFormat::SgrPixels {
        m.mouse_format = MouseFormat::Sgr;
    }
    if !keep(MODE_KITTY) {
        m.kitty = 0;
    }
    if !keep(MODE_VISIBLE) {
        display.visible = true;
    }
    if !target.cursor_shape {
        (display.shape, display.blink) = (Shape::Block, true);
    }
    if !target.prompts {
        (display.semantic, display.click) = (Semantic::Output, Click::None);
    }
    if !target.pointer {
        display.pointer = Pointer::Text;
    }
    display
}

/// The meta as the target shows it: texts it keeps (cut to its limit), the others empty; colors when it has a palette.
fn degrade_meta(meta: &Meta, target: &Target) -> Meta {
    let clear = |keep: bool, text: &String| if keep { text.chars().take(target.title_limit).collect() } else { String::new() };
    let mut out = Meta { title: clear(target.title, &meta.title), icon: clear(target.icon, &meta.icon), cwd: clear(target.cwd, &meta.cwd), ..meta.clone() };
    if !target.palette {
        (out.palette, out.foreground, out.background, out.cursor) = (Vec::new(), None, None, None);
    }
    if !target.drops {
        out.drops = None;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cell::{CLUSTER, Cell, Wide};

    #[test]
    fn degrade_line_does_not_panic_splitting_wide_cluster_at_last_column() {
        let mut line = Line::new(4, Color::Default);
        line.clusters.push("\u{1F1FA}\u{1F1F8}".into());
        // Hostile/corrupt last cell claiming Wide without a trailing Tail cell.
        line.cells[3] = Cell { text: CLUSTER, attr: 0, wide: Wide::Wide };
        let target = Target { clusters: false, ..Target::FULL };
        let degraded = degrade_line(&line, &target, &[(0, 0, 0); 256]);
        assert_eq!(degraded.as_ref().map_or(line.cells.len(), |l| l.cells.len()), 4);
    }
}
