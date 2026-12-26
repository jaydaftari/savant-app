//! Feature toggles: switches for features that are new, or that come in more than one way, kept in
//! the drive's settings (`[features]` in `.savant/config.toml`) so one can be turned on, off or
//! switched without a new build:
//!
//! ```toml
//! [features]
//! web_access = "relay"
//! relay_url = "relay.example.com:7000"
//! ```
//!
//! Every feature is listed in [`ALL`] with its default, its choices and what it does; to add one,
//! add a line there. Setting a name that isn't listed, or a value that isn't one of its choices,
//! is refused, so a typo can't silently do nothing; a name in the file this Savant doesn't know
//! (from a newer one) is left alone. For one run, `SAVANT_FEATURE_<NAME>` (in capitals) wins over
//! the file: `SAVANT_FEATURE_WEB_ACCESS=off savant serve`.

use serde::Serialize;

use crate::{Config, Error, Result};

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Feature {
    pub name: &'static str,
    /// What it is when nothing sets it.
    pub default: &'static str,
    /// The values it takes; empty for any text (an address, say).
    pub choices: &'static [&'static str],
    /// What it does, in plain words.
    pub about: &'static str,
}

/// Every feature toggle Savant knows.
pub const ALL: &[Feature] = &[
    Feature {
        name: "face_search",
        default: "off",
        choices: &["on", "off"],
        about: "Find people in your photos on this computer. Turning it on downloads two models (about 39 MB). Turning it off deletes the face index and your saved people.",
    },
    Feature {
        name: "web_access",
        default: "ngrok",
        choices: &["ngrok", "relay", "off"],
        about: "How AI apps on the web (Claude, ChatGPT) reach this computer: through your own ngrok account, through a Savant relay, or not at all.",
    },
    Feature {
        name: "relay_url",
        default: "",
        choices: &[],
        about: "The Savant relay to connect to when web_access is \"relay\", e.g. relay.example.com:7000.",
    },
    Feature {
        name: "answer_details",
        default: "off",
        choices: &["on", "off"],
        about: "Show under each answer in Ask how long it took and how many tokens it used, and when each question was sent.",
    },
    Feature {
        name: "photo_search",
        default: "off",
        choices: &["on", "off"],
        about: "Find photos by what's in them (\"the beach photo\"): EmbeddingGemma 2 runs on this computer and indexes each photo once. Turning it on downloads the model (about 540 MB) and indexes your photos: right away in the app, or at the next import from the command line.",
    },
    Feature {
        name: "linkedin",
        default: "live",
        choices: &["live", "archive", "off"],
        about: "LinkedIn in the app, read through LinkedIn's own site in a window of Savant's own. \"live\": your data archive, and new messages too for accounts that chose them (LinkedIn's terms don't allow automated access, so that carries a small risk to the account). \"archive\": only the archive you ask LinkedIn for. \"off\": no LinkedIn at all.",
    },
];

/// Where a feature's value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Default,
    Settings,
    Environment,
}

#[derive(Debug, Clone, Serialize)]
pub struct Setting {
    #[serde(flatten)]
    pub feature: Feature,
    pub value: String,
    pub source: Source,
}

fn find(name: &str) -> Result<&'static Feature> {
    let name = name.trim().to_lowercase().replace('-', "_");
    ALL.iter().find(|f| f.name == name).ok_or_else(|| {
        let known: Vec<&str> = ALL.iter().map(|f| f.name).collect();
        Error::Config(format!("there's no feature called {name:?} (known: {})", known.join(", ")))
    })
}

fn env_name(feature: &Feature) -> String {
    format!("SAVANT_FEATURE_{}", feature.name.to_uppercase())
}

fn allowed(feature: &Feature, value: &str) -> bool {
    feature.choices.is_empty() || feature.choices.contains(&value)
}

/// A feature's value and where it came from: the environment, the settings, or its default. A
/// value that isn't one of its choices counts as not set.
pub fn setting(config: &Config, name: &str) -> Result<Setting> {
    let feature = *find(name)?;
    let from_env = std::env::var(env_name(&feature)).ok().map(|v| v.trim().to_lowercase());
    if let Some(value) = from_env.filter(|v| allowed(&feature, v)) {
        return Ok(Setting { feature, value, source: Source::Environment });
    }
    if let Some(value) = config.features.get(feature.name).map(|v| v.trim().to_owned()).filter(|v| allowed(&feature, v))
    {
        return Ok(Setting { feature, value, source: Source::Settings });
    }
    Ok(Setting { feature, value: feature.default.to_owned(), source: Source::Default })
}

/// A feature's value (see [`setting`]).
pub fn value(config: &Config, name: &str) -> Result<String> {
    setting(config, name).map(|s| s.value)
}

/// Every feature, with its value now.
pub fn list(config: &Config) -> Vec<Setting> {
    ALL.iter().filter_map(|f| setting(config, f.name).ok()).collect()
}

/// Sets a feature in the settings (save the config afterwards).
pub fn set(config: &mut Config, name: &str, value: &str) -> Result<()> {
    let feature = find(name)?;
    let value = value.trim();
    let value = if feature.choices.is_empty() { value.to_owned() } else { value.to_lowercase() };
    if !allowed(feature, &value) {
        return Err(Error::Config(format!("{} is one of {}, not {value:?}", feature.name, feature.choices.join(", "))));
    }
    config.features.insert(feature.name.to_owned(), value);
    Ok(())
}

/// Takes a feature out of the settings, back to its default (save the config afterwards).
pub fn reset(config: &mut Config, name: &str) -> Result<()> {
    let feature = find(name)?;
    config.features.remove(feature.name);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_default_set_and_reset() {
        let mut config = Config::default();
        assert_eq!(value(&config, "web_access").ok().as_deref(), Some("ngrok"));
        assert!(set(&mut config, "web-access", "RELAY").is_ok());
        let s = setting(&config, "web_access").ok();
        assert_eq!(s.as_ref().map(|s| (s.value.as_str(), s.source)), Some(("relay", Source::Settings)));
        assert!(set(&mut config, "web_access", "carrier pigeon").is_err(), "only its choices");
        assert!(set(&mut config, "web_acess", "off").is_err(), "a typo isn't silently a new feature");
        assert!(
            set(&mut config, "relay_url", "relay.example.com:7000").is_ok(),
            "free text where there are no choices"
        );
        assert!(reset(&mut config, "web_access").is_ok());
        assert_eq!(value(&config, "web_access").ok().as_deref(), Some("ngrok"));
    }

    #[test]
    fn linkedin_is_live_unless_limited_to_the_archive_or_switched_off() {
        let mut config = Config::default();
        assert_eq!(value(&config, "linkedin").ok().as_deref(), Some("live"));
        assert!(set(&mut config, "linkedin", "archive").is_ok());
        assert_eq!(value(&config, "linkedin").ok().as_deref(), Some("archive"));
        assert!(set(&mut config, "linkedin", "OFF").is_ok());
        assert_eq!(value(&config, "linkedin").ok().as_deref(), Some("off"));
        assert!(set(&mut config, "linkedin", "messages").is_err(), "only its choices");
    }

    #[test]
    fn a_bad_value_in_the_file_falls_back_to_the_default() {
        let mut config = Config::default();
        config.features.insert("web_access".into(), "sideways".into());
        config.features.insert("from_a_newer_savant".into(), "on".into());
        assert_eq!(value(&config, "web_access").ok().as_deref(), Some("ngrok"));
        assert_eq!(list(&config).len(), ALL.len());
    }
}
