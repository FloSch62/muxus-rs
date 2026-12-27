//! MUI `Menu`, `MenuItem`, `ListItemIcon` and `Divider` as the theme styles
//! them (`MuiMenu`: 10px corners, a divider-colored border and a soft
//! 0 8px 28px shadow; no elevation overlay).
//!
//! A menu is plain content: the view that owns it keeps the open state and
//! mounts [`popup`] where the menu should appear.
//!
//! Every menu and its submenus ([`super::submenu::Submenu`]) have one size
//! (`MuiList` with the role of a menu, `MuiMenuItem`): 5px around the list,
//! rows at least 32px tall with 6px corners, 13px text at weight 450 and a
//! 28px icon column with 17px icons. In a window no taller than 640px the
//! rows are 28px and the dividers closer. The list of a select field has the
//! role of a list box and keeps the size of its field: [`select_paper`],
//! [`select_divider`] and [`MenuItem::option`].

use std::rc::Rc;

use crate::zoom::px;
use gpui_kit::{
    Anchor, Animation, AnimationExt, AnyElement, App, BoxShadow, ClickEvent, Decorations, Div,
    Edges, ElementId, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, Point, RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, anchored,
    deferred, div, point,
};

use std::sync::atomic::{AtomicBool, Ordering};

use crate::color::alpha;
use crate::icon::{SMALL, icon};
use crate::label::label;
use crate::theme::{ActiveTheme, Theme, fonts, menu_text};
use crate::widgets::menu_keyboard::{
    MENU_KEY_CONTEXT, MenuFocus, MenuScope, register_choice, register_item,
};
use crate::widgets::typography::{VariantExt, body2, text};

/// The padding around the rows of a menu (`MuiList`, role `menu`).
pub const LIST_PADDING: f32 = 5.;
/// A row of a menu: its least height, in a window of full height and in a
/// short one, its horizontal and vertical padding and its corners.
pub const ITEM_MIN_HEIGHT: f32 = 32.;
pub const ITEM_MIN_HEIGHT_SHORT: f32 = 28.;
pub const ITEM_PADDING_X: f32 = 10.;
pub const ITEM_PADDING_Y: f32 = 4.;
pub const ITEM_PADDING_Y_SHORT: f32 = 2.;
pub const ITEM_RADIUS: f32 = 6.;
/// The icon column of a row (`ListItemIcon`) and the icon in it.
pub const ICON_COLUMN: f32 = 28.;
pub const ICON_SIZE: f32 = 17.;
/// The space above and below a divider, in a window of full height and in a
/// short one, and beside it.
pub const DIVIDER_MARGIN_Y: f32 = 5.;
pub const DIVIDER_MARGIN_Y_SHORT: f32 = 3.;
pub const DIVIDER_MARGIN_X: f32 = 8.;

/// Whether the window drawn last is a short one, for the parts of a menu that
/// are built without their window ([`menu_divider`]).
static SHORT_WINDOW: AtomicBool = AtomicBool::new(false);

/// `@media (max-height: 640px)`: a window too low for the full height of a
/// menu's rows. The interface scale counts, as the page's zoom does.
pub fn short_window(window: &Window) -> bool {
    let short =
        crate::zoom::unzoom(window.viewport_size().height) <= menu_text::SHORT_WINDOW_HEIGHT;
    SHORT_WINDOW.store(short, Ordering::Relaxed);
    short
}

/// The line height of a row's text: the body's 1.5 at the menu's 13px.
pub fn item_line_height(theme: &Theme) -> f32 {
    let body = theme.typography.body1;
    menu_text::FONT_SIZE * body.line_height / body.size
}

/// The menu surface: paper background, border, corners and shadow, with the
/// 5px padding of a menu's list.
pub fn paper(theme: &Theme) -> Div {
    surface(theme).p(px(LIST_PADDING))
}

/// The surface of a select field's list (role `listbox`): `MenuList`'s own
/// 8px above and below, its options edge to edge.
pub fn select_paper(theme: &Theme) -> Div {
    surface(theme).py(px(8.))
}

