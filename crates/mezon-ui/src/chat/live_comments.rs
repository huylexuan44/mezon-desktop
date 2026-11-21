use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Entity, Focusable, FontWeight, Hsla, MouseButton,
    SharedString, Window, div, prelude::*, px,
};
use ui::Tooltip;

use crate::components::primitives::{Avatar, Icon, IconName, Input, InputState};
use crate::theme::ActiveTheme;

const LIVE_COMMENT_FADE_IN: Duration = Duration::from_millis(300);
const LIVE_COMMENT_SLIDE_PX: f32 = 16.;
const LIVE_COMMENT_OVERLAY_BOTTOM_PX: f32 = 132.;
const LIVE_COMMENT_MAX_WIDTH_PX: f32 = 280.;
const LIVE_COMMENT_SURFACE_ALPHA: f32 = 0.96;
const LIVE_COMMENT_BUBBLE_ALPHA: f32 = 0.85;
const LIVE_COMMENT_FAILED_COLOR: u32 = 0xdc2626;
const LIVE_COMMENT_SENDING_ALPHA: f32 = 0.6;
const LIVE_COMMENT_HIDE_BUTTON_ALPHA: f32 = 0.85;
const LIVE_COMMENT_HIDE_BUTTON_IDLE_OPACITY: f32 = 0.7;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveCommentSide {
    Left,
    Right,
}

pub(crate) struct LiveCommentView {
    pub(crate) key: u64,
    pub(crate) name: SharedString,
    pub(crate) avatar_url: SharedString,
    pub(crate) content: SharedString,
    pub(crate) sending: bool,
    pub(crate) failed: bool,
}

fn with_alpha(color: impl Into<Hsla>, alpha: f32) -> Hsla {
    let mut hsla = color.into();
    hsla.a = alpha;
    hsla
}

fn prefixed_id(prefix: &'static str, suffix: &'static str) -> SharedString {
    match (prefix, suffix) {
        ("voice", "live-comment") => SharedString::new_static("voice-live-comment"),
        ("voice", "live-comment-in") => SharedString::new_static("voice-live-comment-in"),
        ("voice", "live-comments-hide") => SharedString::new_static("voice-live-comments-hide"),
        ("voice", "comment-input") => SharedString::new_static("voice-comment-input"),
        ("voice", "comment-send-btn") => SharedString::new_static("voice-comment-send-btn"),
        ("stream", "live-comment") => SharedString::new_static("stream-live-comment"),
        ("stream", "live-comment-in") => SharedString::new_static("stream-live-comment-in"),
        ("stream", "live-comments-hide") => SharedString::new_static("stream-live-comments-hide"),
        ("stream", "comment-input") => SharedString::new_static("stream-comment-input"),
        ("stream", "comment-send-btn") => SharedString::new_static("stream-comment-send-btn"),
        _ => SharedString::from(format!("{prefix}-{suffix}")),
    }
}

pub(crate) fn live_comment_bubble(
    id_prefix: &'static str,
    view: LiveCommentView,
    locale: &str,
    cx: &App,
) -> AnyElement {
    let seq = view.key as usize;
    let mut avatar = Avatar::new().size_px(px(26.));
    if !view.avatar_url.is_empty() {
        avatar = avatar.src(view.avatar_url);
    }
    let tokens = &cx.theme().tokens;
    let content_color: Hsla = if view.sending {
        with_alpha(tokens.text_theme_message, LIVE_COMMENT_SENDING_ALPHA)
    } else {
        tokens.text_theme_message.into()
    };
    div()
        .id((prefixed_id(id_prefix, "live-comment"), seq))
        .relative()
        .max_w(px(LIVE_COMMENT_MAX_WIDTH_PX))
        .flex()
        .flex_row()
        .items_start()
        .gap_2()
        .px(px(12.))
        .py(px(8.))
        .rounded(px(14.))
        .bg(with_alpha(
            tokens.theme_setting_primary,
            LIVE_COMMENT_BUBBLE_ALPHA,
        ))
        .border_1()
        .border_color(tokens.theme_border_input)
        .shadow_md()
        .child(div().flex_none().pt(px(2.)).child(avatar))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .overflow_hidden()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_theme_primary)
                        .truncate()
                        .child(view.name),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(content_color)
                        .whitespace_normal()
                        .line_clamp(3)
                        .child(view.content),
                )
                .when(view.failed, |col| {
                    col.child(
                        div()
                            .text_xs()
                            .text_color(gpui::rgb(LIVE_COMMENT_FAILED_COLOR))
                            .child(mezon_i18n::t(locale, "meeting.chat.failed")),
                    )
                }),
        )
        .with_animation(
            (prefixed_id(id_prefix, "live-comment-in"), seq),
            Animation::new(LIVE_COMMENT_FADE_IN).with_easing(gpui::ease_out_quint()),
            |el, delta| {
                el.top(px(LIVE_COMMENT_SLIDE_PX * (1. - delta)))
                    .opacity(delta)
            },
        )
        .into_any_element()
}

