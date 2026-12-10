use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use gpui::{
    Animation, AnimationExt as _, App, Bounds, BoxShadow, Context, DragMoveEvent, Empty, Entity,
    FocusHandle, Focusable, FontWeight, Hsla, MouseButton, MouseDownEvent, Pixels, RenderImage,
    SharedString, Subscription, Task, Window, canvas, div, img, linear_color_stop, linear_gradient,
    point, prelude::*, px, rgb, rgba, white,
};
use mezon_client::{
    CaptchaApiError, CaptchaChallengeMode, CaptchaChallengeResponse, MezonCaptchaClient,
    solve_captcha_pow,
};
use mezon_store::{
    AppConfig, AuthState, LoginMethod, LoginStore, PlatformStore, Session, Settings, WalletStore,
};

use crate::app::window_controls;
use crate::components::compositions::OtpInput;
use crate::components::primitives::{
    Dropdown, DropdownTriggerStyle, FocusCycle, Icon, IconName, Input, InputEvent, InputState,
    Slider, SliderEvent, SliderState, Spinner,
};
use crate::phone_util::{LOGIN_COUNTRIES, build_login_phone, mask_phone, phone_error_key};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OtpKind {
    Email,
    Sms,
}

impl OtpKind {
    fn captcha_action(self) -> &'static str {
        match self {
            OtpKind::Email => "email_otp",
            OtpKind::Sms => "sms_otp",
        }
    }
}

#[derive(Clone)]
struct DragSpoilerLens;

impl Render for DragSpoilerLens {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[derive(Clone)]
struct CaptchaOptionItem {
    id: String,
    image: Arc<RenderImage>,
}

struct DecodedSpoilerLens {
    lens_image: Arc<RenderImage>,
    stage_width: u32,
    stage_height: u32,
    lens_width: u32,
    lens_height: u32,
    initial_offset_x: u32,
}

struct CaptchaSpoilerState {
    lens_image: Arc<RenderImage>,
    stage_width: u32,
    stage_height: u32,
    lens_width: u32,
    lens_height: u32,
    offset_x: u32,
    dragged: bool,
    drag_grab_offset: f32,
    stage_bounds: Rc<Cell<Bounds<Pixels>>>,
    slider: Entity<SliderState>,
    _slider_sub: Subscription,
}

#[derive(Clone)]
enum CaptchaPendingAction {
    Otp { kind: OtpKind, target: String },
    Password { email: String, password: String },
}

impl CaptchaPendingAction {
    fn captcha_action(&self) -> &'static str {
        match self {
            Self::Otp { kind, .. } => kind.captcha_action(),
            Self::Password { .. } => "login",
        }
    }
}

struct CaptchaModalState {
    action: CaptchaPendingAction,
    challenge_id: String,
    pow_salt: String,
    pow_difficulty: u8,
    pow_nonce: Option<u64>,
    bot_name: String,
    prompt_text: String,
    prompt_image: Arc<RenderImage>,
    spoiler: Option<CaptchaSpoilerState>,
    options: Vec<CaptchaOptionItem>,
    verifying: bool,
    hint_error: Option<String>,
    _pow_task: Option<Task<()>>,
}

struct DecodedChatCaptcha {
    challenge_id: String,
    pow_salt: String,
    pow_difficulty: u8,
    bot_name: String,
    prompt_text: String,
    prompt_image: Arc<RenderImage>,
    spoiler: Option<DecodedSpoilerLens>,
    options: Vec<CaptchaOptionItem>,
}

pub struct LoginView {
    auth_state: Entity<AuthState>,
    settings: Entity<Settings>,

    method: LoginMethod,

    otp_step: u8,
    otp_req_id: String,
    otp_email: String,
    otp_phone: String,
    otp_kind: OtpKind,

    email_input: Option<Entity<InputState>>,
    password_input: Option<Entity<InputState>>,
    phone_input: Option<Entity<InputState>>,
    country_open: bool,
    otp_input: Option<Entity<OtpInput>>,

    loading: bool,
    show_loading: bool,
    signin_failed: bool,
    error: Option<String>,
    countdown: u32,

    qr_login_id: Option<String>,
    qr_expired: bool,
    qr_image: Option<Arc<RenderImage>>,
    qr_image_blurred: Option<Arc<RenderImage>>,
    is_remember: bool,
    pending_reset: bool,
    pending_otp_clear: bool,
    captcha_modal: Option<CaptchaModalState>,
    _field_subs: Vec<Subscription>,
    _loading_task: Option<Task<()>>,
    _countdown_task: Option<Task<()>>,
    _qr_poll_task: Option<Task<()>>,
    _captcha_task: Option<Task<()>>,
}

impl LoginView {
    pub fn new(
        auth_state: Entity<AuthState>,
        settings: Entity<Settings>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        let qr_auth_state = auth_state.clone();
        let qr_auth_state_for_observe = qr_auth_state.clone();
        cx.observe(&auth_state, move |this, auth, cx| {
            match auth.read(cx) {
                AuthState::NotAuthenticated => {
                    this.reset_to_initial();
                    if this._qr_poll_task.is_none() {
                        this._qr_poll_task =
                            Some(Self::start_qr_flow(qr_auth_state_for_observe.clone(), cx));
                    }
                }
                AuthState::OtpRequested { .. } => {
                    if this._qr_poll_task.is_none() {
                        this._qr_poll_task =
                            Some(Self::start_qr_flow(qr_auth_state_for_observe.clone(), cx));
                    }
                }
                _ => {
                    this._qr_poll_task = None;
                    this._countdown_task = None;
                    this._loading_task = None;
                    this._captcha_task = None;
                    this.captcha_modal = None;
                }
            }
            cx.notify();
        })
        .detach();
        let mut view = Self {
            auth_state,
            settings,
            method: LoginMethod::Sms,
            otp_step: 0,
            otp_req_id: String::new(),
            otp_email: String::new(),
            otp_phone: String::new(),
            otp_kind: OtpKind::Email,
            email_input: None,
            password_input: None,
            phone_input: None,
            country_open: false,
            otp_input: None,
            loading: false,
            show_loading: false,
            signin_failed: false,
            error: None,
            countdown: 0,
            qr_login_id: None,
            qr_expired: false,
            qr_image: None,
            qr_image_blurred: None,
            is_remember: false,
            pending_reset: false,
            pending_otp_clear: false,
            captcha_modal: None,
            _field_subs: Vec::new(),
            _loading_task: None,
            _countdown_task: None,
            _qr_poll_task: None,
            _captcha_task: None,
        };
        if matches!(
            view.auth_state.read(cx),
            AuthState::NotAuthenticated | AuthState::OtpRequested { .. }
        ) {
            view._qr_poll_task = Some(Self::start_qr_flow(qr_auth_state.clone(), cx));
        }
        view
    }

    fn reset_to_initial(&mut self) {
        self.method = LoginMethod::Sms;
        self.otp_step = 0;
        self.otp_req_id.clear();
        self.otp_email.clear();
        self.otp_phone.clear();
        self.country_open = false;
        self.error = None;
        self.countdown = 0;
        self.is_remember = false;
        self.qr_login_id = None;
        self.qr_image = None;
        self.qr_image_blurred = None;
        self.qr_expired = false;
        self.loading = false;
        self.show_loading = false;
        self.signin_failed = false;
        self._loading_task = None;
        self._countdown_task = None;
        self._qr_poll_task = None;
        self._captcha_task = None;
        self.captcha_modal = None;
        self.pending_reset = true;
    }

    fn reset_flow_state(&mut self) {
        self.otp_step = 0;
        self.otp_req_id.clear();
        self.countdown = 0;
        self.loading = false;
        self.show_loading = false;
        self._loading_task = None;
        self._countdown_task = None;
        self._captcha_task = None;
        self.captcha_modal = None;
        self.signin_failed = false;
        self.error = None;
    }

