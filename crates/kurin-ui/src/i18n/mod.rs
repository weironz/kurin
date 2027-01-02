pub mod en;
pub mod zh_cn;

use std::sync::atomic::{AtomicU8, Ordering};

use dioxus::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    ZhCn,
    En,
}

impl Locale {
    pub fn as_str(self) -> &'static str {
        match self {
            Locale::ZhCn => "zh-CN",
            Locale::En => "en",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim() {
            "zh-CN" | "zh-cn" | "zh_CN" | "zh" => Some(Locale::ZhCn),
            "en" | "en-US" | "en_US" | "en-us" => Some(Locale::En),
            _ => None,
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Locale::ZhCn => 0,
            Locale::En => 1,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Locale::En,
            _ => Locale::ZhCn,
        }
    }
}

static LOCALE_MIRROR: AtomicU8 = AtomicU8::new(0);
static LOCALE_SIGNAL: GlobalSignal<Locale> = Signal::global(load_initial_locale);

fn load_initial_locale() -> Locale {
    let locale = crate::platform::load_locale()
        .as_deref()
        .and_then(Locale::from_str)
        .unwrap_or(Locale::ZhCn);
    LOCALE_MIRROR.store(locale.to_u8(), Ordering::Relaxed);
    locale
}

/// Initialize the locale context from persisted platform storage. Call once near the root `App`.
pub fn init_locale_context() {
    use_hook(|| {
        let locale = load_initial_locale();
        *LOCALE_SIGNAL.write() = locale;
    });
}

/// Subscribe to the active locale inside a Dioxus component.
pub fn use_locale() -> Locale {
    *LOCALE_SIGNAL.read()
}

/// Read the active locale without subscribing (safe outside Dioxus components and in unit tests).
pub fn current_locale() -> Locale {
    Locale::from_u8(LOCALE_MIRROR.load(Ordering::Relaxed))
}

/// Switch the active locale, persist it via platform storage, and notify reactive subscribers.
pub fn set_locale(locale: Locale) {
    LOCALE_MIRROR.store(locale.to_u8(), Ordering::Relaxed);
    crate::platform::save_locale(locale.as_str());
    if dioxus::core::Runtime::try_current().is_some() {
        *LOCALE_SIGNAL.write() = locale;
    }
}

fn lookup_for(locale: Locale, key: &str) -> Option<&'static str> {
    match locale {
        Locale::ZhCn => zh_cn::lookup(key),
        Locale::En => en::lookup(key).or_else(|| zh_cn::lookup(key)),
    }
}

/// Translate `key` using the active locale, falling back to `zh-CN` and then `key`.
pub fn t(key: &str) -> String {
    let locale = if dioxus::core::Runtime::try_current()
        .and_then(|rt| rt.try_current_scope_id())
        .is_some()
    {
        *LOCALE_SIGNAL.read()
    } else {
        current_locale()
    };
    lookup_for(locale, key).unwrap_or(key).to_string()
}

/// Translate `key` and replace `{name}` placeholders with `vars`.
pub fn t_vars(key: &str, vars: &[(&str, &str)]) -> String {
    let mut text = t(key);
    for (name, val) in vars {
        text = text.replace(&format!("{{{name}}}"), val);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn extract_placeholders(s: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut rest = s;
        while let Some(start) = rest.find('{') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('}') else {
                break;
            };
            let name = &after[..end];
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                out.insert(name.to_string());
            }
            rest = &after[end + 1..];
        }
        out
    }

    #[test]
    fn key_set_parity_between_zh_cn_and_en() {
        let zh_keys: BTreeSet<&str> = zh_cn::ENTRIES.iter().map(|(k, _)| *k).collect();
        let en_keys: BTreeSet<&str> = en::ENTRIES.iter().map(|(k, _)| *k).collect();

        assert_eq!(
            zh_keys.len(),
            zh_cn::ENTRIES.len(),
            "duplicate keys in zh_cn"
        );
        assert_eq!(en_keys.len(), en::ENTRIES.len(), "duplicate keys in en");

        let only_zh: Vec<&&str> = zh_keys.difference(&en_keys).collect();
        let only_en: Vec<&&str> = en_keys.difference(&zh_keys).collect();
        assert!(only_zh.is_empty(), "keys missing in en: {only_zh:?}");
        assert!(only_en.is_empty(), "keys missing in zh_cn: {only_en:?}");
        assert!(zh_keys.len() >= 596);
        assert!(zh_keys.contains("login.serverUrl"));
        assert!(zh_keys.contains("login.serverUrlPlaceholder"));
        assert!(zh_keys.contains("login.tokenHintDesktop"));
    }

    #[test]
    fn placeholder_parity_for_every_key() {
        let en_map: BTreeMap<&str, &str> = en::ENTRIES.iter().copied().collect();
        for (k, zh_val) in zh_cn::ENTRIES {
            let en_val = en_map.get(k).expect("key parity already verified");
            let zh_ph = extract_placeholders(zh_val);
            let en_ph = extract_placeholders(en_val);
            assert_eq!(
                zh_ph, en_ph,
                "placeholder mismatch for key '{k}': zh={zh_ph:?} vs en={en_ph:?}"
            );
        }
    }

    #[test]
    fn t_vars_interpolates_placeholders() {
        set_locale(Locale::En);
        assert_eq!(
            t_vars("addons.card.upgradeFrom", &[("from", "1.0.0")]),
            "Installed 1.0.0, upgrade available"
        );
        assert_eq!(
            t_vars(
                "operationDetail.grid.cellTitle",
                &[
                    ("stage", "bootstrap"),
                    ("node", "cp-1"),
                    ("n", "3"),
                    ("state", "Done")
                ],
            ),
            "bootstrap @ cp-1: 3 tasks (Done)"
        );
        set_locale(Locale::ZhCn);
        assert_eq!(
            t_vars("addons.card.upgradeFrom", &[("from", "1.0.0")]),
            "已装 1.0.0，可升级"
        );
        assert_eq!(t("nonexistent.key"), "nonexistent.key");
    }

    #[test]
    fn locale_round_trip() {
        assert_eq!(Locale::from_str("zh-CN"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_str("zh"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_str("en"), Some(Locale::En));
        assert_eq!(Locale::from_str("en-US"), Some(Locale::En));
        assert_eq!(Locale::from_str("fr"), None);
        assert_eq!(Locale::ZhCn.as_str(), "zh-CN");
        assert_eq!(Locale::En.as_str(), "en");
    }
}
