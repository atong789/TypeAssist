//! Words whose **only** correct form is capitalised: nationalities, languages,
//! religions and peoples (`Chinese`, `British`, `Muslim`). Content-free data and
//! OS-neutral, like the rest of L2–L4.
//!
//! Two jobs, both from one table:
//!
//! 1. **Stop the mangle.** The dictionary is lowercase-only and case-blind, and
//!    these words are not in it, so `British` read as a non-word and converged on
//!    its one neighbour, `Brutish` (`German → Germane`, `Muslim → Muslin`…).
//!    [`crate::Lexicon::load`] adds the table to dictionary membership, so a
//!    correctly typed word is known and nothing is generated from it.
//! 2. **Offer the capital.** A word typed entirely in lowercase is offered its
//!    capital form ([`capital_fix`]): `chinese → Chinese`. Same length, so there
//!    is no weld risk; offer only, never applied silently.
//!
//! **Inclusion rule (locked by a test against the bundled dictionary files):**
//! a word is listed only if its lowercase form is *not* a dictionary word. A word
//! the dictionary knows in lowercase (`french`, `polish`, `china`, `turkey`,
//! `welsh`, `catholic`, `march`…) stays out, so it is never nagged. Words that
//! have a lowercase compound use the dictionary lacks (`swiss cheese`, `danish
//! pastry`, `english muffin`) ARE listed: a capital offered there is a known,
//! accepted trade-off, easy to drop per word. Days and months are deferred.
//!
//! **Known cost:** a listed word is now a real word, so a one-slip typo of a
//! common word that lands exactly on one (`jew` for `new`, `jain` for `main`) is
//! no longer corrected. Measured: 64 such collisions, 31 with the other word over
//! a million uses; `Thais` was dropped for colliding with `this`. Protecting
//! people's names from being mangled outweighs it.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Canonical (capitalised) forms, alphabetical: nationalities, languages,
/// religions and peoples, plus the plural people-nouns (`Germans`, `Muslims`).
/// Generated from a measured sweep of ~600 candidates against the bundled
/// dictionary: every candidate whose lowercase form IS a dictionary word was
/// dropped (see the module doc), and each word kept either mangles into a wrong
/// word without this table (`Scottish → sottish`, `Mormon → moron`, `Islam →
/// slam`) or is simply not offered its capital. Words I know have a lowercase
/// sense the dictionary lacks (`swede`, `basque`) are left out by hand. City and
/// state demonyms (`Parisian`, `Texan`) and days/months are deferred.
pub const CAPITAL_ONLY: &[&str] = &[
    "African", "Africans", "Albanian", "Albanians", "Algerian", "Algerians", "American",
    "Americans", "Amharic", "Amish", "Andorran", "Andorrans", "Anglican", "Anglicans",
    "Angolan", "Angolans", "Arab", "Arabian", "Arabians", "Arabic", "Arabs", "Aramaic",
    "Argentine", "Argentines", "Argentinian", "Argentinians", "Armenian", "Armenians", "Asian",
    "Asians", "Australian", "Australians", "Austrian", "Austrians", "Azerbaijani",
    "Azerbaijanis", "Bahamian", "Bahamians", "Bahraini", "Bahrainis", "Baltic", "Bangladeshi",
    "Bangladeshis", "Barbadian", "Barbadians", "Belarusian", "Belarusians", "Belgian",
    "Belgians", "Belizean", "Belizeans", "Bengali", "Beninese", "Bhutanese", "Bolivian",
    "Bolivians", "Bosnian", "Bosnians", "Botswanan", "Botswanans", "Brazilian", "Brazilians",
    "Breton", "Bretons", "British", "Bruneian", "Bruneians", "Buddhism", "Buddhist",
    "Buddhists", "Bulgarian", "Bulgarians", "Burkinabe", "Burmese", "Burundian",
    "Burundians", "Calvinist", "Calvinists", "Cambodian", "Cambodians", "Cameroonian",
    "Cameroonians", "Canadian", "Canadians", "Cantonese", "Catalan", "Catalans", "Catholicism",
    "Celtic", "Chadian", "Chadians", "Cherokee", "Cherokees", "Chilean", "Chileans", "Chinese",
    "Christian", "Christianity", "Christians", "Colombian", "Colombians",
    "Comoran", "Comorans", "Confucian", "Confucians", "Congolese", "Cornish", "Corsican",
    "Corsicans", "Croatian", "Croatians", "Cuban", "Cubans", "Cypriot", "Cypriots", "Czech",
    "Danes", "Danish", "Djiboutian", "Djiboutians", "Dominican", "Dominicans", "Dutch",
    "Ecuadorian", "Ecuadorians", "Egyptian", "Egyptians", "Emirati", "Emiratis", "English",
    "Episcopalian", "Episcopalians", "Eritrean", "Eritreans", "Esperanto", "Estonian",
    "Estonians", "Ethiopian", "Ethiopians", "European", "Europeans", "Farsi", "Fijian",
    "Fijians", "Filipino", "Filipinos", "Finnish", "Finns", "Flemish", "Gabonese", "Gaelic",
    "Galician", "Galicians", "Gambian", "Gambians", "Georgian", "Georgians", "German",
    "Germanic", "Germans", "Ghanaian", "Ghanaians", "Greek", "Greeks", "Grenadian",
    "Grenadians", "Guatemalan", "Guatemalans", "Guinean", "Guineans", "Gujarati", "Guyanese",
    "Haitian", "Haitians", "Hasidic", "Hausa", "Hawaiian", "Hawaiians", "Hebrew", "Hindi",
    "Hindu", "Hinduism", "Hindus", "Hispanic", "Hokkien", "Honduran", "Hondurans", "Hungarian",
    "Hungarians", "Icelandic", "Igbo", "Indian", "Indians", "Indonesian", "Indonesians",
    "Inuit", "Iranian", "Iranians", "Iraqi", "Iraqis", "Irish", "Islam", "Islamic", "Israeli",
    "Israelis", "Italian", "Italians", "Ivorian", "Ivorians", "Jain", "Jainist", "Jainists",
    "Jains", "Jamaican", "Jamaicans", "Japanese", "Javanese", "Jew", "Jewish", "Jews",
    "Jordanian", "Jordanians", "Judaism", "Kannada", "Kazakh", "Kazakhs", "Kenyan", "Kenyans",
    "Kiribati", "Korean", "Koreans", "Kosovar", "Kosovars", "Kurdish", "Kuwaiti",
    "Kuwaitis", "Kyrgyz", "Laotian", "Laotians", "Latin", "Latina", "Latinas",
    "Latino", "Latinos", "Latins", "Latvian", "Latvians", "Lebanese", "Liberian", "Liberians",
    "Libyan", "Libyans", "Lithuanian", "Lithuanians", "Lutheran", "Lutherans", "Luxembourgish",
    "Macedonian", "Macedonians", "Malagasy", "Malawian", "Malawians", "Malay",
    "Malayalam", "Malays", "Malaysian", "Malaysians", "Maldivian", "Maldivians", "Malian",
    "Malians", "Maltese", "Manx", "Maori", "Marathi", "Mauritanian", "Mauritanians",
    "Mauritian", "Mauritians", "Mennonite", "Mennonites", "Methodist", "Methodists", "Mexican",
    "Mexicans", "Moldovan", "Moldovans", "Monacan", "Monacans", "Mongolian", "Mongolians",
    "Montenegrin", "Montenegrins", "Mormon", "Mormons", "Moroccan", "Moroccans", "Mozambican",
    "Mozambicans", "Muslim", "Muslims", "Namibian", "Namibians", "Navajo", "Navajos",
    "Nepalese", "Nepali", "Nepalis", "Nicaraguan", "Nicaraguans", "Nigerian", "Nigerians",
    "Nigerien", "Nigeriens", "Nordic", "Norse", "Norwegian", "Norwegians", "Omani", "Omanis",
    "Pakistani", "Pakistanis", "Palestinian", "Palestinians", "Panamanian", "Panamanians",
    "Paraguayan", "Paraguayans", "Pashto", "Pentecostal", "Pentecostals", "Persian", "Persians",
    "Peruvian", "Peruvians", "Portuguese", "Presbyterian", "Presbyterians", "Protestantism",
    "Punjabi", "Qatari", "Qataris", "Quaker", "Quakers", "Rastafarian", "Rastafarians",
    "Romanian", "Romanians", "Russian", "Russians", "Rwandan", "Rwandans", "Salvadoran",
    "Salvadorans", "Samoan", "Samoans", "Sanskrit", "Sardinian", "Sardinians", "Saudi",
    "Saudis", "Saxon", "Saxons", "Scandinavian", "Scandinavians", "Scots", "Scottish",
    "Semitic", "Senegalese", "Serbian", "Serbians", "Shia", "Shias", "Shiite", "Shiites",
    "Shinto", "Shintoism", "Sicilian", "Sicilians", "Sikh", "Sikhism", "Sikhs",
    "Singaporean", "Singaporeans", "Slavic", "Slovak", "Slovaks", "Slovenian", "Slovenians",
    "Somali", "Somalis", "Spanish", "Sudanese", "Sufi", "Sufis", "Sunni", "Sunnis",
    "Surinamese", "Swahili", "Swazi", "Swazis", "Swedish", "Swiss", "Syrian", "Syrians",
    "Tagalog", "Taiwanese", "Tajik", "Tajiks", "Tamil", "Tamils", "Tanzanian", "Tanzanians",
    "Taoism", "Taoist", "Taoists", "Telugu", "Thai", "Tibetan", "Tibetans", "Togolese",
    "Tongan", "Tongans", "Trinidadian", "Trinidadians", "Tunisian", "Tunisians", "Turkish",
    "Turkmen", "Turkmens", "Turks", "Ugandan", "Ugandans", "Ukrainian", "Ukrainians",
    "Unitarian", "Unitarians", "Urdu", "Uruguayan", "Uruguayans", "Uzbek", "Uzbeks",
    "Venezuelan", "Venezuelans", "Vietnamese", "Walloon", "Walloons", "Xhosa", "Yemeni",
    "Yemenis", "Yiddish", "Yoruba", "Zambian", "Zambians", "Zimbabwean", "Zimbabweans",
    "Zionist", "Zionists", "Zoroastrian", "Zoroastrians", "Zulu",
];