    fn begin_loading(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.show_loading = false;
        self.error = None;
        self._loading_task = Some(cx.spawn(async move |this, cx| {
            let exec = cx.background_executor().clone();
            exec.timer(Duration::from_millis(LOADING_SHOW_DELAY_MS))
                .await;
            let still_loading = this
                .update(cx, |this, cx| {
                    if this.loading {
                        this.show_loading = true;
                        cx.notify();
                    }
                    this.loading
                })
                .unwrap_or(false);
            if !still_loading {
                return;
            }
            exec.timer(Duration::from_secs(LOADING_TIMEOUT_SECS)).await;
            let _ = this.update(cx, |this, cx| {
                if this.loading {
                    this.loading = false;
                    this.show_loading = false;
                    let locale = this.settings.read(cx).language.clone();
                    this.error = Some(
                        mezon_i18n::t(&locale, "common.errorBoundary.connectionFailed").to_string(),
                    );
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn end_loading(&mut self, cx: &mut Context<Self>) {
        self.loading = false;
        self.show_loading = false;
        self._loading_task = None;
        cx.notify();
    }

    fn ensure_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.settings.read(cx).language.clone();
        if self.email_input.is_none() {
            let placeholder = mezon_i18n::t(&locale, "common.login.enterEmail");
            let input = cx.new(|cx| Self::login_input(window, cx, placeholder));
            self._field_subs
                .push(cx.subscribe_in(&input, window, Self::on_field_change));
            self.email_input = Some(input);
        }

        if self.password_input.is_none() {
            let placeholder = mezon_i18n::t(&locale, "common.login.password");
            let input = cx.new(|cx| {
                let mut input = Self::login_input(window, cx, placeholder).padding_right(px(64.));
                input.set_masked(true, window, cx);
                input
            });
            self._field_subs
                .push(cx.subscribe_in(&input, window, Self::on_field_change));
            self.password_input = Some(input);
        }

        if self.phone_input.is_none() {
            let placeholder = mezon_i18n::t(&locale, "common.login.enterPhone");
            let input = cx.new(|cx| {
                Self::login_input(window, cx, placeholder)
                    .height(px(40.))
                    .validate(|text, _cx| {
                        text.is_empty()
                            || text
                                .chars()
                                .enumerate()
                                .all(|(index, c)| c.is_ascii_digit() || (index == 0 && c == '+'))
                    })
            });
            self._field_subs
                .push(cx.subscribe_in(&input, window, Self::on_field_change));
            self.phone_input = Some(input);
        }

        if self.otp_input.is_none() {
            let entity = cx.entity().clone();
            self.otp_input = Some(cx.new(|cx| {
                OtpInput::new(window, cx, 6).on_complete(Arc::new(move |code, _window, cx| {
                    Self::handle_confirm_otp(&entity, code, cx);
                }))
            }));
        }
    }

    fn switch_login_method(&mut self, method: LoginMethod, cx: &mut Context<Self>) {
        self.reset_flow_state();
        self.method = method;
        cx.notify();
    }

    fn on_field_change(
        &mut self,
        _input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.signin_failed = false;
                cx.notify();
            }
            InputEvent::PressEnter => {
                let entity = cx.entity();
                let method = self.method;
                let otp_step = self.otp_step;
                window.defer(cx, move |window, cx| match method {
                    LoginMethod::Password => Self::handle_sign_in(&entity, cx),
                    LoginMethod::Otp => {
                        if otp_step == 0 {
                            Self::handle_send_otp(&entity, window, cx);
                        }
                    }
                    LoginMethod::Sms => {
                        if otp_step == 0 {
                            Self::handle_send_sms_otp(&entity, window, cx);
                        }
                    }
                });
            }
        }
    }

    pub(super) fn login_input(
        window: &mut Window,
        cx: &mut Context<InputState>,
        placeholder: &str,
    ) -> InputState {
        InputState::new(window, cx)
            .placeholder(placeholder.to_string())
            .height(px(48.))
            .radius(px(8.))
            .padding_x(px(16.))
            .text_size(px(16.))
            .bg(rgb(0x1e1e1e))
            .text_color(white())
    }

    fn start_qr_flow(auth_state: Entity<AuthState>, cx: &mut Context<LoginView>) -> Task<()> {
        let client = LoginStore::global(cx).read(cx).client();
        cx.spawn(async move |this, cx| {
            let qr_result = client.create_qr_login().await;
            let login_id = match qr_result {
                Ok(qr) => qr.login_id,
                Err(e) => {
                    tracing::warn!("QR login create failed: {e}");
                    let _ = this.update(cx, |this, cx| {
                        this.qr_expired = true;
                        cx.notify();
                    });
                    return;
                }
            };
            let exec = cx.background_executor().clone();
            let qr_payload = format!("mezon.ai://login/{login_id}");
            let qr_images = exec
                .spawn(async move { build_qr_images(&qr_payload) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let (sharp, blurred) = match qr_images {
                    Some(images) => (Some(images.0), Some(images.1)),
                    None => (None, None),
                };
                this.qr_image = sharp;
                this.qr_image_blurred = blurred;
                this.qr_login_id = Some(login_id.clone());
                cx.notify();
            });

            let mut elapsed: u32 = 0;
            loop {
                exec.timer(std::time::Duration::from_secs(2)).await;
                elapsed += 2;
                if elapsed >= 60 {
                    let _ = this.update(cx, |this, cx| {
                        this.qr_expired = true;
                        cx.notify();
                    });
                    break;
                }
                let is_remember = this
                    .read_with(cx, |this, _| this.is_remember)
                    .unwrap_or(false);
                let result = client.confirm_qr_login(&login_id, is_remember).await;
                if let Ok(session) = result
                    && !session.token.is_empty()
                {
                    let _ = this.update(cx, |_this, cx| {
                        Self::on_auth_success(session, &auth_state, cx);
                    });
                    break;
                }
            }
        })
    }

    fn handle_send_otp(entity: &Entity<LoginView>, _window: &mut Window, cx: &mut App) {
        let email = entity
            .read(cx)
            .email_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| entity.read(cx).otp_email.clone());
        if let Some(err_key) = email_error_key(&email) {
            entity.update(cx, |this, cx| {
                let locale = this.settings.read(cx).language.clone();
                this.error = Some(mezon_i18n::t(&locale, err_key).to_string());
                cx.notify();
            });
            return;
        }

        if entity.read(cx).loading || entity.read(cx).captcha_modal.is_some() {
            return;
        }

        if entity.read(cx).otp_step == 0 {
            Self::start_auth_with_captcha(
                entity,
                CaptchaPendingAction::Otp {
                    kind: OtpKind::Email,
                    target: email,
                },
                cx,
            );
        } else {
            Self::dispatch_otp_request(entity, OtpKind::Email, email, None, cx);
        }
    }

    fn handle_send_sms_otp(entity: &Entity<LoginView>, _window: &mut Window, cx: &mut App) {
        let raw = entity.read(cx).phone_form_values(cx);
        let full_phone = if raw.trim().is_empty() && !entity.read(cx).otp_phone.is_empty() {
            entity.read(cx).otp_phone.clone()
        } else {
            if let Some(err_key) = phone_error_key(&raw) {
                entity.update(cx, |this, cx| {
                    let locale = this.settings.read(cx).language.clone();
                    this.error = Some(mezon_i18n::t(&locale, err_key).to_string());
                    cx.notify();
                });
                return;
            }
            let Some(phone) = build_login_phone(&raw) else {
                return;
            };
            phone
        };

        if entity.read(cx).loading || entity.read(cx).captcha_modal.is_some() {
            return;
        }

        if entity.read(cx).otp_step == 0 {
            Self::start_auth_with_captcha(
                entity,
                CaptchaPendingAction::Otp {
                    kind: OtpKind::Sms,
                    target: full_phone,
                },
                cx,
            );
        } else {
            Self::dispatch_otp_request(entity, OtpKind::Sms, full_phone, None, cx);
        }
    }

    fn captcha_client(cx: &App) -> Option<MezonCaptchaClient> {
        let cfg = AppConfig::try_global(cx)?;
        let client = MezonCaptchaClient::new(&cfg.captcha_url, &cfg.captcha_site_key);
        client.is_configured().then_some(client)
    }

    fn start_auth_with_captcha(
        entity: &Entity<LoginView>,
        action: CaptchaPendingAction,
        cx: &mut App,
    ) {
        let Some(captcha_client) = Self::captcha_client(cx) else {
            Self::dispatch_captcha_action(entity, action, None, cx);
            return;
        };

        let locale = entity.read(cx).settings.read(cx).language.clone();
        entity.update(cx, |this, cx| {
            this.begin_loading(cx);
        });

        let entity_clone = entity.clone();
        let locale_clone = locale.clone();
        let task = cx.spawn(async move |cx| {
            let challenge_res = captcha_client
                .request_challenge(action.captcha_action(), "dark", &locale_clone)
                .await;

            match challenge_res {
                Ok(ch) if ch.mode == CaptchaChallengeMode::Pow => {
                    let salt = ch.pow.salt.clone();
                    let diff = ch.pow.difficulty;
                    let nonce = cx
                        .background_executor()
                        .spawn(async move { solve_captcha_pow(&salt, diff) })
                        .await;
                    let solve_res = captcha_client
                        .solve_challenge(&ch.challenge_id, nonce, None)
                        .await;
                    match solve_res {
                        Ok(solved) => {
                            cx.update(|cx| {
                                Self::dispatch_captcha_action(
                                    &entity_clone,
                                    action,
                                    Some(solved.pass_token),
                                    cx,
                                );
                            });
                        }
                        Err(err) if captcha_should_fail_open(&err) => {
                            tracing::warn!(
                                "CAPTCHA solve unavailable ({err}); continuing auth without token"
                            );
                            cx.update(|cx| {
                                Self::dispatch_captcha_action(&entity_clone, action, None, cx);
                            });
                        }
                        Err(err) => {
                            entity_clone.update(cx, |this, cx| {
                                this.end_loading(cx);
                                this.error = Some(captcha_error_message(&locale_clone, &err));
                                cx.notify();
                            });
                        }
                    }
                }
                Ok(ch) => {
                    let decoded = cx
                        .background_executor()
                        .spawn(async move { decode_chat_captcha(ch) })
                        .await;
                    entity_clone.update(cx, |this, cx| {
                        this.end_loading(cx);
                        match decoded {
                            Some(chat) => {
                                this.open_captcha_modal(action, chat, None, cx);
                            }
                            None => {
                                this.error = Some(captcha_generic_message(&locale_clone));
                            }
                        }
                        cx.notify();
                    });
                }
                Err(err) if captcha_should_fail_open(&err) => {
                    tracing::warn!(
                        "CAPTCHA challenge unavailable ({err}); continuing auth without token"
                    );
                    cx.update(|cx| {
                        Self::dispatch_captcha_action(&entity_clone, action, None, cx);
                    });
                }
                Err(err) => {
                    entity_clone.update(cx, |this, cx| {
                        this.end_loading(cx);
                        this.error = Some(captcha_error_message(&locale_clone, &err));
                        cx.notify();
                    });
                }
            }
        });

        entity.update(cx, |this, _| {
            this._captcha_task = Some(task);
        });
    }

    fn open_captcha_modal(
        &mut self,
        action: CaptchaPendingAction,
        chat: DecodedChatCaptcha,
        hint_error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let salt = chat.pow_salt.clone();
        let diff = chat.pow_difficulty;
        let challenge_id = chat.challenge_id.clone();
        let pow_task = cx.spawn(async move |this, cx| {
            let nonce = cx
                .background_executor()
                .spawn(async move { solve_captcha_pow(&salt, diff) })
                .await;
            let _ = this.update(cx, |this, _| {
                if let Some(modal) = this.captcha_modal.as_mut()
                    && modal.challenge_id == challenge_id
                {
                    modal.pow_nonce = Some(nonce);
                }
            });
        });

        let spoiler = chat.spoiler.map(|sp| {
            let max_x = sp.stage_width.saturating_sub(sp.lens_width);
            let init_x = sp.initial_offset_x.min(max_x);
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(0.0)
                    .max(max_x.max(1) as f32)
                    .step(1.0)
                    .default_value(init_x as f32)
            });
            let slider_sub =
                cx.subscribe(&slider, move |this, _slider, event: &SliderEvent, cx| {
                    let SliderEvent::Change(val) = event;
                    if let Some(modal) = this.captcha_modal.as_mut()
                        && let Some(sp_state) = modal.spoiler.as_mut()
                    {
                        let next_x = val.start().round().clamp(0.0, max_x as f32) as u32;
                        if sp_state.offset_x != next_x || !sp_state.dragged {
                            sp_state.offset_x = next_x;
                            sp_state.dragged = true;
                            cx.notify();
                        }
                    }
                });
            CaptchaSpoilerState {
                lens_image: sp.lens_image,
                stage_width: sp.stage_width,
                stage_height: sp.stage_height,
                lens_width: sp.lens_width,
                lens_height: sp.lens_height,
                offset_x: init_x,
                dragged: false,
                drag_grab_offset: sp.lens_width as f32 * 0.5,
                stage_bounds: Rc::new(Cell::new(Bounds::default())),
                slider,
                _slider_sub: slider_sub,
            }
        });

        self.captcha_modal = Some(CaptchaModalState {
            action,
            challenge_id: chat.challenge_id,
            pow_salt: chat.pow_salt,
            pow_difficulty: chat.pow_difficulty,
            pow_nonce: None,
            bot_name: chat.bot_name,
            prompt_text: chat.prompt_text,
            prompt_image: chat.prompt_image,
            spoiler,
            options: chat.options,
            verifying: false,
            hint_error,
            _pow_task: Some(pow_task),
        });
    }

    fn set_spoiler_offset(&mut self, next_x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.captcha_modal.as_mut() else {
            return;
        };
        let Some(sp) = modal.spoiler.as_mut() else {
            return;
        };
        let max_x = sp.stage_width.saturating_sub(sp.lens_width);
        let clamped = next_x.round().clamp(0.0, max_x as f32) as u32;
        sp.offset_x = clamped;
        sp.dragged = true;
        let slider = sp.slider.clone();
        slider.update(cx, |s, cx| s.set_value(clamped as f32, window, cx));
        cx.notify();
    }

    fn handle_captcha_option_click(entity: &Entity<LoginView>, option_id: String, cx: &mut App) {
        let Some(captcha_client) = Self::captcha_client(cx) else {
            return;
        };

        let locale = entity.read(cx).settings.read(cx).language.clone();
        let snapshot = entity.update(cx, |this, cx| {
            let modal = this.captcha_modal.as_mut()?;
            if modal.verifying {
                return None;
            }
            modal.verifying = true;
            modal.hint_error = None;
            let info = (
                modal.action.clone(),
                modal.challenge_id.clone(),
                modal.pow_salt.clone(),
                modal.pow_difficulty,
                modal.pow_nonce,
            );
            cx.notify();
            Some(info)
        });

        let Some((action, challenge_id, salt, difficulty, cached_nonce)) = snapshot else {
            return;
        };

        let entity_clone = entity.clone();
        let task = cx.spawn(async move |cx| {
            let nonce = match cached_nonce {
                Some(n) => n,
                None => {
                    cx.background_executor()
                        .spawn(async move { solve_captcha_pow(&salt, difficulty) })
                        .await
                }
            };

            let solve_res = captcha_client
                .solve_challenge(&challenge_id, nonce, Some(&option_id))
                .await;

            match solve_res {
                Ok(solved) => {
                    cx.update(|cx| {
                        Self::finish_captcha_modal_and_dispatch(
                            &entity_clone,
                            action,
                            Some(solved.pass_token),
                            cx,
                        );
                    });
                }
                Err(err) if captcha_should_fail_open(&err) => {
                    tracing::warn!(
                        "CAPTCHA solve unavailable ({err}); continuing auth without token"
                    );
                    cx.update(|cx| {
                        Self::finish_captcha_modal_and_dispatch(&entity_clone, action, None, cx);
                    });
                }
                Err(err) => {
                    let retryable = err.downcast_ref::<CaptchaApiError>().is_some_and(|e| {
                        matches!(
                            e,
                            CaptchaApiError::Api {
                                retryable: true,
                                ..
                            }
                        )
                    });

                    if retryable {
                        let next_res = captcha_client
                            .request_challenge(action.captcha_action(), "dark", &locale)
                            .await;
                        match next_res {
                            Ok(next_ch) if next_ch.mode == CaptchaChallengeMode::ChatReaction => {
                                let decoded = cx
                                    .background_executor()
                                    .spawn(async move { decode_chat_captcha(next_ch) })
                                    .await;
                                entity_clone.update(cx, |this, cx| {
                                    if let Some(chat) = decoded {
                                        let hint = if locale.to_lowercase().starts_with("vi") {
                                            "Chưa khớp — thử lại hình mới nhé!".to_string()
                                        } else {
                                            "Not a match — try this new sticker!".to_string()
                                        };
                                        this.open_captcha_modal(action, chat, Some(hint), cx);
                                    } else {
                                        this.captcha_modal = None;
                                        this.error = Some(captcha_generic_message(&locale));
                                    }
                                    cx.notify();
                                });
                                return;
                            }
                            Ok(next_ch) => {
                                let s = next_ch.pow.salt.clone();
                                let d = next_ch.pow.difficulty;
                                let n = cx
                                    .background_executor()
                                    .spawn(async move { solve_captcha_pow(&s, d) })
                                    .await;
                                match captcha_client
                                    .solve_challenge(&next_ch.challenge_id, n, None)
                                    .await
                                {
                                    Ok(solved) => {
                                        cx.update(|cx| {
                                            Self::finish_captcha_modal_and_dispatch(
                                                &entity_clone,
                                                action,
                                                Some(solved.pass_token),
                                                cx,
                                            );
                                        });
                                        return;
                                    }
                                    Err(solve_err) if captcha_should_fail_open(&solve_err) => {
                                        tracing::warn!(
                                            "CAPTCHA retry solve unavailable ({solve_err}); continuing auth without token"
                                        );
                                        cx.update(|cx| {
                                            Self::finish_captcha_modal_and_dispatch(
                                                &entity_clone,
                                                action,
                                                None,
                                                cx,
                                            );
                                        });
                                        return;
                                    }
                                    Err(_) => {}
                                }
                            }
                            Err(next_err) if captcha_should_fail_open(&next_err) => {
                                tracing::warn!(
                                    "CAPTCHA retry challenge unavailable ({next_err}); continuing auth without token"
                                );
                                cx.update(|cx| {
                                    Self::finish_captcha_modal_and_dispatch(
                                        &entity_clone,
                                        action,
                                        None,
                                        cx,
                                    );
                                });
                                return;
                            }
                            Err(_) => {}
                        }
                    }

                    entity_clone.update(cx, |this, cx| {
                        this.captcha_modal = None;
                        this.error = Some(captcha_error_message(&locale, &err));
                        cx.notify();
                    });
                }
            }
        });

        entity.update(cx, |this, _| {
            this._captcha_task = Some(task);
        });
    }

    fn finish_captcha_modal_and_dispatch(
        entity: &Entity<LoginView>,
        action: CaptchaPendingAction,
        captcha_token: Option<String>,
        cx: &mut App,
    ) {
        entity.update(cx, |this, cx| {
            this.captcha_modal = None;
            cx.notify();
        });
        Self::dispatch_captcha_action(entity, action, captcha_token, cx);
    }

    fn dispatch_captcha_action(
        entity: &Entity<LoginView>,
        action: CaptchaPendingAction,
        captcha_token: Option<String>,
        cx: &mut App,
    ) {
        match action {
            CaptchaPendingAction::Otp { kind, target } => {
                Self::dispatch_otp_request(entity, kind, target, captcha_token, cx);
            }
            CaptchaPendingAction::Password { email, password } => {
                Self::dispatch_password_login(entity, email, password, captcha_token, cx);
            }
        }
    }

    fn dispatch_otp_request(
        entity: &Entity<LoginView>,
        kind: OtpKind,
        target: String,
        captcha_token: Option<String>,
        cx: &mut App,
    ) {
        entity.update(cx, |this, cx| {
            if !this.loading {
                this.begin_loading(cx);
            }
        });

        let client = LoginStore::global(cx).read(cx).client();
        let target_clone = target.clone();
        let entity_clone = entity.clone();

        cx.spawn(async move |cx| {
            let result = match kind {
                OtpKind::Email => {
                    client
                        .request_otp_with_captcha(&target_clone, captcha_token.as_deref())
                        .await
                }
                OtpKind::Sms => {
                    client
                        .request_sms_otp_with_captcha(&target_clone, captcha_token.as_deref())
                        .await
                }
            };
            entity_clone.update(cx, |this, cx| {
                this.end_loading(cx);
                match result {
                    Ok(req_id) => {
                        this.otp_req_id = req_id.clone();
                        match kind {
                            OtpKind::Email => this.otp_email = target_clone.clone(),
                            OtpKind::Sms => this.otp_phone = target_clone.clone(),
                        }
                        this.otp_kind = kind;
                        this.otp_step = 1;
                        this.countdown = OTP_COOLDOWN_SECS;
                        this.error = None;
                        this.pending_otp_clear = true;
                        this.auth_state.update(cx, |state, cx| {
                            *state = match kind {
                                OtpKind::Email => AuthState::OtpRequested {
                                    req_id,
                                    email: Some(target_clone),
                                    phone: None,
                                },
                                OtpKind::Sms => AuthState::OtpRequested {
                                    req_id,
                                    email: None,
                                    phone: Some(target_clone),
                                },
                            };
                            cx.notify();
                        });
                        this.start_countdown(cx);
                    }
                    Err(e) => {
                        let locale = this.settings.read(cx).language.clone();
                        this.error = Some(friendly_error(&locale, &e));
                        if is_rate_limited(&e) {
                            this.countdown = OTP_COOLDOWN_SECS;
                            this.start_countdown(cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_captcha_overlay(
        &self,
        locale: &str,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let modal = self.captcha_modal.as_ref()?;
        let is_vi = locale.to_lowercase().starts_with("vi");
        let verifying = modal.verifying;

        let pixel_shadow = |offset: f32, hex: u32| {
            vec![BoxShadow {
                color: Hsla::from(rgb(hex)),
                offset: point(px(offset), px(offset)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: false,
            }]
        };

        let entity_close = cx.entity().clone();
        let mut pills = div().flex().flex_wrap().gap_2().ml(px(36.));
        for (idx, opt) in modal.options.iter().enumerate() {
            let opt_id = opt.id.clone();
            let entity_click = cx.entity().clone();
            pills = pills.child(
                div()
                    .id(SharedString::from(format!("captcha-opt-{idx}")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(52.))
                    .h(px(42.))
                    .bg(rgb(0x1f253a))
                    .border_2()
                    .border_color(rgb(0x455075))
                    .shadow(pixel_shadow(2., 0x070910))
                    .when(!verifying, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(rgb(0x2b3454)).border_color(rgb(0x4fd1ff)))
                            .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                                Self::handle_captcha_option_click(
                                    &entity_click,
                                    opt_id.clone(),
                                    cx,
                                );
                            })
                    })
                    .when(verifying, |el| el.opacity(0.55))
                    .child(img(opt.image.clone()).w(px(28.)).h(px(28.))),
            );
        }

        let status_text = if verifying {
            Some((
                if is_vi {
                    "Đang xác minh...".to_string()
                } else {
                    "Verifying...".to_string()
                },
                rgb(0x9aa7cc),
            ))
        } else {
            modal
                .hint_error
                .as_ref()
                .map(|e| (e.clone(), rgb(0xff5a79)))
        };

        let card = div()
            .flex()
            .flex_col()
            .w(px(352.))
            .p(px(14.))
            .font_family("monospace")
            .bg(rgb(0x141826))
            .border_2()
            .border_color(rgb(0x455075))
            .shadow(pixel_shadow(4., 0x070910))
            .occlude()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .pb_2()
                    .mb_2()
                    .border_b_2()
                    .border_color(rgb(0x2a324d))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(28.))
                                    .bg(rgb(0x5865f2))
                                    .border_2()
                                    .border_color(rgb(0x818cf8))
                                    .shadow(pixel_shadow(2., 0x070910))
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(white())
                                    .child("M"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xedf1ff))
                                    .child(modal.bot_name.to_uppercase()),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .bg(rgb(0x5865f2))
                                    .border_2()
                                    .border_color(rgb(0x818cf8))
                                    .shadow(pixel_shadow(2., 0x070910))
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(white())
                                    .child("BOT"),
                            ),
                    )
                    .child(
                        div()
                            .id("captcha-close")
                            .px(px(7.))
                            .py(px(1.))
                            .bg(rgb(0x1f253a))
                            .border_2()
                            .border_color(rgb(0x455075))
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0x9aa7cc))
                            .cursor_pointer()
                            .hover(|s| {
                                s.text_color(white())
                                    .bg(rgb(0x2b3454))
                                    .border_color(rgb(0xff5a79))
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                                entity_close.update(cx, |this, cx| {
                                    this.captcha_modal = None;
                                    this._captcha_task = None;
                                    cx.notify();
                                });
                            })
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .ml(px(36.))
                    .mb_2()
                    .text_xs()
                    .text_color(rgb(0xa7b4d8))
                    .child(modal.prompt_text.clone()),
            )
            .child({
                if let Some(sp) = modal.spoiler.as_ref() {
                    let stage_w = sp.stage_width as f32;
                    let stage_h = sp.stage_height as f32;
                    let lens_w = sp.lens_width as f32;
                    let lens_h = sp.lens_height as f32;
                    let offset_x = sp.offset_x as f32;
                    let dragged = sp.dragged;
                    let bounds_cell = sp.stage_bounds.clone();
                    let slider = sp.slider.clone();

                    div()
                        .ml(px(36.))
                        .mb_3()
                        .w(px(stage_w + 4.))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .border_2()
                                .border_color(rgb(0x596794))
                                .shadow(pixel_shadow(3., 0x070910))
                                .child(
                                    div()
                                        .id("captcha-spoiler-stage")
                                        .relative()
                                        .w(px(stage_w))
                                        .h(px(stage_h))
                                        .overflow_hidden()
                                        .cursor_col_resize()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                move |this, e: &MouseDownEvent, window, cx| {
                                                    let Some(sp_state) = this
                                                        .captcha_modal
                                                        .as_mut()
                                                        .and_then(|m| m.spoiler.as_mut())
                                                    else {
                                                        return;
                                                    };
                                                    let left: f32 =
                                                        sp_state.stage_bounds.get().left().into();
                                                    let pos_x: f32 = e.position.x.into();
                                                    let local_x = pos_x - left;
                                                    let curr_x = sp_state.offset_x as f32;
                                                    let lw = sp_state.lens_width as f32;
                                                    if local_x >= curr_x && local_x <= curr_x + lw {
                                                        sp_state.drag_grab_offset =
                                                            local_x - curr_x;
                                                    } else {
                                                        sp_state.drag_grab_offset = lw * 0.5;
                                                        let next_x =
                                                            local_x - sp_state.drag_grab_offset;
                                                        this.set_spoiler_offset(next_x, window, cx);
                                                    }
                                                },
                                            ),
                                        )
                                        .on_drag(DragSpoilerLens, |drag, _, _, cx| {
                                            cx.stop_propagation();
                                            cx.new(|_| drag.clone())
                                        })
                                        .on_drag_move(cx.listener(
                                            |this,
                                             e: &DragMoveEvent<DragSpoilerLens>,
                                             window,
                                             cx| {
                                                let Some((left, grab)) = this
                                                    .captcha_modal
                                                    .as_ref()
                                                    .and_then(|m| m.spoiler.as_ref())
                                                    .map(|sp| {
                                                        let l: f32 =
                                                            sp.stage_bounds.get().left().into();
                                                        (l, sp.drag_grab_offset)
                                                    })
                                                else {
                                                    return;
                                                };
                                                let pos_x: f32 = e.event.position.x.into();
                                                this.set_spoiler_offset(
                                                    pos_x - left - grab,
                                                    window,
                                                    cx,
                                                );
                                            },
                                        ))
                                        .child(
                                            img(modal.prompt_image.clone())
                                                .w(px(stage_w))
                                                .h(px(stage_h)),
                                        )
                                        .child(
                                            div()
                                                .absolute()
                                                .top_0()
                                                .left(px(offset_x))
                                                .w(px(lens_w))
                                                .h(px(lens_h))
                                                .child(
                                                    img(sp.lens_image.clone())
                                                        .w(px(lens_w))
                                                        .h(px(lens_h)),
                                                )
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .inset_0()
                                                        .border_2()
                                                        .border_color(rgb(0x4fd1ff)),
                                                )
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .bottom(px(4.))
                                                        .right(px(4.))
                                                        .px(px(4.))
                                                        .py(px(1.))
                                                        .bg(rgb(0x0c0f1b))
                                                        .border_2()
                                                        .border_color(rgb(0x4fd1ff))
                                                        .text_size(px(10.))
                                                        .text_color(white())
                                                        .child("👀"),
                                                ),
                                        )
                                        .when(!dragged, |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .top(px(4.))
                                                    .left(px(4.))
                                                    .px(px(5.))
                                                    .py(px(1.))
                                                    .bg(rgb(0x0c0f1b))
                                                    .border_2()
                                                    .border_color(rgb(0x596794))
                                                    .text_color(rgb(0x4fd1ff))
                                                    .text_size(px(9.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .child("SPOILER"),
                                            )
                                        })
                                        .child(
                                            canvas(
                                                move |bounds, _, _| bounds_cell.set(bounds),
                                                |_, _, _, _| {},
                                            )
                                            .absolute()
                                            .size_full(),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0x9aa7cc))
                                        .child("◀"),
                                )
                                .child(div().flex_1().child(
                                    Slider::new(&slider).horizontal().percentage_positioning(),
                                ))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0x9aa7cc))
                                        .child("▶"),
                                ),
                        )
                } else {
                    div()
                        .ml(px(36.))
                        .mb_3()
                        .w(px(244.))
                        .border_2()
                        .border_color(rgb(0x596794))
                        .shadow(pixel_shadow(3., 0x070910))
                        .child(img(modal.prompt_image.clone()).w(px(240.)).h(px(104.)))
                }
            })
            .child(pills)
            .when_some(status_text, |el, (msg, col)| {
                el.child(
                    div()
                        .ml(px(36.))
                        .mt_2()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(col)
                        .child(msg),
                )
            });

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000099))
                .occlude()
                .child(card)
                .into_any_element(),
        )
    }

    fn phone_form_values(&self, cx: &App) -> String {
        self.phone_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn handle_confirm_otp(entity: &Entity<LoginView>, otp_code: String, cx: &mut App) {
        if entity.read(cx).loading {
            return;
        }

        let req_id = entity.read(cx).otp_req_id.clone();
        let otp_kind = entity.read(cx).otp_kind;

        entity.update(cx, |this, cx| {
            this.begin_loading(cx);
        });

        let client = LoginStore::global(cx).read(cx).client();
        let auth_state = entity.read(cx).auth_state.clone();
        let entity_clone = entity.clone();

        cx.spawn(async move |cx| {
            let result = match otp_kind {
                OtpKind::Sms => client.confirm_otp_sms(&req_id, &otp_code).await,
                OtpKind::Email => client.confirm_otp(&req_id, &otp_code).await,
            };
            entity_clone.update(cx, |this, cx| {
                this.end_loading(cx);
                match result {
                    Ok(session) => {
                        Self::on_auth_success(session, &auth_state, cx);
                    }
                    Err(e) => {
                        let locale = this.settings.read(cx).language.clone();
                        this.error = Some(confirm_otp_error(&locale, &e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn handle_sign_in(entity: &Entity<LoginView>, cx: &mut App) {
        let (email, password) = {
            let this = entity.read(cx);
            (
                this.email_input
                    .as_ref()
                    .map(|input| input.read(cx).value().to_string())
                    .unwrap_or_default(),
                this.password_input
                    .as_ref()
                    .map(|input| input.read(cx).value().to_string())
                    .unwrap_or_default(),
            )
        };

        let validation_key = email_error_key(&email).or({
            if password.is_empty() {
                Some("common.enterPassword")
            } else {
                None
            }
        });
        if let Some(err_key) = validation_key {
            entity.update(cx, |this, cx| {
                let locale = this.settings.read(cx).language.clone();
                this.error = Some(mezon_i18n::t(&locale, err_key).to_string());
                cx.notify();
            });
            return;
        }

        if entity.read(cx).loading || entity.read(cx).captcha_modal.is_some() {
            return;
        }

        Self::start_auth_with_captcha(
            entity,
            CaptchaPendingAction::Password {
                email: email.trim().to_string(),
                password,
            },
            cx,
        );
    }

    fn dispatch_password_login(
        entity: &Entity<LoginView>,
        email: String,
        password: String,
        captcha_token: Option<String>,
        cx: &mut App,
    ) {
        entity.update(cx, |this, cx| {
            if !this.loading {
                this.begin_loading(cx);
            }
        });

        let client = LoginStore::global(cx).read(cx).client();
        let auth_state = entity.read(cx).auth_state.clone();
        let entity_clone = entity.clone();

        cx.spawn(async move |cx| {
            let result = client
                .authenticate_email_with_captcha(&email, &password, captcha_token.as_deref())
                .await;
            entity_clone.update(cx, |this, cx| {
                this.end_loading(cx);
                match result {
                    Ok(session) => {
                        Self::on_auth_success(session, &auth_state, cx);
                    }
                    Err(e) => {
                        let locale = this.settings.read(cx).language.clone();
                        this.error = Some(friendly_error(&locale, &e));
                        this.signin_failed = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn on_auth_success(session: Session, auth_state: &Entity<AuthState>, cx: &mut App) {
        tracing::info!("Authentication successful");
        tracing::debug!("  User ID: {}", session.user_id);
        tracing::debug!("  Username: {}", session.username);

        let session_for_keychain = session.clone();
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = LoginStore::persist_session(&session_for_keychain) {
                    tracing::warn!("Failed to save session to keychain: {e}");
                }
            })
            .detach();

        if session.username_pending {
            auth_state.update(cx, |state, cx| {
                *state = AuthState::UsernameRequired(session);
                cx.notify();
            });
            return;
        }

        auth_state.update(cx, |state, cx| {
            *state = AuthState::Connecting(session.clone());
            tracing::debug!("User authenticated, connecting transport.");
            cx.notify();
        });

        if !session.id_token.is_empty() {
            WalletStore::global(cx).update(cx, |wallet, cx| {
                wallet.fetch_zk_proofs_after_login(&session, cx);
            });
        }
    }

    fn start_countdown(&mut self, cx: &mut Context<Self>) {
        self._countdown_task = Some(cx.spawn(async move |this, cx| {
            let exec = cx.background_executor().clone();
            loop {
                exec.timer(Duration::from_secs(1)).await;
                let should_stop = this
                    .update(cx, |this, cx| {
                        if this.countdown > 0 {
                            this.countdown -= 1;
                            cx.notify();
                        }
                        this.countdown == 0
                    })
                    .unwrap_or(true);
                if should_stop {
                    break;
                }
            }
        }));
    }

    fn reload_qr(entity: &Entity<LoginView>, cx: &mut App) {
        entity.update(cx, |this, cx| {
            this.qr_login_id = None;
            this.qr_image = None;
            this.qr_image_blurred = None;
            this.qr_expired = false;
            let auth_state = this.auth_state.clone();
            this._qr_poll_task = Some(Self::start_qr_flow(auth_state, cx));
            cx.notify();
        });
    }

    fn form_fields(&self, cx: &App) -> Vec<FocusHandle> {
        let text_field = |input: &Option<Entity<InputState>>| {
            input
                .as_ref()
                .map(|input| input.focus_handle(cx))
                .into_iter()
        };

        match self.method {
            LoginMethod::Password => text_field(&self.email_input)
                .chain(text_field(&self.password_input))
                .collect(),
            LoginMethod::Otp if self.otp_step == 0 => text_field(&self.email_input).collect(),
            LoginMethod::Otp => self
                .otp_input
                .as_ref()
                .map(|otp| otp.read(cx).field_handles(cx))
                .unwrap_or_default(),
            LoginMethod::Sms if self.otp_step == 0 => text_field(&self.phone_input).collect(),
            LoginMethod::Sms => self
                .otp_input
                .as_ref()
                .map(|otp| otp.read(cx).field_handles(cx))
                .unwrap_or_default(),
        }
    }

    fn render_alternative_links(&self, locale: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let hint_key = match self.method {
            LoginMethod::Sms => "common.login.cannotAccessYourPhone",
            LoginMethod::Otp => "common.login.cannotAccessYourEmail",
            LoginMethod::Password => "common.login.passwordNotSet",
        };
        let links: &[(&str, LoginMethod)] = match self.method {
            LoginMethod::Sms => &[
                ("common.login.loginWithEmailOTP", LoginMethod::Otp),
                ("common.login.loginWithPassword", LoginMethod::Password),
            ],
            LoginMethod::Otp => &[
                ("common.login.loginWithSMS", LoginMethod::Sms),
                ("common.login.loginWithPassword", LoginMethod::Password),
            ],
            LoginMethod::Password => &[
                ("common.login.loginWithEmailOTP", LoginMethod::Otp),
                ("common.login.loginWithSMS", LoginMethod::Sms),
            ],
        };
        let mut col = div().mt_4().flex().flex_col().items_center().gap_1().child(
            div()
                .text_sm()
                .text_color(white())
                .child(mezon_i18n::t(locale, hint_key)),
        );
        for (label_key, target) in links {
            let entity = cx.entity().clone();
            let method = *target;
            col = col.child(
                div()
                    .text_sm()
                    .text_color(rgb(0x3b82f6))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                        entity.update(cx, |this, cx| this.switch_login_method(method, cx));
                    })
                    .child(mezon_i18n::t(locale, label_key)),
            );
        }
        col.into_any_element()
    }

    fn render_sms_form(&self, locale: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let show_loading = self.show_loading;
        let mut col = div().flex().flex_col();

        if self.otp_step == 0 {
            let country_items: Vec<SharedString> = LOGIN_COUNTRIES
                .iter()
                .map(|(_, dial)| SharedString::from(format!("({dial})")))
                .collect();
            let country_images: Vec<Option<SharedString>> = LOGIN_COUNTRIES
                .iter()
                .map(|(flag, _)| Some(SharedString::from(*flag)))
                .collect();
            if let Some(input) = &self.phone_input {
                col = col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(required_label(mezon_i18n::t(locale, "common.login.phone")))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .items_start()
                                .child(
                                    div().w(px(150.)).child(
                                        Dropdown::new("login-phone-country")
                                            .items(country_items)
                                            .images(country_images)
                                            .selected(Some(0))
                                            .open(self.country_open)
                                            .interactive(LOGIN_COUNTRIES.len() > 1)
                                            .trigger_style(DropdownTriggerStyle::InputPrimary)
                                            .on_toggle({
                                                let entity = cx.entity().clone();
                                                move |_, cx| {
                                                    entity.update(cx, |this, cx| {
                                                        this.country_open = !this.country_open;
                                                        cx.notify();
                                                    })
                                                }
                                            })
                                            .on_select({
                                                let entity = cx.entity().clone();
                                                move |_, _, cx| {
                                                    entity.update(cx, |this, cx| {
                                                        this.country_open = false;
                                                        cx.notify();
                                                    })
                                                }
                                            }),
                                    ),
                                )
                                .child(div().flex_1().child(Input::new(input))),
                        ),
                );
            }
            let raw = self.phone_form_values(cx);
            let countdown = self.countdown;
            let phone_ok = build_login_phone(&raw).is_some();
            let send_disabled = show_loading || !phone_ok || countdown > 0;
            let send_label = if countdown > 0 {
                format!(
                    "{} ({})",
                    mezon_i18n::t(locale, "common.login.send"),
                    countdown
                )
            } else {
                mezon_i18n::t(locale, "common.login.send").to_string()
            };
            let entity = cx.entity().clone();
            col = col.child(div().mt_3().child(login_button(
                "sms-otp-send",
                send_label,
                show_loading,
                send_disabled,
                move |window, cx| Self::handle_send_sms_otp(&entity, window, cx),
            )));
            col = col.child(error_slot(self.error.as_deref()));
            col = col.child(self.render_alternative_links(locale, cx));
        } else {
            let masked = mask_phone(&self.otp_phone);
            let message = mezon_i18n::t(locale, "accountSetting.setPhoneModal.otpSentMessage")
                .replace("{{phone}}", &masked);
            col = col.child(
                div()
                    .text_sm()
                    .text_center()
                    .mb_4()
                    .text_color(rgb(0xd1d5db))
                    .child(message),
            );
            if let Some(input) = &self.otp_input {
                col = col.child(input.clone());
            }
            let label = if self.countdown > 0 {
                format!(
                    "{} ({})",
                    mezon_i18n::t(locale, "common.login.resendOtp"),
                    self.countdown
                )
            } else {
                mezon_i18n::t(locale, "common.login.resendOtp").to_string()
            };
            let entity = cx.entity().clone();
            col = col.child(div().mt_3().child(login_button(
                "sms-otp-resend",
                label,
                show_loading,
                show_loading || self.countdown > 0,
                move |window, cx| Self::handle_send_sms_otp(&entity, window, cx),
            )));
            if self.countdown == 0 {
                let entity_back = cx.entity().clone();
                col = col.child(
                    div()
                        .mt_2()
                        .flex()
                        .justify_center()
                        .text_sm()
                        .text_color(rgb(0x3b82f6))
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.8))
                        .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                            entity_back.update(cx, |this, cx| {
                                this.reset_flow_state();
                                cx.notify();
                            });
                        })
                        .child(mezon_i18n::t(
                            locale,
                            "accountSetting.setPhoneModal.backToPhoneInput",
                        )),
                );
            }
            col = col.child(error_slot(self.error.as_deref()));
        }

        div()
            .flex()
            .flex_col()
            .min_h(px(FORM_MIN_HEIGHT))
            .justify_center()
            .child(col)
            .into_any_element()
    }

    fn render_otp_form(&self, locale: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let show_loading = self.show_loading;
        let mut col = div().flex().flex_col();

        if self.otp_step == 0 {
            if let Some(input) = &self.email_input {
                col = col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(required_label(mezon_i18n::t(locale, "common.login.email")))
                        .child(Input::new(input)),
                );
            }
            let email = self
                .email_input
                .as_ref()
                .map(|input| input.read(cx).value().to_string())
                .unwrap_or_default();
            let countdown = self.countdown;
            let send_disabled = show_loading || !is_valid_email(&email) || countdown > 0;
            let send_label = if countdown > 0 {
                format!(
                    "{} ({})",
                    mezon_i18n::t(locale, "common.login.send"),
                    countdown
                )
            } else {
                mezon_i18n::t(locale, "common.login.send").to_string()
            };
            let entity = cx.entity().clone();
            col = col.child(div().mt_3().child(login_button(
                "otp-send",
                send_label,
                show_loading,
                send_disabled,
                move |window, cx| Self::handle_send_otp(&entity, window, cx),
            )));
        } else {
            let masked = mask_email(&self.otp_email);
            let message =
                mezon_i18n::t(locale, "common.login.otpSentMessage").replace("{{email}}", &masked);
            col = col.child(
                div()
                    .text_sm()
                    .text_center()
                    .mb_4()
                    .text_color(rgb(0xd1d5db))
                    .child(message),
            );
            if let Some(input) = &self.otp_input {
                col = col.child(input.clone());
            }
            let label = if self.countdown > 0 {
                format!(
                    "{} ({})",
                    mezon_i18n::t(locale, "common.login.resendOtp"),
                    self.countdown
                )
            } else {
                mezon_i18n::t(locale, "common.login.resendOtp").to_string()
            };
            let entity = cx.entity().clone();
            col = col.child(div().mt_3().child(login_button(
                "otp-resend",
                label,
                show_loading,
                show_loading || self.countdown > 0,
                move |window, cx| Self::handle_send_otp(&entity, window, cx),
            )));
            if self.countdown == 0 {
                let entity_back = cx.entity().clone();
                col = col.child(
                    div()
                        .mt_2()
                        .flex()
                        .justify_center()
                        .text_sm()
                        .text_color(rgb(0x3b82f6))
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.8))
                        .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                            entity_back.update(cx, |this, cx| {
                                this.reset_flow_state();
                                cx.notify();
                            });
                        })
                        .child(mezon_i18n::t(locale, "common.login.backToEmailInput")),
                );
            }
        }

        col = col.child(error_slot(self.error.as_deref()));
        col = col.child(self.render_alternative_links(locale, cx));

        div()
            .flex()
            .flex_col()
            .min_h(px(FORM_MIN_HEIGHT))
            .justify_center()
            .child(col)
            .into_any_element()
    }

    fn open_forgot_password(cx: &App) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let state = format!("{:016x}", nanos as u64);
        let Some(url) = AppConfig::try_global(cx).map(|cfg| cfg.forgot_password_url(&state)) else {
            tracing::warn!("Forgot password skipped: app config unavailable");
            return;
        };
        let Some(platform) = PlatformStore::try_global(cx) else {
            tracing::warn!("Forgot password skipped: platform store unavailable");
            return;
        };
        if let Err(e) = platform.read(cx).open_url_external(&url) {
            tracing::warn!("Failed to open forgot password link: {e}");
        }
    }

    fn render_password_form(&self, locale: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let show_loading = self.show_loading;
        let mut col = div().flex().flex_col();
        if let Some(input) = &self.email_input {
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(required_label(mezon_i18n::t(locale, "common.login.email")))
                    .child(Input::new(input)),
            );
        }
        if let Some(input) = &self.password_input {
            col = col.child(
                div()
                    .mt_4()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(required_label(mezon_i18n::t(
                        locale,
                        "common.login.password",
                    )))
                    .child(Input::new(input).mask_toggle()),
            );
        }
        col = col.child(
            div().mt_2().flex().justify_end().child(
                div()
                    .id("login-forgot-password")
                    .text_sm()
                    .text_color(rgb(0x3b82f6))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .on_mouse_down(MouseButton::Left, |_, _window, cx| {
                        Self::open_forgot_password(cx);
                    })
                    .child(mezon_i18n::t(locale, "login.forgotPassword")),
            ),
        );
        col = col.child(error_slot(self.error.as_deref()));
        let email = self
            .email_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        let password = self
            .password_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        let signin_disabled =
            show_loading || self.signin_failed || !is_valid_email(&email) || password.is_empty();
        let entity = cx.entity().clone();
        div()
            .flex()
            .flex_col()
            .min_h(px(FORM_MIN_HEIGHT))
            .justify_between()
            .child(col)
            .child(login_button(
                "password-signin",
                mezon_i18n::t(locale, "common.login.logIn").to_string(),
                show_loading,
                signin_disabled,
                move |_window, cx| Self::handle_sign_in(&entity, cx),
            ))
            .child(self.render_alternative_links(locale, cx))
            .into_any_element()
    }

    fn render_qr_panel(&self, locale: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let expired = self.qr_expired;

        let mut qr_box = div()
            .relative()
            .size(px(192.))
            .p(px(12.))
            .rounded(px(8.))
            .bg(white())
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden();

        let shown = if expired {
            self.qr_image_blurred.as_ref().or(self.qr_image.as_ref())
        } else {
            self.qr_image.as_ref()
        };
        if let Some(image) = shown {
            let mut qr_img = img(image.clone()).size(px(QR_DISPLAY_PX));
            if expired {
                qr_img = qr_img.opacity(QR_EXPIRED_OPACITY);
            }
            qr_box = qr_box.child(qr_img);
        } else if !expired {
            qr_box = qr_box.child(Spinner::new());
        }

        if expired {
            let entity = cx.entity().clone();
            qr_box = qr_box.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                        Self::reload_qr(&entity, cx);
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(44.))
                            .rounded_full()
                            .bg(white())
                            .shadow_md()
                            .child(
                                Icon::new(IconName::Refresh)
                                    .size(px(24.))
                                    .text_color(rgb(0x155eef)),
                            ),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .w(px(224.))
            .h(px(320.))
            .p_4()
            .rounded(px(8.))
            .shadow_md()
            .bg(white())
            .child(qr_box)
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x6b7280))
                    .child(mezon_i18n::t(locale, "common.login.qr.signIn")),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x9ca3af))
                    .child(mezon_i18n::t(locale, "common.login.qr.useMobile")),
            )
            .into_any_element()
    }
}

