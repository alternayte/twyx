//! The cell grid a client draws, and the frames a holder publishes.

use std::marker::PhantomData;

use bitflags::bitflags;
use serde::de::{self, SeqAccess, Visitor};
use serde::ser::SerializeTuple;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A colour as the pane's screen shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Colour {
    /// The terminal's default for the role the cell uses.
    Default,
    /// One of the 256 palette colours.
    Palette(u8),
    Rgb {
        r: u8,
        g: u8,
        b: u8,
    },
}

bitflags! {
    /// Cell attributes that are a yes or a no.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Attrs: u16 {
        const BOLD = 1 << 0;
        const DIM = 1 << 1;
        const ITALIC = 1 << 2;
        const BLINK = 1 << 3;
        const REVERSE = 1 << 4;
        const HIDDEN = 1 << 5;
        const STRIKE = 1 << 6;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

/// One cell of the grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    /// One grapheme cluster. Empty for the spacer after a wide cell.
    pub text: String,
    pub fg: Colour,
    pub bg: Colour,
    pub attrs: Attrs,
    pub underline: Underline,
    pub underline_colour: Option<Colour>,
    /// Index into the sent link table.
    pub link: Option<u32>,
}

impl Cell {
    pub fn blank() -> Self {
        Self {
            text: " ".to_owned(),
            fg: Colour::Default,
            bg: Colour::Default,
            attrs: Attrs::empty(),
            underline: Underline::None,
            underline_colour: None,
            link: None,
        }
    }
}

impl Default for Cell {
    fn default() -> Self {
        Self::blank()
    }
}

/// How the cursor looks, as the pane chose it with DECSCUSR.
///
/// Frame bodies are postcard, which numbers the variants, and a holder keeps
/// speaking the protocol it started with: a new shape only ever goes at the
/// end. Inside a body's screen only the first three go on the wire, which
/// every client reads; the full shape follows the body (see [`Frame`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CursorShape {
    /// A steady block.
    Block,
    /// A steady bar.
    Beam,
    /// A steady underline.
    Underline,
    /// Since holder protocol minor 6.
    BlinkingBlock,
    /// Since holder protocol minor 6.
    BlinkingBeam,
    /// Since holder protocol minor 6.
    BlinkingUnderline,
    /// The pane never chose a shape, or asked for the default again: the
    /// client shows the cursor its own terminal or theme sets. Since holder
    /// protocol minor 6.
    Default,
}

impl CursorShape {
    /// The DECSCUSR parameter that selects this shape: `CSI n SP q`.
    pub fn decscusr(self) -> u8 {
        match self {
            Self::Default => 0,
            Self::BlinkingBlock => 1,
            Self::Block => 2,
            Self::BlinkingUnderline => 3,
            Self::Underline => 4,
            Self::BlinkingBeam => 5,
            Self::Beam => 6,
        }
    }

    /// Whether the pane asked for a blinking cursor.
    pub fn blinking(self) -> bool {
        matches!(
            self,
            Self::BlinkingBlock | Self::BlinkingBeam | Self::BlinkingUnderline
        )
    }

    /// The nearest shape a client from before holder protocol minor 6
    /// knows: the same form, steady, and a block for the default, which is
    /// what those clients always drew.
    pub fn steady(self) -> Self {
        match self {
            Self::Block | Self::BlinkingBlock | Self::Default => Self::Block,
            Self::Beam | Self::BlinkingBeam => Self::Beam,
            Self::Underline | Self::BlinkingUnderline => Self::Underline,
        }
    }

    fn serialize_steady<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.steady().serialize(serializer)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub col: u16,
    pub row: u16,
    /// Written as its steady form, which any client reads; a frame or
    /// snapshot body carries the full shape after its last field.
    #[serde(serialize_with = "CursorShape::serialize_steady")]
    pub shape: CursorShape,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MouseMode {
    #[default]
    Off,
    Click,
    Drag,
    Motion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MouseEncoding {
    #[default]
    X10,
    Utf8,
    Sgr,
    Urxvt,
    SgrPixels,
}

/// The terminal modes that change how input is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Modes {
    pub bracketed_paste: bool,
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub focus_events: bool,
    pub mouse: MouseMode,
    pub mouse_encoding: MouseEncoding,
    /// Kitty keyboard protocol flags, bits 0 to 4.
    pub kitty_keyboard: u8,
    pub alt_screen: bool,
    pub insert: bool,
    pub reverse_video: bool,
}

/// The cells of one row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub cells: Vec<Cell>,
}

