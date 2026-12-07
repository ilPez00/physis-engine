//! Controlled frontends for the pinned concept mapping.
//!
//! Pure, dependency-free parsing and linearization over a bounded
//! fragment: controlled English, controlled Italian, and a formal
//! unary Horn notation. Unsupported statements become bounded
//! diagnostics with `complete = false`; meaning is never guessed.

use crate::{
    identity, Analysis, Atom, Diagnostic, Formula, SourceLanguage, Span, Statement,
    StatementStatus, Term, MAPPING, MAX_SOURCE_BYTES, MAX_STATEMENTS, PARSER, SCHEMA,
};

pub fn inspect(source: &str, language: SourceLanguage) -> Result<Analysis, String> {
    if source.trim().is_empty() {
        return Err("empty source".into());
    }
    if source.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "source exceeds MAX_SOURCE_BYTES ({MAX_SOURCE_BYTES})"
        ));
    }
    let spans = statement_spans(source, language)?;
    if spans.is_empty() {
        return Err("source contains no statements".into());
    }
    let mut statements = Vec::new();
    let mut diagnostics = Vec::new();
    for (start, end) in spans {
        let text = &source[start..end];
        match parse_statement(text, language) {
            Ok(formula) => statements.push(Statement {
                id: formula.id(),
                span: Span { start, end },
                formula,
                status: StatementStatus::Asserted,
            }),
            Err((code, detail)) => diagnostics.push(Diagnostic {
                span: Span { start, end },
                code,
                detail,
            }),
        }
    }
    Ok(Analysis {
        schema: SCHEMA.into(),
        id: identity(
            "language-source",
            &[SCHEMA, PARSER, MAPPING, language.label(), source],
        ),
        source_hash: identity("source", &[source]),
        source_language: language,
        source: source.into(),
        parser: PARSER.into(),
        concept_mapping: MAPPING.into(),
        complete: diagnostics.is_empty(),
        statements,
        diagnostics,
    })
}

pub fn linearize(formula: &Formula, language: SourceLanguage) -> Result<String, String> {
    formula.validate()?;
    let text = match formula {
        Formula::Atom { atom } => match language {
            SourceLanguage::En => english_atom(atom),
            SourceLanguage::It => italian_atom(atom),
            SourceLanguage::Formal => Ok(formal_atom(atom)),
        },
        Formula::ForAll {
            variable,
            antecedent,
            consequent,
        } => match language {
            SourceLanguage::En => english_forall(antecedent, consequent),
            SourceLanguage::It => italian_forall(antecedent, consequent),
            SourceLanguage::Formal => Ok(format!(
                "forall {variable}: {} -> {}",
                formal_atom(antecedent),
                formal_atom(consequent)
            )),
        },
    }?;
    // Linearization is a meaning-preserving contract, not merely pretty text.
    // This also rejects uncanonical imported entity/concept aliases and pronouns.
    let roundtrip = inspect(&text, language)?;
    if !roundtrip.complete || roundtrip.meaning() != vec![formula.normalized()] {
        return Err("target language cannot faithfully realize this formula".into());
    }
    Ok(text)
}

/// Natural-language statements split at period, semicolon or newline;
/// formal statements split at semicolon or newline only, so a
/// binder's period never splits a formal rule.
fn statement_spans(source: &str, language: SourceLanguage) -> Result<Vec<(usize, usize)>, String> {
    let separators: &[char] = match language {
        SourceLanguage::En | SourceLanguage::It => &['.', ';', '\n'],
        SourceLanguage::Formal => &[';', '\n'],
    };
    let mut spans = Vec::new();
    let mut start = 0;
    for (index, separator) in source.char_indices() {
        if separators.contains(&separator) {
            push_span(source, start, index, &mut spans)?;
            start = index + separator.len_utf8();
        }
    }
    push_span(source, start, source.len(), &mut spans)?;
    Ok(spans)
}

