//! Ported from renderer/shared/live-voice-phrases.test.ts (implementation: `renderer/shared/live-voice-phrases.ts`)

use std::collections::HashMap;
use std::sync::OnceLock;

use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
use regex::Regex;

/// What a fixed spoken phrase does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LiveVoicePhraseKind {
    /// Allow an approval.
    Allow,
    /// Deny an approval.
    Deny,
    /// Confirm a guarded action.
    Confirm,
    /// End the Live session.
    End,
}

/// A supported language with fixed phrases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveVoiceLanguage {
    /// Two-letter code.
    pub code: &'static str,
    /// Display name.
    pub name: &'static str,
}

/// Languages with a fixed phrase list, in Settings order.
pub const LIVE_VOICE_LANGUAGES: &[LiveVoiceLanguage] = &[
    LiveVoiceLanguage { code: "en", name: "English" },
    LiveVoiceLanguage { code: "es", name: "Spanish" },
    LiveVoiceLanguage { code: "fr", name: "French" },
    LiveVoiceLanguage { code: "de", name: "German" },
    LiveVoiceLanguage { code: "pt", name: "Portuguese" },
    LiveVoiceLanguage { code: "it", name: "Italian" },
    LiveVoiceLanguage { code: "hi", name: "Hindi" },
    LiveVoiceLanguage { code: "bn", name: "Bengali" },
    LiveVoiceLanguage { code: "ja", name: "Japanese" },
    LiveVoiceLanguage { code: "ko", name: "Korean" },
    LiveVoiceLanguage { code: "zh", name: "Chinese" },
];