/// A row that changed since the previous frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowUpdate {
    pub row: u16,
    pub cells: Vec<Cell>,
}

/// The parts of a pane's screen that a client draws.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screen {
    pub cols: u16,
    pub rows: u16,
    pub cursor: Cursor,
    pub modes: Modes,
    pub title: String,
}

/// Where a pane's viewport is in its history, and how the wheel scrolls
/// it. A body carries it after the cursor's full shape, since holder
/// protocol minor 7; a body from an older holder ends before it and reads
/// as the default, a viewport at the bottom.
#[derive(Debug, Clone, Copy, Eq, Serialize, Deserialize)]
pub struct Viewport {
    /// Lines the viewport is scrolled up from the live screen; zero at the
    /// bottom.
    pub up: u32,
    /// Alternate scroll (DECSET 1007): on the alternate screen the wheel
    /// sends the pane arrow keys. On unless the pane turned it off.
    pub alternate_scroll: bool,
    /// Whether the body carried a viewport at all, so its holder scrolls it
    /// without copy mode. Not on the wire: set where a body is read, and
    /// false for a body from a holder before minor 7, which a daemon
    /// adopted after an upgrade.
    #[serde(skip)]
    pub scrolls: bool,
}

/// Equal on the wire: whether a body carried the viewport is not part of it.
impl PartialEq for Viewport {
    fn eq(&self, other: &Self) -> bool {
        (self.up, self.alternate_scroll) == (other.up, other.alternate_scroll)
    }
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            up: 0,
            alternate_scroll: true,
            scrolls: false,
        }
    }
}

/// What copy mode tells the user besides where its cursor is: where the
/// last search stands and a note on the last copy mode key. Empty outside
/// copy mode. Since holder protocol minor 8.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CopyStatus {
    /// The search's matches: the one the copy cursor is on, counted from
    /// the oldest and from one, zero when it is on none, and how many there
    /// are. `None` when there is no search.
    pub matches: Option<(u32, u32)>,
    /// A short note on the last copy mode key, such as "no match".
    pub note: Option<String>,
}

impl CopyStatus {
    /// The status as one short line, such as `3/17` or `no match`; empty
    /// when there is nothing to say.
    pub fn line(&self) -> String {
        let count = match self.matches {
            Some((_, 0)) | None => None,
            Some((0, total)) => Some(format!("{total} matches")),
            Some((at, total)) => Some(format!("{at}/{total}")),
        };
        match (count, &self.note) {
            (Some(count), Some(note)) => format!("{count} · {note}"),
            (Some(count), None) => count,
            (None, Some(note)) => note.clone(),
            (None, None) => String::new(),
        }
    }
}

/// What a holder publishes after output settles.
///
/// The daemon relays a body to every client undecoded, whatever build the
/// client is, and a postcard decoder reads the fields it knows and ignores
/// what follows them. So a body only ever grows at its end: after the
/// fields comes the cursor's full shape, since holder protocol minor 6,
/// then the [`Viewport`], since minor 7, then the [`CopyStatus`] and
/// whether the holder selects, both since minor 8, then the fresh lines,
/// since minor 9. A client from before
/// reads the steady shape in the screen; a body from an older holder ends
/// early and keeps that shape, a viewport at the bottom, no copy status
/// and no selecting. Anything added later goes after the fresh lines and is
/// read the same way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub seq: u64,
    pub screen: Screen,
    /// The rows whose cells differ from the previous frame.
    pub changed: Vec<RowUpdate>,
    /// Link targets first named by this frame.
    pub links: Vec<(u32, String)>,
    /// Lines of history kept above the live screen.
    pub scrollback: u32,
    pub viewport: Viewport,
    pub copy: CopyStatus,
    /// Whether the pane's holder keeps the mouse selection, so a client
    /// sends it [`crate::holder::SelectAction`]s. False in a body from a
    /// holder before minor 8.
    pub selects: bool,
    /// Lines of output that came since the viewport left the live screen
    /// and are still below it. Since holder protocol minor 9.
    pub fresh_lines: u32,
}

