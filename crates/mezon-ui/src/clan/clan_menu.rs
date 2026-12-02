use std::rc::Rc;

use gpui::{
    App, ClickEvent, Entity, FontWeight, MouseDownEvent, Pixels, SharedString, WeakEntity, Window,
    deferred, div, prelude::*, px, white,
};

use mezon_store::{
    ChannelList, ClanId, PERMISSION_CLAN_OWNER, PermissionStore, ProPlanUnlockTarget,
};

use crate::app::shell::Shell;
use crate::clan::create_category_modal::CreateCategoryModal;
use crate::clan::invite_people_modal::open_invite_people_modal;
use crate::components::primitives::{Icon, IconName, Switch, h_flex, v_flex};
use crate::theme::ActiveTheme;

type MenuHandler = Rc<dyn Fn(&mut Window, &mut App) + 'static>;
type DismissHandler = Rc<dyn Fn(&mut Window, &mut App) + 'static>;
type ToggleHandler = Rc<dyn Fn(bool, &mut Window, &mut App) + 'static>;

enum ClanMenuItem {
    Action {
        label: SharedString,
        icon: Option<IconName>,
        danger: bool,
        disabled: bool,
        promo: bool,
        on_click: MenuHandler,
    },
    Toggle {
        label: SharedString,
        checked: bool,
        on_toggle: ToggleHandler,
    },
}

#[derive(IntoElement, Default)]
pub struct ClanMenuDropdown {
    items: Vec<ClanMenuItem>,
    on_dismiss: Option<DismissHandler>,
}

impl ClanMenuDropdown {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            on_dismiss: None,
        }
    }

    pub fn on_dismiss(mut self, on_dismiss: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(on_dismiss));
        self
    }

    pub fn item(
        mut self,
        label: impl Into<SharedString>,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.items.push(ClanMenuItem::Action {
            label: label.into(),
            icon: None,
            danger: false,
            disabled: false,
            promo: false,
            on_click: Rc::new(on_click),
        });
        self
    }

    pub fn item_icon(
        mut self,
        label: impl Into<SharedString>,
        icon: IconName,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.items.push(ClanMenuItem::Action {
            label: label.into(),
            icon: Some(icon),
            danger: false,
            disabled: false,
            promo: false,
            on_click: Rc::new(on_click),
        });
        self
    }

    pub fn danger_item_icon(
        mut self,
        label: impl Into<SharedString>,
        icon: IconName,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.items.push(ClanMenuItem::Action {
            label: label.into(),
            icon: Some(icon),
            danger: true,
            disabled: false,
            promo: false,
            on_click: Rc::new(on_click),
        });
        self
    }

    pub fn disabled_item(
        mut self,
        label: impl Into<SharedString>,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.items.push(ClanMenuItem::Action {
            label: label.into(),
            icon: None,
            danger: false,
            disabled: true,
            promo: false,
            on_click: Rc::new(on_click),
        });
        self
    }

    pub fn promo_item_icon(
        mut self,
        label: impl Into<SharedString>,
        icon: IconName,
        disabled: bool,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.items.push(ClanMenuItem::Action {
            label: label.into(),
            icon: Some(icon),
            danger: false,
            disabled,
            promo: true,
            on_click: Rc::new(on_click),
        });
        self
    }

    pub fn toggle(
        mut self,
        label: impl Into<SharedString>,
        checked: bool,
        on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.items.push(ClanMenuItem::Toggle {
            label: label.into(),
            checked,
            on_toggle: Rc::new(on_toggle),
        });
        self
    }
}

impl RenderOnce for ClanMenuDropdown {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let tokens = &theme.tokens;
        let bg = tokens.bg_theme_contexify;
        let border = tokens.border_primary;
        let text = tokens.text_theme_primary;
        let hover = tokens.bg_item_hover;
        let danger = theme.danger_text;
        let muted = theme.text_secondary;
        let dismiss = self.on_dismiss.clone();

        let mut panel = v_flex()
            .w(px(250.))
            .p(px(8.))
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(bg)
            .shadow_lg()
            .occlude();

        if let Some(dismiss) = dismiss.clone() {
            panel = panel.on_mouse_down_out(move |_: &MouseDownEvent, window, cx| {
                dismiss(window, cx);
            });
        }

