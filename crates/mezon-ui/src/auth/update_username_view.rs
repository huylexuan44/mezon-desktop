use std::path::PathBuf;

use chrono::{Local, NaiveDate};
use gpui::{
    App, Context, Entity, Focusable, FontWeight, MouseButton, ObjectFit, PathPromptOptions,
    Subscription, Window, div, img, prelude::*, px, rgb, rgba, white,
};
use mezon_client::{ProtoHttpStatusError, Session};
use mezon_store::{AuthState, LoginStore, Settings};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use super::login_view::{LoginView, error_slot, login_background, login_button};
use crate::components::primitives::{
    DatePicker, DatePickerEvent, DatePickerPopupMode, Icon, IconName, Input, InputEvent,
    InputState, Spinner,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnboardingStep {
    DisplayName,
    DateOfBirth,
    Avatar,
}

pub struct UpdateUsernameView {
    auth_state: Entity<AuthState>,
    settings: Entity<Settings>,
    step: OnboardingStep,
    completed_session: Option<Session>,
    display_name_saved: String,
    username_input: Option<Entity<InputState>>,
    custom_username_input: Option<Entity<InputState>>,
    custom_username_mode: bool,
    last_taken_username: Option<String>,
    pending_custom_username_value: Option<String>,
    pending_username_focus: bool,
    ignore_next_custom_change: bool,
    dob_picker: Option<Entity<DatePicker>>,
    selected_dob: Option<NaiveDate>,
    default_avatar_url: Option<String>,
    uploaded_avatar_url: Option<String>,
    avatar_local_preview: Option<PathBuf>,
    uploading_avatar: bool,
    loading: bool,
    error: Option<String>,
    pending_reset: bool,
    pending_focus: bool,
    _subscriptions: Vec<Subscription>,
}

impl UpdateUsernameView {
    pub fn new(
        auth_state: Entity<AuthState>,
        settings: Entity<Settings>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        cx.observe(&auth_state, |this, auth, cx| {
            if matches!(auth.read(cx), AuthState::UsernameRequired(_)) {
                this.step = OnboardingStep::DisplayName;
                this.completed_session = None;
                this.display_name_saved.clear();
                this.custom_username_mode = false;
                this.last_taken_username = None;
                this.pending_custom_username_value = None;
                this.pending_username_focus = false;
                this.ignore_next_custom_change = false;
                this.selected_dob = None;
                this.default_avatar_url = None;
                this.uploaded_avatar_url = None;
                this.avatar_local_preview = None;
                this.uploading_avatar = false;
                this.loading = false;
                this.error = None;
                this.pending_reset = true;
                this.pending_focus = true;
            }
            cx.notify();
        })
        .detach();
        Self {
            auth_state,
            settings,
            step: OnboardingStep::DisplayName,
            completed_session: None,
            display_name_saved: String::new(),
            username_input: None,
            custom_username_input: None,
            custom_username_mode: false,
            last_taken_username: None,
            pending_custom_username_value: None,
            pending_username_focus: false,
            ignore_next_custom_change: false,
            dob_picker: None,
            selected_dob: None,
            default_avatar_url: None,
            uploaded_avatar_url: None,
            avatar_local_preview: None,
            uploading_avatar: false,
            loading: false,
            error: None,
            pending_reset: false,
            pending_focus: true,
            _subscriptions: Vec::new(),
        }
    }

    fn ensure_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.settings.read(cx).language.clone();
        if self.username_input.is_none() {
            let placeholder = mezon_i18n::t(&locale, "common.updateUsername.yourName");
            let input = cx.new(|cx| LoginView::login_input(window, cx, placeholder));
            self._subscriptions
                .push(cx.subscribe_in(&input, window, Self::on_input_event));
            self.username_input = Some(input);
        }
        if self.custom_username_input.is_none() {
            let placeholder = mezon_i18n::t(&locale, "common.updateUsername.customPlaceholder");
            let input = cx.new(|cx| LoginView::login_input(window, cx, placeholder));
            self._subscriptions
                .push(cx.subscribe_in(&input, window, Self::on_input_event));
            self.custom_username_input = Some(input);
        }
    }

    fn ensure_dob_picker(&mut self, cx: &mut Context<Self>) {
        let locale = self.settings.read(cx).language.clone();
        if let Some(picker) = &self.dob_picker {
            let empty_label = mezon_i18n::t(&locale, "common.onboarding.dobPlaceholder");
            let max_date = Local::now().date_naive();
            picker.update(cx, |picker, cx| {
                picker.set_locale(locale.clone());
                picker.set_empty_label(empty_label, cx);
                picker.set_max(Some(max_date), cx);
            });
            return;
        }
        let empty_label = mezon_i18n::t(&locale, "common.onboarding.dobPlaceholder");
        let min_date = NaiveDate::from_ymd_opt(1970, 1, 1);
        let max_date = Local::now().date_naive();
        let picker = cx.new(|cx| {
            let mut picker = DatePicker::new(cx);
            picker.set_locale(locale.clone());
            picker.set_empty_label(empty_label, cx);
            picker.set_field_height(46.0, cx);
            picker.set_popup_mode(DatePickerPopupMode::DeferredOverlay, cx);
            picker.set_min(min_date, cx);
            picker.set_max(Some(max_date), cx);
            picker
        });
        self._subscriptions.push(cx.subscribe(
            &picker,
            |this, _, event: &DatePickerEvent, cx| {
                if let DatePickerEvent::Change(date) = event {
                    this.selected_dob = *date;
                    this.error = None;
                    cx.notify();
                }
            },
        ));
        self.dob_picker = Some(picker);
    }

    fn on_input_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let is_custom = self
                    .custom_username_input
                    .as_ref()
                    .is_some_and(|custom| custom == input);
                if is_custom && self.ignore_next_custom_change {
                    self.ignore_next_custom_change = false;
                    cx.notify();
                    return;
                }
                self.error = None;
                cx.notify();
            }
            InputEvent::PressEnter => {
                if self.step == OnboardingStep::DisplayName {
                    let is_display_name = self
                        .username_input
                        .as_ref()
                        .is_some_and(|name_input| name_input == input);
                    if is_display_name
                        && self.custom_username_mode
                        && !self.can_submit_display_name(cx)
                    {
                        if let Some(custom) = &self.custom_username_input {
                            let handle = custom.focus_handle(cx);
                            window.focus(&handle, cx);
                        }
                        return;
                    }
                    let entity = cx.entity();
                    window.defer(cx, move |_window, cx| Self::submit_display_name(&entity, cx));
                }
            }
        }
    }

    fn typed_profile(&self, cx: &App) -> (String, String) {
        let display_name = self
            .username_input
            .as_ref()
            .map(|input| sanitize_display_name(input.read(cx).value()))
            .unwrap_or_default();
        let username = if self.custom_username_mode {
            self.custom_username_input
                .as_ref()
                .map(|input| normalize_custom_username(input.read(cx).value()))
                .unwrap_or_default()
        } else {
            sanitize_username(&display_name)
        };
        (display_name, username)
    }

    fn can_submit_display_name(&self, cx: &App) -> bool {
        let (display_name, username) = self.typed_profile(cx);
        if display_name.is_empty() || !is_valid_username(&username) {
            return false;
        }
        if self.custom_username_mode
            && self
                .last_taken_username
                .as_deref()
                .is_some_and(|taken| taken == username)
        {
            return false;
        }
        true
    }

    fn submit_display_name(entity: &Entity<UpdateUsernameView>, cx: &mut App) {
        if !entity.read(cx).can_submit_display_name(cx) || entity.read(cx).loading {
            return;
        }
        let (display_name, username) = entity.read(cx).typed_profile(cx);
        let auth_state = entity.read(cx).auth_state.clone();
        let session = match auth_state.read(cx) {
            AuthState::UsernameRequired(session) => session.clone(),
            _ => return,
        };

        entity.update(cx, |this, cx| {
            this.loading = true;
            this.error = None;
            cx.notify();
        });

        let client = LoginStore::global(cx).read(cx).client();
        let entity_clone = entity.clone();
        cx.spawn(async move |cx| {
            let result = client
                .update_username(&session, &username, &display_name)
                .await;
            let next_session = match result {
                Ok(updated) => {
                    let session_for_keychain = updated.clone();
                    cx.background_executor()
                        .spawn(async move {
                            if let Err(e) = LoginStore::persist_session(&session_for_keychain) {
                                tracing::warn!("Failed to persist updated onboarding session: {e}");
                            }
                        })
                        .detach();

                    entity_clone.update(cx, |this, cx| {
                        this.loading = false;
                        this.error = None;
                        this.display_name_saved = display_name.clone();
                        this.completed_session = Some(updated.clone());
                        this.step = OnboardingStep::DateOfBirth;
                        cx.notify();
                    });
                    Some(updated)
                }
                Err(e) => {
                    tracing::warn!("Updating the username failed: {e}");
                    let is_conflict = e
                        .downcast_ref::<ProtoHttpStatusError>()
                        .is_some_and(|err| matches!(err.status, 400 | 409));
                    entity_clone.update(cx, |this, cx| {
                        this.loading = false;
                        let locale = this.settings.read(cx).language.clone();
                        if is_conflict {
                            this.custom_username_mode = true;
                            this.last_taken_username = Some(username.clone());
                            this.pending_custom_username_value = Some(username.clone());
                            this.pending_username_focus = true;
                            this.error = Some(
                                mezon_i18n::t(&locale, "common.updateUsername.errorDuplicate")
                                    .to_string(),
                            );
                        } else {
                            this.error = Some(
                                mezon_i18n::t(&locale, "common.updateUsername.errorGeneric")
                                    .to_string(),
                            );
                        }
                        cx.notify();
                    });
                    None
                }
            };

            if let Some(updated_session) = next_session
                && let Ok(Some(avatar_url)) = client.get_account_avatar(&updated_session).await
            {
                let _ = entity_clone.update(cx, |this, cx| {
                    this.default_avatar_url = Some(avatar_url);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn submit_dob(entity: &Entity<UpdateUsernameView>, cx: &mut App) {
        let (date, session, loading) = {
            let this = entity.read(cx);
            (
                this.selected_dob,
                this.completed_session.clone(),
                this.loading,
            )
        };
        if loading {
            return;
        }
        let Some(date) = date else {
            return;
        };
        let Some(session) = session else {
            return;
        };
        let Some(dob_seconds) = dob_date_to_seconds(date) else {
            entity.update(cx, |this, cx| {
                let locale = this.settings.read(cx).language.clone();
                this.error =
                    Some(mezon_i18n::t(&locale, "common.onboarding.dobInvalid").to_string());
                cx.notify();
            });
            return;
        };

        entity.update(cx, |this, cx| {
            this.loading = true;
            this.error = None;
            cx.notify();
        });

        let client = LoginStore::global(cx).read(cx).client();
        let entity_clone = entity.clone();
        cx.spawn(async move |cx| {
            let result = client
                .update_account_onboarding(&session, None, Some(dob_seconds))
                .await;
            entity_clone.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(()) => {
                        this.error = None;
                        this.step = OnboardingStep::Avatar;
                    }
                    Err(e) => {
                        tracing::warn!("Saving onboarding date of birth failed: {e}");
                        let locale = this.settings.read(cx).language.clone();
                        this.error =
                            Some(mezon_i18n::t(&locale, "common.onboarding.dobError").to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn skip_dob(entity: &Entity<UpdateUsernameView>, cx: &mut App) {
        entity.update(cx, |this, cx| {
            if this.loading {
                return;
            }
            if let Some(picker) = &this.dob_picker {
                picker.update(cx, |picker, cx| picker.close(cx));
            }
            this.error = None;
            this.step = OnboardingStep::Avatar;
            cx.notify();
        });
    }

    fn choose_avatar(&mut self, cx: &mut Context<Self>) {
        if self.uploading_avatar || self.loading {
            return;
        }
        let Some(session) = self.completed_session.clone() else {
            return;
        };
        let locale = self.settings.read(cx).language.clone();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(mezon_i18n::t(&locale, "common.onboarding.avatarChoosePhoto").into()),
        });
        let client = LoginStore::global(cx).read(cx).client();
        cx.spawn(async move |this, cx| {
            let paths = crate::util::file_dialog::resolve(rx, cx).await;
            let Some(path) = paths.and_then(|paths| paths.into_iter().next()) else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.uploading_avatar = true;
                this.error = None;
                this.avatar_local_preview = Some(path.clone());
                cx.notify();
            });
            let result = client.upload_avatar_with_session(&session, &path).await;
            let _ = this.update(cx, |this, cx| {
                this.uploading_avatar = false;
                match result {
                    Ok(url) => {
                        this.uploaded_avatar_url = Some(url);
                        this.error = None;
                    }
                    Err(e) => {
                        tracing::warn!("Uploading onboarding avatar failed: {e}");
                        this.avatar_local_preview = None;
                        let locale = this.settings.read(cx).language.clone();
                        this.error = Some(
                            mezon_i18n::t(&locale, "common.onboarding.avatarUploadError")
                                .to_string(),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_avatar(entity: &Entity<UpdateUsernameView>, cx: &mut App) {
        let (avatar_url, session, busy) = {
            let this = entity.read(cx);
            (
                this.uploaded_avatar_url.clone(),
                this.completed_session.clone(),
                this.loading || this.uploading_avatar,
            )
        };
        if busy {
            return;
        }
        let (Some(avatar_url), Some(session)) = (avatar_url, session) else {
            return;
        };

        entity.update(cx, |this, cx| {
            this.loading = true;
            this.error = None;
            cx.notify();
        });

        let client = LoginStore::global(cx).read(cx).client();
        let entity_clone = entity.clone();
        cx.spawn(async move |cx| {
            let result = client
                .update_account_onboarding(&session, Some(&avatar_url), None)
                .await;
            entity_clone.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(()) => {
                        let auth_state = this.auth_state.clone();
                        LoginView::on_auth_success(session, &auth_state, cx);
                    }
                    Err(e) => {
                        tracing::warn!("Saving onboarding avatar failed: {e}");
                        let locale = this.settings.read(cx).language.clone();
                        this.error = Some(
                            mezon_i18n::t(&locale, "common.onboarding.avatarSaveError").to_string(),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn skip_avatar(entity: &Entity<UpdateUsernameView>, cx: &mut App) {
        let (session, auth_state, busy) = {
            let this = entity.read(cx);
            (
                this.completed_session.clone(),
                this.auth_state.clone(),
                this.loading || this.uploading_avatar,
            )
        };
        if busy {
            return;
        }
        if let Some(session) = session {
            LoginView::on_auth_success(session, &auth_state, cx);
        }
    }

    fn render_display_name_card(&mut self, locale: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let blue = rgb(0x3b82f6);
        let gray400 = rgb(0x9ca3af);
        let (_, username) = self.typed_profile(cx);
        let can_submit = self.can_submit_display_name(cx);
        let loading = self.loading;

        let mut form = div().flex().flex_col().gap_3();
        if let Some(input) = &self.username_input {
            form = form.child(Input::new(input));
        }
        if self.custom_username_mode {
            form = form.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(white())
                            .child(mezon_i18n::t(locale, "common.updateUsername.customLabel")),
                    )
                    .when_some(self.custom_username_input.as_ref(), |el, input| {
                        el.child(Input::new(input))
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_center()
                            .text_color(gray400)
                            .child(mezon_i18n::t(locale, "common.updateUsername.customHelper")),
                    ),
            );
        } else {
            let preview = if username.is_empty() {
                String::new()
            } else {
                mezon_i18n::t(locale, "common.updateUsername.usernamePreview")
                    .replace("{{username}}", &username)
            };
            form = form.child(
                div()
                    .min_h(px(20.))
                    .text_sm()
                    .text_center()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(white())
                    .child(preview),
            );
        }
        form = form
            .child(login_button(
                "update-username-submit",
                mezon_i18n::t(locale, "common.updateUsername.update").to_string(),
                loading,
                !can_submit,
                {
                    let entity = cx.entity();
                    move |_window, cx| Self::submit_display_name(&entity, cx)
                },
            ))
            .child(error_slot(self.error.as_deref()));

        let back = div()
            .mt_4()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .text_center()
                    .text_color(white())
                    .child(mezon_i18n::t(
                        locale,
                        "common.updateUsername.skipUpdateQuestion",
                    )),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(blue)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .when(!loading, |el| {
                        el.on_mouse_down(MouseButton::Left, |_, _window, cx| {
                            LoginStore::global(cx)
                                .update(cx, |store, cx| store.discard_pending_signup(cx));
                        })
                    })
                    .child(mezon_i18n::t(
                        locale,
                        "common.updateUsername.skipUpdateBack",
                    )),
            );

        div()
            .flex()
            .flex_col()
            .w(px(480.))
            .max_w_full()
            .p(px(56.))
            .rounded(px(16.))
            .shadow_lg()
            .bg(rgb(0x0b0b0b))
            .text_color(white())
            .occlude()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .mb_6()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .mb_1()
                            .text_color(white())
                            .child(mezon_i18n::t(
                                locale,
                                "common.updateUsername.enterUsername",
                            )),
                    )
                    .child(div().text_center().text_color(gray400).child(mezon_i18n::t(
                        locale,
                        "common.updateUsername.usernamePlaceholder",
                    ))),
            )
            .child(form)
            .child(back)
    }

    fn render_dob_card(&mut self, locale: &str, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_dob_picker(cx);
        let gray400 = rgb(0x9ca3af);
        let can_submit = self.selected_dob.is_some();
        let loading = self.loading;

        let mut form = div().flex().flex_col().gap_4();
        if let Some(picker) = &self.dob_picker {
            form = form.child(picker.clone());
        }
        form = form
            .child(login_button(
                "onboarding-dob-submit",
                mezon_i18n::t(locale, "common.onboarding.continue").to_string(),
                loading,
                !can_submit,
                {
                    let entity = cx.entity();
                    move |_window, cx| Self::submit_dob(&entity, cx)
                },
            ))
            .child(error_slot(self.error.as_deref()));

        let skip_btn = div()
            .id("onboarding-dob-skip")
            .absolute()
            .right(px(20.))
            .bottom(px(16.))
            .px(px(8.))
            .py(px(4.))
            .text_xs()
            .text_color(gray400)
            .cursor_pointer()
            .hover(|s| s.text_color(white()))
            .when(!loading, |el| {
                let entity = cx.entity();
                el.on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                    Self::skip_dob(&entity, cx);
                })
            })
            .child(mezon_i18n::t(locale, "common.onboarding.skip"));

        div()
            .relative()
            .flex()
            .flex_col()
            .w(px(480.))
            .max_w_full()
            .px(px(56.))
            .pt(px(56.))
            .pb(px(64.))
            .rounded(px(16.))
            .shadow_lg()
            .bg(rgb(0x0b0b0b))
            .text_color(white())
            .occlude()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .mb_6()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .mb_1()
                            .text_color(white())
                            .child(mezon_i18n::t(locale, "common.onboarding.dobTitle")),
                    )
                    .child(div().text_center().text_color(gray400).child(mezon_i18n::t(
                        locale,
                        "common.onboarding.dobSubtitle",
                    ))),
            )
            .child(form)
            .child(skip_btn)
    }

    fn render_avatar_card(&mut self, locale: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let gray400 = rgb(0x9ca3af);
        let busy = self.loading || self.uploading_avatar;
        let can_submit = self.uploaded_avatar_url.is_some() && !busy;

        let initial: String = self
            .display_name_saved
            .trim()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "M".to_string());

        let mut avatar_circle = div()
            .id("onboarding-avatar-preview")
            .relative()
            .size(px(120.))
            .rounded_full()
            .overflow_hidden()
            .border_2()
            .border_color(rgba(0xffffff55))
            .bg(rgb(0x1f2430))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(!busy, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        this.choose_avatar(cx);
                    }),
                )
            });

        if let Some(local_path) = &self.avatar_local_preview {
            avatar_circle = avatar_circle.child(
                img(local_path.clone())
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            );
        } else if let Some(default_url) = &self.default_avatar_url {
            avatar_circle = avatar_circle.child(
                img(default_url.clone())
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            );
        } else {
            avatar_circle = avatar_circle.child(
                div()
                    .text_3xl()
                    .font_weight(FontWeight::BOLD)
                    .text_color(white())
                    .child(initial),
            );
        }

        if self.uploading_avatar {
            avatar_circle = avatar_circle.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x00000088))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new()),
            );
        }

        let avatar_picker = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .mb_2()
            .child(
                div()
                    .relative()
                    .child(avatar_circle)
                    .child(
                        div()
                            .absolute()
                            .right(px(0.))
                            .bottom(px(0.))
                            .size(px(34.))
                            .rounded_full()
                            .bg(rgb(0x5865f2))
                            .border_2()
                            .border_color(rgb(0x0b0b0b))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(IconName::Image).size(px(16.)).selected(true)),
                    ),
            )
            .child(
                div()
                    .id("onboarding-avatar-choose")
                    .px(px(18.))
                    .py(px(8.))
                    .rounded(px(9999.))
                    .border_1()
                    .border_color(rgba(0xffffff44))
                    .bg(rgba(0xffffff14))
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(white())
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(0xffffff24)))
                    .when(!busy, |el| {
                        el.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                this.choose_avatar(cx);
                            }),
                        )
                    })
                    .child(mezon_i18n::t(locale, "common.onboarding.avatarChoosePhoto")),
            );

        let form = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(avatar_picker)
            .child(login_button(
                "onboarding-avatar-submit",
                mezon_i18n::t(locale, "common.onboarding.continue").to_string(),
                self.loading,
                !can_submit,
                {
                    let entity = cx.entity();
                    move |_window, cx| Self::submit_avatar(&entity, cx)
                },
            ))
            .child(error_slot(self.error.as_deref()));

        let skip_btn = div()
            .id("onboarding-avatar-skip")
            .absolute()
            .right(px(20.))
            .bottom(px(16.))
            .px(px(8.))
            .py(px(4.))
            .text_xs()
            .text_color(gray400)
            .cursor_pointer()
            .hover(|s| s.text_color(white()))
            .when(!busy, |el| {
                let entity = cx.entity();
                el.on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                    Self::skip_avatar(&entity, cx);
                })
            })
            .child(mezon_i18n::t(locale, "common.onboarding.skip"));

        div()
            .relative()
            .flex()
            .flex_col()
            .w(px(480.))
            .max_w_full()
            .px(px(56.))
            .pt(px(56.))
            .pb(px(64.))
            .rounded(px(16.))
            .shadow_lg()
            .bg(rgb(0x0b0b0b))
            .text_color(white())
            .occlude()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .mb_6()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .mb_1()
                            .text_color(white())
                            .child(mezon_i18n::t(locale, "common.onboarding.avatarTitle")),
                    )
                    .child(div().text_center().text_color(gray400).child(mezon_i18n::t(
                        locale,
                        "common.onboarding.avatarSubtitle",
                    ))),
            )
            .child(form)
            .child(skip_btn)
    }
}

