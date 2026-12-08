use gpui::{
    AnyElement, App, Context, Entity, FontWeight, Hsla, Pixels, SharedString, Subscription, Window,
    div, prelude::*, px,
};
use mezon_store::{ClanId, ClanList, Settings};

use crate::app::shell::Shell;
use crate::chat::avatar_frames::{CLAN_FRAMES, clan_frame_id};
use crate::chat::profile_badges::avatar_decoration;
use crate::components::primitives::{
    Button, ButtonVariants, UnsavedChangesBar, avatar_color, avatar_text_color,
    clipped_initials_tile, initials_tile, name_initials, v_flex,
};
use crate::image_cache::{LruImageCache, shared_avatar_cache};
use crate::theme::{ActiveTheme, Theme};

const PREVIEW_AVATAR_PX: f32 = 80.0;
const TILE_AVATAR_PX: f32 = 48.0;
const TILE_SIZE_PX: f32 = 104.0;

pub struct ClanProSettingPage {
    clan_id: ClanId,
    clan_list: Entity<ClanList>,
    settings: Entity<Settings>,
    image_cache: Entity<LruImageCache>,
    saved_frame: i32,
    draft_frame: i32,
    pro_plan: bool,
    clan_name: SharedString,
    raw_logo_url: Option<String>,
    proxied_logo_url: Option<SharedString>,
    saving: bool,
    _clan_sub: Subscription,
}

impl ClanProSettingPage {
    pub fn new(
        clan_id: ClanId,
        clan_list: Entity<ClanList>,
        settings: Entity<Settings>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (saved_frame, pro_plan, clan_name, raw_logo_url, proxied_logo_url) =
            resolve_clan_snapshot(&clan_list, clan_id, cx);
        let image_cache = shared_avatar_cache(cx);
        let clan_sub = cx.observe(&clan_list, |this, _, cx| {
            this.sync_from_store(cx);
        });
        Self {
            clan_id,
            clan_list,
            settings,
            image_cache,
            saved_frame,
            draft_frame: saved_frame,
            pro_plan,
            clan_name,
            raw_logo_url,
            proxied_logo_url,
            saving: false,
            _clan_sub: clan_sub,
        }
    }

    pub fn release(&mut self, _cx: &mut Context<Self>) {}

    pub fn should_show_save_bar(&self) -> bool {
        self.draft_frame != self.saved_frame
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn select_frame(&mut self, frame: i32, cx: &mut Context<Self>) {
        if self.saving
            || !can_select_frame(self.pro_plan, self.saved_frame, frame)
            || self.draft_frame == frame
        {
            return;
        }
        self.draft_frame = frame;
        cx.notify();
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.draft_frame == self.saved_frame {
            return;
        }
        self.draft_frame = self.saved_frame;
        cx.notify();
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving
            || self.draft_frame == self.saved_frame
            || !can_select_frame(self.pro_plan, self.saved_frame, self.draft_frame)
        {
            return;
        }
        self.saving = true;
        cx.notify();

        let locale = self.settings.read(cx).language.clone();
        let clan_id = self.clan_id;
        let target_frame = self.draft_frame;
        let clan_list = self.clan_list.clone();
        let save_task = clan_list.update(cx, |store, cx| {
            store.save_clan_frame(clan_id, target_frame, cx)
        });
        cx.spawn(async move |this, cx| {
            let result = save_task.await;
            let succeeded = result.is_ok();
            if let Err(err) = &result {
                tracing::error!("save clan frame failed: {err}");
                clan_list.update(cx, |store, cx| store.reload(cx));
            }
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                cx.notify();
            });
            cx.update(|cx| {
                Shell::global(cx).update(cx, |shell, cx| {
                    if succeeded {
                        shell.success(
                            mezon_i18n::t(&locale, "clanOverviewSetting.toast.saveSuccess")
                                .to_string(),
                            cx,
                        );
                    } else {
                        shell.error(
                            mezon_i18n::t(&locale, "clanSettings.clanPro.saveFailed").to_string(),
                            cx,
                        );
                    }
                });
            });
        })
        .detach();
    }

    fn sync_from_store(&mut self, cx: &mut Context<Self>) {
        let (incoming_frame, incoming_pro, new_name, new_raw_logo) = {
            let list = self.clan_list.read(cx);
            let (incoming_frame, incoming_pro, incoming_name, incoming_raw_logo) =
                match list.clan_by_id(self.clan_id) {
                    Some(clan) => (
                        clan.frame,
                        clan.pro_plan,
                        clan.name.as_str(),
                        clan.avatar_url.as_deref().filter(|url| !url.is_empty()),
                    ),
                    None => (0, false, "", None),
                };
            let name_changed = self.clan_name.as_ref() != incoming_name;
            let logo_changed = self.raw_logo_url.as_deref() != incoming_raw_logo;
            if self.saved_frame == incoming_frame
                && self.pro_plan == incoming_pro
                && !name_changed
                && !logo_changed
            {
                return;
            }
            (
                incoming_frame,
                incoming_pro,
                name_changed.then(|| SharedString::from(incoming_name.to_owned())),
                logo_changed.then(|| incoming_raw_logo.map(str::to_owned)),
            )
        };
        let mut changed = sync_clan_frame(
            &mut self.draft_frame,
            &mut self.saved_frame,
            &mut self.pro_plan,
            incoming_frame,
            incoming_pro,
        );
        if let Some(clan_name) = new_name {
            self.clan_name = clan_name;
            changed = true;
        }
        if let Some(raw_logo_url) = new_raw_logo {
            self.proxied_logo_url = proxied_clan_logo(raw_logo_url.as_deref(), cx);
            self.raw_logo_url = raw_logo_url;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }
}