fn push_span(
    source: &str,
    start: usize,
    end: usize,
    spans: &mut Vec<(usize, usize)>,
) -> Result<(), String> {
    let segment = &source[start..end];
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if spans.len() == MAX_STATEMENTS {
        return Err(format!("source exceeds MAX_STATEMENTS ({MAX_STATEMENTS})"));
    }
    let lead = segment.len() - segment.trim_start().len();
    spans.push((start + lead, start + lead + trimmed.len()));
    Ok(())
}

fn parse_statement(text: &str, language: SourceLanguage) -> Result<Formula, (String, String)> {
    match language {
        SourceLanguage::En => parse_english(text),
        SourceLanguage::It => parse_italian(text),
        SourceLanguage::Formal => parse_formal(text),
    }
}

fn unsupported(text: &str, reason: &str) -> (String, String) {
    (
        "unsupported_statement".into(),
        format!("{reason}: {text:?}"),
    )
}

fn unknown_predicate(word: &str) -> (String, String) {
    (
        "unknown_predicate".into(),
        format!("unknown predicate word {word:?}"),
    )
}

fn eq_keyword(word: &str, keyword: &str) -> bool {
    word.eq_ignore_ascii_case(keyword)
}

type Lexicon = fn(&str) -> Option<&'static str>;

fn english_predicate(word: &str) -> Option<&'static str> {
    match word.to_ascii_lowercase().as_str() {
        "human" | "humans" => Some("Human"),
        "mortal" | "mortals" => Some("Mortal"),
        _ => None,
    }
}

fn italian_predicate(word: &str) -> Option<&'static str> {
    match word.to_ascii_lowercase().as_str() {
        "uomo" | "uomini" | "umano" | "umani" => Some("Human"),
        "mortale" | "mortali" => Some("Mortal"),
        _ => None,
    }
}

fn singular(
    text: &str,
    name: &str,
    predicate_word: &str,
    negated: bool,
    lexicon: Lexicon,
) -> Result<Formula, (String, String)> {
    let entity = natural_entity(text, name)?;
    let predicate = lexicon(predicate_word).ok_or_else(|| unknown_predicate(predicate_word))?;
    Ok(Formula::Atom {
        atom: Atom {
            predicate: predicate.into(),
            term: Term::Entity(entity),
            negated,
        },
    })
}

fn universal(
    subject_word: &str,
    predicate_word: &str,
    negated: bool,
    lexicon: Lexicon,
) -> Result<Formula, (String, String)> {
    let antecedent = lexicon(subject_word).ok_or_else(|| unknown_predicate(subject_word))?;
    let consequent = lexicon(predicate_word).ok_or_else(|| unknown_predicate(predicate_word))?;
    Ok(Formula::ForAll {
        variable: "v0".into(),
        antecedent: Atom {
            predicate: antecedent.into(),
            term: Term::Variable("v0".into()),
            negated: false,
        },
        consequent: Atom {
            predicate: consequent.into(),
            term: Term::Variable("v0".into()),
            negated,
        },
    })
}

/// A proper name is any validated ASCII identifier, canonicalized
/// through the pinned name mapping; unresolved pronouns are never
/// admitted as names.
fn natural_entity(text: &str, word: &str) -> Result<String, (String, String)> {
    if is_pronoun(word) {
        return Err(unsupported(text, "unresolved pronoun is not a proper name"));
    }
    if is_identifier(word) {
        Ok(canonical_entity(word))
    } else {
        Err(unsupported(text, "invalid proper name"))
    }
}

fn is_identifier(word: &str) -> bool {
    !word.is_empty()
        && word.len() <= 80
        && word.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
}

fn is_pronoun(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "i" | "me"
            | "you"
            | "he"
            | "him"
            | "she"
            | "her"
            | "it"
            | "we"
            | "us"
            | "they"
            | "them"
            | "io"
            | "tu"
            | "lui"
            | "lei"
            | "esso"
            | "essa"
            | "noi"
            | "voi"
            | "loro"
            | "gli"
            | "le"
    )
}

