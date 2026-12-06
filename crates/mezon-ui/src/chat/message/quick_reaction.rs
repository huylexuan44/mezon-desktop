use std::collections::HashMap;
use std::f32::consts::PI;
use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, AvailableSpace, Bounds, Edges, Element,
    ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, ObjectFit, Pixels,
    Point, Position, SharedString, Style, Window, div, img, point, prelude::*, px, relative,
};
use mezon_store::{EmojiStore, LinkKind, Message, MessageId, MessageSpan, MessagesStore, Settings};

use super::context::RowCtx;
use super::holdable_emoji::HoldableEmoji;
use super::reaction_detail::emoji_error_fallback;
use super::selection::{
    BoundsCell, CornerKind, SelectableRegion, SharedSelection, TrailingGeometry, TrailingScope,
};

const BUTTON_SIZE: f32 = 24.;
const BUTTON_EMOJI_PX: f32 = 16.;
const BUTTON_EMOJI_SOURCE_PX: u32 = 32;
const CONTENT_GAP: f32 = 12.;

const BURST_DURATION: Duration = Duration::from_millis(600);
const BURST_PARTICLES: usize = 8;
const BURST_NEAR: f32 = 20.;
const BURST_FAR: f32 = 28.;
const BURST_EMOJI_PX: f32 = 14.;
const BURST_START_SCALE: f32 = 0.3;
const BURST_FADE_IN_END: f32 = 0.2;
const BUTTON_POP_DURATION: Duration = Duration::from_millis(420);

const PILL_POP_DURATION: Duration = Duration::from_millis(380);
const FLY_DURATION: Duration = Duration::from_millis(750);
const FLY_STAGGER: Duration = Duration::from_millis(70);
const FLY_OFFSETS: [f32; 3] = [-14., 0., 14.];
const FLY_RISE: f32 = 40.;
const FLY_EMOJI_PX: f32 = 16.;
const FLY_START_SCALE: f32 = 0.6;
const FLY_END_SCALE: f32 = 1.15;
const FLY_FADE_IN_END: f32 = 0.18;

const POP_KEYFRAMES: [(f32, f32); 4] = [(0., 1.), (0.35, 1.3), (0.7, 0.94), (1., 1.)];

fn fly_total() -> Duration {
    FLY_DURATION + FLY_STAGGER * (FLY_OFFSETS.len() as u32 - 1)
}

