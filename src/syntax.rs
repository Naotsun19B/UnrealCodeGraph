//! Extract conservative, byte-addressed candidates without a build configuration.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use anyhow::{Context, Result};
use regex::Regex;
use serde_json::{Value, json};
use tree_sitter::{Node, Parser};

/// Mask UE annotations without changing byte positions or line numbers.
static ANNOTATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(?:(?:UE_DEPRECATED|UCLASS|USTRUCT|UENUM|UFUNCTION|UPROPERTY|",
        r"UINTERFACE|UPARAM|UMETA|RIGVM_METHOD|SHADER_USE_PARAMETER_STRUCT|",
        r"GENERATED_(?:(?:UCLASS|USTRUCT|[UI]INTERFACE)_)?BODY)",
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

/// Recognize typed Slate arguments with nested function signatures and ordinary UE macros.
static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(SLATE_(?:ARGUMENT|EVENT))[ \t]*\(\s*",
        r"(?:[^(),;\r\n/]+|\((?:[^();/]*|\([^();/]*\))*\))+,",
        r"\s*([a-zA-Z_]\w*)\s*\)|",
        r"\b(SLATE_(?:BEGIN_ARGS|USER_ARGS|END_ARGS|ATTRIBUTE(?:_DEPRECATED)?|",
        r"ARGUMENT(?:_DEFAULT|_DEPRECATED)|ITEMS_SOURCE_ARGUMENT|",
        r"EVENT_DEPRECATED|DEFAULT_SLOT|NAMED_SLOT|STYLE_ARGUMENT|SLOT_ARGUMENT|",
        r"DECLARE_WIDGET(?:_API)?|METADATA_TYPE|IM_TYPE_DATA|",
        r"PRIVATE_(?:ATTRIBUTE|ARGUMENT)_(?:VARIABLE|FUNCTION)|",
        r"SLOT_BEGIN_ARGS(?:_OneMixin|_TwoMixins|_ThreeMixins|_FourMixins)?|SLOT_END_ARGS)|",
        r"(?:BEGIN|END)_SHADER_PARAMETER_STRUCT|RENDER_TARGET_BINDING_SLOTS|",
        r"(?:BEGIN_(?:GLOBAL_SHADER_PARAMETER|UNIFORM_BUFFER)_STRUCT(?:_WITH_CONSTRUCTOR)?|",
        r"END_(?:GLOBAL_SHADER_PARAMETER|UNIFORM_BUFFER)_STRUCT)|",
        r"RDG_(?:BUFFER|TEXTURE)_ACCESS(?:_DYNAMIC|_ARRAY)?|",
        r"SHADER_PARAMETER(?:_EX|_ARRAY(?:_EX)?|_SCALAR_ARRAY|_STRUCT_(?:INCLUDE|REF)|",
        r"_DESCRIPTOR_RANGE|_RESOURCE_COLLECTION|_(?:RDG_)?UNIFORM_BLOCK|",
        r"_RDG_BUFFER_UPLOAD|_RDG_UNIFORM_BUFFER|_(?:STRUCT|TEXTURE|SAMPLER|SRV|UAV|",
        r"RDG_TEXTURE(?:_SRV|_NON_PIXEL_SRV|_UAV)?|RDG_BUFFER_(?:SRV|UAV))(?:_ARRAY)?)?)",
        r"[ \t]*\(((?:[^()\r\n]|\([^(),\r\n]*\))*)\)",
    ))
    .expect("static declaration pattern")
});

/// Placeholders keep the surrounding C++ scope and Slate initializer list parseable.
const SLATE_OPEN: &str = "struct F{F()";

/// Start of the synthetic constructor inside the Slate placeholder.
const CONSTRUCTOR_OFFSET: usize = "struct F{".len();

/// Original symbol and invocation for a parser placeholder.
type Macros<'a> = BTreeMap<usize, (&'a str, &'a str)>;

/// Track only handwritten Slate scopes. A nested function cannot inherit the alias.
fn handwritten_scopes(source: &str) -> BTreeMap<usize, &'static str> {
    static MARKERS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"\b(?:struct|class)\s+(?:\w+_API\s+)?(FSlateBaseNamedArgs|TSlateBaseNamedArgs)\b[^;{}]*\{",
        r"|\b(?:using\s+WidgetArgsType\s*=[^;{}]+|typedef\s+[^;{}]+\s+WidgetArgsType)\s*;",
        r"|[{}]|\bSLATE_\w+\s*\("
    )).expect("static scope markers")
    });
    let mut output = BTreeMap::new();
    if !source.contains("WidgetArgsType") && !source.contains("SLATE_PRIVATE_") {
        return output;
    }

    let mut protected = PROTECTED.find_iter(source).peekable();
    let mut scopes = Vec::new();
    for capture in MARKERS.captures_iter(source) {
        let token = capture.get(0).expect("marker");
        while protected
            .next_if(|part| part.end() <= token.start())
            .is_some()
        {}
        if protected
            .peek()
            .is_some_and(|part| part.start() <= token.start())
        {
            continue;
        }

        match token.as_str() {
            "{" => scopes.push(""),
            "}" => {
                scopes.pop();
            }
            text if text.ends_with('{') => scopes.push(if capture[1].starts_with('F') {
                "VARIABLE"
            } else {
                "FUNCTION"
            }),
            text if text.ends_with(';') => {
                if let Some(scope) = scopes.last_mut()
                    && scope.is_empty()
                {
                    *scope = "ALIAS";
                }
            }
            _ => {
                if let Some(scope) = scopes.last()
                    && !scope.is_empty()
                {
                    output.insert(token.start(), *scope);
                }
            }
        }
    }
    output
}

