use gpui::{
    AnyElement, AnyWindowHandle, App, AsyncApp, Context, Entity, EntityId, FocusHandle, Focusable,
    PathPromptOptions, SharedString, Subscription, Task, Window, div, img, prelude::*, px, rgb,
};
use mezon_store::{
    ChannelList, ClanId, ClanImageMimeType, ClanList, ClanSaveError, ClanTemplateError,
    MAX_CLAN_LOGO_BYTES, Settings, is_valid_clan_name,
};

use crate::app::shell::Shell;
use crate::clan::templates::{TEMPLATES, TemplateEntry};
use crate::components::primitives::{
    Button, ButtonVariants, Icon, IconName, Input, InputEvent, InputState, Spinner, h_flex, v_flex,
};
use crate::image_cache::LruImageCache;
use crate::theme::ActiveTheme;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModalStep {
    TemplateSelection,
    ClanDetails,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Validation {
    Empty,
    InvalidName,
    DuplicateName,
    Validated,
}

const MODAL_WIDTH: f32 = 480.;
const LOGO_SIZE: f32 = 81.;
const LOGO_HOVER_GROUP: &str = "create-clan-logo";
const BYTES_PER_MB: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogoError {
    UnsupportedType,
    TooLarge,
    UploadFailed,
}

impl LogoError {
    fn from_upload(error: &str) -> Self {
        if error == "Unsupported image file type" {
            Self::UnsupportedType
        } else {
            Self::UploadFailed
        }
    }

    fn show(self, locale: &str, window: AnyWindowHandle, cx: &mut AsyncApp) {
        let (title, content) = match self {
            Self::UnsupportedType => (
                mezon_i18n::t(locale, "common.onlyImageFiles"),
                mezon_i18n::t(locale, "common.uploadImageTypes").to_string(),
            ),
            Self::TooLarge => (
                mezon_i18n::t(locale, "common.filesTooPowerful"),
                mezon_i18n::t(locale, "common.maxFileSize").replace(
                    "{{sizeLimit}}",
                    &format!("{} MB", MAX_CLAN_LOGO_BYTES / BYTES_PER_MB),
                ),
            ),
            Self::UploadFailed => {
                let message = mezon_i18n::t(locale, "clan.createClanModal.logoUploadFailed");
                cx.update(|cx| {
                    Shell::global(cx).update(cx, |shell, cx| shell.error(message, cx));
                });
                return;
            }
        };
        let _ = window.update(cx, |_, window, cx| {
            Shell::global(cx).update(cx, |shell, cx| {
                shell.show_upload_limit(title, content, window, cx);
            });
        });
    }
}

fn check_logo_file(extension: &str, size: Option<u64>) -> Result<(), LogoError> {
    if !ClanImageMimeType::is_allowed_extension(extension) {
        return Err(LogoError::UnsupportedType);
    }
    match size {
        None => Err(LogoError::UploadFailed),
        Some(size) if size > MAX_CLAN_LOGO_BYTES => Err(LogoError::TooLarge),
        Some(_) => Ok(()),
    }
}

pub struct CreateClanModal {
    focus_handle: FocusHandle,
    clan_list: Entity<ClanList>,
    settings: Entity<Settings>,
    name_input: Entity<InputState>,
    step: ModalStep,
    selected_template: Option<&'static TemplateEntry>,
    logo_url: Option<SharedString>,
    logo_uploading: bool,
    validation: Validation,
    creating: bool,
    image_cache: Entity<LruImageCache>,
    _name_sub: Subscription,
    _logo_task: Option<Task<()>>,
    _create_task: Option<Task<()>>,
}

impl Focusable for CreateClanModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CreateClanModal {
    /// Open the modal on the app shell. Callers that only have an `App` (menus, other modals)
    /// use this rather than wiring the two stores themselves.
    pub fn open(window: &mut Window, cx: &mut App) {
        let clan_list = ClanList::global(cx);
        let Some(settings) = Settings::try_global(cx) else {
            return;
        };
        let modal = cx.new(|cx| Self::new(clan_list, settings, window, cx));
        crate::app::shell::Shell::global(cx)
            .update(cx, |shell, cx| shell.show_modal(modal.into(), cx));
    }

    pub fn new(
        clan_list: Entity<ClanList>,
        settings: Entity<Settings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let locale = settings.read(cx).language.clone();
        let placeholder: SharedString = mezon_i18n::t(&locale, "clan.createClanModal.placeholder")
            .to_string()
            .into();
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let name_sub = cx.subscribe(&name_input, |this, _, evt: &InputEvent, cx| {
            if *evt == InputEvent::Change {
                this.revalidate(cx);
            }
        });
        Self {
            focus_handle: cx.focus_handle(),
            clan_list,
            settings,
            name_input,
            step: ModalStep::TemplateSelection,
            selected_template: None,
            logo_url: None,
            logo_uploading: false,
            validation: Validation::Empty,
            creating: false,
            image_cache: cx.new(|cx| {
                LruImageCache::avatar_thumbnail(
                    "clan-logo-preview",
                    2,
                    4 * 1024 * 1024,
                    4 * 1024 * 1024,
                    cx,
                )
            }),
            _name_sub: name_sub,
            _logo_task: None,
            _create_task: None,
        }
    }

    fn revalidate(&mut self, cx: &mut Context<Self>) {
        let value = self.name_input.read(cx).value();
        self.validation = if value.is_empty() {
            Validation::Empty
        } else if is_valid_clan_name(value.trim()) {
            Validation::Validated
        } else {
            Validation::InvalidName
        };
        cx.notify();
    }

    fn go_to_details(&mut self, template: Option<&'static TemplateEntry>, cx: &mut Context<Self>) {
        self.selected_template = template;
        self.step = ModalStep::ClanDetails;
        cx.notify();
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step = ModalStep::TemplateSelection;
        self.selected_template = None;
        self.logo_url = None;
        self.logo_uploading = false;
        self._logo_task = None;
        self.validation = Validation::Empty;
        self.name_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn can_create(&self) -> bool {
        self.validation == Validation::Validated && !self.creating && !self.logo_uploading
    }

    fn pick_logo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.logo_uploading || self.creating {
            return;
        }
        let locale = self.settings.read(cx).language.clone();
        let prompt: SharedString = mezon_i18n::t(&locale, "setting.profile.chooseAvatar")
            .to_string()
            .into();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt),
        });
        let window = window.window_handle();
        self._logo_task.take();
        self._logo_task = Some(cx.spawn(async move |this, cx| {
            let finish = |this: &mut CreateClanModal, cx: &mut Context<CreateClanModal>| {
                this.logo_uploading = false;
                this._logo_task = None;
                cx.notify();
            };

            let Some(paths) = crate::util::file_dialog::resolve(rx, cx).await else {
                let _ = this.update(cx, finish);
                return;
            };
            let path = match paths.into_iter().next() {
                Some(p) => p,
                None => {
                    let _ = this.update(cx, finish);
                    return;
                }
            };

            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let path_buf = path.clone();
            let file_size = cx
                .background_spawn(async move { std::fs::metadata(&path_buf).ok().map(|m| m.len()) })
                .await;
            if let Err(error) = check_logo_file(&ext, file_size) {
                tracing::warn!("logo pick rejected: {error:?}, .{ext}, {file_size:?} bytes");
                error.show(&locale, window, cx);
                let _ = this.update(cx, finish);
                return;
            }

            let task = match this.update(cx, |modal, cx| {
                modal.logo_uploading = true;
                cx.notify();
                modal.clan_list.update(cx, |store, cx| {
                    store.upload_clan_image(&path, MAX_CLAN_LOGO_BYTES, cx)
                })
            }) {
                Ok(t) => t,
                Err(_) => {
                    let _ = this.update(cx, finish);
                    return;
                }
            };
            match task.await {
                Ok(url) => {
                    let _ = this.update(cx, |modal, cx| {
                        modal.logo_url = Some(SharedString::from(url));
                        finish(modal, cx);
                    });
                }
                Err(e) => {
                    tracing::error!("logo upload failed: {e}");
                    LogoError::from_upload(&e).show(&locale, window, cx);
                    let _ = this.update(cx, finish);
                }
            }
        }));
    }

    fn create_clan(&mut self, cx: &mut Context<Self>) {
        if !self.can_create() {
            return;
        }
        let name = self.name_input.read(cx).value().trim().to_string();
        let logo = self.logo_url.as_deref().unwrap_or_default().to_string();
        let template = self.selected_template;
        let modal_id = cx.entity_id();
        self.creating = true;
        cx.notify();

        let task = self
            .clan_list
            .update(cx, |store, cx| store.create_clan(name, logo, cx));
        self._create_task = Some(cx.spawn(async move |this, cx| match task.await {
            Ok(clan_id) => {
                cx.update(|cx| {
                    crate::router::navigate(cx, crate::router::Route::Chat);
                    match template {
                        Some(template) => apply_template(clan_id, template, modal_id, cx),
                        None => {
                            Shell::global(cx).update(cx, |shell, cx| shell.close_modal(cx));
                        }
                    }
                });
            }
            Err(ClanSaveError::DuplicateName) => {
                let _ = this.update(cx, |this, cx| {
                    this.validation = Validation::DuplicateName;
                    this.creating = false;
                    cx.notify();
                });
            }
            Err(ClanSaveError::Other(msg)) => {
                tracing::error!("create clan failed: {msg}");
                let _ = this.update(cx, |this, cx| {
                    this.creating = false;
                    cx.notify();
                });
                cx.update(|cx| {
                    Shell::global(cx).update(cx, |shell, cx| {
                        shell.error(msg, cx);
                    });
                });
            }
        }));
    }

    fn render_template_step(&self, locale: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let title: SharedString = mezon_i18n::t(locale, "clan.clanTemplateModal.title")
            .to_string()
            .into();
        let description: SharedString = mezon_i18n::t(locale, "clan.clanTemplateModal.description")
            .to_string()
            .into();
        let create_my_own: SharedString =
            mezon_i18n::t(locale, "clan.clanTemplateModal.createMyOwn")
                .to_string()
                .into();
        let start_from: SharedString =
            mezon_i18n::t(locale, "clan.clanTemplateModal.startFromTemplate")
                .to_string()
                .into();

        let own_btn = div()
            .id("template-create-own")
            .w_full()
            .p_3()
            .mb_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .hover(|s| s.border_color(theme.brand))
            .on_click(cx.listener(|this, _, _window, cx| this.go_to_details(None, cx)))
            .child(
                Icon::new(IconName::Sparkles)
                    .size(px(20.))
                    .text_color(theme.tokens.text_theme_primary),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_sm()
                    .text_color(theme.tokens.text_theme_primary)
                    .child(create_my_own),
            );

        let template_label = div()
            .text_sm()
            .font_weight(gpui::FontWeight::BOLD)
            .mb_3()
            .text_color(theme.text_muted)
            .child(start_from);

        let template_buttons: Vec<AnyElement> = TEMPLATES
            .iter()
            .map(|entry| {
                let label: SharedString = mezon_i18n::t(locale, entry.key).to_string().into();
                let template = Some(entry);
                let icon = entry.icon;
                let template_icon = Icon::new(icon)
                    .size(px(20.))
                    .text_color(theme.tokens.text_theme_primary)
                    .into_any_element();
                div()
                    .id(SharedString::from(format!("template-{}", entry.key)))
                    .w_full()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .mb_2()
                    .hover(|s| s.border_color(theme.brand))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.go_to_details(template, cx);
                    }))
                    .child(template_icon)
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_sm()
                            .text_color(theme.tokens.text_theme_primary)
                            .child(label),
                    )
                    .map(|element| Icon::motion_scope(element, true))
                    .into_any_element()
            })
            .collect();

        v_flex()
            .px(px(20.))
            .py(px(16.))
            .w_full()
            .items_center()
            .child(
                div()
                    .text_size(px(24.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .pb_2()
                    .text_color(theme.tokens.text_theme_primary)
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .text_align(gpui::TextAlign::Center)
                    .mb(px(24.))
                    .text_color(theme.text_secondary)
                    .child(description),
            )
            .child(
                div()
                    .id("template-scroll")
                    .w_full()
                    .px_3()
                    .py_2()
                    .overflow_y_scroll()
                    .max_h(px(300.))
                    .child(own_btn)
                    .child(template_label)
                    .children(template_buttons),
            )
            .into_any_element()
    }

    fn render_details_step(&self, locale: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let title: SharedString = mezon_i18n::t(locale, "clan.createClanModal.title")
            .to_string()
            .into();
        let description: SharedString = mezon_i18n::t(locale, "clan.createClanModal.description")
            .to_string()
            .into();
        let upload_label: SharedString = mezon_i18n::t(locale, "clan.createClanModal.upload")
            .to_string()
            .into();
        let clan_name_label: SharedString = mezon_i18n::t(locale, "clan.createClanModal.clanName")
            .to_string()
            .into();
        let agreement: SharedString = mezon_i18n::t(locale, "clan.createClanModal.agreement")
            .to_string()
            .into();
        let guidelines: SharedString =
            mezon_i18n::t(locale, "clan.createClanModal.communityGuidelines")
                .to_string()
                .into();

        let logo_uploading = self.logo_uploading;
        let logo_el = div()
            .id("create-clan-logo")
            .debug_selector(|| "create-clan-logo".into())
            .group(LOGO_HOVER_GROUP)
            .relative()
            .size(px(LOGO_SIZE))
            .rounded_full()
            .when(!logo_uploading && !self.creating, |el| {
                el.cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| this.pick_logo(window, cx)))
            })
            .map(|el| match &self.logo_url {
                Some(url) => el.child(
                    img(url.clone())
                        .size_full()
                        .rounded_full()
                        .object_fit(gpui::ObjectFit::Cover),
                ),
                None => el
                    .border_1()
                    .border_color(theme.text_muted)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::Camera).size(px(24.)).selected(false))
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(theme.text_secondary)
                            .child(upload_label),
                    ),
            })
            .when(logo_uploading || self.logo_url.is_some(), |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_full()
                        .bg(gpui::black().opacity(0.6))
                        .flex()
                        .items_center()
                        .justify_center()
                        .map(|overlay| {
                            if logo_uploading {
                                overlay.child(Spinner::new().color(gpui::white()))
                            } else {
                                overlay
                                    .invisible()
                                    .when(!self.creating, |overlay| {
                                        overlay.group_hover(LOGO_HOVER_GROUP, |s| s.visible())
                                    })
                                    .child(
                                        Icon::new(IconName::Camera)
                                            .size(px(24.))
                                            .text_color(gpui::white()),
                                    )
                            }
                        }),
                )
            });

        let show_invalid_name = self.validation == Validation::InvalidName;
        let show_duplicate = self.validation == Validation::DuplicateName;
        let invalid_name_msg: SharedString =
            mezon_i18n::t(locale, "clan.createClanModal.invalidName")
                .to_string()
                .into();
        let duplicate_msg: SharedString =
            mezon_i18n::t(locale, "clan.createClanModal.duplicateName")
                .to_string()
                .into();

        let name_input_entity = self.name_input.clone();

        v_flex()
            .px(px(20.))
            .py(px(16.))
            .w_full()
            .items_center()
            .child(
                div()
                    .text_size(px(24.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .pb(px(16.))
                    .text_color(theme.tokens.text_theme_primary)
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .text_align(gpui::TextAlign::Center)
                    .text_color(theme.text_secondary)
                    .child(description),
            )
            .child(div().mt(px(32.)).mb(px(16.)).child(logo_el))
            .child(
                div()
                    .w_full()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_size(px(16.))
                                    .text_color(theme.tokens.text_theme_primary)
                                    .child(clan_name_label),
                            )
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .text_color(rgb(0xe44141))
                                    .child("*"),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(16.))
                            .mb_2()
                            .child(Input::new(&name_input_entity)),
                    )
                    .when(show_invalid_name || show_duplicate, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(rgb(0xe44141))
                                .italic()
                                .when(show_invalid_name, |e| e.child(invalid_name_msg))
                                .when(show_duplicate, |e| e.child(duplicate_msg)),
                        )
                    })
                    .child(
                        div()
                            .mt_2()
                            .text_size(px(14.))
                            .text_color(theme.text_secondary)
                            .flex()
                            .flex_row()
                            .gap_1()
                            .child(div().child(agreement))
                            .child(div().text_color(theme.brand).child(guidelines))
                            .child(div().child(".")),
                    ),
            )
            .into_any_element()
    }
}