/// A complete screen, for a consumer that fell behind. Its body grows at
/// its end as a [`Frame`]'s does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub seq: u64,
    pub screen: Screen,
    pub rows: Vec<Row>,
    pub links: Vec<(u32, String)>,
    pub scrollback: u32,
    pub viewport: Viewport,
    pub copy: CopyStatus,
    /// As [`Frame::selects`].
    pub selects: bool,
    /// As [`Frame::fresh_lines`].
    pub fresh_lines: u32,
}

/// The fields of a frame body as protocol 1.0 has them.
#[derive(Serialize, Deserialize)]
#[serde(remote = "Frame")]
struct FrameFields {
    seq: u64,
    screen: Screen,
    changed: Vec<RowUpdate>,
    links: Vec<(u32, String)>,
    scrollback: u32,
    #[serde(skip)]
    viewport: Viewport,
    #[serde(skip)]
    copy: CopyStatus,
    #[serde(skip)]
    selects: bool,
    #[serde(skip)]
    fresh_lines: u32,
}

/// The fields of a snapshot body as protocol 1.0 has them.
#[derive(Serialize, Deserialize)]
#[serde(remote = "Snapshot")]
struct SnapshotFields {
    seq: u64,
    screen: Screen,
    rows: Vec<Row>,
    links: Vec<(u32, String)>,
    scrollback: u32,
    #[serde(skip)]
    viewport: Viewport,
    #[serde(skip)]
    copy: CopyStatus,
    #[serde(skip)]
    selects: bool,
    #[serde(skip)]
    fresh_lines: u32,
}

/// A body whose fields are followed by what later minors added.
trait Body: Sized {
    fn cursor(&mut self) -> &mut Cursor;
    fn shape(&self) -> CursorShape;
    fn viewport(&self) -> Viewport;
    fn set_viewport(&mut self, viewport: Viewport);
    fn copy(&self) -> &CopyStatus;
    fn set_copy(&mut self, copy: CopyStatus);
    fn selects(&self) -> bool;
    fn set_selects(&mut self, selects: bool);
    fn fresh_lines(&self) -> u32;
    fn set_fresh_lines(&mut self, lines: u32);
    fn serialize_fields<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>;
    fn deserialize_fields<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>;
}

impl Body for Frame {
    fn cursor(&mut self) -> &mut Cursor {
        &mut self.screen.cursor
    }
    fn shape(&self) -> CursorShape {
        self.screen.cursor.shape
    }
    fn viewport(&self) -> Viewport {
        self.viewport
    }
    fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
    }
    fn copy(&self) -> &CopyStatus {
        &self.copy
    }
    fn set_copy(&mut self, copy: CopyStatus) {
        self.copy = copy;
    }
    fn selects(&self) -> bool {
        self.selects
    }
    fn set_selects(&mut self, selects: bool) {
        self.selects = selects;
    }
    fn fresh_lines(&self) -> u32 {
        self.fresh_lines
    }
    fn set_fresh_lines(&mut self, lines: u32) {
        self.fresh_lines = lines;
    }
    fn serialize_fields<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        FrameFields::serialize(self, serializer)
    }
    fn deserialize_fields<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        FrameFields::deserialize(deserializer)
    }
}

impl Body for Snapshot {
    fn cursor(&mut self) -> &mut Cursor {
        &mut self.screen.cursor
    }
    fn shape(&self) -> CursorShape {
        self.screen.cursor.shape
    }
    fn viewport(&self) -> Viewport {
        self.viewport
    }
    fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
    }
    fn copy(&self) -> &CopyStatus {
        &self.copy
    }
    fn set_copy(&mut self, copy: CopyStatus) {
        self.copy = copy;
    }
    fn selects(&self) -> bool {
        self.selects
    }
    fn set_selects(&mut self, selects: bool) {
        self.selects = selects;
    }
    fn fresh_lines(&self) -> u32 {
        self.fresh_lines
    }
    fn set_fresh_lines(&mut self, lines: u32) {
        self.fresh_lines = lines;
    }
    fn serialize_fields<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        SnapshotFields::serialize(self, serializer)
    }
    fn deserialize_fields<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        SnapshotFields::deserialize(deserializer)
    }
}

struct Fields<'a, T>(&'a T);

impl<T: Body> Serialize for Fields<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize_fields(serializer)
    }
}

struct Owned<T>(T);

impl<'de, T: Body> Deserialize<'de> for Owned<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize_fields(deserializer).map(Self)
    }
}