/// Never infer a member from an unpaired block or unfamiliar argument syntax.
fn declarations<'a>(source: &'a str, masked: &mut [u8]) -> Macros<'a> {
    let mut macros = BTreeMap::new();
    let mut blocks = Vec::new();
    let handwritten = handwritten_scopes(source);
    let mut protected = PROTECTED.find_iter(source).peekable();
    for captures in DECLARATION.captures_iter(source) {
        let span = captures.get(0).expect("full match");
        while protected
            .next_if(|part| part.end() <= span.start())
            .is_some()
        {}
        if protected
            .peek()
            .is_some_and(|part| part.start() <= span.start())
        {
            continue;
        }

        let kind = captures
            .get(1)
            .or_else(|| captures.get(3))
            .expect("macro name")
            .as_str();
        let arguments = captures.get(4).map_or("", |part| part.as_str());
        let typed_name = captures.get(2).map(|part| part.as_str());
        let is_slate = kind.starts_with("SLATE_");
        let mut parts = arguments.split(',').map(str::trim);
        let first = parts.next().unwrap_or_default();
        if matches!(
            kind,
            "SLATE_DECLARE_WIDGET"
                | "SLATE_DECLARE_WIDGET_API"
                | "SLATE_METADATA_TYPE"
                | "SLATE_IM_TYPE_DATA"
        ) {
            // Give the invocation its own span so it cannot consume the following declaration.
            let bytes = &mut masked[span.range()];
            bytes.fill(b' ');
            let placeholder = if kind == "SLATE_METADATA_TYPE" {
                "int x;"
            } else {
                "int x;private:"
            };
            bytes[..placeholder.len()].copy_from_slice(placeholder.as_bytes());
            macros.insert(span.start(), (kind, span.as_str()));
            continue;
        }
        let opening = match kind {
            "SLATE_BEGIN_ARGS" | "SLATE_USER_ARGS" => {
                Some(("SLATE_END_ARGS", "FArguments", SLATE_OPEN))
            }
            "BEGIN_SHADER_PARAMETER_STRUCT" => {
                Some(("END_SHADER_PARAMETER_STRUCT", first, "struct F{"))
            }
            "BEGIN_GLOBAL_SHADER_PARAMETER_STRUCT"
            | "BEGIN_GLOBAL_SHADER_PARAMETER_STRUCT_WITH_CONSTRUCTOR" => {
                Some(("END_GLOBAL_SHADER_PARAMETER_STRUCT", first, "struct F{"))
            }
            "BEGIN_UNIFORM_BUFFER_STRUCT" | "BEGIN_UNIFORM_BUFFER_STRUCT_WITH_CONSTRUCTOR" => {
                Some(("END_UNIFORM_BUFFER_STRUCT", first, "struct F{"))
            }
            slot if slot.starts_with("SLATE_SLOT_BEGIN_ARGS") => {
                Some(("SLATE_SLOT_END_ARGS", "FSlotArguments", "struct F{"))
            }
            _ => None,
        };
        if let Some((end, symbol, placeholder)) = opening {
            blocks.push((end, vec![(span, symbol, placeholder)]));
            continue;
        }
        let Some((end, block)) = blocks.last_mut() else {
            let Some(&scope) = handwritten.get(&span.start()) else {
                continue;
            };
            let is_private = kind.starts_with("SLATE_PRIVATE_");
            if !is_slate
                || kind.ends_with("END_ARGS")
                || !(if is_private {
                    kind.ends_with(scope)
                } else {
                    scope == "ALIAS"
                })
            {
                continue;
            }

            let name = if kind == "SLATE_EVENT_DEPRECATED" {
                parts.nth(2)
            } else {
                typed_name.or_else(|| parts.next())
            };
            if let Some(name) = name
                && !name.is_empty()
                && name
                    .chars()
                    .all(|character| character == '_' || character.is_alphanumeric())
            {
                let placeholder = if scope == "VARIABLE" {
                    "int x"
                } else {
                    "int x;"
                };
                let bytes = &mut masked[span.range()];
                blank_macro(bytes);
                bytes[..placeholder.len()].copy_from_slice(placeholder.as_bytes());
                macros.insert(span.start(), (name, span.as_str()));
            }
            continue;
        };
        let (name, replacement) = match kind {
            "SLATE_END_ARGS"
            | "SLATE_SLOT_END_ARGS"
            | "END_SHADER_PARAMETER_STRUCT"
            | "END_GLOBAL_SHADER_PARAMETER_STRUCT"
            | "END_UNIFORM_BUFFER_STRUCT" => {
                if kind != *end {
                    blocks.clear();
                    continue;
                }
                ("", "};")
            }
            "SLATE_EVENT" | "SLATE_ARGUMENT" => (typed_name.unwrap_or_default(), "int x;"),
            "SLATE_EVENT_DEPRECATED" => (parts.nth(2).unwrap_or_default(), "int x;"),
            "RENDER_TARGET_BINDING_SLOTS" => ("RenderTargets", "int x;"),
            access
                if access.starts_with("RDG_") || access == "SHADER_PARAMETER_RDG_BUFFER_UPLOAD" =>
            {
                (first, "int x;")
            }
            _ => (parts.next().unwrap_or_default(), "int x;"),
        };
        if end.starts_with("SLATE_") != is_slate {
            continue;
        }
        if replacement != "};"
            && (name.is_empty()
                || !name
                    .chars()
                    .all(|character| character == '_' || character.is_alphanumeric()))
        {
            continue;
        }
        block.push((span, name, replacement));
        if replacement != "};" {
            continue;
        }
        let (_, complete) = blocks.pop().expect("matched block");
        if complete[0].1.is_empty()
            || !complete[0]
                .1
                .chars()
                .all(|character| character == '_' || character.is_alphanumeric())
        {
            continue;
        }
        for (invocation, symbol, placeholder) in complete {
            let bytes = &mut masked[invocation.range()];
            blank_macro(bytes);
            bytes[..placeholder.len()].copy_from_slice(placeholder.as_bytes());
            if !symbol.is_empty() {
                macros.insert(invocation.start(), (symbol, invocation.as_str()));
            }
        }
    }
    macros
}