fn surface(theme: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w(px(112.))
        .bg(theme.palette.background_paper)
        .border_1()
        .border_color(theme.palette.divider)
        .rounded(px(10.))
        .shadow(vec![BoxShadow {
            color: theme.components.menu_shadow,
            offset: point(px(0.), px(8.)),
            blur_radius: px(28.),
            spread_radius: px(0.),
            inset: false,
        }])
        .font_family(fonts::UI)
        .text_color(theme.palette.text.primary)
}

/// A `Popover`'s paper (the theme leaves `MuiPopover` alone): the shape's
/// 8px corners and elevation 8, no border.
pub fn popover_paper(theme: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .bg(theme.palette.background_paper)
        .rounded(px(theme.radius))
        .shadow(crate::widgets::button::elevation(8, theme))
        .font_family(fonts::UI)
        .text_color(theme.palette.text.primary)
}

/// Draw order of menus and listboxes among deferred elements: above dialogs
/// ([`super::layer::DIALOG_LAYER`]). GPUI paints every deferred element in
/// priority order but hit-tests a nested one (a select's menu inside a
/// dialog) above its parent, so a menu below its dialog's priority was
/// invisible and still caught the next click.
pub const MENU_LAYER: usize = 4;

/// Mount `content` as a floating layer at a window position (a context menu
/// at the pointer). It stays 16px inside the window, as MUI's
/// `marginThreshold` keeps it.
///
/// Like MUI's `Menu` it is modal: an invisible backdrop covers the window,
/// so the control under the pointer loses its hover (and its tooltip), and a
/// press anywhere outside the menu dismisses it without reaching what is
/// beneath. [`Popup::non_modal`] is MUI's `Popper` instead (an
/// autocomplete's listbox): no backdrop, and a press outside dismisses it
/// and still reaches what it hits.
pub fn popup(
    position: Point<Pixels>,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    content: impl IntoElement,
) -> Popup {
    popup_at(position, Anchor::TopLeft, on_dismiss, content)
}

/// Like [`popup`], with the menu corner that sits on `position` chosen
/// (`BottomLeft` opens upward, as the status bar menu does).
pub fn popup_at(
    position: Point<Pixels>,
    corner: Anchor,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    content: impl IntoElement,
) -> Popup {
    Popup {
        position,
        corner,
        on_dismiss: Rc::new(on_dismiss),
        content: content.into_any_element(),
        modal: true,
        fade: None,
        leaving: None,
    }
}

/// How much of a menu still shows that closed `gone` ago and takes `lasts` to fade out, or
/// `None` once it is gone (`Fade` on its way out: the opacity goes over the whole of
/// `transitionDuration`, eased as on the way in).
pub fn fade_left(gone: std::time::Duration, lasts: std::time::Duration) -> Option<f32> {
    if gone >= lasts {
        return None;
    }
    let share = gone.as_secs_f32() / lasts.as_secs_f32();
    Some(1. - crate::widgets::dialog::ease_in_out(share))
}

/// See [`popup`].
#[derive(IntoElement)]
pub struct Popup {
    position: Point<Pixels>,
    corner: Anchor,
    on_dismiss: crate::widgets::dialog::CloseHandler,
    content: AnyElement,
    modal: bool,
    fade: Option<std::time::Duration>,
    leaving: Option<f32>,
}

impl Popup {
    /// No backdrop: presses outside dismiss the popup and reach their target.
    pub fn non_modal(mut self) -> Self {
        self.modal = false;
        self
    }

    /// The menu fades in over `ms` (`slots={{ transition: Fade }}` with a
    /// `transitionDuration`, as a menu with lists off its rows has it). A menu is there at
    /// once otherwise.
    pub fn fade_in(mut self, ms: u64) -> Self {
        self.fade = Some(std::time::Duration::from_millis(ms));
        self
    }

    /// The menu has closed and is on its way out, `left` of it still showing (see
    /// [`fade_left`]; MUI keeps a closed menu mounted until its `Fade` is through, and its
    /// backdrop with it). What is drawn is the picture of the menu where it was, over the
    /// backdrop that still covers the window: a press anywhere lands on that and goes no
    /// further, whatever is under it keeps no hover, nothing is dismissed any more, and the
    /// keyboard is not in the menu. Measured in the client: for the 120 ms a menu fades,
    /// every point of the window answers with the backdrop, and a press on a button under
    /// it does nothing. A list that stood open off a row is not in the picture, there as
    /// here: it closes with the menu, in the first frame of the fade. Whoever shows the
    /// menu draws it again for every frame until nothing is left.
    pub fn leaving(mut self, left: f32) -> Self {
        self.leaving = Some(left.clamp(0., 1.));
        self
    }
}