type LanguagePhrases = (&'static str, &'static [(&'static str, &'static [&'static str])]);

const PHRASES: &[LanguagePhrases] = &[
    (
        "en",
        &[
            ("allow", &["allow", "allow once", "allow it", "yes allow", "yes allow it", "allow this once"]),
            ("deny", &["deny", "deny it", "don't allow", "do not allow", "no deny", "reject"]),
            ("confirm", &["yes do it", "yes go ahead", "go ahead", "do it", "confirm", "yes confirm"]),
            ("end", &["bye", "bye bye", "goodbye", "good bye", "that's all", "that is all", "end live", "stop live"]),
        ],
    ),
    (
        "es",
        &[
            ("allow", &["permitir", "permitir una vez", "permítelo", "sí permitir"]),
            ("deny", &["denegar", "no permitir", "rechazar", "no lo permitas"]),
            ("confirm", &["sí hazlo", "sí adelante", "adelante", "confirmar", "hazlo"]),
            ("end", &["adiós", "hasta luego", "eso es todo", "chao"]),
        ],
    ),
    (
        "fr",
        &[
            ("allow", &["autoriser", "autoriser une fois", "j'autorise", "oui autoriser"]),
            ("deny", &["refuser", "ne pas autoriser", "je refuse", "refusé"]),
            ("confirm", &["oui vas-y", "oui fais-le", "vas-y", "confirmer", "oui confirme"]),
            ("end", &["au revoir", "c'est tout", "à plus", "bye"]),
        ],
    ),
    (
        "de",
        &[
            ("allow", &["erlauben", "einmal erlauben", "zulassen", "ja erlauben"]),
            ("deny", &["ablehnen", "nicht erlauben", "verweigern", "nein ablehnen"]),
            ("confirm", &["ja mach es", "ja mach das", "mach es", "bestätigen", "ja bestätigen"]),
            ("end", &["tschüss", "tschüs", "auf wiedersehen", "das war's", "das wars"]),
        ],
    ),
    (
        "pt",
        &[
            ("allow", &["permitir", "permitir uma vez", "autorizar", "sim permitir"]),
            ("deny", &["negar", "não permitir", "recusar", "não autorizar"]),
            ("confirm", &["sim pode fazer", "pode fazer", "sim faça", "confirmar", "pode seguir"]),
            ("end", &["tchau", "adeus", "até logo", "é só isso"]),
        ],
    ),
    (
        "it",
        &[
            ("allow", &["consenti", "consenti una volta", "permetti", "sì consenti"]),
            ("deny", &["nega", "non consentire", "rifiuta", "non permettere"]),
            ("confirm", &["sì fallo", "fallo", "procedi", "conferma", "sì procedi"]),
            ("end", &["arrivederci", "è tutto", "a dopo"]),
        ],
    ),
    (
        "hi",
        &[
            ("allow", &["अनुमति दो", "अनुमति दें", "एक बार अनुमति दें", "हाँ अनुमति दो", "हां अनुमति दो"]),
            ("deny", &["मना करो", "मना करें", "अनुमति मत दो", "अनुमति न दें", "अस्वीकार करो"]),
            ("confirm", &["हाँ करो", "हां करो", "हाँ कर दो", "हां कर दो", "पुष्टि करें"]),
            ("end", &["अलविदा", "बाय", "बस इतना ही", "बस इतना"]),
        ],
    ),
    (
        "bn",
        &[
            ("allow", &["অনুমতি দাও", "অনুমতি দিন", "একবার অনুমতি দিন", "হ্যাঁ অনুমতি দাও"]),
            ("deny", &["অনুমতি দিও না", "অনুমতি দেবেন না", "প্রত্যাখ্যান করো", "বাতিল করো"]),
            ("confirm", &["হ্যাঁ করো", "হ্যাঁ করুন", "হ্যাঁ করে দাও", "নিশ্চিত করো"]),
            ("end", &["বিদায়", "বাই", "এটুকুই", "আজ এই পর্যন্ত"]),
        ],
    ),
    (
        "ja",
        &[
            ("allow", &["許可", "許可する", "許可します", "一度だけ許可", "はい許可"]),
            ("deny", &["拒否", "拒否する", "拒否します", "許可しない"]),
            ("confirm", &["はいやって", "はい実行", "実行して", "はいお願いします"]),
            ("end", &["さようなら", "バイバイ", "じゃあね", "以上です"]),
        ],
    ),
    (
        "ko",
        &[
            ("allow", &["허용", "허용해", "허용해 줘", "한 번 허용", "네 허용"]),
            ("deny", &["거부", "거부해", "허용 안 함", "허용하지 마", "거절"]),
            ("confirm", &["네 해 주세요", "네 해주세요", "네 진행해", "진행해", "네 실행해"]),
            ("end", &["안녕히 계세요", "잘 있어", "바이바이", "이상입니다"]),
        ],
    ),
    (
        "zh",
        &[
            ("allow", &["允许", "允许一次", "同意", "好的允许"]),
            ("deny", &["拒绝", "不允许", "不同意"]),
            ("confirm", &["是的做吧", "好的执行", "确认执行", "执行吧", "确认"]),
            ("end", &["再见", "拜拜", "就这样"]),
        ],
    ),
];

fn kind_from_code(code: &str) -> Option<LiveVoicePhraseKind> {
    match code {
        "allow" => Some(LiveVoicePhraseKind::Allow),
        "deny" => Some(LiveVoicePhraseKind::Deny),
        "confirm" => Some(LiveVoicePhraseKind::Confirm),
        "end" => Some(LiveVoicePhraseKind::End),
        _ => None,
    }
}

struct Looks {
    punct: Regex,
    spaces: Regex,
    latin: Regex,
    marks: Regex,
    question: Regex,
}

fn looks() -> &'static Looks {
    static LOOKS: OnceLock<Looks> = OnceLock::new();
    LOOKS.get_or_init(|| Looks {
        punct: Regex::new(r"[\p{P}\p{S}]").unwrap_or_else(|e| panic!("invalid punct pattern: {e}")),
        spaces: Regex::new(r"\s+").unwrap_or_else(|e| panic!("invalid spaces pattern: {e}")),
        latin: Regex::new(r"^[\p{Script=Latin}\p{N}\s]*$").unwrap_or_else(|e| panic!("invalid latin pattern: {e}")),
        marks: Regex::new(r"\p{M}").unwrap_or_else(|e| panic!("invalid marks pattern: {e}")),
        question: Regex::new(r"[?？¿⸮\u{037E}؟]").unwrap_or_else(|e| panic!("invalid question pattern: {e}")),
    })
}

/// Comparison form: NFKC, lower case, punctuation dropped, whitespace removed,
/// Latin accents folded; accents kept in other scripts.
pub fn normalize_live_voice_phrase(text: &str) -> String {
    let nfkc = ComposingNormalizerBorrowed::new_nfkc();
    let base = nfkc.normalize(text).to_lowercase();
    let looked = looks();
    let spaced = looked.punct.replace_all(&base, " ");
    let collapsed = looked.spaces.replace_all(&spaced, " ");
    let trimmed = collapsed.trim();
    let folded = if looked.latin.is_match(trimmed) {
        let nfd = DecomposingNormalizerBorrowed::new_nfd().normalize(trimmed).into_owned();
        let stripped = looked.marks.replace_all(&nfd, "");
        ComposingNormalizerBorrowed::new_nfc().normalize(&stripped).into_owned()
    } else {
        trimmed.to_owned()
    };
    looked.spaces.replace_all(&folded, "").into_owned()
}

struct Lookup {
    map: HashMap<String, (LiveVoicePhraseKind, &'static str)>,
}

fn lookup() -> &'static Lookup {
    static MAP: OnceLock<Lookup> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        for (language, kinds) in PHRASES {
            for (kind_code, phrases) in *kinds {
                let Some(kind) = kind_from_code(kind_code) else { continue };
                for phrase in *phrases {
                    let key = normalize_live_voice_phrase(phrase);
                    if let Some((existing_kind, _)) = map.get(&key) {
                        assert!(existing_kind == &kind, "Live voice phrase \"{phrase}\" means two things.");
                    } else {
                        map.insert(key, (kind, *language));
                    }
                }
            }
        }
        Lookup { map }
    })
}

/// A matched fixed phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveVoicePhraseMatch {
    /// What it does.
    pub kind: LiveVoicePhraseKind,
    /// The language it belongs to.
    pub language: &'static str,
}

/// The fixed phrase an utterance is, or None when it is anything else.
pub fn match_live_voice_phrase(text: &str) -> Option<LiveVoicePhraseMatch> {
    if text.is_empty() || text.chars().count() > 80 {
        return None;
    }
    if looks().question.is_match(text) {
        return None;
    }
    let key = normalize_live_voice_phrase(text);
    if key.is_empty() {
        return None;
    }
    lookup().map.get(&key).map(|(kind, language)| LiveVoicePhraseMatch { kind: *kind, language })
}

/// The phrases for one kind in one language.
pub fn live_voice_phrases(language: &str, kind: LiveVoicePhraseKind) -> &'static [&'static str] {
    let code = match kind {
        LiveVoicePhraseKind::Allow => "allow",
        LiveVoicePhraseKind::Deny => "deny",
        LiveVoicePhraseKind::Confirm => "confirm",
        LiveVoicePhraseKind::End => "end",
    };
    for (lang, kinds) in PHRASES {
        if *lang != language {
            continue;
        }
        for (kind_code, phrases) in *kinds {
            if *kind_code == code {
                return phrases;
            }
        }
    }
    &[]
}
