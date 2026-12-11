use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, Pixels, SharedString, Subscription,
    Task, Window, div, prelude::*, px, relative, rgb, rgba,
};
use mezon_store::{AccountEvent, AccountStore, ContactLinkError};

use super::phone_modal::CAPTCHA_MODAL_MIN_HEIGHT;
use crate::app::shell::Shell;
use crate::auth::captcha_prompt::{
    CAPTCHA_ACTION_LINK_EMAIL, CaptchaOutcome, CaptchaPrompt, start_captcha,
};
use crate::auth::login_view::is_valid_email;
use crate::components::compositions::OtpInput;
use crate::components::primitives::{
    Button as GpuiButton, ButtonVariants, Input, InputEvent, InputState, v_flex,
};
use crate::theme::ActiveTheme;

const OTP_TTL_SECONDS: u32 = 60;
const LINK_COLOR: u32 = 0x5865f2;
const ERROR_LINE_HEIGHT: Pixels = px(20.);

pub(crate) struct EmailModal {
    focus_handle: FocusHandle,
    locale: String,
    email_input: Entity<InputState>,
    otp_input: Entity<OtpInput>,
    awaiting_otp: bool,
    req_id: Option<String>,
    email: String,
    email_error: Option<SharedString>,
    otp_error: Option<SharedString>,
    countdown: u32,
    pending_otp_clear: bool,
    sending: bool,
    verifying: bool,
    captcha: Option<Entity<CaptchaPrompt>>,
    _captcha_subscriptions: Vec<Subscription>,
    _countdown: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for EmailModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EmailModal {
    pub(crate) fn open(locale: String, window: &mut Window, cx: &mut App) {
        let modal = cx.new(|cx| Self::new(locale, window, cx));
        let focus = modal.read(cx).focus_handle.clone();
        Shell::global(cx).update(cx, |shell, cx| shell.show_modal(modal.into(), cx));
        window.focus(&focus, cx);
    }

    fn new(locale: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder: SharedString =
            mezon_i18n::t(&locale, "accountSetting.setPhoneModal.emailPlaceholder").into();
        let email_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .height(px(40.))
        });

