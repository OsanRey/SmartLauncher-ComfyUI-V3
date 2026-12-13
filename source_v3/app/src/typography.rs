use slint::fontique_012::{
    fontique::{Blob, Collection, FontInfoOverride, GenericFamily},
    set_shared_collection,
};
use std::sync::Arc;

const ONEST: &[u8] = include_bytes!("../assets/fonts/Onest.ttf");
const UI_FAMILY: &str = "Onest Smart Launcher";

fn register_onest(collection: &mut Collection) -> Result<(), &'static str> {
    let families = collection.register_fonts(
        Blob::new(Arc::new(ONEST)),
        Some(FontInfoOverride {
            family_name: Some(UI_FAMILY),
            ..Default::default()
        }),
    );
    let [(family, _)] = families.as_slice() else {
        return Err("Не удалось зарегистрировать встроенный шрифт Onest");
    };
    let system_fallbacks: Vec<_> = collection
        .generic_families(GenericFamily::SansSerif)
        .collect();
    collection.set_generic_families(
        GenericFamily::SansSerif,
        std::iter::once(*family).chain(system_fallbacks),
    );
    Ok(())
}

pub fn initialize() -> Result<(), Box<dyn std::error::Error>> {
    let mut collection = Collection::default();
    register_onest(&mut collection)?;
    set_shared_collection(collection)?;
    // Keep application menus in Slint so they use the same font as the window.
    // Changing the environment of the current process is safe on Windows.
    unsafe { std::env::set_var("SLINT_NO_MUDA", "1") };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::fontique_012::fontique::{
        Attributes, CollectionOptions, FontWeight, QueryFamily, QueryStatus, SourceCache,
    };

    #[test]
    fn bundled_onest_covers_interface_text_at_regular_and_medium() {
        let mut collection = Collection::new(CollectionOptions {
            system_fonts: false,
            ..Default::default()
        });
        register_onest(&mut collection).unwrap();
        let mut cache = SourceCache::default();
        for weight in [400., 500.] {
            for family in [
                QueryFamily::Named(UI_FAMILY),
                QueryFamily::Generic(GenericFamily::SansSerif),
            ] {
                let mut query = collection.query(&mut cache);
                query.set_families([family]);
                query.set_attributes(Attributes {
                    weight: FontWeight::new(weight),
                    ..Default::default()
                });
                let mut found = false;
                query.matches_with(|font| {
                    found = true;
                    assert!(font.blob.as_ref() == ONEST);
                    assert!(!font.synthesis.embolden());
                    let actual_weight = font
                        .synthesis
                        .variation_settings()
                        .iter()
                        .find(|(axis, _)| axis.to_be_bytes() == *b"wght")
                        .map_or(400., |(_, value)| *value);
                    assert_eq!(actual_weight, weight);
                    let cmap = font.charmap().unwrap();
                    for ch in ('А'..='я').chain("ЁёAa09«»—…·№".chars()) {
                        assert!(cmap.map(ch).is_some(), "Отсутствует символ {ch}");
                    }
                    QueryStatus::Stop
                });
                assert!(found, "Нет Onest для веса {weight}");
            }
        }
    }
}
