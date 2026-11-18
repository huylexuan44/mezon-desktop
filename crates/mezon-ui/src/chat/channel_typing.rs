use std::time::Duration;

use gpui::{
    Context, Entity, FontWeight, Hsla, Render, SharedString, Subscription, Task, Window, div,
    prelude::*, px,
};
use mezon_store::{ChannelId, ChannelTypingState, PresenceEvent, PresenceStore, Settings};

use crate::theme::ActiveTheme;

pub struct ChannelTyping {
    channel_id: Option<ChannelId>,
    is_typing_suffix: SharedString,
    several_people: SharedString,
    dots_step: usize,
    _dots_ticker: Option<Task<()>>,
    _presence_sub: Subscription,
    _settings_sub: Subscription,
}

enum TypingContent {
    One {
        name: SharedString,
        suffix: SharedString,
    },
    Several(SharedString),
}

impl ChannelTyping {
    pub fn new(settings: &Entity<Settings>, cx: &mut Context<Self>) -> Self {
        let (is_typing_suffix, several_people) = Self::i18n_labels(&settings.read(cx).language);
        let _presence_sub = cx.subscribe(&PresenceStore::global(cx), |this, _, event, cx| {
            if let PresenceEvent::TypingChanged { channel_id } = event
                && this.channel_id == Some(*channel_id)
            {
                this.update_dots_ticker(cx);
                cx.notify();
            }
        });
        let _settings_sub = cx.observe(settings, |this, settings, cx| {
            let (is_typing_suffix, several_people) = Self::i18n_labels(&settings.read(cx).language);
            this.is_typing_suffix = is_typing_suffix;
            this.several_people = several_people;
            cx.notify();
        });
        Self {
            channel_id: None,
            is_typing_suffix,
            several_people,
            dots_step: 0,
            _dots_ticker: None,
            _presence_sub,
            _settings_sub,
        }
    }

    fn i18n_labels(locale: &str) -> (SharedString, SharedString) {
        let suffix = mezon_i18n::t(locale, "common.isTyping")
            .trim()
            .trim_end_matches(['.', '…'])
            .to_owned();
        (
            SharedString::from(suffix),
            SharedString::from(mezon_i18n::t(locale, "common.severalPeopleTyping")),
        )
    }

    pub fn sync(&mut self, channel_id: Option<ChannelId>, cx: &mut Context<Self>) {
        if self.channel_id == channel_id {
            return;
        }
        self.channel_id = channel_id;
        self.update_dots_ticker(cx);
        cx.notify();
    }

    fn update_dots_ticker(&mut self, cx: &mut Context<Self>) {
        let shows_dots = matches!(self.content(cx), Some(TypingContent::One { .. }));
        if !shows_dots {
            self._dots_ticker = None;
            self.dots_step = 0;
            return;
        }
        if self._dots_ticker.is_some() {
            return;
        }
        self._dots_ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TYPING_STEP).await;
                let advanced = this.update(cx, |this, cx| {
                    this.dots_step = (this.dots_step + 1) % TYPING_STEPS_PER_CYCLE;
                    cx.notify();
                });
                if advanced.is_err() {
                    break;
                }
            }
        }));
    }

    fn content(&self, cx: &Context<Self>) -> Option<TypingContent> {
        let channel_id = self.channel_id?;
        match PresenceStore::global(cx)
            .read(cx)
            .channel_typing_state(channel_id)
        {
            ChannelTypingState::Idle => None,
            ChannelTypingState::One(name) => Some(TypingContent::One {
                name,
                suffix: self.is_typing_suffix.clone(),
            }),
            ChannelTypingState::Several => {
                Some(TypingContent::Several(self.several_people.clone()))
            }
        }
    }
}

impl Render for ChannelTyping {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (primary, active) = {
            let theme = cx.theme();
            (theme.tokens.text_theme_primary, theme.tokens.text_secondary)
        };
        let bar = div()
            .pl_3()
            .pr_1()
            .h(px(16.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_xs()
            .line_height(px(16.))
            .text_color(primary);
        match self.content(cx) {
            Some(TypingContent::One { name, suffix }) => {
                bar.child(typing_dots(primary, self.dots_step)).child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .mr(px(2.))
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(active)
                                .child(name),
                        )
                        .child(div().flex_none().text_color(primary).child(suffix)),
                )
            }
            Some(TypingContent::Several(text)) => bar.child(text),
            None => bar,
        }
    }
}

const TYPING_ICON_SIZE: f32 = 16.;
const TYPING_DOT_SIZE: f32 = 3.5;
const TYPING_DOT_GAP: f32 = 1.5;
const TYPING_DOT_HOP: f32 = 2.;
const TYPING_DOT_MIN_OPACITY: f32 = 0.35;
const TYPING_STEP: Duration = Duration::from_millis(111);
const TYPING_STEPS_PER_CYCLE: usize = 11;
const TYPING_STAGGER_STEPS: usize = 2;
const TYPING_ACTIVE: f32 = 0.6;

fn typing_dot_lift(phase: f32) -> f32 {
    if phase < TYPING_ACTIVE {
        (phase / TYPING_ACTIVE * std::f32::consts::PI).sin().powi(2)
    } else {
        0.
    }
}

fn typing_dots(color: impl Into<Hsla>, step: usize) -> impl IntoElement {
    let color = color.into();
    let dot = move |index: usize| {
        let local =
            (step + TYPING_STEPS_PER_CYCLE - index * TYPING_STAGGER_STEPS) % TYPING_STEPS_PER_CYCLE;
        let lift = typing_dot_lift(local as f32 / TYPING_STEPS_PER_CYCLE as f32);
        div()
            .relative()
            .top(px(-TYPING_DOT_HOP * lift))
            .size(px(TYPING_DOT_SIZE))
            .rounded_full()
            .bg(color)
            .opacity(TYPING_DOT_MIN_OPACITY + (1. - TYPING_DOT_MIN_OPACITY) * lift)
    };
    div()
        .flex_none()
        .size(px(TYPING_ICON_SIZE))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(TYPING_DOT_GAP))
        .pt(px(TYPING_DOT_HOP / 2.))
        .child(dot(0))
        .child(dot(1))
        .child(dot(2))
}
