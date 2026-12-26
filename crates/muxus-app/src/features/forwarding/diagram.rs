//! The picture of a forward (`client/src/components/ForwardDiagram.tsx`): an application,
//! the machine it runs on, the SSH hop, the machine at the far end and what that reaches.
//! Each field of the rule form sits under the machine that uses it; only the hop between
//! the two machines is SSH.
//!
//! The form lays the picture out on twelve columns. A machine takes four of them and an
//! application two; the connectors overlap the nodes by half their width, so an arrow
//! runs from one drawing's middle to the next. From 520 px of width on everything is on
//! one line; below that the two hops stand one above the other with the SSH arrow
//! pointing down between them.

use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::{
    Bounds, Div, Hsla, IntoElement, LineCap, LineJoin, ParentElement, PathBuilder, PathStyle,
    Pixels, Point, SharedString, StrokeOptions, Styled, Window, canvas, div, point, px, relative,
};
use muxus_ui::label::label;
use muxus_ui::theme::{Theme, Tone, fonts, weight};

/// `wideRoute`: the width from which the whole route is on one line.
pub const WIDE_ROUTE: f32 = 520.;

/// A drawing's box (`viewBox="0 0 40 36"`, drawn at its own size).
const DRAWING_WIDTH: f32 = 40.;
const DRAWING_HEIGHT: f32 = 36.;
/// `strokeWidth="1.5"`.
const STROKE: f32 = 1.5;
/// The label under a drawing (`fontSize: 12.5, fontWeight: 550`) on the body line.
const NODE_LABEL_SIZE: f32 = 12.5;
const NODE_LABEL_LINE: f32 = NODE_LABEL_SIZE * 1.5;
/// `gap: 0.625` between a drawing and its label.
const NODE_GAP: f32 = 5.;
/// A node: its drawing, the gap and its label.
pub const NODE_HEIGHT: f32 = DRAWING_HEIGHT + NODE_GAP + NODE_LABEL_LINE;
/// An arrow's own height (`height="12"`); its line runs through the middle.
const ARROW_HEIGHT: f32 = 12.;
/// `mx: 3.75` and `mt: 2.5` of a connector.
const CONNECTOR_INSET: f32 = 30.;
const CONNECTOR_TOP: f32 = 20.;
/// The port over an arrow and the words of the SSH hop (`fontSize: 11.5`).
const ROUTE_TEXT_SIZE: f32 = 11.5;
const ROUTE_TEXT_LINE: f32 = ROUTE_TEXT_SIZE * 1.5;
/// The SSH hop: `height: 38`, and between two rows `my: 1` with the words `pl: 5` to the
/// right of the arrow.
const SSH_LINK_HEIGHT: f32 = 38.;
const SSH_LINK_GAP: f32 = 4.;
const SSH_LINK_PADDING_BOTTOM: f32 = 12.;
const SSH_LINK_ARROW_TOP: f32 = 20.;
const SSH_LINK_MARGIN_Y: f32 = 8.;
const SSH_LINK_PADDING_LEFT: f32 = 40.;
/// The arrow that points down: 32 px long, its middle 19 px left of the row's and 19 px
/// under its top (`width: 32, top: 13, left: calc(50% - 35px)`, turned a quarter).
const DOWN_ARROW_LENGTH: f32 = 32.;
const DOWN_ARROW_LEFT_OF_MIDDLE: f32 = 19.;
const DOWN_ARROW_TOP: f32 = 3.;
/// The lock before "SSH" (`width: 14, height: 14` of a 16-unit drawing).
const LOCK_SIZE: f32 = 14.;

/// What a node of the route shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawing {
    /// A window with a pointer in it: the application that opens the connection.
    Application,
    /// A laptop with a prompt: this computer.
    Laptop,
    /// Two rack units: the SSH server.
    Server,
    /// What the far machine reaches.
    Globe,
}

