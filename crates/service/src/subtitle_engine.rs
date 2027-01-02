use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};
use shared::schema::unix_now_secs;
use shared::subtitles::{
    choose_candidate_order, has_italian_caption_track, normalize_sentence_for_cache,
    render_multi_glossed_sentence, sentence_cache_key, tokenize_italian_candidates,
    CaptionTrackMeta, CheckItalianVideoResult, GlossedSentenceResult, GlossedWordSpan,
    ItalianVideoStatus, ItalianWordToken, SubtitleRuntimeStatus, SubtitleSentenceInput,
    SubtitleSettings, MAX_SAMPLE_TEXT_CHARS, MAX_SENTENCES_PER_BATCH, MAX_SENTENCE_CHARS,
};

use crate::youtube_guard::YoutubeGuardEngine;

const MAX_MEMORY_CACHE_ENTRIES: usize = 1024;
const MAX_SQLITE_CACHE_ENTRIES: i64 = 10_000;
/// Counting rows scans the whole index, so only check the bound every N inserts.
const CACHE_BOUND_CHECK_EVERY: u32 = 256;
const MAX_CLICK_YIELD: Duration = Duration::from_secs(10);

/// Optional translator callback (wired to `YoutubeGuardEngine::translate_it_to_en` in live mode).
pub type ContextualTranslator = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

#[derive(Debug, Clone)]
struct LexiconMatch {
    gloss: String,
    alt_glosses: Vec<String>,
    lemma: String,
    #[allow(dead_code)]
    pos: String,
    #[allow(dead_code)]
    tags: String,
    source: &'static str,
}