impl Render for UpdateUsernameView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_input(window, cx);
        if self.pending_reset {
            self.pending_reset = false;
            if let Some(input) = self.username_input.clone() {
                input.update(cx, |input, cx| input.set_value("", window, cx));
            }
            if let Some(input) = self.custom_username_input.clone() {
                input.update(cx, |input, cx| input.set_value("", window, cx));
            }
            if let Some(picker) = self.dob_picker.clone() {
                picker.update(cx, |picker, cx| {
                    picker.set_selected_silent(None, cx);
                    picker.close(cx);
                });
            }
        }
        if let Some(val) = self.pending_custom_username_value.take()
            && let Some(input) = self.custom_username_input.clone()
        {
            if input.read(cx).value() != val.as_str() {
                self.ignore_next_custom_change = true;
                input.update(cx, |input, cx| input.set_value(val, window, cx));
            }
        }
        if self.pending_username_focus && self.step == OnboardingStep::DisplayName {
            self.pending_username_focus = false;
            if let Some(input) = &self.custom_username_input {
                let handle = input.focus_handle(cx);
                window.focus(&handle, cx);
            }
        } else if self.pending_focus && self.step == OnboardingStep::DisplayName {
            self.pending_focus = false;
            if let Some(input) = &self.username_input {
                let handle = input.focus_handle(cx);
                window.focus(&handle, cx);
            }
        }

        let locale = self.settings.read(cx).language.clone();
        let card = match self.step {
            OnboardingStep::DisplayName => self
                .render_display_name_card(&locale, cx)
                .into_any_element(),
            OnboardingStep::DateOfBirth => self.render_dob_card(&locale, cx).into_any_element(),
            OnboardingStep::Avatar => self.render_avatar_card(&locale, cx).into_any_element(),
        };

        div()
            .relative()
            .flex()
            .flex_1()
            .size_full()
            .items_center()
            .justify_center()
            .px_4()
            .child(login_background())
            .child(card)
    }
}

