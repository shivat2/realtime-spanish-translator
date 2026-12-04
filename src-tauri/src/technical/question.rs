//! Local question classification shared by the recognizer and the session worker.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Complete,
    Incomplete,
    Continuation,
    Context,
}

pub(crate) fn classify(text: &str) -> Shape {
    let lower = text.trim().to_lowercase();
    let clean =
        lower.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '?' | '.' | ',' | '…'));
    let dependent = [
        "in ",
        "with ",
        "using ",
        "without ",
        "for ",
        "under ",
        "on ",
        "between ",
        "and ",
        "or ",
        "also ",
        "including ",
        "specifically ",
        "particularly ",
    ]
    .iter()
    .any(|prefix| clean.starts_with(prefix));
    if dependent {
        return Shape::Continuation;
    }
    let candidate = lower.ends_with('?') || explicit_head(&lower);
    if !candidate {
        return Shape::Context;
    }
    if incomplete(&lower) {
        Shape::Incomplete
    } else {
        Shape::Complete
    }
}

pub(crate) fn explicit_head(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    matches!(lower.as_str(), "why?" | "how?" | "when?" | "where?")
        || [
            "what ",
            "why ",
            "how ",
            "when ",
            "where ",
            "which ",
            "who ",
            "can you ",
            "could you ",
            "would you ",
            "walk me through ",
            "tell me about ",
            "describe ",
            "explain ",
            "compare ",
            "design ",
            "implement ",
            "derive ",
            "debug ",
            "write ",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// Require lexical evidence that the new speech fills a slot left open by the
/// pending question. The retained question head alone is insufficient evidence.
pub(crate) fn fits_pending(prefix: &str, tail: &str, combined: &str) -> bool {
    if independent_head(tail) || !explicit_head(combined) {
        return false;
    }
    let tail = tail.to_lowercase();
    let prefix = prefix.to_lowercase();
    let mut words = tail.split_whitespace();
    let first = words
        .next()
        .unwrap_or_default()
        .trim_end_matches(['.', ',', '?', '!']);
    if matches!(
        first,
        "" | "i"
            | "we"
            | "you"
            | "they"
            | "it"
            | "this"
            | "my"
            | "our"
            | "your"
            | "thanks"
            | "yes"
            | "no"
            | "okay"
            | "anyway"
            | "actually"
            | "let's"
    ) {
        return false;
    }
    if prefix.ends_with("distributed data") {
        return first == "parallelism"
            || first == "parallel"
                && words.next().is_none_or(|word| {
                    matches!(
                        word.trim_end_matches(['.', ',', '?', '!', '…']),
                        "training" | "processing" | "execution"
                    )
                });
    }
    if prefix.ends_with("least recently") {
        return matches!(first, "used" | "accessed");
    }
    let last = prefix.split_whitespace().next_back().unwrap_or_default();
    // An unfinished object or complement takes a noun phrase even when the
    // transcriber ends that phrase with a question mark.
    if matches!(
        last,
        "a" | "an"
            | "the"
            | "its"
            | "their"
            | "our"
            | "your"
            | "is"
            | "are"
            | "was"
            | "were"
            | "implement"
            | "support"
            | "handle"
            | "configure"
            | "design"
            | "explain"
            | "use"
            | "about"
    ) {
        return !auxiliary(first)
            && !predicate(first)
            && !words
                .clone()
                .take_while(|word| !matches!(*word, "that" | "which" | "who" | "why"))
                .any(|word| auxiliary(word.trim_end_matches(['.', ',', '?', '!'])))
            && !(matches!(last, "a" | "an" | "the" | "its" | "their" | "our" | "your")
                && matches!(first, "a" | "an" | "the"))
            && classify(&tail) != Shape::Continuation;
    }
    if ["explain how ", "how does ", "how do "]
        .iter()
        .any(|head| prefix.starts_with(head))
        && !matches!(
            last,
            "a" | "an" | "the" | "when" | "if" | "and" | "or" | "with" | "in"
        )
    {
        return predicate(first)
            || matches!(
                first,
                "is" | "are" | "has" | "have" | "uses" | "can" | "should"
            )
            || last == "parallel" && first == "training";
    }
    matches!(
        last,
        "and"
            | "or"
            | "versus"
            | "between"
            | "when"
            | "if"
            | "because"
            | "that"
            | "of"
            | "to"
            | "with"
            | "in"
            | "for"
            | "by"
            | "from"
            | "as"
    )
}

fn auxiliary(word: &str) -> bool {
    matches!(
        word,
        "is" | "are"
            | "was"
            | "were"
            | "will"
            | "would"
            | "should"
            | "could"
            | "can"
            | "do"
            | "does"
            | "did"
            | "has"
            | "have"
            | "had"
    )
}

/// For pending-question replacement, punctuation alone is ambiguous. An
/// interrogative or command head, or a polar question with a subject, is enough.
pub(crate) fn independent_head(text: &str) -> bool {
    if explicit_head(text) {
        return true;
    }
    let lower = text.trim().to_lowercase();
    let mut words = lower.split_whitespace();
    lower.ends_with('?')
        && words.next().is_some_and(auxiliary)
        && words
            .next()
            .is_some_and(|word| !predicate(word.trim_end_matches(['.', '?', '!'])))
        && words.next().is_some()
}

fn predicate(word: &str) -> bool {
    matches!(
        word,
        "work"
            | "works"
            | "learn"
            | "learns"
            | "scale"
            | "scales"
            | "run"
            | "runs"
            | "train"
            | "trains"
            | "converge"
            | "converges"
            | "flow"
            | "flows"
            | "changes"
            | "compute"
            | "computes"
            | "execute"
            | "executes"
            | "evict"
            | "evicts"
            | "synchronize"
            | "synchronizes"
            | "reduces"
            | "communicate"
            | "communicates"
            | "overlap"
            | "overlaps"
    )
}

pub(crate) fn incomplete(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    let clean =
        lower.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '?' | '.' | ',' | '…'));
    if lower.ends_with("...") || lower.ends_with('…') {
        return true;
    }
    let words: Vec<_> = clean.split_whitespace().collect();
    let Some(last) = words.last().copied() else {
        return true;
    };
    if matches!(
        last,
        "a" | "an"
            | "the"
            | "its"
            | "their"
            | "and"
            | "or"
            | "versus"
            | "between"
            | "when"
            | "if"
            | "because"
            | "that"
    ) || (!lower.ends_with('?')
        && matches!(
            last,
            "of" | "to" | "with" | "in" | "for" | "by" | "from" | "as"
        ))
        || [
            "distributed data",
            "least recently",
            "difference between",
            "what is",
            "what are",
            "how does",
            "can you",
            "could you",
            "tell me about",
            "explain",
            "implement",
            "support",
            "configure",
        ]
        .iter()
        .any(|suffix| {
            clean == *suffix
                || clean
                    .strip_suffix(suffix)
                    .is_some_and(|prefix| prefix.ends_with(' '))
        })
    {
        return true;
    }
    // An auxiliary and a short subject can look like a complete punctuated
    // question even though the predicate has yet to arrive.
    if let Some(rest) = clean
        .strip_prefix("how does ")
        .or_else(|| clean.strip_prefix("how do "))
        .or_else(|| clean.strip_prefix("explain how "))
    {
        let subject: Vec<_> = rest.split_whitespace().collect();
        let predicate = subject.iter().any(|word| predicate(word));
        let unfinished_how_clause = clean.starts_with("explain how ")
            && (!lower.ends_with(['?', '.'])
                || matches!(last, "data" | "parallel" | "training" | "gradient"));
        return !predicate
            && (unfinished_how_clause
                || subject.len() <= 2
                || !lower.ends_with('?') && subject.len() <= 3);
    }
    false
}