        let entity = cx.weak_entity();
        let otp_input = cx.new(|cx| {
            OtpInput::new(window, cx, 6).on_complete(Arc::new(move |code, _window, cx| {
                let _ = entity.update(cx, |this, cx| this.verify(code, cx));
            }))
        });

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(
            &email_input,
            |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    this.email_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter => this.submit(cx),
            },
        ));
        subscriptions.push(cx.subscribe(
            &AccountStore::global(cx),
            |this, _, event: &AccountEvent, cx| match event {
                AccountEvent::EmailOtpSent(req_id) => {
                    this.sending = false;
                    this.req_id = Some(req_id.clone());
                    this.awaiting_otp = true;
                    this.email_error = None;
                    this.otp_error = None;
                    this.pending_otp_clear = true;
                    this.start_countdown(cx);
                    cx.notify();
                }
                AccountEvent::EmailOtpFailed(reason) => {
                    this.sending = false;
                    let key = match reason {
                        ContactLinkError::AlreadyLinkedToAnother => {
                            "accountSetting.emailSetting.updateEmail.alreadyLinkedToAnother"
                        }
                        ContactLinkError::Failed => "accountSetting.emailSetting.updateEmail.failed",
                    };
                    let message: SharedString = mezon_i18n::t(&this.locale, key).into();
                    if this.awaiting_otp {
                        this.otp_error = Some(message);
                    } else {
                        this.email_error = Some(message);
                    }
                    cx.notify();
                }
                AccountEvent::EmailVerified => {
                    this.verifying = false;
                    let message =
                        mezon_i18n::t(&this.locale, "accountSetting.emailSetting.verifyEmail.success");
                    Shell::global(cx).update(cx, |shell, cx| {
                        shell.close_modal(cx);
                        shell.success(message, cx);
                    });
                }
                AccountEvent::EmailVerifyFailed => {
                    this.verifying = false;
                    this.otp_error = Some(
                        mezon_i18n::t(&this.locale, "accountSetting.setPhoneModal.emptyOtp").into(),
                    );
                    cx.notify();
                }
                _ => {}
            },
        ));

        Self {
            focus_handle: cx.focus_handle(),
            locale,
            email_input,
            otp_input,
            awaiting_otp: false,
            req_id: None,
            email: String::new(),
            email_error: None,
            otp_error: None,
            countdown: 0,
            pending_otp_clear: false,
            sending: false,
            verifying: false,
            captcha: None,
            _captcha_subscriptions: Vec::new(),
            _countdown: None,
            _subscriptions: subscriptions,
        }
    }

    fn start_countdown(&mut self, cx: &mut Context<Self>) {
        self.countdown = OTP_TTL_SECONDS;
        self._countdown = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let expired = this.update(cx, |this, cx| {
                    this.countdown = this.countdown.saturating_sub(1);
                    if this.countdown == 0 {
                        this.otp_error = Some(
                            mezon_i18n::t(&this.locale, "accountSetting.setPhoneModal.otpExpired")
                                .into(),
                        );
                    }
                    cx.notify();
                    this.countdown == 0
                });
                if !matches!(expired, Ok(false)) {
                    break;
                }
            }
        }));
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.sending || self.verifying || self.countdown > 0 {
            return;
        }
        let email = self.email_input.read(cx).value().trim().to_string();
        if email.is_empty() {
            return;
        }
        if !is_valid_email(&email) {
            self.email_error = Some(
                mezon_i18n::t(&self.locale, "accountSetting.emailSetting.error.invalid").into(),
            );
            cx.notify();
            return;
        }
        self.email = email;
        self.sending = true;
        cx.notify();
        match start_captcha(
            CAPTCHA_ACTION_LINK_EMAIL,
            self.locale.clone(),
            cx,
            |this: &mut Self, outcome, cx| this.handle_captcha(outcome, cx),
        ) {
            Some((prompt, subscriptions)) => {
                self.captcha = Some(prompt);
                self._captcha_subscriptions = subscriptions;
            }
            None => self.send_link(None, cx),
        }
    }

    fn handle_captcha(&mut self, outcome: CaptchaOutcome, cx: &mut Context<Self>) {
        self.captcha = None;
        self._captcha_subscriptions.clear();
        match outcome {
            CaptchaOutcome::Token(token) => self.send_link(token, cx),
            CaptchaOutcome::Cancelled => self.sending = false,
            CaptchaOutcome::Failed(message) => {
                self.sending = false;
                Shell::global(cx).update(cx, |shell, cx| shell.error(message, cx));
            }
        }
        cx.notify();
    }

    fn send_link(&mut self, captcha_token: Option<String>, cx: &mut Context<Self>) {
        let email = self.email.clone();
        AccountStore::global(cx).update(cx, |store, cx| store.link_email(email, captcha_token, cx));
    }

    fn verify(&mut self, code: String, cx: &mut Context<Self>) {
        if self.verifying || self.countdown == 0 {
            return;
        }
        let Some(req_id) = self.req_id.clone() else {
            return;
        };
        if code.chars().count() < 6 {
            self.otp_error =
                Some(mezon_i18n::t(&self.locale, "accountSetting.setPhoneModal.emptyOtp").into());
            cx.notify();
            return;
        }
        self.verifying = true;
        cx.notify();
        let email = self.email.clone();
        AccountStore::global(cx)
            .update(cx, |store, cx| store.verify_email(req_id, code, email, cx));
    }

    fn submit_disabled(&self, cx: &App) -> bool {
        self.countdown > 0
            || self.email_error.is_some()
            || self.sending
            || self.verifying
            || self.email_input.read(cx).value().trim().is_empty()
    }

    fn back_to_email(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.awaiting_otp = false;
        self.otp_input
            .update(cx, |input, cx| input.clear(window, cx));
        self.req_id = None;
        self.pending_otp_clear = false;
        self.otp_error = None;
        self.countdown = 0;
        self._countdown = None;
        cx.notify();
    }
}