fn serialize_body<T: Body, S: Serializer>(body: &T, serializer: S) -> Result<S::Ok, S::Error> {
    let mut tuple = serializer.serialize_tuple(6)?;
    tuple.serialize_element(&Fields(body))?;
    tuple.serialize_element(&body.shape())?;
    tuple.serialize_element(&body.viewport())?;
    tuple.serialize_element(body.copy())?;
    tuple.serialize_element(&body.selects())?;
    tuple.serialize_element(&body.fresh_lines())?;
    tuple.end()
}

struct BodyVisitor<T>(PhantomData<T>);

impl<'de, T: Body> Visitor<'de> for BodyVisitor<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a frame or snapshot body")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<T, A::Error> {
        let Owned(mut body) = seq
            .next_element::<Owned<T>>()?
            .ok_or_else(|| de::Error::invalid_length(0, &self))?;
        // A body from a holder before minor 6 ends after its fields, which
        // postcard reports as an error, not as the end of the sequence.
        if let Ok(Some(shape)) = seq.next_element::<CursorShape>() {
            body.cursor().shape = shape;
            // So does a body from a holder before minor 7, after the shape.
            if let Ok(Some(viewport)) = seq.next_element::<Viewport>() {
                body.set_viewport(Viewport {
                    scrolls: true,
                    ..viewport
                });
                // And one before minor 8, after the viewport.
                if let Ok(Some(copy)) = seq.next_element::<CopyStatus>() {
                    body.set_copy(copy);
                }
                if let Ok(Some(selects)) = seq.next_element::<bool>() {
                    body.set_selects(selects);
                }
                // And one before minor 9, after whether it selects.
                if let Ok(Some(lines)) = seq.next_element::<u32>() {
                    body.set_fresh_lines(lines);
                }
            }
        }
        Ok(body)
    }
}

fn deserialize_body<'de, T: Body, D: Deserializer<'de>>(deserializer: D) -> Result<T, D::Error> {
    deserializer.deserialize_tuple(6, BodyVisitor(PhantomData))
}

impl Serialize for Frame {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_body(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Frame {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_body(deserializer)
    }
}

impl Serialize for Snapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_body(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Snapshot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_body(deserializer)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;
    use crate::wire;

    /// The shapes as protocol 1.0 had them.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    enum OldShape {
        Block,
        Beam,
        Underline,
    }