/// A window that draws its own frame keeps the frame's shadow margin as its
/// client inset even maximized or fullscreen, where no shadow is drawn, and
/// GPUI adds that inset to the snap margin: without taking it back a menu
/// would stop 20px short of the window edge. The inset to take back, or zero.
pub(crate) fn unused_frame_inset(window: &Window) -> Pixels {
    let inset = window.client_inset().unwrap_or_default();
    let shadowless = match window.window_decorations() {
        Decorations::Client { tiling } => {
            window.is_fullscreen() || (tiling.top && tiling.bottom && tiling.left && tiling.right)
        }
        Decorations::Server => true,
    };
    if shadowless { inset } else { px(0.) }
}

impl RenderOnce for Popup {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let content = match self.fade.filter(|_| self.leaving.is_none()) {
            Some(lasts) => div()
                .id("menu-fade")
                .child(self.content)
                .with_animation(
                    "menu-fade-in",
                    Animation::new(lasts).with_easing(crate::widgets::dialog::ease_in_out),
                    |menu, shown| menu.opacity(shown),
                )
                .into_any_element(),
            None => self.content,
        };
        let size = window.viewport_size();
        short_window(window);
        let inset = unused_frame_inset(window);
        // MUI's `marginThreshold` also holds the menu 16px off the window
        // edges it opens from (a control at the very left of the window).
        let mut position = self.position;
        if matches!(self.corner, Anchor::TopLeft | Anchor::BottomLeft) {
            position.x = position.x.max(px(16.));
        }
        if matches!(
            self.corner,
            Anchor::TopLeft | Anchor::TopRight | Anchor::TopCenter
        ) {
            position.y = position.y.max(px(16.));
        }
        // And one that opens upward from a point near the bottom edge (the status
        // bar's menu at the pointer) ends 16px above that edge.
        if matches!(
            self.corner,
            Anchor::BottomLeft | Anchor::BottomRight | Anchor::BottomCenter
        ) {
            position.y = position.y.min(size.height - px(16.));
        }
        let placed = anchored().anchor(self.corner).position(position);
        let placed = if inset > px(0.) {
            placed.snap_to_window_with_margin(Edges::all(-inset))
        } else {
            placed.snap_to_window()
        };
        // MUI keeps a menu 16px inside the window (`marginThreshold`). GPUI
        // only snaps an element back once it leaves the window, so the menu
        // carries 16px of transparent room on the sides that face away from
        // its anchor point: the room is what gets snapped to the edge.
        let mut surface = div()
            .id(if self.leaving.is_some() {
                "menu-leaving-surface"
            } else {
                "menu-surface"
            })
            .pr(px(16.));
        surface = match self.corner {
            Anchor::BottomLeft | Anchor::BottomRight | Anchor::BottomCenter => surface.pt(px(16.)),
            _ => surface.pb(px(16.)),
        };
        if let Some(left) = self.leaving {
            // Laid out under a name of its own, the rows have none of the state they had as
            // the open menu's: no list stands open off a row. The backdrop takes every press
            // of the window, and the sheet over the rows those that would reach them.
            let swallow =
                |_: &gpui_kit::MouseDownEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
            return deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("menu-leaving-backdrop")
                        .w(size.width)
                        .h(size.height)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, swallow)
                        .on_mouse_down(MouseButton::Right, swallow)
                        .on_mouse_down(MouseButton::Middle, swallow)
                        .child(
                            placed.child(
                                surface.child(
                                    div()
                                        .id("menu-leaving")
                                        .relative()
                                        .child(crate::widgets::occlusion::occluder())
                                        .child(div().opacity(left).child(content))
                                        .child(
                                            div()
                                                .id("menu-leaving-cover")
                                                .absolute()
                                                .inset_0()
                                                .occlude(),
                                        ),
                                ),
                            ),
                        ),
                ),
            )
            .with_priority(MENU_LAYER)
            .into_any_element();
        }
        if !self.modal {
            let outside = self.on_dismiss;
            return deferred(
                placed.child(
                    surface.child(
                        div()
                            .id("menu-content")
                            .occlude()
                            .child(crate::widgets::occlusion::dismissed_occluder(
                                outside.clone(),
                            ))
                            .on_mouse_down_out(move |_, window, cx| outside(window, cx))
                            .child(OptionScope { child: content }),
                    ),
                ),
            )
            .with_priority(MENU_LAYER)
            .into_any_element();
        }
        let (left, right) = (self.on_dismiss.clone(), self.on_dismiss.clone());
        let beside = self.on_dismiss.clone();
        // The keyboard: the focus moves into the menu and the arrows walk it
        // (`MenuList`, see `menu_keyboard`).
        let keyboard = window.use_keyed_state("muxus-menu-keyboard", cx, MenuFocus::new);
        let (container, registry) = {
            let state = keyboard.read(cx);
            (state.container.clone(), state.registry.clone())
        };
        let dismiss = self.on_dismiss;
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .id("menu-backdrop")
                    .w(size.width)
                    .h(size.height)
                    .occlude()
                    .child(crate::widgets::hover::hover_refresh("menu-hover"))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| left(window, cx))
                    .on_mouse_down(MouseButton::Right, move |_, window, cx| right(window, cx))
                    .child(
                        placed.child(
                            surface.child(
                                div()
                                    .id("menu-content")
                                    .child(crate::widgets::occlusion::dismissed_occluder(beside))
                                    .key_context(MENU_KEY_CONTEXT)
                                    .track_focus(&container)
                                    .on_key_down(move |event, window, cx| {
                                        let used = keyboard.update(cx, |state, cx| {
                                            state.key_down(event, &*dismiss, window, cx)
                                        });
                                        if used {
                                            cx.stop_propagation();
                                        }
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(MenuScope::new(registry, content)),
                            ),
                        ),
                    ),
            ),
        )
        .with_priority(MENU_LAYER)
        .into_any_element()
    }
}