fn parse_english(text: &str) -> Result<Formula, (String, String)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() == 3 && eq_keyword(words[1], "is") {
        return singular(text, words[0], words[2], false, english_predicate);
    }
    if words.len() == 4 && eq_keyword(words[1], "is") && eq_keyword(words[2], "not") {
        return singular(text, words[0], words[3], true, english_predicate);
    }
    if words.len() == 4 && eq_keyword(words[0], "all") && eq_keyword(words[2], "are") {
        return universal(words[1], words[3], false, english_predicate);
    }
    if words.len() == 4 && eq_keyword(words[0], "no") && eq_keyword(words[2], "are") {
        return universal(words[1], words[3], true, english_predicate);
    }
    Err(unsupported(
        text,
        "statement does not match the controlled English grammar",
    ))
}

fn parse_italian(text: &str) -> Result<Formula, (String, String)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() == 4 && eq_keyword(words[0], "nessun") && eq_keyword(words[2], "è") {
        return universal(words[1], words[3], true, italian_predicate);
    }
    if !eq_keyword(words[0], "tutti") {
        // <name> [non] è [un] <predicate>
        let negated = words.len() > 1 && eq_keyword(words[1], "non");
        let verb = usize::from(negated) + 1;
        if words.len() == verb + 2 && eq_keyword(words[verb], "è") {
            return singular(text, words[0], words[verb + 1], negated, italian_predicate);
        }
        if words.len() == verb + 3
            && eq_keyword(words[verb], "è")
            && eq_keyword(words[verb + 1], "un")
        {
            return singular(text, words[0], words[verb + 2], negated, italian_predicate);
        }
    } else if words.len() >= 5 && (eq_keyword(words[1], "gli") || eq_keyword(words[1], "i")) {
        // Ambiguous quantifier/negation scope is not guessed. Use `Nessun ...`.
        if words.len() == 5 && eq_keyword(words[3], "sono") {
            return universal(words[2], words[4], false, italian_predicate);
        }
    }
    Err(unsupported(
        text,
        "statement does not match the controlled Italian grammar",
    ))
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Identifier(String),
    LParen,
    RParen,
    Colon,
    Dot,
    Arrow,
    Bang,
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn tokenize(text: &str) -> Option<Vec<Token>> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut position = 0;
    while position < bytes.len() {
        let byte = bytes[position];
        match byte {
            b' ' | b'\t' | b'\r' => position += 1,
            b'(' => {
                tokens.push(Token::LParen);
                position += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                position += 1;
            }
            b':' => {
                tokens.push(Token::Colon);
                position += 1;
            }
            b'.' => {
                tokens.push(Token::Dot);
                position += 1;
            }
            b'!' => {
                tokens.push(Token::Bang);
                position += 1;
            }
            b'-' if bytes.get(position + 1) == Some(&b'>') => {
                tokens.push(Token::Arrow);
                position += 2;
            }
            byte if is_identifier_byte(byte) => {
                let mut end = position + 1;
                while end < bytes.len() && is_identifier_byte(bytes[end]) {
                    end += 1;
                }
                while bytes.get(end) == Some(&b'-')
                    && bytes
                        .get(end + 1)
                        .is_some_and(|byte| is_identifier_byte(*byte))
                {
                    end += 1;
                    while end < bytes.len() && is_identifier_byte(bytes[end]) {
                        end += 1;
                    }
                }
                tokens.push(Token::Identifier(
                    std::str::from_utf8(&bytes[position..end]).ok()?.to_owned(),
                ));
                position = end;
            }
            _ => return None,
        }
    }
    Some(tokens)
}

struct Cursor {
    tokens: Vec<Token>,
    position: usize,
}

impl Cursor {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.position)
    }

    fn bump(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.position).cloned();
        if token.is_some() {
            self.position += 1;
        }
        token
    }

    fn is_end(&self) -> bool {
        self.position >= self.tokens.len()
    }
}

fn is_forall_head(cursor: &Cursor) -> bool {
    matches!(cursor.peek(), Some(Token::Identifier(word)) if word == "forall")
        && matches!(
            cursor.tokens.get(cursor.position + 1),
            Some(Token::Identifier(_))
        )
}