    /// The types of a frame body as a client from before minor 6 has them.
    #[derive(Debug, Serialize, Deserialize)]
    struct OldCursor {
        col: u16,
        row: u16,
        shape: OldShape,
        visible: bool,
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct OldScreen {
        cols: u16,
        rows: u16,
        cursor: OldCursor,
        modes: Modes,
        title: String,
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct OldFrame {
        seq: u64,
        screen: OldScreen,
        changed: Vec<RowUpdate>,
        links: Vec<(u32, String)>,
        scrollback: u32,
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct OldSnapshot {
        seq: u64,
        screen: OldScreen,
        rows: Vec<Row>,
        links: Vec<(u32, String)>,
        scrollback: u32,
    }

    fn screen(shape: CursorShape) -> Screen {
        Screen {
            cols: 2,
            rows: 1,
            cursor: Cursor {
                col: 1,
                row: 0,
                shape,
                visible: true,
            },
            modes: Modes {
                reverse_video: true,
                ..Modes::default()
            },
            title: "nvim".to_owned(),
        }
    }

    fn frame(shape: CursorShape) -> Frame {
        Frame {
            seq: 3,
            screen: screen(shape),
            changed: vec![RowUpdate {
                row: 0,
                cells: vec![Cell::blank(), Cell::blank()],
            }],
            links: vec![(1, "https://example.com".to_owned())],
            scrollback: 9,
            viewport: Viewport::default(),
            copy: CopyStatus::default(),
            selects: false,
            fresh_lines: 0,
        }
    }

    fn snapshot(shape: CursorShape) -> Snapshot {
        Snapshot {
            seq: 4,
            screen: screen(shape),
            rows: vec![Row {
                cells: vec![Cell::blank(), Cell::blank()],
            }],
            links: Vec::new(),
            scrollback: 2,
            viewport: Viewport::default(),
            copy: CopyStatus::default(),
            selects: false,
            fresh_lines: 0,
        }
    }

    const SHAPES: [CursorShape; 7] = [
        CursorShape::Block,
        CursorShape::Beam,
        CursorShape::Underline,
        CursorShape::BlinkingBlock,
        CursorShape::BlinkingBeam,
        CursorShape::BlinkingUnderline,
        CursorShape::Default,
    ];

    fn old(shape: CursorShape) -> OldShape {
        match shape.steady() {
            CursorShape::Beam => OldShape::Beam,
            CursorShape::Underline => OldShape::Underline,
            _ => OldShape::Block,
        }
    }

    #[test]
    fn a_body_carries_every_cursor_shape() {
        for shape in SHAPES {
            let body = wire::encode_body(&frame(shape)).expect("encode");
            assert_eq!(
                wire::decode_body::<Frame>(&body).expect("decode"),
                frame(shape)
            );
            let body = wire::encode_body(&snapshot(shape)).expect("encode");
            assert_eq!(
                wire::decode_body::<Snapshot>(&body).expect("decode"),
                snapshot(shape)
            );
        }
    }

    #[test]
    fn a_client_from_before_minor_6_reads_a_body_with_the_steady_shape() {
        for shape in SHAPES {
            let body = wire::encode_body(&frame(shape)).expect("encode");
            let read: OldFrame = wire::decode_body(&body).expect("an old client reads it");
            assert_eq!(read.screen.cursor.shape, old(shape), "{shape:?}");
            assert_eq!((read.seq, read.scrollback), (3, 9));
            assert_eq!(read.links, frame(shape).links);
            let body = wire::encode_body(&snapshot(shape)).expect("encode");
            let read: OldSnapshot = wire::decode_body(&body).expect("an old client reads it");
            assert_eq!(read.screen.cursor.shape, old(shape), "{shape:?}");
            assert_eq!(read.rows, snapshot(shape).rows);
        }
    }

    #[test]
    fn a_body_from_a_holder_before_minor_6_keeps_its_shape() {
        let to_old = |shape: CursorShape| OldScreen {
            cols: 2,
            rows: 1,
            cursor: OldCursor {
                col: 1,
                row: 0,
                shape: old(shape),
                visible: true,
            },
            modes: screen(shape).modes,
            title: "nvim".to_owned(),
        };
        for shape in [
            CursorShape::Block,
            CursorShape::Beam,
            CursorShape::Underline,
        ] {
            let body = wire::encode_body(&OldFrame {
                seq: 3,
                screen: to_old(shape),
                changed: frame(shape).changed,
                links: frame(shape).links,
                scrollback: 9,
            })
            .expect("encode");
            assert_eq!(
                wire::decode_body::<Frame>(&body).expect("decode"),
                frame(shape)
            );
            let body = wire::encode_body(&OldSnapshot {
                seq: 4,
                screen: to_old(shape),
                rows: snapshot(shape).rows,
                links: Vec::new(),
                scrollback: 2,
            })
            .expect("encode");
            assert_eq!(
                wire::decode_body::<Snapshot>(&body).expect("decode"),
                snapshot(shape)
            );
        }
    }

    #[test]
    fn a_body_from_a_later_minor_reads_up_to_what_this_build_knows() {
        let mut body = wire::encode_body(&frame(CursorShape::BlinkingBeam)).expect("encode");
        body.extend_from_slice(&[7, 1, 2, 3]);
        assert_eq!(
            wire::decode_body::<Frame>(&body).expect("decode"),
            frame(CursorShape::BlinkingBeam)
        );
    }

    /// A body as a holder of minor 6 writes it: the fields and the shape.
    #[derive(Serialize)]
    struct Minor6<'a>(#[serde(serialize_with = "fields")] &'a Frame, CursorShape);

    fn fields<S: Serializer>(frame: &&Frame, serializer: S) -> Result<S::Ok, S::Error> {
        frame.serialize_fields(serializer)
    }

    #[test]
    fn a_body_carries_the_viewport_and_one_from_before_minor_7_is_at_the_bottom() {
        let scrolled = Frame {
            viewport: Viewport {
                up: 120,
                alternate_scroll: false,
                scrolls: true,
            },
            ..frame(CursorShape::Beam)
        };
        let body = wire::encode_body(&scrolled).expect("encode");
        assert_eq!(wire::decode_body::<Frame>(&body).expect("decode"), scrolled);
        // A client from before minor 7 reads the body up to the shape.
        let read: OldFrame = wire::decode_body(&body).expect("an old client reads it");
        assert_eq!((read.seq, read.scrollback), (3, 9));
        let snapshot = Snapshot {
            viewport: scrolled.viewport,
            ..snapshot(CursorShape::Beam)
        };
        let body = wire::encode_body(&snapshot).expect("encode");
        assert_eq!(
            wire::decode_body::<Snapshot>(&body).expect("decode"),
            snapshot
        );

        let body = wire::encode_body(&Minor6(&scrolled, CursorShape::Beam)).expect("encode");
        let read = wire::decode_body::<Frame>(&body).expect("decode");
        assert_eq!(read.viewport, Viewport::default());
        assert!(
            !read.viewport.scrolls,
            "an older holder has no viewport to scroll"
        );
        assert!(
            read.viewport.alternate_scroll,
            "on unless the pane turned it off"
        );
        assert_eq!(read.screen.cursor.shape, CursorShape::Beam);
    }

    /// A body as a holder of minor 7 writes it: up to the viewport.
    #[derive(Serialize)]
    struct Minor7<'a>(
        #[serde(serialize_with = "fields")] &'a Frame,
        CursorShape,
        Viewport,
    );

