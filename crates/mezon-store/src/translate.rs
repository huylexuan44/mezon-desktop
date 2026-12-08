use std::collections::HashMap;

use anyhow::Result;
use gpui::{App, AppContext, Context, Entity, EventEmitter, Global, SharedString, Task};
use mezon_client::translate::{
    DEFAULT_TRANSLATE_API_URL, TranslateAuth, TranslateResponse, translate_text,
};

use crate::config::AppConfig;
use crate::ids::MessageRef;

pub const MAX_TRANSLATION_ENTRIES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranslateLanguage {
    pub code: &'static str,
    pub label: &'static str,
}

pub const TRANSLATE_LANGUAGES: &[TranslateLanguage] = &[
    TranslateLanguage {
        code: "en",
        label: "English",
    },
    TranslateLanguage {
        code: "vi",
        label: "Tiếng Việt",
    },
    TranslateLanguage {
        code: "ja",
        label: "日本語",
    },
    TranslateLanguage {
        code: "ko",
        label: "한국어",
    },
    TranslateLanguage {
        code: "zh",
        label: "中文 (简体)",
    },
    TranslateLanguage {
        code: "zh-tw",
        label: "中文 (繁體)",
    },
    TranslateLanguage {
        code: "fr",
        label: "Français",
    },
    TranslateLanguage {
        code: "de",
        label: "Deutsch",
    },
    TranslateLanguage {
        code: "es",
        label: "Español",
    },
    TranslateLanguage {
        code: "pt",
        label: "Português",
    },
    TranslateLanguage {
        code: "it",
        label: "Italiano",
    },
    TranslateLanguage {
        code: "ru",
        label: "Русский",
    },
    TranslateLanguage {
        code: "Ukrainian",
        label: "Українська",
    },
    TranslateLanguage {
        code: "Polish",
        label: "Polski",
    },
    TranslateLanguage {
        code: "Dutch",
        label: "Nederlands",
    },
    TranslateLanguage {
        code: "Swedish",
        label: "Svenska",
    },
    TranslateLanguage {
        code: "Belarusian",
        label: "Беларуская",
    },
    TranslateLanguage {
        code: "Tatar",
        label: "Татарча",
    },
    TranslateLanguage {
        code: "th",
        label: "ไทย",
    },
    TranslateLanguage {
        code: "id",
        label: "Bahasa Indonesia",
    },
    TranslateLanguage {
        code: "ms",
        label: "Bahasa Melayu",
    },
    TranslateLanguage {
        code: "hi",
        label: "हिन्दी",
    },
    TranslateLanguage {
        code: "ar",
        label: "العربية",
    },
];

pub fn translate_language_label(code: &str) -> &str {
    let trimmed = code.trim();
    TRANSLATE_LANGUAGES
        .iter()
        .find(|lang| lang.code.eq_ignore_ascii_case(trimmed))
        .map_or(trimmed, |lang| lang.label)
}