fn parse_formal(text: &str) -> Result<Formula, (String, String)> {
    let tokens = tokenize(text)
        .ok_or_else(|| unsupported(text, "character outside the controlled formal alphabet"))?;
    let mut cursor = Cursor {
        tokens,
        position: 0,
    };
    let formula = if is_forall_head(&cursor) {
        parse_forall(&mut cursor, text)?
    } else {
        Formula::Atom {
            atom: parse_atom(&mut cursor, None, text)?,
        }
    };
    if !cursor.is_end() {
        return Err(unsupported(text, "trailing tokens after the formula"));
    }
    formula
        .validate()
        .map_err(|_| unsupported(text, "formula is outside the supported fragment"))?;
    Ok(formula)
}

fn parse_forall(cursor: &mut Cursor, text: &str) -> Result<Formula, (String, String)> {
    cursor.bump(); // consumed "forall" by is_forall_head
    let variable = match cursor.bump() {
        Some(Token::Identifier(name)) => name,
        _ => return Err(unsupported(text, "forall requires a bound variable")),
    };
    // A binder may be written with ':', '.' or '('; its period never
    // splits the rule because formal statements do not split on '.'.
    let parenthesized = match cursor.bump() {
        Some(Token::Colon) | Some(Token::Dot) => false,
        Some(Token::LParen) => true,
        _ => {
            return Err(unsupported(
                text,
                "forall binder must be followed by ':', '.' or '('",
            ))
        }
    };
    let antecedent = parse_atom(cursor, Some(variable.as_str()), text)?;
    match cursor.bump() {
        Some(Token::Arrow) => {}
        _ => {
            return Err(unsupported(
                text,
                "forall requires '->' between antecedent and consequent",
            ))
        }
    }
    let consequent = parse_atom(cursor, Some(variable.as_str()), text)?;
    if parenthesized && !matches!(cursor.bump(), Some(Token::RParen)) {
        return Err(unsupported(
            text,
            "parenthesized forall requires a closing ')'",
        ));
    }
    Ok(Formula::ForAll {
        variable,
        antecedent,
        consequent,
    })
}

fn parse_atom(
    cursor: &mut Cursor,
    bound: Option<&str>,
    text: &str,
) -> Result<Atom, (String, String)> {
    let mut negated = false;
    match cursor.peek() {
        Some(Token::Identifier(word)) if word == "not" => {
            cursor.bump();
            negated = true;
        }
        Some(Token::Bang) => {
            cursor.bump();
            negated = true;
        }
        _ => {}
    }
    let predicate = match cursor.bump() {
        Some(Token::Identifier(name)) => name,
        _ => return Err(unsupported(text, "predicate expected")),
    };
    if !matches!(cursor.bump(), Some(Token::LParen)) {
        return Err(unsupported(text, "predicate application requires '('"));
    }
    let term = match cursor.bump() {
        Some(Token::Identifier(name)) => name,
        _ => {
            return Err(unsupported(
                text,
                "term expected inside predicate application",
            ))
        }
    };
    if !matches!(cursor.bump(), Some(Token::RParen)) {
        return Err(unsupported(text, "predicate application requires ')'"));
    }
    let term = match bound {
        Some(variable) if variable == term => Term::Variable(variable.to_owned()),
        _ => Term::Entity(canonical_entity(&term)),
    };
    Ok(Atom {
        predicate: canonical_predicate(&predicate),
        term,
        negated,
    })
}

/// Explicit formal aliases: H -> Human, M -> Mortal.
fn canonical_predicate(identifier: &str) -> String {
    match identifier {
        "H" => "Human".into(),
        "M" => "Mortal".into(),
        _ => identifier.into(),
    }
}