/// Preserve physical coordinates after a multiline invocation.
fn blank_macro(bytes: &mut [u8]) {
    for byte in bytes {
        if !matches!(*byte, b'\n' | b'\r') {
            *byte = b' ';
        }
    }
}

/// Keep pending siblings off the thread stack, including for very deep expression chains.
struct Visit<'tree> {
    /// Named node awaiting extraction.
    node: Node<'tree>,

    /// Qualified lexical owner.
    owner: String,

    /// Conditional branches enclosing the node.
    conditions: Vec<String>,

    /// Effective access at this position.
    access: String,

    /// True when a surrounding scope or access marker is uncertain.
    has_context_error: bool,
}

/// The parser and per-file evidence are reused between visits.
struct Extractor<'a> {
    /// Original UTF-8 bytes before masking.
    source: &'a str,

    /// Masked input, preserving newlines.
    masked: &'a str,

    /// Annotations indexed by starting byte.
    attributes: Vec<(usize, usize)>,

    /// Original names replace synthetic identifiers in the graph.
    macros: Macros<'a>,

    /// Only files with parser errors need per-declaration recovery information.
    has_errors: bool,

    /// Plain local declarations already visited, keyed by lexical block and variable.
    locals: BTreeMap<(usize, &'a str), &'a str>,

    /// Candidate graph for this file.
    facts: Vec<Value>,
}

impl<'a> Extractor<'a> {
    /// Record only a single explicitly typed local, never an alias inferred from a value.
    fn remember_local(&mut self, node: Node, declarator: Node) {
        let Some(block) = node
            .parent()
            .filter(|parent| parent.kind() == "compound_statement")
        else {
            return;
        };
        let Some(kind) = node.child_by_field_name("type") else {
            return;
        };
        if node.has_error()
            || !matches!(kind.kind(), "type_identifier" | "qualified_identifier")
            || declarator.kind() != "identifier"
        {
            return;
        }
        self.locals.insert(
            (block.start_byte(), &self.source[declarator.byte_range()]),
            &self.source[kind.byte_range()],
        );
    }

