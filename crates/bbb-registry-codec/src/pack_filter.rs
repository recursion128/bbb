//! Identifier patterns used in pack metadata and atlas sources.
//!
//! Vanilla 26.1 anchors: `ResourceFilterSection.java:9-27`, `IdentifierPattern.java:10-43`.

mod depth;

use java_regex::Regex as JavaRegex;
use regex::RegexBuilder;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct IdentifierPatternSource {
    pub namespace: Option<String>,
    pub path: Option<String>,
}

impl IdentifierPatternSource {
    pub fn compile(&self) -> Result<IdentifierPattern, String> {
        Ok(IdentifierPattern {
            namespace: self.namespace.as_deref().map(compile_pattern).transpose()?,
            path: self.path.as_deref().map(compile_pattern).transpose()?,
        })
    }
}

#[derive(Debug, Clone)]
enum Pattern {
    Literal(String),
    LinearRegex(regex::Regex),
    /// Pure-ASCII pattern compiled with Rust's linear-time Unicode engine. Non-ASCII
    /// input scalars are mapped to U+E000 so `(?i)`, `\w`, `\d`, `\s`, and `\b` match
    /// Java's default ASCII-only semantics while preserving scalar counts for `.` and
    /// negated classes such as `[^/]`.
    LinearAsciiPatternRegex(regex::Regex),
    JavaRegex(JavaRegex),
}

impl Pattern {
    #[cfg(test)]
    fn is_linear(&self) -> bool {
        matches!(
            self,
            Self::LinearRegex(_) | Self::LinearAsciiPatternRegex(_)
        )
    }
}

const MAX_PATTERN_BYTES: usize = 16 * 1024;
const LINEAR_REGEX_SIZE_LIMIT: usize = 256 * 1024;

fn compile_pattern(source: &str) -> Result<Pattern, String> {
    if source.len() > MAX_PATTERN_BYTES {
        return Err(format!(
            "pack filter pattern length {} exceeds {MAX_PATTERN_BYTES} bytes",
            source.len()
        ));
    }
    if source
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'/' | b'-'))
    {
        return Ok(Pattern::Literal(source.to_owned()));
    }
    let summary = depth::validate(source)?;
    if summary.linear_regex_eligible {
        if summary.uses_case_insensitive {
            // Java `Pattern.CASE_INSENSITIVE` (`(?i)`) folds ASCII only unless `(?u)` is set.
            if let Ok(compiled) = RegexBuilder::new(source)
                .size_limit(LINEAR_REGEX_SIZE_LIMIT)
                .dfa_size_limit(LINEAR_REGEX_SIZE_LIMIT)
                .unicode(false)
                .build()
            {
                return Ok(Pattern::LinearRegex(compiled));
            }
            if source.is_ascii() {
                if let Ok(compiled) = RegexBuilder::new(source)
                    .size_limit(LINEAR_REGEX_SIZE_LIMIT)
                    .dfa_size_limit(LINEAR_REGEX_SIZE_LIMIT)
                    .build()
                {
                    return Ok(Pattern::LinearAsciiPatternRegex(compiled));
                }
            }
        } else if let Ok(compiled) = RegexBuilder::new(source)
            .size_limit(LINEAR_REGEX_SIZE_LIMIT)
            .dfa_size_limit(LINEAR_REGEX_SIZE_LIMIT)
            .build()
        {
            return Ok(if source.is_ascii() {
                Pattern::LinearAsciiPatternRegex(compiled)
            } else {
                Pattern::LinearRegex(compiled)
            });
        }
    }
    if let Some(reason) = summary.backtracking_rejection {
        return Err(reason.to_string());
    }
    if summary.variable_quantifiers > depth::MAX_BACKTRACKING_VARIABLE_QUANTIFIERS {
        return Err(format!(
            "pack regex fallback variable quantifier count exceeds {}",
            depth::MAX_BACKTRACKING_VARIABLE_QUANTIFIERS
        ));
    }
    JavaRegex::new(source)
        .map(Pattern::JavaRegex)
        .map_err(|error| error.to_string())
}