/// Names use consistent canonical casing: lowercase, with the
/// explicit name mapping s/Socrates/Socrate -> socrates.
fn canonical_entity(identifier: &str) -> String {
    let lowered = identifier.to_ascii_lowercase();
    match lowered.as_str() {
        "s" | "socrates" | "socrate" => "socrates".into(),
        _ => lowered,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Concept {
    Human,
    Mortal,
}

impl Concept {
    fn english(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Mortal => "mortal",
        }
    }

    fn english_plural(self) -> &'static str {
        match self {
            Self::Human => "humans",
            Self::Mortal => "mortals",
        }
    }

    fn italian(self) -> &'static str {
        match self {
            Self::Human => "uomo",
            Self::Mortal => "mortale",
        }
    }

    fn italian_plural(self) -> &'static str {
        match self {
            Self::Human => "uomini",
            Self::Mortal => "mortali",
        }
    }
}

fn natural_concept(predicate: &str) -> Result<Concept, String> {
    match predicate {
        "Human" | "H" => Ok(Concept::Human),
        "Mortal" | "M" => Ok(Concept::Mortal),
        _ => Err(format!(
            "unknown natural-language concept realization {predicate:?}"
        )),
    }
}

fn entity_of(atom: &Atom) -> Result<&str, String> {
    match &atom.term {
        Term::Entity(entity) => Ok(entity),
        Term::Variable(_) => Err("atom term must be an entity".into()),
    }
}

fn natural_name(entity: &str, proper: &str) -> String {
    let name = if entity.eq_ignore_ascii_case("s") {
        "socrates"
    } else {
        entity
    };
    if name.eq_ignore_ascii_case("socrates") || name.eq_ignore_ascii_case("socrate") {
        proper.into()
    } else {
        capitalize(name)
    }
}

fn capitalize(name: &str) -> String {
    let mut characters = name.chars();
    match characters.next() {
        Some(first) if first.is_ascii_lowercase() => {
            first.to_ascii_uppercase().to_string() + characters.as_str()
        }
        _ => name.into(),
    }
}

fn formal_atom(atom: &Atom) -> String {
    let negation = if atom.negated { "not " } else { "" };
    format!("{negation}{}({})", atom.predicate, formal_term(&atom.term))
}

fn formal_term(term: &Term) -> String {
    match term {
        Term::Entity(entity) => canonical_entity(entity),
        Term::Variable(variable) => variable.clone(),
    }
}

fn english_atom(atom: &Atom) -> Result<String, String> {
    let concept = natural_concept(&atom.predicate)?;
    let entity = entity_of(atom)?;
    let copula = if atom.negated { "is not" } else { "is" };
    Ok(format!(
        "{} {copula} {}.",
        natural_name(entity, "Socrates"),
        concept.english()
    ))
}

fn italian_atom(atom: &Atom) -> Result<String, String> {
    let concept = natural_concept(&atom.predicate)?;
    let entity = entity_of(atom)?;
    let verb = if atom.negated { "non è" } else { "è" };
    let article = if atom.negated { "" } else { "un " };
    Ok(format!(
        "{} {verb} {article}{}.",
        natural_name(entity, "Socrate"),
        concept.italian()
    ))
}

fn english_forall(antecedent: &Atom, consequent: &Atom) -> Result<String, String> {
    if antecedent.negated {
        return Err("negative antecedents have no controlled English realization".into());
    }
    let subject = natural_concept(&antecedent.predicate)?;
    let concept = natural_concept(&consequent.predicate)?;
    let quantifier = if consequent.negated { "No" } else { "All" };
    Ok(format!(
        "{quantifier} {} are {}.",
        subject.english_plural(),
        concept.english()
    ))
}

