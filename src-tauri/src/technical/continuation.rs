/// Strip an exact replay of the displayed prefix, or an exact overlap with its
/// tail. Hold only the ambiguous start of a continuation, then forward it normally.
pub struct Overlap<'a> {
    prior: &'a str,
    pending: String,
    resolved: bool,
}

impl<'a> Overlap<'a> {
    pub fn new(prior: &'a str) -> Self {
        Self {
            prior,
            pending: String::new(),
            resolved: prior.is_empty(),
        }
    }

    pub fn push(&mut self, delta: &str) -> String {
        if self.resolved {
            return delta.to_owned();
        }
        self.pending.push_str(delta);
        self.resolve(false)
    }

    pub fn finish(&mut self) -> String {
        self.resolve(true)
    }

    fn resolve(&mut self, finished: bool) -> String {
        if self.resolved {
            return String::new();
        }
        let incoming = self.pending.trim_start();
        let prior = self.prior.trim_start();
        // First prefer a complete replay. A prefix-only reply is also a replay
        // if it begins with the prior opening and ends before it gets to new text.
        if prior.starts_with(incoming) {
            if finished {
                self.pending.clear();
                self.resolved = true;
            }
            return String::new();
        }
        let mut overlap = if incoming.starts_with(prior) {
            prior.len()
        } else {
            0
        };
        let tail = prior.trim_end();
        let tail_start = tail.len().saturating_sub(4_096);
        let mut ambiguous = false;
        for (start, _) in tail
            .char_indices()
            .filter(|(start, _)| *start >= tail_start)
        {
            if start > 0 && !tail[..start].ends_with(char::is_whitespace) {
                continue;
            }
            let suffix = &tail[start..];
            if suffix.len() < 8 {
                continue;
            }
            if incoming.starts_with(suffix) {
                overlap = overlap.max(suffix.len());
            } else if suffix.starts_with(incoming) {
                ambiguous = true;
            }
        }
        if ambiguous && !finished {
            return String::new();
        }
        self.resolved = true;
        if ambiguous && overlap == 0 && incoming.len() >= 8 {
            String::new()
        } else if overlap > 0 {
            incoming[overlap..].to_owned()
        } else {
            std::mem::take(&mut self.pending)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_a_replayed_answer_and_appends_only_the_new_text() {
        let mut filter = Overlap::new("First answer.\n\nThen return café.");
        assert_eq!(filter.push("First answer.\n\n"), "");
        assert_eq!(filter.push("Then return caf"), "");
        assert_eq!(filter.push("é.\nFinish here."), "\nFinish here.");
        assert_eq!(filter.push(" Another detail."), " Another detail.");
    }

    #[test]
    fn drops_a_repeated_tail_even_if_split_between_chunks() {
        let mut filter = Overlap::new("First answer.\n\nThen return café.");
        assert_eq!(filter.push("Then return "), "");
        assert_eq!(filter.push("café.\nFinish"), "\nFinish");
        assert_eq!(filter.finish(), "");
    }

    #[test]
    fn preserves_whitespace_and_new_content() {
        let mut filter = Overlap::new("First answer.\n");
        assert_eq!(filter.push("\n\nA follow-up"), "\n\nA follow-up");
        let mut filter = Overlap::new("First answer.\n");
        assert_eq!(filter.push("First"), "");
        assert_eq!(filter.finish(), "");
    }
}