fn pill_effect_duration() -> Duration {
    fly_total().max(PILL_POP_DURATION)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct QuickReactionCell {
    pub id: SharedString,
    pub shortname: SharedString,
    pub src: SharedString,
}

impl QuickReactionCell {
    pub(crate) fn for_messages(settings: &Settings, cx: &App) -> Option<Self> {
        settings
            .quick_reaction_enabled
            .then(|| Self::resolve(settings.quick_reaction_emoji_id.as_deref(), cx))
            .flatten()
    }

    pub(crate) fn resolve(preferred_id: Option<&str>, cx: &App) -> Option<Self> {
        let store = EmojiStore::try_global(cx)?;
        let store = store.read(cx);
        let emoji = store.quick_reaction(preferred_id)?;
        Some(Self {
            id: emoji.id.clone().into(),
            shortname: emoji.shortname.clone().into(),
            src: crate::util::imgproxy::emoji_url_sized(cx, &emoji.id, BUTTON_EMOJI_SOURCE_PX)
                .into(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MotionStart {
    at: Instant,
    generation: u64,
}

impl MotionStart {
    fn alive(&self, now: Instant, duration: Duration) -> bool {
        now.saturating_duration_since(self.at) < duration
    }

    fn element_id(&self, name: &'static str) -> ElementId {
        ElementId::NamedInteger(name.into(), self.generation)
    }
}

#[derive(Clone, Default)]
pub(crate) struct ReactionMotion {
    next_generation: u64,
    bursts: HashMap<MessageId, MotionStart>,
    pops: HashMap<MessageId, Vec<(SharedString, MotionStart)>>,
}

impl ReactionMotion {
    pub(crate) fn start_burst(&mut self, message_id: MessageId, now: Instant) {
        self.prune(now);
        let start = self.next_start(now);
        self.bursts.insert(message_id, start);
    }

    pub(crate) fn start_pop(&mut self, message_id: MessageId, key: SharedString, now: Instant) {
        self.prune(now);
        let start = self.next_start(now);
        let pops = self.pops.entry(message_id).or_default();
        pops.retain(|(existing, _)| *existing != key);
        pops.push((key, start));
    }

    pub(crate) fn burst(&self, message_id: MessageId, now: Instant) -> Option<MotionStart> {
        self.bursts
            .get(&message_id)
            .copied()
            .filter(|start| start.alive(now, BURST_DURATION))
    }

    pub(crate) fn pop(
        &self,
        message_id: MessageId,
        key: &str,
        now: Instant,
    ) -> Option<MotionStart> {
        self.pops
            .get(&message_id)?
            .iter()
            .find(|(existing, _)| existing.as_ref() == key)
            .map(|(_, start)| *start)
            .filter(|start| start.alive(now, pill_effect_duration()))
    }

    pub(crate) fn clear(&mut self) {
        self.bursts.clear();
        self.pops.clear();
    }

    fn next_start(&mut self, now: Instant) -> MotionStart {
        self.next_generation += 1;
        MotionStart {
            at: now,
            generation: self.next_generation,
        }
    }

    fn prune(&mut self, now: Instant) {
        self.bursts
            .retain(|_, start| start.alive(now, BURST_DURATION));
        let pill = pill_effect_duration();
        self.pops.retain(|_, pops| {
            pops.retain(|(_, start)| start.alive(now, pill));
            !pops.is_empty()
        });
    }
}

pub(crate) fn corner_cell(
    message_id: MessageId,
    kind: CornerKind,
    ctx: &RowCtx,
) -> Option<BoundsCell> {
    (ctx.hovered_row == Some(message_id))
        .then(|| ctx.selection.borrow_mut().corner_mark(message_id, kind))
}

pub(crate) fn mark_corner(
    element: impl IntoElement,
    message_id: MessageId,
    kind: CornerKind,
    ctx: &RowCtx,
) -> AnyElement {
    let element = element.into_any_element();
    match corner_cell(message_id, kind, ctx) {
        Some(bounds) => SelectableRegion::new(element, bounds, None).into_any_element(),
        None => element,
    }
}

pub(crate) fn motion_allowed(cx: &App) -> bool {
    !cx.try_global::<mezon_widgets::IconMotionPreferences>()
        .is_some_and(|preferences| preferences.reduced_motion)
}

pub(crate) fn quick_reaction_scope(
    ends_with_block: bool,
    has_trailing_preview: bool,
    selectable_primary: Option<Option<&Range<usize>>>,
) -> TrailingScope {
    if ends_with_block {
        return TrailingScope::AllContent;
    }
    let text_end = match selectable_primary {
        None => Some(usize::MAX),
        Some(primary) => primary
            .filter(|range| !range.is_empty())
            .map(|range| range.end),
    };
    if has_trailing_preview {
        return TrailingScope::Preview {
            text_up_to: text_end.unwrap_or(usize::MAX),
        };
    }
    text_end.map_or(TrailingScope::AllContent, TrailingScope::TextUpTo)
}

pub(crate) fn has_trailing_media(msg: &Message) -> bool {
    !msg.attachments.is_empty() || !msg.embeds.is_empty()
}

pub(crate) fn has_trailing_preview(msg: &Message) -> bool {
    if msg.is_edited {
        return false;
    }
    msg.ogp.is_some() || msg.invite.is_some() || ends_with_social_link(&msg.spans)
}

fn ends_with_social_link(spans: &[MessageSpan]) -> bool {
    spans
        .iter()
        .rev()
        .find(|span| !matches!(span, MessageSpan::Text(text) if text.trim().is_empty()))
        .is_some_and(
            |span| matches!(span, MessageSpan::Link { kind, .. } if *kind != LinkKind::Plain),
        )
}

pub(crate) fn button_origin(geometry: TrailingGeometry, row: Bounds<Pixels>) -> Point<Pixels> {
    let size = px(BUTTON_SIZE);
    let (content_right, top) = match geometry {
        TrailingGeometry::Inline { end, line_height } => (end.x, end.y + (line_height - size) / 2.),
        TrailingGeometry::Block(bounds) => (bounds.right(), bounds.bottom() - size),
    };
    point(
        (content_right + px(CONTENT_GAP)).min(row.right() - size),
        top,
    )
}

pub(crate) fn pop_scale(delta: f32) -> f32 {
    let delta = delta.clamp(0., 1.);
    POP_KEYFRAMES
        .windows(2)
        .find(|pair| delta <= pair[1].0)
        .map_or(1., |pair| {
            let (from_at, from) = pair[0];
            let (to_at, to) = pair[1];
            from + (to - from) * (delta - from_at) / (to_at - from_at)
        })
}

fn fade(delta: f32, fade_in_end: f32) -> f32 {
    if delta < fade_in_end {
        delta / fade_in_end
    } else {
        (1. - (delta - fade_in_end) / (1. - fade_in_end)).max(0.)
    }
}

fn ease_out(delta: f32) -> f32 {
    1. - (1. - delta) * (1. - delta)
}

fn burst_offsets() -> [(f32, f32); BURST_PARTICLES] {
    std::array::from_fn(|index| {
        let angle = index as f32 * PI / 4. - PI / 2.;
        let distance = if index % 2 == 1 {
            BURST_NEAR
        } else {
            BURST_FAR
        };
        (angle.cos() * distance, angle.sin() * distance)
    })
}

pub(crate) fn fly_progress(delta: f32, index: usize) -> Option<f32> {
    let total = fly_total().as_secs_f32();
    let elapsed = delta.clamp(0., 1.) * total - FLY_STAGGER.as_secs_f32() * index as f32;
    (elapsed > 0.).then(|| (elapsed / FLY_DURATION.as_secs_f32()).min(1.))
}

fn particle(src: &SharedString, x: f32, y: f32, size: f32, opacity: f32) -> AnyElement {
    img(src.clone())
        .absolute()
        .left(px(x - size / 2.))
        .top(px(y))
        .size(px(size))
        .object_fit(ObjectFit::ScaleDown)
        .opacity(opacity)
        .into_any_element()
}

fn burst_particles(delta: f32, src: &SharedString) -> Vec<AnyElement> {
    let size = BURST_EMOJI_PX * (BURST_START_SCALE + (1. - BURST_START_SCALE) * delta);
    let opacity = fade(delta, BURST_FADE_IN_END);
    burst_offsets()
        .into_iter()
        .map(|(x, y)| particle(src, x * delta, y * delta - size / 2., size, opacity))
        .collect()
}

fn fly_particles(delta: f32, src: &SharedString) -> Vec<AnyElement> {
    FLY_OFFSETS
        .iter()
        .enumerate()
        .filter_map(|(index, offset)| {
            let local = fly_progress(delta, index)?;
            let eased = ease_out(local);
            let size = FLY_EMOJI_PX * (FLY_START_SCALE + (FLY_END_SCALE - FLY_START_SCALE) * eased);
            Some(particle(
                src,
                offset * eased,
                -FLY_RISE * eased,
                size,
                fade(local, FLY_FADE_IN_END),
            ))
        })
        .collect()
}

pub(crate) fn render_pill_fly(start: MotionStart, src: SharedString, ctx: &RowCtx) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .left(relative(0.5))
        .image_cache(ctx.icon_cache.clone())
        .with_animation(
            start.element_id("reaction-fly"),
            Animation::new(fly_total()),
            move |el, delta| el.children(fly_particles(delta, &src)),
        )
        .into_any_element()
}

fn popping<E: Styled + IntoElement + 'static>(
    emoji: E,
    id: ElementId,
    duration: Duration,
    base: Pixels,
) -> AnyElement {
    emoji
        .with_animation(id, Animation::new(duration), move |emoji, delta| {
            emoji.size(base * pop_scale(delta))
        })
        .into_any_element()
}

pub(crate) fn pop_pill_emoji<E: Styled + IntoElement + 'static>(
    emoji: E,
    start: MotionStart,
    base: Pixels,
) -> AnyElement {
    popping(
        emoji,
        start.element_id("reaction-pop"),
        PILL_POP_DURATION,
        base,
    )
}

pub(crate) fn render_quick_reaction(
    msg: &Message,
    scope: TrailingScope,
    ctx: &RowCtx,
) -> Option<AnyElement> {
    let cell = ctx.quick_reaction?;
    let theme = ctx.theme;
    let message_id = msg.id;
    let target = msg.message_ref();
    let burst = ctx.reaction_motion.burst(message_id, ctx.frame_instant);
    let click_host = ctx.video_host.clone();
    let hold_host = ctx.video_host.clone();
    let hover_host = ctx.video_host.clone();
    let emoji_id = cell.id.clone();
    let shortname = cell.shortname.clone();
    let bg_hover = theme.bg_hover;

    let emoji = img(cell.src.clone())
        .id("quick-reaction-emoji")
        .size(px(BUTTON_EMOJI_PX))
        .aspect_square()
        .object_fit(ObjectFit::ScaleDown)
        .with_fallback(emoji_error_fallback(px(BUTTON_EMOJI_PX), theme.text_muted));
    let emoji = match burst {
        Some(start) => popping(
            emoji,
            start.element_id("quick-reaction-pop"),
            BUTTON_POP_DURATION,
            px(BUTTON_EMOJI_PX),
        ),
        None => emoji.into_any_element(),
    };
    let particles = burst.map(|start| {
        let src = cell.src.clone();
        div()
            .absolute()
            .left(px(BUTTON_SIZE / 2.))
            .top(px(BUTTON_SIZE / 2.))
            .with_animation(
                start.element_id("quick-reaction-burst"),
                Animation::new(BURST_DURATION).with_easing(gpui::ease_out_quint()),
                move |el, delta| el.children(burst_particles(delta, &src)),
            )
    });

    let button = div()
        .id("quick-reaction-button")
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .size(px(BUTTON_SIZE))
        .rounded_full()
        .cursor_pointer()
        .bg(theme.tokens.bg_theme_contexify)
        .border_1()
        .border_color(theme.tokens.border_primary)
        .shadow_md()
        .hover(move |style| style.bg(bg_hover))
        .child(emoji)
        .children(particles);
    let button = div()
        .id(("quick-reaction", msg.row_anchor_id.0 as usize))
        .occlude()
        .on_hover(move |hovered: &bool, _window, cx| {
            let entered = *hovered;
            let _ = hover_host.update(cx, |this, cx| {
                this.set_overlay_hover(message_id, entered, cx)
            });
        })
        .child(HoldableEmoji::new(
            "quick-reaction-hold",
            button,
            move |cx| {
                let _ = click_host.update(cx, |this, cx| {
                    this.start_quick_reaction_burst(message_id, cx);
                });
                MessagesStore::global(cx).update(cx, |store, cx| {
                    store.add_reaction(target, emoji_id.to_string(), shortname.to_string(), cx);
                });
            },
            move |cx| {
                let _ = hold_host.update(cx, |this, cx| this.open_quick_reaction_settings(cx));
            },
        ));

    Some(
        QuickReactionAnchor {
            message_id,
            scope,
            selection: ctx.selection.clone(),
            button: Some(
                div()
                    .image_cache(ctx.icon_cache.clone())
                    .child(button)
                    .into_any_element(),
            ),
        }
        .into_any_element(),
    )
}

struct QuickReactionAnchor {
    message_id: MessageId,
    scope: TrailingScope,
    selection: SharedSelection,
    button: Option<AnyElement>,
}

impl Element for QuickReactionAnchor {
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
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            position: Position::Absolute,
            inset: Edges::all(px(0.).into()),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let geometry = self
            .selection
            .try_borrow()
            .ok()
            .and_then(|selection| selection.trailing_geometry(self.message_id, self.scope));
        if let (Some(geometry), Some(mut button)) = (geometry, self.button.take()) {
            button.layout_as_root(AvailableSpace::min_size(), window, cx);
            let content_mask = window.content_mask();
            window.defer_draw(
                button,
                button_origin(geometry, bounds),
                0,
                Some(content_mask),
            );
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}

impl IntoElement for QuickReactionAnchor {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    fn row() -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(800.), px(400.)))
    }

    fn now() -> Instant {
        Instant::now()
    }

    struct AnchorHost {
        content: Option<Bounds<Pixels>>,
        button_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    }

    impl gpui::Render for AnchorHost {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            use super::super::selection::{MessageSelectionState, SelectableRegion, TextSegment};

            let message_id = MessageId(1);
            let selection = MessageSelectionState::new_shared();
            selection.borrow_mut().store_segment_buffer(
                message_id,
                SharedString::from("image"),
                vec![TextSegment::block(
                    0..5,
                    std::rc::Rc::new(std::cell::Cell::new(self.content)),
                )],
            );
            div()
                .relative()
                .w(row().size.width)
                .h(row().size.height)
                .child(QuickReactionAnchor {
                    message_id,
                    scope: TrailingScope::AllContent,
                    selection,
                    button: Some(
                        SelectableRegion::new(
                            div()
                                .size(px(BUTTON_SIZE))
                                .child(div().size(px(BUTTON_EMOJI_PX)))
                                .into_any_element(),
                            self.button_bounds.clone(),
                            None,
                        )
                        .into_any_element(),
                    ),
                })
        }
    }

    fn draw_anchor(
        cx: &mut gpui::TestAppContext,
        content: Option<Bounds<Pixels>>,
    ) -> Option<Bounds<Pixels>> {
        let button_bounds = std::rc::Rc::new(std::cell::Cell::new(None));
        let slot = button_bounds.clone();
        let (_host, cx) = cx.add_window_view(move |_, _| AnchorHost {
            content,
            button_bounds: slot,
        });
        cx.run_until_parked();
        button_bounds.get()
    }

    #[gpui::test]
    fn the_deferred_button_is_laid_out_and_drawn_at_the_content_corner(
        cx: &mut gpui::TestAppContext,
    ) {
        let content = Bounds::new(point(px(20.), px(30.)), size(px(200.), px(100.)));
        let drawn = draw_anchor(cx, Some(content)).expect("button was drawn");
        assert_eq!(drawn.origin, point(px(232.), px(106.)));
        assert_eq!(drawn.size, size(px(BUTTON_SIZE), px(BUTTON_SIZE)));
    }

    #[gpui::test]
    fn the_button_stays_inside_the_row_when_the_content_fills_it(cx: &mut gpui::TestAppContext) {
        let content = Bounds::new(point(px(20.), px(30.)), size(row().size.width, px(100.)));
        let drawn = draw_anchor(cx, Some(content)).expect("button was drawn");
        assert_eq!(drawn.right(), row().right());
    }

    struct TextWithImageHost {
        scope: TrailingScope,
        text_bounds: BoundsCell,
        image_bounds: BoundsCell,
        button_bounds: BoundsCell,
    }

    impl gpui::Render for TextWithImageHost {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            use super::super::selection::{MessageSelectionState, TextSegment};

            let message_id = MessageId(1);
            let selection = MessageSelectionState::new_shared();
            let text = gpui::StyledText::new("hello");
            let image_bounds = self.image_bounds.clone();
            {
                let mut selection = selection.borrow_mut();
                selection.registry.insert(message_id, text.layout().clone());
                selection.store_segment_buffer(
                    message_id,
                    "hello img".into(),
                    vec![TextSegment::block(5..9, image_bounds.clone())],
                );
                selection.register_corner(message_id, CornerKind::Content, image_bounds.clone());
            }
            div()
                .relative()
                .w(row().size.width)
                .flex()
                .flex_col()
                .items_start()
                .child(SelectableRegion::new(
                    text.into_any_element(),
                    self.text_bounds.clone(),
                    None,
                ))
                .child(SelectableRegion::new(
                    div().w(px(300.)).h(px(200.)).into_any_element(),
                    image_bounds,
                    None,
                ))
                .child(QuickReactionAnchor {
                    message_id,
                    scope: self.scope,
                    selection,
                    button: Some(
                        SelectableRegion::new(
                            div().size(px(BUTTON_SIZE)).into_any_element(),
                            self.button_bounds.clone(),
                            None,
                        )
                        .into_any_element(),
                    ),
                })
        }
    }

    fn draw_text_with_image(
        cx: &mut gpui::TestAppContext,
        scope: TrailingScope,
    ) -> [Bounds<Pixels>; 3] {
        let cells = [(); 3].map(|_| BoundsCell::default());
        let [text_bounds, image_bounds, button_bounds] = cells.clone();
        let (_host, cx) = cx.add_window_view(move |_, _| TextWithImageHost {
            scope,
            text_bounds,
            image_bounds,
            button_bounds,
        });
        cx.run_until_parked();
        cells.map(|cell| cell.get().expect("element was drawn"))
    }

    #[gpui::test]
    fn text_with_an_image_puts_the_button_at_the_bottom_of_the_image(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut msg = Message::new(MessageId(1), "hello", "u1", "U1", 100);
        assert!(!has_trailing_media(&msg));
        msg.attachments = vec![Default::default()];
        let scope = quick_reaction_scope(has_trailing_media(&msg), false, Some(Some(&(0..5))));
        let [_, image, button] = draw_text_with_image(cx, scope);
        assert_eq!(button.left(), image.right() + px(CONTENT_GAP));
        assert_eq!(button.bottom(), image.bottom());
    }

    #[gpui::test]
    fn plain_text_is_still_located_when_the_message_has_other_segments(
        cx: &mut gpui::TestAppContext,
    ) {
        for has_preview in [false, true] {
            let scope = quick_reaction_scope(false, has_preview, Some(Some(&(0..5))));
            let [text, _, button] = draw_text_with_image(cx, scope);
            assert_eq!(button.left(), text.right() + px(CONTENT_GAP));
            assert!((button.center().y - text.center().y).abs() <= px(1.));
        }
    }

    #[gpui::test]
    fn the_button_is_not_drawn_without_content_geometry(cx: &mut gpui::TestAppContext) {
        assert_eq!(draw_anchor(cx, None), None);
    }

    #[test]
    fn a_text_end_puts_the_button_after_the_last_word_centered_on_the_line() {
        let origin = button_origin(
            TrailingGeometry::Inline {
                end: point(px(100.), px(40.)),
                line_height: px(22.),
            },
            row(),
        );
        assert_eq!(origin, point(px(112.), px(39.)));
    }

    #[test]
    fn a_block_puts_the_button_beside_its_bottom_right_corner() {
        let block = Bounds::new(point(px(10.), px(20.)), size(px(300.), px(200.)));
        let origin = button_origin(TrailingGeometry::Block(block), row());
        assert_eq!(origin, point(px(322.), px(196.)));
    }

    #[test]
    fn full_width_content_still_leaves_room_for_the_button() {
        let content_right = row().right() - px(super::super::context::CONTENT_RIGHT_PAD);
        let block = Bounds::from_corners(point(px(72.), px(0.)), point(content_right, px(200.)));
        let origin = button_origin(TrailingGeometry::Block(block), row());
        assert_eq!(origin.x, content_right + px(CONTENT_GAP));
    }

    #[test]
    fn cards_and_media_anchor_to_their_whole_content() {
        let text = 0..12;
        for preview in [false, true] {
            assert_eq!(
                quick_reaction_scope(true, preview, Some(Some(&text))),
                TrailingScope::AllContent
            );
            assert_eq!(
                quick_reaction_scope(true, preview, None),
                TrailingScope::AllContent
            );
        }
    }

    #[test]
    fn text_without_a_trailing_block_keeps_the_button_after_the_text() {
        let text = 0..12;
        assert_eq!(
            quick_reaction_scope(false, false, Some(Some(&text))),
            TrailingScope::TextUpTo(12)
        );
        let empty = 0..0;
        assert_eq!(
            quick_reaction_scope(false, false, Some(Some(&empty))),
            TrailingScope::AllContent
        );
        assert_eq!(
            quick_reaction_scope(false, false, Some(None)),
            TrailingScope::AllContent
        );
        assert_eq!(
            quick_reaction_scope(false, false, None),
            TrailingScope::TextUpTo(usize::MAX)
        );
    }

    #[test]
    fn a_trailing_preview_takes_the_button_and_keeps_the_text_as_fallback() {
        let text = 0..12;
        assert_eq!(
            quick_reaction_scope(false, true, Some(Some(&text))),
            TrailingScope::Preview { text_up_to: 12 }
        );
        assert_eq!(
            quick_reaction_scope(false, true, None),
            TrailingScope::Preview {
                text_up_to: usize::MAX
            }
        );
    }

    fn link(kind: LinkKind) -> MessageSpan {
        MessageSpan::Link {
            text: "https://youtu.be/x".into(),
            url: "https://youtu.be/x".into(),
            kind,
        }
    }

    #[test]
    fn only_a_social_link_closing_the_message_counts_as_a_trailing_preview() {
        let text = |value: &str| MessageSpan::Text(value.into());
        assert!(ends_with_social_link(&[link(LinkKind::YouTube)]));
        assert!(ends_with_social_link(&[
            text("look "),
            link(LinkKind::TikTok),
            text(
                "  
"
            ),
        ]));
        assert!(!ends_with_social_link(&[
            link(LinkKind::YouTube),
            text(" nice")
        ]));
        assert!(!ends_with_social_link(&[link(LinkKind::Plain)]));
        assert!(!ends_with_social_link(&[]));
    }

    #[test]
    fn an_edited_message_keeps_the_button_after_its_text() {
        let mut msg = Message::new(MessageId(1), "https://youtu.be/x", "u1", "U1", 100);
        msg.spans = vec![link(LinkKind::YouTube)];
        assert!(has_trailing_preview(&msg));
        msg.is_edited = true;
        assert!(!has_trailing_preview(&msg));
        msg.is_edited = false;
        msg.spans = vec![MessageSpan::Text("plain".into())];
        assert!(!has_trailing_preview(&msg));
    }

    #[test]
    fn pop_scale_follows_the_keyframes() {
        assert_eq!(pop_scale(0.), 1.);
        assert!((pop_scale(0.35) - 1.3).abs() < 1e-5);
        assert!((pop_scale(0.7) - 0.94).abs() < 1e-5);
        assert_eq!(pop_scale(1.), 1.);
        assert_eq!(pop_scale(-1.), 1.);
        assert_eq!(pop_scale(2.), 1.);
        assert!(pop_scale(0.175) > 1. && pop_scale(0.175) < 1.3);
    }

    #[test]
    fn particles_fade_in_then_out() {
        assert_eq!(fade(0., BURST_FADE_IN_END), 0.);
        assert_eq!(fade(BURST_FADE_IN_END, BURST_FADE_IN_END), 1.);
        assert_eq!(fade(1., BURST_FADE_IN_END), 0.);
    }

    #[test]
    fn burst_spreads_eight_particles_around_the_button() {
        let offsets = burst_offsets();
        assert_eq!(offsets.len(), 8);
        assert!((offsets[0].0).abs() < 1e-4 && (offsets[0].1 + BURST_FAR).abs() < 1e-4);
        let distance = |(x, y): (f32, f32)| (x * x + y * y).sqrt();
        assert!((distance(offsets[1]) - BURST_NEAR).abs() < 1e-4);
        assert!((distance(offsets[2]) - BURST_FAR).abs() < 1e-4);
    }

    #[test]
    fn fly_particles_leave_one_after_another() {
        assert_eq!(fly_progress(0., 0), None);
        let early = fly_total().as_secs_f32();
        let first_tick = FLY_STAGGER.as_secs_f32() / early / 2.;
        assert!(fly_progress(first_tick, 0).is_some());
        assert_eq!(fly_progress(first_tick, 1), None);
        assert_eq!(fly_progress(1., 0), Some(1.));
        assert_eq!(fly_progress(1., FLY_OFFSETS.len() - 1), Some(1.));
    }

    #[test]
    fn a_burst_lives_only_for_its_duration() {
        let mut motion = ReactionMotion::default();
        let start = now();
        motion.start_burst(MessageId(1), start);
        assert!(motion.burst(MessageId(1), start).is_some());
        assert!(motion.burst(MessageId(2), start).is_none());
        assert!(motion.burst(MessageId(1), start + BURST_DURATION).is_none());
    }

    #[test]
    fn restarting_an_effect_gives_it_a_new_identity() {
        let mut motion = ReactionMotion::default();
        let start = now();
        motion.start_burst(MessageId(1), start);
        let first = motion.burst(MessageId(1), start);
        motion.start_burst(MessageId(1), start);
        let second = motion.burst(MessageId(1), start);
        assert_ne!(first, second);
    }

    #[test]
    fn pops_are_tracked_per_reaction() {
        let mut motion = ReactionMotion::default();
        let start = now();
        motion.start_pop(MessageId(1), "42".into(), start);
        motion.start_pop(MessageId(1), "7".into(), start);
        assert!(motion.pop(MessageId(1), "42", start).is_some());
        assert!(motion.pop(MessageId(1), "7", start).is_some());
        assert!(motion.pop(MessageId(1), "9", start).is_none());
        assert!(motion.pop(MessageId(2), "42", start).is_none());
        assert!(
            motion
                .pop(MessageId(1), "42", start + pill_effect_duration())
                .is_none()
        );
    }

    #[test]
    fn starting_an_effect_prunes_finished_ones_and_clear_drops_all() {
        let mut motion = ReactionMotion::default();
        let start = now();
        motion.start_burst(MessageId(1), start);
        motion.start_pop(MessageId(1), "42".into(), start);
        let later = start + pill_effect_duration() + BURST_DURATION;
        motion.start_burst(MessageId(2), later);
        assert!(!motion.bursts.contains_key(&MessageId(1)));
        assert!(!motion.pops.contains_key(&MessageId(1)));
        motion.clear();
        assert!(motion.burst(MessageId(2), later).is_none());
    }
}
