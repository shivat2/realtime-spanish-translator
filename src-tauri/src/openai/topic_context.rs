//! Parses the user's labeled Additional Context and selects only the topic
//! sections that fit the current Spanish question.  The scorer deliberately
//! uses concept groups and Spanish synonyms instead of matching one exact
//! question form.

use serde::Serialize;

pub const TOPIC_LABELS: [&str; 16] = [
    "CITY_PROBLEMS",
    "CITY_VS_TOWN",
    "FUTURE_HOME",
    "DIRECTIONS_HOME",
    "ERRANDS_PAST_AND_FUTURE",
    "SEMESTER_PRESSURES",
    "HEALTHY_LIFESTYLE",
    "ADVICE_SMOKING_WEIGHT_LOSS",
    "VEGETARIAN",
    "STAYING_IN_SHAPE",
    "REMOTE_VS_OFFICE_WORK",
    "SHOWS_AND_ENTERTAINMENT",
    "UNIVERSITY_RECTOR",
    "NATURAL_DISASTER",
    "LAST_YEAR_REGRET",
    "CLASS_REGRET",
];

const MAX_SECTION_CHARS: usize = 600;
const MAX_FALLBACK_CHARS: usize = 360;
const MIN_CONFIDENT_SCORE: u16 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicSection {
    pub label: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedAdditionalContext {
    pub sections: Vec<TopicSection>,
    pub fallback_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicSelection {
    pub total_section_count: usize,
    pub selected_labels: Vec<String>,
    pub selected_text: String,
    pub selected_context_chars: usize,
    pub match_confidence: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TopicContextPreview {
    pub parsed_section_labels: Vec<String>,
    pub selected_section_labels: Vec<String>,
    pub selected_context: String,
    pub selected_context_chars: usize,
    pub match_confidence: String,
}

pub fn parse_additional_context(raw: &str) -> ParsedAdditionalContext {
    let mut parsed = ParsedAdditionalContext::default();
    let mut current_label: Option<String> = None;
    let mut current_lines = Vec::new();
    let mut fallback_lines = Vec::new();

    let flush = |label: &mut Option<String>,
                 lines: &mut Vec<&str>,
                 parsed: &mut ParsedAdditionalContext| {
        let text = lines.join("\n").trim().to_owned();
        if let Some(label) = label.take() {
            if text.is_empty() {
                return;
            }
            if let Some(existing) = parsed.sections.iter_mut().find(|item| item.label == label) {
                existing.text = format!("{}\n{}", existing.text, text);
            } else {
                parsed.sections.push(TopicSection { label, text });
            }
        }
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        let candidate = trimmed
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'));
        if let Some(label) = candidate.filter(|label| TOPIC_LABELS.contains(label)) {
            flush(&mut current_label, &mut current_lines, &mut parsed);
            current_lines.clear();
            current_label = Some(label.to_owned());
        } else if current_label.is_some() {
            current_lines.push(line);
        } else {
            fallback_lines.push(line);
        }
    }
    flush(&mut current_label, &mut current_lines, &mut parsed);
    parsed.fallback_text = fallback_lines.join("\n").trim().to_owned();
    parsed
}

pub fn select_topic_context(question: &str, raw: &str) -> TopicSelection {
    let parsed = parse_additional_context(raw);
    let normalized = normalize(question);
    let mut scored: Vec<_> = parsed
        .sections
        .iter()
        .map(|section| (section, score(&normalized, &section.label)))
        .filter(|(_, score)| *score >= MIN_CONFIDENT_SCORE)
        .collect();
    scored.sort_by(|(left_section, left_score), (right_section, right_score)| {
        right_score
            .cmp(left_score)
            .then_with(|| left_section.label.cmp(&right_section.label))
    });

    let top_score = scored.first().map(|(_, score)| *score).unwrap_or_default();
    let next_score = scored.get(1).map(|(_, score)| *score).unwrap_or_default();
    // A second section must be meaningfully close to the best score. This
    // avoids sending a generic overlap just because both topics share one
    // tense phrase, such as "te habria gustado".
    let selected: Vec<_> = scored
        .into_iter()
        .filter(|(_, score)| score.saturating_mul(3) >= top_score.saturating_mul(2))
        .take(2)
        .collect();
    let confidence = confidence(top_score, next_score);
    let selected_labels = selected
        .iter()
        .map(|(section, _)| section.label.clone())
        .collect::<Vec<_>>();
    let selected_text = if selected.is_empty() {
        if parsed.fallback_text.is_empty() {
            String::new()
        } else {
            truncate(&parsed.fallback_text, MAX_FALLBACK_CHARS)
        }
    } else {
        selected
            .iter()
            .map(|(section, _)| {
                format!(
                    "[{}]\n{}",
                    section.label,
                    truncate(&section.text, MAX_SECTION_CHARS)
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let selected_context_chars = selected_text.chars().count();

    TopicSelection {
        total_section_count: parsed.sections.len(),
        selected_labels,
        selected_text,
        selected_context_chars,
        match_confidence: confidence,
    }
}

pub fn preview_topic_context(question: &str, raw: &str) -> TopicContextPreview {
    let parsed = parse_additional_context(raw);
    let selection = select_topic_context(question, raw);
    TopicContextPreview {
        parsed_section_labels: parsed
            .sections
            .into_iter()
            .map(|section| section.label)
            .collect(),
        selected_section_labels: selection.selected_labels,
        selected_context: selection.selected_text,
        selected_context_chars: selection.selected_context_chars,
        match_confidence: selection.match_confidence.to_owned(),
    }
}

fn confidence(top_score: u16, next_score: u16) -> &'static str {
    if top_score == 0 {
        "none"
    } else if top_score >= 9 || (top_score >= 6 && top_score >= next_score.saturating_add(2)) {
        "high"
    } else {
        "medium"
    }
}

fn score(question: &str, label: &str) -> u16 {
    let (phrases, words): (&[&str], &[&str]) = match label {
        "CITY_PROBLEMS" => (
            &[
                "problemas en tu ciudad",
                "dificultades hay donde vives",
                "donde vives",
                "problemas de la ciudad",
            ],
            &[
                "problemas",
                "ciudad",
                "dificultades",
                "desafios",
                "retos",
                "trafico",
                "vivienda",
                "alquiler",
                "contaminacion",
                "inseguridad",
            ],
        ),
        "CITY_VS_TOWN" => (
            &[
                "pueblo o ciudad",
                "ciudad o pueblo",
                "vivir en un pueblo",
                "vivir en una ciudad",
            ],
            &[
                "pueblo",
                "ciudad",
                "prefieres",
                "preferir",
                "campo",
                "urbana",
                "comparar",
            ],
        ),
        "FUTURE_HOME" => (
            &[
                "casa que te gustaria",
                "hogar que te gustaria",
                "casa ideal",
                "donde te gustaria vivir",
            ],
            &[
                "casa",
                "hogar",
                "apartamento",
                "vivienda",
                "ideal",
                "futuro",
                "gustaria",
            ],
        ),
        "DIRECTIONS_HOME" => (
            &[
                "desde el campus",
                "desde campus",
                "al edificio",
                "hasta tu casa",
                "como llegas a casa",
            ],
            &[
                "direcciones",
                "direccion",
                "campus",
                "edificio",
                "camino",
                "ruta",
                "doblas",
                "giras",
                "llegas",
            ],
        ),
        "ERRANDS_PAST_AND_FUTURE" => (
            &[
                "sabado pasado",
                "fin de semana pasado",
                "que hiciste",
                "vas a hacer este sabado",
            ],
            &[
                "sabado",
                "domingo",
                "mandados",
                "compras",
                "supermercado",
                "banco",
                "correos",
                "hiciste",
                "fuiste",
            ],
        ),
        "SEMESTER_PRESSURES" => (
            &[
                "este semestre",
                "mucho estres",
                "presion este semestre",
                "dificil este semestre",
            ],
            &[
                "semestre", "estres", "presion", "tareas", "examenes", "clases", "ocupado",
                "agobiado",
            ],
        ),
        "HEALTHY_LIFESTYLE" => (
            &[
                "vida sana",
                "vida saludable",
                "llevar una vida",
                "habitos saludables",
            ],
            &[
                "saludable",
                "sana",
                "salud",
                "dormir",
                "alimentacion",
                "comer",
                "habitos",
                "bienestar",
            ],
        ),
        "ADVICE_SMOKING_WEIGHT_LOSS" => (
            &[
                "persona que fuma",
                "dejar de fumar",
                "dejar el tabaco",
                "perder peso",
                "bajar de peso",
            ],
            &[
                "fuma",
                "fumar",
                "cigarrillo",
                "tabaco",
                "peso",
                "adelgazar",
                "consejo",
                "recomendarias",
            ],
        ),
        "VEGETARIAN" => (
            &[
                "comes carne",
                "comer carne",
                "eres vegetariano",
                "eres vegetariana",
                "eres vegano",
                "eres vegana",
            ],
            &[
                "carne",
                "vegetariano",
                "vegetariana",
                "vegano",
                "vegana",
                "proteina",
                "animal",
            ],
        ),
        "STAYING_IN_SHAPE" => (
            &[
                "mantienes en forma",
                "mantenerse en forma",
                "te mantienes",
                "estar en forma",
                "estar activo",
            ],
            &[
                "forma",
                "ejercicio",
                "entrenas",
                "entrenar",
                "deporte",
                "gimnasio",
                "activo",
            ],
        ),
        "REMOTE_VS_OFFICE_WORK" => (
            &[
                "trabajar desde casa",
                "trabajo remoto",
                "teletrabajo",
                "en una oficina",
            ],
            &[
                "remoto",
                "oficina",
                "casa",
                "teletrabajo",
                "presencial",
                "trabajar",
                "prefieres",
            ],
        ),
        "SHOWS_AND_ENTERTAINMENT" => (
            &[
                "que espectaculos te gustan",
                "que shows te gustan",
                "que tipo de espectaculos",
            ],
            &[
                "espectaculos",
                "espectaculo",
                "show",
                "concierto",
                "teatro",
                "obra",
                "serie",
                "pelicula",
                "cine",
            ],
        ),
        "UNIVERSITY_RECTOR" => (
            &[
                "si fueras rector",
                "si fuera rector",
                "rector de la universidad",
                "que cambiarias en la universidad",
                "como rector",
            ],
            &[
                "rector",
                "universidad",
                "cambiarias",
                "matricula",
                "estudiantes",
                "campus",
            ],
        ),
        "NATURAL_DISASTER" => (
            &[
                "durante un terremoto",
                "desastre natural",
                "si hubiera un terremoto",
                "en caso de terremoto",
                "ante una inundacion",
            ],
            &[
                "terremoto",
                "huracan",
                "incendio",
                "inundacion",
                "tornado",
                "evacuacion",
                "desastre",
            ],
        ),
        "LAST_YEAR_REGRET" => (
            &["ano pasado", "el ano pasado", "te habria gustado hacer"],
            &["habria", "gustado", "pasado", "ano", "hubieras", "pudiste"],
        ),
        "CLASS_REGRET" => (
            &[
                "en esta clase",
                "en el curso",
                "esta clase",
                "te habria gustado hacer",
            ],
            &[
                "clase", "curso", "habria", "gustado", "profesor", "semestre",
            ],
        ),
        _ => return 0,
    };
    let phrase_score = phrases
        .iter()
        .filter(|phrase| question.contains(**phrase))
        .count() as u16
        * 5;
    let word_score = words.iter().filter(|word| has_word(question, word)).count() as u16 * 2;
    phrase_score + word_score
}

fn normalize(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .map(|character| match character {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            character if character.is_alphanumeric() => character,
            _ => ' ',
        })
        .collect()
}

fn has_word(text: &str, word: &str) -> bool {
    text.split_whitespace()
        .any(|token| token == word || (word.len() >= 5 && token.starts_with(word)))
}

fn truncate(value: &str, limit: usize) -> String {
    let mut characters = value.chars();
    let text: String = characters.by_ref().take(limit).collect();
    if characters.next().is_some() {
        format!("{text}...")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTEXT: &str = "[CITY_PROBLEMS]\nCity facts\n[CITY_VS_TOWN]\nTown facts\n[FUTURE_HOME]\nHome facts\n[DIRECTIONS_HOME]\nDirections facts\n[ERRANDS_PAST_AND_FUTURE]\nErrands facts\n[SEMESTER_PRESSURES]\nSemester facts\n[HEALTHY_LIFESTYLE]\nHealthy facts\n[ADVICE_SMOKING_WEIGHT_LOSS]\nAdvice facts\n[VEGETARIAN]\nVegetarian facts\n[STAYING_IN_SHAPE]\nFitness facts\n[REMOTE_VS_OFFICE_WORK]\nWork facts\n[SHOWS_AND_ENTERTAINMENT]\nShow facts\n[UNIVERSITY_RECTOR]\nRector facts\n[NATURAL_DISASTER]\nDisaster facts\n[LAST_YEAR_REGRET]\nLast year facts\n[CLASS_REGRET]\nClass facts";

    #[test]
    fn parses_labeled_sections_and_keeps_unlabeled_fallback() {
        let parsed = parse_additional_context(
            "General note\n[CITY_PROBLEMS]\nTraffic\n[CITY_VS_TOWN]\nQuiet parks",
        );
        assert_eq!(parsed.sections.len(), 2);
        assert_eq!(parsed.sections[0].label, "CITY_PROBLEMS");
        assert_eq!(parsed.fallback_text, "General note");
    }

    #[test]
    fn maps_all_required_topics() {
        let cases = [
            ("Que problemas ves en tu ciudad", "CITY_PROBLEMS"),
            (
                "Prefieres vivir en un pueblo o en una ciudad",
                "CITY_VS_TOWN",
            ),
            ("Como es la casa que te gustaria tener", "FUTURE_HOME"),
            ("Como llegas desde el campus a tu casa", "DIRECTIONS_HOME"),
            ("Que hiciste el sabado pasado", "ERRANDS_PAST_AND_FUTURE"),
            (
                "Has tenido mucho estres este semestre",
                "SEMESTER_PRESSURES",
            ),
            ("Como se puede llevar una vida sana", "HEALTHY_LIFESTYLE"),
            (
                "Que consejo le darias a una persona que fuma",
                "ADVICE_SMOKING_WEIGHT_LOSS",
            ),
            ("Comes carne", "VEGETARIAN"),
            ("Como te mantienes en forma", "STAYING_IN_SHAPE"),
            ("Prefieres trabajar desde casa", "REMOTE_VS_OFFICE_WORK"),
            ("Que espectaculos te gustan", "SHOWS_AND_ENTERTAINMENT"),
            ("Si fueras rector que cambiarias", "UNIVERSITY_RECTOR"),
            ("Que harias durante un terremoto", "NATURAL_DISASTER"),
            (
                "Que te habria gustado hacer el ano pasado",
                "LAST_YEAR_REGRET",
            ),
            ("Que te habria gustado hacer en esta clase", "CLASS_REGRET"),
        ];
        for (question, expected) in cases {
            let selection = select_topic_context(question, CONTEXT);
            assert_eq!(
                selection.selected_labels.first().map(String::as_str),
                Some(expected),
                "{question}"
            );
        }
    }

    #[test]
    fn maps_paraphrases_semantically() {
        for (question, expected) in [
            ("Que dificultades hay donde vives", "CITY_PROBLEMS"),
            (
                "Me conviene mas una vida urbana o en el campo",
                "CITY_VS_TOWN",
            ),
            ("Describe tu hogar ideal para el futuro", "FUTURE_HOME"),
            ("Dame la ruta al edificio desde campus", "DIRECTIONS_HOME"),
            ("Que mandados hiciste el domingo", "ERRANDS_PAST_AND_FUTURE"),
            (
                "Como manejas la presion de tus examenes",
                "SEMESTER_PRESSURES",
            ),
            ("Que habitos saludables recomiendas", "HEALTHY_LIFESTYLE"),
            (
                "Como ayudarias a alguien a dejar el tabaco",
                "ADVICE_SMOKING_WEIGHT_LOSS",
            ),
            ("Eres vegana", "VEGETARIAN"),
            ("Que haces para estar activo", "STAYING_IN_SHAPE"),
            (
                "Te gusta mas el teletrabajo o la oficina",
                "REMOTE_VS_OFFICE_WORK",
            ),
            (
                "Te gusta ir al teatro o a conciertos",
                "SHOWS_AND_ENTERTAINMENT",
            ),
            ("Que reformas harias como rector", "UNIVERSITY_RECTOR"),
            ("Como reaccionarias ante una inundacion", "NATURAL_DISASTER"),
            ("Que no pudiste hacer el ano pasado", "LAST_YEAR_REGRET"),
            (
                "Que actividad te habria gustado en el curso",
                "CLASS_REGRET",
            ),
        ] {
            let selection = select_topic_context(question, CONTEXT);
            assert_eq!(
                selection.selected_labels.first().map(String::as_str),
                Some(expected),
                "{question}"
            );
        }
    }

    #[test]
    fn selects_no_more_than_two_sections_and_uses_small_fallback_only_when_needed() {
        let selection = select_topic_context("Prefieres una ciudad o trabajar desde casa", CONTEXT);
        assert!(selection.selected_labels.len() <= 2);
        let last_year = select_topic_context("Que te habria gustado hacer el ano pasado", CONTEXT);
        assert_eq!(last_year.selected_labels, vec!["LAST_YEAR_REGRET"]);
        let fallback = select_topic_context(
            "Una pregunta sin tema",
            "Private general note that is deliberately longer than a tiny fallback.",
        );
        assert!(fallback.selected_labels.is_empty());
        assert!(fallback.selected_context_chars <= MAX_FALLBACK_CHARS);
    }
}
