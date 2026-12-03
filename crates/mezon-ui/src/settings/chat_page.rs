use crate::chat::message::{QuickReactionCell, ReactionPicker, ReactionPickerEvent};
use crate::components::primitives::{Label, Switch, h_flex, v_flex};
use crate::image_cache::{ICON_ENTRY_MAX_BYTES, LruImageCache};
use crate::theme::ActiveTheme;
use gpui::{
    Context, DismissEvent, Entity, Focusable, FontWeight, ObjectFit, Subscription, Window, div,
    img, prelude::*, px,
};
use mezon_store::{DmSettingStore, EmojiStore, Settings};

const QUICK_REACTION_PREVIEW_PX: f32 = 24.;
const QUICK_REACTION_PICKER_HEIGHT: f32 = 400.;
const QUICK_REACTION_PREVIEW_CACHE_CAPACITY: usize = 4;
const QUICK_REACTION_PREVIEW_CACHE_BYTES: u64 =
    ICON_ENTRY_MAX_BYTES * QUICK_REACTION_PREVIEW_CACHE_CAPACITY as u64;

pub struct ChatPage {
    settings: Entity<Settings>,
    quick_reaction: Option<QuickReactionCell>,
    quick_reaction_cache: Entity<LruImageCache>,
    quick_reaction_picker: Option<Entity<ReactionPicker>>,
    _quick_reaction_picker_subs: Vec<Subscription>,
}

impl ChatPage {
    pub fn new(settings: Entity<Settings>, cx: &mut Context<Self>) -> Self {
        cx.observe(&settings, |this, _, cx| {
            this.refresh_quick_reaction(cx);
            if !this.settings.read(cx).quick_reaction_enabled {
                this.close_quick_reaction_picker(cx);
            }
            cx.notify();
        })
        .detach();
        if let Some(dm_setting) = DmSettingStore::try_global(cx) {
            cx.observe(&dm_setting, |_, _, cx| cx.notify()).detach();
        }
        if let Some(emoji_store) = EmojiStore::try_global(cx) {
            cx.observe(&emoji_store, |this, _, cx| {
                if this.refresh_quick_reaction(cx) {
                    cx.notify();
                }
            })
            .detach();
        }
        let quick_reaction =
            QuickReactionCell::resolve(settings.read(cx).quick_reaction_emoji_id.as_deref(), cx);
        let quick_reaction_cache = cx.new(|cx| {
            LruImageCache::icon_thumbnail(
                "quick-reaction-preview",
                QUICK_REACTION_PREVIEW_CACHE_CAPACITY,
                QUICK_REACTION_PREVIEW_CACHE_BYTES,
                ICON_ENTRY_MAX_BYTES,
                cx,
            )
        });
        Self {
            settings,
            quick_reaction,
            quick_reaction_cache,
            quick_reaction_picker: None,
            _quick_reaction_picker_subs: Vec::new(),
        }
    }