    /// A local type is a ranking hint, not evidence of overload resolution or dispatch.
    fn receiver_type(&self, function: Node) -> Option<&'a str> {
        if function.kind() != "field_expression" || self.locals.is_empty() {
            return None;
        }
        let receiver = function.child_by_field_name("argument")?;
        if receiver.kind() != "identifier" {
            return None;
        }
        let mut block = function.parent()?;
        while block.kind() != "compound_statement" {
            block = block.parent()?;
        }
        self.locals
            .get(&(block.start_byte(), &self.source[receiver.byte_range()]))
            .copied()
    }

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

    /// Visit depth first, preserving declaration order and the context of each sibling.
    fn walk(&mut self, root: Node) {
        let mut pending = vec![Visit {
            node: root,
            owner: String::new(),
            conditions: Vec::new(),
            access: String::new(),
            has_context_error: false,
        }];
        while let Some(visit) = pending.pop() {
            let first_child = pending.len();
            self.visit(visit, &mut pending);
            pending[first_child..].reverse();
        }
    }

    /// Follow declarator wrappers for pointer and reference returns.
    fn visit<'tree>(&mut self, visit: Visit<'tree>, pending: &mut Vec<Visit<'tree>>) {
        let Visit {
            node,
            owner,
            conditions,
            access,
            has_context_error,
        } = visit;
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
        if self.has_errors
            && matches!(
                node.kind(),
                "function_definition"
                    | "declaration"
                    | "field_declaration"
                    | "class_specifier"
                    | "struct_specifier"
                    | "enum_specifier"
            )
        {
            evidence["local_recovery"] = json!(node.has_error() || has_context_error);
        }
        let invocation = self.macros.get(&node.start_byte());
        if let Some(&(kind, spelling)) = invocation
            && matches!(
                kind,
                "SLATE_DECLARE_WIDGET"
                    | "SLATE_DECLARE_WIDGET_API"
                    | "SLATE_METADATA_TYPE"
                    | "SLATE_IM_TYPE_DATA"
            )
            && matches!(node.kind(), "field_declaration" | "declaration")
        {
            evidence["kind"] = json!("macro_annotation");
            evidence["name"] = json!(qualified(kind));
            evidence["owner"] = json!(owner);
            evidence["macro"] = json!(spelling);
            evidence["end"] = json!(node.start_byte() + spelling.len());
            self.facts.push(evidence);
            return;
        }
        if let Some(&(name, spelling)) = invocation
            && node.kind() == "field_declaration"
            && !spelling.starts_with("SLATE_BEGIN_ARGS")
            && !spelling.starts_with("SLATE_USER_ARGS")
            && !spelling.starts_with("SLATE_SLOT_BEGIN_ARGS")
            && !spelling.starts_with("BEGIN_")
        {
            let is_storage = spelling.starts_with("SLATE_PRIVATE_")
                && spelling
                    .split('(')
                    .next()
                    .is_some_and(|kind| kind.trim_end().ends_with("_VARIABLE"));
            evidence["name"] = if is_storage {
                json!(qualified(&format!("_{name}")))
            } else {
                json!(qualified(name))
            };
            evidence["kind"] = json!("macro_member");
            if spelling
                .split('(')
                .next()
                .is_some_and(|kind| kind.ends_with("_DEPRECATED"))
            {
                evidence["deprecated_setter"] = json!(true);
            }
            evidence["macro"] = json!(spelling);
            evidence["end"] = json!(node.start_byte() + spelling.len());
            self.facts.push(evidence);
            return;
        }
        match node.kind() {
            "namespace_definition" | "class_specifier" | "struct_specifier" | "enum_specifier" => {
                if let Some(name) = node.child_by_field_name("name") {
                    scope = qualified(invocation.map_or_else(|| text(name), |entry| entry.0));
                    if node.kind() != "namespace_definition" {
                        evidence["kind"] = json!("type");
                        if let Some((_, spelling)) = invocation {
                            evidence["kind"] = json!("macro_type");
                            evidence["macro"] = json!(spelling);
                        }
                        evidence["name"] = json!(scope);
                        evidence["attributes"] = json!(self.metadata(node.start_byte()));
                        let mut cursor = node.walk();
                        if let Some(bases) = node
                            .named_children(&mut cursor)
                            .find(|child| child.kind() == "base_class_clause")
                        {
                            evidence["bases"] = json!(text(bases));
                            let mut children = bases.walk();
                            for base in bases.named_children(&mut children) {
                                if matches!(
                                    base.kind(),
                                    "type_identifier" | "qualified_identifier" | "template_type"
                                ) {
                                    let mut relation = evidence.clone();
                                    relation["kind"] = json!("derived");
                                    relation["derived"] = json!(scope);
                                    relation["name"] =
                                        json!(text(base).split('<').next().unwrap_or_default());
                                    self.facts.push(relation);
                                }
                            }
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
                if node
                    .start_byte()
                    .checked_sub(CONSTRUCTOR_OFFSET)
                    .and_then(|start| self.macros.get(&start))
                    .is_some_and(|entry| {
                        entry.1.starts_with("SLATE_BEGIN_ARGS")
                            || entry.1.starts_with("SLATE_USER_ARGS")
                    })
                {
                    // Skip only the invented signature. Initializers may contain real calls.
                    let mut cursor = node.walk();
                    for child in node.named_children(&mut cursor) {
                        if matches!(
                            child.kind(),
                            "field_initializer_list" | "compound_statement"
                        ) {
                            pending.push(Visit {
                                node: child,
                                owner: owner.clone(),
                                conditions: conditions.clone(),
                                access: access.clone(),
                                has_context_error,
                            });
                        }
                    }
                    return;
                }
                if let Some(mut declarator) = node.child_by_field_name("declarator") {
                    while declarator.kind() != "function_declarator" {
                        // References have a single unnamed child in the C++ grammar.
                        let inner = if declarator.kind() == "reference_declarator" {
                            let mut children = declarator.walk();
                            declarator
                                .named_children(&mut children)
                                .find(|child| !child.is_extra())
                        } else {
                            declarator.child_by_field_name("declarator")
                        };
                        let Some(inner) = inner else {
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
                        if text(name).starts_with("SLATE_")
                            || text(name).starts_with("SHADER_PARAMETER")
                            || text(name) == "RIGVM_METHOD"
                        {
                            evidence["kind"] = json!("macro_unresolved");
                        }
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
                        if node.kind() == "function_definition" {
                            evidence["body_end"] = json!(node.end_byte());
                        }
                        evidence["end"] = json!(declarator.end_byte());
                        self.facts.push(evidence);
                    } else if node.kind() == "declaration" {
                        self.remember_local(node, declarator);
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
                    if let Some(receiver) = self.receiver_type(function) {
                        evidence["receiver_type"] = json!(receiver);
                    }
                    if let Some((receiver, action)) = event_action(text(function)) {
                        let mut event = evidence.clone();
                        event["name"] = json!(receiver);
                        event["kind"] = json!("event");
                        event["action"] = json!(action);
                        event["operation"] = json!(text(function));
                        if let Some(arguments) = node.child_by_field_name("arguments")
                            && let Some(target) = binding(text(function), text(arguments))
                        {
                            event["target"] = json!(target);
                        }
                        self.facts.push(event);
                    }
                    if let Some(arguments) = node.child_by_field_name("arguments")
                        && let Some(target) = binding(text(function), text(arguments))
                    {
                        let mut relation = evidence.clone();
                        relation["kind"] = json!("registration");
                        if let Some((receiver, action)) = event_action(text(function)) {
                            relation["action"] = json!(action);
                            relation["receiver"] = json!(receiver);
                        }
                        relation["binding"] = json!(text(function));
                        relation["name"] = json!(target);
                        self.facts.push(relation);
                    }
                    self.facts.push(evidence);
                }
            }
            "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif" => {
                guard.push(text(node).lines().next().unwrap_or_default().to_owned());
            }
            _ => {}
        }

        // Broken scope headers and loose error tokens can change ownership or visibility.
        // A complete sibling with an error inside its own body cannot change either.
        let mut is_uncertain = has_context_error
            || node.is_error()
            || node.is_missing()
            || (node.kind() == "template_declaration" && node.has_error());
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.is_missing()
                || child.is_error()
                || (child.has_error()
                    && matches!(
                        child.kind(),
                        "access_specifier"
                            | "base_class_clause"
                            | "type_identifier"
                            | "namespace_identifier"
                            | "qualified_identifier"
                    ))
            {
                is_uncertain = true;
            }
            if !child.is_named() {
                continue;
            }
            if child.kind() == "access_specifier" {
                visibility = self.masked[child.byte_range()].trim_end_matches(':').into();
                continue;
            }
            let mut branch = guard.clone();
            if matches!(child.kind(), "preproc_else" | "preproc_elif")
                && let Some(predicate) = branch.last_mut()
            {
                *predicate = format!("not ({predicate})");
            }
            pending.push(Visit {
                node: child,
                owner: scope.clone(),
                conditions: branch,
                access: visibility.clone(),
                has_context_error: is_uncertain,
            });
        }
    }
}

/// Receiver spelling identifies investigation candidates, never a runtime instance.
fn event_action(function: &str) -> Option<(&str, &'static str)> {
    let position = function.rfind(['.', '>'])?;
    let operation = &function[position + 1..];
    let action = match operation {
        "AddDynamic" | "AddUniqueDynamic" | "BindDynamic" | "AddUObject" | "BindUObject"
        | "BindSP" | "AddSP" | "BindRaw" | "AddRaw" | "BindStatic" | "AddStatic" | "AddLambda"
        | "BindLambda" | "AddWeakLambda" | "BindWeakLambda" | "BindThreadSafeSP"
        | "AddThreadSafeSP" | "BindUFunction" | "AddUFunction" => "bind",
        "Broadcast" | "Execute" | "ExecuteIfBound" => "invoke",
        "RemoveDynamic" | "RemoveAll" | "Unbind" => "unbind",
        _ => return None,
    };
    let receiver = function[..position].trim_end_matches('-').trim();
    (!receiver.is_empty()).then_some((receiver, action))
}

/// Only accept explicitly named module classes or delegate targets.
fn binding<'a>(function: &str, arguments: &'a str) -> Option<&'a str> {
    static METHOD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"&\s*([\w:]+)\s*[,)]").expect("delegate method"));
    let method = function.rsplit(['.', '>', ':']).next()?;
    match method {
        "AddDynamic" | "AddUniqueDynamic" | "AddUObject" | "AddRaw" | "BindUObject" | "BindRaw"
        | "BindDynamic" | "CreateUObject" | "CreateRaw" | "BindSP" | "AddSP" | "AddStatic"
        | "BindStatic" | "CreateSP" | "CreateStatic" | "RemoveDynamic" | "BindThreadSafeSP"
        | "AddThreadSafeSP" | "CreateThreadSafeSP" => {
            METHOD.captures(arguments)?.get(1).map(|part| part.as_str())
        }
        "IMPLEMENT_MODULE" | "IMPLEMENT_GAME_MODULE" | "IMPLEMENT_PRIMARY_GAME_MODULE" => {
            Some(arguments.strip_prefix('(')?.split_once(',')?.0.trim())
        }
        _ => None,
    }
}