thread_local! {
    /// How many list boxes are being laid out around the current element.
    static OPTION_LISTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The content of a `Popper`'s list (an autocomplete's): the [`MenuItem`]s
/// laid out in it are options, which keep the size of their field.
struct OptionScope {
    child: AnyElement,
}

impl gpui_kit::Element for OptionScope {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui_kit::LayoutId, Self::RequestLayoutState) {
        OPTION_LISTS.with(|lists| lists.set(lists.get() + 1));
        let layout = self.child.request_layout(window, cx);
        OPTION_LISTS.with(|lists| lists.set(lists.get() - 1));
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        _: gpui_kit::Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&gpui_kit::GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        _: gpui_kit::Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// Where a menu opened from a control goes: MUI's default anchor origin, the
/// control's bottom-left corner.
pub fn below(anchor: &crate::widgets::tooltip::AnchorBounds) -> Option<Point<Pixels>> {
    anchor.get().map(|bounds| bounds.bottom_left())
}

/// `<Divider />` inside a menu: 5px above and below (3px in a short window)
/// and 8px beside it.
pub fn menu_divider(theme: &Theme) -> Div {
    let short = SHORT_WINDOW.load(Ordering::Relaxed);
    div()
        .my(px(if short {
            DIVIDER_MARGIN_Y_SHORT
        } else {
            DIVIDER_MARGIN_Y
        }))
        .mx(px(DIVIDER_MARGIN_X))
        .h(px(1.))
        .bg(theme.palette.divider)
        .flex_none()
}

/// `<Divider />` in the list of a select field: 8px above and below, edge to edge.
pub fn select_divider(theme: &Theme) -> Div {
    div()
        .my(px(8.))
        .h(px(1.))
        .bg(theme.palette.divider)
        .flex_none()
}

/// `ListSubheader` in a menu: a group label on a 48px line, 10px from the
/// list's edges as the rows' text is.
pub fn menu_subheader(theme: &Theme, label: impl Into<SharedString>) -> Div {
    let variant = body2().weight(500.).line_height(48.).tracking(0.);
    div()
        .px(px(ITEM_PADDING_X))
        .h(px(48.))
        .flex()
        .flex_none()
        .items_center()
        .child(text(label, variant, theme.palette.text.secondary))
}

type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One `MenuItem` with an optional `ListItemIcon`, label and trailing chord hint.
#[derive(IntoElement)]
pub struct MenuItem {
    id: ElementId,
    label: SharedString,
    icon: Option<SharedString>,
    icon_color: Option<gpui_kit::Hsla>,
    leading: Option<AnyElement>,
    trailing: Option<AnyElement>,
    chord: Option<SharedString>,
    selected: bool,
    disabled: bool,
    dense: bool,
    destructive: bool,
    on_click: Option<Handler>,
    detail: Option<SharedString>,
    /// The detail is a list's second line and not an option's caption.
    list_text: bool,
    highlighted: bool,
    prefix: Option<AnyElement>,
    prefix_gap: f32,
    focus_ring: bool,
    body: Option<AnyElement>,
    option: bool,
    expanded: bool,
    submenu: bool,
    font_size: Option<f32>,
    detail_size: Option<f32>,
}

/// A [`MenuItem`] as the element it draws, with the focus it takes as an item
/// of the open menu.
pub(crate) struct BuiltItem {
    pub(crate) item: gpui_kit::Stateful<Div>,
    pub(crate) focus: Option<gpui_kit::FocusHandle>,
}

impl MenuItem {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            icon_color: None,
            leading: None,
            trailing: None,
            chord: None,
            selected: false,
            disabled: false,
            dense: false,
            destructive: false,
            on_click: None,
            detail: None,
            list_text: false,
            highlighted: false,
            prefix: None,
            body: None,
            prefix_gap: 0.,
            focus_ring: false,
            option: false,
            expanded: false,
            submenu: false,
            font_size: None,
            detail_size: None,
        }
    }

    /// `sx={{ fontSize }}` on an [`option`](Self::option): its type at `size` px, on a
    /// line as many times it as the type it stands in for has.
    pub fn font_size(mut self, size: f32) -> Self {
        self.font_size = Some(size);
        self
    }

    /// The [`detail`](Self::detail) of a menu's row at `size` px (`ListItemText` with
    /// `slotProps={{ secondary: { sx: { fontSize } } }}`): the label keeps the type of a
    /// menu's rows and the detail is body2 at that size, in the row's tracking.
    pub fn detail_size(mut self, size: f32) -> Self {
        self.detail_size = Some(size);
        self
    }

    /// An option of a select field's or an autocomplete's list (role
    /// `option`): it keeps the size of its field (16px beside it, the body's
    /// type, 6px above and below or 4px when `dense`, a 36px icon column)
    /// instead of the one size of a menu's rows.
    pub fn option(mut self) -> Self {
        self.option = true;
        self
    }

    /// The row of a submenu that is open (`aria-expanded`): the selected tint.
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = expanded;
        self
    }

    /// The trailing chevron of a row that opens a submenu.
    pub(crate) fn submenu(mut self) -> Self {
        self.submenu = true;
        self
    }

    /// Content before the label without the icon column, `gap` px
    /// apart (`sx={{ gap }}` items: a color dot or its empty slot).
    pub fn prefix(mut self, element: impl IntoElement, gap: f32) -> Self {
        self.prefix = Some(element.into_any_element());
        self.prefix_gap = gap;
        self
    }

    /// Keyboard focus (`Mui-focusVisible`): the focus tint, as a menu list
    /// moved by the arrow keys shows it.
    pub fn focused(mut self, focused: bool) -> Self {
        self.focus_ring = focused;
        self
    }

    /// A dimmer second line under the label (an autocomplete option's
    /// details): the label drops to body2 and the detail is a caption.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// A second line under the label as MUI's `ListItemText` writes its `secondary`: the
    /// label keeps the item's type, the line under it is body2 in the secondary text color,
    /// and the item is exactly as tall as the two (a list of things with what tells them
    /// apart under each).
    pub fn secondary(mut self, secondary: impl Into<SharedString>) -> Self {
        self.detail = Some(secondary.into());
        self.list_text = true;
        self
    }

    /// The keyboard-highlighted option of an open select or autocomplete
    /// (`Mui-focused`): the hover tint without the pointer.
    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }

    pub fn icon(mut self, icon: impl Into<SharedString>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn icon_color(mut self, color: gpui_kit::Hsla) -> Self {
        self.icon_color = Some(color);
        self
    }

    /// Custom content in the icon column (e.g. a zoom percentage).
    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    /// Custom content after the label.
    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }

    /// `<ChordHint chord=... />`.
    pub fn chord(mut self, chord: Option<impl Into<SharedString>>) -> Self {
        self.chord = chord.map(Into::into);
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// `dense`: 4px vertical padding and body2 type for an [`option`](Self::option).
    /// A menu's rows have one size, dense or not.
    pub fn dense(mut self) -> Self {
        self.dense = true;
        self
    }

    /// Red label and icon for destructive actions.
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    /// Content of its own in place of the label (and detail): the item aligns its
    /// children to the top and sizes to the content, with MUI's 6px vertical padding
    /// (`alignItems: flex-start; py: 0.75`).
    pub fn body(mut self, body: impl IntoElement) -> Self {
        self.body = Some(body.into_any_element());
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for MenuItem {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.build(window, cx).item
    }
}

impl MenuItem {
    /// The focus this item takes in the menu being laid out, if it takes one.
    pub(crate) fn keyboard_focus(&self, cx: &mut App) -> Option<gpui_kit::FocusHandle> {
        (!self.disabled && self.on_click.is_some())
            .then(|| crate::widgets::menu_keyboard::item_focus(&self.id, cx))
            .flatten()
    }

    pub(crate) fn build(mut self, window: &mut Window, cx: &mut App) -> BuiltItem {
        self.option = self.option || OPTION_LISTS.with(|lists| lists.get() > 0);
        // An item of an open menu takes the keyboard focus the arrows move.
        let keyboard = (!self.disabled && self.on_click.is_some())
            .then(|| register_item(&self.id, &self.label, self.selected, cx))
            .flatten();
        let focus_ring = self.focus_ring
            || keyboard
                .as_ref()
                .is_some_and(|focus| crate::widgets::focus::focus_visible(focus, window));
        let short = short_window(window);
        let theme = cx.theme();
        let p = &theme.palette;
        // A menu's row has one type; an option has its field's.
        let (size, weight, line_height, tracking) = if !self.option {
            (
                menu_text::FONT_SIZE,
                menu_text::FONT_WEIGHT,
                item_line_height(theme),
                menu_text::LETTER_SPACING,
            )
        } else {
            let typo = if self.dense {
                theme.typography.body2
            } else {
                theme.typography.body1
            };
            match self.font_size {
                Some(size) => (size, typo.weight, size * typo.line_height / typo.size, 0.),
                None => (typo.size, typo.weight, typo.line_height, 0.),
            }
        };
        let ink = if self.destructive {
            p.error.main
        } else {
            p.text.primary
        };
        let icon_ink = self.icon_color.unwrap_or(if self.destructive {
            p.error.main
        } else {
            p.action.active
        });
        let selected_bg = alpha(p.primary.main, p.action.selected_opacity);
        let hover = if self.selected {
            alpha(
                p.primary.main,
                p.action.selected_opacity + p.action.hover_opacity,
            )
        } else if self.expanded || (focus_ring && !self.option) {
            // `&.Mui-focusVisible, &[aria-expanded="true"]` of the theme comes after
            // Material's `:hover`: the row keeps its tint under the pointer.
            p.action.selected
        } else {
            p.action.hover
        };
        let (pad_x, pad_y, min_height, icon_column, icon_size) = if !self.option {
            if short {
                (
                    ITEM_PADDING_X,
                    ITEM_PADDING_Y_SHORT,
                    ITEM_MIN_HEIGHT_SHORT,
                    ICON_COLUMN,
                    ICON_SIZE,
                )
            } else {
                (
                    ITEM_PADDING_X,
                    ITEM_PADDING_Y,
                    ITEM_MIN_HEIGHT,
                    ICON_COLUMN,
                    ICON_SIZE,
                )
            }
        } else if self.dense {
            // A dense option is at least 32px tall (MUI's dense `minHeight`).
            (16., 4., 32., 36., SMALL)
        } else {
            (16., 6., 0., 36., SMALL)
        };
        let mut item = div()
            .id(self.id)
            .flex()
            .items_center()
            .px(px(pad_x))
            .flex_none()
            .text_size(px(size))
            .line_height(px(line_height))
            .font_weight(FontWeight(weight))
            .text_color(ink)
            .whitespace_nowrap();
        if !self.option {
            item = item.rounded(px(ITEM_RADIUS));
        }
        item = if self.body.is_some() {
            item.items_start().py(px(6.))
        } else if self.detail.is_some() && self.list_text {
            // Two lines of known heights, as an exact height for the reason given below.
            item.h(px(2. * pad_y
                + line_height
                + theme.typography.body2.line_height))
        } else if self.detail.is_some() {
            // Two lines: padding around their natural height.
            item.py(px(pad_y))
                .min_h(px((2. * pad_y + line_height).max(min_height)))
        } else {
            // The vertical padding around one line, as an exact fractional
            // height with the content centred: GPUI rounds a text line's box
            // up to whole device pixels, and padding around it would let
            // every item grow by that rounding.
            item.h(px((2. * pad_y + line_height).max(min_height)))
        };
        if self.selected && self.highlighted {
            // An autocomplete's picked option under the highlight: selected + hover.
            item = item.bg(hover);
        } else if self.selected && focus_ring {
            // `.Mui-selected.Mui-focusVisible`: selected + focus (MUI's 0.12).
            item = item.bg(alpha(p.primary.main, p.action.selected_opacity + 0.12));
        } else if self.selected {
            item = item.bg(selected_bg);
        } else if self.expanded || (focus_ring && !self.option) {
            // A menu's row under the keyboard, or with its submenu open.
            item = item.bg(p.action.selected);
        } else if focus_ring {
            item = item.bg(p.action.focus);
        } else if self.highlighted {
            item = item.bg(p.action.hover);
        }
        if let Some(focus) = &keyboard {
            item = item.track_focus(focus);
        }
        if self.disabled {
            item = item.opacity(p.action.disabled_opacity);
        } else {
            item = item.cursor_pointer().hover(move |s| s.bg(hover));
            if let Some(handler) = self.on_click {
                item = item
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |event, window, cx| handler(event, window, cx));
            }
        }
        if let Some(prefix) = self.prefix {
            item = item
                .gap(px(self.prefix_gap))
                .child(div().flex().flex_none().child(prefix));
        }
        if let Some(leading) = self.leading {
            item = item.child(
                div()
                    .flex()
                    .flex_none()
                    .min_w(px(icon_column))
                    .child(leading),
            );
        } else if let Some(name) = &self.icon {
            item = item.child(
                div()
                    .flex()
                    .flex_none()
                    .min_w(px(icon_column))
                    .child(icon(name, icon_size, icon_ink)),
            );
        }
        item = match (self.body, self.detail) {
            (Some(body), _) => item.child(div().flex_1().min_w_0().child(body)),
            (None, Some(detail)) if self.list_text => item.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        label(self.label)
                            .size(size)
                            .weight(weight)
                            .line_height(line_height)
                            .tracking(tracking)
                            .color(ink),
                    )
                    .child(
                        label(detail)
                            .variant(theme.typography.body2)
                            .color(p.text.secondary),
                    ),
            ),
            (None, Some(detail)) => {
                let (body2, caption) = (theme.typography.body2, theme.typography.caption);
                let lines = div().flex().flex_col().flex_1().min_w_0();
                item.child(match self.detail_size.filter(|_| !self.option) {
                    Some(detail_size) => {
                        // Both lines at their fractional heights: GPUI would round each
                        // up to whole device pixels, and a long menu would grow by it.
                        let detail_line = detail_size * body2.line_height / body2.size;
                        lines
                            .h(px(line_height + detail_line))
                            .child(
                                div().h(px(line_height)).child(
                                    label(self.label)
                                        .size(size)
                                        .weight(weight)
                                        .line_height(line_height)
                                        .tracking(tracking)
                                        .color(ink),
                                ),
                            )
                            .child(
                                div().h(px(detail_line)).child(
                                    label(detail)
                                        .size(detail_size)
                                        .weight(body2.weight)
                                        .line_height(detail_line)
                                        .tracking(tracking)
                                        .color(p.text.secondary),
                                ),
                            )
                    }
                    None => lines
                        .child(label(self.label).variant(body2).color(ink))
                        .child(label(detail).variant(caption).color(p.text.secondary)),
                })
            }
            (None, None) => item.child(
                label(self.label)
                    .size(size)
                    .weight(weight)
                    .line_height(line_height)
                    .tracking(tracking)
                    .color(ink)
                    .grow(),
            ),
        };
        if let Some(trailing) = self.trailing {
            item = item.child(trailing);
        }
        if let Some(chord) = self.chord {
            item = item.child(chord_hint(chord, theme));
        }
        if self.submenu {
            // `ChevronRight` at 18px: 16px after the label, 4px into the padding.
            item = item.child(div().flex().flex_none().ml(px(16.)).mr(px(-4.)).child(icon(
                "ChevronRight",
                18.,
                p.text.secondary,
            )));
        }
        BuiltItem {
            item,
            focus: keyboard,
        }
    }
}

