use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine as _;
use gpui::{
    App, AsyncApp, Bounds, BoxShadow, Context, DragMoveEvent, Empty, Entity, EventEmitter,
    FontWeight, Hsla, MouseButton, MouseDownEvent, Pixels, RenderImage, SharedString, Subscription,
    Task, Window, canvas, div, img, point, prelude::*, px, rgb, white,
};
use mezon_client::{
    CaptchaApiError, CaptchaChallengeMode, CaptchaChallengeResponse, MezonCaptchaClient,
    solve_captcha_pow,
};
use mezon_store::AppConfig;

use crate::components::primitives::{Slider, SliderEvent, SliderState};
use crate::image_cache::queue_atlas_drop;

pub(crate) const CAPTCHA_ACTION_LINK_EMAIL: &str = "link_email";
pub(crate) const CAPTCHA_ACTION_LINK_SMS: &str = "link_sms";

#[derive(Clone)]
pub(super) struct DragSpoilerLens;

impl Render for DragSpoilerLens {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[derive(Clone)]
pub(super) struct CaptchaOptionItem {
    pub(super) id: String,
    pub(super) image: Arc<RenderImage>,
}

pub(super) struct DecodedSpoilerLens {
    pub(super) lens_image: Arc<RenderImage>,
    pub(super) stage_width: u32,
    pub(super) stage_height: u32,
    pub(super) lens_width: u32,
    pub(super) lens_height: u32,
    pub(super) initial_offset_x: u32,
}

pub(super) struct DecodedChatCaptcha {
    pub(super) challenge_id: String,
    pub(super) pow_salt: String,
    pub(super) pow_difficulty: u8,
    pub(super) bot_name: String,
    pub(super) prompt_text: String,
    pub(super) prompt_image: Arc<RenderImage>,
    pub(super) spoiler: Option<DecodedSpoilerLens>,
    pub(super) options: Vec<CaptchaOptionItem>,
}

fn decode_data_uri_render_image(data_uri: &str) -> Option<Arc<RenderImage>> {
    let b64 = data_uri
        .split_once("base64,")
        .map(|(_, rest)| rest)
        .unwrap_or(data_uri)
        .trim();
    let png_bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let mut rgba = image::load_from_memory(&png_bytes).ok()?.into_rgba8();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

pub(super) fn decode_chat_captcha(ch: CaptchaChallengeResponse) -> Option<DecodedChatCaptcha> {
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

pub(super) fn captcha_generic_message(locale: &str) -> String {
    if locale.to_lowercase().starts_with("vi") {
        "Xác minh bảo mật thất bại. Vui lòng thử lại.".to_string()
    } else {
        "Security verification failed. Please try again.".to_string()
    }
}

pub(super) fn captcha_should_fail_open(err: &anyhow::Error) -> bool {
    err.downcast_ref::<CaptchaApiError>()
        .is_some_and(CaptchaApiError::is_unavailable)
}

pub(super) fn captcha_error_message(locale: &str, err: &anyhow::Error) -> String {
    if let Some(CaptchaApiError::Api { status: 429, .. }) = err.downcast_ref::<CaptchaApiError>() {
        return if locale.to_lowercase().starts_with("vi") {
            "Bạn thử quá nhiều lần. Vui lòng chờ một lát rồi thử lại.".to_string()
        } else {
            "Too many verification attempts. Please wait a moment and try again.".to_string()
        };
    }
    captcha_generic_message(locale)
}

#[derive(Clone)]
pub(crate) enum CaptchaOutcome {
    Token(Option<String>),
    Cancelled,
    Failed(String),
}

pub(crate) struct CaptchaFinished(pub(crate) CaptchaOutcome);

struct PromptSpoiler {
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

struct PromptChallenge {
    challenge_id: String,
    pow_salt: String,
    pow_difficulty: u8,
    pow_nonce: Option<u64>,
    bot_name: String,
    prompt_text: String,
    prompt_image: Arc<RenderImage>,
    spoiler: Option<PromptSpoiler>,
    options: Vec<CaptchaOptionItem>,
    verifying: bool,
    hint_error: Option<String>,
    _pow_task: Task<()>,
}

impl PromptChallenge {
    fn release_images(self, cx: &mut App) {
        queue_atlas_drop(cx, self.prompt_image);
        if let Some(spoiler) = self.spoiler {
            queue_atlas_drop(cx, spoiler.lens_image);
        }
        for option in self.options {
            queue_atlas_drop(cx, option.image);
        }
    }
}

pub(crate) struct CaptchaPrompt {
    client: MezonCaptchaClient,
    action: &'static str,
    locale: String,
    challenge: Option<PromptChallenge>,
    finished: bool,
    _task: Option<Task<()>>,
}

impl EventEmitter<CaptchaFinished> for CaptchaPrompt {}

pub(crate) fn configured_captcha_client(cx: &App) -> Option<MezonCaptchaClient> {
    let cfg = AppConfig::try_global(cx)?;
    let client = MezonCaptchaClient::new(&cfg.captcha_url, &cfg.captcha_site_key);
    client.is_configured().then_some(client)
}

pub(crate) fn start_captcha<V: 'static>(
    action: &'static str,
    locale: String,
    cx: &mut Context<V>,
    on_finished: impl Fn(&mut V, CaptchaOutcome, &mut Context<V>) + 'static,
) -> Option<(Entity<CaptchaPrompt>, Vec<Subscription>)> {
    let client = configured_captcha_client(cx)?;
    let prompt = cx.new(|cx| CaptchaPrompt::new(client, action, locale, cx));
    let subscriptions = vec![
        cx.observe(&prompt, |_, _, cx| cx.notify()),
        cx.subscribe(&prompt, move |this, _, event: &CaptchaFinished, cx| {
            on_finished(this, event.0.clone(), cx);
        }),
    ];
    prompt.update(cx, |prompt, cx| prompt.start(cx));
    Some((prompt, subscriptions))
}

async fn solve_invisible_challenge(
    client: &MezonCaptchaClient,
    challenge: CaptchaChallengeResponse,
    locale: &str,
    cx: &AsyncApp,
) -> CaptchaOutcome {
    let salt = challenge.pow.salt.clone();
    let difficulty = challenge.pow.difficulty;
    let nonce = cx
        .background_executor()
        .spawn(async move { solve_captcha_pow(&salt, difficulty) })
        .await;
    match client
        .solve_challenge(&challenge.challenge_id, nonce, None)
        .await
    {
        Ok(solved) => CaptchaOutcome::Token(Some(solved.pass_token)),
        Err(err) if captcha_should_fail_open(&err) => {
            tracing::warn!("CAPTCHA solve unavailable ({err}); continuing without token");
            CaptchaOutcome::Token(None)
        }
        Err(err) => CaptchaOutcome::Failed(captcha_error_message(locale, &err)),
    }
}

fn retry_hint(locale: &str) -> String {
    if locale.to_lowercase().starts_with("vi") {
        "Chưa khớp, thử lại hình mới nhé!".to_string()
    } else {
        "Not a match, try this new sticker!".to_string()
    }
}

impl CaptchaPrompt {
    fn new(
        client: MezonCaptchaClient,
        action: &'static str,
        locale: String,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this, cx| {
            if let Some(challenge) = this.challenge.take() {
                challenge.release_images(cx);
            }
        })
        .detach();
        Self {
            client,
            action,
            locale,
            challenge: None,
            finished: false,
            _task: None,
        }
    }

    pub(crate) fn is_showing(&self) -> bool {
        self.challenge.is_some()
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let action = self.action;
        let locale = self.locale.clone();
        self._task = Some(cx.spawn(async move |this, cx| {
            let outcome = match client.request_challenge(action, "dark", &locale).await {
                Ok(challenge) if challenge.mode == CaptchaChallengeMode::Pow => {
                    solve_invisible_challenge(&client, challenge, &locale, cx).await
                }
                Ok(challenge) => {
                    let decoded = cx
                        .background_executor()
                        .spawn(async move { decode_chat_captcha(challenge) })
                        .await;
                    let _ = this.update(cx, |this, cx| match decoded {
                        Some(chat) => this.show_challenge(chat, None, cx),
                        None => {
                            let message = captcha_generic_message(&this.locale);
                            this.finish(CaptchaOutcome::Failed(message), cx);
                        }
                    });
                    return;
                }
                Err(err) if captcha_should_fail_open(&err) => {
                    tracing::warn!(
                        "CAPTCHA challenge unavailable ({err}); continuing without token"
                    );
                    CaptchaOutcome::Token(None)
                }
                Err(err) => CaptchaOutcome::Failed(captcha_error_message(&locale, &err)),
            };
            let _ = this.update(cx, |this, cx| this.finish(outcome, cx));
        }));
    }

    fn finish(&mut self, outcome: CaptchaOutcome, cx: &mut Context<Self>) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let Some(challenge) = self.challenge.take() {
            challenge.release_images(cx);
        }
        cx.emit(CaptchaFinished(outcome));
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self._task = None;
        self.finish(CaptchaOutcome::Cancelled, cx);
    }

    fn show_challenge(
        &mut self,
        chat: DecodedChatCaptcha,
        hint_error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let salt = chat.pow_salt.clone();
        let difficulty = chat.pow_difficulty;
        let challenge_id = chat.challenge_id.clone();
        let pow_task = cx.spawn(async move |this, cx| {
            let nonce = cx
                .background_executor()
                .spawn(async move { solve_captcha_pow(&salt, difficulty) })
                .await;
            let _ = this.update(cx, |this, _| {
                if let Some(challenge) = this.challenge.as_mut()
                    && challenge.challenge_id == challenge_id
                {
                    challenge.pow_nonce = Some(nonce);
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
                    let SliderEvent::Change(value) = event;
                    if let Some(spoiler) = this
                        .challenge
                        .as_mut()
                        .and_then(|challenge| challenge.spoiler.as_mut())
                    {
                        let next_x = value.start().round().clamp(0.0, max_x as f32) as u32;
                        if spoiler.offset_x != next_x || !spoiler.dragged {
                            spoiler.offset_x = next_x;
                            spoiler.dragged = true;
                            cx.notify();
                        }
                    }
                });
            PromptSpoiler {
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

        let next = PromptChallenge {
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
            _pow_task: pow_task,
        };
        if let Some(previous) = self.challenge.replace(next) {
            previous.release_images(cx);
        }
        cx.notify();
    }

    fn set_spoiler_offset(&mut self, next_x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spoiler) = self
            .challenge
            .as_mut()
            .and_then(|challenge| challenge.spoiler.as_mut())
        else {
            return;
        };
        let max_x = spoiler.stage_width.saturating_sub(spoiler.lens_width);
        let clamped = next_x.round().clamp(0.0, max_x as f32) as u32;
        spoiler.offset_x = clamped;
        spoiler.dragged = true;
        let slider = spoiler.slider.clone();
        slider.update(cx, |slider, cx| slider.set_value(clamped as f32, window, cx));
        cx.notify();
    }

    fn select_option(&mut self, option_id: String, cx: &mut Context<Self>) {
        let Some(challenge) = self.challenge.as_mut() else {
            return;
        };
        if challenge.verifying {
            return;
        }
        challenge.verifying = true;
        challenge.hint_error = None;
        let challenge_id = challenge.challenge_id.clone();
        let salt = challenge.pow_salt.clone();
        let difficulty = challenge.pow_difficulty;
        let cached_nonce = challenge.pow_nonce;
        cx.notify();

        let client = self.client.clone();
        let action = self.action;
        let locale = self.locale.clone();
        self._task = Some(cx.spawn(async move |this, cx| {
            let nonce = match cached_nonce {
                Some(nonce) => nonce,
                None => {
                    cx.background_executor()
                        .spawn(async move { solve_captcha_pow(&salt, difficulty) })
                        .await
                }
            };
            let err = match client
                .solve_challenge(&challenge_id, nonce, Some(&option_id))
                .await
            {
                Ok(solved) => {
                    let _ = this.update(cx, |this, cx| {
                        this.finish(CaptchaOutcome::Token(Some(solved.pass_token)), cx)
                    });
                    return;
                }
                Err(err) if captcha_should_fail_open(&err) => {
                    tracing::warn!("CAPTCHA solve unavailable ({err}); continuing without token");
                    let _ = this.update(cx, |this, cx| this.finish(CaptchaOutcome::Token(None), cx));
                    return;
                }
                Err(err) => err,
            };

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
                match client.request_challenge(action, "dark", &locale).await {
                    Ok(next) if next.mode == CaptchaChallengeMode::ChatReaction => {
                        let decoded = cx
                            .background_executor()
                            .spawn(async move { decode_chat_captcha(next) })
                            .await;
                        let _ = this.update(cx, |this, cx| match decoded {
                            Some(chat) => {
                                let hint = retry_hint(&this.locale);
                                this.show_challenge(chat, Some(hint), cx);
                            }
                            None => {
                                let message = captcha_generic_message(&this.locale);
                                this.finish(CaptchaOutcome::Failed(message), cx);
                            }
                        });
                        return;
                    }
                    Ok(next) => {
                        let outcome = solve_invisible_challenge(&client, next, &locale, cx).await;
                        if !matches!(outcome, CaptchaOutcome::Failed(_)) {
                            let _ = this.update(cx, |this, cx| this.finish(outcome, cx));
                            return;
                        }
                    }
                    Err(next_err) if captcha_should_fail_open(&next_err) => {
                        tracing::warn!(
                            "CAPTCHA retry challenge unavailable ({next_err}); continuing without token"
                        );
                        let _ =
                            this.update(cx, |this, cx| this.finish(CaptchaOutcome::Token(None), cx));
                        return;
                    }
                    Err(_) => {}
                }
            }

            let message = captcha_error_message(&locale, &err);
            let _ = this.update(cx, |this, cx| this.finish(CaptchaOutcome::Failed(message), cx));
        }));
    }
}

impl Render for CaptchaPrompt {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(challenge) = self.challenge.as_ref() else {
            return Empty.into_any_element();
        };
        let is_vi = self.locale.to_lowercase().starts_with("vi");
        let verifying = challenge.verifying;

        let pixel_shadow = |offset: f32, hex: u32| {
            vec![BoxShadow {
                color: Hsla::from(rgb(hex)),
                offset: point(px(offset), px(offset)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: false,
            }]
        };

        let mut pills = div().flex().flex_wrap().gap_2().ml(px(36.));
        for (idx, option) in challenge.options.iter().enumerate() {
            let option_id = option.id.clone();
            pills = pills.child(
                div()
                    .id(SharedString::from(format!("link-captcha-opt-{idx}")))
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.select_option(option_id.clone(), cx)
                                }),
                            )
                    })
                    .when(verifying, |el| el.opacity(0.55))
                    .child(img(option.image.clone()).w(px(28.)).h(px(28.))),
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
            challenge
                .hint_error
                .as_ref()
                .map(|hint| (hint.clone(), rgb(0xff5a79)))
        };