/// Curated high-frequency & tricky Italian words / contractions / homographs.
/// Also acts as an always-available offline fallback when `it_en_lexicon.sqlite`
/// has not yet been built or staged.
fn embedded_core_lookup(word: &str) -> Option<(&'static str, &'static str, &'static str, &'static [&'static str])> {
    // (lemma, pos, primary_gloss, alt_glosses)
    match word {
        "c'è" => Some(("esserci", "verb", "there is", &[])),
        "c'era" => Some(("esserci", "verb", "there was", &[])),
        "c'erano" => Some(("esserci", "verb", "there were", &[])),
        "po'" => Some(("poco", "adv", "a bit", &["little"])),
        "d'accordo" => Some(("d'accordo", "phrase", "agreed", &["okay"])),
        "ho" => Some(("avere", "verb", "I have", &["have"])),
        "hai" => Some(("avere", "verb", "you have", &["have"])),
        "ha" => Some(("avere", "verb", "has", &["have"])),
        "abbiamo" => Some(("avere", "verb", "we have", &["have"])),
        "hanno" => Some(("avere", "verb", "they have", &["have"])),
        "è" => Some(("essere", "verb", "is", &["be"])),
        "sono" => Some(("essere", "verb", "am / are", &["are", "am"])),
        "sei" => Some(("essere", "verb", "you are", &["six", "are"])),
        "siamo" => Some(("essere", "verb", "we are", &["are"])),
        "era" => Some(("essere", "verb", "was", &["era", "age"])),
        "erano" => Some(("essere", "verb", "were", &[])),
        "stato" => Some(("essere", "verb", "been", &["state", "status"])),
        "stata" => Some(("essere", "verb", "been", &[])),
        "stati" => Some(("essere", "verb", "been", &["states"])),
        "fa" => Some(("fare", "verb", "does / makes", &["ago", "is", "makes"])),
        "fatto" => Some(("fare", "verb", "done / made", &["fact", "made"])),
        "fare" => Some(("fare", "verb", "to do / make", &["make", "do"])),
        "porta" => Some(("porta", "noun", "door", &["brings", "carries", "wears", "gate"])),
        "piano" => Some(("piano", "noun", "plan", &["floor", "slowly", "quietly", "piano"])),
        "chiavi" => Some(("chiave", "noun", "keys", &["key"])),
        "chiave" => Some(("chiave", "noun", "key", &[])),
        "dimenticato" => Some(("dimenticare", "verb", "forgot", &["forgotten"])),
        "dimenticare" => Some(("dimenticare", "verb", "to forget", &["forget"])),
        "tavolo" => Some(("tavolo", "noun", "table", &[])),
        "acqua" => Some(("acqua", "noun", "water", &[])),
        "amico" => Some(("amico", "noun", "friend", &[])),
        "amici" => Some(("amico", "noun", "friends", &[])),
        "idea" => Some(("idea", "noun", "idea", &[])),
        "caldo" => Some(("caldo", "adj", "hot", &["warm", "heat"])),
        "freddo" => Some(("freddo", "adj", "cold", &[])),
        "tempo" => Some(("tempo", "noun", "time", &["weather"])),
        "giorno" => Some(("giorno", "noun", "day", &[])),
        "giornata" => Some(("giornata", "noun", "day", &[])),
        "oggi" => Some(("oggi", "adv", "today", &[])),
        "domani" => Some(("domani", "adv", "tomorrow", &[])),
        "ieri" => Some(("ieri", "adv", "yesterday", &[])),
        "mattina" => Some(("mattina", "noun", "morning", &[])),
        "sera" => Some(("sera", "noun", "evening", &[])),
        "notte" => Some(("notte", "noun", "night", &[])),
        "casa" => Some(("casa", "noun", "house / home", &["home", "house"])),
        "città" => Some(("città", "noun", "city", &[])),
        "strada" => Some(("strada", "noun", "street / road", &["road", "street"])),
        "lavoro" => Some(("lavoro", "noun", "work / job", &["work", "job"])),
        "libro" => Some(("libro", "noun", "book", &[])),
        "libri" => Some(("libro", "noun", "books", &[])),
        "mangiato" => Some(("mangiare", "verb", "eaten", &["ate", "eat"])),
        "mangiare" => Some(("mangiare", "verb", "to eat", &["eat"])),
        "parlare" => Some(("parlare", "verb", "to speak", &["speak", "talk"])),
        "parla" => Some(("parlare", "verb", "speaks", &["talks"])),
        "parlato" => Some(("parlare", "verb", "spoken", &["spoke"])),
        "andare" => Some(("andare", "verb", "to go", &["go"])),
        "andato" => Some(("andare", "verb", "gone", &["went"])),
        "andremo" => Some(("andare", "verb", "we will go", &["will go"])),
        "venire" => Some(("venire", "verb", "to come", &["come"])),
        "vedere" => Some(("vedere", "verb", "to see", &["see"])),
        "visto" => Some(("vedere", "verb", "seen", &["saw"])),
        "capire" => Some(("capire", "verb", "to understand", &["understand"])),
        "capito" => Some(("capire", "verb", "understood", &[])),
        "ragazzi" => Some(("ragazzo", "noun", "boys / guys", &["guys", "boys"])),
        "ragazzo" => Some(("ragazzo", "noun", "boy / guy", &[])),
        "ragazza" => Some(("ragazza", "noun", "girl", &[])),
        "bello" => Some(("bello", "adj", "beautiful", &["nice", "handsome"])),
        "bella" => Some(("bello", "adj", "beautiful", &["nice"])),
        "bellissimo" | "bellissima" | "bellissimi" | "bellissime" => {
            Some(("bello", "adj", "very beautiful", &["gorgeous"]))
        }
        "grande" => Some(("grande", "adj", "big / great", &["large", "big", "great"])),
        "piccolo" | "piccola" => Some(("piccolo", "adj", "small", &["little"])),
        "nuovo" | "nuova" => Some(("nuovo", "adj", "new", &[])),
        "vecchio" | "vecchia" => Some(("vecchio", "adj", "old", &[])),
        "buono" | "buona" => Some(("buono", "adj", "good", &[])),
        "bene" => Some(("bene", "adv", "well", &["good"])),
        "male" => Some(("male", "adv", "badly", &["bad", "hurt"])),
        "subito" => Some(("subito", "adv", "immediately", &["right away"])),
        "sempre" => Some(("sempre", "adv", "always", &[])),
        "mai" => Some(("mai", "adv", "never", &["ever"])),
        "molto" => Some(("molto", "adv", "very / much", &["very", "much", "a lot"])),
        "tutto" | "tutta" | "tutti" | "tutte" => Some(("tutto", "pron", "all / everything", &["all", "every"])),
        "sole" => Some(("sole", "noun", "sun", &["alone"])),
        "mare" => Some(("mare", "noun", "sea", &[])),
        "montagna" => Some(("montagna", "noun", "mountain", &[])),
        "cucina" => Some(("cucina", "noun", "kitchen / cuisine", &["kitchen", "cooking"])),
        "mercato" => Some(("mercato", "noun", "market", &[])),
        "frutta" => Some(("frutta", "noun", "fruit", &[])),
        "fresca" | "fresco" => Some(("fresco", "adj", "fresh", &["cool"])),
        "storia" => Some(("storia", "noun", "story / history", &["story", "history"])),
        "musica" => Some(("musica", "noun", "music", &[])),
        "piazza" => Some(("piazza", "noun", "square", &[])),
        "gatto" => Some(("gatto", "noun", "cat", &[])),
        "cane" => Some(("cane", "noun", "dog", &[])),
        "legno" => Some(("legno", "noun", "wood", &[])),
        "anni" => Some(("anno", "noun", "years", &[])),
        "anno" => Some(("anno", "noun", "year", &[])),
        "università" => Some(("università", "noun", "university", &[])),
        "comprare" => Some(("comprare", "verb", "to buy", &["buy"])),
        "insieme" => Some(("insieme", "adv", "together", &[])),
        "vero" | "vera" => Some(("vero", "adj", "true", &["real"])),
        "grazie" => Some(("grazie", "intj", "thank you", &["thanks"])),
        "prego" => Some(("prego", "intj", "you're welcome", &["please"])),
        "ciao" => Some(("ciao", "intj", "hello / bye", &["hi", "bye"])),
        "scusa" => Some(("scusare", "verb", "excuse me / sorry", &["sorry"])),
        "perché" => Some(("perché", "conj", "why / because", &["because", "why"])),
        "quando" => Some(("quando", "conj", "when", &[])),
        "dove" => Some(("dove", "adv", "where", &[])),
        "come" => Some(("come", "adv", "how / like", &["how", "as"])),
        "cosa" => Some(("cosa", "noun", "thing / what", &["thing", "what"])),
        "volta" => Some(("volta", "noun", "time / turn", &["time"])),
        "persona" => Some(("persona", "noun", "person", &[])),
        "persone" => Some(("persona", "noun", "people", &[])),
        "mondo" => Some(("mondo", "noun", "world", &[])),
        "vita" => Some(("vita", "noun", "life", &[])),
        "cuore" => Some(("cuore", "noun", "heart", &[])),
        "mano" => Some(("mano", "noun", "hand", &[])),
        "mani" => Some(("mano", "noun", "hands", &[])),
        "occhi" => Some(("occhio", "noun", "eyes", &[])),
        "occhio" => Some(("occhio", "noun", "eye", &[])),
        "parola" => Some(("parola", "noun", "word", &[])),
        "parole" => Some(("parola", "noun", "words", &[])),
        "domanda" => Some(("domanda", "noun", "question", &[])),
        "risposta" => Some(("risposta", "noun", "answer", &[])),
        "inizio" => Some(("inizio", "noun", "beginning", &["start"])),
        "fine" => Some(("fine", "noun", "end", &[])),
        "problema" => Some(("problema", "noun", "problem", &[])),
        "esempio" => Some(("esempio", "noun", "example", &[])),
        "stanza" => Some(("stanza", "noun", "room", &[])),
        "finestra" => Some(("finestra", "noun", "window", &[])),
        "treno" => Some(("treno", "noun", "train", &[])),
        "viaggio" => Some(("viaggio", "noun", "trip / journey", &["travel"])),
        "cena" => Some(("cena", "noun", "dinner", &[])),
        "pranzo" => Some(("pranzo", "noun", "lunch", &[])),
        "colazione" => Some(("colazione", "noun", "breakfast", &[])),
        "caffè" => Some(("caffè", "noun", "coffee", &[])),
        "pane" => Some(("pane", "noun", "bread", &[])),
        "vino" => Some(("vino", "noun", "wine", &[])),
        "soldi" => Some(("soldo", "noun", "money", &[])),
        "scuola" => Some(("scuola", "noun", "school", &[])),
        "chiesa" => Some(("chiesa", "noun", "church", &[])),
        "ponte" => Some(("ponte", "noun", "bridge", &[])),
        "fiume" => Some(("fiume", "noun", "river", &[])),
        "isola" => Some(("isola", "noun", "island", &[])),
        "orto" => Some(("orto", "noun", "vegetable garden", &["garden"])),
        "settimana" => Some(("settimana", "noun", "week", &[])),
        "mese" => Some(("mese", "noun", "month", &[])),
        "mesi" => Some(("mese", "noun", "months", &[])),
        "ora" => Some(("ora", "noun", "hour / now", &["now", "hour"])),
        "minuti" => Some(("minuto", "noun", "minutes", &[])),
        "minuto" => Some(("minuto", "noun", "minute", &[])),
        "secondo" => Some(("secondo", "adj", "second / according to", &["second"])),
        "primo" | "prima" => Some(("primo", "adj", "first", &["before"])),
        "ultimo" | "ultima" => Some(("ultimo", "adj", "last", &[])),
        "presto" => Some(("presto", "adv", "soon / early", &["early", "soon"])),
        "tardi" => Some(("tardi", "adv", "late", &[])),
        "adesso" => Some(("adesso", "adv", "now", &[])),
        "ancora" => Some(("ancora", "adv", "still / yet / again", &["still", "again"])),
        "forse" => Some(("forse", "adv", "maybe", &["perhaps"])),
        "davvero" => Some(("davvero", "adv", "really", &["truly"])),
        "proprio" => Some(("proprio", "adv", "really / own", &["really", "own"])),
        "invece" => Some(("invece", "adv", "instead", &[])),
        "quindi" => Some(("quindi", "conj", "therefore / so", &["so"])),
        "allora" => Some(("allora", "adv", "then / so", &["then"])),
        "anche" => Some(("anche", "adv", "also / too", &["also"])),
        "solo" => Some(("solo", "adv", "only / alone", &["only", "alone"])),
        "altro" | "altra" | "altri" | "altre" => Some(("altro", "adj", "other", &["another"])),
        "stesso" | "stessa" => Some(("stesso", "adj", "same", &[])),
        "troppo" | "troppa" => Some(("troppo", "adv", "too much", &["too"])),
        "poco" | "poca" => Some(("poco", "adv", "little", &["few"])),
        "tanto" | "tanta" => Some(("tanto", "adv", "so much", &["much"])),
        "meglio" => Some(("meglio", "adv", "better", &[])),
        "peggio" => Some(("peggio", "adv", "worse", &[])),
        "più" => Some(("più", "adv", "more", &["most"])),
        "meno" => Some(("meno", "adv", "less", &[])),
        "già" => Some(("già", "adv", "already", &[])),
        _ => None,
    }
}

/// Context-aware disambiguator for notoriously tricky Italian homographs & idioms
/// (`fa`, `era`, `porta`, `piano`, `stato`, `tempo`, `sole`, `ora`, `verso`, `mezzo`).
fn disambiguate_contextual_homograph(
    tokens: &[ItalianWordToken],
    chosen_idx: usize,
) -> Option<LexiconMatch> {
    let tok = &tokens[chosen_idx];
    let w = tok.lookup_word.as_str();
    let prev = chosen_idx
        .checked_sub(1)
        .map(|i| tokens[i].lookup_word.as_str())
        .unwrap_or("");
    let prev_surface = chosen_idx
        .checked_sub(1)
        .map(|i| tokens[i].surface.to_lowercase())
        .unwrap_or_default();
    let next = tokens
        .get(chosen_idx + 1)
        .map(|t| t.lookup_word.as_str())
        .unwrap_or("");

    let is_det = |s: &str| {
        matches!(
            s,
            "il" | "lo"
                | "la"
                | "un"
                | "uno"
                | "una"
                | "del"
                | "dello"
                | "della"
                | "al"
                | "allo"
                | "alla"
                | "nel"
                | "nello"
                | "nella"
                | "sul"
                | "sullo"
                | "sulla"
                | "dal"
                | "dallo"
                | "dalla"
                | "questo"
                | "questa"
                | "quello"
                | "quella"
                | "mio"
                | "mia"
                | "tuo"
                | "tua"
                | "suo"
                | "sua"
                | "ogni"
                | "primo"
                | "secondo"
                | "terzo"
                | "ultimo"
                | "nuovo"
                | "nuova"
                | "vecchio"
                | "vecchia"
                | "grande"
                | "piccolo"
                | "piccola"
        )
    };

    let has_elided_det = matches!(
        tok.elision_prefix.as_str(),
        "l'" | "un'" | "dell'" | "all'" | "nell'" | "sull'" | "dall'" | "quest'" | "quell'"
    );

    match w {
        "fa" => {
            if matches!(
                prev,
                "anno"
                    | "anni"
                    | "mese"
                    | "mesi"
                    | "giorno"
                    | "giorni"
                    | "settimana"
                    | "settimane"
                    | "ora"
                    | "ore"
                    | "minuto"
                    | "minuti"
                    | "secondo"
                    | "secondi"
                    | "tempo"
                    | "poco"
                    | "po'"
            ) {
                return Some(LexiconMatch {
                    gloss: "ago".to_string(),
                    alt_glosses: vec![],
                    lemma: "fa".to_string(),
                    pos: "adv".to_string(),
                    tags: "idiom".to_string(),
                    source: "context_rule",
                });
            }
            if matches!(next, "caldo" | "freddo" | "bel" | "bello" | "brutto" | "buio" | "fresco") {
                return Some(LexiconMatch {
                    gloss: "is".to_string(),
                    alt_glosses: vec!["makes".to_string()],
                    lemma: "fare".to_string(),
                    pos: "verb".to_string(),
                    tags: "weather_idiom".to_string(),
                    source: "context_rule",
                });
            }
            Some(LexiconMatch {
                gloss: "makes / does".to_string(),
                alt_glosses: vec!["makes".to_string(), "does".to_string()],
                lemma: "fare".to_string(),
                pos: "verb".to_string(),
                tags: "present".to_string(),
                source: "context_rule",
            })
        }
        "era" => {
            if has_elided_det || is_det(prev) {
                Some(LexiconMatch {
                    gloss: "era".to_string(),
                    alt_glosses: vec!["age".to_string()],
                    lemma: "era".to_string(),
                    pos: "noun".to_string(),
                    tags: "singular".to_string(),
                    source: "context_rule",
                })
            } else {
                Some(LexiconMatch {
                    gloss: "was".to_string(),
                    alt_glosses: vec![],
                    lemma: "essere".to_string(),
                    pos: "verb".to_string(),
                    tags: "imperfect".to_string(),
                    source: "context_rule",
                })
            }
        }
        "porta" => {
            if is_det(prev) || prev_surface.ends_with("lla") || matches!(next, "aperta" | "chiusa" | "principale" | "rossa") {
                Some(LexiconMatch {
                    gloss: "door".to_string(),
                    alt_glosses: vec!["gate".to_string()],
                    lemma: "porta".to_string(),
                    pos: "noun".to_string(),
                    tags: "singular".to_string(),
                    source: "context_rule",
                })
            } else {
                Some(LexiconMatch {
                    gloss: "brings / carries".to_string(),
                    alt_glosses: vec!["brings".to_string(), "carries".to_string(), "wears".to_string()],
                    lemma: "portare".to_string(),
                    pos: "verb".to_string(),
                    tags: "present".to_string(),
                    source: "context_rule",
                })
            }
        }
        "piano" => {
            if matches!(prev, "primo" | "secondo" | "terzo" | "quarto" | "quinto" | "ultimo" | "al" | "dal" | "sul")
                || matches!(next, "terra" | "superiore" | "inferiore")
            {
                Some(LexiconMatch {
                    gloss: "floor".to_string(),
                    alt_glosses: vec!["story".to_string()],
                    lemma: "piano".to_string(),
                    pos: "noun".to_string(),
                    tags: "singular".to_string(),
                    source: "context_rule",
                })
            } else if is_det(prev) {
                Some(LexiconMatch {
                    gloss: "plan".to_string(),
                    alt_glosses: vec!["floor".to_string(), "piano".to_string()],
                    lemma: "piano".to_string(),
                    pos: "noun".to_string(),
                    tags: "singular".to_string(),
                    source: "context_rule",
                })
            } else {
                Some(LexiconMatch {
                    gloss: "slowly / quietly".to_string(),
                    alt_glosses: vec!["slowly".to_string(), "quietly".to_string()],
                    lemma: "piano".to_string(),
                    pos: "adv".to_string(),
                    tags: "adverb".to_string(),
                    source: "context_rule",
                })
            }
        }
        "stato" => {
            if matches!(
                prev,
                "sono" | "sei" | "è" | "era" | "ero" | "fosse" | "sia" | "sarà" | "essere"
            ) {
                Some(LexiconMatch {
                    gloss: "been".to_string(),
                    alt_glosses: vec![],
                    lemma: "essere".to_string(),
                    pos: "verb".to_string(),
                    tags: "participle,past".to_string(),
                    source: "context_rule",
                })
            } else if is_det(prev) {
                Some(LexiconMatch {
                    gloss: "state".to_string(),
                    alt_glosses: vec!["status".to_string(), "condition".to_string()],
                    lemma: "stato".to_string(),
                    pos: "noun".to_string(),
                    tags: "singular".to_string(),
                    source: "context_rule",
                })
            } else {
                None
            }
        }
        "tempo" => {
            if matches!(prev, "bel" | "bello" | "brutto" | "cattivo" | "che")
                || matches!(next, "fa" | "oggi" | "domani")
            {
                Some(LexiconMatch {
                    gloss: "weather".to_string(),
                    alt_glosses: vec!["time".to_string()],
                    lemma: "tempo".to_string(),
                    pos: "noun".to_string(),
                    tags: "singular".to_string(),
                    source: "context_rule",
                })
            } else {
                Some(LexiconMatch {
                    gloss: "time".to_string(),
                    alt_glosses: vec!["weather".to_string()],
                    lemma: "tempo".to_string(),
                    pos: "noun".to_string(),
                    tags: "singular".to_string(),
                    source: "context_rule",
                })
            }
        }
        "ora" => {
            if is_det(prev) || matches!(prev, "mezz'" | "mezza" | "un'" | "ogni" | "ultima") {
                Some(LexiconMatch {
                    gloss: "hour".to_string(),
                    alt_glosses: vec!["time".to_string()],
                    lemma: "ora".to_string(),
                    pos: "noun".to_string(),
                    tags: "singular".to_string(),
                    source: "context_rule",
                })
            } else {
                Some(LexiconMatch {
                    gloss: "now".to_string(),
                    alt_glosses: vec!["hour".to_string()],
                    lemma: "ora".to_string(),
                    pos: "adv".to_string(),
                    tags: "adverb".to_string(),
                    source: "context_rule",
                })
            }
        }
        _ => None,
    }
}

/// Simple, safe English noun pluralizer used when `forms.tags` marks an Italian
/// noun form as `plural` (e.g., `chiavi -> chiave (plural) -> key -> keys`).
fn pluralize_english_noun(gloss: &str) -> String {
    let trimmed = gloss.trim();
    if trimmed.is_empty() || trimmed.contains(' ') || trimmed.contains('/') {
        return trimmed.to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "man" => return "men".to_string(),
        "woman" => return "women".to_string(),
        "child" => return "children".to_string(),
        "person" => return "people".to_string(),
        "foot" => return "feet".to_string(),
        "tooth" => return "teeth".to_string(),
        "mouse" => return "mice".to_string(),
        "life" => return "lives".to_string(),
        "knife" => return "knives".to_string(),
        "wife" => return "wives".to_string(),
        "leaf" => return "leaves".to_string(),
        "sheep" | "fish" | "news" | "money" | "water" | "music" | "information" | "fruit" => {
            return trimmed.to_string();
        }
        _ => {}
    }
    if lower.ends_with('s')
        || lower.ends_with('x')
        || lower.ends_with('z')
        || lower.ends_with("ch")
        || lower.ends_with("sh")
    {
        if lower.ends_with('s') {
            // Already plural or ends in s; avoid awkward "keys" -> "keyses"
            return trimmed.to_string();
        }
        format!("{trimmed}es")
    } else if lower.ends_with('y') && lower.len() >= 2 {
        let prev = lower.as_bytes()[lower.len() - 2];
        if !matches!(prev, b'a' | b'e' | b'i' | b'o' | b'u') {
            format!("{}ies", &trimmed[..trimmed.len() - 1])
        } else {
            format!("{trimmed}s")
        }
    } else {
        format!("{trimmed}s")
    }
}

/// Cleans a gloss for display inside parentheses (strips leading `"to "` for
/// conjugated non-infinitive verbs so `parla` reads `(speaks)` or `(talk)` cleanly).
fn format_gloss_for_display(raw: &str, pos: &str, tags: &str, is_infinitive: bool) -> String {
    let mut g = raw.trim().to_string();
    if pos == "noun" && tags.contains("plural") {
        g = pluralize_english_noun(&g);
    } else if pos == "verb" && !is_infinitive {
        if let Some(rest) = g.strip_prefix("to ") {
            g = rest.trim().to_string();
        }
    }
    g
}

fn is_italian_infinitive(word: &str) -> bool {
    word.len() >= 4
        && (word.ends_with("are") || word.ends_with("ere") || word.ends_with("ire"))
}

/// Common English irregular verb / noun families so a dictionary infinitive
/// like `"forget"` or `"eat"` matches the exact contextual form (`"forgot"`,
/// `"ate"`, `"eaten"`) generated by Opus-MT inside the ±2-sentence window!
const ENGLISH_IRREGULAR_FAMILIES: &[&[&str]] = &[
    &["be", "am", "is", "are", "was", "were", "been", "being"],
    &["have", "has", "had", "having"],
    &["do", "does", "did", "done", "doing"],
    &["make", "makes", "made", "making"],
    &["go", "goes", "went", "gone", "going"],
    &["come", "comes", "came", "coming"],
    &["see", "sees", "saw", "seen", "seeing"],
    &["eat", "eats", "ate", "eaten", "eating"],
    &["drink", "drinks", "drank", "drunk", "drinking"],
    &["forget", "forgets", "forgot", "forgotten", "forgetting"],
    &["bring", "brings", "brought", "bringing"],
    &["take", "takes", "took", "taken", "taking"],
    &["give", "gives", "gave", "given", "giving"],
    &["get", "gets", "got", "gotten", "getting"],
    &["know", "knows", "knew", "known"],
    &["think", "thinks", "thought", "thinking"],
    &["say", "says", "said", "saying"],
    &["tell", "tells", "told", "telling"],
    &["speak", "speaks", "spoke", "spoken", "speaking"],
    &["talk", "talks", "talked", "talking"],
    &["find", "finds", "found", "finding"],
    &["buy", "buys", "bought", "buying"],
    &["leave", "leaves", "left", "leaving"],
    &["feel", "feels", "felt", "feeling"],
    &["keep", "keeps", "kept", "keeping"],
    &["hold", "holds", "held", "holding"],
    &["stand", "stands", "stood", "standing"],
    &["understand", "understands", "understood", "understanding"],
    &["write", "writes", "wrote", "written", "writing"],
    &["read", "reads", "reading"],
    &["hear", "hears", "heard", "hearing"],
    &["run", "runs", "ran", "running"],
    &["sleep", "sleeps", "slept", "sleeping"],
    &["lose", "loses", "lost", "losing"],
    &["win", "wins", "won", "winning"],
    &["pay", "pays", "paid", "paying"],
    &["meet", "meets", "met", "meeting"],
    &["sit", "sits", "sat", "sitting"],
    &["send", "sends", "sent", "sending"],
    &["spend", "spends", "spent", "spending"],
    &["build", "builds", "built", "building"],
    &["fall", "falls", "fell", "fallen", "falling"],
    &["grow", "grows", "grew", "grown", "growing"],
    &["draw", "draws", "drew", "drawn", "drawing"],
    &["drive", "drives", "drove", "driven", "driving"],
    &["break", "breaks", "broke", "broken", "breaking"],
    &["choose", "chooses", "chose", "chosen", "choosing"],
    &["wear", "wears", "wore", "worn", "wearing"],
    &["teach", "teaches", "taught", "teaching"],
    &["catch", "catches", "caught", "catching"],
    &["begin", "begins", "began", "begun", "beginning"],
    &["child", "children"],
    &["man", "men"],
    &["woman", "women"],
    &["person", "people"],
    &["good", "better", "best"],
    &["bad", "worse", "worst"],
];

fn english_words_same_family(a: &str, b: &str) -> bool {
    ENGLISH_IRREGULAR_FAMILIES
        .iter()
        .any(|fam| fam.contains(&a) && fam.contains(&b))
}

/// Builds a natural 5-sentence Italian passage (`prev2 prev1 current next1 next2`)
/// so Opus-MT translates `current` with full ±2-sentence discourse context without
/// synthetic bracket tokens that can trigger early EOS in MarianMT models.
pub fn build_context_window_prompt(
    context_before: &[String],
    current: &str,
    context_after: &[String],
) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    for s in context_before.iter().rev().take(2).rev() {
        let t = s.trim();
        if !t.is_empty() {
            parts.push(t.to_string());
        }
    }
    let cur = current.trim();
    if !cur.is_empty() {
        parts.push(cur.to_string());
    }
    for s in context_after.iter().take(2) {
        let t = s.trim();
        if !t.is_empty() {
            parts.push(t.to_string());
        }
    }
    parts.join(" ")
}

