//! Extract conservative, byte-addressed candidates without a build configuration.

use std::sync::LazyLock;

use anyhow::{Context, Result};
use regex::Regex;
use serde_json::{Value, json};
use tree_sitter::{Node, Parser};

/// Mask UE annotations without changing byte positions or line numbers.
static ANNOTATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(?:(?:UE_DEPRECATED|UCLASS|USTRUCT|UENUM|UFUNCTION|UPROPERTY|",
        r"UINTERFACE|UPARAM|UMETA|GENERATED_(?:(?:UCLASS|USTRUCT|[UI]INTERFACE)_)?BODY)",
        r#"\s*\((?:[^()"\n]|"[^"]*"|\([^()]*\))*\)"#,
        r"|(?:[A-Z0-9_]+_API|FORCEINLINE|FORCENOINLINE|UE_FORCEINLINE_HINT|",
        r"UE_LIFETIMEBOUND|PRAGMA_(?:ENABLE|DISABLE)_DEPRECATION_WARNINGS|",
        r"THIRD_PARTY_INCLUDES_(?:START|END))\b)",
    ))
    .expect("static annotation pattern")
});

/// Protect directives, comments and quoted text from annotation matching.
static PROTECTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^[ \t]*#(?:[^\n]*\\\r?\n)*[^\n]*|//[^\n]*|(?s:/\*.*?\*/)",
        r#"|"(?:\\.|[^"\\\n])*""#,
    ))
    .expect("static C++ text pattern")
});

/// The parser and per-file evidence are reused between recursive visits.
struct Extractor<'a> {
    /// Original UTF-8 bytes before masking.
    source: &'a str,

    /// Masked input, preserving newlines.
    masked: &'a str,

    /// Annotations indexed by starting byte.
    attributes: Vec<(usize, usize)>,

    /// Candidate graph for this file.
    facts: Vec<Value>,
}

impl Extractor<'_> {
    /// Collect adjacent metadata, stopping at intervening source tokens.
    fn metadata(&self, start: usize) -> Vec<&str> {
        let mut result = Vec::new();
        let mut boundary = start;
        let count = self.attributes.partition_point(|&(_, end)| end <= start);
        for &(begin, end) in self.attributes[..count].iter().rev() {
            if !self.masked[end..boundary].trim().is_empty() {
                break;
            }
            result.push(&self.source[begin..end]);
            boundary = begin;
        }
        result.reverse();
        result
    }

    /// Follow declarator wrappers for pointer and reference returns.
    fn visit(&mut self, node: Node, owner: &str, conditions: &[String], access: &str) {
        let original = self.source;
        let text = |part: Node| &original[part.byte_range()];
        let qualified = |name: &str| {
            if owner.is_empty() {
                name.to_owned()
            } else {
                format!("{owner}::{name}")
            }
        };
        let mut scope = owner.to_owned();
        let mut visibility = access.to_owned();
        let mut guard = conditions.to_vec();
        let position = node.start_position();
        let mut evidence = json!({"line":position.row+1,"column":position.column+1,
            "start":node.start_byte(),"end":node.end_byte(),"conditions":conditions,
            "access":access,"resolution":"candidate"});
        match node.kind() {
            "namespace_definition" | "class_specifier" | "struct_specifier" | "enum_specifier" => {
                if let Some(name) = node.child_by_field_name("name") {
                    scope = qualified(text(name));
                    if node.kind() != "namespace_definition" {
                        evidence["kind"] = json!("type");
                        evidence["name"] = json!(scope);
                        evidence["attributes"] = json!(self.metadata(node.start_byte()));
                        let mut cursor = node.walk();
                        if let Some(bases) = node
                            .named_children(&mut cursor)
                            .find(|child| child.kind() == "base_class_clause")
                        {
                            evidence["bases"] = json!(text(bases));
                        }
                        self.facts.push(evidence);
                        visibility = if node.kind() == "class_specifier" {
                            "private"
                        } else {
                            "public"
                        }
                        .into();
                    }
                }
            }
            "function_definition" | "declaration" | "field_declaration" => {
                if let Some(mut declarator) = node.child_by_field_name("declarator") {
                    while declarator.kind() != "function_declarator" {
                        let Some(inner) = declarator.child_by_field_name("declarator") else {
                            break;
                        };
                        declarator = inner;
                    }
                    if declarator.kind() == "function_declarator"
                        && let Some(name) = declarator.child_by_field_name("declarator")
                        && let Some(parameters) = declarator.child_by_field_name("parameters")
                    {
                        scope = qualified(text(name));
                        evidence["name"] = json!(scope);
                        evidence["kind"] = json!("function");
                        if let Some(parent) = node
                            .parent()
                            .filter(|parent| parent.kind() == "template_declaration")
                        {
                            evidence["template"] =
                                json!(original[parent.start_byte()..node.start_byte()].trim());
                        }
                        evidence["return"] =
                            json!(self.masked[node.start_byte()..name.start_byte()].trim());
                        evidence["parameters"] = json!(text(parameters));
                        evidence["qualifiers"] =
                            json!(original[parameters.end_byte()..declarator.end_byte()].trim());
                        evidence["attributes"] = json!(self.metadata(node.start_byte()));
                        evidence["definition"] = json!(node.kind() == "function_definition");
                        evidence["end"] = json!(declarator.end_byte());
                        self.facts.push(evidence);
                    } else if node.kind() == "field_declaration" {
                        evidence["name"] = json!(qualified(text(declarator)));
                        evidence["kind"] = json!("field");
                        evidence["attributes"] = json!(self.metadata(node.start_byte()));
                        self.facts.push(evidence);
                    }
                }
            }
            "call_expression" => {
                if let Some(function) = node.child_by_field_name("function") {
                    evidence["kind"] = json!("call");
                    evidence["caller"] = json!(owner);
                    evidence["name"] = json!(text(function));
                    self.facts.push(evidence);
                }
            }
            "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif" => {
                guard.push(text(node).lines().next().unwrap_or_default().to_owned());
            }
            _ => {}
        }

        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "access_specifier" {
                visibility = text(child).trim_end_matches(':').into();
            } else if child.kind() == "preproc_else" || child.kind() == "preproc_elif" {
                let mut branch = guard.clone();
                if let Some(predicate) = branch.last_mut() {
                    *predicate = format!("not ({predicate})");
                }
                self.visit(child, &scope, &branch, &visibility);
            } else {
                self.visit(child, &scope, &guard, &visibility);
            }
        }
    }
}

