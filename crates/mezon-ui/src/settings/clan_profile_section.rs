use std::{rc::Rc, time::Duration};

use crate::components::compositions::CustomStatusBubble;
use crate::components::primitives::{
    Avatar, Button as GpuiButton, ButtonVariants, Dropdown, DropdownTriggerStyle, Input,
    InputEvent, InputState, Label, h_flex, v_flex,
};
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, PathPromptOptions, Rgba, SharedString,
    Subscription, Task, Window, div, prelude::*, px,
};
use mezon_store::{
    AccountEvent, AccountStore, ClanId, ClanList, ClanProfileSaveError, Settings, UserId,
    prepare_clan_nickname_for_update,
};

use super::edit_avatar::EditAvatar;
use crate::app::shell::Shell;
use crate::chat::profile_badges::{
    UserDecor, decorate_avatar, name_pro_badge, resolve_user_decor, subscribe_decorations,
};
use crate::theme::{ActiveTheme, Theme};
use crate::{image_cache::LruImageCache, util::avatar_color::spawn_banner_color_task};

const NICKNAME_CHECK_DEBOUNCE: Duration = Duration::from_millis(600);
const NICKNAME_CHECK_MIN_BYTES: usize = 2;

type NicknameCheck = Rc<dyn Fn(ClanId, String, &mut App) -> Task<bool>>;

struct ClanProfileState {
    selected_clan_id: SharedString,
    nick_name: SharedString,
    avatar_url: Option<SharedString>,
    original_nick_name: SharedString,
    original_avatar_url: Option<SharedString>,
    loading: bool,
    saving: bool,
    duplicate_error: bool,
    #[allow(dead_code)]
    fetched: bool,
}

pub struct ClanProfileSection {
    settings: Entity<Settings>,
    clan_list: Entity<ClanList>,
    profile: Option<ClanProfileState>,
    display_name: SharedString,
    username: SharedString,
    user_avatar_url: Option<SharedString>,
    status: SharedString,
    custom_status: SharedString,
    nick_name_input: Option<Entity<InputState>>,
    check_nickname: NicknameCheck,
    nickname_check_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    selected_clan_id: String,
    clan_dropdown_open: bool,
    avatar_image_cache: Entity<LruImageCache>,
    banner_color: Option<Rgba>,
    banner_source: String,
    banner_task: Option<Task<()>>,
    custom_status_bubble: Entity<CustomStatusBubble>,
    user_id: Option<UserId>,
    pro_plan: bool,
    _decor_sub: Option<Subscription>,
}

