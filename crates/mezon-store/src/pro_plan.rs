use gpui::App;
use mmn_client::{CLAN_PRO_PLAN_ITEM_TYPE, USER_PRO_PLAN_ITEM_TYPE};
use serde::Deserialize;

use crate::account::AccountStore;
use crate::clan::ClanList;
use crate::config::{AppConfig, ProPlanConfig};
use crate::ids::ClanId;
use crate::wallet::SendTokenRequest;
use mmn_client::{ExtraInfo, TRANSFER_TYPE_UNLOCK_ITEM};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProPlanUnlockTarget {
    User,
    Clan(i64),
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct UnlockItemTokenAttribute {
    pub item_id: String,
    pub item_type: i64,
    #[serde(default)]
    pub source: String,
}

pub fn parse_unlock_item_token_attribute(raw: &str) -> Option<UnlockItemTokenAttribute> {
    if raw.trim().is_empty() {
        return None;
    }
    serde_json::from_str(raw).ok()
}

pub fn pro_plan_unlock_from_token(
    attr: &UnlockItemTokenAttribute,
    sender_id: i64,
    my_user_id: i64,
) -> Option<ProPlanUnlockTarget> {
    if sender_id != my_user_id {
        return None;
    }
    let item_id = attr.item_id.parse::<i64>().ok()?;
    match attr.item_type {
        t if t == i64::from(USER_PRO_PLAN_ITEM_TYPE) => {
            (item_id == my_user_id).then_some(ProPlanUnlockTarget::User)
        }
        t if t == i64::from(CLAN_PRO_PLAN_ITEM_TYPE) => Some(ProPlanUnlockTarget::Clan(item_id)),
        _ => None,
    }
}

pub fn build_unlock_pro_plan_request(
    target: ProPlanUnlockTarget,
    sender: String,
    sender_username: String,
    config: &ProPlanConfig,
) -> Result<SendTokenRequest, &'static str> {
    let (item_id, item_type, amount, ready) = match target {
        ProPlanUnlockTarget::User => (
            sender.clone(),
            USER_PRO_PLAN_ITEM_TYPE,
            config.user_price,
            config.user_purchase_ready(),
        ),
        ProPlanUnlockTarget::Clan(clan_id) => (
            clan_id.to_string(),
            CLAN_PRO_PLAN_ITEM_TYPE,
            config.clan_price,
            config.clan_purchase_ready(),
        ),
    };
    if !ready {
        return Err("Pro Plan is not configured");
    }
    let recipient_wallet = config.recipient_wallet.clone();
    if recipient_wallet.is_empty() {
        return Err("Pro Plan is not configured");
    }
    let extra_info = ExtraInfo {
        transfer_type: TRANSFER_TYPE_UNLOCK_ITEM.to_string(),
        item_id: Some(item_id),
        item_type: Some(item_type.to_string()),
        user_receiver_id: Some(recipient_wallet.clone()),
        user_sender_id: Some(sender.clone()),
        user_sender_username: Some(sender_username),
        ..Default::default()
    };
    Ok(SendTokenRequest {
        sender,
        recipient: recipient_wallet,
        amount,
        note: Some("unlock item".to_string()),
        extra_info: Some(extra_info),
        by_address: true,
    })
}

pub fn apply_pro_plan_unlock_locally(target: ProPlanUnlockTarget, cx: &mut App) {
    match target {
        ProPlanUnlockTarget::User => {
            if let Some(account) = AccountStore::try_global(cx) {
                account.update(cx, |store, cx| store.set_pro_plan_enabled(cx));
            }
        }
        ProPlanUnlockTarget::Clan(clan_id) => {
            if let Some(clans) = ClanList::try_global(cx) {
                clans.update(cx, |list, cx| {
                    list.set_pro_plan_enabled(ClanId(clan_id), cx)
                });
            }
        }
    }
}