/// The machine at one end of the SSH hop (`Machine server`).
pub fn machine(server: bool) -> Drawing {
    if server {
        Drawing::Server
    } else {
        Drawing::Laptop
    }
}

/// Where the pen is: a drawing's own units at its place in the window.
struct Pen {
    origin: Point<Pixels>,
    scale: f32,
}

impl Pen {
    fn at(&self, x: f32, y: f32) -> Point<Pixels> {
        point(
            self.origin.x + px(x * self.scale),
            self.origin.y + px(y * self.scale),
        )
    }

    /// A stroke of `width` units; `round` as `strokeLinecap` and `strokeLinejoin` say.
    fn stroke(&self, width: f32, round: bool) -> PathBuilder {
        PathBuilder::stroke(px(width * self.scale)).with_style(PathStyle::Stroke(StrokeOptions {
            line_width: f32::from(px(width * self.scale)),
            line_cap: if round { LineCap::Round } else { LineCap::Butt },
            line_join: if round {
                LineJoin::Round
            } else {
                LineJoin::Miter
            },
            miter_limit: 4.,
        }))
    }

    /// `<rect x y width height rx>`.
    fn rounded_rect(&self, path: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let radii = point(px(r * self.scale), px(r * self.scale));
        path.move_to(self.at(x + r, y));
        path.line_to(self.at(x + w - r, y));
        path.arc_to(radii, px(0.), false, true, self.at(x + w, y + r));
        path.line_to(self.at(x + w, y + h - r));
        path.arc_to(radii, px(0.), false, true, self.at(x + w - r, y + h));
        path.line_to(self.at(x + r, y + h));
        path.arc_to(radii, px(0.), false, true, self.at(x, y + h - r));
        path.line_to(self.at(x, y + r));
        path.arc_to(radii, px(0.), false, true, self.at(x + r, y));
        path.close();
    }

    /// `<ellipse cx cy rx ry>`.
    fn ellipse(&self, path: &mut PathBuilder, cx: f32, cy: f32, rx: f32, ry: f32) {
        let radii = point(px(rx * self.scale), px(ry * self.scale));
        path.move_to(self.at(cx - rx, cy));
        path.arc_to(radii, px(0.), false, true, self.at(cx + rx, cy));
        path.arc_to(radii, px(0.), false, true, self.at(cx - rx, cy));
        path.close();
    }

    /// Straight strokes, each from its first point through the rest.
    fn lines(&self, path: &mut PathBuilder, strokes: &[&[(f32, f32)]]) {
        for stroke in strokes {
            let mut points = stroke.iter();
            if let Some(&(x, y)) = points.next() {
                path.move_to(self.at(x, y));
            }
            for &(x, y) in points {
                path.line_to(self.at(x, y));
            }
        }
    }
}

fn paint(path: PathBuilder, color: Hsla, window: &mut Window) {
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// `Drawing`: one of the four pictures, 40 × 36 px, drawn in the secondary ink with what
/// matters in it in the accent.
pub fn drawing(kind: Drawing, theme: &Theme) -> impl IntoElement {
    let ink = theme.palette.text.secondary;
    let accent = theme.tone_text_color(Tone::Primary);
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, _| {
            let pen = Pen {
                origin: bounds.origin,
                scale: 1.,
            };
            match kind {
                Drawing::Application => paint_application(&pen, ink, accent, window),
                Drawing::Laptop => paint_laptop(&pen, ink, accent, window),
                Drawing::Server => paint_server(&pen, ink, accent, window),
                Drawing::Globe => paint_globe(&pen, ink, window),
            }
        },
    )
    .w(px(DRAWING_WIDTH))
    .h(px(DRAWING_HEIGHT))
    .flex_none()
}