/// Cache the grammar but do not reuse trees across unrelated files.
pub(crate) fn parser() -> Result<Parser> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_cpp::LANGUAGE.into())?;
    Ok(parser)
}

/// Extract facts while preserving syntax recovery as a coverage warning.
pub(crate) fn extract(parser: &mut Parser, source: &str) -> Result<(Vec<Value>, bool)> {
    let mut masked = source.as_bytes().to_vec();
    let mut attributes = Vec::new();
    let mut protected = PROTECTED.find_iter(source).peekable();
    for annotation in ANNOTATION.find_iter(source) {
        while protected
            .next_if(|span| span.end() <= annotation.start())
            .is_some()
        {}
        if protected
            .peek()
            .is_some_and(|span| span.start() <= annotation.start())
        {
            continue;
        }

        attributes.push((annotation.start(), annotation.end()));
        for byte in &mut masked[annotation.range()] {
            if *byte != b'\n' && *byte != b'\r' {
                *byte = b' ';
            }
        }
    }
    let masked = String::from_utf8(masked)?;
    let tree = parser.parse(&masked, None).context("parser cancelled")?;
    let mut extractor = Extractor {
        source,
        masked: &masked,
        attributes,
        facts: Vec::new(),
    };
    extractor.visit(tree.root_node(), "", &[], "");
    Ok((extractor.facts, tree.root_node().has_error()))
}

/// Literal module rules are candidates. No C# or target code is executed.
pub(crate) fn dependencies(source: &str) -> Vec<Value> {
    static MODULE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?s)(Public|Private)DependencyModuleNames\s*\.\s*Add(?:Range)?\s*\(([^;]*)\)"#,
        )
        .expect("static module pattern")
    });
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""(\w+)""#).expect("static name pattern"));
    let mut facts = Vec::new();
    for captures in MODULE.captures_iter(source) {
        let Some(list) = captures.get(2) else {
            continue;
        };
        for name in NAME.captures_iter(list.as_str()) {
            let start = list.start() + name.get(0).expect("full match").start();
            facts.push(json!({"kind":"dependency","name":name[1],"access":captures[1],
                "resolution":"candidate","line":source[..start].bytes().filter(|byte|*byte==b'\n').count()+1}));
        }
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mask reflection syntax without shifting evidence or erasing the export macro definition.
    #[test]
    fn legacy_reflection_and_warning_markers_preserve_evidence() -> Result<()> {
        let source = concat!(
            "#define UE_API SAMPLE_API\n",
            "PRAGMA_DISABLE_DEPRECATION_WARNINGS\n",
            "class UE_API Example { GENERATED_UCLASS_BODY()\n",
            "public:\n",
            "FORCENOINLINE void Run(UPARAM(ref) int& value);\n",
            "};\n",
            "PRAGMA_ENABLE_DEPRECATION_WARNINGS\n",
            "enum class Mode { First UMETA(DisplayName=\"A\"), Second };\n",
        );
        let (facts, has_errors) = extract(&mut parser()?, source)?;
        assert!(!has_errors, "{facts:?}");
        let method = facts
            .iter()
            .find(|fact| fact["name"] == "Example::Run")
            .unwrap();
        assert_eq!(method["line"], 5);
        assert_eq!(method["access"], "public");
        assert_eq!(method["return"], "void");
        assert_eq!(method["parameters"], "(UPARAM(ref) int& value)");
        assert_eq!(method["start"], source.find("void Run").unwrap());
        assert!(extract(&mut parser()?, "class Broken { void Run(; };")?.1);
        Ok(())
    }

    #[test]
    fn retains_guards_and_attributes_with_pointer_returns() -> Result<()> {
        let source = concat!(
            "namespace Example { class Record { public:\n",
            "UE_DEPRECATED(5.8, \"Use Next.\")\nconst TCHAR* Get() const {return data;}\n",
            "#ifdef EXTRA\nUFUNCTION()\nvoid Next();\n#endif\n}; }"
        );
        let (facts, _) = extract(&mut parser()?, source)?;
        assert_eq!(facts[1]["name"], "Example::Record::Get", "{facts:?}");
        assert_eq!(facts[1]["return"], "const TCHAR*");
        assert_eq!(facts[1]["line"], 3);
        assert_eq!(
            facts[1]["attributes"][0],
            "UE_DEPRECATED(5.8, \"Use Next.\")"
        );
        assert_eq!(facts[2]["conditions"][0], "#ifdef EXTRA");
        assert_eq!(facts[2]["attributes"][0], "UFUNCTION()");
        Ok(())
    }
}