fn italian_forall(antecedent: &Atom, consequent: &Atom) -> Result<String, String> {
    if antecedent.negated {
        return Err("negative antecedents have no controlled Italian realization".into());
    }
    let subject = natural_concept(&antecedent.predicate)?;
    let concept = natural_concept(&consequent.predicate)?;
    let plural = subject.italian_plural();
    let article = if plural.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "gli"
    } else {
        "i"
    };
    if consequent.negated {
        return Ok(format!(
            "Nessun {} è {}.",
            subject.italian(),
            concept.italian()
        ));
    }
    Ok(format!(
        "Tutti {article} {plural} sono {}.",
        concept.italian_plural()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_frontends_share_one_normalized_meaning() {
        let sources = [
            (
                "Socrates is human. All humans are mortal.",
                SourceLanguage::En,
            ),
            (
                "Socrate è un uomo. Tutti gli uomini sono mortali.",
                SourceLanguage::It,
            ),
            (
                "Human(socrates); forall x: Human(x) -> Mortal(x)",
                SourceLanguage::Formal,
            ),
        ];
        let analyses: Vec<_> = sources
            .iter()
            .map(|(source, language)| inspect(source, *language).unwrap())
            .collect();
        let expected = analyses[0].meaning();
        for analysis in &analyses {
            assert!(analysis.complete, "{:?}", analysis.diagnostics);
            assert_eq!(analysis.meaning(), expected);
            assert!(analysis
                .statements
                .iter()
                .all(|statement| statement.status == StatementStatus::Asserted));
            analysis.validate().unwrap();
        }
        assert_eq!(analyses[0].statements[0].id, analyses[1].statements[0].id);
        assert_eq!(analyses[0].statements[1].id, analyses[2].statements[1].id);
        assert_ne!(analyses[0].id, analyses[1].id);
        assert_ne!(analyses[0].source_hash, analyses[1].source_hash);
    }

    #[test]
    fn exact_unicode_spans_slice_the_original_bytes() {
        let source = "  Socrate è un uomo.\n Tutti gli uomini sono mortali. ";
        let analysis = inspect(source, SourceLanguage::It).unwrap();
        let pieces: Vec<&str> = analysis
            .statements
            .iter()
            .map(|statement| &source[statement.span.start..statement.span.end])
            .collect();
        assert_eq!(
            pieces,
            ["Socrate è un uomo", "Tutti gli uomini sono mortali"]
        );
        assert_eq!(analysis.statements[0].span, Span { start: 2, end: 20 });
        assert_eq!(analysis.statements[1].span, Span { start: 23, end: 52 });
        assert!(analysis.complete);
        analysis.validate().unwrap();
    }

    #[test]
    fn unknown_syntax_yields_bounded_diagnostics_not_guesses() {
        let source = "Socrates is wise. Hello there. Some humans are mortal.";
        let analysis = inspect(source, SourceLanguage::En).unwrap();
        assert!(!analysis.complete);
        assert!(analysis.statements.is_empty());
        assert_eq!(analysis.diagnostics.len(), 3);
        assert_eq!(analysis.diagnostics[0].code, "unknown_predicate");
        assert_eq!(analysis.diagnostics[0].span, Span { start: 0, end: 16 });
        assert_eq!(analysis.diagnostics[1].code, "unsupported_statement");
        assert_eq!(analysis.diagnostics[1].span, Span { start: 18, end: 29 });
        assert_eq!(analysis.diagnostics[2].code, "unsupported_statement");
        assert_eq!(analysis.diagnostics[2].span, Span { start: 31, end: 53 });
        analysis.validate().unwrap();
    }

    #[test]
    fn alpha_equivalent_bindings_share_formula_ids_not_source_ids() {
        let first = inspect("forall x: Human(x) -> Mortal(x)", SourceLanguage::Formal).unwrap();
        let second = inspect(
            "forall person: Human(person) -> Mortal(person)",
            SourceLanguage::Formal,
        )
        .unwrap();
        let english = inspect("All humans are mortal.", SourceLanguage::En).unwrap();
        assert_eq!(first.statements[0].id, second.statements[0].id);
        assert_eq!(first.statements[0].id, english.statements[0].id);
        assert_ne!(first.id, second.id);
        assert_ne!(first.id, english.id);
    }

    #[test]
    fn aliases_negation_and_binder_periods_parse_to_the_same_meaning() {
        let canonical = inspect(
            "Human(socrates); forall x: Human(x) -> Mortal(x)",
            SourceLanguage::Formal,
        )
        .unwrap();
        let aliases = inspect("H(s); forall x(H(x) -> M(x))", SourceLanguage::Formal).unwrap();
        assert!(aliases.complete);
        assert_eq!(aliases.meaning(), canonical.meaning());

        let binder_period =
            inspect("forall x. Human(x) -> Mortal(x)", SourceLanguage::Formal).unwrap();
        let rule = inspect("forall x: Human(x) -> Mortal(x)", SourceLanguage::Formal).unwrap();
        assert!(binder_period.complete);
        assert_eq!(binder_period.meaning(), rule.meaning());

        let negated = inspect(
            "not Mortal(socrates); !M(s); forall x: Human(x) -> not Mortal(x)",
            SourceLanguage::Formal,
        )
        .unwrap();
        assert!(negated.complete);
        assert_eq!(negated.statements[0].formula, negated.statements[1].formula);

        let english = inspect("Socrates is not mortal.", SourceLanguage::En).unwrap();
        let italian = inspect("Socrate non è mortale.", SourceLanguage::It).unwrap();
        let formal = inspect("not Mortal(socrates)", SourceLanguage::Formal).unwrap();
        assert_eq!(english.meaning(), italian.meaning());
        assert_eq!(english.meaning(), formal.meaning());

        let unbound = inspect("forall x: Human(x) -> Mortal(y)", SourceLanguage::Formal).unwrap();
        assert!(!unbound.complete);
        assert_eq!(unbound.diagnostics[0].code, "unsupported_statement");
    }

    #[test]
    fn linearization_round_trips_through_every_frontend() {
        for source in [
            "Human(socrates); forall x: Human(x) -> Mortal(x)",
            "not Mortal(socrates); forall x: Human(x) -> not Mortal(x)",
        ] {
            let analysis = inspect(source, SourceLanguage::Formal).unwrap();
            assert!(analysis.complete);
            for language in [
                SourceLanguage::En,
                SourceLanguage::It,
                SourceLanguage::Formal,
            ] {
                let text = analysis
                    .meaning()
                    .iter()
                    .map(|formula| linearize(formula, language).unwrap())
                    .collect::<Vec<_>>()
                    .join("; ");
                let reparsed = inspect(&text, language).unwrap();
                assert!(reparsed.complete, "{text}");
                assert_eq!(reparsed.meaning(), analysis.meaning(), "{text}");
                reparsed.validate().unwrap();
            }
        }
    }

    #[test]
    fn linearization_rejects_unknown_natural_language_concepts() {
        let formula = Formula::Atom {
            atom: Atom {
                predicate: "Wise".into(),
                term: Term::Entity("socrates".into()),
                negated: false,
            },
        };
        assert!(linearize(&formula, SourceLanguage::En).is_err());
        assert!(linearize(&formula, SourceLanguage::It).is_err());
        assert_eq!(
            linearize(&formula, SourceLanguage::Formal).unwrap(),
            "Wise(socrates)"
        );
        let invalid = Formula::Atom {
            atom: Atom {
                predicate: "Human".into(),
                term: Term::Variable("x".into()),
                negated: false,
            },
        };
        assert!(linearize(&invalid, SourceLanguage::Formal).is_err());
    }

    #[test]
    fn budgets_and_empty_input_are_enforced_before_growth() {
        assert!(inspect("", SourceLanguage::En).is_err());
        assert!(inspect("   ", SourceLanguage::En).is_err());
        assert!(inspect(&"a".repeat(MAX_SOURCE_BYTES + 1), SourceLanguage::En).is_err());
        assert!(inspect(
            &"Human(socrates);".repeat(MAX_STATEMENTS + 1),
            SourceLanguage::Formal
        )
        .is_err());
        let at_limit = inspect(
            &"Human(socrates);".repeat(MAX_STATEMENTS),
            SourceLanguage::Formal,
        )
        .unwrap();
        assert!(at_limit.complete);
        assert_eq!(at_limit.statements.len(), MAX_STATEMENTS);
    }
}
