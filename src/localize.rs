// SPDX-License-Identifier: GPL-3.0-only

use i18n_embed::fluent::{FluentLanguageLoader, fluent_language_loader};
use i18n_embed::unic_langid::LanguageIdentifier;
use i18n_embed::{I18nEmbedError, LanguageLoader};
use rust_embed::RustEmbed;
use std::sync::LazyLock;

#[derive(RustEmbed)]
#[folder = "i18n/"]
struct Localizations;

pub static LANGUAGE_LOADER: LazyLock<FluentLanguageLoader> = LazyLock::new(|| {
    let loader: FluentLanguageLoader = fluent_language_loader!();

    loader
        .load_fallback_language(&Localizations)
        .expect("Error while loading fallback language");

    loader
});

#[macro_export]
macro_rules! fl {
    ($message_id:literal) => {{
        i18n_embed_fl::fl!($crate::localize::LANGUAGE_LOADER, $message_id)
    }};

    ($message_id:literal, $($args:expr),*) => {{
        i18n_embed_fl::fl!($crate::localize::LANGUAGE_LOADER, $message_id, $($args), *)
    }};
}

pub fn localize() {
    let requested_languages = i18n_embed::DesktopLanguageRequester::requested_languages();

    if let Err(error) = select(&LANGUAGE_LOADER, &requested_languages) {
        tracing::error!("Error while loading language for WMDE Archiver {}", error);
    }
}

fn select(
    loader: &FluentLanguageLoader,
    requested_languages: &[LanguageIdentifier],
) -> Result<(), I18nEmbedError> {
    let selected = i18n_embed::select(loader, &Localizations, requested_languages);
    // Bidi isolation marks around arguments would reach the window title and the panel as
    // visible boxes. Loading a language turns them on again, so this comes after it.
    loader.set_use_isolating(false);
    selected.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_carry_no_isolation_marks() {
        for (language, title) in [("en", "a.zip - Archiver"), ("uk", "a.zip - Архіватор")]
        {
            let loader: FluentLanguageLoader = fluent_language_loader!();
            select(&loader, &[language.parse().unwrap()]).unwrap();
            assert_eq!(
                i18n_embed_fl::fl!(loader, "window-title", archive = "a.zip"),
                title
            );
        }
    }
}