#[derive(Debug, Clone)]
pub struct IdentifierPattern {
    namespace: Option<Pattern>,
    path: Option<Pattern>,
}

impl IdentifierPattern {
    pub fn matches(&self, namespace: &str, path: &str) -> bool {
        finds(&self.namespace, namespace) && finds(&self.path, path)
    }
}

fn finds(pattern: &Option<Pattern>, text: &str) -> bool {
    pattern.as_ref().is_none_or(|pattern| match pattern {
        Pattern::Literal(literal) => text.contains(literal),
        Pattern::LinearRegex(regex) => regex.is_match(text),
        Pattern::LinearAsciiPatternRegex(regex) => {
            if text.is_ascii() {
                regex.is_match(text)
            } else {
                let normalized: String = text
                    .chars()
                    .map(|c| if c.is_ascii() { c } else { '\u{E000}' })
                    .collect();
                regex.is_match(&normalized)
            }
        }
        Pattern::JavaRegex(regex) => regex.find_at(text, 0).is_some(),
    })
}

#[derive(Debug, Clone, Default)]
pub struct ResourceFilter {
    block: Vec<IdentifierPattern>,
}

impl ResourceFilter {
    pub fn new(block: Vec<IdentifierPattern>) -> Self {
        Self { block }
    }

    pub fn is_namespace_filtered(&self, namespace: &str) -> bool {
        self.block
            .iter()
            .any(|rule| finds(&rule.namespace, namespace))
    }