fn paint_application(pen: &Pen, ink: Hsla, accent: Hsla, window: &mut Window) {
    let mut frame = pen.stroke(STROKE, true);
    pen.rounded_rect(&mut frame, 3., 5., 34., 26., 3.);
    // The title bar's line and its three dots.
    pen.lines(
        &mut frame,
        &[
            &[(3., 12.), (37., 12.)],
            &[(8., 8.5), (8.2, 8.5)],
            &[(11.2, 8.5), (11.4, 8.5)],
            &[(14.4, 8.5), (14.6, 8.5)],
        ],
    );
    paint(frame, ink, window);
    let mut text = pen.stroke(STROKE, true);
    pen.lines(
        &mut text,
        &[
            &[(9., 18.), (24., 18.)],
            &[(9., 22.), (19., 22.)],
            &[(9., 26.), (21., 26.)],
        ],
    );
    paint(text, alpha(ink, 0.65), window);
    // The pointer: filled, with a hairline around it.
    let pointer: [(f32, f32); 7] = [
        (25., 20.),
        (32., 23.),
        (29., 24.),
        (31., 27.),
        (29.5, 28.),
        (27.5, 25.),
        (25., 27.),
    ];
    let mut fill = PathBuilder::fill();
    let mut outline = pen.stroke(1., true);
    for path in [&mut fill, &mut outline] {
        pen.lines(path, &[&pointer]);
        path.close();
    }
    paint(fill, accent, window);
    paint(outline, accent, window);
}

fn paint_globe(pen: &Pen, ink: Hsla, window: &mut Window) {
    let mut globe = pen.stroke(STROKE, true);
    pen.ellipse(&mut globe, 20., 18., 14., 14.);
    pen.ellipse(&mut globe, 20., 18., 6.5, 14.);
    globe.move_to(pen.at(8., 11.));
    globe.curve_to(pen.at(32., 11.), pen.at(20., 15.));
    globe.move_to(pen.at(8., 25.));
    globe.curve_to(pen.at(32., 25.), pen.at(20., 21.));
    pen.lines(&mut globe, &[&[(6., 18.), (34., 18.)]]);
    paint(globe, ink, window);
}

fn paint_server(pen: &Pen, ink: Hsla, accent: Hsla, window: &mut Window) {
    for y in [5., 20.] {
        let mut face = PathBuilder::fill();
        pen.rounded_rect(&mut face, 3., y, 34., 11., 2.5);
        paint(face, alpha(ink, 0.06), window);
        let mut unit = pen.stroke(STROKE, true);
        pen.rounded_rect(&mut unit, 3., y, 34., 11., 2.5);
        pen.lines(
            &mut unit,
            &[
                &[(25., y + 4.), (25., y + 7.)],
                &[(28.5, y + 4.), (28.5, y + 7.)],
                &[(32., y + 4.), (32., y + 7.)],
            ],
        );
        paint(unit, ink, window);
        let mut light = PathBuilder::fill();
        pen.ellipse(&mut light, 9., y + 5.5, 1.7, 1.7);
        paint(light, accent, window);
    }
}

fn paint_laptop(pen: &Pen, ink: Hsla, accent: Hsla, window: &mut Window) {
    let corner = point(px(2.), px(2.));
    let mut screen = pen.stroke(STROKE, true);
    screen.move_to(pen.at(5., 27.));
    screen.line_to(pen.at(5., 7.));
    screen.arc_to(corner, px(0.), false, true, pen.at(7., 5.));
    screen.line_to(pen.at(33., 5.));
    screen.arc_to(corner, px(0.), false, true, pen.at(35., 7.));
    screen.line_to(pen.at(35., 27.));
    paint(screen, ink, window);
    let base = |path: &mut PathBuilder| {
        path.move_to(pen.at(1.5, 27.));
        path.line_to(pen.at(15.5, 27.));
        path.line_to(pen.at(17., 28.5));
        path.line_to(pen.at(23., 28.5));
        path.line_to(pen.at(24.5, 27.));
        path.line_to(pen.at(38.5, 27.));
        path.curve_to(pen.at(33.5, 31.), pen.at(37.5, 31.));
        path.line_to(pen.at(6.5, 31.));
        path.curve_to(pen.at(1.5, 27.), pen.at(2.5, 31.));
        path.close();
    };
    let mut fill = PathBuilder::fill();
    base(&mut fill);
    paint(fill, alpha(ink, 0.12), window);
    let mut outline = pen.stroke(STROKE, true);
    base(&mut outline);
    paint(outline, ink, window);
    // The prompt on its screen.
    let mut prompt = pen.stroke(2., true);
    pen.lines(
        &mut prompt,
        &[
            &[(12., 12.), (16., 16.), (12., 20.)],
            &[(20., 20.), (26., 20.)],
        ],
    );
    paint(prompt, accent, window);
}

