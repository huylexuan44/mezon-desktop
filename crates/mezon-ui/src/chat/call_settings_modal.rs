use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, FontWeight, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use mezon_store::{Settings, VoiceCallPipAutoOpen};

use crate::app::shell::Shell;
use crate::components::primitives::{
    Dropdown, DropdownTriggerStyle, Icon, IconName, h_flex, v_flex,
};
use crate::meeting::MeetingView;
use crate::theme::ActiveTheme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallSettingsSection {
    PictureInPicture,
}

impl CallSettingsSection {
    const ALL: [Self; 1] = [Self::PictureInPicture];

    fn label_key(self) -> &'static str {
        match self {
            Self::PictureInPicture => "setting.appSettings.pip",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::PictureInPicture => IconName::ExternalLink,
        }
    }

    fn element_id(self) -> &'static str {
        match self {
            Self::PictureInPicture => "call-settings-nav-pip",
        }
    }
}

fn pip_trigger_label_key(mode: VoiceCallPipAutoOpen) -> &'static str {
    match mode {
        VoiceCallPipAutoOpen::Never => "setting.voice.pipAutoOpen.never",
        VoiceCallPipAutoOpen::WhenSharingScreen => "setting.voice.pipAutoOpen.whenSharingScreen",
        VoiceCallPipAutoOpen::WhenSwitchingAway => "setting.voice.pipAutoOpen.whenSwitchingAway",
        VoiceCallPipAutoOpen::Always => "setting.voice.pipAutoOpen.always",
    }
}

fn pip_trigger_index(mode: VoiceCallPipAutoOpen) -> Option<usize> {
    VoiceCallPipAutoOpen::ALL.iter().position(|m| *m == mode)
}

impl EventEmitter<DismissEvent> for CallSettingsModal {}

pub struct CallSettingsModal {
    focus_handle: FocusHandle,
    settings: Entity<Settings>,
    locale: String,
    section: CallSettingsSection,
    pip_trigger_labels: Vec<SharedString>,
    pip_dropdown_open: bool,
    _settings_observe: Subscription,
}

impl CallSettingsModal {
    pub fn show(window: &mut Window, cx: &mut App) {
        let Some(settings) = Settings::try_global(cx) else {
            return;
        };
        let view = cx.new(|cx| Self::new(settings, cx));
        let focus_handle = view.read(cx).focus_handle.clone();
        window.focus(&focus_handle, cx);
        if let Some(Some(meeting)) = window.root::<MeetingView>() {
            meeting.update(cx, |meeting, cx| meeting.show_modal(view, window, cx));
            return;
        }
        Shell::global(cx).update(cx, |shell, cx| shell.show_modal(view.into(), cx));
    }