fn table() -> &'static HashMap<String, &'static str> {
    static T: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
    T.get_or_init(|| {
        CAPITAL_ONLY
            .iter()
            .map(|w| (w.to_ascii_lowercase(), *w))
            .collect()
    })
}

/// The lowercase forms, for dictionary membership.
pub fn lowercase_forms() -> impl Iterator<Item = &'static str> {
    CAPITAL_ONLY.iter().copied()
}

/// The canonical capital form of `word` (any casing), if it is in the table.
pub fn canonical(word: &str) -> Option<&'static str> {
    table().get(&word.to_ascii_lowercase()).copied()
}

/// `Some(Chinese)` iff `typed` is a table word written **entirely in lowercase**.
/// An already-capitalised form, ALL CAPS (reads as shouting) and a mixed form
/// (`cHinese`) get nothing: only the unambiguous lowercase case is offered.
pub fn capital_fix(typed: &str) -> Option<&'static str> {
    if typed.is_empty() || typed.chars().any(|c| !c.is_ascii_lowercase()) {
        return None;
    }
    canonical(typed)
}

/// Re-case a fix target that is a table word: `british → British`. A target the
/// user's own casing made ALL CAPS (`BRITISH`) is left as it is.
pub fn recase_target(target: &str) -> String {
    let all_caps = target.chars().filter(|c| c.is_alphabetic()).count() >= 2
        && target.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_uppercase());
    match canonical(target) {
        Some(c) if !all_caps => c.to_string(),
        _ => target.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_all_lowercase_is_offered() {
        assert_eq!(capital_fix("chinese"), Some("Chinese"));
        assert_eq!(capital_fix("muslim"), Some("Muslim"));
        // Named by the hand test as should-offer.
        for (typed, want) in [("swiss", "Swiss"), ("arabian", "Arabian"), ("norwegian", "Norwegian"), ("scottish", "Scottish"), ("jewish", "Jewish")] {
            assert_eq!(capital_fix(typed), Some(want));
        }
        assert_eq!(capital_fix("Chinese"), None, "already right");
        assert_eq!(capital_fix("CHINESE"), None, "shouting is left alone");
        assert_eq!(capital_fix("cHinese"), None, "mixed is left alone");
        assert_eq!(capital_fix("chinese's"), None);
        assert_eq!(capital_fix(""), None);
    }

    #[test]
    fn dual_use_words_are_never_in_the_table() {
        for w in [
            "french", "polish", "china", "turkey", "welsh", "scotch", "march", "may",
            "august", "catholic", "protestant", "baptist", "orthodox", "afghan", "mandarin",
            "jordan", "swede", "basque",
        ] {
            assert_eq!(canonical(w), None, "{w} has a lowercase sense");
            assert_eq!(capital_fix(w), None);
        }
    }

    #[test]
    fn a_target_in_the_table_is_recased() {
        assert_eq!(recase_target("british"), "British");
        assert_eq!(recase_target("BRITISH"), "BRITISH");
        assert_eq!(recase_target("the"), "the");
    }

    #[test]
    fn the_table_is_unique_and_capitalised() {
        let mut seen = std::collections::HashSet::new();
        for w in CAPITAL_ONLY {
            assert!(w.chars().next().unwrap().is_ascii_uppercase(), "{w}");
            assert!(w[1..].chars().all(|c| c.is_ascii_lowercase()), "{w}");
            assert!(seen.insert(w.to_ascii_lowercase()), "duplicate {w}");
        }
    }
}