/// Cleans the translated 5-sentence context passage for gloss alignment.
pub fn extract_bracketed_target_sentence(translated_passage: &str) -> String {
    if let Some(start) = translated_passage.find('[') {
        if let Some(rel_end) = translated_passage[start + 1..].find(']') {
            let inside = translated_passage[start + 1..start + 1 + rel_end].trim();
            if !inside.is_empty() {
                return inside.to_string();
            }
        }
    }
    translated_passage.trim().to_string()
}

/// Differential contextual extraction fallback: compares the English translation
/// of the sentence WITH `token` against the sentence WITHOUT `token` and
/// returns the concise 1-3 word English phrase that disappeared.
fn differential_extract_word_gloss(
    sentence: &str,
    token: &ItalianWordToken,
    target_en: &str,
    translator: &ContextualTranslator,
) -> Option<String> {
    if token.byte_end > sentence.len() || token.byte_start >= token.byte_end {
        return None;
    }
    let without = format!(
        "{} {}",
        sentence[..token.byte_start].trim_end(),
        sentence[token.byte_end..].trim_start()
    )
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ");
    if without.trim().is_empty() {
        return None;
    }
    let en_without = translator(&without).ok()?;
    let stop: std::collections::HashSet<&str> = [
        "the", "a", "an", "to", "of", "in", "on", "at", "for", "with", "and", "or", "but",
        "is", "am", "are", "i", "you", "he", "she", "it", "we", "they", "this", "that",
    ]
    .into_iter()
    .collect();

    let without_set: std::collections::HashSet<String> = en_without
        .split(|c: char| !c.is_alphabetic() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_lowercase())
        .collect();

    let mut diff_words: Vec<String> = Vec::new();
    for raw in target_en.split(|c: char| !c.is_alphabetic() && c != '\'') {
        let w = raw.trim_matches('\'');
        if w.len() < 2 {
            continue;
        }
        let lc = w.to_ascii_lowercase();
        if !without_set.contains(&lc) && !stop.contains(lc.as_str()) {
            diff_words.push(lc);
            if diff_words.len() >= 3 {
                break;
            }
        }
    }
    if diff_words.is_empty() {
        None
    } else {
        Some(diff_words.join(" "))
    }
}