impl ClanProfileSection {
    pub fn new(
        settings: Entity<Settings>,
        clan_list: Entity<ClanList>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        cx.observe(&clan_list, |_, _, cx| cx.notify()).detach();
        cx.observe(&AccountStore::global(cx), |this, store, cx| {
            if let Some(account) = store.read(cx).account.as_ref() {
                let next_user_id = Some(UserId(account.user_id));
                let presence_changed = this.status.as_ref() != account.status
                    || this.custom_status.as_ref() != account.user_status
                    || this.user_avatar_url.as_ref().map(|url| url.as_ref())
                        != account.avatar_url.as_deref()
                    || this.user_id != next_user_id
                    || this.pro_plan != account.pro_plan;
                this.user_id = next_user_id;
                this.pro_plan = account.pro_plan;
                this.user_avatar_url = account.avatar_url.clone().map(Into::into);
                this.status = account.status.clone().into();
                this.custom_status = account.user_status.clone().into();
                if presence_changed {
                    cx.notify();
                }
            }
            this.refresh_banner_color(cx);
        })
        .detach();
        cx.subscribe(
            &AccountStore::global(cx),
            |this, store, event, cx| match event {
                AccountEvent::ClanProfileLoaded => {
                    let store = store.read(cx);
                    if let Some(clan_profile) = store.clan_profile.as_ref()
                        && clan_profile.clan_id.to_string() == this.selected_clan_id
                        && !this.is_dirty()
                    {
                        let nick: SharedString = clan_profile.nick_name.clone().into();
                        let avatar = clan_profile.avatar_url.clone().map(Into::into);
                        this._subscriptions.clear();
                        this.nick_name_input = None;
                        this.nickname_check_task = None;
                        this.profile = Some(ClanProfileState {
                            selected_clan_id: clan_profile.clan_id.to_string().into(),
                            nick_name: nick.clone(),
                            avatar_url: avatar.clone(),
                            original_nick_name: nick,
                            original_avatar_url: avatar,
                            loading: false,
                            saving: false,
                            duplicate_error: false,
                            fetched: true,
                        });
                        this.refresh_banner_color(cx);
                        cx.notify();
                    }
                }
                AccountEvent::ClanProfileSaved => {
                    if let Some(state) = &mut this.profile {
                        state.original_nick_name = state.nick_name.clone();
                        state.original_avatar_url = state.avatar_url.clone();
                        state.saving = false;
                    }
                    let locale = this.settings.read(cx).language.clone();
                    let message = mezon_i18n::t(&locale, "setting.clanProfile.saved");
                    Shell::global(cx).update(cx, |shell, cx| shell.success(message, cx));
                }
                AccountEvent::ClanProfileSaveFailed(err) => {
                    if let Some(state) = &mut this.profile {
                        state.saving = false;
                        if matches!(err, ClanProfileSaveError::DuplicateNickname) {
                            state.duplicate_error = true;
                        }
                    }
                    cx.notify();
                    let locale = this.settings.read(cx).language.clone();
                    let message = match &err {
                        ClanProfileSaveError::DuplicateNickname => {
                            mezon_i18n::t(&locale, "setting.clanProfile.nicknameExists").to_string()
                        }
                        ClanProfileSaveError::Api(code) => format!(
                            "{} {}",
                            mezon_i18n::t(&locale, "setting.clanProfile.saveFailed"),
                            mezon_i18n::api_error(&locale, *code)
                        ),
                        ClanProfileSaveError::Other(msg) => {
                            tracing::error!("clan profile save failed: {msg}");
                            format!(
                                "{} {}",
                                mezon_i18n::t(&locale, "setting.clanProfile.saveFailed"),
                                msg
                            )
                        }
                    };
                    Shell::global(cx).update(cx, |shell, cx| shell.error(message, cx));
                }
                AccountEvent::ClanProfileLoadFailed(msg) => {
                    let locale = this.settings.read(cx).language.clone();
                    let message = format!(
                        "{} {}",
                        mezon_i18n::t(&locale, "setting.clanProfile.loadFailed"),
                        msg
                    );
                    Shell::global(cx).update(cx, |shell, cx| shell.error(message, cx));
                }
                AccountEvent::ClanAvatarUploaded(clan_id, url) => {
                    if let Some(state) = &mut this.profile
                        && state.selected_clan_id.as_ref() == clan_id.to_string()
                    {
                        state.avatar_url = Some(url.clone().into());
                    }
                    this.refresh_banner_color(cx);
                    cx.notify();
                }
                AccountEvent::ClanAvatarUploadFailed(msg) => {
                    let locale = this.settings.read(cx).language.clone();
                    let message = format!(
                        "{} {}",
                        mezon_i18n::t(&locale, "setting.clanProfile.avatarUploadFailed"),
                        msg
                    );
                    Shell::global(cx).update(cx, |shell, cx| shell.error(message, cx));
                }
                _ => {}
            },
        )
        .detach();
        let (user_id, pro_plan) = AccountStore::global(cx)
            .read(cx)
            .account
            .as_ref()
            .map(|account| (Some(UserId(account.user_id)), account.pro_plan))
            .unwrap_or((None, false));
        let decor_sub =
            subscribe_decorations(cx, |this, matches| this.user_id.is_some_and(matches));
        let mut this = Self {
            settings,
            clan_list,
            profile: None,
            display_name: SharedString::default(),
            username: SharedString::default(),
            user_avatar_url: None,
            status: SharedString::default(),
            custom_status: SharedString::default(),
            nick_name_input: None,
            check_nickname: Rc::new(|clan_id, nick_name, cx| {
                AccountStore::global(cx)
                    .read(cx)
                    .check_clan_nickname(clan_id, nick_name, cx)
            }),
            nickname_check_task: None,
            _subscriptions: Vec::new(),
            selected_clan_id: String::new(),
            clan_dropdown_open: false,
            avatar_image_cache: crate::image_cache::shared_avatar_cache(cx),
            banner_color: None,
            banner_source: String::new(),
            banner_task: None,
            custom_status_bubble: cx.new(|_| CustomStatusBubble::new()),
            user_id,
            pro_plan,
            _decor_sub: decor_sub,
        };
        this.refresh_banner_color(cx);
        this
    }

    pub fn set_user_profile(
        &mut self,
        display_name: SharedString,
        username: SharedString,
        avatar_url: Option<SharedString>,
        status: SharedString,
        custom_status: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.display_name = display_name;
        self.username = username;
        self.user_avatar_url = avatar_url;
        self.status = status;
        self.custom_status = custom_status;
        self.refresh_banner_color(cx);
    }