/// `Arrow`: a line across its box with a head at the right end.
pub fn arrow(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, _| {
            let pen = Pen {
                origin: bounds.origin,
                scale: 1.,
            };
            let width = muxus_ui::zoom::unzoom(bounds.size.width);
            let mut path = pen.stroke(STROKE, true);
            pen.lines(
                &mut path,
                &[
                    &[(0., 6.), (width - 1., 6.)],
                    &[(width - 6., 1.), (width - 1., 6.), (width - 6., 11.)],
                ],
            );
            paint(path, color, window);
        },
    )
    .w_full()
    .h(px(ARROW_HEIGHT))
}

/// The same arrow turned a quarter: it points down, between two rows.
fn down_arrow(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, _| {
            let pen = Pen {
                origin: bounds.origin,
                scale: 1.,
            };
            let length = DOWN_ARROW_LENGTH;
            let mut path = pen.stroke(STROKE, true);
            pen.lines(
                &mut path,
                &[
                    &[(6., 0.), (6., length - 1.)],
                    &[(11., length - 6.), (6., length - 1.), (1., length - 6.)],
                ],
            );
            paint(path, color, window);
        },
    )
    .w(px(ARROW_HEIGHT))
    .h(px(DOWN_ARROW_LENGTH))
}

/// The lock before "SSH".
fn lock(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, _| {
            let pen = Pen {
                origin: bounds.origin,
                scale: LOCK_SIZE / 16.,
            };
            let mut path = pen.stroke(STROKE, false);
            pen.rounded_rect(&mut path, 2.5, 7., 11., 8., 2.);
            path.move_to(pen.at(5., 7.));
            path.line_to(pen.at(5., 4.5));
            let radius = px(3. * pen.scale);
            path.arc_to(point(radius, radius), px(0.), false, true, pen.at(11., 4.5));
            path.line_to(pen.at(11., 7.));
            pen.lines(&mut path, &[&[(8., 10.), (8., 12.)]]);
            paint(path, color, window);
        },
    )
    .size(px(LOCK_SIZE))
    .flex_none()
}

/// `Node`: a drawing with its name under it, both in the middle of the node's columns.
fn node(theme: &Theme, name: impl Into<SharedString>, kind: Drawing) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(NODE_GAP))
        .min_w_0()
        .child(drawing(kind, theme))
        .child(
            div().max_w_full().min_w_0().flex().child(
                label(name)
                    .size(NODE_LABEL_SIZE)
                    .weight(weight::EMPHASIS)
                    .line_height(NODE_LABEL_LINE)
                    .color(theme.palette.text.primary),
            ),
        )
}

/// The connector of a hop: the arrow, and over it the port once it is one.
fn connector(theme: &Theme, port: Option<SharedString>) -> Div {
    let mut connector = div()
        .relative()
        .mx(px(CONNECTOR_INSET))
        .mt(px(CONNECTOR_TOP))
        .child(arrow(theme.palette.text.disabled));
    if let Some(port) = port {
        connector = connector.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(relative(1.))
                .flex()
                .justify_center()
                .child(route_text(
                    port,
                    weight::REGULAR,
                    theme.palette.text.secondary,
                )),
        );
    }
    connector
}