/// A choice of a menu that is not a row of its own: one of several that stand side by side
/// (the color flags in the menu of a tab, each a `MenuItem` in one `li`), or a drawing with
/// its name (a pane layout). It is an item of its menu all the same: the arrows reach it,
/// Enter and Space choose it. Its look is its owner's: [`MenuChoice::content`] fills the box
/// that takes the pointer and the keyboard, and is told whether the keyboard is on it.
#[derive(IntoElement)]
pub struct MenuChoice {
    id: ElementId,
    label: SharedString,
    row: Option<ElementId>,
    on_click: Option<Handler>,
    content: Option<ChoiceContent>,
}

type ChoiceContent = Box<dyn FnOnce(gpui_kit::Stateful<Div>, bool) -> AnyElement>;

impl MenuChoice {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: SharedString::default(),
            row: None,
            on_click: None,
            content: None,
        }
    }

    /// The text typing finds the choice by (`MenuList` reads an item's own text: a choice
    /// that shows a picture alone has none and is never found).
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    /// The choice stands in a row with the others of `row`: Up and Down take the row as one
    /// stop of the list, Left and Right walk it.
    pub fn in_row(mut self, row: impl Into<ElementId>) -> Self {
        self.row = Some(row.into());
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// What the choice shows: the box that takes the pointer and the keyboard, to be given
    /// its size and its children, and whether the keyboard is on it for all to see
    /// (`.Mui-focusVisible`).
    pub fn content<E: IntoElement>(
        mut self,
        content: impl FnOnce(gpui_kit::Stateful<Div>, bool) -> E + 'static,
    ) -> Self {
        self.content = Some(Box::new(move |choice, shown| {
            content(choice, shown).into_any_element()
        }));
        self
    }
}