impl Render for LoginView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_fields(window, cx);
        if self.pending_reset {
            self.pending_reset = false;
            if let Some(input) = self.email_input.clone() {
                input.update(cx, |i, cx| i.set_value("", window, cx));
            }
            if let Some(input) = self.password_input.clone() {
                input.update(cx, |i, cx| i.set_value("", window, cx));
            }
            if let Some(input) = self.phone_input.clone() {
                input.update(cx, |i, cx| i.set_value("", window, cx));
            }
            if let Some(otp) = self.otp_input.clone() {
                otp.update(cx, |o, cx| o.clear(window, cx));
            }
        }
        if self.pending_otp_clear {
            self.pending_otp_clear = false;
            if let Some(otp) = self.otp_input.clone() {
                otp.update(cx, |o, cx| o.clear(window, cx));
            }
        }
        let locale = self.settings.read(cx).language.clone();

        let blue = rgb(0x3b82f6);
        let gray400 = rgb(0x9ca3af);

        let on_otp_step1 = self.method != LoginMethod::Password && self.otp_step == 1;

        let mut left_col = div().flex().flex_col().flex_1().min_w_0();

        left_col = left_col.child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .mb_2()
                .child(
                    div()
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .mb_1()
                        .text_color(white())
                        .child(mezon_i18n::t(&locale, "common.login.welcomeBack")),
                )
                .child(
                    div()
                        .text_color(gray400)
                        .child(mezon_i18n::t(&locale, "common.login.gladToMeetAgain")),
                ),
        );

        left_col = match self.method {
            LoginMethod::Sms => left_col.child(self.render_sms_form(&locale, cx)),
            LoginMethod::Otp => left_col.child(self.render_otp_form(&locale, cx)),
            LoginMethod::Password => left_col.child(self.render_password_form(&locale, cx)),
        }
        .focus_cycle(self.form_fields(cx));

        if !on_otp_step1 {
            let checked = self.is_remember;
            let entity_remember = cx.entity().clone();
            let checkbox = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                    entity_remember.update(cx, |this, cx| {
                        this.is_remember = !this.is_remember;
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .size(px(16.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if checked { blue } else { rgb(0x6b7280) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(checked, |el| el.bg(blue))
                        .when(checked, |el| {
                            el.child(Icon::new(IconName::Check).size(px(16.)).text_color(white()))
                        }),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(gray400)
                        .child(mezon_i18n::t(&locale, "common.login.keepSignedIn")),
                );
            left_col = left_col.child(
                div()
                    .mt_4()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(checkbox),
            );
        }

        let card = div()
            .flex()
            .flex_row()
            .gap_8()
            .items_center()
            .w(px(800.))
            .max_w_full()
            .p(px(56.))
            .rounded(px(16.))
            .shadow_lg()
            .bg(rgb(0x0b0b0b))
            .text_color(white())
            .occlude()
            .child(left_col)
            .child(self.render_qr_panel(&locale, cx));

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
            .when_some(self.render_captcha_overlay(&locale, cx), |el, overlay| {
                el.child(overlay)
            })
    }
}

fn decode_data_uri_render_image(data_uri: &str) -> Option<Arc<RenderImage>> {
    let b64 = data_uri
        .split_once("base64,")
        .map(|(_, rest)| rest)
        .unwrap_or(data_uri)
        .trim();
    let png_bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let mut rgba = image::load_from_memory(&png_bytes).ok()?.into_rgba8();
    // GPUI RenderImage expects BGRA pixel order.
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

fn decode_chat_captcha(ch: CaptchaChallengeResponse) -> Option<DecodedChatCaptcha> {
    let chat = ch.chat?;
    let prompt_image = decode_data_uri_render_image(&chat.prompt_image)?;
    let spoiler = match chat.spoiler {
        Some(sp) => {
            let lens_image = decode_data_uri_render_image(&sp.lens_image)?;
            Some(DecodedSpoilerLens {
                lens_image,
                stage_width: sp.stage_width.max(1),
                stage_height: sp.stage_height.max(1),
                lens_width: sp.lens_width.max(1),
                lens_height: sp.lens_height.max(1),
                initial_offset_x: sp.initial_offset_x,
            })
        }
        None => None,
    };
    let mut options = Vec::with_capacity(chat.options.len());
    for opt in chat.options {
        let image = decode_data_uri_render_image(&opt.image)?;
        options.push(CaptchaOptionItem { id: opt.id, image });
    }
    Some(DecodedChatCaptcha {
        challenge_id: ch.challenge_id,
        pow_salt: ch.pow.salt,
        pow_difficulty: ch.pow.difficulty,
        bot_name: chat.bot_name,
        prompt_text: chat.prompt_text,
        prompt_image,
        spoiler,
        options,
    })
}

fn captcha_generic_message(locale: &str) -> String {
    if locale.to_lowercase().starts_with("vi") {
        "Xác minh bảo mật thất bại. Vui lòng thử lại.".to_string()
    } else {
        "Security verification failed. Please try again.".to_string()
    }
}

fn captcha_should_fail_open(err: &anyhow::Error) -> bool {
    err.downcast_ref::<CaptchaApiError>()
        .is_some_and(CaptchaApiError::is_unavailable)
}

fn captcha_error_message(locale: &str, err: &anyhow::Error) -> String {
    if let Some(CaptchaApiError::Api { status: 429, .. }) = err.downcast_ref::<CaptchaApiError>() {
        return if locale.to_lowercase().starts_with("vi") {
            "Bạn thử quá nhiều lần. Vui lòng chờ một lát rồi thử lại.".to_string()
        } else {
            "Too many verification attempts. Please wait a moment and try again.".to_string()
        };
    }
    captcha_generic_message(locale)
}

pub(super) fn login_background() -> gpui::AnyElement {
    window_controls::window_drag_handle(
        div()
            .absolute()
            .inset_0()
            .bg(linear_gradient(
                135.,
                linear_color_stop(rgb(0x3b82f6), 0.),
                linear_color_stop(rgb(0xa855f7), 0.5),
            ))
            .child(div().absolute().inset_0().bg(linear_gradient(
                135.,
                linear_color_stop(rgba(0xf9a8d400), 0.5),
                linear_color_stop(rgb(0xf9a8d4), 1.),
            ))),
    )
    .into_any_element()
}

fn build_qr_images(data: &str) -> Option<(Arc<RenderImage>, Arc<RenderImage>)> {
    let code = qrcode::QrCode::new(data.as_bytes()).ok()?;
    let width = code.width();
    if width == 0 {
        return None;
    }
    let colors = code.to_colors();
    let scale = (336 / width).max(2);
    let dim = (width * scale) as u32;
    let mut buf = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_pixel(
        dim,
        dim,
        image::Rgba([255, 255, 255, 255]),
    );
    for (i, color) in colors.iter().enumerate() {
        if *color != qrcode::Color::Dark {
            continue;
        }
        let ox = ((i % width) * scale) as u32;
        let oy = ((i / width) * scale) as u32;
        for dy in 0..scale as u32 {
            for dx in 0..scale as u32 {
                buf.put_pixel(ox + dx, oy + dy, image::Rgba([0, 0, 0, 255]));
            }
        }
    }
    let blur_dim = qr_blur_bitmap_dim(dim);
    let downscaled = image::imageops::resize(
        &buf,
        blur_dim,
        blur_dim,
        image::imageops::FilterType::Triangle,
    );
    let blurred = image::imageops::blur(&downscaled, qr_expired_blur_sigma(blur_dim));
    Some((
        Arc::new(RenderImage::new(vec![image::Frame::new(buf)])),
        Arc::new(RenderImage::new(vec![image::Frame::new(blurred)])),
    ))
}

fn qr_blur_bitmap_dim(bitmap_dim: u32) -> u32 {
    (bitmap_dim / QR_EXPIRED_BLUR_DOWNSCALE).max(QR_EXPIRED_BLUR_MIN_DIM)
}

fn qr_expired_blur_sigma(bitmap_dim: u32) -> f32 {
    QR_EXPIRED_BLUR_PX * bitmap_dim as f32 / QR_DISPLAY_PX
}

const QR_DISPLAY_PX: f32 = 168.;
const QR_EXPIRED_BLUR_PX: f32 = 12.;
const QR_EXPIRED_BLUR_DOWNSCALE: u32 = 4;
const QR_EXPIRED_BLUR_MIN_DIM: u32 = 48;
const QR_EXPIRED_OPACITY: f32 = 0.5;
const MAX_ERROR_LEN: usize = 120;
const ERROR_SLOT_HEIGHT: f32 = 32.;
const FORM_MIN_HEIGHT: f32 = 256.;
const OTP_COOLDOWN_SECS: u32 = 60;
const LOADING_SHOW_DELAY_MS: u64 = 200;
const LOADING_TIMEOUT_SECS: u64 = 30;

fn is_rate_limited(err: &anyhow::Error) -> bool {
    let chain: String = err
        .chain()
        .map(|cause| cause.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    chain.contains("HTTP 429") || chain.to_lowercase().contains("too frequently")
}

pub(super) fn error_slot(error: Option<&str>) -> gpui::AnyElement {
    let mut slot = div()
        .w_full()
        .min_w_0()
        .h(px(ERROR_SLOT_HEIGHT))
        .overflow_hidden();
    if let Some(err) = error {
        slot = slot.child(
            div()
                .w_full()
                .text_xs()
                .text_color(rgb(0xef4444))
                .child(err.to_string()),
        );
    }
    slot.into_any_element()
}

fn is_valid_email(email: &str) -> bool {
    let email = email.trim();
    if email.is_empty() || email.chars().any(char::is_whitespace) {
        return false;
    }
    let mut parts = email.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty()
        && matches!(
            domain.rsplit_once('.'),
            Some((host, tld)) if !host.is_empty() && !tld.is_empty()
        )
}

fn email_error_key(email: &str) -> Option<&'static str> {
    if email.trim().is_empty() {
        Some("common.login.enterEmailToLogin")
    } else if !is_valid_email(email) {
        Some("common.login.invalidEmail")
    } else {
        None
    }
}

fn confirm_otp_error(locale: &str, err: &anyhow::Error) -> String {
    let chain: String = err
        .chain()
        .map(|cause| cause.to_string())
        .collect::<Vec<_>>()
        .join(" :: ");
    if chain.contains("Network error") {
        return mezon_i18n::t(locale, "common.errorBoundary.offlineMessage").to_string();
    }
    mezon_i18n::t(locale, "common.login.invalidOtp").to_string()
}

fn friendly_error(locale: &str, err: &anyhow::Error) -> String {
    let chain: String = err
        .chain()
        .map(|cause| cause.to_string())
        .collect::<Vec<_>>()
        .join(" :: ");
    if chain.contains("Network error") {
        return mezon_i18n::t(locale, "common.errorBoundary.offlineMessage").to_string();
    }
    match extract_backend_message(&chain) {
        Some(message) => clamp_text(&message),
        None => mezon_i18n::t(locale, "common.login.genericError").to_string(),
    }
}

fn extract_backend_message(raw: &str) -> Option<String> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end < start {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&raw[start..=end]).ok()?;
    let message = value
        .get("message")
        .and_then(|v| v.as_str())
        .or_else(|| value.pointer("/data/message").and_then(|v| v.as_str()))
        .or_else(|| value.pointer("/error/message").and_then(|v| v.as_str()))
        .or_else(|| {
            value
                .pointer("/response/data/message")
                .and_then(|v| v.as_str())
        })?;
    let message = message.trim();
    if message.is_empty() {
        return None;
    }
    Some(message.to_string())
}

fn clamp_text(text: &str) -> String {
    if text.chars().count() <= MAX_ERROR_LEN {
        return text.to_string();
    }
    let truncated: String = text.chars().take(MAX_ERROR_LEN).collect();
    format!("{}…", truncated.trim_end())
}

fn mask_email(email: &str) -> String {
    match email.split_once('@') {
        Some((local, domain)) => {
            let head: String = local.chars().take(3).collect();
            let masked = "*".repeat(local.chars().count().saturating_sub(3));
            format!("{head}{masked}@{domain}")
        }
        None => email.to_string(),
    }
}

pub(super) fn login_button(
    id: &'static str,
    label: String,
    loading: bool,
    disabled: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let inactive = disabled || loading;
    let mut btn = div()
        .id(id)
        .w_full()
        .h(px(40.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(rgb(0x5265ec))
        .text_color(white())
        .text_sm()
        .font_weight(FontWeight::MEDIUM);
    if inactive {
        btn = btn.opacity(0.5);
    } else {
        btn = btn
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0x4752c4)))
            .on_click(move |_, window, cx| on_click(window, cx));
    }
    if loading {
        btn.child(typing_dots(white())).into_any_element()
    } else {
        btn.child(label).into_any_element()
    }
}

fn typing_dots(color: impl Into<Hsla>) -> gpui::AnyElement {
    let color = color.into();
    let dot = move |i: usize, offset: f32| {
        div().size(px(7.)).rounded_full().bg(color).with_animation(
            ("login-typing-dot", i),
            Animation::new(Duration::from_secs_f64(0.9)).repeat(),
            move |el, delta| {
                let p = (delta + offset) % 1.0;
                let o = 0.3 + 0.7 * (1.0 - (2.0 * p - 1.0).abs());
                el.opacity(o)
            },
        )
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1()
        .child(dot(0, 0.0))
        .child(dot(1, 0.2))
        .child(dot(2, 0.4))
        .into_any_element()
}

fn required_label(label: &str) -> gpui::AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(0xd1d5db))
        .child(label.to_string())
        .child(div().text_color(rgb(0xef4444)).child(" *"))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_qr_blur_is_scaled_from_display_px_to_bitmap_px() {
        assert_eq!(qr_expired_blur_sigma(QR_DISPLAY_PX as u32), 12.);
        assert_eq!(qr_expired_blur_sigma(336), 24.);
    }

    #[test]
    fn build_qr_images_blurs_a_downscaled_copy_not_the_full_bitmap() {
        let (sharp, blurred) = build_qr_images("mezon-login-id").expect("qr images");
        let sharp_len = sharp.as_ref().as_bytes(0).expect("sharp frame").len();
        let blurred_len = blurred.as_ref().as_bytes(0).expect("blurred frame").len();

        assert!(blurred_len > 0);
        assert!(
            blurred_len < sharp_len,
            "the expired QR is upscaled from a small blur, so it must not carry the full bitmap"
        );
    }

    #[test]
    fn qr_blur_downscale_keeps_a_usable_bitmap_and_a_small_kernel() {
        assert_eq!(qr_blur_bitmap_dim(320), 80);
        assert_eq!(
            qr_blur_bitmap_dim(96),
            QR_EXPIRED_BLUR_MIN_DIM,
            "a tiny QR must not be downscaled past the floor"
        );
        assert!(
            qr_expired_blur_sigma(qr_blur_bitmap_dim(320)) < 6.0,
            "blur cost is driven by the kernel, which grows with sigma"
        );
    }

    #[test]
    fn extracts_message_from_http_error() {
        let e = anyhow::anyhow!(
            "HTTP 429 on POST https://api.example.com/v2/account/authenticate/emailotp: {{\"code\":3,\"message\":\"Email OTP requested too frequently, please try again later\"}}"
        );
        assert_eq!(
            friendly_error("en", &e),
            "Email OTP requested too frequently, please try again later"
        );
    }

    #[test]
    fn confirm_otp_maps_backend_error_to_invalid_otp() {
        let e = anyhow::anyhow!(
            "HTTP 500 on POST https://api.example.com/v2/account/authenticate/confirmotp: {{\"code\":13,\"message\":\"Internal Error\"}}"
        );
        assert_eq!(
            confirm_otp_error("en", &e),
            mezon_i18n::t("en", "common.login.invalidOtp")
        );
    }

    #[test]
    fn confirm_otp_network_error_shows_offline_message() {
        let e = anyhow::anyhow!("error sending request")
            .context("Network error on POST https://api.example.com/x");
        assert_eq!(
            confirm_otp_error("en", &e),
            mezon_i18n::t("en", "common.errorBoundary.offlineMessage")
        );
    }

    #[test]
    fn network_error_shows_offline_message() {
        let e = anyhow::anyhow!("error sending request")
            .context("Network error on POST https://api.example.com/x");
        assert_eq!(
            friendly_error("en", &e),
            mezon_i18n::t("en", "common.errorBoundary.offlineMessage")
        );
    }

    #[test]
    fn missing_message_uses_generic_fallback() {
        let e = anyhow::anyhow!("HTTP 500 on POST https://x: {{\"code\":13}}");
        assert_eq!(
            friendly_error("en", &e),
            mezon_i18n::t("en", "common.login.genericError")
        );
    }

    #[test]
    fn non_json_error_uses_generic_fallback() {
        let e = anyhow::anyhow!("totally unexpected failure");
        assert_eq!(
            friendly_error("en", &e),
            mezon_i18n::t("en", "common.login.genericError")
        );
    }

    #[test]
    fn extract_prefers_message_field() {
        assert_eq!(
            extract_backend_message("noise {\"message\":\"hi there\"} trailing").as_deref(),
            Some("hi there")
        );
    }

    #[test]
    fn clamp_truncates_long_text() {
        let long = "a".repeat(500);
        let out = clamp_text(&long);
        assert!(out.chars().count() <= MAX_ERROR_LEN + 1);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn mask_email_hides_local_part() {
        assert_eq!(mask_email("abcdef@mezon.ai"), "abc***@mezon.ai");
    }

    #[test]
    fn valid_emails_pass() {
        for e in ["a@b.co", "user.name@mezon.ai", " user@host.com "] {
            assert!(is_valid_email(e), "{e} should be valid");
        }
    }

    #[test]
    fn invalid_emails_fail() {
        for e in [
            "",
            "user",
            "user@",
            "@host.com",
            "user@host",
            "user @host.com",
            "a@b@c.com",
            "user@.com",
            "user@host.",
        ] {
            assert!(!is_valid_email(e), "{e} should be invalid");
        }
    }

    #[test]
    fn email_error_key_maps_cases() {
        assert_eq!(
            email_error_key("  "),
            Some("common.login.enterEmailToLogin")
        );
        assert_eq!(email_error_key("nope"), Some("common.login.invalidEmail"));
        assert_eq!(email_error_key("ok@mezon.ai"), None);
    }

    #[test]
    fn detects_rate_limit() {
        let e = anyhow::anyhow!(
            "HTTP 429 on POST https://x: {{\"message\":\"Email OTP requested too frequently, please try again later\"}}"
        );
        assert!(is_rate_limited(&e));
    }

    #[test]
    fn non_rate_limit_not_detected() {
        let bad = anyhow::anyhow!("HTTP 400 on POST https://x: {{\"message\":\"bad request\"}}");
        assert!(!is_rate_limited(&bad));
        let net = anyhow::anyhow!("boom").context("Network error on POST https://x");
        assert!(!is_rate_limited(&net));
    }

    #[test]
    fn captcha_fail_open_allows_network_and_5xx_only() {
        let net: anyhow::Error = CaptchaApiError::Network {
            url: "https://captcha.mezon.ai/v1/challenge".into(),
            message: "failed to lookup address information".into(),
        }
        .into();
        assert!(captcha_should_fail_open(&net));

        let server_err: anyhow::Error = CaptchaApiError::Api {
            status: 503,
            code: "http_503".into(),
            retryable: false,
            retry_after: None,
        }
        .into();
        assert!(captcha_should_fail_open(&server_err));

        let rate_limited: anyhow::Error = CaptchaApiError::Api {
            status: 429,
            code: "rate_limited".into(),
            retryable: false,
            retry_after: Some(60),
        }
        .into();
        assert!(!captcha_should_fail_open(&rate_limited));

        let bad_request: anyhow::Error = CaptchaApiError::Api {
            status: 400,
            code: "wrong_answer".into(),
            retryable: true,
            retry_after: None,
        }
        .into();
        assert!(!captcha_should_fail_open(&bad_request));

        let other = anyhow::anyhow!("Failed to parse JSON response");
        assert!(!captcha_should_fail_open(&other));
    }

    #[test]
    fn captcha_pending_action_maps_expected_action_names() {
        assert_eq!(
            CaptchaPendingAction::Otp {
                kind: OtpKind::Email,
                target: "user@example.com".into(),
            }
            .captcha_action(),
            "email_otp"
        );
        assert_eq!(
            CaptchaPendingAction::Otp {
                kind: OtpKind::Sms,
                target: "+84912345678".into(),
            }
            .captcha_action(),
            "sms_otp"
        );
        assert_eq!(
            CaptchaPendingAction::Password {
                email: "user@example.com".into(),
                password: "secret".into(),
            }
            .captcha_action(),
            "login"
        );
    }
}