    fn init_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.settings.read(cx).language.clone();
        let nick_ph = mezon_i18n::t(&locale, "setting.clanProfile.nicknamePlaceholder");
        let nick = cx.new(|cx| InputState::new(window, cx).placeholder(nick_ph));

        if let Some(state) = &self.profile {
            nick.update(cx, |input, cx| {
                input.set_value(&state.nick_name, window, cx);
            });
        }

        self._subscriptions.push(cx.subscribe_in(&nick, window, {
            let nick = nick.clone();
            move |this: &mut Self, _, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    let value = nick.read(cx).value().to_string();
                    if let Some(state) = &mut this.profile
                        && !state.saving
                    {
                        state.nick_name = value.into();
                        state.duplicate_error = false;
                        this.schedule_nickname_check(cx);
                    }
                    cx.notify();
                }
            }
        }));

        self.nick_name_input = Some(nick);
    }

    fn schedule_nickname_check(&mut self, cx: &mut Context<Self>) {
        self.nickname_check_task = None;
        let Some(state) = &self.profile else {
            return;
        };
        let nick_name = state.nick_name.trim().to_string();
        if nick_name.len() < NICKNAME_CHECK_MIN_BYTES {
            return;
        }
        let Ok(clan_id) = state.selected_clan_id.parse::<ClanId>() else {
            return;
        };
        let check_nickname = self.check_nickname.clone();
        self.nickname_check_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(NICKNAME_CHECK_DEBOUNCE)
                .await;
            let is_duplicate = cx.update(|cx| check_nickname(clan_id, nick_name, cx)).await;
            this.update(cx, |this, cx| {
                if let Some(state) = &mut this.profile {
                    state.duplicate_error = is_duplicate;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn is_dirty(&self) -> bool {
        if let Some(state) = &self.profile {
            state.nick_name != state.original_nick_name
                || state.avatar_url != state.original_avatar_url
        } else {
            false
        }
    }

    pub fn has_unsaved_changes(&self) -> bool {
        self.is_dirty()
    }

    pub fn is_saving(&self) -> bool {
        self.profile.as_ref().is_some_and(|profile| profile.saving)
    }

    pub fn save_changes(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
    }

    pub fn discard_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discard(window, cx);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(state) = &mut self.profile else {
            return;
        };
        if state.saving || state.duplicate_error {
            return;
        }

        let nick_changed = state.nick_name != state.original_nick_name;
        let avatar_changed = state.avatar_url != state.original_avatar_url;

        let nick_name = if nick_changed {
            match prepare_clan_nickname_for_update(&state.nick_name) {
                Ok(Some(prepared)) => {
                    state.nick_name = prepared.clone().into();
                    Some(prepared)
                }
                Ok(None) => None,
                Err(_) => {
                    let locale = self.settings.read(cx).language.clone();
                    let message = mezon_i18n::t(&locale, "setting.clanProfile.invalidNickname");
                    Shell::global(cx).update(cx, |shell, cx| shell.error(message, cx));
                    return;
                }
            }
        } else {
            None
        };

        state.saving = true;
        self.nickname_check_task = None;
        cx.notify();

        let clan_id: String = state.selected_clan_id.to_string();
        let avatar_url = if avatar_changed {
            state.avatar_url.as_ref().map(|s| s.to_string())
        } else {
            None
        };

        AccountStore::global(cx).update(cx, |store, cx| {
            store.save_clan_profile(
                clan_id.parse().unwrap_or_default(),
                nick_name,
                avatar_url,
                nick_changed,
                avatar_changed,
                cx,
            );
        });
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.nickname_check_task = None;
        if let Some(state) = &mut self.profile {
            state.nick_name = state.original_nick_name.clone();
            state.avatar_url = state.original_avatar_url.clone();
            state.duplicate_error = false;
        }
        self.refresh_banner_color(cx);
        if let (Some(input), Some(state)) = (&self.nick_name_input, &self.profile) {
            input.update(cx, |input_state, cx| {
                input_state.set_value(state.nick_name.clone(), window, cx);
            });
        }
    }

    pub fn fetch(&mut self, clan_id: &str, cx: &mut Context<Self>) {
        let clan_id_value = clan_id.parse().unwrap_or_default();
        self._subscriptions.clear();
        self.nick_name_input = None;
        self.nickname_check_task = None;
        self.selected_clan_id = clan_id.to_string();
        self.profile = Some(ClanProfileState {
            selected_clan_id: clan_id.into(),
            nick_name: "".into(),
            avatar_url: None,
            original_nick_name: "".into(),
            original_avatar_url: None,
            loading: true,
            saving: false,
            duplicate_error: false,
            fetched: false,
        });
        self.refresh_banner_color(cx);
        cx.notify();
        ClanList::subscribe_clan_realtime(clan_id_value, cx);
        AccountStore::global(cx)
            .update(cx, |store, cx| store.fetch_clan_profile(clan_id_value, cx));
    }

    fn refresh_banner_color(&mut self, cx: &mut Context<Self>) {
        let source = self
            .profile
            .as_ref()
            .and_then(|profile| profile.avatar_url.clone())
            .or_else(|| self.user_avatar_url.clone())
            .map(|url| crate::util::imgproxy::profile_url(cx, &url))
            .unwrap_or_default();
        if source == self.banner_source {
            return;
        }
        self.banner_source = source.clone();
        self.banner_color = None;
        self.banner_task = spawn_banner_color_task(
            self.avatar_image_cache.clone(),
            source,
            cx,
            |this, color, cx| {
                this.banner_color = Some(color);
                cx.notify();
            },
        );
    }
}

impl Render for ClanProfileSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let locale = self.settings.read(cx).language.clone();

        if self.profile.as_ref().is_some_and(|p| !p.loading) && self.nick_name_input.is_none() {
            self.init_inputs(window, cx);
        }

        let loading = self.profile.as_ref().is_some_and(|p| p.loading);

        let clans = self.clan_list.read(cx);
        let clan_options: Vec<(SharedString, SharedString)> = clans
            .clans
            .iter()
            .map(|c| (c.id.to_string().into(), c.name.clone().into()))
            .collect();

        let selected_clan_id: SharedString = self
            .profile
            .as_ref()
            .map_or("".into(), |s| s.selected_clan_id.clone());

        let nick_name: SharedString = self
            .profile
            .as_ref()
            .map_or("".into(), |s| s.nick_name.clone());

        let avatar_raw = self
            .profile
            .as_ref()
            .and_then(|s| s.avatar_url.clone())
            .or_else(|| self.user_avatar_url.clone())
            .filter(|url| !url.is_empty());
        let avatar_display = avatar_raw
            .as_ref()
            .map(|url| SharedString::from(crate::util::imgproxy::profile_url(cx, url.as_ref())));

        let duplicate_error = self.profile.as_ref().is_some_and(|s| s.duplicate_error);
        let custom_status_bubble = self.custom_status_bubble.clone();
        custom_status_bubble.update(cx, |bubble, cx| {
            bubble.set_content(
                self.custom_status.clone(),
                px(214.),
                theme.tokens.bg_secondary,
                theme.border,
                theme.text_secondary,
                cx,
            );
        });

        let user_id = AccountStore::global(cx)
            .read(cx)
            .account
            .as_ref()
            .map(|account| UserId(account.user_id))
            .unwrap_or(UserId(0));
        let decor = resolve_user_decor(user_id, cx);
        let pro_badge = name_pro_badge("clan-profile-preview-pro", decor.pro, &locale, cx);

        let form = self.render_clan_form(
            &theme,
            &clan_options,
            &selected_clan_id,
            &nick_name,
            avatar_display.clone(),
            loading,
            duplicate_error,
            cx,
        );
        let preview = self.render_clan_preview(
            &theme,
            &locale,
            &nick_name,
            avatar_display,
            avatar_raw,
            &self.display_name,
            &self.username,
            &self.status,
            &self.custom_status,
            self.banner_color,
            self.avatar_image_cache.clone(),
            decor,
            pro_badge,
        );

        v_flex()
            .gap_6()
            .child(
                h_flex()
                    .gap_8()
                    .items_start()
                    .child(div().min_w_0().flex_1().flex_basis(px(0.)).child(form))
                    .child(div().min_w_0().flex_1().flex_basis(px(0.)).child(preview)),
            )
            .into_any_element()
    }
}

