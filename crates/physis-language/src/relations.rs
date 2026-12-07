//! Binary relation sentences: prose <-> typed triples over an injected verb
//! lexicon.
//!
//! Additive to the unary Horn fragment: `Formula` is untouched, so existing
//! analyses and proofs keep their contract. A relation sentence names a verb
//! the caller supplies (typically the ontology's declared verbs with their
//! mechanical phrases), so this module never invents vocabulary it was not
//! given — an unknown phrase is a refusal, not a guess.

use crate::{SourceLanguage, MAX_SOURCE_BYTES, MAX_STATEMENTS};

/// One verb and the phrase that realizes it in a natural language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerbPhrase {
    pub verb: String,
    pub phrase: String,
}

/// One typed triple: `subject --verb--> object`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub verb: String,
    pub subject: String,
    pub object: String,
}

/// Mechanical English phrase for a canonical verb: `DEPENDS_ON` -> `depends on`.
pub fn english_phrase(verb: &str) -> String {
    verb.to_ascii_lowercase().replace('_', " ")
}

/// Italian phrase for a canonical verb, when one is registered. A missing
/// entry means the lexicon refuses that verb in Italian rather than
/// translating it by guesswork. Phrases must stay distinct (a shared phrase
/// would make the verb ambiguous on parse), which the tests enforce.
pub fn italian_phrase(verb: &str) -> Option<&'static str> {
    let phrase = match verb.to_ascii_uppercase().as_str() {
        "DEPENDS_ON" => "dipende da",
        "PRODUCES" => "produce",
        "DERIVED_FROM" => "deriva da",
        "OBSERVES" => "osserva",
        "SUPPORTS" => "supporta",
        "CONTRADICTS" => "contraddice",
        "EQUIVALENT_TO" => "è equivalente a",
        "DIFFERS_FROM" => "differisce da",
        "SIMILAR_TO" => "è simile a",
        "TRANSFORMS" => "trasforma",
        "CAUSES" => "causa",
        "CONTAINS" => "contiene",
        "DEFINES" => "definisce",
        "CALLS" => "chiama",
        "MAY_CALL" => "può chiamare",
        "OWNED_BY" => "è posseduto da",
        "IMPLEMENTS" => "implementa",
        "IMPORTS" => "importa",
        "CHANGED_IN" => "cambia in",
        "RUNS" => "esegue su",
        "OWNS" => "possiede",
        "EXECUTES" => "esegue",
        "WORKS_IN" => "lavora in",
        "LISTENS" => "ascolta su",
        "CONTROLS" => "controlla",
        "MOVES" => "muove",
        "MEASURES" => "misura",
        "PROTECTS" => "protegge",
        "ATTACHES" => "collega",
        "ROUTES_THROUGH" => "instrada attraverso",
        "MOVED_TO" => "spostato a",
        "STOCKED_AT" => "stoccato a",
        "REQUIRES" => "richiede",
        "HS_PARENT_OF" => "è genitore di",
        _ => return None,
    };
    Some(phrase)
}

/// A relation endpoint: a bare name (`alpha`) or a canonical world id
/// (`file:src/lib.rs`, `symbol:lib.rs::a`, `package:crates/a`).
///
/// The earlier rule allowed `[A-Za-z0-9_-]` only, so every real id the world
/// emits was rejected — the language layer could not name an object it was
/// built to talk about (ONT-06). The formal syntax already separates on `|`, so
/// that is the one character an endpoint may not contain; prose separates on
/// whitespace, which is likewise excluded by construction.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && !id.chars().any(|c| c.is_whitespace() || c == '|')
        && !id.starts_with(':')
        && !id.ends_with(':')
}

fn split_statements(source: &str, language: SourceLanguage) -> Result<Vec<&str>, String> {
    let separators: &[char] = match language {
        SourceLanguage::En | SourceLanguage::It => &['.', ';', '\n'],
        SourceLanguage::Formal => &[';', '\n'],
    };
    let mut out = Vec::new();
    let mut start = 0;
    for (index, ch) in source.char_indices() {
        if !separators.contains(&ch) {
            continue;
        }
        // A dot inside an id is not a sentence end: `file:src/lib.rs depends
        // on file:src/a.rs` must stay one statement. A dot ends a statement
        // only when whitespace or the end of the source follows it. Other
        // separators are unambiguous.
        if ch == '.' {
            let after = &source[index + 1..];
            let next = after.chars().next();
            if next.is_some_and(|c| !c.is_whitespace()) {
                continue;
            }
        }
        push_segment(source, start, index, &mut out)?;
        start = index + ch.len_utf8();
    }
    push_segment(source, start, source.len(), &mut out)?;
    Ok(out)
}