fn route_text(content: impl Into<SharedString>, weight: f32, color: Hsla) -> impl IntoElement {
    label(content)
        .family(fonts::MONO)
        .size(ROUTE_TEXT_SIZE)
        .weight(weight)
        .line_height(ROUTE_TEXT_LINE)
        .color(color)
        .no_truncate()
}

/// A share of the twelve columns: from line `start` to line `end` (`gridColumn`).
fn columns(element: Div, start: f32, end: f32) -> Div {
    element
        .absolute()
        .top_0()
        .left(relative((start - 1.) / 12.))
        .w(relative((end - start) / 12.))
}

/// One hop of the route and the names of its two ends.
#[derive(Clone, Debug, PartialEq)]
pub struct Hop {
    pub from: SharedString,
    pub from_drawing: Drawing,
    pub to: SharedString,
    pub to_drawing: Drawing,
    /// `:8080` over the arrow.
    pub port: Option<SharedString>,
}

/// `ForwardHop` on a line of its own: its two ends over the halves of the box, the arrow
/// between their middles.
pub fn hop_row(theme: &Theme, hop: Hop) -> Div {
    div()
        .relative()
        .w_full()
        .h(px(NODE_HEIGHT))
        .child(columns(node(theme, hop.from, hop.from_drawing), 1., 7.))
        .child(columns(div(), 4., 10.).child(connector(theme, hop.port)))
        .child(columns(node(theme, hop.to, hop.to_drawing), 7., 13.))
}

/// `SshLink` between two rows: the arrow points down and the words stand to its right.
pub fn ssh_link_row(theme: &Theme) -> Div {
    let accent = theme.tone_text_color(Tone::Primary);
    div()
        .relative()
        .w_full()
        .h(px(SSH_LINK_HEIGHT))
        .my(px(SSH_LINK_MARGIN_Y))
        .pl(px(SSH_LINK_PADDING_LEFT))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(SSH_LINK_GAP))
        .child(lock(accent))
        .child(route_text("SSH", weight::MEDIUM, accent))
        .child(
            div()
                .absolute()
                .top(px(DOWN_ARROW_TOP))
                .left(relative(0.5))
                .ml(px(-DOWN_ARROW_LEFT_OF_MIDDLE - ARROW_HEIGHT / 2.))
                .child(down_arrow(accent)),
        )
}

/// The whole route on one line: application, machine, the SSH hop, machine, destination.
pub fn route_row(theme: &Theme, near: Hop, far: Hop) -> Div {
    let accent = theme.tone_text_color(Tone::Primary);
    let ssh = div()
        .relative()
        .mx(px(CONNECTOR_INSET))
        .h(px(SSH_LINK_HEIGHT))
        .pb(px(SSH_LINK_PADDING_BOTTOM))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(SSH_LINK_GAP))
        .child(lock(accent))
        // Two items of the row: the gap stands between them, not a space.
        .child(route_text("SSH", weight::MEDIUM, accent))
        .child(route_text("tunnel", weight::MEDIUM, accent))
        .child(
            div()
                .absolute()
                .top(px(SSH_LINK_ARROW_TOP))
                .left_0()
                .right_0()
                .child(arrow(accent)),
        );
    div()
        .relative()
        .w_full()
        .h(px(NODE_HEIGHT))
        .child(columns(node(theme, near.from, near.from_drawing), 1., 3.))
        .child(columns(div(), 2., 5.).child(connector(theme, near.port)))
        .child(columns(node(theme, near.to, near.to_drawing), 3., 7.))
        .child(columns(div(), 5., 9.).child(ssh))
        .child(columns(node(theme, far.from, far.from_drawing), 7., 11.))
        .child(columns(div(), 9., 12.).child(connector(theme, far.port)))
        .child(columns(node(theme, far.to, far.to_drawing), 11., 13.))
}