impl RenderOnce for MenuChoice {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // An item of the menu being laid out, in its place among the others.
        let keyboard = register_choice(&self.id, &self.label, self.row.as_ref(), cx);
        let shown = keyboard
            .as_ref()
            .is_some_and(|focus| crate::widgets::focus::focus_visible(focus, window));
        let mut choice = div().id(self.id).cursor_pointer();
        if let Some(focus) = &keyboard {
            choice = choice.track_focus(focus);
        }
        if let Some(handler) = self.on_click {
            choice = choice
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(move |event, window, cx| handler(event, window, cx));
        }
        match self.content {
            Some(content) => content(choice, shown),
            None => choice.into_any_element(),
        }
    }
}

/// `keycapSx` of `chord-style.ts`: a literal terminal key, visually distinct
/// from a shortcut assigned to send it: the chord's font at `size` px and
/// weight 500, centred in a bordered 4px-cornered box on the hover tint. The
/// caller gives it its width or padding.
pub fn keycap(key: impl Into<SharedString>, size: f32, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .font_family(fonts::MONO)
        .text_size(px(size))
        .font_weight(FontWeight(500.))
        .text_color(theme.palette.text.primary)
        .border_1()
        .border_color(theme.palette.divider)
        .rounded(px(4.))
        .bg(theme.palette.action.hover)
        .whitespace_nowrap()
        .child(key.into())
}

/// `ChordHint`: the trailing shortcut in a menu item, caption tier in the mono font.
pub fn chord_hint(chord: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .ml(px(24.))
        .font_family(fonts::MONO)
        .text_size(px(11.))
        .line_height(px(theme.typography.caption.line_height))
        .text_color(theme.palette.text.secondary)
        .whitespace_nowrap()
        .child(chord.into())
}