    fn new(settings: Entity<Settings>, cx: &mut Context<Self>) -> Self {
        let locale = settings.read(cx).language.clone();
        let pip_trigger_labels = VoiceCallPipAutoOpen::ALL
            .iter()
            .map(|mode| SharedString::from(mezon_i18n::t(&locale, pip_trigger_label_key(*mode))))
            .collect();
        Self {
            focus_handle: cx.focus_handle(),
            _settings_observe: cx.observe(&settings, |_, _, cx| cx.notify()),
            settings,
            locale,
            section: CallSettingsSection::PictureInPicture,
            pip_trigger_labels,
            pip_dropdown_open: false,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.pip_dropdown_open {
            self.pip_dropdown_open = false;
            cx.notify();
            return;
        }
        cx.emit(DismissEvent);
        let owner = cx.entity_id();
        Shell::global(cx).update(cx, |shell, cx| shell.close_modal_if_current(owner, cx));
    }

    fn set_pip_auto_open(&mut self, mode: VoiceCallPipAutoOpen, cx: &mut Context<Self>) {
        self.pip_dropdown_open = false;
        self.settings.update(cx, |s, cx| {
            if s.voice_call_pip_auto_open != mode {
                s.voice_call_pip_auto_open = mode;
                cx.notify();
            }
        });
        mezon_store::schedule_settings_save(&self.settings, cx);
        cx.notify();
    }

    fn render_nav(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme();
        let active_bg = theme.tokens.bg_item_hover;
        let text_active = theme.tokens.text_theme_message;
        let text_idle = theme.tokens.text_theme_primary;
        v_flex()
            .w(px(232.))
            .flex_none()
            .py(px(20.))
            .pr(px(12.))
            .gap_1()
            .bg(theme.surfaces.primary.ramp())
            .child(
                div()
                    .px(px(24.))
                    .pb(px(16.))
                    .text_xl()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(text_active)
                    .child(mezon_i18n::t(&self.locale, "common.settings")),
            )
            .children(CallSettingsSection::ALL.into_iter().map(|section| {
                let active = section == self.section;
                let color = if active { text_active } else { text_idle };
                h_flex()
                    .id(section.element_id())
                    .h(px(44.))
                    .pl(px(24.))
                    .gap_3()
                    .items_center()
                    .rounded_r_full()
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color)
                    .when(active, |el| el.bg(active_bg))
                    .hover(move |style| style.bg(active_bg))
                    .child(Icon::new(section.icon()).size(px(18.)).text_color(color))
                    .child(mezon_i18n::t(&self.locale, section.label_key()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.section != section {
                            this.section = section;
                            this.pip_dropdown_open = false;
                            cx.notify();
                        }
                    }))
            }))
    }

    fn render_pip_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme();
        let mode = self.settings.read(cx).voice_call_pip_auto_open;
        let this = cx.weak_entity();
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.tokens.text_theme_message)
                    .child(mezon_i18n::t(&self.locale, "setting.voice.pipAutoOpen")),
            )
            .child(
                div()
                    .max_w(px(360.))
                    .text_sm()
                    .text_color(theme.tokens.text_theme_primary)
                    .child(mezon_i18n::t(&self.locale, "setting.pip.autoOpenDesc")),
            )
            .child(
                div().mt(px(12.)).w(px(440.)).child(
                    Dropdown::new("call-settings-pip-auto-open")
                        .trigger_style(DropdownTriggerStyle::InputPrimary)
                        .items(self.pip_trigger_labels.clone())
                        .selected(pip_trigger_index(mode))
                        .open(self.pip_dropdown_open)
                        .on_toggle({
                            let this = this.clone();
                            move |_, cx| {
                                this.update(cx, |modal, cx| {
                                    modal.pip_dropdown_open = !modal.pip_dropdown_open;
                                    cx.notify();
                                })
                                .ok();
                            }
                        })
                        .on_close({
                            let this = this.clone();
                            move |_, cx| {
                                this.update(cx, |modal, cx| {
                                    modal.pip_dropdown_open = false;
                                    cx.notify();
                                })
                                .ok();
                            }
                        })
                        .on_select(move |index, _, cx| {
                            let Some(mode) = VoiceCallPipAutoOpen::ALL.get(index).copied() else {
                                return;
                            };
                            this.update(cx, |modal, cx| modal.set_pip_auto_open(mode, cx))
                                .ok();
                        }),
                ),
            )
    }
}

impl Render for CallSettingsModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nav = self.render_nav(cx);
        let content = match self.section {
            CallSettingsSection::PictureInPicture => self.render_pip_section(cx),
        };
        let theme = cx.theme();
        let close_hover = theme.tokens.bg_item_hover;
        let close_color = theme.tokens.text_theme_primary;
        h_flex()
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .on_action(cx.listener(|this, _: &::menu::Cancel, _, cx| this.close(cx)))
            .w(px(760.))
            .h(px(480.))
            .items_start()
            .rounded_lg()
            .overflow_hidden()
            .border_1()
            .border_color(theme.tokens.border_primary)
            .bg(theme.surfaces.secondary.ramp())
            .shadow_lg()
            .occlude()
            .child(nav.h_full())
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .child(
                        h_flex().w_full().justify_end().p(px(12.)).child(
                            div()
                                .id("call-settings-close")
                                .size(px(36.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .cursor_pointer()
                                .hover(move |style| style.bg(close_hover))
                                .child(
                                    Icon::new(IconName::Close)
                                        .size(px(20.))
                                        .text_color(close_color),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pip_dropdown_open = false;
                                    this.close(cx);
                                })),
                        ),
                    )
                    .child(div().px(px(24.)).child(content)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pip_trigger_has_a_dropdown_row_starting_with_never() {
        assert_eq!(
            VoiceCallPipAutoOpen::ALL.first(),
            Some(&VoiceCallPipAutoOpen::Never)
        );
        for mode in VoiceCallPipAutoOpen::ALL {
            let index = pip_trigger_index(mode).expect("mode listed in the dropdown");
            assert_eq!(VoiceCallPipAutoOpen::ALL[index], mode);
        }
    }

    #[test]
    fn the_default_pip_trigger_selects_the_never_row() {
        assert_eq!(pip_trigger_index(VoiceCallPipAutoOpen::default()), Some(0));
    }
}