    fn toggle_quick_reaction_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_reaction_picker.is_some() {
            self.close_quick_reaction_picker(cx);
            return;
        }
        let picker = cx.new(|cx| ReactionPicker::new_settings(window, cx));
        let picked = cx.subscribe(&picker, |this, _, event: &ReactionPickerEvent, cx| {
            let ReactionPickerEvent::Picked { emoji_id, .. } = event;
            if !emoji_id.is_empty() {
                let emoji_id = emoji_id.clone();
                this.settings.update(cx, |settings, cx| {
                    settings.quick_reaction_emoji_id = Some(emoji_id);
                    cx.notify();
                });
                mezon_store::schedule_settings_save(&this.settings, cx);
            }
            this.close_quick_reaction_picker(cx);
        });
        let dismissed = cx.subscribe(&picker, |this, _, _: &DismissEvent, cx| {
            this.close_quick_reaction_picker(cx);
        });
        window.focus(&picker.focus_handle(cx), cx);
        self.quick_reaction_picker = Some(picker);
        self._quick_reaction_picker_subs = vec![picked, dismissed];
        cx.notify();
    }

    fn refresh_quick_reaction(&mut self, cx: &Context<Self>) -> bool {
        let next = QuickReactionCell::resolve(
            self.settings.read(cx).quick_reaction_emoji_id.as_deref(),
            cx,
        );
        if self.quick_reaction == next {
            return false;
        }
        self.quick_reaction = next;
        true
    }

    fn close_quick_reaction_picker(&mut self, cx: &mut Context<Self>) {
        self.quick_reaction_picker = None;
        self._quick_reaction_picker_subs.clear();
        cx.notify();
    }

    fn toggle_quick_reaction(&mut self, cx: &mut Context<Self>) {
        self.settings.update(cx, |settings, cx| {
            settings.quick_reaction_enabled = !settings.quick_reaction_enabled;
            cx.notify();
        });
        mezon_store::schedule_settings_save(&self.settings, cx);
    }

    fn quick_reaction_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let locale = self.settings.read(cx).language.clone();
        let enabled = self.settings.read(cx).quick_reaction_enabled;
        let current_src = self.quick_reaction.as_ref().map(|cell| cell.src.clone());
        let bg_hover = theme.bg_hover;
        let change_button = enabled.then(|| {
            div()
                .id("quick-reaction-change")
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .cursor_pointer()
                .text_color(theme.text_primary)
                .hover(move |style| style.bg(bg_hover))
                .children(current_src.map(|src| {
                    img(src)
                        .size(px(QUICK_REACTION_PREVIEW_PX))
                        .object_fit(ObjectFit::ScaleDown)
                        .image_cache(&self.quick_reaction_cache)
                }))
                .child(mezon_i18n::t(&locale, "setting.chat.quickReaction.change"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_quick_reaction_picker(window, cx);
                }))
        });
        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(
                        Label::new(mezon_i18n::t(&locale, "setting.chat.quickReaction.title"))
                            .text_base()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_primary),
                    )
                    .child(
                        Label::new(mezon_i18n::t(
                            &locale,
                            "setting.chat.quickReaction.description",
                        ))
                        .text_sm()
                        .text_color(theme.tokens.text_theme_primary),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .children(change_button)
                    .child(
                        Switch::new("quick-reaction-enabled")
                            .checked(enabled)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_quick_reaction(cx);
                            })),
                    ),
            );
        v_flex()
            .w_full()
            .gap_3()
            .rounded_lg()
            .bg(theme.tokens.theme_setting_nav)
            .border_1()
            .border_color(theme.border)
            .p_4()
            .child(header)
            .when_some(self.quick_reaction_picker.clone(), |card, picker| {
                card.child(
                    div()
                        .w_full()
                        .h(px(QUICK_REACTION_PICKER_HEIGHT))
                        .child(picker),
                )
            })
    }

    fn toggle_row(
        &self,
        id: &'static str,
        title_key: &'static str,
        description_key: &'static str,
        checked: bool,
        toggle: impl Fn(&mut Settings) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let locale = self.settings.read(cx).language.clone();
        let settings = self.settings.clone();
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_4()
            .rounded_lg()
            .bg(theme.tokens.theme_setting_nav)
            .border_1()
            .border_color(theme.border)
            .p_4()
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(
                        Label::new(mezon_i18n::t(&locale, title_key))
                            .text_base()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_primary),
                    )
                    .child(
                        Label::new(mezon_i18n::t(&locale, description_key))
                            .text_sm()
                            .text_color(theme.tokens.text_theme_primary),
                    ),
            )
            .child(
                Switch::new(id)
                    .checked(checked)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.update(cx, |s, cx| {
                            toggle(s);
                            cx.notify();
                        });
                        mezon_store::schedule_settings_save(&settings, cx);
                        cx.notify();
                    })),
            )
    }

    fn only_friends_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let checked =
            DmSettingStore::try_global(cx).is_some_and(|store| store.read(cx).only_friends_dm());
        let theme = cx.theme().clone();
        let locale = self.settings.read(cx).language.clone();
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_4()
            .rounded_lg()
            .bg(theme.tokens.theme_setting_nav)
            .border_1()
            .border_color(theme.border)
            .p_4()
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(
                        Label::new(mezon_i18n::t(&locale, "setting.chat.onlyFriendsDm.title"))
                            .text_base()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_primary),
                    )
                    .child(
                        Label::new(mezon_i18n::t(
                            &locale,
                            "setting.chat.onlyFriendsDm.description",
                        ))
                        .text_sm()
                        .text_color(theme.tokens.text_theme_primary),
                    ),
            )
            .child(
                Switch::new("only-friends-dm")
                    .checked(checked)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let Some(store) = DmSettingStore::try_global(cx) else {
                            return;
                        };
                        let enabled = !store.read(cx).only_friends_dm();
                        store.update(cx, |store, cx| store.set_only_friends(enabled, cx));
                    })),
            )
    }
}

impl Render for ChatPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let quick = self.settings.read(cx).quick_replies_enabled;
        v_flex()
            .w_full()
            .gap_3()
            .child(self.toggle_row(
                "quick-replies-enabled",
                "setting.chat.quickReplies.title",
                "setting.chat.quickReplies.description",
                quick,
                |s| s.quick_replies_enabled = !s.quick_replies_enabled,
                cx,
            ))
            .child(self.only_friends_row(cx))
            .child(self.quick_reaction_row(cx))
    }
}