/// Picks the best candidate gloss against an English sentence translation produced
/// by Opus-MT (exact, irregular-family, and prefix/stem overlap scoring).
fn align_gloss_with_english_sentence(
    primary: &str,
    alts: &[String],
    english_sentence: &str,
) -> Option<String> {
    let eng_words: Vec<String> = english_sentence
        .split(|c: char| !c.is_alphabetic() && c != '\'')
        .map(|w| w.trim_matches('\'').to_ascii_lowercase())
        .filter(|w| w.len() >= 2)
        .collect();
    if eng_words.is_empty() {
        return None;
    }

    // Expand slash-separated glosses like `"makes / does"` or `"slowly / quietly"` into candidates.
    let mut candidates: Vec<String> = Vec::with_capacity(2 + alts.len());
    for raw in std::iter::once(primary).chain(alts.iter().map(String::as_str)) {
        for piece in raw.split('/') {
            let trimmed = piece.trim();
            if !trimmed.is_empty() {
                candidates.push(trimmed.to_string());
            }
        }
    }

    let mut best: Option<(usize, String)> = None;
    for cand in candidates {
        let base = cand.strip_prefix("to ").unwrap_or(&cand).trim();
        let cand_lower = base.to_ascii_lowercase();
        // Multi-word phrase exact substring match (e.g. "there is", "right away", "very beautiful")
        if cand_lower.contains(' ') && english_sentence.to_ascii_lowercase().contains(&cand_lower) {
            if best.as_ref().is_none_or(|(b, _)| 12 > *b) {
                best = Some((12, cand_lower));
            }
            continue;
        }
        let first_word = cand_lower.split_whitespace().next().unwrap_or("");
        if first_word.len() < 2 {
            continue;
        }
        let stem_len = first_word.len().min(4);
        let stem = &first_word[..stem_len];

        for ew in &eng_words {
            let score = if ew == first_word {
                10
            } else if english_words_same_family(first_word, ew) {
                9
            } else if first_word.len() >= 3
                && (ew.starts_with(first_word) || first_word.starts_with(ew.as_str()))
                && (ew.len().abs_diff(first_word.len()) <= 4)
            {
                7
            } else if stem_len >= 4 && ew.starts_with(stem) {
                4
            } else {
                0
            };
            if score > 0 && best.as_ref().is_none_or(|(b, _)| score > *b) {
                // Use the exact contextual English inflection generated by Opus-MT!
                let display = if score >= 7 && ew.len() <= 22 && !base.contains(' ') {
                    ew.clone()
                } else {
                    cand.clone()
                };
                best = Some((score, display));
            }
        }
    }

    best.map(|(_, g)| g)
}

struct MemoryCache {
    map: HashMap<String, GlossedSentenceResult>,
    order: VecDeque<String>,
    hits: u64,
    misses: u64,
}

impl Default for MemoryCache {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            hits: 0,
            misses: 0,
        }
    }
}

impl MemoryCache {
    fn get(&mut self, key: &str) -> Option<GlossedSentenceResult> {
        if let Some(val) = self.map.get(key).cloned() {
            self.hits += 1;
            Some(val)
        } else {
            self.misses += 1;
            None
        }
    }

    fn insert(&mut self, key: String, val: GlossedSentenceResult) {
        if self.map.contains_key(&key) {
            self.map.insert(key, val);
            return;
        }
        while self.map.len() >= MAX_MEMORY_CACHE_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, val);
    }
}

struct RuntimeTelemetry {
    last_extension_version: Option<String>,
    last_heartbeat_at: Option<u64>,
    last_heartbeat_browser: Option<String>,
    last_video_id: Option<String>,
    last_video_status: Option<String>,
}

impl Default for RuntimeTelemetry {
    fn default() -> Self {
        Self {
            last_extension_version: None,
            last_heartbeat_at: None,
            last_heartbeat_browser: None,
            last_video_id: None,
            last_video_status: None,
        }
    }
}

pub struct SubtitleEngine {
    lexicon_conn: Option<Mutex<Connection>>,
    lexicon_path: Option<PathBuf>,
    lexicon_lemmas: usize,
    lexicon_forms: usize,
    cache_conn: Option<Mutex<Connection>>,
    mem_cache: Mutex<MemoryCache>,
    context_en_cache: Mutex<HashMap<String, String>>,
    /// Clicked words currently waiting for a translation; subtitle batches let them go first.
    pending_clicks: Arc<AtomicUsize>,
    cache_writes: AtomicU32,
    telemetry: Mutex<RuntimeTelemetry>,
}

/// Marks a clicked word as waiting for as long as it is alive.
struct PendingClick<'a>(&'a AtomicUsize);

impl<'a> PendingClick<'a> {
    fn new(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for PendingClick<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Lets clicked words use the (single) translation model before the next batch step.
fn yield_to_clicks(pending: &AtomicUsize) {
    let deadline = Instant::now() + MAX_CLICK_YIELD;
    while pending.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
}

/// Resolves `subtitles/it_en_lexicon.sqlite` beside `guard-service.exe`, in repo
/// `subtitles/`, or in `DataDir`.
pub fn resolve_lexicon_path(explicit: Option<&Path>, data_dir: &Path) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return p.is_file().then(|| p.to_path_buf());
    }
    let mut cands = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("subtitles").join("it_en_lexicon.sqlite"));
            if let Some(p1) = dir.parent() {
                cands.push(p1.join("subtitles").join("it_en_lexicon.sqlite"));
                if let Some(p2) = p1.parent() {
                    cands.push(p2.join("subtitles").join("it_en_lexicon.sqlite"));
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        cands.push(cwd.join("subtitles").join("it_en_lexicon.sqlite"));
    }
    cands.push(data_dir.join("subtitles").join("it_en_lexicon.sqlite"));
    cands.into_iter().find(|p| p.is_file())
}

fn open_cache_db(path: &Path) -> Option<Connection> {
    let conn = Connection::open(path).ok()?;
    let _ = conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         CREATE TABLE IF NOT EXISTS gloss_cache (
             cache_key TEXT PRIMARY KEY,
             result_json TEXT NOT NULL,
             updated_at INTEGER NOT NULL
         );",
    );
    Some(conn)
}

impl SubtitleEngine {
    pub fn open(lexicon_override: Option<&Path>, data_dir: &Path) -> Self {
        let lexicon_path = resolve_lexicon_path(lexicon_override, data_dir);
        let mut lexicon_conn = None;
        let mut lexicon_lemmas = 0usize;
        let mut lexicon_forms = 0usize;

        if let Some(ref p) = lexicon_path {
            if let Ok(conn) = Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY) {
                let _ = conn.execute_batch("PRAGMA cache_size = -1024;"); // ~1 MB cap
                lexicon_lemmas = conn
                    .query_row("SELECT COUNT(*) FROM lemmas", [], |r| r.get::<_, i64>(0))
                    .unwrap_or(0)
                    .max(0) as usize;
                lexicon_forms = conn
                    .query_row("SELECT COUNT(*) FROM forms", [], |r| r.get::<_, i64>(0))
                    .unwrap_or(0)
                    .max(0) as usize;
                lexicon_conn = Some(Mutex::new(conn));
            }
        }

        let cache_conn = open_cache_db(&data_dir.join("subtitle_gloss_cache.sqlite")).map(Mutex::new);