impl ClanProfileSection {
    #[allow(clippy::too_many_arguments)]
    fn render_clan_form(
        &self,
        theme: &Theme,
        clan_options: &[(SharedString, SharedString)],
        selected_clan_id: &SharedString,
        _nick_name: &SharedString,
        _avatar_url: Option<SharedString>,
        loading: bool,
        duplicate_error: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.settings.read(cx).language.clone();
        v_flex()
            .gap_5()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.text_muted)
                            .child(mezon_i18n::t(
                                &locale,
                                "profileSetting.showProfilesDescription",
                            )),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.text_muted)
                            .child(mezon_i18n::t(&locale, "setting.clanProfile.chooseClan")),
                    )
                    .child({
                        let selected = clan_options
                            .iter()
                            .position(|(id, _)| id == selected_clan_id);
                        let ids: Vec<SharedString> =
                            clan_options.iter().map(|(id, _)| id.clone()).collect();
                        Dropdown::new("clan-profile-select")
                            .items(clan_options.iter().map(|(_, name)| name.clone()).collect())
                            .selected(selected)
                            .open(self.clan_dropdown_open)
                            .trigger_style(DropdownTriggerStyle::InputPrimary)
                            .on_toggle({
                                let entity = cx.entity().clone();
                                move |_, cx| {
                                    entity.update(cx, |this, cx| {
                                        this.clan_dropdown_open = !this.clan_dropdown_open;
                                        cx.notify();
                                    })
                                }
                            })
                            .on_select({
                                let entity = cx.entity().clone();
                                move |index, _, cx| {
                                    if let Some(id) = ids.get(index) {
                                        entity.update(cx, |this, cx| {
                                            this.clan_dropdown_open = false;
                                            this.fetch(id, cx);
                                        });
                                    }
                                }
                            })
                    }),
            )
            .when(loading, |el| {
                el.child(
                    Label::new(mezon_i18n::t(&locale, "setting.profile.loadingClan"))
                        .text_color(theme.text_muted)
                        .text_sm(),
                )
            })
            .when(!loading, |el| {
                el.child(
                    v_flex()
                        .gap_4()
                        .child(
                            v_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.text_muted)
                                        .child(mezon_i18n::t(
                                            &locale,
                                            "setting.clanProfile.clanNickname",
                                        )),
                                )
                                .child(Input::new(
                                    self.nick_name_input
                                        .as_ref()
                                        .expect("nick_name_input not initialized"),
                                ))
                                .when(duplicate_error, |el| {
                                    el.child(div().text_xs().text_color(theme.danger_text).child(
                                        mezon_i18n::t(
                                            &locale,
                                            "setting.clanProfile.nicknameExists",
                                        ),
                                    ))
                                }),
                        )
                        .child(
                            v_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.text_muted)
                                        .child(mezon_i18n::t(&locale, "profileSetting.avatar")),
                                )
                                .child(
                                    h_flex()
                                        .gap_5()
                                        .items_center()
                                        .child(
                                            GpuiButton::new("clan-change-avatar-btn")
                                                .label(mezon_i18n::t(
                                                    &locale,
                                                    "common.changeAvatar",
                                                ))
                                                .text_color(theme.text_primary)
                                                .primary()
                                                .on_click({
                                                    let entity = cx.entity().clone();
                                                    let choose_avatar = mezon_i18n::t(
                                                        &locale,
                                                        "setting.profile.chooseAvatar",
                                                    );
                                                    let clan_id = selected_clan_id.clone();
                                                    move |_, _, cx| {
                                                        let entity = entity.clone();
                                                        let clan_id = clan_id.clone();
                                                        let rx = cx.prompt_for_paths(
                                                            PathPromptOptions {
                                                                files: true,
                                                                directories: false,
                                                                multiple: false,
                                                                prompt: Some(choose_avatar.into()),
                                                            },
                                                        );
                                                        cx.spawn(async move |cx| {
                                                            let Some(paths) =
                                                                crate::util::file_dialog::resolve(
                                                                    rx, cx,
                                                                )
                                                                .await
                                                            else {
                                                                return;
                                                            };
                                                            let path =
                                                                match paths.into_iter().next() {
                                                                    Some(p) => p,
                                                                    None => return,
                                                                };
                                                            let is_gif = path
                                                                .extension()
                                                                .and_then(|extension| extension.to_str())
                                                                .is_some_and(|extension| extension.eq_ignore_ascii_case("gif"));
                                                            if !is_gif {
                                                                let apply_clan_id = clan_id.clone();
                                                                cx.update(|cx| {
                                                                    EditAvatar::open(
                                                                        path,
                                                                        move |cropped, _, cx| {
                                                                            AccountStore::global(cx).update(cx, |store, cx| {
                                                                                store.upload_clan_avatar(
                                                                                    apply_clan_id.as_ref().parse().unwrap_or_default(),
                                                                                    &cropped,
                                                                                    cx,
                                                                                )
                                                                            });
                                                                        },
                                                                        cx,
                                                                    );
                                                                });
                                                                return;
                                                            }
                                                            entity.update(cx, |_, cx| {
                                                                AccountStore::global(cx).update(
                                                                    cx,
                                                                    |store, cx| {
                                                                        store.upload_clan_avatar(
                                                                            clan_id
                                                                                .as_ref()
                                                                                .parse()
                                                                                .unwrap_or_default(
                                                                                ),
                                                                            &path,
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            });
                                                        })
                                                        .detach();
                                                    }
                                                }),
                                        )
                                        .child(
                                            GpuiButton::new("clan-remove-avatar-btn")
                                                .label(mezon_i18n::t(
                                                    &locale,
                                                    "common.removeAvatar",
                                                ))
                                                .text_color(theme.text_muted)
                                                .border_1()
                                                .border_color(theme.border)
                                                .on_click({
                                                    let entity = cx.entity().clone();
                                                    let user_avatar_url = self.user_avatar_url.clone();
                                                    move |_, _, cx| {
                                                        entity.clone().update(cx, |this, cx| {
                                                            if let Some(state) = &mut this.profile {
                                                                state.avatar_url = user_avatar_url.clone();
                                                            }
                                                            this.refresh_banner_color(cx);
                                                            cx.notify();
                                                        });
                                                    }
                                                }),
                                        ),
                                ),
                        ),
                )
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_clan_preview(
        &self,
        theme: &Theme,
        locale: &str,
        nick_name: &SharedString,
        avatar_url: Option<SharedString>,
        avatar_raw: Option<SharedString>,
        display_name: &SharedString,
        username: &SharedString,
        status: &SharedString,
        custom_status: &SharedString,
        banner_color: Option<Rgba>,
        avatar_image_cache: Entity<LruImageCache>,
        decor: UserDecor,
        pro_badge: Option<AnyElement>,
    ) -> impl IntoElement {
        let display_label = if nick_name.is_empty() {
            display_name.clone()
        } else {
            nick_name.clone()
        };
        let status_presence = mezon_store::UserPresence::from_status(status);
        let show_avatar_status = status_presence.is_visible();
        let status_color = crate::util::user_status::avatar_status_color(status_presence)
            .unwrap_or_else(|| crate::util::user_status::status_color(status_presence, theme));
        let banner_color = banner_color
            .map(gpui::Hsla::from)
            .unwrap_or(theme.tokens.bg_secondary.into());

        v_flex()
            .relative()
            .gap_2()
            .child(
                Label::new(mezon_i18n::t(locale, "common.preview"))
                    .text_sm()
                    .text_color(theme.text_muted)
                    .font_weight(FontWeight::BOLD),
            )
            .child(
                div()
                    .relative()
                    .h(px(320.))
                    .w_full()
                    .rounded_lg()
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.bg_secondary)
                    .child(
                        div()
                            .h(px(132.0))
                            .w_full()
                            .rounded_tl_lg()
                            .rounded_tr_lg()
                            .bg(banner_color),
                    )
                    .child(
                        v_flex()
                            .absolute()
                            .left(px(20.))
                            .right(px(20.))
                            .bottom(px(20.))
                            .p_4()
                            .rounded_lg()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.bg_primary)
                            .child(
                                v_flex()
                                    .w(px(300.))
                                    .max_w_full()
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .min_w_0()
                                            .items_center()
                                            .child(
                                                Label::new(display_label.clone())
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_xl()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme.text_secondary),
                                            )
                                            .when_some(pro_badge, |el, badge| {
                                                el.child(
                                                    div().ml(px(4.)).flex_shrink_0().child(badge),
                                                )
                                            }),
                                    )
                                    .child(
                                        Label::new(username.clone())
                                            .w_full()
                                            .truncate()
                                            .text_sm()
                                            .text_color(theme.text_muted),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(20.))
                            .top(px(86.))
                            .size(px(92.))
                            .rounded_full()
                            .bg(theme.bg_secondary)
                            .p(px(6.))
                            .child({
                                let mut avatar = Avatar::new()
                                    .size_px(px(80.))
                                    .image_cache(avatar_image_cache.clone());
                                if let Some(url) = avatar_url {
                                    avatar = avatar.src(url.clone());
                                    if let Some(raw) = avatar_raw
                                        && raw != url
                                    {
                                        avatar = avatar.fallback_src(raw);
                                    }
                                }
                                decorate_avatar(avatar, px(80.), decor.frame, avatar_image_cache)
                            })
                            .when(show_avatar_status, |avatar| {
                                avatar.child(
                                    div()
                                        .absolute()
                                        .right(px(5.))
                                        .bottom(px(5.))
                                        .p(px(2.))
                                        .rounded_full()
                                        .bg(theme.bg_secondary)
                                        .child(crate::util::user_status::avatar_status_mark(
                                            status_presence,
                                            px(15.),
                                            status_color,
                                        )),
                                )
                            })
                            .when(!custom_status.is_empty(), |avatar| {
                                avatar.child(
                                    div()
                                        .absolute()
                                        .right(px(-20.))
                                        .top(px(28.))
                                        .size(px(14.))
                                        .rounded_full()
                                        .bg(theme.surfaces.secondary)
                                        .border_1()
                                        .border_color(theme.bg_secondary),
                                )
                            }),
                    ),
            )
            .when(!custom_status.is_empty(), |preview| {
                preview.child(
                    div()
                        .id("clan-profile-preview-custom-status")
                        .group("clan-profile-preview-custom-status")
                        .absolute()
                        .left(px(120.))
                        .top(px(168.))
                        .max_w(px(214.))
                        .on_hover({
                            let custom_status_bubble = self.custom_status_bubble.clone();
                            move |hovered: &bool, _window, cx| {
                                custom_status_bubble.update(cx, |bubble, cx| {
                                    bubble.set_expanded(*hovered, cx);
                                });
                            }
                        })
                        .child(self.custom_status_bubble.clone()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, sync::Arc};

    use futures::channel::oneshot;
    use gpui::{TestAppContext, VisualTestContext};
    use mezon_store::{AppConfig, ChannelList, RealtimeDispatch, UserClanProfile};

    use super::*;

    const CLAN_A: ClanId = ClanId(1);
    const CLAN_B: ClanId = ClanId(2);
    const SAVED_NICKNAME: &str = "saved";

    struct PendingCheck {
        clan_id: ClanId,
        nick_name: String,
        response: oneshot::Sender<bool>,
    }

    #[derive(Clone, Default)]
    struct FakeServer(Rc<RefCell<Vec<PendingCheck>>>);

    impl FakeServer {
        fn checker(&self) -> NicknameCheck {
            let pending = self.0.clone();
            Rc::new(move |clan_id, nick_name, cx| {
                let (response, answer) = oneshot::channel();
                pending.borrow_mut().push(PendingCheck {
                    clan_id,
                    nick_name,
                    response,
                });
                cx.spawn(async move |_| answer.await.unwrap_or(false))
            })
        }

        fn requests(&self) -> Vec<(ClanId, String)> {
            self.0
                .borrow()
                .iter()
                .map(|check| (check.clan_id, check.nick_name.clone()))
                .collect()
        }

        fn answer(&self, nick_name: &str, is_duplicate: bool, cx: &mut VisualTestContext) {
            let check = {
                let mut pending = self.0.borrow_mut();
                let index = pending
                    .iter()
                    .position(|check| check.nick_name == nick_name)
                    .expect("nickname was never checked");
                pending.remove(index)
            };
            let _ = check.response.send(is_duplicate);
            cx.run_until_parked();
        }
    }

    fn open_section(
        cx: &mut TestAppContext,
    ) -> (
        Entity<ClanProfileSection>,
        FakeServer,
        &mut VisualTestContext,
    ) {
        let (clan_list, settings) = cx.update(|cx| {
            mezon_theme::set_theme(mezon_theme::resolve_theme("dark"), cx);
            AppConfig::init_global(Arc::new(AppConfig::default()), cx);
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            RealtimeDispatch::init(api.clone(), cx);
            let clan_list = ClanList::init(api.clone(), cx);
            ChannelList::init(api.clone(), cx);
            AccountStore::init(api, cx);
            Shell::init(cx);
            (clan_list, cx.new(|_| Settings::default()))
        });
        let server = FakeServer::default();
        let (section, cx) = cx.add_window_view(|_, cx| {
            let mut section = ClanProfileSection::new(settings, clan_list, cx);
            section.check_nickname = server.checker();
            section.fetch(&CLAN_A.to_string(), cx);
            section
        });
        select_clan(&section, CLAN_A, cx);
        (section, server, cx)
    }

    fn select_clan(
        section: &Entity<ClanProfileSection>,
        clan_id: ClanId,
        cx: &mut VisualTestContext,
    ) {
        section.update(cx, |section, cx| section.fetch(&clan_id.to_string(), cx));
        cx.update(|_, cx| {
            AccountStore::global(cx).update(cx, |store, cx| {
                store.clan_profile = Some(UserClanProfile {
                    clan_id,
                    nick_name: SAVED_NICKNAME.into(),
                    avatar_url: None,
                });
                cx.emit(AccountEvent::ClanProfileLoaded);
            });
        });
        cx.run_until_parked();
    }

    fn enter_nickname(
        section: &Entity<ClanProfileSection>,
        nick_name: &str,
        cx: &mut VisualTestContext,
    ) {
        let input = section.read_with(cx, |section, _| {
            section.nick_name_input.clone().expect("nickname input")
        });
        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.set_value(nick_name.to_string(), window, cx)
            });
        });
        cx.run_until_parked();
    }

    fn elapse_debounce(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(NICKNAME_CHECK_DEBOUNCE);
        cx.run_until_parked();
    }

    fn shows_duplicate(section: &Entity<ClanProfileSection>, cx: &mut VisualTestContext) -> bool {
        section.read_with(cx, |section, _| {
            section.profile.as_ref().expect("profile").duplicate_error
        })
    }

    fn save_starts(section: &Entity<ClanProfileSection>, cx: &mut VisualTestContext) -> bool {
        section.update(cx, |section, cx| {
            section.save_changes(cx);
            section.is_saving()
        })
    }

    #[gpui::test]
    fn rapid_edits_check_only_the_final_nickname(cx: &mut TestAppContext) {
        let (section, server, cx) = open_section(cx);
        for nick_name in ["ta", "tak", "taken"] {
            enter_nickname(&section, nick_name, cx);
            cx.executor().advance_clock(NICKNAME_CHECK_DEBOUNCE / 2);
            cx.run_until_parked();
        }
        assert!(server.requests().is_empty());

        elapse_debounce(cx);
        assert_eq!(server.requests(), vec![(CLAN_A, "taken".to_string())]);
    }

    #[gpui::test]
    fn duplicate_nickname_blocks_save_until_it_is_edited(cx: &mut TestAppContext) {
        let (section, server, cx) = open_section(cx);
        enter_nickname(&section, "taken", cx);
        elapse_debounce(cx);
        server.answer("taken", true, cx);
        assert!(shows_duplicate(&section, cx));
        assert!(!save_starts(&section, cx));

        enter_nickname(&section, "free", cx);
        elapse_debounce(cx);
        server.answer("free", false, cx);
        assert!(!shows_duplicate(&section, cx));
        assert!(save_starts(&section, cx));
    }

    #[gpui::test]
    fn clearing_the_nickname_discards_pending_checks(cx: &mut TestAppContext) {
        let (section, server, cx) = open_section(cx);
        enter_nickname(&section, "waiting", cx);
        enter_nickname(&section, "", cx);
        elapse_debounce(cx);
        assert!(server.requests().is_empty());

        enter_nickname(&section, "taken", cx);
        elapse_debounce(cx);
        enter_nickname(&section, "", cx);
        server.answer("taken", true, cx);
        assert!(!shows_duplicate(&section, cx));
        assert!(save_starts(&section, cx));
    }

    #[gpui::test]
    fn out_of_order_responses_keep_the_latest_result(cx: &mut TestAppContext) {
        let (section, server, cx) = open_section(cx);
        enter_nickname(&section, "taken", cx);
        elapse_debounce(cx);
        enter_nickname(&section, "free", cx);
        elapse_debounce(cx);
        server.answer("free", false, cx);
        server.answer("taken", true, cx);
        assert!(!shows_duplicate(&section, cx));

        enter_nickname(&section, "free", cx);
        elapse_debounce(cx);
        enter_nickname(&section, "taken", cx);
        elapse_debounce(cx);
        server.answer("taken", true, cx);
        server.answer("free", false, cx);
        assert!(shows_duplicate(&section, cx));
    }

    #[gpui::test]
    fn switching_clan_discards_the_previous_clan_check(cx: &mut TestAppContext) {
        let (section, server, cx) = open_section(cx);
        enter_nickname(&section, "taken", cx);
        elapse_debounce(cx);
        select_clan(&section, CLAN_B, cx);
        server.answer("taken", true, cx);
        assert!(!shows_duplicate(&section, cx));

        enter_nickname(&section, "other", cx);
        elapse_debounce(cx);
        assert_eq!(server.requests(), vec![(CLAN_B, "other".to_string())]);
    }

    #[gpui::test]
    fn reset_and_save_discard_the_pending_check(cx: &mut TestAppContext) {
        let (section, server, cx) = open_section(cx);
        enter_nickname(&section, "taken", cx);
        elapse_debounce(cx);
        cx.update(|window, cx| {
            section.update(cx, |section, cx| section.discard_changes(window, cx));
        });
        server.answer("taken", true, cx);
        assert!(!shows_duplicate(&section, cx));

        enter_nickname(&section, "submitted", cx);
        elapse_debounce(cx);
        assert!(save_starts(&section, cx));
        server.answer("submitted", true, cx);
        assert!(!shows_duplicate(&section, cx));
    }
}
