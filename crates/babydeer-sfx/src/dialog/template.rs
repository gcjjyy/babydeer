//! Dialogs in the form that Windows reads them in, `DLGTEMPLATEEX`:
//! <https://learn.microsoft.com/windows/win32/dlgbox/dlgtemplateex>
//!
//! Positions and sizes are in dialog units, a quarter of the average width and an eighth
//! of the height of a letter. So everything grows with the letters.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Text that breaks at the right edge.
    Text,
    /// One line, with "..." where a long path has no room.
    Path,
    /// Text to scroll and to copy.
    LongText,
    Icon,
    Edit,
    Password,
    Button,
    DefaultButton,
    Progress,
}

#[derive(Debug, Clone, Copy)]
pub struct Area {
    pub x: i16,
    pub y: i16,
    pub width: i16,
    pub height: i16,
}

pub const fn area(x: i16, y: i16, width: i16, height: i16) -> Area {
    Area {
        x,
        y,
        width,
        height,
    }
}

#[derive(Debug)]
pub struct Control<'a> {
    pub kind: Kind,
    pub id: u16,
    pub area: Area,
    pub text: &'a str,
}

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_POPUP: u32 = 0x8000_0000;
const WS_CAPTION: u32 = 0x00c0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_EX_CLIENTEDGE: u32 = 0x200;
const DS_CENTER: u32 = 0x800;
const DS_SETFONT: u32 = 0x40;
const DS_FIXEDSYS: u32 = 0x8;
const DS_MODALFRAME: u32 = 0x80;
const SS_ICON: u32 = 0x3;
const SS_NOPREFIX: u32 = 0x80;
const SS_CENTERIMAGE: u32 = 0x200;
const SS_PATHELLIPSIS: u32 = 0x8000;
const ES_MULTILINE: u32 = 0x4;
const ES_PASSWORD: u32 = 0x20;
const ES_AUTOHSCROLL: u32 = 0x80;
const ES_READONLY: u32 = 0x800;
const BS_DEFPUSHBUTTON: u32 = 1;

/// Classes that Windows has numbers for.
const BUTTON: u16 = 0x80;
const EDIT: u16 = 0x81;
const STATIC: u16 = 0x82;

impl Kind {
    fn style(self) -> (u32, u32) {
        match self {
            Kind::Text => (SS_NOPREFIX, 0),
            Kind::Path => (SS_NOPREFIX | SS_PATHELLIPSIS, 0),
            Kind::LongText => (WS_VSCROLL | WS_TABSTOP | ES_MULTILINE | ES_READONLY, 0),
            Kind::Icon => (SS_ICON | SS_CENTERIMAGE, 0),
            Kind::Edit => (WS_TABSTOP | ES_AUTOHSCROLL, WS_EX_CLIENTEDGE),
            Kind::Password => (WS_TABSTOP | ES_AUTOHSCROLL | ES_PASSWORD, WS_EX_CLIENTEDGE),
            Kind::Button => (WS_TABSTOP, 0),
            Kind::DefaultButton => (WS_TABSTOP | BS_DEFPUSHBUTTON, 0),
            Kind::Progress => (0, 0),
        }
    }
}

/// The dialog in memory. It consists of whole DWORDs so that it is aligned like one.
pub fn template(
    title: &str,
    (width, height): (i16, i16),
    (font, points): (&str, u16),
    controls: &[Control<'_>],
) -> Vec<u32> {
    let style = WS_POPUP
        | WS_CAPTION
        | WS_SYSMENU
        | WS_MINIMIZEBOX
        | DS_CENTER
        | DS_SETFONT
        | DS_FIXEDSYS
        | DS_MODALFRAME;
    let mut out = Words::default();
    out.0.extend([1, 0xffff]);
    out.long(0);
    out.long(0);
    out.long(style);
    out.word(controls.len() as u16);
    out.area(area(0, 0, width, height));
    // Neither a menu nor a class of its own.
    out.0.extend([0, 0]);
    out.text(title);
    out.word(points);
    // Weight 400, not italic, any character set.
    out.0.extend([400, 0x0100]);
    out.text(font);
    for control in controls {
        out.align();
        let (style, extended) = control.kind.style();
        out.long(0);
        out.long(extended);
        out.long(WS_CHILD | WS_VISIBLE | style);
        out.area(control.area);
        out.long(control.id.into());
        match control.kind {
            Kind::Text | Kind::Path | Kind::Icon => out.0.extend([0xffff, STATIC]),
            Kind::LongText | Kind::Edit | Kind::Password => out.0.extend([0xffff, EDIT]),
            Kind::Button | Kind::DefaultButton => out.0.extend([0xffff, BUTTON]),
            Kind::Progress => out.text("msctls_progress32"),
        }
        out.text(control.text);
        // No data for its creation.
        out.word(0);
    }
    out.align();
    let pairs = out.0.as_chunks::<2>().0.iter();
    pairs
        .map(|[low, high]| u32::from(*low) | u32::from(*high) << 16)
        .collect()
}

#[derive(Default)]
struct Words(Vec<u16>);

impl Words {
    fn word(&mut self, value: u16) {
        self.0.push(value);
    }

    fn long(&mut self, value: u32) {
        self.0.extend([value as u16, (value >> 16) as u16]);
    }

    fn area(&mut self, area: Area) {
        let numbers = [area.x, area.y, area.width, area.height];
        self.0.extend(numbers.map(i16::cast_unsigned));
    }

    fn text(&mut self, text: &str) {
        self.0.extend(text.encode_utf16().filter(|c| *c != 0));
        self.0.push(0);
    }

    fn align(&mut self) {
        if !self.0.len().is_multiple_of(2) {
            self.0.push(0);
        }
    }
}

/// About how many lines a text needs. Letters of East Asia are twice as wide.
pub fn lines(text: &str, width: i16) -> i16 {
    let room = usize::from(width.unsigned_abs()) * 10 / 37;
    let line = |line: &str| {
        let letters = line.chars().map(|c| if c >= '\u{1100}' { 2 } else { 1 });
        letters.sum::<usize>().div_ceil(room.max(1)).max(1)
    };
    let lines: usize = text.lines().map(line).sum();
    i16::try_from(lines.max(1)).unwrap_or(i16::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_are_aligned() {
        let control = |id, kind, text| Control {
            kind,
            id,
            area: area(1, 2, 3, 4),
            text,
        };
        let controls = [
            control(7, Kind::Text, "ab"),
            control(8, Kind::Progress, ""),
            control(9, Kind::Edit, "한글"),
        ];
        let words = template("Title", (260, 100), ("Segoe UI", 9), &controls);
        assert_eq!(words[0], 0xffff_0001);
        assert_eq!(words[4] & 0xffff, 3, "number of controls");
        // Each number stands four DWORDs and an area behind the beginning of its control.
        for (at, id) in [(0, 7), (1, 8), (2, 9)] {
            let area = [0x0002_0001, 0x0004_0003, id];
            let found = words.windows(3).filter(|w| **w == area).count();
            assert_eq!(found, 1, "control {at}");
        }
    }

    #[test]
    fn long_texts_get_more_lines() {
        assert_eq!(lines("", 212), 1);
        assert_eq!(lines("short", 212), 1);
        assert_eq!(lines("a\n\nb", 212), 3);
        assert!(lines(&"word ".repeat(40), 212) >= 4);
        assert!(lines(&"한글".repeat(40), 212) >= 3);
    }
}