pub fn try_apply_pro_plan_token_extra(
    extra_attribute: &str,
    sender_id: i64,
    my_user_id: i64,
    cx: &mut App,
) {
    let Some(attr) = parse_unlock_item_token_attribute(extra_attribute) else {
        return;
    };
    let Some(target) = pro_plan_unlock_from_token(&attr, sender_id, my_user_id) else {
        return;
    };
    apply_pro_plan_unlock_locally(target, cx);
}

pub fn purchase_amount(target: ProPlanUnlockTarget, config: &ProPlanConfig) -> Option<i64> {
    match target {
        ProPlanUnlockTarget::User if config.user_purchase_ready() => Some(config.user_price),
        ProPlanUnlockTarget::Clan(_) if config.clan_purchase_ready() => Some(config.clan_price),
        _ => None,
    }
}

pub fn purchase_ready(target: ProPlanUnlockTarget, cx: &App) -> bool {
    let Some(config) = AppConfig::try_global(cx) else {
        return false;
    };
    purchase_amount(target, &config.pro_plan).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_pro_unlock_matches_sender_and_item_id() {
        let attr = UnlockItemTokenAttribute {
            item_id: "42".into(),
            item_type: i64::from(USER_PRO_PLAN_ITEM_TYPE),
            source: String::new(),
        };
        assert_eq!(
            pro_plan_unlock_from_token(&attr, 42, 42),
            Some(ProPlanUnlockTarget::User)
        );
        assert_eq!(pro_plan_unlock_from_token(&attr, 42, 41), None);
        assert_eq!(pro_plan_unlock_from_token(&attr, 41, 42), None);
    }

    #[test]
    fn clan_pro_unlock_accepts_clan_item_id() {
        let attr = UnlockItemTokenAttribute {
            item_id: "99".into(),
            item_type: i64::from(CLAN_PRO_PLAN_ITEM_TYPE),
            source: String::new(),
        };
        assert_eq!(
            pro_plan_unlock_from_token(&attr, 7, 7),
            Some(ProPlanUnlockTarget::Clan(99))
        );
    }

    #[test]
    fn build_request_uses_unlock_item_transfer() {
        let wallet = mmn_client::address_from_user_id("treasury");
        let cfg = ProPlanConfig {
            recipient_wallet: wallet.clone(),
            user_price: 500,
            clan_price: 2_000_000,
        };
        let req = build_unlock_pro_plan_request(
            ProPlanUnlockTarget::Clan(88),
            "7".into(),
            "alice".into(),
            &cfg,
        )
        .expect("request");
        assert_eq!(req.amount, 2_000_000);
        assert_eq!(req.note.as_deref(), Some("unlock item"));
        assert!(req.by_address);
        assert_eq!(req.recipient, wallet);
        let extra = req.extra_info.expect("extra");
        assert_eq!(extra.transfer_type, TRANSFER_TYPE_UNLOCK_ITEM);
        assert_eq!(extra.item_id.as_deref(), Some("88"));
        assert_eq!(
            extra.item_type.as_deref(),
            Some(CLAN_PRO_PLAN_ITEM_TYPE.to_string().as_str())
        );
        assert_eq!(extra.user_receiver_id.as_deref(), Some(wallet.as_str()));
    }

    #[test]
    fn build_request_rejects_unconfigured_recipient_wallet() {
        let cfg = ProPlanConfig {
            recipient_wallet: String::new(),
            user_price: 500,
            clan_price: 500,
        };
        assert!(
            build_unlock_pro_plan_request(ProPlanUnlockTarget::User, "1".into(), "a".into(), &cfg,)
                .is_err()
        );
        let cfg = ProPlanConfig {
            recipient_wallet: "1767478432163172999".into(),
            user_price: 500,
            clan_price: 500,
        };
        assert!(
            build_unlock_pro_plan_request(ProPlanUnlockTarget::User, "1".into(), "a".into(), &cfg,)
                .is_err()
        );
    }
}