/// Cache the grammar but do not reuse trees across unrelated files.
pub(crate) fn parser() -> Result<Parser> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_cpp::LANGUAGE.into())?;
    Ok(parser)
}

/// Recover a single initializer slot split between two comma-terminated constants.
/// Calls, declarations and nested directives must retain their own branch evidence.
fn recover_slots(parser: &mut Parser, masked: &str) -> Option<tree_sitter::Tree> {
    static SLOT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?m)^[ \t]*#[ \t]*if(?:n?def)?[ \t]+[^\r\n\\/*]+\r?\n",
            r"[ \t]*&?[ \t]*\w+(?:::\w+)*[ \t]*,[ \t]*\r?\n",
            r"[ \t]*#[ \t]*else[ \t]*\r?\n",
            r"[ \t]*&?[ \t]*\w+(?:::\w+)*[ \t]*,[ \t]*\r?\n",
            r"[ \t]*#[ \t]*endif[ \t]*(?://[^\r\n]*)?\r?$",
        ))
        .expect("conditional initializer slot")
    });
    let slots = SLOT.find_iter(masked).collect::<Vec<_>>();
    if slots.is_empty() {
        return None;
    }

    // A neutral element preserves list boundaries without selecting a build configuration.
    let mut input = masked.as_bytes().to_vec();
    for slot in &slots {
        blank_macro(&mut input[slot.range()]);
        input[slot.start()..slot.start() + 2].copy_from_slice(b"0,");
    }
    let tree = parser.parse(input, None)?;
    let root = tree.root_node();
    if root.has_error()
        || !slots.iter().all(|slot| {
            root.descendant_for_byte_range(slot.start(), slot.end())
                .is_some_and(|node| node.kind() == "initializer_list")
        })
    {
        return None;
    }
    Some(tree)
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
    let macros = declarations(source, &mut masked);
    let masked = String::from_utf8(masked)?;
    let tree = parser.parse(&masked, None).context("parser cancelled")?;
    let has_errors = tree.root_node().has_error();
    let tree = if has_errors && masked.contains('#') {
        recover_slots(parser, &masked).unwrap_or(tree)
    } else {
        tree
    };
    let mut extractor = Extractor {
        source,
        masked: &masked,
        attributes,
        macros,
        has_errors,
        locals: BTreeMap::new(),
        facts: Vec::new(),
    };
    extractor.walk(tree.root_node());
    // Keep spelling separate from the actual configured DLL attributes reported by Clang.
    let mut exports = BTreeMap::new();
    for fact in &mut extractor.facts {
        if fact["kind"] != "type" && fact["kind"] != "function" {
            continue;
        }
        let start = fact["start"].as_u64().context("missing span")? as usize;
        let end = fact["end"].as_u64().context("missing end")? as usize;
        let prefix = source[start..end]
            .split(['{', '(', ';'])
            .next()
            .unwrap_or_default();
        let export = prefix
            .split_whitespace()
            .chain(
                fact["attributes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
            .find(|token| {
                token.ends_with("_API")
                    && token.chars().all(|letter| {
                        letter.is_ascii_uppercase() || letter.is_ascii_digit() || letter == '_'
                    })
            })
            .map(str::to_owned);
        let name = fact["name"].as_str().context("missing name")?.to_owned();
        if let Some(token) = export {
            if fact["kind"] == "type" {
                exports.insert(name, token.clone());
            }
            fact["api_macro"] = json!(token);
        } else if let Some((owner, _)) = name.rsplit_once("::")
            && let Some(token) = exports.get(owner)
        {
            fact["owner_api_macro"] = json!(token);
        }
    }
    Ok((extractor.facts, has_errors))
}

/// Evaluate a small, documented set of guards. All other expressions stay unknown.
pub(crate) fn applies(conditions: &Value, editor: bool) -> Option<bool> {
    let mut state = Some(true);
    for condition in conditions.as_array()? {
        let normalized = condition.as_str()?.split_whitespace().collect::<String>();
        let enabled = match normalized.as_str() {
            "if(Target.bBuildEditor)" | "if(Target.Type==TargetType.Editor)" => editor,
            "if(!Target.bBuildEditor)" | "if(Target.Type!=TargetType.Editor)" => !editor,
            "if(Target.Type==TargetType.Game)" => !editor,
            "if(Target.Type!=TargetType.Game)" => editor,
            _ => {
                state = None;
                continue;
            }
        };
        if !enabled {
            return Some(false);
        }
    }
    state
}

/// Literal module rules are candidates. No C# or target code is executed.
pub(crate) fn dependencies(source: &str) -> Vec<Value> {
    static BRANCH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#""(?:\\.|[^"\\])*"|\b(?:else\s+)?if\s*\((?:[^()]|\([^()]*\))*\)|\belse\b|[{};]"#,
        )
        .expect("branch tokens")
    });
    let mut clean = source.as_bytes().to_vec();
    for part in PROTECTED.find_iter(source) {
        if part.as_str().starts_with('/') {
            for byte in &mut clean[part.range()] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
        }
    }
    let source = std::str::from_utf8(&clean).expect("only whole comments replaced");
    static MODULE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?s)(Public|Private)DependencyModuleNames\s*\.\s*Add(?:Range)?\s*\(([^;]*)\)"#,
        )
        .expect("static module pattern")
    });
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""(\w+)""#).expect("static name pattern"));
    let mut facts = Vec::new();
    let mut tokens = BRANCH.find_iter(source).peekable();
    let mut scopes = Vec::new();
    let mut pending = None;
    for captures in MODULE.captures_iter(source) {
        let position = captures.get(0).expect("module").start();
        let mut is_literal = false;
        while let Some(token) = tokens.next_if(|token| token.start() < position) {
            match token.as_str() {
                "{" => scopes.push(pending.take()),
                "}" => {
                    scopes.pop();
                    pending = None;
                }
                ";" => pending = None,
                quoted if quoted.starts_with('"') => is_literal = token.end() > position,
                branch => pending = Some(branch),
            }
        }
        if is_literal {
            continue;
        }
        let conditions: Vec<_> = scopes.iter().flatten().chain(pending.iter()).collect();
        let Some(list) = captures.get(2) else {
            continue;
        };
        let remainder = NAME.replace_all(list.as_str(), "");
        let dynamic = remainder.replace("new", "").replace("string", "");
        if dynamic
            .chars()
            .any(|character| !character.is_whitespace() && !"[]{}, ".contains(character))
        {
            facts.push(
                json!({"kind":"dependency","name":"<dynamic>","access":captures[1],
                "conditions":conditions,"expression":list.as_str(),"resolution":"unresolved",
                "line":source[..position].bytes().filter(|byte|*byte==b'\n').count()+1}),
            );
            continue;
        }
        for name in NAME.captures_iter(list.as_str()) {
            let start = list.start() + name.get(0).expect("full match").start();
            facts.push(
                json!({"kind":"dependency","name":name[1],"access":captures[1],
                "conditions":conditions,"resolution":"candidate",
                "line":source[..start].bytes().filter(|byte|*byte==b'\n').count()+1}),
            );
        }
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Neutral placeholders must be confined to simple initializer slots.
    #[test]
    fn leaves_conditional_arguments_and_executable_branches_intact() -> Result<()> {
        let mut parser = parser()?;
        let args = "void F(){ G(\n#if X\nA,\n#else\nB,\n#endif\n C); }";
        assert!(recover_slots(&mut parser, args).is_none());
        let calls = "int a[]={\n#if X\nA(),\n#else\nB(),\n#endif\n C};";
        assert!(recover_slots(&mut parser, calls).is_none());
        Ok(())
    }

    /// A conditional callback slot cannot absorb a sibling namespace member.
    #[test]
    fn keeps_definitions_after_conditional_initializer_slots() -> Result<()> {
        let source = r#"namespace Demo::Audio {
namespace Detail {
void Fill() {
    queue.Add({E::A, TEXT("A"),
#if HAS_SOUND
        &Play,
#else
        nullptr,
#endif // HAS_SOUND
        {A, B, C, D}, true, Policy,});
    queue.Add({E::B, TEXT("B"),
#if HAS_SOUND
        &Stop,
#else
        nullptr,
#endif // HAS_SOUND
        {A, B, C, D}, true, Policy,});
}
void Next() {}
}
void Mixer::Open() { Start(); }
void Mixer::Close() {}
}"#;
        let (facts, has_errors) = extract(&mut parser()?, source)?;
        assert!(has_errors);
        let windows = source.replace('\n', "\r\n");
        let (windows_facts, _) = extract(&mut parser()?, &windows)?;
        assert!(windows_facts.iter().any(
            |fact| fact["name"] == "Start" && fact["start"] == windows.find("Start()").unwrap()
        ));
        let names = facts
            .iter()
            .filter(|fact| fact["definition"] == true)
            .filter_map(|fact| fact["name"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "Demo::Audio::Detail::Fill",
                "Demo::Audio::Detail::Next",
                "Demo::Audio::Mixer::Open",
                "Demo::Audio::Mixer::Close"
            ]
        );
        assert!(facts.iter().any(|fact| fact["name"] == "Start"
            && fact["caller"] == "Demo::Audio::Mixer::Open"
            && fact["line"] == 21));
        Ok(())
    }

    /// Keep unbinding and invocation separate from registrations.
    #[test]
    fn indexes_delegate_lifecycle_without_inventing_lambda_targets() -> Result<()> {
        let source="void Run(){OnReady.AddDynamic(this,&Actor::Ready);
            OnReady.AddLambda([]{});OnReady.Broadcast();OnReady.RemoveDynamic(this,&Actor::Ready);}";
        let (facts, _) = extract(&mut parser()?, source)?;
        let events: Vec<_> = facts
            .iter()
            .filter(|fact| fact["kind"] == "event")
            .collect();
        assert_eq!(events.len(), 4);
        assert_eq!(events[0]["target"], "Actor::Ready");
        assert!(events[1]["target"].is_null());
        assert_eq!(events[2]["action"], "invoke");
        assert_eq!(events[3]["action"], "unbind");
        Ok(())
    }

    /// Nested commas belong to the callback type. The next line must retain its coordinate.
    #[test]
    fn extracts_nested_and_multiline_slate_arguments() -> Result<()> {
        let source = concat!(
            "struct Widget { SLATE_BEGIN_ARGS(Widget) {}\n",
            "SLATE_ARGUMENT(TFunction<void(int, bool)>, Sort)\n",
            "SLATE_EVENT(Delegate<void(Fn<void(int)>)>, Visit)\n",
            "SLATE_ARGUMENT(\r\n int, Count);\nSLATE_END_ARGS()\nvoid After(); };"
        );
        let (facts, _recovered) = extract(&mut parser()?, source)?;
        for (member, line) in [("Sort", 2), ("Visit", 3), ("Count", 4)] {
            assert!(facts.iter().any(|fact| fact["name"]
                == format!("Widget::FArguments::{member}")
                && fact["line"] == line
                && fact["kind"] == "macro_member"));
        }
        assert!(
            facts
                .iter()
                .any(|fact| fact["name"] == "Widget::After" && fact["line"] == 7)
        );
        Ok(())
    }

    /// Handwritten widget scopes must not leak into methods or adjacent classes.
    #[test]
    fn distinguishes_handwritten_arguments_and_storage() -> Result<()> {
        let source = concat!(
            "struct Axis {using WidgetArgsType = Other;\n",
            "SLATE_EVENT(Event, Changed)\n void Run(){SLATE_ARGUMENT(int, Fake);}\n};\n",
            "struct FSlateBaseNamedArgs { SLATE_PRIVATE_ATTRIBUTE_VARIABLE(int, Count) = 1; };\n",
            "struct TSlateBaseNamedArgs { SLATE_PRIVATE_ATTRIBUTE_FUNCTION(int, Count) };\n",
            "struct Unrelated { /* using WidgetArgsType = Other; */ SLATE_EVENT(Event, False); };"
        );
        let (facts, _recovered) = extract(&mut parser()?, source)?;
        let members: Vec<_> = facts
            .iter()
            .filter(|fact| fact["kind"] == "macro_member")
            .map(|fact| fact["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            members,
            [
                "Axis::Changed",
                "FSlateBaseNamedArgs::_Count",
                "TSlateBaseNamedArgs::Count"
            ]
        );
        Ok(())
    }

    /// Widget macros can change visibility. Deprecated setters retain their physical spelling.
    #[test]
    fn slate_annotations_preserve_owner_access_and_guards() -> Result<()> {
        let source = concat!(
            "struct Widget { SLATE_DECLARE_WIDGET(Widget, Base)\nvoid Hidden();\npublic:\n",
            "SLATE_BEGIN_ARGS(Widget) {}\nSLATE_ITEMS_SOURCE_ARGUMENT(int, Items)\n",
            "#if EDITOR\nSLATE_ATTRIBUTE_DEPRECATED(int, Size, 5, \"use width, instead\")\n",
            "#endif\nSLATE_END_ARGS()\n};"
        );
        let (facts, _) = extract(&mut parser()?, source)?;
        let get = |name: &str| facts.iter().find(|fact| fact["name"] == name).unwrap();
        assert_eq!(
            get("Widget::SLATE_DECLARE_WIDGET")["kind"],
            "macro_annotation"
        );
        assert_eq!(get("Widget::Hidden")["access"], "private");
        assert_eq!(get("Widget::FArguments::Items")["kind"], "macro_member");
        assert_eq!(get("Widget::FArguments::Size")["deprecated_setter"], true);
        assert_eq!(
            get("Widget::FArguments::Size")["conditions"][0],
            "#if EDITOR"
        );
        Ok(())
    }

    /// Array bounds and access modes are not member names.
    #[test]
    fn pairs_shader_scopes_and_preserves_argument_positions() -> Result<()> {
        let source = concat!(
            "BEGIN_GLOBAL_SHADER_PARAMETER_STRUCT_WITH_CONSTRUCTOR(ViewData, )\n",
            "SHADER_PARAMETER_STRUCT_INCLUDE(Other, Colour)\n",
            "SHADER_PARAMETER_RDG_TEXTURE_UAV_ARRAY(Texture, Output, [Limits::Count])\n",
            "SHADER_PARAMETER_ARRAY(Vector, Offsets, [(Count + 3) / 4])\n",
            "SHADER_PARAMETER_UNIFORM_BLOCK(Vector, Buffer, 8)\n",
            "RDG_BUFFER_ACCESS(Indirect, Mode)\nEND_GLOBAL_SHADER_PARAMETER_STRUCT()\n",
            "BEGIN_UNIFORM_BUFFER_STRUCT(Uniform, )\n",
            "SHADER_PARAMETER_RDG_UNIFORM_BUFFER(ViewData, View)\nEND_UNIFORM_BUFFER_STRUCT()\n",
            "BEGIN_SHADER_PARAMETER_STRUCT(Broken, )\nSHADER_PARAMETER(float, Lost)\n",
            "END_UNIFORM_BUFFER_STRUCT()"
        );
        let (facts, _) = extract(&mut parser()?, source)?;
        let members: Vec<_> = facts
            .iter()
            .filter(|fact| fact["kind"] == "macro_member")
            .map(|fact| fact["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            members,
            [
                "ViewData::Colour",
                "ViewData::Output",
                "ViewData::Offsets",
                "ViewData::Buffer",
                "ViewData::Indirect",
                "Uniform::View"
            ]
        );
        Ok(())
    }

    /// Literal and computed module additions have different evidentiary weight.
    #[test]
    fn tracks_guarded_dependencies_and_indirect_bindings() -> Result<()> {
        let rules = dependencies(
            r#"// PublicDependencyModuleNames.Add("Ignored");
            if (Target.bBuildEditor) { PrivateDependencyModuleNames.Add("Tools"); }
            else PublicDependencyModuleNames.Add(Name + "Suffix");"#,
        );
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0]["conditions"][0], "if (Target.bBuildEditor)");
        assert_eq!(rules[1]["resolution"], "unresolved");
        let (facts, _) = extract(
            &mut parser()?,
            "struct Derived:public Base{void Run(){Signal.AddDynamic(this,&Derived::Run);}};",
        )?;
        assert!(
            facts
                .iter()
                .any(|fact| fact["derived"] == "Derived" && fact["name"] == "Base")
        );
        assert!(
            facts.iter().any(
                |fact| fact["binding"] == "Signal.AddDynamic" && fact["name"] == "Derived::Run"
            )
        );
        Ok(())
    }

    /// Slate slots can contain handwritten methods alongside generated fields.
    #[test]
    fn retains_slot_methods_and_user_arguments() -> Result<()> {
        let source = concat!(
            "struct Slot { SLATE_SLOT_BEGIN_ARGS_OneMixin(Slot, Base)\n",
            "SLATE_ATTRIBUTE(int, Size)\n FSlotArguments& AutoWidth() {return *this;} ",
            "SLATE_SLOT_END_ARGS() };\n",
            "struct Widget { SLATE_USER_ARGS(Widget) {}\n",
            "SLATE_STYLE_ARGUMENT(StyleType, Style)\n SLATE_SLOT_ARGUMENT(Slot, Slots)\n",
            "SLATE_EVENT_DEPRECATED(5, \"old\", Event, OnClick)\n SLATE_END_ARGS() };"
        );
        let (facts, has_errors) = extract(&mut parser()?, source)?;
        assert!(!has_errors, "{facts:?}");
        for name in [
            "Slot::FSlotArguments::Size",
            "Slot::FSlotArguments::AutoWidth",
            "Widget::FArguments::Slots",
            "Widget::FArguments::Style",
            "Widget::FArguments::OnClick",
        ] {
            assert!(facts.iter().any(|fact| fact["name"] == name), "{facts:?}");
        }
        assert_eq!(
            facts
                .iter()
                .filter(|fact| fact["kind"] == "function")
                .count(),
            1
        );
        Ok(())
    }

    /// A long left-associated expression must retain both ends without overflowing the stack.
    #[test]
    fn walks_deep_expression_chains_in_source_order() -> Result<()> {
        let source = format!("int run(){{return first()+{}last();}}", "1+".repeat(2400));
        let (facts, has_errors) = extract(&mut parser()?, &source)?;
        assert!(!has_errors);
        assert_eq!(facts[1]["name"], "first");
        assert_eq!(facts[2]["name"], "last");
        assert_eq!(facts[2]["caller"], "run");
        Ok(())
    }

    /// Generated scopes must not introduce placeholder functions or erase physical evidence.
    #[test]
    fn keeps_slate_shader_and_rigvm_declarations_distinct() -> Result<()> {
        let source = concat!(
            "struct Widget { SLATE_BEGIN_ARGS(Widget) : _Enabled(default_value()) {}\n",
            "SLATE_ATTRIBUTE(bool, Enabled)\nSLATE_EVENT(FAction, Click)\n",
            "SLATE_END_ARGS()\nRIGVM_METHOD() virtual void Run(); };\n",
            "struct Pass { SHADER_USE_PARAMETER_STRUCT(Pass, Parent)\n",
            "BEGIN_SHADER_PARAMETER_STRUCT(Inputs, )\n",
            "SHADER_PARAMETER_ARRAY(float, Scale, [4])\n",
            "RENDER_TARGET_BINDING_SLOTS()\nEND_SHADER_PARAMETER_STRUCT() };\n",
            "// SLATE_BEGIN_ARGS(Ignore) SLATE_EVENT(FAction, Fake) SLATE_END_ARGS()\n",
        );
        let (facts, has_errors) = extract(&mut parser()?, source)?;
        assert!(!has_errors, "{facts:?}");
        for (name, line) in [
            ("Widget::FArguments::Enabled", 2),
            ("Widget::FArguments::Click", 3),
            ("Pass::Inputs::Scale", 8),
            ("Pass::Inputs::RenderTargets", 9),
        ] {
            let member = facts.iter().find(|fact| fact["name"] == name).unwrap();
            assert_eq!(member["kind"], "macro_member");
            assert_eq!(member["line"], line);
            let start = member["start"].as_u64().unwrap() as usize;
            let end = member["end"].as_u64().unwrap() as usize;
            assert_eq!(member["macro"], &source[start..end]);
        }
        assert!(facts.iter().any(|fact| fact["name"] == "default_value"));
        let functions: Vec<_> = facts
            .iter()
            .filter(|fact| fact["kind"] == "function")
            .collect();
        assert_eq!(functions.len(), 1);
        assert_eq!(functions[0]["name"], "Widget::Run");
        assert_eq!(functions[0]["attributes"], json!(["RIGVM_METHOD()"]));
        assert!(
            !facts
                .iter()
                .any(|fact| fact["name"] == "Ignore::FArguments::Fake")
        );
        Ok(())
    }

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
