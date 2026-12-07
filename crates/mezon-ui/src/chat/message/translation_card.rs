use gpui::{
    Anchor, AnyElement, App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable,
    FontWeight, SharedString, Subscription, Window, div, prelude::*, px,
};
use mezon_store::{
    Message, MessageRef, TRANSLATE_LANGUAGES, TranslateStore, TranslationStatus,
    translate_language_label,
};
use ui::PopoverMenu;

use super::context::RowCtx;
use super::message_context_menu::message_is_translatable;
use crate::chat::user_profile_popover::ClickableContainer;
use crate::components::primitives::{
    CopyButton, Icon, IconName, Sizable as _, Size, Spinner, Tooltip,
};
use crate::theme::ActiveTheme;

const LANGUAGE_DROPDOWN_MIN_WIDTH: f32 = 176.0;
const LANGUAGE_DROPDOWN_MAX_HEIGHT: f32 = 240.0;

/// Returns the translated text to render in place of `msg`'s original body when
/// the message is translatable and currently displaying its translation.
pub(super) fn active_in_place_translation(msg: &Message, cx: &App) -> Option<SharedString> {
    if !message_is_translatable(msg) {
        return None;
    }
    TranslateStore::try_global(cx)?
        .read(cx)
        .active_translation_for(msg.message_ref(), &msg.content)
}