pub(crate) fn live_comment_stack(
    id_prefix: &'static str,
    side: LiveCommentSide,
    views: impl Iterator<Item = LiveCommentView>,
    on_hide: impl Fn(&mut App) + 'static,
    locale: &str,
    cx: &App,
) -> Option<AnyElement> {
    let mut comments = views.peekable();
    comments.peek()?;
    let tokens = &cx.theme().tokens;
    let hide_surface = tokens.theme_setting_primary;
    let hide_button = div()
        .id(prefixed_id(id_prefix, "live-comments-hide"))
        .flex()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded_full()
        .bg(with_alpha(hide_surface, LIVE_COMMENT_HIDE_BUTTON_ALPHA))
        .border_1()
        .border_color(tokens.theme_border_input)
        .opacity(LIVE_COMMENT_HIDE_BUTTON_IDLE_OPACITY)
        .hover(move |s| s.bg(hide_surface).opacity(1.))
        .cursor_pointer()
        .occlude()
        .tooltip(Tooltip::text(mezon_i18n::t(
            locale,
            "channelVoice.comment.hide",
        )))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            on_hide(cx);
        })
        .child(
            Icon::new(IconName::EyeOff)
                .size(px(14.))
                .text_color(tokens.text_theme_message),
        );
    let stack = div()
        .absolute()
        .bottom(px(LIVE_COMMENT_OVERLAY_BOTTOM_PX))
        .max_w(px(LIVE_COMMENT_MAX_WIDTH_PX))
        .flex()
        .flex_col()
        .gap_2();
    let stack = match side {
        LiveCommentSide::Left => stack.left(px(16.)).items_start(),
        LiveCommentSide::Right => stack.right(px(16.)).items_end(),
    };
    Some(
        stack
            .child(hide_button)
            .children(comments.map(|view| live_comment_bubble(id_prefix, view, locale, cx)))
            .into_any_element(),
    )
}

pub(crate) fn live_comment_input(
    id_prefix: &'static str,
    input: &Entity<InputState>,
    on_send: impl Fn(&mut App) + 'static,
    locale: &str,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let tokens = &cx.theme().tokens;
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    let has_text = !input.read(cx).value().trim().is_empty();
    let send_bg = tokens.bg_button_primary;
    let send_hover = tokens.bg_button_primary_hover;
    div()
        .id(prefixed_id(id_prefix, "comment-input"))
        .occlude()
        .w(px(LIVE_COMMENT_MAX_WIDTH_PX + 40.))
        .h(px(44.))
        .pl(px(14.))
        .pr(px(6.))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded_full()
        .bg(with_alpha(
            tokens.theme_setting_primary,
            LIVE_COMMENT_SURFACE_ALPHA,
        ))
        .border_1()
        .border_color(if focused {
            tokens.border_focus
        } else {
            tokens.theme_border_input
        })
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div().flex_none().flex().items_center().child(
                Icon::new(IconName::MessageIcon)
                    .size(px(16.))
                    .text_color(tokens.text_theme_primary),
            ),
        )
        .child(div().flex_1().min_w_0().child(Input::new(input)))
        .child(
            div()
                .id(prefixed_id(id_prefix, "comment-send-btn"))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(32.))
                .rounded_full()
                .bg(if has_text {
                    send_bg
                } else {
                    tokens.theme_input
                })
                .when(has_text, |btn| {
                    btn.hover(move |s| s.bg(send_hover))
                        .cursor_pointer()
                        .tooltip(Tooltip::text(mezon_i18n::t(
                            locale,
                            "channelVoice.comment.button",
                        )))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            on_send(cx);
                        })
                })
                .child(
                    Icon::new(IconName::ArrowUp)
                        .size(px(14.))
                        .text_color(if has_text {
                            gpui::rgb(0xffffff)
                        } else {
                            tokens.text_theme_primary
                        }),
                ),
        )
        .into_any_element()
}