        for (index, item) in self.items.into_iter().enumerate() {
            match item {
                ClanMenuItem::Action {
                    label,
                    icon,
                    danger: is_danger,
                    disabled,
                    promo,
                    on_click,
                } => {
                    let dismiss = dismiss.clone();
                    let mut row = h_flex()
                        .id(("clan-menu-item", index))
                        .w_full()
                        .items_center()
                        .justify_between()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(4.))
                        .text_sm()
                        .font_weight(if promo {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        });
                    row = if promo {
                        row.text_color(white())
                    } else if is_danger {
                        row.text_color(danger)
                    } else {
                        row.text_color(text)
                    };
                    let row = row
                        .when(promo, |el| {
                            el.bg(crate::theme::update_banner_background(false)).when(
                                !disabled,
                                |el| {
                                    el.hover(|s| s.bg(crate::theme::update_banner_background(true)))
                                },
                            )
                        })
                        .when(!promo && !disabled, |el| {
                            el.cursor_pointer().hover(|s| s.bg(hover))
                        })
                        .when(disabled && promo, |el| el.opacity(0.5))
                        .when(!disabled, |el| el.cursor_pointer())
                        .child(label)
                        .when_some(icon, |row, icon| {
                            if promo {
                                row.child(Icon::new(icon).size(px(18.)).text_color(white()))
                            } else if is_danger {
                                row.child(Icon::new(icon).size(px(18.)).text_color(danger))
                            } else {
                                row.child(Icon::new(icon).size(px(18.)).text_color(muted))
                            }
                        });

                    panel = panel.child(if disabled {
                        row
                    } else {
                        row.on_click(move |_: &ClickEvent, window, cx| {
                            on_click(window, cx);
                            if let Some(dismiss) = &dismiss {
                                dismiss(window, cx);
                            }
                        })
                    });
                }
                ClanMenuItem::Toggle {
                    label,
                    checked,
                    on_toggle,
                } => {
                    panel = panel.child(
                        h_flex()
                            .id(("clan-menu-toggle", index))
                            .w_full()
                            .items_center()
                            .justify_between()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(4.))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(text)
                                    .child(label),
                            )
                            .child(
                                Switch::new(("clan-menu-switch", index))
                                    .checked(checked)
                                    .on_click(move |next, window, cx| on_toggle(*next, window, cx)),
                            ),
                    );
                }
            }
        }

        panel
    }
}

pub fn clan_menu_overlay(menu: ClanMenuDropdown, top: Pixels, left: Pixels) -> impl IntoElement {
    deferred(div().absolute().top(top).left(left).child(menu))
}

pub fn can_leave_clan(clan_id: ClanId, cx: &App) -> bool {
    !PermissionStore::try_global(cx).is_some_and(|store| {
        store
            .read(cx)
            .check_permission(clan_id, PERMISSION_CLAN_OWNER, cx)
    })
}