        let media = if let Some(sp) = challenge.spoiler.as_ref() {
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
                                .id("link-captcha-spoiler-stage")
                                .relative()
                                .w(px(stage_w))
                                .h(px(stage_h))
                                .overflow_hidden()
                                .cursor_col_resize()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                        let Some(spoiler) = this
                                            .challenge
                                            .as_mut()
                                            .and_then(|challenge| challenge.spoiler.as_mut())
                                        else {
                                            return;
                                        };
                                        let left: f32 = spoiler.stage_bounds.get().left().into();
                                        let pos_x: f32 = e.position.x.into();
                                        let local_x = pos_x - left;
                                        let current_x = spoiler.offset_x as f32;
                                        let lens_width = spoiler.lens_width as f32;
                                        if local_x >= current_x && local_x <= current_x + lens_width
                                        {
                                            spoiler.drag_grab_offset = local_x - current_x;
                                        } else {
                                            spoiler.drag_grab_offset = lens_width * 0.5;
                                            let next_x = local_x - spoiler.drag_grab_offset;
                                            this.set_spoiler_offset(next_x, window, cx);
                                        }
                                    }),
                                )
                                .on_drag(DragSpoilerLens, |drag, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.new(|_| drag.clone())
                                })
                                .on_drag_move(cx.listener(
                                    |this, e: &DragMoveEvent<DragSpoilerLens>, window, cx| {
                                        let Some((left, grab)) = this
                                            .challenge
                                            .as_ref()
                                            .and_then(|challenge| challenge.spoiler.as_ref())
                                            .map(|spoiler| {
                                                let left: f32 =
                                                    spoiler.stage_bounds.get().left().into();
                                                (left, spoiler.drag_grab_offset)
                                            })
                                        else {
                                            return;
                                        };
                                        let pos_x: f32 = e.event.position.x.into();
                                        this.set_spoiler_offset(pos_x - left - grab, window, cx);
                                    },
                                ))
                                .child(
                                    img(challenge.prompt_image.clone())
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
                                        .child(img(sp.lens_image.clone()).w(px(lens_w)).h(px(lens_h)))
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
                        .child(
                            div()
                                .flex_1()
                                .child(Slider::new(&slider).horizontal().percentage_positioning()),
                        )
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
                .child(img(challenge.prompt_image.clone()).w(px(240.)).h(px(104.)))
        };

        div()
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
                                    .child(challenge.bot_name.to_uppercase()),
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
                            .id("link-captcha-close")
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| this.cancel(cx)),
                            )
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .ml(px(36.))
                    .mb_2()
                    .text_xs()
                    .text_color(rgb(0xa7b4d8))
                    .child(challenge.prompt_text.clone()),
            )
            .child(media)
            .child(pills)
            .when_some(status_text, |el, (message, color)| {
                el.child(
                    div()
                        .ml(px(36.))
                        .mt_2()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(color)
                        .child(message),
                )
            })
            .into_any_element()
    }
}