    // Each namespace has a resource manager that installs the pack's combined path filter.
    pub fn is_path_blocked(&self, namespace: &str, path: &str) -> bool {
        self.is_namespace_filtered(namespace)
            && self.block.iter().any(|rule| finds(&rule.path, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_filter_accepts_flat_alternatives_and_literal_delimiters() {
        let path = format!(
            r"(?x)\Q{}\E|{}|# {}{}",
            "[".repeat(300),
            vec![r"(?:\(|[a-z&&[^b]]|a&b)"; 251].join("|"),
            "(".repeat(300),
            "\nstone",
        );
        let pattern = IdentifierPatternSource {
            namespace: None,
            path: Some(path),
        }
        .compile()
        .unwrap();
        assert!(pattern.matches("minecraft", "stone"));
    }

    #[test]
    fn pack_filter_rejects_excessive_nesting() {
        let path = format!("{}a{}", "(".repeat(251), ")".repeat(251));
        let error = IdentifierPatternSource {
            namespace: None,
            path: Some(path),
        }
        .compile()
        .unwrap_err();
        assert!(error.contains("nesting"));
    }

    #[test]
    fn pack_filter_rejects_redos_patterns_and_oversized_sources() {
        for (bad_pattern, expected_substr) in [
            ("(?=a)(a+)+$", "nested repetition"),
            ("(?=a)((a*))+$", "nested repetition"),
            ("(?=a)(a{2,5}){2,5}", "nested repetition"),
            ("(?=a)(?:.?){50}z", "nested repetition"),
            ("(?=a)(?:.{0,1}){50}z", "nested repetition"),
            ("(?=a)(?:a{1,2}){50}z", "nested repetition"),
            ("(?=a)(a|aa)+$", "alternation group"),
            ("(?=a)((a|aa))+$", "alternation group"),
            ("(?=a)((?:a|aa))+", "alternation group"),
            (".*.*.*.*.*.*.*.*.*z", "variable quantifier count"),
            ("(?=a).*.*.*.*.*z", "fallback variable quantifier count"),
            ("a{1000}", "quantifier bound"),
            (r"(a)\1", "backreference"),
        ] {
            let err = IdentifierPatternSource {
                namespace: None,
                path: Some(bad_pattern.to_string()),
            }
            .compile()
            .unwrap_err();
            assert!(
                err.contains(expected_substr),
                "expected `{expected_substr}` in `{err}` for `{bad_pattern}`"
            );
        }

        // Valid Vanilla nested-directory patterns compile with the linear-time engine.
        let nested_dirs = IdentifierPatternSource {
            namespace: None,
            path: Some(r"^textures/block/(?:[a-z0-9_-]+/)*stone\.png$".to_string()),
        }
        .compile()
        .unwrap();
        assert!(nested_dirs.path.as_ref().is_some_and(Pattern::is_linear));
        assert!(nested_dirs.matches("minecraft", "textures/block/stone.png"));
        assert!(nested_dirs.matches("minecraft", "textures/block/a/b_1/stone.png"));
        assert!(!nested_dirs.matches("minecraft", "textures/block/a/dirt.png"));

        // Case-insensitive negated-class nested directories stay linear-time with ASCII-only folding.
        let ci_nested_dirs = IdentifierPatternSource {
            namespace: None,
            path: Some(r"(?i)^textures/(?:[^/]+/)*stone\.png$".to_string()),
        }
        .compile()
        .unwrap();
        assert!(ci_nested_dirs.path.as_ref().is_some_and(Pattern::is_linear));
        assert!(ci_nested_dirs.matches("minecraft", "Textures/a/b/STONE.PNG"));
        assert!(ci_nested_dirs.matches("minecraft", "Textures/\u{212a}/STONE.PNG"));
        assert!(!ci_nested_dirs.matches("minecraft", "Textures/a/\u{017f}TONE.PNG"));

        // ASCII `\xHH` escapes (`<= 0x7F`) keep linear-time eligibility even with 5+ variable quantifiers.
        let ascii_hex_escape = IdentifierPatternSource {
            namespace: None,
            path: Some(r"(?i)^textures/a?b?c?d?e?stone\x2epng$".to_string()),
        }
        .compile()
        .unwrap();
        assert!(ascii_hex_escape
            .path
            .as_ref()
            .is_some_and(Pattern::is_linear));
        assert!(ascii_hex_escape.matches("minecraft", "Textures/stone.png"));
        assert!(!ascii_hex_escape.matches("minecraft", "Textures/stonexpng"));

        // Java `(?i)` folds ASCII only unless `(?u)` is also enabled (U+212A Kelvin sign != `k`).
        let ascii_case_fold = IdentifierPatternSource {
            namespace: None,
            path: Some("(?i)^(?:\u{212a}|x)+$".to_string()),
        }
        .compile()
        .unwrap();
        assert!(ascii_case_fold
            .path
            .as_ref()
            .is_some_and(Pattern::is_linear));
        assert!(ascii_case_fold.matches("minecraft", "\u{212a}"));
        assert!(ascii_case_fold.matches("minecraft", "X"));
        assert!(!ascii_case_fold.matches("minecraft", "k"));
        assert!(!ascii_case_fold.matches("minecraft", "K"));

        let too_long = "a".repeat(MAX_PATTERN_BYTES + 1);
        let err = IdentifierPatternSource {
            namespace: None,
            path: Some(too_long),
        }
        .compile()
        .unwrap_err();
        assert!(err.contains("length"));

        let valid = IdentifierPatternSource {
            namespace: Some("^(?:minecraft|custom)$".to_string()),
            path: Some(r"^(?:recipes|loot_table)/(?:wood/)?[a-z0-9_/-]+\.json$".to_string()),
        }
        .compile()
        .unwrap();
        assert!(valid.namespace.as_ref().is_some_and(Pattern::is_linear));
        assert!(valid.path.as_ref().is_some_and(Pattern::is_linear));
        assert!(valid.matches("minecraft", "recipes/oak_planks.json"));
        assert!(valid.matches("minecraft", "recipes/wood/oak_planks.json"));
        assert!(!valid.matches("minecraft", "textures/stone.png"));

        // Java-specific lookahead stays supported via `java_regex` fallback within tight bounds.
        let lookahead = IdentifierPatternSource {
            namespace: None,
            path: Some(r"^(?=recipes/)[a-z0-9_/-]+\.json$".to_string()),
        }
        .compile()
        .unwrap();
        assert!(matches!(lookahead.path, Some(Pattern::JavaRegex(_))));
        assert!(lookahead.matches("minecraft", "recipes/stone.json"));
        assert!(!lookahead.matches("minecraft", "loot_table/stone.json"));
    }
}