/// With a segment-final but no endpoint, require stronger evidence than the
/// session worker needs once an explicit speech boundary has arrived.
pub(crate) fn safe_early_boundary(text: &str) -> bool {
    if classify(text) != Shape::Complete {
        return false;
    }
    let lower = text.trim().to_lowercase();
    lower.ends_with('?')
        || lower.ends_with('.')
        || ["explain ", "describe "]
            .iter()
            .any(|prefix| lower.starts_with(prefix))
            && lower.split_whitespace().count() <= 3
        || lower.starts_with("what about ") && lower.ends_with(" complexity")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_questions_and_unfinished_phrases_are_distinguished() {
        for text in [
            "What is a neural network?",
            "Explain backpropagation.",
            "Implement an LRU cache in Python.",
            "What about its space complexity?",
            "How does this work?",
            "Explain backpropagation",
        ] {
            assert_eq!(classify(text), Shape::Complete, "{text}");
            assert!(safe_early_boundary(text), "{text}");
        }
        for text in [
            "Explain how distributed data",
            "How would you implement an",
            "What happens when the",
            "Can you explain the difference between",
            "How does the gradient",
            "Explain backpropagation and",
        ] {
            assert_eq!(classify(text), Shape::Incomplete, "{text}");
            assert!(!safe_early_boundary(text), "{text}");
        }
        assert_eq!(
            classify("in Python with constant time operations?"),
            Shape::Continuation
        );
    }
}