fn dob_date_to_seconds(date: NaiveDate) -> Option<u32> {
    let min_date = NaiveDate::from_ymd_opt(1970, 1, 1)?;
    if date < min_date {
        return None;
    }
    let now_sec = chrono::Utc::now().timestamp();
    let noon_sec = date.and_hms_opt(12, 0, 0)?.and_utc().timestamp();
    if noon_sec <= 0 || noon_sec > now_sec + 14 * 3600 {
        return None;
    }
    let clamped = noon_sec.min(now_sec);
    u32::try_from(clamped).ok().filter(|&v| v > 0)
}

const MAX_DISPLAY_NAME_LEN: usize = 64;
const MAX_USERNAME_LEN: usize = 32;

pub(crate) fn sanitize_display_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect();
    let mut out = String::new();
    for part in cleaned.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
    }
    out.chars().take(MAX_DISPLAY_NAME_LEN).collect()
}

fn fold_special_latin(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            'đ' | 'Đ' | 'ð' | 'Ð' => out.push('d'),
            'ø' | 'Ø' => out.push('o'),
            'ł' | 'Ł' => out.push('l'),
            'ß' => out.push_str("ss"),
            'æ' | 'Æ' => out.push_str("ae"),
            'œ' | 'Œ' => out.push_str("oe"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) fn sanitize_username(raw: &str) -> String {
    fold_special_latin(raw.trim())
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .filter(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '+' | '-')
        })
        .take(MAX_USERNAME_LEN)
        .collect()
}