impl Render for EmailModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.pending_otp_clear {
            self.pending_otp_clear = false;
            self.otp_input
                .clone()
                .update(cx, |otp, cx| otp.clear(window, cx));
        }
        let disabled = self.submit_disabled(cx);
        let captcha = self
            .captcha
            .clone()
            .filter(|prompt| prompt.read(cx).is_showing());
        let theme = cx.theme();
        let locale = self.locale.clone();
        let submit_label: SharedString = if self.awaiting_otp {
            let resend = mezon_i18n::t(&locale, "accountSetting.emailSetting.resendOtp");
            if self.countdown > 0 {
                format!("{resend} ({})", self.countdown).into()
            } else {
                resend.into()
            }
        } else {
            mezon_i18n::t(&locale, "accountSetting.emailSetting.send").into()
        };

        let body = if self.awaiting_otp {
            v_flex()
                .gap_4()
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .text_color(theme.tokens.text_secondary)
                        .child(format!(
                            "{} {}",
                            mezon_i18n::t(&locale, "accountSetting.emailSetting.verifyEmail.description"),
                            self.email
                        )),
                )
                .child(self.otp_input.clone())
                .child(
                    div()
                        .h(ERROR_LINE_HEIGHT)
                        .text_sm()
                        .text_center()
                        .text_color(theme.danger_text)
                        .children(self.otp_error.clone()),
                )
                .when(self.countdown == 0, |el| {
                    el.child(
                        div()
                            .id("email-back-to-input")
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(LINK_COLOR))
                            .cursor_pointer()
                            .child(mezon_i18n::t(
                                &locale,
                                "accountSetting.emailSetting.backToEmailInput",
                            ))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.back_to_email(window, cx)),
                            ),
                    )
                })
        } else {
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.tokens.text_secondary)
                        .child(mezon_i18n::t(
                            &locale,
                            "accountSetting.emailSetting.updateEmail.newEmail",
                        )),
                )
                .child(Input::new(&self.email_input))
                .child(
                    div()
                        .h(ERROR_LINE_HEIGHT)
                        .text_sm()
                        .text_color(theme.danger_text)
                        .children(self.email_error.clone()),
                )
        };

        v_flex()
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .on_action(cx.listener(|_, _: &::menu::Cancel, _, cx| {
                Shell::global(cx).update(cx, |shell, cx| shell.close_modal(cx));
            }))
            .w(px(448.))
            .max_w(px(448.))
            .max_h(relative(0.9))
            .rounded_lg()
            .overflow_hidden()
            .bg(theme.tokens.theme_setting_primary)
            .shadow_lg()
            .child(
                v_flex()
                    .gap_1()
                    .p_6()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.tokens.text_theme_primary)
                            .child(mezon_i18n::t(&locale, "accountSetting.setEmail")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.tokens.text_secondary)
                            .child(mezon_i18n::t(
                                &locale,
                                "accountSetting.emailSetting.description",
                            )),
                    ),
            )
            .child(v_flex().p_6().child(body))
            .child(
                div().px_6().pb_6().child(
                    GpuiButton::new("email-submit")
                        .label(submit_label)
                        .primary()
                        .disabled(disabled)
                        .w_full()
                        .on_click(cx.listener(|this, _, _window, cx| this.submit(cx))),
                ),
            )
            .when_some(captcha, |el, prompt| {
                el.relative().min_h(CAPTCHA_MODAL_MIN_HEIGHT).child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgba(0x00000099))
                        .occlude()
                        .child(prompt),
                )
            })
    }
}