fn clan_pro_menu_label_key(clan_pro_plan: bool) -> &'static str {
    if clan_pro_plan {
        "clanMenu.modalPanel.clanIsPro"
    } else {
        "common.upgradeProPlan"
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_clan_menu(
    sidebar: WeakEntity<crate::sidebar::channel_sidebar::ChannelSidebar>,
    channel_list: Entity<ChannelList>,
    clan_id: ClanId,
    clan_name: String,
    clan_avatar_url: String,
    locale: &str,
    show_empty_categories: bool,
    can_create_category: bool,
    can_leave: bool,
    clan_pro_plan: bool,
    is_clan_owner: bool,
) -> ClanMenuDropdown {
    let t = |key: &'static str| mezon_i18n::t(locale, key).to_string();
    let locale_owned = locale.to_string();
    let clan_name_for_noti = clan_name.clone();

    let mut menu = ClanMenuDropdown::new().on_dismiss(move |_window, cx| {
        if let Some(view) = sidebar.upgrade() {
            view.update(cx, |this, cx| this.dismiss_clan_menu(cx));
        }
    });

    if can_create_category {
        let channel_list_create = channel_list.clone();
        let modal_locale = locale_owned.clone();
        menu = menu.item_icon(
            t("clanMenu.modalPanel.createCategory"),
            IconName::FolderAdd,
            move |window, cx| {
                let modal = cx.new(|cx| {
                    CreateCategoryModal::new(
                        clan_id,
                        channel_list_create.clone(),
                        modal_locale.clone(),
                        window,
                        cx,
                    )
                });
                Shell::global(cx).update(cx, |shell, cx| shell.show_modal(modal.into(), cx));
            },
        );
    }

    let channel_list_mark = channel_list.clone();
    menu = menu.item(t("clanMenu.modalPanel.markAsRead"), move |_window, cx| {
        channel_list_mark.update(cx, |list, cx| list.mark_clan_as_read(clan_id, cx));
    });

    let invite_label = t("clanMenu.modalPanel.invitePeople");
    let invite_locale = locale_owned.clone();
    menu = menu.item_icon(
        invite_label.clone(),
        IconName::UserPlus,
        move |window, cx| {
            open_invite_people_modal(
                clan_id,
                clan_name.clone(),
                clan_avatar_url.clone(),
                invite_locale.clone(),
                window,
                cx,
            );
        },
    );

    let settings_label = t("clanMenu.modalPanel.clanSettings");
    let settings_clan_id = clan_id;
    menu = menu.item_icon(settings_label, IconName::Settings, move |_window, cx| {
        PermissionStore::global(cx).update(cx, |store, cx| {
            store.load_clan_permissions(settings_clan_id, cx);
        });
        let page = {
            let perms = PermissionStore::global(cx)
                .read(cx)
                .clan_settings_permissions(settings_clan_id, cx);
            crate::clan::settings::ClanSettingsPage::default_for_permissions(perms)
        };
        crate::router::navigate(
            cx,
            crate::router::Route::ClanSettings {
                clan_id: settings_clan_id,
                page,
            },
        );
    });

    let notification_label = t("clanMenu.modalPanel.notificationSettings");
    let notif_clan_name = clan_name_for_noti;
    let notif_channel_list = channel_list.clone();
    menu = menu.item_icon(notification_label, IconName::Bell, move |window, cx| {
        let Some(settings) = mezon_store::Settings::try_global(cx) else {
            return;
        };
        let clan_name = notif_clan_name.clone();
        let channel_list = notif_channel_list.clone();
        let modal = cx.new(|cx| {
            crate::chat::notification_setting_modal::NotificationSettingModal::new(
                clan_id,
                clan_name,
                settings,
                channel_list,
                window,
                cx,
            )
        });
        Shell::global(cx).update(cx, |shell, cx| shell.show_modal(modal.into(), cx));
    });

    let channel_list_toggle = channel_list.clone();
    menu = menu.toggle(
        t("clanMenu.modalPanel.showEmptyCategories"),
        show_empty_categories,
        move |show, _window, cx| {
            channel_list_toggle.update(cx, |list, cx| {
                list.set_show_empty_category(clan_id, show, cx);
            });
        },
    );

    if can_leave {
        let leave_locale = locale_owned.clone();
        menu = menu.danger_item_icon(
            t("clanMenu.modalPanel.leaveClan"),
            IconName::Leave,
            move |window, cx| {
                Shell::global(cx).update(cx, |shell, cx| {
                    shell.confirm_leave_clan(clan_id, &leave_locale, window, cx);
                });
            },
        );
    }

    if is_clan_owner {
        let pro_label = t(clan_pro_menu_label_key(clan_pro_plan));
        let pro_locale = locale_owned;
        let pro_clan_id = clan_id.0;
        let pro_icon = if clan_pro_plan {
            IconName::Lock
        } else {
            IconName::Unlock
        };
        menu = menu.promo_item_icon(pro_label, pro_icon, clan_pro_plan, move |window, cx| {
            Shell::global(cx).update(cx, |shell, cx| {
                shell.begin_pro_plan_purchase(
                    ProPlanUnlockTarget::Clan(pro_clan_id),
                    &pro_locale,
                    window,
                    cx,
                );
            });
        });
    }

    menu
}

#[cfg(test)]
mod tests {
    use super::clan_pro_menu_label_key;

    #[test]
    fn clan_pro_menu_label_says_clan_is_pro_once_upgraded() {
        assert_eq!(
            clan_pro_menu_label_key(true),
            "clanMenu.modalPanel.clanIsPro"
        );
        assert_eq!(clan_pro_menu_label_key(false), "common.upgradeProPlan");
    }

    #[test]
    fn clan_is_pro_label_exists_in_english_and_vietnamese() {
        let key = clan_pro_menu_label_key(true);
        assert_eq!(mezon_i18n::t("en", key), "Your Clan is now Pro!");
        assert_eq!(mezon_i18n::t("vi", key), "Clan đã được nâng cấp!");
    }
}