pub(crate) fn normalize_custom_username(raw: &str) -> String {
    raw.split_whitespace().collect::<String>().to_lowercase()
}

pub(crate) fn is_valid_username(username: &str) -> bool {
    !username.is_empty()
        && username.len() <= MAX_USERNAME_LEN
        && username
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '+' | '-'))
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::{
        dob_date_to_seconds, is_valid_username, normalize_custom_username, sanitize_display_name,
        sanitize_username,
    };

    #[test]
    fn sanitizes_display_name_whitespace_control_chars_and_length() {
        assert_eq!(
            sanitize_display_name("  Nguyễn   Đức   Ánh  "),
            "Nguyễn Đức Ánh"
        );
        assert_eq!(sanitize_display_name("John\t\nDoe"), "John Doe");
        assert_eq!(
            sanitize_display_name("John\u{0000}\u{0007} Doe\u{001F}Test"),
            "John DoeTest"
        );
        assert_eq!(sanitize_display_name("   \t\n  "), "");
        assert_eq!(sanitize_display_name(&"á".repeat(70)).chars().count(), 64);
    }

    #[test]
    fn folds_vietnamese_diacritics_and_drops_spaces() {
        assert_eq!(sanitize_username("Nguyễn Văn Đạt"), "nguyenvandat");
        assert_eq!(
            sanitize_username("ĂÂÊÔƠƯ ăâêôơư ỲÝỶỸỴ"),
            "aaeoouaaeoouyyyyy"
        );
        assert_eq!(
            sanitize_username("Nguye\u{0302}\u{0303}n Va\u{0306}n A"),
            "nguyenvana"
        );
    }

    #[test]
    fn folds_special_latin_characters() {
        assert_eq!(
            sanitize_username("François Müller Søren Łódź"),
            "francoismullersorenlodz"
        );
        assert_eq!(
            sanitize_username("ß Æ æ Œ œ ð Ð"),
            "ssaeaeoeoed d".replace(' ', "")
        );
    }

    #[test]
    fn keeps_server_allowed_symbols_and_drops_others() {
        assert_eq!(sanitize_username("  A.b-c_1+! "), "a.b-c_1+");
        assert_eq!(sanitize_username("Lê Minh (Bé) 🎉!"), "leminhbe");
    }

    #[test]
    fn drops_non_latin_letters_and_caps_length() {
        assert_eq!(sanitize_username("日本abc"), "abc");
        assert_eq!(sanitize_username(&"a".repeat(40)).len(), 32);
        assert_eq!(
            sanitize_username("Nguyễn Hoàng Công Tằng Tôn Nữ Ngọc Diệp Phương"),
            "nguyenhoangcongtangtonnungocdiep"
        );
    }

    #[test]
    fn symbol_only_input_is_empty() {
        assert_eq!(sanitize_username(" !@# "), "");
        assert_eq!(sanitize_username("🎉🔥✨"), "");
    }

    #[test]
    fn validates_and_converts_dob_dates() {
        assert_eq!(
            dob_date_to_seconds(NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()),
            Some(43_200)
        );
        assert!(dob_date_to_seconds(NaiveDate::from_ymd_opt(1995, 6, 15).unwrap()).is_some());
        assert_eq!(
            dob_date_to_seconds(NaiveDate::from_ymd_opt(1969, 12, 31).unwrap()),
            None
        );
        assert_eq!(
            dob_date_to_seconds(NaiveDate::from_ymd_opt(2099, 1, 1).unwrap()),
            None
        );
    }

    #[test]
    fn normalizes_and_validates_custom_usernames() {
        assert_eq!(
            normalize_custom_username("  NguyenVanA_99 "),
            "nguyenvana_99"
        );
        assert!(is_valid_username("nguyenvana_99"));
        assert!(is_valid_username("a.b-c+1"));
        assert!(!is_valid_username(""));
        assert!(!is_valid_username("bad!name"));
        assert!(!is_valid_username(&"a".repeat(33)));
    }
}