fn push_segment<'a>(
    source: &'a str,
    start: usize,
    end: usize,
    out: &mut Vec<&'a str>,
) -> Result<(), String> {
    let segment = source[start..end].trim();
    if segment.is_empty() {
        return Ok(());
    }
    if out.len() == MAX_STATEMENTS {
        return Err(format!("source exceeds MAX_STATEMENTS ({MAX_STATEMENTS})"));
    }
    out.push(segment);
    Ok(())
}

fn verb_for_phrase(phrase: &str, lexicon: &[VerbPhrase]) -> Option<String> {
    lexicon
        .iter()
        .find(|p| p.phrase.eq_ignore_ascii_case(phrase))
        .map(|p| p.verb.clone())
}

fn phrase_for_verb(verb: &str, lexicon: &[VerbPhrase]) -> Option<String> {
    lexicon
        .iter()
        .find(|p| p.verb.eq_ignore_ascii_case(verb))
        .map(|p| p.phrase.clone())
}

fn parse_statement(
    statement: &str,
    language: SourceLanguage,
    lexicon: &[VerbPhrase],
) -> Result<Relation, String> {
    if language == SourceLanguage::Formal {
        let body = statement.strip_prefix("rel|").unwrap_or(statement);
        let parts: Vec<&str> = body.split('|').collect();
        let [verb, subject, object] = parts.as_slice() else {
            return Err(format!("not a formal relation triple: {statement:?}"));
        };
        let verb = lexicon
            .iter()
            .find(|p| p.verb.eq_ignore_ascii_case(verb))
            .map(|p| p.verb.clone())
            .ok_or_else(|| format!("unknown relation verb {verb:?}"))?;
        if !valid_id(subject) || !valid_id(object) {
            return Err(format!("invalid relation endpoint in {statement:?}"));
        }
        return Ok(Relation {
            verb,
            subject: (*subject).into(),
            object: (*object).into(),
        });
    }
    let words: Vec<&str> = statement.split_whitespace().collect();
    if words.len() < 3 {
        return Err(format!("not a relation sentence: {statement:?}"));
    }
    let subject = words[0];
    let object = words[words.len() - 1];
    let phrase = words[1..words.len() - 1].join(" ");
    let verb = verb_for_phrase(&phrase, lexicon)
        .ok_or_else(|| format!("unknown relation phrase {phrase:?}"))?;
    if !valid_id(subject) || !valid_id(object) {
        return Err(format!("invalid relation endpoint in {statement:?}"));
    }
    Ok(Relation {
        verb,
        subject: subject.into(),
        object: object.into(),
    })
}

/// Parse prose (or formal `rel|VERB|a|b`) into typed relations under `lexicon`.
pub fn parse(
    source: &str,
    language: SourceLanguage,
    lexicon: &[VerbPhrase],
) -> Result<Vec<Relation>, String> {
    if source.trim().is_empty() {
        return Err("empty source".into());
    }
    if source.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "source exceeds MAX_SOURCE_BYTES ({MAX_SOURCE_BYTES})"
        ));
    }
    let mut relations = Vec::new();
    for statement in split_statements(source, language)? {
        relations.push(parse_statement(statement, language, lexicon)?);
    }
    Ok(relations)
}

/// Realize one relation, then prove the round-trip: the text must parse back to
/// the same triple under the same lexicon. Meaning-preserving or refused.
pub fn linearize(
    relation: &Relation,
    language: SourceLanguage,
    lexicon: &[VerbPhrase],
) -> Result<String, String> {
    let text = match language {
        SourceLanguage::Formal => format!(
            "rel|{}|{}|{}",
            relation.verb, relation.subject, relation.object
        ),
        SourceLanguage::En | SourceLanguage::It => {
            let phrase = phrase_for_verb(&relation.verb, lexicon)
                .ok_or_else(|| format!("no phrase for verb {:?}", relation.verb))?;
            format!("{} {} {}", relation.subject, phrase, relation.object)
        }
    };
    let roundtrip = parse(&text, language, lexicon)?;
    if roundtrip != vec![relation.clone()] {
        return Err("target language cannot faithfully realize this relation".into());
    }
    Ok(text)
}