fn apply_template(
    clan_id: ClanId,
    template: &'static TemplateEntry,
    modal_id: EntityId,
    cx: &mut App,
) {
    let task = ChannelList::global(cx).update(cx, |channels, cx| {
        channels.apply_clan_template(clan_id, template.sections, cx)
    });
    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| {
            let locale = Settings::try_global(cx)
                .map(|settings| settings.read(cx).language.clone())
                .unwrap_or_default();
            Shell::global(cx).update(cx, |shell, cx| {
                shell.close_modal_if_current(modal_id, cx);
                if outcome == Err(ClanTemplateError::Incomplete) {
                    shell.error(
                        mezon_i18n::t(&locale, "clan.clanTemplateModal.incomplete"),
                        cx,
                    );
                }
            });
        });
    })
    .detach();
}

impl Render for CreateClanModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locale = self.settings.read(cx).language.clone();
        let step = self.step;
        let can_create = self.can_create();
        let creating = self.creating;
        let border = cx.theme().border;
        let brand = cx.theme().brand;
        let text_primary = cx.theme().text_primary;
        let theme_setting_primary = cx.theme().tokens.theme_setting_primary;

        let back_label: SharedString = mezon_i18n::t(&locale, "clan.createClanModal.back")
            .to_string()
            .into();
        let create_label: SharedString = mezon_i18n::t(&locale, "clan.createClanModal.create")
            .to_string()
            .into();

        let content = match step {
            ModalStep::TemplateSelection => self.render_template_step(&locale, cx),
            ModalStep::ClanDetails => self.render_details_step(&locale, cx),
        };

        let footer: AnyElement = match step {
            ModalStep::TemplateSelection => h_flex()
                .w_full()
                .justify_start()
                .px(px(20.))
                .py(px(16.))
                .border_t_1()
                .border_color(border)
                .child(
                    Button::new("back-close")
                        .label(back_label)
                        .ghost()
                        .text_color(gpui::Hsla::from(brand))
                        .on_click(|_, _, cx| {
                            Shell::global(cx).update(cx, |shell, cx| shell.close_modal(cx));
                        }),
                )
                .into_any_element(),
            ModalStep::ClanDetails => h_flex()
                .w_full()
                .justify_between()
                .px(px(20.))
                .py(px(16.))
                .border_t_1()
                .border_color(border)
                .child(
                    Button::new("back-to-templates")
                        .label(back_label)
                        .ghost()
                        .text_color(gpui::Hsla::from(brand))
                        .disabled(creating)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.go_back(window, cx);
                        })),
                )
                .child(
                    Button::new("create-clan")
                        .label(create_label)
                        .primary()
                        .disabled(!can_create)
                        .loading(creating)
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.create_clan(cx);
                        })),
                )
                .into_any_element(),
        };

        v_flex()
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .image_cache(self.image_cache.clone())
            .on_action(cx.listener(|_, _: &::menu::Cancel, _window, cx| {
                Shell::global(cx).update(cx, |shell, cx| shell.close_modal(cx));
            }))
            .w(px(MODAL_WIDTH))
            .rounded(px(12.))
            .bg(theme_setting_primary)
            .shadow_lg()
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .p(px(16.))
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .id("modal-close")
                            .w(px(24.))
                            .h(px(24.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .opacity(0.5)
                            .hover(|s| s.opacity(1.0))
                            .text_size(px(18.))
                            .text_color(text_primary)
                            .on_click(|_, _, cx| {
                                Shell::global(cx).update(cx, |shell, cx| shell.close_modal(cx));
                            })
                            .child("×"),
                    ),
            )
            .child(content)
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use gpui::{Empty, Modifiers, TestAppContext, VisualTestContext};

    #[test]
    fn a_logo_is_rejected_for_its_type_before_its_size() {
        let too_large = Some(MAX_CLAN_LOGO_BYTES + 1);
        assert_eq!(
            check_logo_file("pdf", too_large),
            Err(LogoError::UnsupportedType)
        );
        assert_eq!(
            check_logo_file("", Some(1)),
            Err(LogoError::UnsupportedType)
        );
        assert_eq!(check_logo_file("png", too_large), Err(LogoError::TooLarge));
        assert_eq!(check_logo_file("png", None), Err(LogoError::UploadFailed));
        assert_eq!(check_logo_file("png", Some(MAX_CLAN_LOGO_BYTES)), Ok(()));
    }

    #[test]
    fn a_renamed_non_image_is_reported_as_a_wrong_type() {
        let path = std::env::temp_dir().join(format!("mezon-fake-logo-{}.png", std::process::id()));
        std::fs::write(&path, b"not an image").expect("write temp file");
        let error = mezon_store::validate_clan_image_file(&path, MAX_CLAN_LOGO_BYTES)
            .expect_err("non-image bytes must fail");
        let _ = std::fs::remove_file(path);
        assert_eq!(LogoError::from_upload(&error), LogoError::UnsupportedType);
        assert_eq!(
            LogoError::from_upload("network timeout"),
            LogoError::UploadFailed
        );
    }

    #[gpui::test]
    fn a_rejected_logo_shows_a_popup_and_returns_to_the_modal(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Empty);
        let (shell, modal_id) = cx.update(|cx| {
            crate::router::Router::init(cx);
            let shell = Shell::init(cx);
            let modal = cx.new(|_| Empty);
            let modal_id = modal.entity_id();
            shell.update(cx, |shell, cx| shell.show_modal(modal.into(), cx));
            (shell, modal_id)
        });
        for error in [LogoError::TooLarge, LogoError::UnsupportedType] {
            error.show("en", window.into(), &mut cx.to_async());
            shell.read_with(cx, |shell, _| {
                assert!(shell.modal_view_id().is_some_and(|id| id != modal_id));
            });
            window
                .update(cx, |_, window, cx| {
                    shell.update(cx, |shell, cx| shell.dismiss_modal(window, cx));
                })
                .expect("window is open");
            shell.read_with(cx, |shell, _| {
                assert_eq!(shell.modal_view_id(), Some(modal_id));
            });
        }
    }

    fn open_details(cx: &mut TestAppContext) -> (Entity<CreateClanModal>, &mut VisualTestContext) {
        let (clan_list, settings) = cx.update(|cx| {
            mezon_theme::set_theme(mezon_theme::resolve_theme("dark"), cx);
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            mezon_store::RealtimeDispatch::init(api.clone(), cx);
            (ClanList::init(api, cx), cx.new(|_| Settings::default()))
        });
        let (modal, cx) = cx.add_window_view(|window, cx| {
            let mut modal = CreateClanModal::new(clan_list, settings, window, cx);
            modal.go_to_details(None, cx);
            modal.logo_url = Some("https://test.example/old.png".into());
            modal.validation = Validation::Validated;
            modal
        });
        cx.run_until_parked();
        (modal, cx)
    }

    fn click_logo(cx: &mut VisualTestContext) {
        let bounds = cx
            .debug_bounds("create-clan-logo")
            .expect("logo is rendered");
        cx.simulate_click(bounds.center(), Modifiers::default());
    }

    #[gpui::test]
    fn an_uploaded_logo_can_be_picked_again_and_survives_a_cancel(cx: &mut TestAppContext) {
        let (modal, cx) = open_details(cx);
        click_logo(cx);
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| None);
        cx.run_until_parked();
        modal.read_with(cx, |modal, _| {
            assert_eq!(
                modal.logo_url.as_deref(),
                Some("https://test.example/old.png")
            );
            assert!(modal.can_create());
        });
        click_logo(cx);
        assert!(cx.did_prompt_for_paths());
    }

    #[gpui::test]
    fn a_running_upload_blocks_creating_and_picking_until_going_back(cx: &mut TestAppContext) {
        let (modal, cx) = open_details(cx);
        modal.update(cx, |modal, cx| {
            modal.logo_uploading = true;
            modal._logo_task = Some(Task::ready(()));
            cx.notify();
        });
        cx.run_until_parked();
        click_logo(cx);
        assert!(!cx.did_prompt_for_paths());
        modal.update(cx, |modal, cx| {
            modal.create_clan(cx);
            assert!(!modal.creating);
        });
        modal.update_in(cx, |modal, window, cx| modal.go_back(window, cx));
        modal.read_with(cx, |modal, _| {
            assert!(!modal.logo_uploading);
            assert!(modal._logo_task.is_none());
            assert_eq!(modal.logo_url, None);
        });
    }

    #[gpui::test]
    fn the_invalid_name_error_waits_for_a_typed_name(cx: &mut TestAppContext) {
        let (modal, cx) = open_details(cx);
        modal.update_in(cx, |modal, window, cx| {
            modal.go_back(window, cx);
            modal.go_to_details(None, cx);
        });
        cx.run_until_parked();
        let validation = |cx: &mut VisualTestContext| {
            modal.read_with(cx, |modal, _| {
                assert_eq!(
                    modal.can_create(),
                    modal.validation == Validation::Validated
                );
                modal.validation
            })
        };
        assert_eq!(validation(cx), Validation::Empty);

        for (typed, expected) in [
            ("-clan", Validation::InvalidName),
            ("   ", Validation::InvalidName),
            ("My clan", Validation::Validated),
            ("", Validation::Empty),
        ] {
            modal.update_in(cx, |modal, window, cx| {
                modal
                    .name_input
                    .update(cx, |input, cx| input.set_value(typed, window, cx));
            });
            cx.run_until_parked();
            assert_eq!(validation(cx), expected, "{typed:?}");
        }
    }
}