impl Render for ClanProSettingPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.theme().tokens;
        let locale = self.settings.read(cx).language.clone();
        let preview_frame_id = clan_frame_id(self.pro_plan, self.draft_frame);
        let preview_icon = render_clan_icon(
            px(PREVIEW_AVATAR_PX),
            preview_frame_id.is_some(),
            self.clan_name.as_ref(),
            self.proxied_logo_url.as_ref(),
            tokens.bg_tertiary,
        );
        let preview_el = match preview_frame_id {
            Some(frame_id) => avatar_decoration(
                preview_icon,
                px(PREVIEW_AVATAR_PX),
                frame_id,
                false,
                self.image_cache.clone(),
            ),
            None => preview_icon,
        };

        let hover_bg = tokens.bg_hover;
        let no_frame_selected = self.draft_frame == 0;
        let no_frame_enabled = can_select_frame(self.pro_plan, self.saved_frame, 0);
        let no_frame_tile = div()
            .w(px(TILE_SIZE_PX))
            .h(px(TILE_SIZE_PX))
            .rounded(px(8.0))
            .bg(tokens.theme_setting_nav)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .when(no_frame_selected, |el| {
                el.border_2().border_color(tokens.text_theme_primary)
            })
            .when(!no_frame_selected, |el| {
                el.border_1().border_color(tokens.border_primary)
            })
            .child(render_clan_icon(
                px(TILE_AVATAR_PX),
                false,
                self.clan_name.as_ref(),
                self.proxied_logo_url.as_ref(),
                tokens.bg_tertiary,
            ))
            .child(
                div()
                    .px(px(6.0))
                    .text_xs()
                    .text_color(tokens.text_secondary)
                    .truncate()
                    .child(mezon_i18n::t(&locale, "clanSettings.clanPro.noFrame")),
            );
        let no_frame_tile: AnyElement = if no_frame_enabled {
            no_frame_tile
                .id("clan-pro-frame-0")
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(|this, _, _, cx| this.select_frame(0, cx)))
                .into_any_element()
        } else {
            no_frame_tile.opacity(0.45).into_any_element()
        };

        let frame_tiles = CLAN_FRAMES.iter().enumerate().map(|(index, &frame_id)| {
            let frame_num = (index + 1) as i32;
            let selected = self.draft_frame == frame_num;
            let enabled = can_select_frame(self.pro_plan, self.saved_frame, frame_num);
            let icon = render_clan_icon(
                px(TILE_AVATAR_PX),
                true,
                self.clan_name.as_ref(),
                self.proxied_logo_url.as_ref(),
                tokens.bg_tertiary,
            );
            let decorated = avatar_decoration(
                icon,
                px(TILE_AVATAR_PX),
                frame_id,
                false,
                self.image_cache.clone(),
            );
            let tile = div()
                .w(px(TILE_SIZE_PX))
                .h(px(TILE_SIZE_PX))
                .rounded(px(8.0))
                .bg(tokens.theme_setting_nav)
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |el| {
                    el.border_2().border_color(tokens.text_theme_primary)
                })
                .when(!selected, |el| {
                    el.border_1().border_color(tokens.border_primary)
                })
                .child(decorated);
            if enabled {
                tile.id(("clan-pro-frame", index + 1))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_frame(frame_num, cx)))
                    .into_any_element()
            } else {
                tile.opacity(0.45).into_any_element()
            }
        });

        v_flex()
            .image_cache(self.image_cache.clone())
            .w_full()
            .gap(px(20.0))
            .pb(px(80.0))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_theme_primary)
                            .child(mezon_i18n::t(&locale, "clanSettings.clanPro.title")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(tokens.text_secondary)
                            .child(mezon_i18n::t(&locale, "clanSettings.clanPro.description")),
                    ),
            )
            .when(!self.pro_plan, |el| {
                el.child(
                    div()
                        .w_full()
                        .px(px(14.0))
                        .py(px(10.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(tokens.border_primary)
                        .bg(tokens.theme_setting_nav)
                        .text_sm()
                        .text_color(tokens.text_secondary)
                        .child(mezon_i18n::t(&locale, "clanSettings.clanPro.notPro")),
                )
            })
            .child(
                div()
                    .w_full()
                    .p(px(24.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(tokens.border_primary)
                    .bg(tokens.theme_setting_nav)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(preview_el),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap(px(12.0))
                    .child(no_frame_tile)
                    .children(frame_tiles),
            )
    }
}

pub fn render_clan_pro_save_bar(
    page: Entity<ClanProSettingPage>,
    locale: &str,
    _theme: &Theme,
    cx: &App,
) -> impl IntoElement {
    let saving = page.read(cx).is_saving();
    let reset = page.clone();
    let save = page.clone();
    UnsavedChangesBar::new(
        mezon_i18n::t(locale, "clanSettings.modalSaveChanges.title"),
        Button::new("clan-pro-reset")
            .label(mezon_i18n::t(locale, "clanSettings.modalSaveChanges.reset"))
            .ghost()
            .disabled(saving)
            .on_click(move |_, _, cx| {
                reset.update(cx, |page, cx| page.reset(cx));
            }),
        Button::new("clan-pro-save")
            .label(mezon_i18n::t(
                locale,
                "clanSettings.modalSaveChanges.saveChanges",
            ))
            .primary()
            .disabled(saving)
            .on_click(move |_, _, cx| {
                save.update(cx, |page, cx| page.save(cx));
            }),
    )
}

fn can_select_frame(pro_plan: bool, saved_frame: i32, frame: i32) -> bool {
    if pro_plan {
        frame == 0 || (1..=CLAN_FRAMES.len() as i32).contains(&frame)
    } else {
        frame == 0 && saved_frame != 0
    }
}

fn sync_clan_frame(
    draft: &mut i32,
    saved: &mut i32,
    pro_plan: &mut bool,
    incoming_frame: i32,
    incoming_pro: bool,
) -> bool {
    if *saved == incoming_frame && *pro_plan == incoming_pro {
        return false;
    }
    if *draft == *saved {
        *draft = incoming_frame;
    }
    *saved = incoming_frame;
    *pro_plan = incoming_pro;
    if !*pro_plan && *draft != *saved && !can_select_frame(*pro_plan, *saved, *draft) {
        *draft = *saved;
    }
    true
}

fn proxied_clan_logo(raw_url: Option<&str>, cx: &App) -> Option<SharedString> {
    raw_url.map(|url| SharedString::from(crate::util::imgproxy::proxied(cx, url, 200, 200, "fill")))
}

fn resolve_clan_snapshot(
    clan_list: &Entity<ClanList>,
    clan_id: ClanId,
    cx: &App,
) -> (
    i32,
    bool,
    SharedString,
    Option<String>,
    Option<SharedString>,
) {
    let list = clan_list.read(cx);
    let Some(clan) = list.clan_by_id(clan_id) else {
        return (0, false, SharedString::default(), None, None);
    };
    let raw_logo = clan.avatar_url.as_deref().filter(|url| !url.is_empty());
    let proxied_logo = proxied_clan_logo(raw_logo, cx);
    (
        clan.frame,
        clan.pro_plan,
        SharedString::from(clan.name.clone()),
        raw_logo.map(str::to_owned),
        proxied_logo,
    )
}

fn render_clan_icon(
    size: Pixels,
    framed: bool,
    clan_name: &str,
    proxied_logo_url: Option<&SharedString>,
    fallback_bg: gpui::Rgba,
) -> AnyElement {
    let corner_radius = if framed { size * 0.5 } else { size * 0.2 };
    let initials_radius = (!framed).then_some(corner_radius);
    if let Some(url) = proxied_logo_url {
        clipped_initials_tile(
            size,
            corner_radius,
            url.clone(),
            false,
            Hsla::from(fallback_bg),
            clan_name,
        )
    } else if !clan_name.is_empty() {
        let bg = avatar_color(clan_name);
        initials_tile(
            size,
            initials_radius,
            bg,
            avatar_text_color(bg),
            name_initials(clan_name),
        )
    } else {
        div()
            .size(size)
            .rounded(corner_radius)
            .bg(fallback_bg)
            .flex_shrink_0()
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{TestAppContext, VisualTestContext};
    use mezon_client::transport::ApiClanDesc;
    use mezon_store::{AppConfig, Clan};

    use super::*;

    fn open_page(
        desc: ApiClanDesc,
        cx: &mut TestAppContext,
    ) -> (Entity<ClanProSettingPage>, &mut VisualTestContext) {
        let clan_id = ClanId(desc.clan_id);
        let (clan_list, settings) = cx.update(|cx| {
            mezon_theme::set_theme(mezon_theme::resolve_theme("dark"), cx);
            AppConfig::init_global(Arc::new(AppConfig::default()), cx);
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            mezon_store::RealtimeDispatch::init(api.clone(), cx);
            let clan_list = ClanList::init(api, cx);
            clan_list.update(cx, |list, cx| list.update_clans(vec![Clan::from(desc)], cx));
            (clan_list, cx.new(|_| Settings::default()))
        });
        let (page, cx) =
            cx.add_window_view(|_, cx| ClanProSettingPage::new(clan_id, clan_list, settings, cx));
        cx.run_until_parked();
        (page, cx)
    }

    #[test]
    fn can_select_frame_enforces_pro_and_stale_clear_rules() {
        assert!(can_select_frame(true, 0, 0));
        assert!(can_select_frame(true, 0, 1));
        assert!(can_select_frame(true, 0, 18));
        assert!(can_select_frame(true, 0, 24));
        assert!(can_select_frame(true, 0, 25));
        assert!(can_select_frame(true, 0, 30));
        assert!(!can_select_frame(true, 0, 31));
        assert!(!can_select_frame(true, 0, -1));

        assert!(!can_select_frame(false, 0, 0));
        assert!(!can_select_frame(false, 0, 1));
        assert!(can_select_frame(false, 5, 0));
        assert!(!can_select_frame(false, 5, 1));
    }

    #[test]
    fn sync_clan_frame_preserves_valid_draft_and_clears_invalid_on_downgrade() {
        let mut draft = 0;
        let mut saved = 0;
        let mut pro = true;
        assert!(sync_clan_frame(&mut draft, &mut saved, &mut pro, 4, true));
        assert_eq!((draft, saved, pro), (4, 4, true));

        draft = 7;
        assert!(sync_clan_frame(&mut draft, &mut saved, &mut pro, 4, false));
        assert_eq!((draft, saved, pro), (4, 4, false));

        draft = 0;
        assert!(!sync_clan_frame(&mut draft, &mut saved, &mut pro, 4, false));
    }

    #[gpui::test]
    fn pro_clan_can_select_and_reset_frames(cx: &mut TestAppContext) {
        let (page, cx) = open_page(
            ApiClanDesc {
                clan_id: 1,
                clan_name: "Alpha".into(),
                pro_plan: true,
                frame: 2,
                ..Default::default()
            },
            cx,
        );
        page.read_with(cx, |page, _| {
            assert_eq!(page.saved_frame, 2);
            assert_eq!(page.draft_frame, 2);
            assert!(!page.should_show_save_bar());
        });

        page.update(cx, |page, cx| page.select_frame(5, cx));
        page.read_with(cx, |page, _| {
            assert_eq!(page.draft_frame, 5);
            assert!(page.should_show_save_bar());
        });

        page.update(cx, |page, cx| page.reset(cx));
        page.read_with(cx, |page, _| {
            assert_eq!(page.draft_frame, 2);
            assert!(!page.should_show_save_bar());
        });
    }

    #[gpui::test]
    fn non_pro_clan_can_only_clear_a_stale_stored_frame(cx: &mut TestAppContext) {
        let (page, cx) = open_page(
            ApiClanDesc {
                clan_id: 2,
                clan_name: "Beta".into(),
                pro_plan: false,
                frame: 5,
                ..Default::default()
            },
            cx,
        );
        page.update(cx, |page, cx| page.select_frame(3, cx));
        page.read_with(cx, |page, _| {
            assert_eq!(page.draft_frame, 5);
            assert!(!page.should_show_save_bar());
        });

        page.update(cx, |page, cx| page.select_frame(0, cx));
        page.read_with(cx, |page, _| {
            assert_eq!(page.draft_frame, 0);
            assert!(page.should_show_save_bar());
        });
    }
}