    #[test]
    fn a_body_carries_the_copy_status_and_one_from_before_minor_8_has_none() {
        let searching = Frame {
            copy: CopyStatus {
                matches: Some((3, 17)),
                note: Some("no prompt marks".to_owned()),
            },
            ..frame(CursorShape::Block)
        };
        let body = wire::encode_body(&searching).expect("encode");
        assert_eq!(
            wire::decode_body::<Frame>(&body).expect("decode"),
            searching
        );
        // A client from before minor 8 reads the body up to the viewport.
        let read: OldFrame = wire::decode_body(&body).expect("an old client reads it");
        assert_eq!((read.seq, read.scrollback), (3, 9));

        let older = Minor7(&searching, CursorShape::Block, Viewport::default());
        let body = wire::encode_body(&older).expect("encode");
        let read = wire::decode_body::<Frame>(&body).expect("decode");
        assert_eq!(read.copy, CopyStatus::default());
        assert_eq!(read.changed, searching.changed);
    }

    #[test]
    fn the_copy_status_reads_as_a_count_and_a_note() {
        let status = |matches, note: Option<&str>| {
            CopyStatus {
                matches,
                note: note.map(str::to_owned),
            }
            .line()
        };
        assert_eq!(status(None, None), "");
        assert_eq!(status(Some((3, 17)), None), "3/17");
        assert_eq!(status(Some((0, 4)), None), "4 matches");
        assert_eq!(status(Some((0, 0)), Some("no match")), "no match");
        assert_eq!(
            status(Some((1, 2)), Some("search wrapped")),
            "1/2 · search wrapped"
        );
    }

    #[test]
    fn a_body_says_its_holder_selects_and_one_from_before_minor_8_does_not() {
        let selecting = Frame {
            selects: true,
            fresh_lines: 0,
            viewport: Viewport {
                up: 4,
                alternate_scroll: true,
                scrolls: true,
            },
            ..frame(CursorShape::Block)
        };
        let body = wire::encode_body(&selecting).expect("encode");
        let read = wire::decode_body::<Frame>(&body).expect("decode");
        assert!(read.selects);
        assert_eq!(read, selecting);
        let snapshot = Snapshot {
            selects: true,
            fresh_lines: 0,
            ..snapshot(CursorShape::Block)
        };
        let body = wire::encode_body(&snapshot).expect("encode");
        assert!(
            wire::decode_body::<Snapshot>(&body)
                .expect("decode")
                .selects
        );
        // A client from before minor 8 reads the body up to the shape.
        let body = wire::encode_body(&selecting).expect("encode");
        let read: OldFrame = wire::decode_body(&body).expect("an old client reads it");
        assert_eq!((read.seq, read.scrollback), (3, 9));

        let body = wire::encode_body(&Minor7(&selecting, CursorShape::Block, selecting.viewport))
            .expect("encode");
        let read = wire::decode_body::<Frame>(&body).expect("decode");
        assert!(!read.selects, "an older holder keeps no selection");
        assert_eq!(read.viewport.up, 4);
        assert!(read.viewport.scrolls);
    }
}