pub fn map_app_locale_to_translate_lang(locale: &str) -> &'static str {
    match locale.trim().to_ascii_lowercase().as_str() {
        "en" | "en-us" | "en-gb" => "en",
        "vi" | "vi-vn" => "vi",
        "ru" => "ru",
        "ukr" | "uk" => "Ukrainian",
        "es" => "es",
        "tt" => "Tatar",
        "de" => "de",
        "it" => "it",
        "pt" | "pt-br" => "pt",
        "jpn" | "ja" | "jp" => "ja",
        "pl" => "Polish",
        "kr" | "ko" => "ko",
        "swe" | "sv" => "Swedish",
        "blr" | "be" => "Belarusian",
        "fr" => "fr",
        "nl" => "Dutch",
        "zh" | "zh-cn" => "zh",
        "zh-tw" => "zh-tw",
        "th" => "th",
        "id" => "id",
        "ms" => "ms",
        "hi" => "hi",
        "ar" => "ar",
        _ => "en",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslationStatus {
    Loading,
    Ready { translated_text: SharedString },
    Error(SharedString),
}

#[derive(Debug, Clone)]
pub struct MessageTranslationEntry {
    pub source_text: SharedString,
    pub target_lang: SharedString,
    pub status: TranslationStatus,
    pub visible: bool,
    pub showing_original: bool,
    pub request_id: u64,
    pub cache: HashMap<String, SharedString>,
    last_used: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslateEvent {
    Changed(MessageRef),
}

pub struct TranslateStore {
    api_url: String,
    entries: HashMap<MessageRef, MessageTranslationEntry>,
    tasks: HashMap<MessageRef, Task<()>>,
    next_request_id: u64,
    access_seq: u64,
}

struct GlobalTranslateStore(Entity<TranslateStore>);
impl Global for GlobalTranslateStore {}

impl EventEmitter<TranslateEvent> for TranslateStore {}

impl TranslateStore {
    pub fn init(cx: &mut App) -> Entity<Self> {
        let entity = cx.new(Self::new);
        cx.set_global(GlobalTranslateStore(entity.clone()));
        entity
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalTranslateStore>().0.clone()
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalTranslateStore>().map(|g| g.0.clone())
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let api_url = AppConfig::try_global(cx)
            .map(|config| config.translate_api_url.clone())
            .filter(|url| !url.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_TRANSLATE_API_URL.to_string());
        Self::with_api_url(api_url)
    }

    fn with_api_url(api_url: String) -> Self {
        Self {
            api_url,
            entries: HashMap::new(),
            tasks: HashMap::new(),
            next_request_id: 0,
            access_seq: 0,
        }
    }

    pub fn translate(
        &mut self,
        target: MessageRef,
        text: impl Into<SharedString>,
        target_lang: impl Into<SharedString>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let source_text: SharedString = text.into();
        let target_lang: SharedString = target_lang.into();
        let Some(request_id) =
            self.begin_translate(target, source_text.clone(), target_lang.clone(), force, cx)
        else {
            return;
        };

        let api_url = self.api_url.clone();
        let auth = resolve_translate_auth(cx);
        let req_text = source_text.to_string();
        let req_lang = target_lang.to_string();
        let task = cx.spawn(async move |this, cx| {
            let result = translate_text(&api_url, &req_text, &req_lang, auth.as_ref()).await;
            let _ = this.update(cx, |this, cx| {
                this.apply_result(target, request_id, &req_text, &req_lang, result, cx);
            });
        });
        self.tasks.insert(target, task);
    }

    fn begin_translate(
        &mut self,
        target: MessageRef,
        source_text: SharedString,
        target_lang: SharedString,
        force: bool,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        self.access_seq = self.access_seq.wrapping_add(1);
        let seq = self.access_seq;

        let mut preserved_cache = HashMap::new();
        if let Some(entry) = self.entries.get_mut(&target) {
            if entry.source_text == source_text {
                if !force {
                    if let Some(cached) = entry.cache.get(target_lang.as_str()).cloned() {
                        self.next_request_id = self.next_request_id.wrapping_add(1);
                        entry.target_lang = target_lang;
                        entry.status = TranslationStatus::Ready {
                            translated_text: cached,
                        };
                        entry.visible = true;
                        entry.showing_original = false;
                        entry.request_id = self.next_request_id;
                        entry.last_used = seq;
                        self.tasks.remove(&target);
                        cx.emit(TranslateEvent::Changed(target));
                        cx.notify();
                        return None;
                    }
                    if entry.target_lang == target_lang
                        && matches!(entry.status, TranslationStatus::Loading)
                    {
                        entry.visible = true;
                        entry.showing_original = false;
                        entry.last_used = seq;
                        cx.emit(TranslateEvent::Changed(target));
                        cx.notify();
                        return None;
                    }
                }
                preserved_cache = std::mem::take(&mut entry.cache);
            }
        } else {
            self.evict_if_needed();
        }

        self.next_request_id = self.next_request_id.wrapping_add(1);
        let request_id = self.next_request_id;
        self.entries.insert(
            target,
            MessageTranslationEntry {
                source_text,
                target_lang,
                status: TranslationStatus::Loading,
                visible: true,
                showing_original: false,
                request_id,
                cache: preserved_cache,
                last_used: seq,
            },
        );
        cx.emit(TranslateEvent::Changed(target));
        cx.notify();
        Some(request_id)
    }

    fn apply_result(
        &mut self,
        target: MessageRef,
        request_id: u64,
        req_text: &str,
        req_lang: &str,
        result: Result<TranslateResponse>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.entries.get_mut(&target) else {
            return;
        };
        if entry.request_id != request_id || entry.source_text.as_ref() != req_text {
            return;
        }
        self.tasks.remove(&target);
        match result {
            Ok(response) => {
                let translated: SharedString = response.translated_text.into();
                entry.cache.insert(req_lang.to_string(), translated.clone());
                entry.status = TranslationStatus::Ready {
                    translated_text: translated,
                };
            }
            Err(err) => {
                tracing::warn!("message translation failed for {target:?}: {err}");
                entry.status = TranslationStatus::Error(err.to_string().into());
            }
        }
        cx.emit(TranslateEvent::Changed(target));
        cx.notify();
    }

    pub fn set_showing_original(
        &mut self,
        target: MessageRef,
        showing_original: bool,
        cx: &mut Context<Self>,
    ) {
        self.access_seq = self.access_seq.wrapping_add(1);
        let seq = self.access_seq;
        if let Some(entry) = self.entries.get_mut(&target)
            && entry.visible
            && entry.showing_original != showing_original
        {
            entry.showing_original = showing_original;
            entry.last_used = seq;
            cx.emit(TranslateEvent::Changed(target));
            cx.notify();
        }
    }

    pub fn hide(&mut self, target: MessageRef, cx: &mut Context<Self>) {
        if let Some(entry) = self.entries.get_mut(&target)
            && entry.visible
        {
            entry.visible = false;
            entry.showing_original = false;
            cx.emit(TranslateEvent::Changed(target));
            cx.notify();
        }
    }

    pub fn clear(&mut self, target: MessageRef, cx: &mut Context<Self>) {
        self.tasks.remove(&target);
        if self.entries.remove(&target).is_some() {
            cx.emit(TranslateEvent::Changed(target));
            cx.notify();
        }
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.entries.clear();
        self.tasks.clear();
        self.next_request_id = 0;
        self.access_seq = 0;
        cx.notify();
    }

    pub fn visible_for(
        &self,
        target: MessageRef,
        current_text: &str,
    ) -> Option<&MessageTranslationEntry> {
        self.entries
            .get(&target)
            .filter(|entry| entry.visible && entry.source_text.as_ref() == current_text)
    }

    /// Returns the translated text to render in place of the message body when
    /// the translation is visible, ready, matches `current_text`, and not toggled
    /// back to the original message.
    pub fn active_translation_for(
        &self,
        target: MessageRef,
        current_text: &str,
    ) -> Option<SharedString> {
        let entry = self.visible_for(target, current_text)?;
        if entry.showing_original {
            return None;
        }
        match &entry.status {
            TranslationStatus::Ready { translated_text } => Some(translated_text.clone()),
            TranslationStatus::Loading | TranslationStatus::Error(_) => None,
        }
    }

    fn evict_if_needed(&mut self) {
        while self.entries.len() >= MAX_TRANSLATION_ENTRIES {
            // Prefer evicting hidden entries before visible ones, oldest last_used first.
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| (entry.visible, entry.last_used))
                .map(|(key, _)| *key);
            let Some(victim) = victim else {
                break;
            };
            self.entries.remove(&victim);
            self.tasks.remove(&victim);
        }
    }
}

fn resolve_translate_auth(cx: &App) -> Option<TranslateAuth> {
    let login = crate::login::LoginStore::try_global(cx)?;
    let auth_state = login.read(cx).auth_state();
    match auth_state.read(cx) {
        crate::AuthState::Authenticated(session) | crate::AuthState::Connecting(session) => {
            let creds = TranslateAuth::from_session(session);
            creds.primary_bearer().is_some().then_some(creds)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{ChannelId, MessageId};

    fn sample_ref(id: i64) -> MessageRef {
        MessageRef::new(ChannelId(10), MessageId(id))
    }

    fn ok_response(text: &str, target_lang: &str) -> Result<TranslateResponse> {
        Ok(TranslateResponse {
            translated_text: text.to_string(),
            source_lang: "auto".to_string(),
            target_lang: target_lang.to_string(),
            model: "test".to_string(),
            latency_ms: 12.0,
        })
    }

    #[test]
    fn maps_all_mezon_locales_to_translate_languages() {
        let cases = [
            ("en", "en"),
            ("vi", "vi"),
            ("ru", "ru"),
            ("ukr", "Ukrainian"),
            ("es", "es"),
            ("tt", "Tatar"),
            ("de", "de"),
            ("it", "it"),
            ("pt", "pt"),
            ("jpn", "ja"),
            ("pl", "Polish"),
            ("kr", "ko"),
            ("swe", "Swedish"),
            ("blr", "Belarusian"),
            ("fr", "fr"),
            ("nl", "Dutch"),
            ("  JPN ", "ja"),
            ("unknown", "en"),
            ("", "en"),
        ];
        for (locale, expected) in cases {
            let mapped = map_app_locale_to_translate_lang(locale);
            assert_eq!(mapped, expected, "locale {locale:?}");
            assert!(
                TRANSLATE_LANGUAGES
                    .iter()
                    .any(|lang| lang.code.eq_ignore_ascii_case(mapped)),
                "mapped language {mapped:?} for locale {locale:?} must be in TRANSLATE_LANGUAGES"
            );
        }
    }

    #[test]
    fn resolves_language_labels() {
        assert_eq!(translate_language_label("en"), "English");
        assert_eq!(translate_language_label("vi"), "Tiếng Việt");
        assert_eq!(translate_language_label("zh-tw"), "中文 (繁體)");
        assert_eq!(translate_language_label("Ukrainian"), "Українська");
        assert_eq!(translate_language_label("Polish"), "Polski");
        assert_eq!(translate_language_label("Esperanto"), "Esperanto");
    }

    #[gpui::test]
    fn cache_hit_serves_immediately_and_invalidates_on_text_change(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let store = TranslateStore::init(cx);
            assert!(TranslateStore::try_global(cx).is_some());
            let target = sample_ref(1);

            store.update(cx, |store, cx| {
                let req_id = store
                    .begin_translate(target, "Hello".into(), "vi".into(), false, cx)
                    .expect("fresh translation requests network call");
                store.apply_result(
                    target,
                    req_id,
                    "Hello",
                    "vi",
                    ok_response("Xin chào", "vi"),
                    cx,
                );
                assert_eq!(
                    store.visible_for(target, "Hello").map(|e| &e.status),
                    Some(&TranslationStatus::Ready {
                        translated_text: "Xin chào".into()
                    })
                );

                // Hiding keeps cache intact; re-translating serves from cache without Loading.
                store.hide(target, cx);
                assert!(store.visible_for(target, "Hello").is_none());

                assert!(
                    store
                        .begin_translate(target, "Hello".into(), "vi".into(), false, cx)
                        .is_none()
                );
                assert_eq!(
                    store.visible_for(target, "Hello").map(|e| &e.status),
                    Some(&TranslationStatus::Ready {
                        translated_text: "Xin chào".into()
                    })
                );

                // Edited message text hides stale translation and invalidates cache.
                assert!(store.visible_for(target, "Hello edited").is_none());
                assert!(
                    store
                        .begin_translate(target, "Hello edited".into(), "vi".into(), false, cx)
                        .is_some()
                );
                assert_eq!(
                    store.visible_for(target, "Hello edited").map(|e| &e.status),
                    Some(&TranslationStatus::Loading)
                );
                assert!(store.entries[&target].cache.is_empty());
            });
        });
    }

    #[gpui::test]
    fn ignores_stale_request_responses_and_supports_force_retry(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let store = cx.new(|_| TranslateStore::with_api_url("http://127.0.0.1:9".into()));
            let target = sample_ref(2);

            store.update(cx, |store, cx| {
                let first_req = store
                    .begin_translate(target, "Good morning".into(), "vi".into(), false, cx)
                    .unwrap();
                let second_req = store
                    .begin_translate(target, "Good morning".into(), "ja".into(), false, cx)
                    .unwrap();
                assert_ne!(first_req, second_req);

                // Stale first response must be ignored.
                store.apply_result(
                    target,
                    first_req,
                    "Good morning",
                    "vi",
                    ok_response("Chào buổi sáng", "vi"),
                    cx,
                );
                assert_eq!(
                    store.visible_for(target, "Good morning").map(|e| &e.status),
                    Some(&TranslationStatus::Loading)
                );

                // Current response applies cleanly.
                store.apply_result(
                    target,
                    second_req,
                    "Good morning",
                    "ja",
                    ok_response("おはようございます", "ja"),
                    cx,
                );
                assert_eq!(
                    store.visible_for(target, "Good morning").map(|e| &e.status),
                    Some(&TranslationStatus::Ready {
                        translated_text: "おはようございます".into()
                    })
                );

                // Force bypasses cache and re-enters Loading.
                assert!(
                    store
                        .begin_translate(target, "Good morning".into(), "ja".into(), true, cx)
                        .is_some()
                );
                assert_eq!(
                    store.visible_for(target, "Good morning").map(|e| &e.status),
                    Some(&TranslationStatus::Loading)
                );
            });
        });
    }

    #[gpui::test]
    fn caps_entries_at_max_limit(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let store = cx.new(|_| TranslateStore::with_api_url("http://127.0.0.1:9".into()));

            store.update(cx, |store, cx| {
                for i in 0..(MAX_TRANSLATION_ENTRIES + 10) {
                    let target = sample_ref(i as i64 + 1);
                    store.begin_translate(target, "msg".into(), "vi".into(), false, cx);
                    if i == 0 {
                        store.hide(target, cx);
                    }
                }
                assert_eq!(store.entries.len(), MAX_TRANSLATION_ENTRIES);
                assert!(!store.entries.contains_key(&sample_ref(1)));
            });
        });
    }

    #[gpui::test]
    fn show_original_toggle_switches_active_in_place_translation(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let store = cx.new(|_| TranslateStore::with_api_url("http://127.0.0.1:9".into()));
            let target = sample_ref(3);

            store.update(cx, |store, cx| {
                let req_id = store
                    .begin_translate(target, "Hello".into(), "vi".into(), false, cx)
                    .unwrap();
                // Loading keeps original visible in place.
                assert_eq!(store.active_translation_for(target, "Hello"), None);

                store.apply_result(
                    target,
                    req_id,
                    "Hello",
                    "vi",
                    ok_response("Xin chào", "vi"),
                    cx,
                );
                assert_eq!(
                    store.active_translation_for(target, "Hello"),
                    Some("Xin chào".into())
                );

                // Toggling to Show original restores original while keeping footer visible.
                store.set_showing_original(target, true, cx);
                assert!(store.visible_for(target, "Hello").is_some());
                assert_eq!(store.active_translation_for(target, "Hello"), None);

                // Toggling back restores translated text immediately.
                store.set_showing_original(target, false, cx);
                assert_eq!(
                    store.active_translation_for(target, "Hello"),
                    Some("Xin chào".into())
                );

                // Switching language while viewing original re-shows translated view.
                store.set_showing_original(target, true, cx);
                assert!(
                    store
                        .begin_translate(target, "Hello".into(), "vi".into(), false, cx)
                        .is_none()
                );
                assert_eq!(
                    store.active_translation_for(target, "Hello"),
                    Some("Xin chào".into())
                );
            });
        });
    }

    #[gpui::test]
    fn clear_only_removes_matching_channel_and_message_ref(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let store = cx.new(|_| TranslateStore::with_api_url("http://127.0.0.1:9".into()));
            let chan_a = MessageRef::new(ChannelId(10), MessageId(42));
            let chan_b = MessageRef::new(ChannelId(20), MessageId(42));

            store.update(cx, |store, cx| {
                let req_a = store
                    .begin_translate(chan_a, "Hello".into(), "vi".into(), false, cx)
                    .unwrap();
                store.apply_result(chan_a, req_a, "Hello", "vi", ok_response("A", "vi"), cx);

                let req_b = store
                    .begin_translate(chan_b, "Hello".into(), "vi".into(), false, cx)
                    .unwrap();
                store.apply_result(chan_b, req_b, "Hello", "vi", ok_response("B", "vi"), cx);

                store.clear(chan_a, cx);

                assert!(store.visible_for(chan_a, "Hello").is_none());
                assert_eq!(
                    store.active_translation_for(chan_b, "Hello"),
                    Some("B".into())
                );
            });
        });
    }

    #[gpui::test]
    fn reset_all_user_stores_clears_translate_store(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let store = TranslateStore::init(cx);
            let target = sample_ref(99);

            store.update(cx, |store, cx| {
                let req = store
                    .begin_translate(target, "Secret message".into(), "vi".into(), false, cx)
                    .unwrap();
                store.apply_result(
                    target,
                    req,
                    "Secret message",
                    "vi",
                    ok_response("Tin nhắn bí mật", "vi"),
                    cx,
                );
                assert!(store.visible_for(target, "Secret message").is_some());
            });

            crate::login::LoginStore::reset_all_user_stores(cx);

            store.read_with(cx, |store, _| {
                assert!(store.entries.is_empty());
                assert!(store.tasks.is_empty());
                assert_eq!(store.next_request_id, 0);
                assert_eq!(store.access_seq, 0);
                assert!(store.visible_for(target, "Secret message").is_none());
            });
        });
    }
}
