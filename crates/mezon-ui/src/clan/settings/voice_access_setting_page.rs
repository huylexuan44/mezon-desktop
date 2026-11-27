use gpui::{
    Context, Entity, FontWeight, Render, Subscription, Task, Window, div, prelude::*, px,
};
use mezon_store::{ClanId, ClanList, Settings};

use crate::app::shell::Shell;
use crate::components::primitives::{Switch, h_flex, v_flex};
use crate::theme::ActiveTheme;

pub struct VoiceAccessSettingPage {
    clan_id: ClanId,
    clan_list: Entity<ClanList>,
    settings: Entity<Settings>,
    direct_voice_access: bool,
    saving: bool,
    _clan_sub: Subscription,
    _save_task: Option<Task<()>>,
}

impl VoiceAccessSettingPage {
    pub fn new(
        clan_id: ClanId,
        clan_list: Entity<ClanList>,
        settings: Entity<Settings>,
        cx: &mut Context<Self>,
    ) -> Self {
        let direct_voice_access = clan_list
            .read(cx)
            .clan_by_id(clan_id)
            .map(|c| c.direct_voice_access)
            .unwrap_or(true);
        let clan_sub = cx.observe(&clan_list, move |this, list, cx| {
            if this.saving {
                return;
            }
            if let Some(clan) = list.read(cx).clan_by_id(clan_id)
                && this.direct_voice_access != clan.direct_voice_access
            {
                this.direct_voice_access = clan.direct_voice_access;
                cx.notify();
            }
        });
        Self {
            clan_id,
            clan_list,
            settings,
            direct_voice_access,
            saving: false,
            _clan_sub: clan_sub,
            _save_task: None,
        }
    }

    pub fn release(&mut self) {
        self._save_task.take();
    }

    fn set_direct_voice_access(&mut self, next_value: bool, cx: &mut Context<Self>) {
        if self.saving || self.direct_voice_access == next_value {
            return;
        }
        let prev_value = self.direct_voice_access;
        self.direct_voice_access = next_value;
        self.saving = true;
        cx.notify();

        let clan_id = self.clan_id;
        let locale = self.settings.read(cx).language.clone();
        self._save_task = Some(cx.spawn(async move |this, cx| {
            let task = this
                .update(cx, |this, cx| {
                    this.clan_list.update(cx, |store, cx| {
                        store.update_direct_voice_access(clan_id, next_value, cx)
                    })
                })
                .ok();
            let Some(task) = task else {
                return;
            };
            let result = task.await;
            let failed = result.is_err();
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                if let Err(err) = &result {
                    tracing::error!("update direct_voice_access failed: {err}");
                    this.direct_voice_access = prev_value;
                }
                cx.notify();
            });
            if failed {
                cx.update(|cx| {
                    Shell::global(cx).update(cx, |shell, cx| {
                        let message = mezon_i18n::t(&locale, "clanSettings.voiceAccess.updateError")
                            .to_string();
                        shell.error(message, cx);
                    });
                });
            }
        }));
    }
}

impl Render for VoiceAccessSettingPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let locale = self.settings.read(cx).language.clone();
        let checked = self.direct_voice_access;
        let disabled = self.saving;

        v_flex()
            .w_full()
            .gap(px(16.0))
            .pb(px(32.0))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .justify_between()
                    .gap(px(16.0))
                    .p(px(16.0))
                    .rounded(px(8.0))
                    .bg(theme.bg_secondary)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(
                                        mezon_i18n::t(
                                            &locale,
                                            "clanSettings.voiceAccess.directVoiceAccessTitle",
                                        )
                                        .to_string(),
                                    ),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.text_secondary)
                                    .child(
                                        mezon_i18n::t(
                                            &locale,
                                            "clanSettings.voiceAccess.directVoiceAccessDesc",
                                        )
                                        .to_string(),
                                    ),
                            ),
                    )
                    .child(
                        Switch::new("clan-direct-voice-access-toggle")
                            .checked(checked)
                            .disabled(disabled)
                            .on_click(cx.listener(move |this, next: &bool, _, cx| {
                                this.set_direct_voice_access(*next, cx);
                            })),
                    ),
            )
    }
}