/// Renders the compact inline translation footer underneath a message row.
///
/// - `Loading`: spinner + "Translating..." + language picker + close
/// - `Ready` (translated shown in place): "Translated to [lang] · Show original" + copy + close
/// - `Ready` (`showing_original`): "Show translation [lang]" + close
/// - `Error`: error text + "· Retry" + close
pub fn render_translation_footer(msg: &Message, ctx: &RowCtx, cx: &App) -> Option<AnyElement> {
    if !message_is_translatable(msg) {
        return None;
    }
    let store = TranslateStore::try_global(cx)?;
    let target = msg.message_ref();
    let (source_text, target_lang, status, showing_original) = {
        let store_ref = store.read(cx);
        let entry = store_ref.visible_for(target, &msg.content)?;
        (
            entry.source_text.clone(),
            entry.target_lang.clone(),
            entry.status.clone(),
            entry.showing_original,
        )
    };

    let theme = ctx.theme;
    let scope = if ctx.is_topic_box { "topic" } else { "chan" };
    let t = |key: &'static str| mezon_i18n::t(ctx.locale, key);

    let hide_id = SharedString::from(format!(
        "translation-hide-{scope}-{}-{}",
        target.bucket.get(),
        target.id.get()
    ));
    let hide_button = div()
        .id(hide_id)
        .flex()
        .items_center()
        .justify_center()
        .p(px(2.))
        .rounded_sm()
        .cursor_pointer()
        .occlude()
        .hover(|s| s.bg(theme.bg_hover))
        .tooltip(Tooltip::text(t("chat.translation.hide")))
        .child(
            Icon::new(IconName::Close)
                .size(px(12.))
                .text_color(theme.text_secondary),
        )
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if let Some(store) = TranslateStore::try_global(cx) {
                store.update(cx, |store, cx| store.hide(target, cx));
            }
        });

    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1p5()
        .mt_1()
        .w_full()
        .min_w_0()
        .text_xs();

    match status {
        TranslationStatus::Loading => {
            let language_picker =
                render_language_picker(scope, target, source_text, target_lang, ctx);
            row = row
                .child(
                    Spinner::new()
                        .with_size(Size::XSmall)
                        .color(theme.brand.into()),
                )
                .child(
                    div()
                        .text_color(theme.text_secondary)
                        .child(t("chat.translation.translating")),
                )
                .child(language_picker)
                .child(hide_button);
        }
        TranslationStatus::Ready { translated_text } => {
            let language_picker =
                render_language_picker(scope, target, source_text, target_lang, ctx);
            let toggle_id = SharedString::from(format!(
                "translation-toggle-original-{scope}-{}-{}",
                target.bucket.get(),
                target.id.get()
            ));
            let next_showing_original = !showing_original;
            let toggle_label = if showing_original {
                t("chat.translation.showTranslation")
            } else {
                t("chat.translation.showOriginal")
            };
            let toggle_link = div()
                .id(toggle_id)
                .cursor_pointer()
                .occlude()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.brand)
                .hover(|s| s.underline())
                .child(toggle_label)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if let Some(store) = TranslateStore::try_global(cx) {
                        store.update(cx, |store, cx| {
                            store.set_showing_original(target, next_showing_original, cx);
                        });
                    }
                });

            if showing_original {
                row = row
                    .child(
                        Icon::new(IconName::Language)
                            .size(px(13.))
                            .text_color(theme.text_secondary),
                    )
                    .child(toggle_link)
                    .child(language_picker)
                    .child(hide_button);
            } else {
                let copy_wrap_id = SharedString::from(format!(
                    "translation-copy-wrap-{scope}-{}-{}",
                    target.bucket.get(),
                    target.id.get()
                ));
                let copy_id = SharedString::from(format!(
                    "translation-copy-{scope}-{}-{}",
                    target.bucket.get(),
                    target.id.get()
                ));
                let copy_button = div()
                    .id(copy_wrap_id)
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(2.))
                    .rounded_sm()
                    .hover(|s| s.bg(theme.bg_hover))
                    .tooltip(Tooltip::text(t("chat.translation.copy")))
                    .child(CopyButton::new(
                        copy_id,
                        translated_text,
                        theme.text_secondary,
                    ));

                row = row
                    .child(
                        Icon::new(IconName::Language)
                            .size(px(13.))
                            .text_color(theme.brand),
                    )
                    .child(
                        div()
                            .text_color(theme.text_secondary)
                            .child(t("chat.translation.translatedTo")),
                    )
                    .child(language_picker)
                    .child(div().text_color(theme.text_muted).child("·"))
                    .child(toggle_link)
                    .child(copy_button)
                    .child(hide_button);
            }
        }
        TranslationStatus::Error(err) => {
            let failed_prefix = t("chat.translation.failed");
            let message: SharedString = if err.trim().is_empty() {
                failed_prefix.into()
            } else {
                format!("{failed_prefix}: {err}").into()
            };
            let retry_id = SharedString::from(format!(
                "translation-retry-{scope}-{}-{}",
                target.bucket.get(),
                target.id.get()
            ));
            let retry_link = div()
                .id(retry_id)
                .cursor_pointer()
                .occlude()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.brand)
                .hover(|s| s.underline())
                .child(t("chat.translation.retry"))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if let Some(store) = TranslateStore::try_global(cx) {
                        store.update(cx, |store, cx| {
                            store.translate(
                                target,
                                source_text.clone(),
                                target_lang.clone(),
                                true,
                                cx,
                            );
                        });
                    }
                });

            row = row
                .child(
                    Icon::new(IconName::Language)
                        .size(px(13.))
                        .text_color(theme.danger_text),
                )
                .child(
                    div()
                        .text_color(theme.danger_text)
                        .whitespace_normal()
                        .child(message),
                )
                .child(div().text_color(theme.text_muted).child("·"))
                .child(retry_link)
                .child(hide_button);
        }
    }

    Some(row.into_any_element())
}

