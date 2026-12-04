//! Locate complete, verbatim measurement sentences within authorized evidence.
use serde::Serialize;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Metric {
    Latency,
    Throughput,
    Both,
    LeaderFailover,
    TaskRecovery,
}

impl Metric {
    pub(crate) fn requested(question: &str) -> Option<Self> {
        let lower = question.to_lowercase();
        if [
            "how quickly",
            "how fast",
            "how long",
            "time",
            "seconds",
            "latency",
        ]
        .iter()
        .any(|cue| lower.contains(cue))
        {
            if lower.contains("leader")
                && ["failover", "failure", "recover"]
                    .iter()
                    .any(|cue| lower.contains(cue))
            {
                return Some(Self::LeaderFailover);
            }
            if lower.contains("task recovery") {
                return Some(Self::TaskRecovery);
            }
        }
        let words = lower.split(|ch: char| !ch.is_alphanumeric());
        let latency = words
            .clone()
            .any(|word| matches!(word, "latency" | "p95" | "p99" | "p50"));
        let throughput = words.clone().any(|word| word == "throughput")
            || ["how fast", "per second", "per minute"]
                .iter()
                .any(|cue| lower.contains(cue));
        match (latency, throughput) {
            (true, true) => Some(Self::Both),
            (true, false) => Some(Self::Latency),
            (false, true) => Some(Self::Throughput),
            _ => None,
        }
    }

    pub(super) fn sentence(self, text: &str) -> Option<&str> {
        text.split("\n\n")
            .filter_map(|paragraph| {
                let paragraph = paragraph.trim();
                if paragraph.starts_with('#') {
                    // Ingestion keeps the Markdown heading in the chunk body.
                    paragraph.split_once('\n').map(|(_, body)| body.trim())
                } else {
                    Some(paragraph)
                }
            })
            .flat_map(sentences)
            .find(|sentence| self.matches(sentence))
    }

    fn reported_paragraph(self, text: &str) -> Option<&str> {
        text.split("\n\n").map(str::trim).find(|paragraph| {
            let lower = paragraph.to_lowercase();
            let label = lower.trim_start_matches('*');
            (label.starts_with("reported_result:") || label.starts_with("reported result:"))
                && self.sentence(paragraph).is_some()
        })
    }

    pub(super) fn excerpt(self, text: &str) -> Option<&str> {
        self.reported_paragraph(text)
            .or_else(|| self.sentence(text))
    }

    pub(super) fn strength(self, text: &str) -> u8 {
        if let Some(paragraph) = self.reported_paragraph(text) {
            return if paragraph.to_lowercase().contains("unknown") {
                3
            } else {
                2
            };
        }
        u8::from(self.sentence(text).is_some())
    }

    fn matches(self, sentence: &str) -> bool {
        // Require an actual value rather than mistaking the digits in p95 for a value.
        if !sentence
            .split(|ch: char| !ch.is_alphanumeric())
            .any(|word| word.starts_with(|ch: char| ch.is_ascii_digit()))
        {
            return false;
        }
        let lower = sentence.to_lowercase();
        if lower.contains("illustrative_example") || lower.contains("not a measured") {
            return false;
        }
        let mut previous_was_number = false;
        let has_unit = lower
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .any(|word| {
                let unit = word.trim_start_matches(|ch: char| ch.is_ascii_digit());
                let next_to_number = unit.len() < word.len() || previous_was_number;
                previous_was_number = unit.is_empty();
                next_to_number
                    && matches!(
                        unit,
                        "ms" | "ns"
                            | "µs"
                            | "μs"
                            | "us"
                            | "s"
                            | "sec"
                            | "second"
                            | "seconds"
                            | "millisecond"
                            | "milliseconds"
                            | "microsecond"
                            | "microseconds"
                            | "nanosecond"
                            | "nanoseconds"
                            | "minute"
                            | "minutes"
                    )
            });
        let latency = (lower.contains("latency")
            || ["p50", "p95", "p99"]
                .iter()
                .any(|unit| lower.contains(unit)))
            && has_unit;
        let single_line = lower.split_whitespace().collect::<Vec<_>>().join(" ");
        let throughput = [
            "per second",
            "per minute",
            "/s",
            "/sec",
            "ops/s",
            "tps",
            "rps",
        ]
        .iter()
        .any(|unit| single_line.contains(unit));
        match self {
            Self::Latency => latency,
            Self::Throughput => throughput,
            Self::Both => latency && throughput,
            Self::LeaderFailover => lower.contains("leader failover") && has_unit,
            Self::TaskRecovery => lower.contains("task recovery") && has_unit,
        }
    }
}

fn sentences(line: &str) -> impl Iterator<Item = &str> {
    let bytes = line.as_bytes();
    let mut start = 0;
    line.char_indices().filter_map(move |(index, ch)| {
        // A period inside 7.3 or an identifier is part of the same sentence.
        if matches!(ch, '.' | '?' | '!')
            && bytes
                .get(index + 1)
                .is_none_or(|next| next.is_ascii_whitespace())
        {
            Some(line[std::mem::replace(&mut start, index + 1)..=index].trim())
        } else if index + ch.len_utf8() == line.len() {
            Some(line[start..].trim())
        } else {
            None
        }
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MeasurementHint<'a> {
    pub(crate) metric: Metric,
    pub(crate) source_id: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_sentence_preserves_adjacent_metrics_and_conditions() {
        let sentence =
            "At six workers it completed 3,210 tasks per second at 9.8 ms p95 scheduling latency.";
        let text = format!("# Results\nSee the review. {sentence} The test ended.");
        assert_eq!(Metric::Latency.sentence(&text), Some(sentence));
        assert_eq!(Metric::Throughput.sentence(&text), Some(sentence));
        let wrapped = "At five workers we measured 5,276 jobs per\nsecond and p99 scheduling latency of 13.6\nms.";
        assert_eq!(Metric::Both.sentence(wrapped), Some(wrapped));
        assert_eq!(
            Metric::Latency
                .sentence("Throughput was 52 tasks per second. Latency was not measured."),
            None
        );
        assert_eq!(
            Metric::Latency
                .sentence("Latency was not measured while processing 52 tasks per second."),
            None
        );
    }
}