/// What a name in a sentence resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    /// Exactly one world object the name denotes.
    Resolved(String),
    /// No world object the resolver knows under this name.
    Unknown,
    /// More than one candidate. Kept as the whole list: picking one would be
    /// the kind of silent choice this engine refuses everywhere else.
    Ambiguous(Vec<String>),
}

/// A bound relation: canonical ids, or the first reason it did not bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundRelation {
    pub relation: Relation,
    pub subject: Binding,
    pub object: Binding,
}

impl BoundRelation {
    /// True only when both ends name one object. An unresolved or ambiguous end
    /// is not a relation about the world, whatever it parses to.
    pub fn is_ground(&self) -> bool {
        matches!(
            (&self.subject, &self.object),
            (Binding::Resolved(_), Binding::Resolved(_))
        )
    }

    /// The relation as canonical ids, when both ends resolved.
    pub fn grounded(&self) -> Option<Relation> {
        match (&self.subject, &self.object) {
            (Binding::Resolved(subject), Binding::Resolved(object)) => Some(Relation {
                verb: self.relation.verb.clone(),
                subject: subject.clone(),
                object: object.clone(),
            }),
            _ => None,
        }
    }
}

/// Resolve the names in `relations` against the caller's world.
///
/// The parser cannot know whether `lib.rs` means one file or two, so it does not
/// guess: it hands back every candidate and the caller decides. `resolve`
/// returns the candidates for a name — the caller's own alias table, entity
/// index, or a closure over the snapshot.
pub fn bind(
    relations: &[Relation],
    mut resolve: impl FnMut(&str) -> Vec<String>,
) -> Vec<BoundRelation> {
    let bind_one = |name: &str, resolve: &mut dyn FnMut(&str) -> Vec<String>| {
        // A canonical id that the caller already knows binds to itself: the
        // sentence names the object, so no lookup is needed.
        let mut candidates = resolve(name);
        if candidates.is_empty() && !name.contains(':') {
            return Binding::Unknown;
        }
        match candidates.len() {
            0 => Binding::Resolved(name.to_string()),
            1 => Binding::Resolved(candidates.remove(0)),
            _ => Binding::Ambiguous(candidates),
        }
    };
    relations
        .iter()
        .map(|relation| BoundRelation {
            relation: relation.clone(),
            subject: bind_one(&relation.subject, &mut resolve),
            object: bind_one(&relation.object, &mut resolve),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lexicon() -> Vec<VerbPhrase> {
        vec![
            VerbPhrase {
                verb: "DEPENDS_ON".into(),
                phrase: "depends on".into(),
            },
            VerbPhrase {
                verb: "CALLS".into(),
                phrase: "calls".into(),
            },
        ]
    }

    #[test]
    fn english_roundtrip_parses_and_realizes() {
        let lex = lexicon();
        let rel = Relation {
            verb: "DEPENDS_ON".into(),
            subject: "file-a".into(),
            object: "symbol-b".into(),
        };
        let text = linearize(&rel, SourceLanguage::En, &lex).unwrap();
        assert_eq!(text, "file-a depends on symbol-b");
        assert_eq!(parse(&text, SourceLanguage::En, &lex).unwrap(), vec![rel]);
    }

    #[test]
    fn formal_roundtrip_and_multiple_statements() {
        let lex = lexicon();
        let rels = parse(
            "rel|CALLS|a|b; rel|DEPENDS_ON|c|d",
            SourceLanguage::Formal,
            &lex,
        )
        .unwrap();
        assert_eq!(rels.len(), 2);
        assert_eq!(
            linearize(&rels[0], SourceLanguage::Formal, &lex).unwrap(),
            "rel|CALLS|a|b"
        );
    }

    #[test]
    fn unknown_phrase_is_refused_not_guessed() {
        assert!(parse("a hugs b", SourceLanguage::En, &lexicon()).is_err());
        assert!(parse("rel|HUGS|a|b", SourceLanguage::Formal, &lexicon()).is_err());
    }

    #[test]
    fn italian_realizes_through_its_own_lexicon() {
        let lex: Vec<VerbPhrase> = ["DEPENDS_ON", "CALLS", "ATTACHES"]
            .iter()
            .map(|verb| VerbPhrase {
                verb: (*verb).to_string(),
                phrase: italian_phrase(verb)
                    .expect("registered italian phrase")
                    .to_string(),
            })
            .collect();
        let rel = Relation {
            verb: "DEPENDS_ON".into(),
            subject: "a".into(),
            object: "b".into(),
        };
        let text = linearize(&rel, SourceLanguage::It, &lex).unwrap();
        assert_eq!(text, "a dipende da b");
        assert_eq!(parse(&text, SourceLanguage::It, &lex).unwrap(), vec![rel]);
    }

    #[test]
    fn italian_phrases_are_distinct_for_the_registered_set() {
        use std::collections::BTreeSet;
        let mut seen = BTreeSet::new();
        for verb in ["DEPENDS_ON", "CALLS", "ATTACHES", "RUNS", "EXECUTES"] {
            let phrase = italian_phrase(verb).expect("registered phrase");
            assert!(
                seen.insert(phrase),
                "duplicate italian phrase {phrase:?} would make a verb ambiguous"
            );
        }
    }
    /// Real ids, the ones the world actually emits.
    #[test]
    fn canonical_world_ids_roundtrip_in_every_language() {
        let en = vec![VerbPhrase {
            verb: "CALLS".into(),
            phrase: "calls".into(),
        }];
        let it = vec![VerbPhrase {
            verb: "CALLS".into(),
            phrase: "chiama".into(),
        }];
        let relation = Relation {
            verb: "CALLS".into(),
            subject: "symbol:src/lib.rs::alpha".into(),
            object: "symbol:src/lib.rs::beta".into(),
        };
        for (language, lexicon) in [
            (SourceLanguage::En, &en),
            (SourceLanguage::It, &it),
            (SourceLanguage::Formal, &en),
        ] {
            let text = linearize(&relation, language, lexicon).unwrap_or_else(|error| {
                panic!("{language:?} refused a canonical id: {error}");
            });
            assert_eq!(
                parse(&text, language, lexicon).unwrap(),
                vec![relation.clone()],
                "{language:?} lost the id in {text:?}"
            );
        }
    }

    /// A dot inside a path is not a sentence end; a dot followed by space is.
    #[test]
    fn paths_with_dots_do_not_split_sentences() {
        let lex = vec![VerbPhrase {
            verb: "DEPENDS_ON".into(),
            phrase: "depends on".into(),
        }];
        let text =
            "file:src/lib.rs depends on file:src/a.rs. file:src/b.rs depends on file:src/c.rs";
        let parsed = parse(text, SourceLanguage::En, &lex).unwrap();
        assert_eq!(parsed.len(), 2, "{parsed:?}");
        assert_eq!(parsed[0].subject, "file:src/lib.rs");
        assert_eq!(parsed[1].object, "file:src/c.rs");
    }

    #[test]
    fn an_alias_binds_to_the_one_candidate() {
        let relations = vec![Relation {
            verb: "CALLS".into(),
            subject: "alpha".into(),
            object: "beta".into(),
        }];
        let bound = bind(&relations, |name| match name {
            "alpha" => vec!["symbol:src/lib.rs::alpha".to_string()],
            "beta" => vec!["symbol:src/lib.rs::beta".to_string()],
            _ => Vec::new(),
        });
        assert_eq!(
            bound[0].grounded(),
            Some(Relation {
                verb: "CALLS".into(),
                subject: "symbol:src/lib.rs::alpha".into(),
                object: "symbol:src/lib.rs::beta".into(),
            })
        );
    }

    #[test]
    fn an_ambiguous_alias_is_refused_rather_than_guessed() {
        let relations = vec![Relation {
            verb: "CALLS".into(),
            subject: "new".into(),
            object: "beta".into(),
        }];
        let bound = bind(&relations, |name| match name {
            "new" => vec![
                "symbol:a.rs::Impl::new".to_string(),
                "symbol:b.rs::Impl::new".to_string(),
            ],
            "beta" => vec!["symbol:b.rs::beta".to_string()],
            _ => Vec::new(),
        });
        assert!(matches!(bound[0].subject, Binding::Ambiguous(_)));
        assert!(!bound[0].is_ground());
        assert_eq!(bound[0].grounded(), None);
    }

    /// A canonical id the resolver does not know is still the object the
    /// sentence names; an unknown bare word is not.
    #[test]
    fn a_canonical_id_binds_to_itself_and_a_bare_word_does_not() {
        let relations = vec![Relation {
            verb: "CALLS".into(),
            subject: "file:src/lib.rs".into(),
            object: "beta".into(),
        }];
        let bound = bind(&relations, |_| Vec::new());
        assert_eq!(
            bound[0].subject,
            Binding::Resolved("file:src/lib.rs".to_string())
        );
        assert_eq!(bound[0].object, Binding::Unknown);
        assert!(!bound[0].is_ground());
    }
}