        Self {
            lexicon_conn,
            lexicon_path,
            lexicon_lemmas,
            lexicon_forms,
            cache_conn,
            mem_cache: Mutex::new(MemoryCache::default()),
            context_en_cache: Mutex::new(HashMap::new()),
            pending_clicks: Arc::new(AtomicUsize::new(0)),
            cache_writes: AtomicU32::new(0),
            telemetry: Mutex::new(RuntimeTelemetry::default()),
        }
    }

    pub fn record_heartbeat(
        &self,
        browser: Option<&str>,
        video_id: Option<&str>,
        extension_version: Option<&str>,
    ) {
        if let Ok(mut t) = self.telemetry.lock() {
            t.last_heartbeat_at = Some(unix_now_secs());
            if let Some(ver) = extension_version.map(str::trim).filter(|s| !s.is_empty()) {
                t.last_extension_version = Some(ver.chars().take(24).collect());
            }
            if let Some(b) = browser.map(str::trim).filter(|s| !s.is_empty()) {
                t.last_heartbeat_browser = Some(b.chars().take(64).collect());
            }
            if let Some(v) = video_id.map(str::trim).filter(|s| !s.is_empty()) {
                t.last_video_id = Some(v.chars().take(32).collect());
            }
        }
    }

    pub fn record_video_status(&self, video_id: &str, status_label: &str) {
        if let Ok(mut t) = self.telemetry.lock() {
            t.last_video_id = Some(video_id.to_string());
            t.last_video_status = Some(status_label.to_string());
        }
    }

    pub fn runtime_status(
        &self,
        settings: SubtitleSettings,
        opus_mt_available: bool,
    ) -> SubtitleRuntimeStatus {
        let (cache_entries, cache_hits, cache_misses) = match self.mem_cache.lock() {
            Ok(c) => (c.map.len(), c.hits, c.misses),
            Err(_) => (0, 0, 0),
        };
        let (hb_at, hb_browser, last_vid, last_st, ext_ver) = match self.telemetry.lock() {
            Ok(t) => (
                t.last_heartbeat_at,
                t.last_heartbeat_browser.clone(),
                t.last_video_id.clone(),
                t.last_video_status.clone(),
                t.last_extension_version.clone(),
            ),
            Err(_) => (None, None, None, None, None),
        };
        SubtitleRuntimeStatus {
            settings,
            lexicon_loaded: self.lexicon_conn.is_some(),
            lexicon_lemmas: self.lexicon_lemmas,
            lexicon_forms: self.lexicon_forms,
            lexicon_path: self.lexicon_path.as_ref().map(|p| p.display().to_string()),
            opus_mt_available,
            cache_entries,
            cache_hits,
            cache_misses,
            last_extension_heartbeat_at: hb_at,
            last_extension_browser: hb_browser,
            last_extension_version: ext_ver,
            last_video_id: last_vid,
            last_video_status: last_st,
        }
    }

    /// Evaluates whether `video_id` should activate Italian learning subtitles,
    /// combining Desktop Guardian's existing `YoutubeGuardEngine` (`lingua`) detection
    /// with a smart fallback verifying caption track / sampled caption text via `lingua`.
    pub fn check_italian_video(
        &self,
        video_id: &str,
        caption_tracks: &[CaptionTrackMeta],
        sample_text: Option<&str>,
        browser: Option<&str>,
        settings: &SubtitleSettings,
        service_paused: bool,
        yt_engine: &YoutubeGuardEngine,
    ) -> CheckItalianVideoResult {
        self.record_heartbeat(browser, Some(video_id), None);

        if !settings.enabled {
            let status = ItalianVideoStatus::Disabled;
            self.record_video_status(video_id, &status.display_label());
            return CheckItalianVideoResult {
                video_id: video_id.to_string(),
                is_italian: false,
                video_status: status,
                detected_language: None,
                settings: settings.clone(),
            };
        }

        let (has_manual_it, has_asr_it) = has_italian_caption_track(caption_tracks);
        let has_any_it_track = has_manual_it || has_asr_it;
        let has_non_it_asr = caption_tracks.iter().any(|t| {
            let c = t.lang_code.trim().to_ascii_lowercase();
            (t.is_asr || c.starts_with("a.")) && c != "it" && c != "a.it" && !c.starts_with("it-")
        });

        // 1. Reuse existing CatGuard / lingua evaluation for this video ID.
        let mut detected_lang: Option<String> = None;
        let mut confirmed_source: Option<&'static str> = None;

        if !service_paused {
            let eval = yt_engine
                .cached_eval(video_id)
                .unwrap_or_else(|| yt_engine.evaluate(video_id));
            if let Some(ref lang) = eval.detected_language {
                detected_lang = Some(lang.clone());
            }
            if eval.detected_language.as_deref() == Some("it")
                || eval.reason.eq_ignore_ascii_case("allowed_language (it)")
            {
                detected_lang = Some("it".to_string());
                confirmed_source = Some("catguard_metadata");
            }
        }

        // 2. Smart fallback for short/neutral/English titles (e.g., "Roma 2026", "Vlog #14"):
        //    confirm sampled caption text via `lingua` inside guard-service.exe.
        if confirmed_source.is_none() {
            if let Some(sample) = sample_text.map(str::trim).filter(|s| !s.is_empty()) {
                let bounded: String = sample.chars().take(MAX_SAMPLE_TEXT_CHARS).collect();
                let det = yt_engine.detect_language_text(&bounded);
                if det.language == catguard_core::DetectedLanguage::Italian && det.confidence >= 0.65
                {
                    // Guard against English videos that merely carry translated Italian captions:
                    // if YouTube's ASR track is explicitly non-Italian AND metadata was strongly English/Spanish,
                    // do not falsely classify the video as Italian.
                    let strongly_other_video = has_non_it_asr
                        && !has_asr_it
                        && matches!(detected_lang.as_deref(), Some("en" | "es"));
                    if !strongly_other_video {
                        detected_lang = Some("it".to_string());
                        confirmed_source = Some("caption_lingua_fallback");
                    }
                } else if detected_lang.is_none()
                    && det.language != catguard_core::DetectedLanguage::Unknown
                {
                    detected_lang = Some(det.language.as_code().to_string());
                }
            } else if has_asr_it && !has_non_it_asr {
                // YouTube only generates `a.it` ASR when the spoken audio language is Italian.
                detected_lang = Some("it".to_string());
                confirmed_source = Some("youtube_asr_it");
            }
        }

        let (is_italian, status) = match confirmed_source {
            Some(src) => {
                if !caption_tracks.is_empty() && !has_any_it_track {
                    (false, ItalianVideoStatus::NoItalianSubtitles)
                } else {
                    (
                        true,
                        ItalianVideoStatus::Active {
                            source: src.to_string(),
                        },
                    )
                }
            }
            None => (
                false,
                ItalianVideoStatus::NotItalian {
                    detected_language: detected_lang.clone(),
                },
            ),
        };

        self.record_video_status(video_id, &status.display_label());
        CheckItalianVideoResult {
            video_id: video_id.to_string(),
            is_italian,
            video_status: status,
            detected_language: detected_lang,
            settings: settings.clone(),
        }
    }

    fn lookup_sqlite(&self, word: &str) -> Option<LexiconMatch> {
        let conn = self.lexicon_conn.as_ref()?.lock().ok()?;

        // 1. Direct lookup in `lemmas` (may have multiple POS rows, e.g., noun + verb).
        let mut direct_rows: Vec<(String, String, String)> = Vec::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT pos, gloss, alt_glosses FROM lemmas WHERE word = ?1")
        {
            if let Ok(rows) = stmt.query_map([word], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            }) {
                for row in rows.flatten() {
                    direct_rows.push(row);
                }
            }
        }

        // Also check `forms` table (for inflected forms like `chiavi`, `mangiato`, `dimenticato`).
        let form_row: Option<(String, String, String)> = conn
            .query_row(
                "SELECT lemma, pos, tags FROM forms WHERE form = ?1",
                [word],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();

        // Prefer verb lemma for past participles like `mangiato` / `dimenticato` if `forms` links to a verb!
        if let Some((lemma, fpos, tags)) = form_row {
            let prefer_form = direct_rows.is_empty()
                || (fpos == "verb" && tags.contains("participle"))
                || (fpos == "noun" && tags.contains("plural"));
            if prefer_form {
                let target = conn
                    .query_row(
                        "SELECT pos, gloss, alt_glosses FROM lemmas WHERE word = ?1 AND pos = ?2",
                        rusqlite::params![&lemma, &fpos],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
                    )
                    .or_else(|_| {
                        conn.query_row(
                            "SELECT pos, gloss, alt_glosses FROM lemmas WHERE word = ?1 LIMIT 1",
                            [&lemma],
                            |r| {
                                Ok((
                                    r.get::<_, String>(0)?,
                                    r.get::<_, String>(1)?,
                                    r.get::<_, String>(2)?,
                                ))
                            },
                        )
                    });
                if let Ok((lpos, gloss, alts_str)) = target {
                    let alts: Vec<String> = alts_str
                        .split('|')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .collect();
                    let formatted = format_gloss_for_display(
                        &gloss,
                        &lpos,
                        &tags,
                        is_italian_infinitive(word),
                    );
                    return Some(LexiconMatch {
                        gloss: formatted,
                        alt_glosses: alts,
                        lemma,
                        pos: lpos,
                        tags,
                        source: "sqlite_form",
                    });
                }
            }
        }

        if !direct_rows.is_empty() {
            // Rank POS cleanly: for infinitives prefer verb; otherwise prefer noun/verb/adj/adv
            let want_verb = is_italian_infinitive(word);
            direct_rows.sort_by_key(|(pos, _, _)| match pos.as_str() {
                "verb" if want_verb => 0,
                "noun" => 1,
                "verb" => 2,
                "adj" => 3,
                "adv" => 4,
                "prep" | "conj" | "pron" => 5,
                "intj" => 6,
                _ => 10,
            });
            let (pos, gloss, alts_str) = direct_rows.remove(0);
            let mut alts: Vec<String> = alts_str
                .split('|')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            for (_, g, _) in direct_rows {
                if !alts.iter().any(|a| a.eq_ignore_ascii_case(&g)) {
                    alts.push(g);
                }
            }
            let formatted = format_gloss_for_display(&gloss, &pos, "", want_verb);
            return Some(LexiconMatch {
                gloss: formatted,
                alt_glosses: alts,
                lemma: word.to_string(),
                pos,
                tags: String::new(),
                source: "sqlite_lemma",
            });
        }

        None
    }

    /// Handles Italian superlatives (`-issimo/-issima/-issimi/-issime`, e.g., `bellissima`)
    /// by resolving the base adjective stem.
    fn lookup_superlative(&self, word: &str) -> Option<LexiconMatch> {
        let stem = word
            .strip_suffix("issimo")
            .or_else(|| word.strip_suffix("issima"))
            .or_else(|| word.strip_suffix("issimi"))
            .or_else(|| word.strip_suffix("issime"))?;
        if stem.chars().count() < 3 {
            return None;
        }
        for ending in ["o", "e", "a"] {
            let candidate = format!("{stem}{ending}");
            if let Some(mut m) = self
                .lookup_sqlite(&candidate)
                .or_else(|| Self::lookup_embedded(&candidate))
            {
                m.gloss = format!("very {}", m.gloss);
                m.source = "morphology_superlative";
                return Some(m);
            }
        }
        None
    }

    fn lookup_embedded(word: &str) -> Option<LexiconMatch> {
        let (lemma, pos, primary, alts) = embedded_core_lookup(word)?;
        Some(LexiconMatch {
            gloss: primary.to_string(),
            alt_glosses: alts.iter().map(|s| (*s).to_string()).collect(),
            lemma: lemma.to_string(),
            pos: pos.to_string(),
            tags: String::new(),
            source: "embedded_core",
        })
    }

    /// Translates `current` inside its ±2-sentence surrounding context window
    /// (`prev2 prev1 [current] next1 next2`) using the local `Opus-MT` `it_en`
    /// model, caching the resulting contextual English sentence so multiple words
    /// and click-to-translate lookups on the same sentence are instant (`0 ms`).
    fn translate_with_surrounding_context(
        &self,
        context_before: &[String],
        current: &str,
        context_after: &[String],
        translator: &ContextualTranslator,
    ) -> Option<String> {
        let prompt = build_context_window_prompt(context_before, current, context_after);
        if prompt.trim().is_empty() {
            return None;
        }
        let cache_key = normalize_sentence_for_cache(&prompt);
        if let Ok(map) = self.context_en_cache.lock() {
            if let Some(hit) = map.get(&cache_key) {
                return Some(hit.clone());
            }
        }
        let translated = translator(&prompt).ok()?;
        let extracted = extract_bracketed_target_sentence(&translated);
        let mut final_en = if extracted.is_empty() {
            translated.trim().to_string()
        } else {
            extracted
        };
        // Safety fallback if MarianMT stopped early on a long 5-sentence passage
        if final_en.len() < current.trim().len() / 2 && prompt.len() > current.trim().len() {
            if let Ok(direct) = translator(current.trim()) {
                if !direct.trim().is_empty() {
                    final_en = direct.trim().to_string();
                }
            }
        }
        if final_en.is_empty() {
            return None;
        }
        if let Ok(mut map) = self.context_en_cache.lock() {
            if map.len() >= MAX_MEMORY_CACHE_ENTRIES {
                map.clear();
            }
            map.insert(cache_key, final_en.clone());
        }
        Some(final_en)
    }

    fn lookup_word_with_context(
        &self,
        sentence: &str,
        tokens: &[ItalianWordToken],
        chosen_idx: usize,
        context_before: &[String],
        context_after: &[String],
        use_contextual_ai: bool,
        allow_differential: bool,
        translator: Option<&ContextualTranslator>,
        cached_full_en: &mut Option<String>,
    ) -> Option<LexiconMatch> {
        let word = &tokens[chosen_idx].lookup_word;

        // Gather all candidate glosses from embedded core + SQLite lexicon + contextual rules
        let rule_match = disambiguate_contextual_homograph(tokens, chosen_idx);
        let embedded = Self::lookup_embedded(word);
        let sqlite = self.lookup_sqlite(word);

        let mut base_match = match (rule_match, embedded, sqlite) {
            (Some(mut r), emb, sq) => {
                for extra in [emb, sq].into_iter().flatten() {
                    for g in std::iter::once(extra.gloss).chain(extra.alt_glosses.into_iter()) {
                        if !g.eq_ignore_ascii_case(&r.gloss)
                            && !r.alt_glosses.iter().any(|x| x.eq_ignore_ascii_case(&g))
                        {
                            r.alt_glosses.push(g);
                        }
                    }
                }
                Some(r)
            }
            (None, Some(mut e), Some(s)) => {
                for g in std::iter::once(s.gloss).chain(s.alt_glosses.into_iter()) {
                    if !g.eq_ignore_ascii_case(&e.gloss)
                        && !e.alt_glosses.iter().any(|x| x.eq_ignore_ascii_case(&g))
                    {
                        e.alt_glosses.push(g);
                    }
                }
                Some(e)
            }
            (None, Some(e), None) => Some(e),
            (None, None, Some(s)) => Some(s),
            (None, None, None) => self.lookup_superlative(word),
        };

        // Contextual AI alignment using ±2 surrounding sentences via local Opus-MT `it_en`!
        // Translates `[prev2, prev1, [current], next1, next2]` ONCE per sentence and extracts
        // the contextually exact English translation for the chosen/clicked word.
        if use_contextual_ai {
            if let Some(tr) = translator {
                let target_en = match cached_full_en {
                    Some(ref s) => Some(s.as_str()),
                    None => {
                        if let Some(en) =
                            self.translate_with_surrounding_context(context_before, sentence, context_after, tr)
                        {
                            *cached_full_en = Some(en);
                            cached_full_en.as_deref()
                        } else {
                            None
                        }
                    }
                };

                if let Some(en) = target_en {
                    if let Some(ref mut m) = base_match {
                        if let Some(aligned) =
                            align_gloss_with_english_sentence(&m.gloss, &m.alt_glosses, en)
                        {
                            m.gloss = aligned;
                            m.source = "opus_ctx_aligned";
                            return base_match;
                        }
                        if allow_differential {
                            if let Some(diff) =
                                differential_extract_word_gloss(sentence, &tokens[chosen_idx], en, tr)
                            {
                                m.gloss = diff;
                                m.source = "opus_ctx_diff";
                                return base_match;
                            }
                        }
                    } else if let Some(diff) =
                        differential_extract_word_gloss(sentence, &tokens[chosen_idx], en, tr)
                    {
                        return Some(LexiconMatch {
                            gloss: diff,
                            alt_glosses: Vec::new(),
                            lemma: word.clone(),
                            pos: "unknown".to_string(),
                            tags: String::new(),
                            source: "opus_ctx_diff",
                        });
                    }
                }
            }
        }

        // OOV fallback via Opus-MT on the isolated word (only if lexicon + context diff missed)
        if base_match.is_none() {
            if let Some(tr) = translator {
                if let Ok(en_word) = tr(word) {
                    let clean = en_word
                        .trim()
                        .trim_matches(|c: char| !c.is_alphanumeric() && c != ' ' && c != '-')
                        .to_string();
                    if !clean.is_empty()
                        && clean.len() <= 32
                        && !clean.eq_ignore_ascii_case(word)
                    {
                        return Some(LexiconMatch {
                            gloss: clean.to_lowercase(),
                            alt_glosses: Vec::new(),
                            lemma: word.clone(),
                            pos: "unknown".to_string(),
                            tags: String::new(),
                            source: "opus_mt_oov",
                        });
                    }
                }
            }
        }

        base_match
    }

    fn get_cached(&self, key: &str) -> Option<GlossedSentenceResult> {
        if let Ok(mut mem) = self.mem_cache.lock() {
            if let Some(hit) = mem.get(key) {
                return Some(hit);
            }
        }
        if let Some(ref conn_mtx) = self.cache_conn {
            if let Ok(conn) = conn_mtx.lock() {
                if let Ok(raw) = conn.query_row(
                    "SELECT result_json FROM gloss_cache WHERE cache_key = ?1",
                    [key],
                    |r| r.get::<_, String>(0),
                ) {
                    if let Ok(parsed) = serde_json::from_str::<GlossedSentenceResult>(&raw) {
                        if let Ok(mut mem) = self.mem_cache.lock() {
                            mem.insert(key.to_string(), parsed.clone());
                        }
                        return Some(parsed);
                    }
                }
            }
        }
        None
    }

    fn put_cached(&self, key: String, val: &GlossedSentenceResult) {
        if let Ok(mut mem) = self.mem_cache.lock() {
            mem.insert(key.clone(), val.clone());
        }
        if let Some(ref conn_mtx) = self.cache_conn {
            if let Ok(conn) = conn_mtx.lock() {
                if let Ok(json) = serde_json::to_string(val) {
                    let now = unix_now_secs() as i64;
                    let _ = conn.execute(
                        "INSERT OR REPLACE INTO gloss_cache(cache_key, result_json, updated_at) VALUES (?1, ?2, ?3)",
                        rusqlite::params![&key, &json, now],
                    );
                    let writes = self.cache_writes.fetch_add(1, Ordering::Relaxed);
                    if writes % CACHE_BOUND_CHECK_EVERY != 0 {
                        return;
                    }
                    if let Ok(count) =
                        conn.query_row("SELECT COUNT(*) FROM gloss_cache", [], |r| r.get::<_, i64>(0))
                    {
                        if count > MAX_SQLITE_CACHE_ENTRIES {
                            let to_drop = count - MAX_SQLITE_CACHE_ENTRIES + 500;
                            let _ = conn.execute(
                                "DELETE FROM gloss_cache WHERE cache_key IN (SELECT cache_key FROM gloss_cache ORDER BY updated_at ASC LIMIT ?1)",
                                [to_drop],
                            );
                        }
                    }
                }
            }
        }
    }

    /// Translates a single user-clicked word inside `sentence_text` using its
    /// ±2 surrounding sentences (`context_before` + `context_after`) and local
    /// `Opus-MT` `it_en` + offline lexicon.
    pub fn gloss_clicked_word(
        &self,
        sentence_text: &str,
        char_start: u32,
        char_end: u32,
        context_before: &[String],
        context_after: &[String],
        use_contextual_ai: bool,
        translator: Option<&ContextualTranslator>,
    ) -> Result<GlossedWordSpan, String> {
        let _pending = PendingClick::new(&self.pending_clicks);
        let text: String = sentence_text.trim().chars().take(MAX_SENTENCE_CHARS).collect();
        if text.is_empty() {
            return Err("empty sentence".to_string());
        }
        let tokens = tokenize_italian_candidates(&text);
        if tokens.is_empty() {
            return Err("no translatable Italian word found".to_string());
        }

        let target_start = char_start as usize;
        let target_end = char_end as usize;
        let chosen_idx = tokens
            .iter()
            .position(|t| t.char_start == target_start && t.char_end == target_end)
            .or_else(|| {
                tokens
                    .iter()
                    .position(|t| target_start < t.char_end && target_end > t.char_start)
            })
            .ok_or_else(|| "clicked span does not match a translatable word".to_string())?;

        let mut cached_full_en = None;
        let m = self
            .lookup_word_with_context(
                &text,
                &tokens,
                chosen_idx,
                context_before,
                context_after,
                use_contextual_ai,
                true,
                translator,
                &mut cached_full_en,
            )
            .ok_or_else(|| {
                format!(
                    "no translation found for '{}'",
                    tokens[chosen_idx].surface
                )
            })?;
        let tok = &tokens[chosen_idx];
        Ok(GlossedWordSpan {
            word: tok.surface.clone(),
            char_start: tok.char_start as u32,
            char_end: tok.char_end as u32,
            gloss: m.gloss,
            lemma: Some(m.lemma),
            source: m.source.to_string(),
        })
    }

    /// Processes a batch of up to `MAX_SENTENCES_PER_BATCH` Italian sentences,
    /// deterministically picking 1..N words (fixed count or percentage) per
    /// sentence and returning context-accurate English glosses using the ±2
    /// surrounding sentences (`context_prefix` + batch + `context_suffix`).
    pub fn gloss_sentences(
        &self,
        video_id: &str,
        sentences: &[SubtitleSentenceInput],
        context_prefix: &[String],
        context_suffix: &[String],
        settings: &SubtitleSettings,
        session_seed_override: Option<u64>,
        prefer_content_words_override: Option<bool>,
        include_full_english: bool,
        translator: Option<&ContextualTranslator>,
    ) -> Vec<GlossedSentenceResult> {
        let seed = session_seed_override.unwrap_or(settings.session_seed);
        let prefer_content = prefer_content_words_override.unwrap_or(settings.prefer_content_words);
        let want_full_en = include_full_english || settings.show_full_sentence_on_hover;

        let mut eff_settings = settings.clone();
        eff_settings.session_seed = seed;
        eff_settings.prefer_content_words = prefer_content;
        eff_settings.show_full_sentence_on_hover = want_full_en;
        // Glosses found without the AI model, or with a different lexicon, are cached
        // separately so they never stand in for a better result that is possible now.
        let sources = ((self.lexicon_lemmas as u64) << 2) | (u64::from(translator.is_some()) << 1) | 1;
        let opts_fp =
            eff_settings.options_fingerprint() ^ sources.wrapping_mul(0x9E37_79B9_7F4A_7C15);

        let translation_failed = Arc::new(AtomicBool::new(false));
        let batch_translator: Option<ContextualTranslator> = translator.map(|tr| {
            let tr = Arc::clone(tr);
            let pending = Arc::clone(&self.pending_clicks);
            let failed = Arc::clone(&translation_failed);
            Arc::new(move |text: &str| {
                yield_to_clicks(&pending);
                let res = tr(text);
                if res.is_err() {
                    failed.store(true, Ordering::SeqCst);
                }
                res
            }) as ContextualTranslator
        });
        let translator = batch_translator.as_ref();

        let batch: Vec<(u32, String)> = sentences
            .iter()
            .take(MAX_SENTENCES_PER_BATCH)
            .map(|item| {
                (
                    item.sentence_index,
                    item.text.trim().chars().take(MAX_SENTENCE_CHARS).collect(),
                )
            })
            .collect();

        let mut out = Vec::with_capacity(batch.len());
        for (pos, (sent_idx, text)) in batch.iter().enumerate() {
            if text.is_empty() {
                out.push(GlossedSentenceResult {
                    sentence_index: *sent_idx,
                    original_text: String::new(),
                    glossed_words: Vec::new(),
                    chosen_word: None,
                    chosen_char_start: None,
                    chosen_char_end: None,
                    gloss: None,
                    lemma: None,
                    rendered_text: String::new(),
                    full_english: None,
                    source: "empty".to_string(),
                });
                continue;
            }

            // Build exact ±2 surrounding sentences window `[i-2, i-1]` and `[i+1, i+2]`
            let mut ctx_before: Vec<String> = Vec::with_capacity(2);
            if pos >= 2 {
                ctx_before.push(batch[pos - 2].1.clone());
                ctx_before.push(batch[pos - 1].1.clone());
            } else if pos == 1 {
                if let Some(last_pref) = context_prefix.last() {
                    ctx_before.push(last_pref.clone());
                }
                ctx_before.push(batch[0].1.clone());
            } else {
                for p in context_prefix.iter().rev().take(2).rev() {
                    ctx_before.push(p.clone());
                }
            }

            let mut ctx_after: Vec<String> = Vec::with_capacity(2);
            if pos + 2 < batch.len() {
                ctx_after.push(batch[pos + 1].1.clone());
                ctx_after.push(batch[pos + 2].1.clone());
            } else if pos + 1 < batch.len() {
                ctx_after.push(batch[pos + 1].1.clone());
                if let Some(first_suf) = context_suffix.first() {
                    ctx_after.push(first_suf.clone());
                }
            } else {
                for s in context_suffix.iter().take(2) {
                    ctx_after.push(s.clone());
                }
            }

            let norm = normalize_sentence_for_cache(text);
            let cache_key = sentence_cache_key(video_id, *sent_idx, &norm, opts_fp);
            if let Some(mut hit) = self.get_cached(&cache_key) {
                hit.sentence_index = *sent_idx;
                out.push(hit);
                continue;
            }

            translation_failed.store(false, Ordering::SeqCst);
            let tokens = tokenize_italian_candidates(text);
            let order = choose_candidate_order(&tokens, video_id, *sent_idx, seed, prefer_content);

            let pool_count = if prefer_content {
                let c = tokens.iter().filter(|t| t.is_content_word).count();
                if c > 0 { c } else { tokens.len() }
            } else {
                tokens.len()
            };
            let target_count = eff_settings.target_gloss_count(pool_count);

            let mut full_english: Option<String> = None;
            let mut chosen_pairs: Vec<(usize, LexiconMatch)> = Vec::with_capacity(target_count);
            for idx in order {
                if chosen_pairs.len() >= target_count {
                    break;
                }
                if let Some(m) = self.lookup_word_with_context(
                    text,
                    &tokens,
                    idx,
                    &ctx_before,
                    &ctx_after,
                    eff_settings.contextual_ai_translation,
                    false,
                    translator,
                    &mut full_english,
                ) {
                    chosen_pairs.push((idx, m));
                }
            }

            if want_full_en && full_english.is_none() {
                if let Some(tr) = translator {
                    full_english =
                        self.translate_with_surrounding_context(&ctx_before, text, &ctx_after, tr);
                }
            }

            // Sort glossed words in reading order (left-to-right in sentence)
            chosen_pairs.sort_by_key(|(idx, _)| tokens[*idx].byte_start);

            let render_refs: Vec<(&ItalianWordToken, &str)> = chosen_pairs
                .iter()
                .map(|(idx, m)| (&tokens[*idx], m.gloss.as_str()))
                .collect();
            let rendered = render_multi_glossed_sentence(text, &render_refs);

            let spans: Vec<GlossedWordSpan> = chosen_pairs
                .iter()
                .map(|(idx, m)| {
                    let tok = &tokens[*idx];
                    GlossedWordSpan {
                        word: tok.surface.clone(),
                        char_start: tok.char_start as u32,
                        char_end: tok.char_end as u32,
                        gloss: m.gloss.clone(),
                        lemma: Some(m.lemma.clone()),
                        source: m.source.to_string(),
                    }
                })
                .collect();

            let first = spans.first();
            let result = GlossedSentenceResult {
                sentence_index: *sent_idx,
                original_text: text.clone(),
                chosen_word: first.map(|f| f.word.clone()),
                chosen_char_start: first.map(|f| f.char_start),
                chosen_char_end: first.map(|f| f.char_end),
                gloss: first.map(|f| f.gloss.clone()),
                lemma: first.and_then(|f| f.lemma.clone()),
                source: first
                    .map(|f| f.source.clone())
                    .unwrap_or_else(|| "no_gloss".to_string()),
                glossed_words: spans,
                rendered_text: rendered,
                full_english,
            };

            // A failed translation is usually temporary: don't make its result permanent.
            if !translation_failed.load(Ordering::SeqCst) {
                self.put_cached(cache_key, &result);
            }
            out.push(result);
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::hmac_util::generate_nonce_hex;

    fn test_engine() -> (SubtitleEngine, PathBuf) {
        let nonce = generate_nonce_hex().unwrap();
        let dir = std::env::temp_dir().join(format!("dg-sub-test-{nonce}"));
        std::fs::create_dir_all(&dir).unwrap();
        let repo_db = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../subtitles/it_en_lexicon.sqlite");
        let eng = SubtitleEngine::open(repo_db.is_file().then_some(repo_db.as_path()), &dir);
        (eng, dir)
    }

    #[test]
    fn disambiguates_tricky_italian_homographs_and_idioms() {
        let (eng, dir) = test_engine();

        let check_word = |sentence: &str, target_lookup: &str, expected_substr: &[&str]| {
            let toks = tokenize_italian_candidates(sentence);
            let idx = toks
                .iter()
                .position(|t| t.lookup_word == target_lookup)
                .unwrap_or_else(|| panic!("token '{target_lookup}' not found in '{sentence}'"));
            let mut full_en = None;
            let m = eng
                .lookup_word_with_context(
                    sentence,
                    &toks,
                    idx,
                    &[],
                    &[],
                    false,
                    false,
                    None,
                    &mut full_en,
                )
                .unwrap_or_else(|| panic!("no gloss for '{target_lookup}' in '{sentence}'"));
            let gl = m.gloss.to_lowercase();
            assert!(
                expected_substr.iter().any(|e| gl.contains(e)),
                "sentence='{sentence}', word='{target_lookup}', got='{}', expected any of {expected_substr:?}",
                m.gloss
            );
        };

        check_word("Due anni fa siamo andati a Roma.", "fa", &["ago"]);
        check_word("Oggi fa caldo in centro.", "fa", &["is"]);
        check_word("Marco fa un bel disegno.", "fa", &["makes", "does"]);
        check_word("Apri la porta per favore.", "porta", &["door"]);
        check_word("Luca porta un libro nuovo.", "porta", &["brings", "carries"]);
        check_word("Era una giornata meravigliosa.", "era", &["was"]);
        check_word("Inizia una nuova era digitale.", "era", &["era", "age"]);
        check_word("Abito al secondo piano.", "piano", &["floor"]);
        check_word("Abbiamo un piano perfetto.", "piano", &["plan"]);
        check_word("Per favore parla piano.", "piano", &["slowly", "quietly"]);
        check_word("Sono stato a Milano ieri.", "stato", &["been"]);
        check_word("Lo stato italiano ha molte regioni.", "stato", &["state"]);
        check_word("Che bel tempo oggi!", "tempo", &["weather"]);
        check_word("Non ho molto tempo libero.", "tempo", &["time"]);
        check_word("Oggi c'è molto sole.", "c'è", &["there is"]);
        check_word("Ho dimenticato le chiavi sul tavolo.", "chiavi", &["keys"]);
        check_word("Ho dimenticato le chiavi sul tavolo.", "dimenticato", &["forgot"]);
        check_word("Bevo l'acqua fresca ogni mattina.", "acqua", &["water"]);
        check_word("La casa dell'amico è vicina.", "amico", &["friend"]);
        check_word("Ho avuto un'idea geniale.", "idea", &["idea"]);
        check_word("Abbiamo mangiato bene stasera.", "mangiato", &["eaten", "eat"]);
        check_word("Che vista bellissima dal ponte!", "bellissima", &["very beautiful"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn glosses_22_varied_italian_sentences_cleanly_and_caches_hits() {
        let (eng, dir) = test_engine();
        let settings = SubtitleSettings::default();
        let fixtures = [
            "Ho dimenticato le chiavi sul tavolo.",
            "[Musica] Oggi c'è molto sole in piazza.",
            "Bevo l'acqua fresca ogni mattina prima del lavoro.",
            "La casa dell'amico è vicino al mare.",
            "Abbiamo avuto un'idea davvero grande per il viaggio.",
            "Due anni fa siamo andati insieme in montagna.",
            "Oggi fa caldo ma stasera farà più fresco.",
            "Apri la porta e guarda fuori dalla finestra.",
            "Luca porta sempre un libro nella borsa.",
            "Abito al secondo piano vicino alla chiesa.",
            "Per favore parla piano perché sto imparando l'italiano.",
            "Sono stato a cena con i ragazzi ieri sera.",
            "Che bel tempo oggi per camminare lungo il fiume.",
            "Non ho tempo per finire questa domanda adesso.",
            "Abbiamo mangiato pane fresco e frutta al mercato.",
            "Che vista bellissima dal ponte antico!",
            "Il gatto dorme sul tavolo di legno vicino alla cucina.",
            "Domani mattina prenderemo il treno presto.",
            "Ogni parola nuova aiuta a capire meglio la storia.",
            "Questa risposta è molto chiara e vera.",
            "[Applausi] Grazie mille a tutti per la musica!",
            "L'isola è piccola ma piena di vita e colore.",
        ];

        let inputs: Vec<SubtitleSentenceInput> = fixtures
            .iter()
            .enumerate()
            .map(|(i, s)| SubtitleSentenceInput {
                sentence_index: i as u32,
                text: (*s).to_string(),
            })
            .collect();

        // Process in 2 batches respecting MAX_SENTENCES_PER_BATCH (20)
        let mut results = Vec::new();
        for chunk in inputs.chunks(MAX_SENTENCES_PER_BATCH) {
            results.extend(eng.gloss_sentences(
                "dQw4w9WgXcQ",
                chunk,
                &[],
                &[],
                &settings,
                None,
                None,
                false,
                None,
            ));
        }

        assert_eq!(results.len(), fixtures.len());
        for r in &results {
            assert!(
                r.gloss.is_some(),
                "expected a gloss for sentence {}: '{}'",
                r.sentence_index,
                r.original_text
            );
            assert!(
                r.rendered_text.contains(" (") && r.rendered_text.contains(')'),
                "expected inline parenthetical gloss in '{}'",
                r.rendered_text
            );
            assert!(
                !r.chosen_word.as_deref().unwrap_or("").contains("Musica"),
                "sound tag must never be glossed"
            );
        }

        // Second call must hit cache and return identical output
        let repeat = eng.gloss_sentences(
            "dQw4w9WgXcQ",
            &inputs[..5],
            &[],
            &[],
            &settings,
            None,
            None,
            false,
            None,
        );
        assert_eq!(repeat, results[..5]);
        let st = eng.runtime_status(settings, false);
        assert!(st.cache_hits >= 5);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn contextual_opus_alignment_picks_matching_sense() {
        let chosen = align_gloss_with_english_sentence(
            "plane",
            &["floor".to_string(), "plan".to_string(), "quietly".to_string()],
            "I live on the second floor of this building.",
        );
        assert_eq!(chosen.as_deref(), Some("floor"));

        // Irregular English verb family matching (dimenticato -> forget -> forgot)
        let forgot = align_gloss_with_english_sentence(
            "to forget",
            &[],
            "I forgot the keys on the table.",
        );
        assert_eq!(forgot.as_deref(), Some("forgot"));
    }

    #[test]
    fn multi_word_fixed_and_percentage_and_click_with_two_sentence_context() {
        let (eng, dir) = test_engine();

        // Mock contextual AI translator verifying ±2 sentence prompt receives surrounding sentences!
        let mock_tr: ContextualTranslator = Arc::new(|prompt: &str| {
            if prompt.contains("concerto") && prompt.contains("Marco suona il piano.") {
                Ok("The concert starts at 8. Marco plays the piano. The audience applauds.".to_string())
            } else if prompt.contains("palazzo") && prompt.contains("Abito al secondo piano.") {
                Ok("We entered the building. I live on the second floor. The view is nice.".to_string())
            } else {
                Ok("I forgot the keys on the table.".to_string())
            }
        });

        // 1. Multi-word FixedCount = 2
        let mut s_fixed = SubtitleSettings::default();
        s_fixed.gloss_count_mode = shared::subtitles::GlossCountMode::FixedCount;
        s_fixed.gloss_words_per_sentence = 2;
        let res_fixed = eng.gloss_sentences(
            "dQw4w9WgXcQ",
            &[SubtitleSentenceInput {
                sentence_index: 0,
                text: "Ho dimenticato le chiavi sul tavolo.".to_string(),
            }],
            &[],
            &[],
            &s_fixed,
            None,
            None,
            false,
            Some(&mock_tr),
        );
        assert_eq!(res_fixed[0].glossed_words.len(), 2);

        // 2. Percentage mode = 50% of 4 content words -> 2 glossed words
        let mut s_pct = SubtitleSettings::default();
        s_pct.gloss_count_mode = shared::subtitles::GlossCountMode::Percentage;
        s_pct.gloss_percentage = 50;
        let res_pct = eng.gloss_sentences(
            "dQw4w9WgXcQ",
            &[SubtitleSentenceInput {
                sentence_index: 1,
                text: "Domani mattina andremo al mercato centrale.".to_string(),
            }],
            &[],
            &[],
            &s_pct,
            None,
            None,
            false,
            None,
        );
        assert!(res_pct[0].glossed_words.len() >= 2);

        // 3. Click-to-translate `piano` with ±2 surrounding sentences disambiguates music vs building!
        let music_sent = "Marco suona il piano.";
        let piano_start = music_sent.find("piano").unwrap() as u32;
        let piano_end = piano_start + 5;
        let clicked_music = eng
            .gloss_clicked_word(
                music_sent,
                piano_start,
                piano_end,
                &[
                    "Il concerto inizia alle otto.".to_string(),
                    "Sul palco ci sono i musicisti.".to_string(),
                ],
                &[
                    "Il pubblico applaude forte.".to_string(),
                    "La melodia è bellissima.".to_string(),
                ],
                true,
                Some(&mock_tr),
            )
            .unwrap();
        assert_eq!(clicked_music.gloss, "piano");
        assert_eq!(clicked_music.source, "opus_ctx_aligned");

        let bldg_sent = "Abito al secondo piano.";
        let b_start = bldg_sent.find("piano").unwrap() as u32;
        let b_end = b_start + 5;
        let clicked_bldg = eng
            .gloss_clicked_word(
                bldg_sent,
                b_start,
                b_end,
                &[
                    "Siamo entrati nel palazzo antico.".to_string(),
                    "Le scale erano molto ripide.".to_string(),
                ],
                &[
                    "La vista dalla finestra è splendida.".to_string(),
                    "Ogni mattina bevo il caffè.".to_string(),
                ],
                true,
                Some(&mock_tr),
            )
            .unwrap();
        assert_eq!(clicked_bldg.gloss, "floor");
        assert_eq!(clicked_bldg.source, "opus_ctx_aligned");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn incomplete_glosses_are_not_reused_once_the_translator_works() {
        let (eng, dir) = test_engine();
        let mut settings = SubtitleSettings::default();
        settings.gloss_words_per_sentence = 3;
        // Invented words: no lexicon can know them, only the translator can gloss them.
        let input = [SubtitleSentenceInput {
            sentence_index: 0,
            text: "Zorbalo frignetta squimpolo.".to_string(),
        }];
        let gloss = |tr: Option<&ContextualTranslator>| {
            eng.gloss_sentences(
                "dQw4w9WgXcQ", &input, &[], &[], &settings, None, None, false, tr,
            )[0]
            .glossed_words
            .len()
        };
        let failing: ContextualTranslator = Arc::new(|_: &str| Err("still loading".to_string()));
        let working: ContextualTranslator = Arc::new(|text: &str| {
            Ok(match text {
                "zorbalo" => "one",
                "frignetta" => "two",
                "squimpolo" => "three",
                _ => "",
            }
            .to_string())
        });

        assert_eq!(gloss(None), 0);
        assert_eq!(gloss(Some(&failing)), 0);
        assert_eq!(gloss(Some(&working)), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batches_wait_for_pending_clicks() {
        let counter = Arc::new(AtomicUsize::new(0));
        yield_to_clicks(&counter); // returns immediately when nothing is pending
        let click = PendingClick::new(&counter);
        let waiting = Arc::clone(&counter);
        let batch = thread::spawn(move || yield_to_clicks(&waiting));
        thread::sleep(Duration::from_millis(50));
        assert!(!batch.is_finished());
        drop(click);
        batch.join().unwrap();
        assert_eq!(counter.load(Ordering::SeqCst), 0);
    }
}
