use serde::{Deserialize, Serialize};

use crate::{Settings, schedule_settings_save};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const SNOOZE_DAYS: [i64; 3] = [1, 1, 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingContact {
    Email,
    Phone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactLinkSnooze {
    pub user_id: i64,
    pub contact: MissingContact,
    pub closed_count: u32,
    pub next_at_ms: i64,
}

pub fn missing_contact(email: Option<&str>, phone_number: Option<&str>) -> Option<MissingContact> {
    let is_blank = |value: Option<&str>| value.is_none_or(|value| value.trim().is_empty());
    if is_blank(email) {
        Some(MissingContact::Email)
    } else if is_blank(phone_number) {
        Some(MissingContact::Phone)
    } else {
        None
    }
}

pub fn contact_link_now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl Settings {
    pub fn due_contact_link(
        &self,
        user_id: i64,
        email: Option<&str>,
        phone_number: Option<&str>,
        now_ms: i64,
    ) -> Option<MissingContact> {
        if user_id == 0 {
            return None;
        }
        let missing = missing_contact(email, phone_number)?;
        let next_at_ms = self
            .contact_link_snoozes
            .iter()
            .find(|snooze| snooze.user_id == user_id && snooze.contact == missing)
            .map_or(0, |snooze| snooze.next_at_ms);
        (now_ms >= next_at_ms).then_some(missing)
    }

    pub fn snooze_contact_link(&mut self, user_id: i64, contact: MissingContact, now_ms: i64) {
        if user_id == 0 {
            return;
        }
        let closed_count = self
            .contact_link_snoozes
            .iter()
            .find(|snooze| snooze.user_id == user_id && snooze.contact == contact)
            .map_or(0, |snooze| snooze.closed_count)
            .saturating_add(1);
        let step = (closed_count as usize)
            .saturating_sub(1)
            .min(SNOOZE_DAYS.len() - 1);
        self.contact_link_snoozes
            .retain(|snooze| !(snooze.user_id == user_id && snooze.contact == contact));
        self.contact_link_snoozes.push(ContactLinkSnooze {
            user_id,
            contact,
            closed_count,
            next_at_ms: now_ms.saturating_add(SNOOZE_DAYS[step] * DAY_MS),
        });
    }

    pub fn clear_contact_link_snoozes(&mut self) -> bool {
        if self.contact_link_snoozes.is_empty() {
            return false;
        }
        self.contact_link_snoozes.clear();
        true
    }
}

pub fn clear_contact_link_snoozes(cx: &mut gpui::App) {
    let Some(settings) = Settings::try_global(cx) else {
        return;
    };
    let changed = settings.update(cx, |settings, cx| {
        let changed = settings.clear_contact_link_snoozes();
        if changed {
            cx.notify();
        }
        changed
    });
    if changed {
        schedule_settings_save(&settings, cx);
    }
}