fn render_language_picker(
    scope: &'static str,
    target: MessageRef,
    source_text: SharedString,
    current_lang: SharedString,
    ctx: &RowCtx,
) -> AnyElement {
    let theme = ctx.theme;
    let label = SharedString::from(translate_language_label(current_lang.as_ref()).to_string());
    let trigger_id = SharedString::from(format!(
        "translation-lang-trigger-{scope}-{}-{}",
        target.bucket.get(),
        target.id.get()
    ));
    let popover_id = SharedString::from(format!(
        "translation-lang-popover-{scope}-{}-{}",
        target.bucket.get(),
        target.id.get()
    ));

    let trigger = ClickableContainer::new(trigger_id).cursor_pointer().child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1p5()
            .py(px(1.))
            .rounded_sm()
            .border_1()
            .border_color(theme.tokens.border_primary)
            .bg(theme.tokens.bg_secondary)
            .hover(|s| s.bg(theme.bg_hover))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.tokens.text_theme_primary)
            .child(div().child(label))
            .child(
                Icon::new(IconName::CaretDown)
                    .size(px(10.))
                    .text_color(theme.text_secondary),
            ),
    );

    PopoverMenu::new(popover_id)
        .menu(move |window, cx| {
            let source_text = source_text.clone();
            let current_lang = current_lang.clone();
            Some(cx.new(|cx| {
                TranslateLanguageDropdown::new(scope, target, source_text, current_lang, window, cx)
            }))
        })
        .anchor(Anchor::TopLeft)
        .attach(Anchor::BottomLeft)
        .trigger(trigger)
        .into_any_element()
}

struct TranslateLanguageDropdown {
    focus_handle: FocusHandle,
    scope: &'static str,
    target: MessageRef,
    source_text: SharedString,
    current_lang: SharedString,
    _blur_sub: Subscription,
}

impl EventEmitter<DismissEvent> for TranslateLanguageDropdown {}

impl Focusable for TranslateLanguageDropdown {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TranslateLanguageDropdown {
    fn new(
        scope: &'static str,
        target: MessageRef,
        source_text: SharedString,
        current_lang: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let blur_sub = cx.on_blur(&focus_handle, window, |_, _, cx| cx.emit(DismissEvent));
        Self {
            focus_handle,
            scope,
            target,
            source_text,
            current_lang,
            _blur_sub: blur_sub,
        }
    }

    fn choose(&mut self, code: &'static str, cx: &mut Context<Self>) {
        let target = self.target;
        let source_text = self.source_text.clone();
        if let Some(store) = TranslateStore::try_global(cx) {
            store.update(cx, |store, cx| {
                store.translate(target, source_text, code, false, cx);
            });
        }
        cx.emit(DismissEvent);
    }
}

impl Render for TranslateLanguageDropdown {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let panel_id = SharedString::from(format!(
            "translation-lang-menu-{}-{}-{}",
            self.scope,
            self.target.bucket.get(),
            self.target.id.get()
        ));
        let mut panel = div()
            .id(panel_id)
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .on_action(cx.listener(|_, _: &::menu::Cancel, _window, cx| {
                cx.emit(DismissEvent);
            }))
            .flex()
            .flex_col()
            .min_w(px(LANGUAGE_DROPDOWN_MIN_WIDTH))
            .max_h(px(LANGUAGE_DROPDOWN_MAX_HEIGHT))
            .overflow_y_scroll()
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.bg_floating)
            .shadow_lg()
            .occlude();

        for lang in TRANSLATE_LANGUAGES {
            let selected = self.current_lang.as_ref().eq_ignore_ascii_case(lang.code);
            let code = lang.code;
            let item_id = SharedString::from(format!(
                "translation-lang-opt-{}-{}-{}-{code}",
                self.scope,
                self.target.bucket.get(),
                self.target.id.get()
            ));
            panel = panel.child(
                div()
                    .id(item_id)
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .rounded_sm()
                    .px_2p5()
                    .py_1p5()
                    .text_xs()
                    .cursor_pointer()
                    .text_color(if selected {
                        theme.tokens.text_theme_primary
                    } else {
                        theme.text_secondary
                    })
                    .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .hover(|s| s.bg(theme.bg_hover))
                    .child(lang.label)
                    .when(selected, |d| {
                        d.child(
                            Icon::new(IconName::Check)
                                .size(px(12.))
                                .text_color(theme.brand),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        cx.stop_propagation();
                        this.choose(code, cx);
                    })),
            );
        }

        panel
    }
}
